use super::*;
use crate::sheet::View;

const STEP: u64 = crate::ink::STEP_MS;
const DIM: u64 = crate::ink::BREATHE_MS / 2;
fn tool(id: &str, name: &str, input: Value) -> Value {
    json!({"type": "tool", "id": id, "name": name, "state": {"status": "completed", "input": input,
        "content": [{"type": "text", "text": format!("{name} output")}], "time": {"start": 1, "end": 2}}})
}

fn fixture() -> App {
    let mut app = App::new(
        Location {
            directory: "/sample/atelier".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_sheet".into()),
    );
    app.online = true;
    app.fresh = true;
    app.system_light = true;
    app.sheets.classic = true;
    app.transcript.info =
        json!({"id":"ses_sheet","title":"Atelier","location":{"directory":"/sample/atelier"}});
    app.transcript.messages = vec![
        json!({"id":"u1","type":"user","text":"Explain the parser","time":{"created":1_000}}),
        json!({"id":"a1","type":"assistant","agent":"build","model":{"providerID":"test","id":"test-model"},
            "content":[
                {"type":"reasoning","text":"Thinking about the grammar"},
                {"type":"text","text":"Let me look around first."},
                tool("t1", "read", json!({"filePath":"src/parse.rs"})),
            ],"time":{"created":1_100,"completed":1_200}}),
        json!({"id":"a2","type":"assistant","agent":"build","model":{"providerID":"test","id":"test-model"},
            "content":[{"type":"text","text":"The parser is recursive descent."}],
            "time":{"created":1_300,"completed":1_400}}),
        json!({"id":"u2","type":"user","text":"Fix the overflow bug","time":{"created":5_000}}),
        json!({"id":"a3","type":"assistant","agent":"build","model":{"providerID":"test","id":"test-model"},
            "content":[
                tool("t2", "glob", json!({"pattern":"*.rs"})),
                tool("t3", "edit", json!({"filePath":"src/parse.rs"})),
                {"type":"text","text":"Fixed the overflow."},
            ],"time":{"created":5_100,"completed":5_900}}),
    ];
    app
}

fn screen(app: &App, size: (usize, usize)) -> String {
    crate::testing::grid(&view::frame(app, size))
        .rows()
        .join("\n")
}

fn gate_identity(app: &App, id: &str) -> decision::Identity {
    app.live_decisions()
        .find(|request| request.identity.id() == id)
        .unwrap()
        .identity
        .clone()
}

fn permission(app: &mut App, item: Value) {
    let mut item = item;
    item["sessionID"] = json!("ses_sheet");
    app.establish_decisions(
        decision::Kind::Permission,
        vec![decision::Pending::parse(decision::Kind::Permission, "ses_sheet", &item).unwrap()],
    );
}

#[test]
fn focus_sheet_shows_process_and_outcomes_without_a_fold() {
    let mut app = fixture();
    assert_eq!(app.sheets.view, View::Focus);
    for running in [false, true] {
        app.transcript.running = running;
        let shown = screen(&app, (120, 64));
        for text in [
            "Explain the parser",
            "Thinking about the grammar",
            "Let me look around first.",
            "Explored",
            "The parser is recursive descent.",
            "Fix the overflow bug",
            "Fixed the overflow.",
        ] {
            assert!(shown.contains(text), "missing {text}:\n{shown}");
        }
        assert!(!shown.contains("Details ·"), "{shown}");
    }
}

#[test]
fn views_render_at_reference_sizes() {
    for size in [(160, 48), (120, 40), (100, 30), (80, 24)] {
        let mut app = fixture();
        app.sheets.view = View::Board;
        let board = crate::testing::grid(&view::frame(&app, size)).rows();
        let joined = board.join("\n");
        assert!(joined.contains("TIMELINE"), "{size:?}:\n{joined}");
        assert!(
            joined.contains("Fix the overflow bug"),
            "{size:?}:\n{joined}"
        );
        assert!(!joined.contains("PROMPT 2"), "{joined}");
        assert!(
            !joined.contains("Explain the parser"),
            "the Board shows only the selected unit at {size:?}:\n{joined}"
        );
        if size.0 >= 120 {
            assert!(joined.contains("FOLIO"), "{size:?}:\n{joined}");
        }
        assert!(joined.contains("TEST-MODEL · done"), "{size:?}:\n{joined}");
        assert!(
            !joined.contains("*.rs"),
            "tool rows on the Board:\n{joined}"
        );
        app.sheets.view = View::Timeline;
        let timeline = screen(&app, size);
        assert!(timeline.contains("TIMELINE"), "{timeline}");
        assert!(timeline.contains("Fix the overflow bug"), "{timeline}");
        for rows in [&board, &timeline.lines().map(str::to_owned).collect()] {
            assert!(rows.iter().all(|row| terminal::cell_width(row) <= size.0));
        }
    }
}

#[test]
fn gate_keys_settle_only_the_requests_own_actions() {
    let size = (140, 40);
    let mut app = fixture();
    permission(
        &mut app,
        json!({"id":"per_once","action":"read","resources":["notes/sample.md"]}),
    );
    app.sheets.view = View::Board;
    let shown = screen(&app, size);
    assert!(shown.contains("◆ APPROVAL GATE"), "{shown}");
    assert!(shown.contains("[y] Allow once"), "{shown}");
    assert!(!shown.contains("[a]"), "{shown}");
    assert!(matches!(app.edit(Key::Char('a'), size), Action::None));
    assert!(app.decision_draft.is_none());
    let Action::Control(_, call, _) = app.edit(Key::Char('y'), size) else {
        panic!("y should settle Allow once");
    };
    assert_eq!(call.operation, "session.permission.reply");
    assert_eq!(call.request["payload"]["reply"], "once");
    assert_eq!(app.sheets.view, View::Board);

    let mut app = fixture();
    permission(
        &mut app,
        json!({"id":"per_save","action":"read","resources":["scope/first"],"save":["scope/*"]}),
    );
    app.dock_live_decision();
    assert!(matches!(app.modal, Modal::Decision));
    let docked = screen(&app, size);
    assert!(docked.contains("◆ Permission"), "{docked}");
    assert!(docked.contains("[a] Allow for this Session"), "{docked}");
    let Action::Control(_, call, _) = app.edit(Key::Char('a'), size) else {
        panic!("a should settle Allow for this Session");
    };
    assert_eq!(call.request["payload"]["reply"], "always");
}

#[test]
fn live_decision_gate_keeps_the_owner_when_request_ids_collide() {
    let mut app = fixture();
    let size = (180, 54);
    app.sheets.view = View::Board;
    let kind = decision::Kind::Guardrail;
    let request = |session| {
        decision::Pending::parse(kind, "ses_sheet", &json!({"rootSessionID":"ses_sheet", "sessionID":session,"id":"grq_shared","action":"shell","resources":["fixture"]})).unwrap()
    };
    let child = request("ses_child");
    let target = child.identity.clone();
    app.establish_decisions(kind, vec![request("ses_sheet"), child.clone()]);
    app.open_decision(child);
    app.edit(Key::Tab, size);
    let frame = screen(&app, size);
    assert_eq!(frame.matches("▌ ▌ [n] Deny").count(), 1, "{frame}");
    assert_eq!(frame.matches("▌ ▌ [y] Allow once").count(), 1, "{frame}");
    app.apply_decision_event(&json!({"type":"guardrail.replied","data":{"sessionID":"ses_sheet","requestID":"grq_shared"}}));
    assert_eq!(app.decisions.len(), 1);
    let Action::Control(identity, call, _) = app.edit(Key::Enter, size) else {
        panic!("child decision was lost")
    };
    assert_eq!(call.scope, Scope::Session("ses_child".into()));
    assert_eq!(identity, Identity::Decision(target.clone()));
    app.uncertain.insert(identity.clone());
    assert!(matches!(
        app.gate_decide(&target, "Allow once", size),
        Action::None
    ));
    assert!(crate::palette::pending_gate(&app).is_none());
    app.apply_decision_event(&json!({"type":"guardrail.replied","data":{"sessionID":"ses_child","requestID":"grq_shared"}}));
    assert!(app.decisions.is_empty() && !app.uncertain.contains(&identity));
    assert!(matches!(
        app.gate_decide(&target, "Allow once", size),
        Action::None
    ));
}

#[test]
fn live_decision_board_tracks_only_its_own_dock_selection() {
    let size = (180, 52);
    let mut app = fixture();
    app.sheets.view = View::Board;
    permission(
        &mut app,
        json!({"id":"per_switch","action":"sandbox_escalation","resources":["fixture/agy"],"save":["fixture/agy"]}),
    );
    app.edit(Key::Char('i'), size);
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert!(matches!(app.modal, Modal::Decision));
    assert_eq!(app.sheets.view, View::Board);
    for label in ["[n] Deny", "[y] Allow once", "[a] This Session"] {
        app.edit(Key::Tab, size);
        let frame = screen(&app, size);
        assert!(frame.contains(&format!("▌ ▌ {label}")), "{frame}");
        assert_eq!(frame.matches("▌ ▌ [").count(), 1, "{frame}");
    }
    let Action::Control(identity, call, label) = app.edit(Key::Enter, size) else {
        panic!("missing decision")
    };
    assert_eq!(call.request["payload"]["reply"], "always");
    assert!(app.control_ready(&identity, &call));
    app.busy = Some(Mutation::Control(identity, label));
    assert!(matches!(app.edit(Key::Char('n'), size), Action::None));
    assert!(!screen(&app, size).contains("[y] Allow once"));
    app.apply_decision_event(&json!({"type":"permission.replied","data":{"sessionID":"ses_sheet","requestID":"per_switch"}}));
    assert!(!screen(&app, size).contains("APPROVAL GATE"));
    assert!(app.decision_draft.is_none());
}

#[test]
fn board_keys_never_reach_the_draft() {
    let size = (140, 40);
    let mut app = fixture();
    app.draft.replace("keep");
    app.sheets.view = View::Board;
    for key in [
        Key::Char('x'),
        Key::Char('h'),
        Key::Char('2'),
        Key::Paste("pasted".into()),
        Key::Backspace,
    ] {
        let _ = app.edit(key, size);
        app.sheets.view = View::Board;
    }
    assert_eq!(app.draft.text(), "keep");
    let _ = app.edit(Key::Char('f'), size);
    assert!(matches!(app.edit(Key::Char('k'), size), Action::None));
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert_eq!(app.sheets.view, View::Focus);
    assert!(app.sheets.from_board);
    assert_eq!(app.draft.text(), "keep");
    let _ = app.edit(Key::Escape, size);
    assert_eq!(app.sheets.view, View::Board);
    let _ = app.edit(Key::Char('3'), size);
    assert_eq!(app.sheets.view, View::Timeline);
    let _ = app.edit(Key::Char('2'), size);
    assert_eq!(app.sheets.view, View::Focus);
    let _ = app.edit(Key::Char('1'), size);
    assert_eq!(app.sheets.view, View::Focus);
    assert_eq!(app.draft.text(), "keep1");
}

#[test]
fn signal_tabs_keep_the_draft_and_track_keyboard_focus() {
    for size in [(80, 24), (160, 52)] {
        let mut app = fixture();
        app.system_light = false;
        app.sheets.view = View::Board;
        app.draft.replace("keep");
        for (key, label) in [('1', "BOARD"), ('3', "TIMELINE"), ('2', "FOCUS")] {
            app.edit(Key::Char(key), size);
            let grid = crate::testing::grid(&view::frame(&app, size));
            let y = usize::from(size.1 >= 32);
            let row = &grid.rows()[y];
            let x = terminal::cell_width(&row[..row.find(label).unwrap()]);
            let tab = &grid.row(y)[x];
            assert!(tab.bold);
            assert_eq!(
                tab.fg,
                iocraft::Color::Rgb {
                    r: 173,
                    g: 198,
                    b: 255
                }
            );
            let edge = &grid.row(y + 1)[x..x + label.len()];
            let active = iocraft::Color::Rgb {
                r: 77,
                g: 142,
                b: 255,
            };
            assert!(edge.iter().all(|c| c.symbol() == "▔" && c.fg == active));
            assert_eq!(app.draft.text(), "keep");
        }
    }
}

#[test]
fn signal_cost_moves_only_during_animated_work() {
    let mut app = fixture();
    let value = |app: &mut App, now, cost: f64| {
        app.presentation_time = Some(now);
        app.usage = Some(json!({"scope": "session", "cost": cost, "models": [{"cost": cost}]}));
        crate::atelier::top_bar(app, (160, 24), 0, None).0[0]
            .text
            .clone()
    };
    app.transcript.running = true;
    assert!(value(&mut app, 0, 1.0).contains("$1.00"));
    assert!(value(&mut app, 250, 2.0).contains("$1.00"));
    assert!(value(&mut app, 499, 2.0).contains("$1.00"));
    assert!(value(&mut app, 500, 2.0).contains("$1.88"));
    app.transcript.running = false;
    assert!(value(&mut app, 501, 2.0).contains("$2.00"));
    app.settings.update(&["animations"], json!(false)).unwrap();
    app.transcript.running = true;
    assert!(value(&mut app, 502, 3.0).contains("$3.00"));
    assert!(value(&mut app, 503, 4.0).contains("$4.00"));
}

#[test]
fn usage_publication_refreshes_open_session_once_and_preserves_missingness() {
    let mut app = fixture();
    let mut read = AccountingRead::default();
    let bar = |app: &App| {
        crate::atelier::top_bar(app, (140, 24), 0, None).0[0]
            .text
            .clone()
    };
    let apply = |app: &mut App, summary: Value| {
        app.accept_accounting(app.diagnostics_revision, None, Some(summary), None)
    };
    read.published(None, None);
    read.published(app.id.as_deref(), Some("ses_other"));
    assert!(!read.start());
    apply(
        &mut app,
        json!({"scope":"session","logical":0,"costCoverage":{"pricedRequests":0,"unpricedRequests":0}}),
    );
    assert!(bar(&app).contains("no recorded cost"));
    read.published(app.id.as_deref(), Some("ses_sheet"));
    assert!(read.start());
    read.published(app.id.as_deref(), None);
    read.published(app.id.as_deref(), None);
    assert!(!read.start());
    read.active = false;
    apply(
        &mut app,
        json!({"scope":"session","logical":2,"costCoverage":{"pricedRequests":0,"unpricedRequests":2}}),
    );
    assert!(bar(&app).contains("Not priced"));
    assert!(read.start());
    read.active = false;
    assert!(!read.start());
    let mixed = json!({"scope":"session","logical":2,"cost":438.37,"models":[{"requests":2,"cost":438.37}],"costCoverage":{"pricedRequests":1,"unpricedRequests":1}});
    apply(&mut app, mixed);
    app.accept_accounting(app.diagnostics_revision, None, None, None);
    assert!(bar(&app).contains("$438.37 recorded"));
    read.published(app.id.as_deref(), None);
    assert!(read.start());
    let priced = json!({"scope":"session","logical":2,"cost":438.41,"models":[{"requests":2,"cost":438.41}],"costCoverage":{"pricedRequests":2,"unpricedRequests":0}});
    for _ in 0..2 {
        apply(&mut app, priced.clone());
        let line = bar(&app);
        assert!(
            line.contains("$438.41") && !line.contains("recorded"),
            "{line}"
        );
    }
    apply(
        &mut app,
        json!({"scope":"session","logical":1,"cost":0.0,"costCoverage":{"pricedRequests":1,"unpricedRequests":0}}),
    );
    assert!(bar(&app).contains("$0.00") && !bar(&app).contains("Not priced"));
}

#[test]
fn top_bar_reports_usage_truthfully() {
    let mut app = fixture();
    let bar = |app: &App| {
        crate::atelier::top_bar(app, (140, 24), 0, None).0[0]
            .text
            .clone()
    };
    let unreported = bar(&app);
    assert!(unreported.starts_with(" YCoding   "), "{unreported}");
    assert!(unreported.contains("atelier"), "{unreported}");
    assert!(
        unreported.contains("BOARD   FOCUS   TIMELINE"),
        "the views are plain text 3 columns apart: {unreported}"
    );
    let (lines, _) = crate::atelier::top_bar(&app, (140, 24), 0, None);
    assert_eq!(lines.len(), 2, "the bar and the desk row under it");
    let focus = crate::terminal::cell_width(&unreported[..unreported.find("FOCUS").unwrap()]);
    let cells = crate::terminal::cells(&lines[0], 140);
    assert!(cells[focus..focus + 5].iter().all(|(style, _)| {
        style.foreground_color == Some(crate::chrome::INFO)
            && style.attributes.has(crate::style::Attribute::Bold)
            && style.background_color == Some(crate::chrome::CHROME)
    }));
    let rule = crate::terminal::cells(&lines[1], 140);
    assert_eq!(
        rule.iter()
            .enumerate()
            .filter(|(_, (_, glyph))| glyph == "▔")
            .map(|(column, _)| column)
            .collect::<Vec<_>>(),
        (focus..focus + 5).collect::<Vec<_>>(),
        "a thin cobalt rule under the active tab only"
    );
    assert!(
        cells
            .iter()
            .all(|(style, _)| style.background_color == Some(crate::chrome::CHROME)),
        "no filled chip on the bar"
    );
    assert!(unreported.contains("no recorded cost"), "{unreported}");
    assert!(!unreported.contains("$0.00"), "{unreported}");
    app.usage = Some(json!({"scope":"session","cost":1.2,"models":[{"cost":1.2},{"cost":null}]}));
    assert!(bar(&app).contains("$1.20 recorded"), "{}", bar(&app));
    app.usage = Some(json!({"scope":"session","cost":null,"models":[{"cost":null}]}));
    assert!(bar(&app).contains("Not priced"), "{}", bar(&app));
    app.usage = Some(json!({"scope":"session","cost":1.2,"models":[{"cost":1.2}]}));
    let priced = bar(&app);
    assert!(
        priced.contains("$1.20") && !priced.contains("recorded"),
        "{priced}"
    );
}

#[test]
fn board_and_timeline_chrome_follow_synced_autonomy_without_more_input() {
    let size = (160, 40);
    let mut app = fixture();
    app.autonomy = json!({"revision": 1, "permissions": "manual", "guardrails": "manual", "answers": "manual",
        "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual", "execution": "sandboxed"}});
    app.sheets.view = View::Board;
    let before = screen(&app, size);
    assert!(
        before.contains("SANDBOXED") && before.contains("Always Ask"),
        "{before}"
    );
    app.establish_autonomy(
        json!({"revision": 2, "permissions": "approve_for_me", "guardrails": "manual",
        "answers": "manual", "effective": {"permissions": "approve_for_me", "guardrails": "manual",
        "answers": "manual", "execution": "full_access"}}),
    );
    for view in [View::Board, View::Timeline] {
        app.sheets.view = view;
        let shown = screen(&app, size);
        assert!(
            shown.contains("FULL ACCESS") && shown.contains("Mixed"),
            "{view:?}:\n{shown}"
        );
        assert!(
            !shown.contains("Always Ask") && !shown.contains("SANDBOXED"),
            "{view:?}:\n{shown}"
        );
    }
}

fn timed(id: &str, name: &str, status: &str, input: Value, start: u64, end: u64) -> Value {
    json!({"type": "tool", "id": id, "name": name, "state": {"status": status, "input": input,
        "content": [{"type": "text", "text": format!("{name} finished")}], "time": {"start": start, "end": end}}})
}

fn assistant(id: &str, created: u64, completed: Option<u64>, content: Value) -> Value {
    let mut message = json!({"id": id, "type": "assistant", "agent": "build",
        "model": {"providerID": "anthropic", "id": "claude-opus-4-6"}, "content": content,
        "time": {"created": created}});
    if let Some(completed) = completed {
        message["time"]["completed"] = json!(completed);
    }
    message
}

/// A realistic Session: four settled units, one compaction and a running unit that waits on a
/// shell permission.
fn studio() -> App {
    let mut app = fixture();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let epoch = now - 3_000_000;
    app.branch = Some("main".into());
    let mut messages = Vec::new();
    let prompts = [
        "Map the MoQ track scheduler",
        "Explain the credit window",
        "Refactor MoQ track flow-control and verify latency",
        "Add a regression test for the stalled delta subgroup",
    ];
    for (index, prompt) in prompts.iter().enumerate() {
        let base = epoch - 2_700_000 + index as u64 * 600_000;
        messages.push(
            json!({"id": format!("u{index}"), "type": "user", "text": prompt,
            "time": {"created": base}}),
        );
        let mut parts = vec![
            json!({"type": "reasoning", "text": "Reading the scheduler first."}),
            timed(
                &format!("r{index}"),
                "read",
                "completed",
                json!({"path": "apps/moq/src/track.rs"}),
                base + 1_000,
                base + 1_012,
            ),
        ];
        if index >= 2 {
            parts.push(timed(
                &format!("e{index}"),
                "edit",
                "completed",
                json!({"path": "apps/moq/src/track.rs"}),
                base + 2_000,
                base + 2_038,
            ));
            parts.push(timed(
                &format!("s{index}"),
                "bash",
                "completed",
                json!({"command": "cargo test --locked -p ycoding-moq --test carrier"}),
                base + 3_000,
                base + 4_400,
            ));
        }
        if index == 2 {
            let mut subagent = timed(
                "sub2",
                "subagent",
                "completed",
                json!({"agent": "explore", "description": "Run the latency harness across 4 streams"}),
                base + 5_000,
                base + 9_000,
            );
            subagent["state"]["structured"] = json!({"sessionID": "ses_child_latency"});
            subagent["state"]["content"] =
                json!([{"type": "text", "text": "p99 jitter 4.2ms → 0.8ms across 4 streams"}]);
            parts.push(subagent);
        }
        parts.push(json!({"type": "text", "text": match index {
            0 => "The scheduler is priority plus round-robin per track.",
            1 => "Credits are granted per track and per connection.",
            2 => "Replaced the unbounded channel with a credit window; p99 jitter fell 81%.",
            _ => "Added stalled_delta_resets_only_its_subgroup; it fails before the fix.",
        }}));
        messages.push(assistant(
            &format!("a{index}"),
            base + 500,
            Some(base + 72_000),
            json!(parts),
        ));
    }
    messages.push(json!({"id": "u4", "type": "user", "text": "Clear the stale benchmark artifacts and rerun the bench",
        "time": {"created": now - 75_000}}));
    messages.push(assistant("a4", now - 74_000, None, json!([
        timed("r4", "read", "completed", json!({"path": "bench/README.md"}), now - 70_000, now - 69_980),
        {"type": "tool", "id": "s4", "name": "bash", "state": {"status": "running",
            "input": {"command": "rm -rf target/bench-tmp"}, "time": {"start": now - 60_000}}},
    ])));
    app.transcript.messages = messages;
    app.transcript.running = true;
    app.changes = vec![
        json!({"placementMessageID": "a2", "path": "apps/moq/src/track.rs", "additions": 48, "deletions": 12,
            "files": [{"diff": "--- a/apps/moq/src/track.rs\n+++ b/apps/moq/src/track.rs\n@@ -142,4 +142,6 @@ impl Track {\n-    self.tx.send(frame).await?;\n+    self.window.acquire(frame.len()).await;\n+    self.tx.try_send(frame)?;\n     Ok(())"}]}),
        json!({"placementMessageID": "a2", "path": "apps/moq/src/credit.rs", "additions": 22, "deletions": 3}),
        json!({"placementMessageID": "a3", "path": "apps/moq/tests/carrier.rs", "additions": 61, "deletions": 0,
            "files": [{"diff": "@@ -310,0 +311,4 @@\n+#[test]\n+fn stalled_delta_resets_only_its_subgroup() {\n+    let mut peer = Peer::tracks();\n+    peer.stall(DELTA);"}]}),
    ];
    app.usage =
        Some(json!({"scope": "session", "cost": 0.42, "models": [{"cost": 0.30}, {"cost": 0.12}]}));
    app.autonomy = json!({"execution": "sandboxed", "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual"}});
    permission(
        &mut app,
        json!({"id": "per_bench", "action": "bash", "resources": ["rm -rf target/bench-tmp"], "save": ["rm -rf target/*"]}),
    );
    app
}

/// The studio with two subagents in the running unit: one that finishes while the root keeps
/// working, and one still running beside the pending shell gate.
fn river_studio() -> App {
    let mut app = studio();
    let now = app.transcript.messages.iter().rev().find_map(|message| {
        (message["id"] == "a4").then(|| message["time"]["created"].as_u64().unwrap() + 74_000)
    });
    let now = now.unwrap();
    let child =
        |id: &str, session: &str, agent: &str, description: &str, start: u64, end: Option<u64>| {
            let mut part = timed(
                id,
                "subagent",
                if end.is_some() {
                    "completed"
                } else {
                    "running"
                },
                json!({"agent": agent, "description": description}),
                start,
                end.unwrap_or(0),
            );
            part["state"]["structured"] = json!({"sessionID": session});
            if end.is_none() {
                part["state"]["time"] = json!({"start": start});
            }
            part
        };
    let last = app.transcript.messages.last_mut().unwrap();
    let parts = last["content"].as_array_mut().unwrap();
    let mut running = parts.pop().unwrap();
    running["state"]["time"] = json!({"start": now - 12_000});
    parts.push(child(
        "sub_a",
        "ses_child_audit",
        "explore",
        "Audit the bench harness",
        now - 68_000,
        Some(now - 52_000),
    ));
    parts.push(child(
        "sub_b",
        "ses_child_probe",
        "review",
        "Probe flaky bench targets",
        now - 64_000,
        None,
    ));
    parts.push(timed(
        "e4",
        "edit",
        "completed",
        json!({"path": "apps/moq/src/credit.rs"}),
        now - 56_000,
        now - 55_940,
    ));
    parts.push(timed(
        "r5",
        "read",
        "completed",
        json!({"path": "bench/results.md"}),
        now - 50_000,
        now - 49_960,
    ));
    parts.push(running);
    app
}

/// The studio grown to eight units: three more settled units, two with their own subagent,
/// and in the running unit a reply card and a subagent that failed beside the one still running.
fn atelier_rich() -> App {
    let mut app = river_studio();
    let running = app
        .transcript
        .messages
        .iter()
        .position(|message| message["id"] == "u4")
        .unwrap();
    let now = app.transcript.messages[running]["time"]["created"]
        .as_u64()
        .unwrap()
        + 75_000;
    let extra = [
        (
            "Profile the delta subgroup allocator",
            "Allocations per frame fell from 6 to 1 after pooling the delta buffers.",
            Some((
                "explore",
                "Trace allocations across the carrier",
                "ses_child_trace",
            )),
        ),
        (
            "Document the credit window in the transport spec",
            "Added a credit-window section with the reset rules to specs/moq-transport.md.",
            None,
        ),
        (
            "Run the carrier suite under load",
            "The carrier suite passes 48 of 48 at 4 streams; p99 holds at 0.8 ms.",
            Some((
                "review",
                "Check the load harness for flaky waits",
                "ses_child_load",
            )),
        ),
    ];
    let mut inserted = Vec::new();
    for (index, (prompt, reply, child)) in extra.iter().enumerate() {
        let base = now - 1_500_000 + index as u64 * 400_000;
        inserted.push(
            json!({"id": format!("ur{index}"), "type": "user", "text": prompt,
            "time": {"created": base}}),
        );
        let mut parts = vec![
            timed(
                &format!("rr{index}"),
                "read",
                "completed",
                json!({"path": "apps/moq/src/delta.rs"}),
                base + 1_500,
                base + 1_520,
            ),
            timed(
                &format!("er{index}"),
                "edit",
                "completed",
                json!({"path": "apps/moq/src/delta.rs"}),
                base + 4_000,
                base + 4_050,
            ),
        ];
        if let Some((agent, description, session)) = child {
            let mut part = timed(
                &format!("sr{index}"),
                "subagent",
                "completed",
                json!({"agent": agent, "description": description}),
                base + 6_000,
                base + 31_000,
            );
            part["state"]["structured"] = json!({"sessionID": session});
            parts.push(part);
        }
        parts.push(timed(
            &format!("br{index}"),
            "bash",
            "completed",
            json!({"command": "cargo test --locked -p ycoding-moq --test carrier"}),
            base + 33_000,
            base + 41_500,
        ));
        parts.push(json!({"type": "text", "text": reply}));
        inserted.push(assistant(
            &format!("ar{index}"),
            base + 500,
            Some(base + 44_000),
            json!(parts),
        ));
    }
    app.transcript.messages.splice(running..running, inserted);
    let last = app.transcript.messages.last_mut().unwrap();
    let parts = last["content"].as_array_mut().unwrap();
    let shell = parts.pop().unwrap();
    let mut failed = timed(
        "sub_c",
        "subagent",
        "error",
        json!({"agent": "plan", "description": "Size the cache for the bench outputs"}),
        now - 40_000,
        now - 31_000,
    );
    failed["state"]["structured"] = json!({"sessionID": "ses_child_cache"});
    parts.push(failed);
    parts.push(json!({"type": "text",
        "text": "Three stale bench directories remain; clearing them before the rerun."}));
    parts.push(shell);
    app
}

fn home() -> App {
    let mut app = App::new(
        Location {
            directory: "/sample/atelier".into(),
            workspace_id: None,
        },
        Selection::Home,
    );
    app.online = true;
    app.fresh = true;
    app.branch = Some("main".into());
    app.presentation_time = Some(1_000_000 + 7 * 60_000);
    app.list = vec![
        json!({"id":"ses_a","title":"Credit window for the carrier","location":{"directory":"/sample/atelier"},"time":{"updated":1_000_000}}),
        json!({"id":"ses_b","title":"Fix the scroll anchor","location":{"directory":"/sample/studio"},"time":{"updated":900_000}}),
        json!({"id":"ses_c","title":"Daylight palette review","location":{"directory":"/sample/atelier"},"time":{"updated":800_000}}),
    ];
    app
}

fn symbols(app: &App, size: (usize, usize)) -> Vec<Vec<String>> {
    let grid = crate::testing::grid(&view::frame(app, size));
    (0..grid.height)
        .map(|y| {
            grid.row(y)
                .iter()
                .map(|cell| cell.symbol().to_owned())
                .collect()
        })
        .collect()
}

/// The cell column and row where `needle` starts, scanning rows top to bottom.
fn locate(rows: &[Vec<String>], needle: &str) -> Option<(usize, usize)> {
    rows.iter().enumerate().find_map(|(y, row)| {
        (0..row.len())
            .find(|&x| row[x..].concat().starts_with(needle))
            .map(|x| (x, y))
    })
}

fn board_text(rows: &[Vec<String>]) -> String {
    rows.iter()
        .map(|row| row.concat())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn wide_board_shows_the_selected_unit_in_four_role_lanes() {
    for size in [(120, 40), (160, 48), (200, 50)] {
        let mut app = studio();
        app.sheets.view = View::Board;
        let rows = symbols(&app, size);
        let board = board_text(&rows);
        assert_eq!(
            board.matches("PROMPT ").count(),
            if size.0 >= 120 { 2 } else { 1 },
            "only the selected unit is drawn at {size:?}:\n{board}"
        );
        assert!(board.contains("Clear the stale"), "{size:?}:\n{board}");
        let (prompt, title_y) = locate(&rows, " FOLIO ").expect("folio");
        let (agent, _) = locate(&rows, "CLAUDE-OPUS-4-6").expect("agent");
        let (shell, _) = locate(&rows, "SHELL").expect("shell");
        let (gate, gate_row) = locate(&rows, "▌  ▸ ◆ APPROVAL GATE").expect("gate");
        let (map, map_row) = locate(&rows, " MINIMAP ").expect("minimap");
        let map = map - 2;
        assert!(
            prompt < agent && agent < shell && shell < gate,
            "lanes run prompt, agents, artifacts, gates at {size:?}:\n{board}"
        );
        assert_eq!(map, gate, "the minimap shares the gate lane:\n{board}");
        assert!(map_row > gate_row, "{board}");
        let grid = crate::testing::grid(&view::frame(&app, size));
        let panel = grid[(prompt as u16, title_y as u16)].bg;
        let cards = |range: std::ops::Range<usize>| {
            range
                .filter(|&y| (0..size.0).any(|x| grid[(x as u16, y as u16)].bg == panel))
                .collect::<Vec<_>>()
        };
        let desk = view::board_rows(&app, size);
        let sheets = cards(desk.clone());
        let above = sheets.first().copied().unwrap() - desk.start;
        let below = desk.end - 1 - sheets.last().copied().unwrap();
        assert!(
            above == 2 && below >= 2,
            "the sheets sit directly below the lane captions ({above} above, {below} below) at {size:?}:\n{board}"
        );
        assert!(
            rows[desk.start..desk.start + 4]
                .iter()
                .flatten()
                .any(|cell| cell == "·"),
            "the desk is dotted:\n{board}"
        );
        assert!(rows.iter().all(|row| row.len() <= size.0), "{size:?}");
    }
}

#[test]
fn short_board_lanes_reveal_the_dotted_desk_below_their_shadows() {
    for size in [(120, 40), (209, 58)] {
        for light in [false, true] {
            let mut app = studio();
            app.system_light = light;
            app.sheets.view = View::Board;
            app.establish_decisions(decision::Kind::Permission, Vec::new());
            let desk = view::board_rows(&app, size);
            crate::sheet_view::painted::reset();
            let grid = crate::testing::grid(&view::frame(&app, size));
            let record = crate::sheet_view::painted::take();
            let mut lanes = std::collections::BTreeMap::new();
            for (x, y, width, height) in record.sheets {
                let bottom = desk.start + usize::try_from(y).unwrap() + height;
                lanes.insert(x, (width, bottom));
            }
            assert_eq!(lanes.len(), 4);
            let tallest = lanes.values().map(|(_, bottom)| *bottom).max().unwrap();
            let background = grid.row(desk.start)[0].bg;
            let mut dots = 0;
            for (x, (width, bottom)) in lanes {
                assert_eq!(grid.row(bottom)[x + width / 2].symbol(), "▀");
                for row in bottom + 1..tallest {
                    for cell in &grid.row(row)[x..x + width] {
                        assert_eq!(cell.bg, background, "lane at {x}, row {row}, size {size:?}");
                        dots += usize::from(cell.symbol() == "·");
                    }
                }
            }
            assert!(dots > 0, "desk dots must continue below the shorter stacks");
        }
    }
}

#[test]
fn board_wires_join_adjacent_lanes_of_the_selected_unit_only() {
    let size = (200, 50);
    let mut app = studio();
    app.sheets.view = View::Board;
    let wires = |app: &App| {
        let rows = symbols(app, size);
        let count = rows
            .iter()
            .map(|row| {
                row.windows(2)
                    .filter(|pair| pair[0] == "▶" && (pair[1] == "┤" || pair[1] == "┨"))
                    .count()
            })
            .sum::<usize>();
        (count, board_text(&rows))
    };
    let (count, board) = wires(&app);
    assert_eq!(
        count, 3,
        "prompt to agent, agent to shell and agent to the pending gate:\n{board}"
    );
    assert!(board.contains("raised by the agent"), "{board}");
    for _ in 0..4 {
        app.edit(Key::Char('h'), size);
    }
    let (count, earlier) = wires(&app);
    assert!(
        earlier.contains("Add a regression test")
            && !earlier.contains("Clear the stale")
            && !earlier.contains("APPROVAL GATE"),
        "{earlier}"
    );
    assert!(
        count >= 2,
        "wires stay inside the selected unit:\n{earlier}"
    );
}

#[test]
fn board_navigation_moves_lane_to_lane_then_unit_to_unit_and_follows_again() {
    let size = (160, 48);
    let mut app = studio();
    app.sheets.view = View::Board;
    let focused = |app: &App| {
        let board = crate::sheet_view::model(app);
        crate::sheet_view::focus(app, &board).unwrap()
    };
    assert_eq!(
        focused(&app),
        crate::sheet::Key::Gate(gate_identity(&app, "per_bench"))
    );
    for _ in 0..3 {
        app.edit(Key::Char('h'), size);
    }
    assert_eq!(focused(&app), crate::sheet::Key::Prompt("u4".into()));
    assert!(screen(&app, size).contains("Clear the stale"));
    app.edit(Key::Char('h'), size);
    assert_eq!(focused(&app), crate::sheet::Key::Prompt("u3".into()));
    let shown = screen(&app, size);
    assert!(
        shown.contains("Add a regression test") && !shown.contains("Clear the stale"),
        "{shown}"
    );
    assert!(shown.contains("pinned"), "{shown}");
    app.edit(Key::Char('f'), size);
    assert!(screen(&app, size).contains("Clear the stale"));
    assert_eq!(
        focused(&app),
        crate::sheet::Key::Gate(gate_identity(&app, "per_bench"))
    );
}

#[test]
fn narrow_boards_stack_the_selected_unit_and_sessions_open_in_focus() {
    let mut short = studio();
    short.sheets.view = View::Board;
    let shown = screen(&short, (80, 24));
    assert!(
        shown.contains("APPROVAL GATE") && shown.contains("MINIMAP"),
        "the pending gate stays in view at 80x24:\n{shown}"
    );
    for size in [(80, 34), (119, 40)] {
        let mut app = studio();
        app.sheets.view = View::Board;
        let rows = symbols(&app, size);
        let board = board_text(&rows);
        assert!(board.matches("PROMPT ").count() <= 1, "{size:?}:\n{board}");
        let (shell_x, shell_y) = locate(&rows, " SHELL ").expect("shell");
        let shell_x = shell_x - 2;
        let (gate_x, gate_y) = locate(&rows, "▌  ▸ ◆ APPROVAL GATE").expect("gate");
        assert_eq!(gate_x, shell_x, "one column at {size:?}:\n{board}");
        assert!(gate_y > shell_y, "{board}");
        assert!(board.contains("MINIMAP"), "the ribbon stays:\n{board}");
    }
    for width in [119, 120, 200] {
        let mut app = fixture();
        app.set_terminal_width(width);
        assert_eq!(app.sheets.view, View::Focus);
        assert_eq!(crate::rail::visible(&app), width >= 120);
        let shown = screen(&app, (width, 48));
        assert_eq!(shown.contains("CONTEXT"), width >= 120, "{shown}");
        app.set_terminal_width(80);
        assert_eq!(app.sheets.view, View::Focus);
        assert!(!crate::rail::visible(&app));
    }
}

#[test]
fn new_sessions_start_in_focus_and_restore_each_view_on_return() {
    for view in [View::Board, View::Timeline] {
        let mut app = fixture();
        app.switch_view(view);
        app.sheets.focus = Some(crate::sheet::Key::Folio);
        for size in [(160, 48), (80, 24)] {
            app.set_terminal_width(size.0);
            assert_eq!(app.sheets.view, view);
            assert_eq!(app.sheets.focus, Some(crate::sheet::Key::Folio));
        }
        app.landing();
        app.draft.insert("Start a new chat");
        assert!(matches!(
            app.edit(Key::Enter, (160, 48)),
            Action::Create(Some(_))
        ));
        let id = app.pending_create_id.clone().unwrap();
        app.open_session(id.clone(), true);
        app.set_terminal_width(160);
        assert_eq!(app.sheets.view, View::Focus);
        assert_eq!(app.sheets.focus, None);
        let shown = screen(&app, (160, 48));
        assert!(shown.contains("BOARD   FOCUS   TIMELINE"), "{shown}");
        app.edit(Key::Char('2'), (160, 48));
        assert_eq!(app.draft.text(), "2");
        app.switch("ses_sheet".into());
        app.set_terminal_width(80);
        assert_eq!(app.sheets.view, view);
        app.switch(id);
        app.set_terminal_width(160);
        assert_eq!(app.sheets.view, View::Focus);
        assert_eq!(app.draft.text(), "2");
        app.switch("ses_other".into());
        app.set_terminal_width(160);
        assert_eq!(app.sheets.view, View::Focus);
    }
}

#[test]
fn focus_keeps_running_shell_details_available_in_the_running_panel() {
    let mut app = fixture();
    app.shells = vec![crate::shell::Shell {
        id: "sh_one".into(),
        owner: "ses_sheet".into(),
        session: "Atelier".into(),
        label: "Builder".into(),
        location: None,
        info: json!({"command":"cargo test","status":"running","time":{"started":1000}}),
    }];
    for size in [(80, 24), (120, 42), (160, 48)] {
        app.rail.tab = crate::rail::Tab::Changes;
        app.set_terminal_width(size.0);
        app.presentation_time = Some(12_000);
        let shown = screen(&app, size);
        assert!(
            !shown.contains("YCODING /") && !shown.contains("cargo test") && !shown.contains('☀'),
            "{shown}"
        );
        assert!(
            shown.contains("Background") && shown.contains("1 shell"),
            "{shown}"
        );
        app.rail.tab = crate::rail::Tab::Running;
        let inspect = |app: &App| {
            crate::rail::render(app, 64, 64.0, 40)
                .lines
                .into_iter()
                .map(|l| l.text)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let details = inspect(&app);
        for word in [
            "✦",
            "☀",
            "▂▃",
            "Builder",
            "cargo test",
            "11s",
            "↳ Team",
            "↳ Review",
        ] {
            assert!(details.contains(word), "{word} at {size:?}: {details}");
        }
        app.presentation_time = Some(14_000);
        assert!(inspect(&app).contains("13s"));
    }
    app.shells.clear();
    let shown = screen(&app, (160, 48));
    assert!(
        !shown.contains('☀') && !shown.contains("Builder"),
        "{shown}"
    );
}

#[test]
fn focus_recenters_with_the_rail_on_demand() {
    let size = (200, 50);
    let mut app = studio();
    app.sheets.view = View::Focus;
    let rows = crate::testing::grid(&view::frame(&app, size)).rows();
    let joined = rows.join("\n");
    assert!(rows.iter().all(|row| terminal::cell_width(row) <= size.0));
    assert!(rows[1].starts_with(" YCoding   "), "{joined}");
    assert!(
        rows[1].trim_end().contains("SANDBOXED") && terminal::cell_width(rows[1].trim_end()) > 180,
        "the top bar is centered in the track:\n{joined}"
    );
    let draft = rows
        .iter()
        .position(|row| row.contains("Message YCoding…"))
        .unwrap_or_else(|| panic!("the composer is a raised card:\n{joined}"));
    assert_eq!(
        rows[draft - 1]
            .chars()
            .collect::<Vec<_>>()
            .iter()
            .rposition(|cell| *cell == '▖'),
        Some(26 + 148 - 2),
        "the composer card is centered in the track under a rounded half-block cap:\n{joined}"
    );
    assert!(
        rows[draft - 1].starts_with(&format!("{}▗▄", " ".repeat(27))),
        "the cap opens on a quarter-block corner:\n{joined}"
    );
    assert!(
        !joined.contains("CONTEXT"),
        "no persistent rail beside the transcript:\n{joined}"
    );
    assert!(
        !rows.iter().any(|row| row.trim_start().starts_with("─────")),
        "no full-width rule above the composer:\n{joined}"
    );
    app.run(Command::Sidebar);
    let open = screen(&app, size);
    assert!(
        open.contains("CONTEXT"),
        "the rail opens on demand:\n{open}"
    );
}

fn long_session(units: usize) -> App {
    let mut app = fixture();
    app.transcript.messages = (0..units)
        .flat_map(|n| {
            [
                json!({"id": format!("u{n}"), "type": "user", "text": format!("Question {}", n + 1),
                    "time": {"created": 1_000 + n as u64 * 100}}),
                assistant(
                    &format!("a{n}"),
                    1_010 + n as u64 * 100,
                    Some(1_050 + n as u64 * 100),
                    json!([{"type": "text", "text": format!("Answer {}", n + 1)}]),
                ),
            ]
        })
        .collect();
    app.transcript.before = Some("cursor".into());
    app.sheets.view = View::Board;
    app
}

#[test]
fn long_sessions_draw_the_selected_unit_with_a_folio_and_offer_older_history() {
    for size in [(200, 50), (160, 48), (120, 40), (80, 24)] {
        let mut app = long_session(60);
        let rows = crate::testing::grid(&view::frame(&app, size)).rows();
        let board = rows.join("\n");
        assert!(
            rows.iter().all(|row| terminal::cell_width(row) <= size.0),
            "{size:?}"
        );
        assert_eq!(
            board.matches("PROMPT ").count(),
            if size.0 >= 120 { 2 } else { 1 },
            "one unit at {size:?}:\n{board}"
        );
        assert!(
            board.contains("Question 60") && board.contains("Answer 60"),
            "newest unit followed at {size:?}:\n{board}"
        );
        if size.0 >= 120 {
            assert!(
                board.contains("FOLIO")
                    && board.contains("Older history")
                    && board.contains("[60✓]"),
                "{size:?}:\n{board}"
            );
        }
        app.sheets.view = View::Timeline;
        let timeline = screen(&app, size);
        assert!(
            timeline.contains("Older history") && timeline.contains("Question 60"),
            "{size:?}:\n{timeline}"
        );
        assert!(
            timeline
                .lines()
                .all(|row| terminal::cell_width(row) <= size.0)
        );
    }
}

#[test]
fn the_timeline_steps_through_events_jumps_between_prompts_and_loads_older_history_at_the_top() {
    let size = (160, 48);
    let mut app = long_session(4);
    app.sheets.view = View::Timeline;
    let cursor = |app: &App| app.sheets.event.clone();
    let focused = |app: &App| {
        let board = crate::sheet_view::model(app);
        crate::sheet_view::focus(app, &board).and_then(|key| key.unit().map(str::to_owned))
    };
    assert_eq!(cursor(&app), None, "the Timeline follows the newest event");
    assert_eq!(focused(&app).as_deref(), Some("u3"));
    for (key, (unit, row)) in [
        (Key::Char('k'), ("u3", 1)),
        (Key::Up, ("u3", 0)),
        (Key::Char('k'), ("u2", 1)),
        (Key::Char('j'), ("u3", 0)),
        (Key::Down, ("u3", 1)),
        (Key::Char('h'), ("u3", 0)),
        (Key::Char('h'), ("u2", 0)),
        (Key::Char('l'), ("u3", 0)),
    ] {
        let label = format!("{key:?}");
        assert!(matches!(app.edit(key, size), Action::None), "{label}");
        assert_eq!(cursor(&app), Some((unit.to_owned(), row)), "{label}");
    }
    let _ = app.edit(Key::Char('k'), size);
    assert_eq!(
        focused(&app).as_deref(),
        Some("u2"),
        "the unit under the cursor is the one Focus opens"
    );
    let _ = app.edit(Key::Char('f'), size);
    assert_eq!(cursor(&app), None, "f follows the newest event again");
    for _ in 0..8 {
        let _ = app.edit(Key::Char('k'), size);
    }
    assert_eq!(cursor(&app), Some(("u0".into(), 0)));
    assert!(matches!(app.edit(Key::Char('k'), size), Action::Older));
    assert!(matches!(app.edit(Key::Char('h'), size), Action::Older));
    app.transcript.before = None;
    assert!(matches!(app.edit(Key::Char('k'), size), Action::None));
    assert_eq!(cursor(&app), Some(("u0".into(), 0)));
    for _ in 0..9 {
        let _ = app.edit(Key::Char('j'), size);
    }
    assert_eq!(
        cursor(&app),
        None,
        "stepping past the newest event follows again"
    );
}

#[test]
fn the_timeline_is_one_continuous_chronology_of_every_resident_prompt() {
    let size = (200, 52);
    let mut app = long_session(3);
    app.transcript.before = None;
    let command = "cargo test --locked -p ycoding-moq --test carrier -- --nocapture ".repeat(4);
    let mut parts = (0..40)
        .map(|n| {
            timed(
                &format!("t{n}"),
                "read",
                "completed",
                json!({"path": format!("src/file{n:02}.rs")}),
                2_000 + n,
                2_001 + n,
            )
        })
        .collect::<Vec<_>>();
    parts.push(timed(
        "sh",
        "bash",
        "completed",
        json!({"command": command}),
        2_100,
        2_200,
    ));
    parts.push(json!({"type": "text", "text": "Long answer"}));
    app.transcript.messages[3]["content"] = json!(parts);
    app.sheets.view = View::Timeline;
    let rows = the_timeline_text(&app, size);
    let joined = rows.join("\n");
    let header = |rows: &[String], n: usize| {
        rows.iter()
            .position(|row| row.contains('●') && row.contains(&format!("Question {n}")))
    };
    let newest = header(&rows, 3).unwrap_or_else(|| panic!("the newest prompt:\n{joined}"));
    let reply = rows
        .iter()
        .position(|row| row.contains("Long answer"))
        .unwrap_or_else(|| panic!("the previous prompt's events lead into the newest:\n{joined}"));
    assert!(reply < newest, "{joined}");
    assert!(
        rows[newest - 1].contains('┄'),
        "a rule separates the prompts:\n{joined}"
    );
    assert!(rows[newest + 2].contains("Answer 3"), "{joined}");
    assert!(
        !joined.contains("more steps") && !joined.contains("earlier steps"),
        "no event is folded away:\n{joined}"
    );
    let shell = rows
        .iter()
        .find(|row| row.contains("cargo test"))
        .unwrap_or_else(|| panic!("the shell event:\n{joined}"));
    let label = &shell[shell.find("cargo").unwrap()..];
    let label = &label[..label.find('…').expect("the command is cut short")];
    assert!(
        terminal::cell_width(label) < 64,
        "a command never dominates its row: {shell}"
    );

    for _ in 0..14 {
        let _ = app.edit(Key::Char('k'), size);
    }
    assert_eq!(app.sheets.event, Some(("u1".into(), 31)));
    let rows = the_timeline_text(&app, size);
    assert!(
        rows.iter().any(|row| row.contains("src/file30.rs")),
        "{}",
        rows.join("\n")
    );
    for _ in 0..20 {
        let _ = app.edit(Key::Char('k'), size);
    }
    let rows = the_timeline_text(&app, size);
    let joined = rows.join("\n");
    assert!(
        joined.contains("src/file10.rs") && !joined.contains("src/file35.rs"),
        "the view scrolls inside a long prompt:\n{joined}"
    );
    let body = view::board_rows(&app, size);
    let _ = app.edit(
        Key::Wheel {
            up: false,
            row: body.start + 10,
            col: 60,
        },
        size,
    );
    assert_eq!(
        app.sheets.event,
        Some(("u1".into(), 14)),
        "the wheel moves three events"
    );
    assert_eq!(app.draft.text(), "");
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert_eq!(app.sheets.view, View::Focus);
    assert_eq!(
        app.transcript
            .anchor
            .as_ref()
            .map(|anchor| anchor.id.as_str()),
        Some("a1"),
        "Enter opens Focus at the event under the cursor"
    );
}

#[test]
fn gate_keys_act_only_where_the_gate_card_shows_them() {
    let size = (140, 40);
    let mut app = fixture();
    permission(
        &mut app,
        json!({"id":"per_once","action":"read","resources":["notes/sample.md"]}),
    );
    app.sheets.view = View::Timeline;
    let timeline = the_timeline_text(&app, size).join("\n");
    assert!(
        !timeline.contains("Allow once"),
        "no gate keys on the Timeline:\n{timeline}"
    );
    assert!(matches!(app.edit(Key::Char('y'), size), Action::None));
    assert!(matches!(app.edit(Key::Char('n'), size), Action::None));
    assert!(app.decision_draft.is_none());
    assert!(
        app.decisions
            .iter()
            .any(|request| request.identity.id() == "per_once")
    );
    app.sheets.view = View::Board;
    let board = the_timeline_text(&app, size).join("\n");
    assert!(
        board.contains("[y] Allow once"),
        "the gate card on the Board names its key:\n{board}"
    );
}

/// A capture scene: the fixture for one surface, themed, at its moment in time.
fn scene(kind: &str, light: bool) -> App {
    let mut app = match kind {
        "landing" => home(),
        "gates" => three_gates(),
        _ => atelier_rich(),
    };
    app.sheets.view = match kind {
        "focus" | "live" => View::Focus,
        "timeline" => View::Timeline,
        _ => View::Board,
    };
    if kind == "live" {
        app.rail.changes = Some(true);
    }
    if kind == "focus" {
        app.dock_live_decision();
    }
    if let Some(command) = page_command(kind) {
        let _ = app.run(command);
        seed_page(&mut app, kind);
    }
    app.presentation_time = Some(0);
    app.system_light = light;
    if !light {
        app.apply_settings(crate::settings::Settings::with(
            json!({"theme": {"name": "ycoding", "mode": "dark"}}),
        ));
    }
    app
}

/// Gives a page scene the data its runtime reads would bring.
fn seed_page(app: &mut App, kind: &str) {
    match kind {
        "mcp" => {
            app.mcp = vec![
                json!({"name": "browser", "status": {"status": "connected"}}),
                json!({"name": "github", "status": {"status": "needs_auth"}}),
                json!({"name": "linear", "status": {"status": "failed",
                    "error": "spawn npx ENOENT: the linear-mcp command was not found on PATH while starting the server."}}),
                json!({"name": "local-db", "status": {"status": "disabled"}}),
                json!({"name": "search", "status": {"status": "pending"}}),
            ];
            if let Modal::Mcp(state) = &mut app.modal {
                state.select.selected = 2;
            }
        }
        "skills" => crate::skills::settle(
            app,
            vec![
                json!({"id": "review", "name": "review", "activatedBy": "tool", "state": "active",
                    "content": "Review the change for correctness, tests and docs.\nReport findings by severity.",
                    "conflicts": [], "declarations": {"skills": [], "instructions": []}}),
                json!({"id": "deploy", "name": "deploy", "activatedBy": "reference", "state": "active",
                    "content": "Deploy.", "conflicts": [{"type": "instruction", "id": "deploy"}],
                    "declarations": {"skills": [], "instructions": []}}),
                json!({"id": "notes", "name": "notes", "activatedBy": "tool", "state": "inactive",
                    "inactiveReason": "compacted", "content": "", "conflicts": [],
                    "declarations": {"skills": [], "instructions": []}}),
            ],
            vec![("review".into(), "Project".into())],
        ),
        "team" => {
            let owner = app.id.clone().unwrap_or_default();
            let mut swarm =
                crate::board::RailSwarm::new("proj_swarm".into(), owner.clone(), owner.clone());
            swarm.dirty = false;
            swarm.settle(Ok(json!({"groupID": "proj_swarm", "nodes": [
                {"sessionID": owner, "title": "Release checklist", "role": "master", "state": "running"},
                {"sessionID": "ses_notes", "parentSessionID": owner, "title": "Review notes", "role": "subagent", "state": "running"},
                {"sessionID": "ses_verify", "parentSessionID": owner, "title": "Verify", "role": "subagent", "state": "completed"},
            ]})));
            app.attention.masters = Some(vec![owner]);
            app.rail_swarm = Some(swarm);
        }
        _ => {}
    }
}

/// The command that opens a management page scene.
fn page_command(kind: &str) -> Option<Command> {
    Some(match kind {
        "settings" => Command::Settings,
        "system" => Command::Status,
        "mcp" => Command::Mcp,
        "team" => Command::Swarm,
        "skills" => Command::SessionSkills,
        "memory" => Command::SessionMemory,
        "projects" => Command::Projects,
        "workspaces" => Command::Workspaces,
        "usage" => Command::Usage,
        "models" => Command::Models,
        "sessions" => Command::Sessions,
        "dots" => Command::Dots,
        "providers" => Command::Connect,
        _ => return None,
    })
}

#[test]
fn atelier_scenes_render_and_capture() {
    let needles: [(&str, &[&str]); 19] = [
        (
            "landing",
            &[
                "Good evening.",
                "Explain this repo",
                "RECENT SESSIONS",
                "Message YCoding…",
            ],
        ),
        (
            "board",
            &[
                "MINIMAP",
                "APPROVAL GATE",
                "FOLIO",
                "PROMPT",
                "Clear the stale",
            ],
        ),
        ("focus", &["Permission · bash", "Clear the stale benchmark"]),
        ("live", &["Working", "to interrupt", "Running"]),
        ("timeline", &["TIMELINE", "├──╮", "├──╯", "✕", "needs you"]),
        ("gates", &["APPROVAL GATE", "▸"]),
        ("settings", &["YCoding / Settings"]),
        ("system", &["YCoding / System"]),
        ("mcp", &["YCoding / MCP"]),
        ("team", &["YCoding / Team"]),
        ("skills", &["YCoding / Skills"]),
        ("memory", &["YCoding / Memory"]),
        ("projects", &["YCoding / Projects"]),
        ("workspaces", &["YCoding / Workspaces"]),
        ("usage", &["YCoding / Usage"]),
        ("models", &["Model"]),
        ("sessions", &["Session"]),
        ("dots", &["YCoding / Dots"]),
        ("providers", &["YCoding / Providers"]),
    ];
    let (mut pages, mut problems) = (Vec::new(), Vec::new());
    for size in [(200, 52), (160, 48)] {
        for light in [false, true] {
            let theme = if light { "daylight" } else { "dark" };
            for (kind, needles) in &needles {
                let grid = crate::testing::grid(&view::frame(&scene(kind, light), size));
                let rows = grid.rows();
                let joined = rows.join("\n");
                let mut check = |held: bool, what: &str| {
                    if !held {
                        problems.push(format!("{kind} {size:?} {theme}: {what}:\n{joined}"));
                    }
                };
                for needle in *needles {
                    check(joined.contains(needle), &format!("missing {needle:?}"));
                }
                check(
                    rows.iter().all(|row| terminal::cell_width(row) <= size.0),
                    "a row overflows",
                );
                let bar = 1;
                check(rows[0].trim().is_empty(), "blank chrome above the wordmark");
                check(
                    rows[bar].contains("SANDBOXED")
                        && rows[bar].starts_with(" YCoding ")
                        && (rows[bar + 1].contains("Projects")
                            || rows[bar + 1].chars().all(|cell| matches!(cell, ' ' | '▔'))),
                    "one top bar row over the page links or the desk row that rules the active tab",
                );
                check(
                    rows[size.1 - crate::atelier::bar_rows(size.1)]
                        .trim()
                        .is_empty()
                        && rows[size.1 - crate::atelier::bar_rows(size.1) + 1].contains("commands"),
                    "a chrome padding row over the status footer",
                );
                pages.push((
                    format!("{kind}-{}x{}-{theme}", size.0, size.1),
                    size,
                    grid_body(&grid),
                ));
            }
        }
    }
    if let Ok(dir) = std::env::var("YCODING_CAPTURE_ATELIER_DIR") {
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).unwrap();
        for (name, size, body) in pages {
            std::fs::write(dir.join(format!("{name}.html")), grid_page(size, &body)).unwrap();
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    let Ok(dir) = std::env::var("YCODING_CAPTURE_ATELIER_FRAMES") else {
        return;
    };
    let size = (200, 52);
    let write = |name: &str, index: usize, app: &App| {
        let dir = std::path::Path::new(&dir).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let grid = crate::testing::grid(&view::frame(app, size));
        std::fs::write(
            dir.join(format!("frame-{index:03}.html")),
            grid_page(size, &grid_body(&grid)),
        )
        .unwrap();
    };
    let breath = crate::ink::BREATHE_MS / STEP;
    for light in [false, true] {
        let theme = if light { "daylight" } else { "dark" };
        for step in 0..=86u64 {
            let mut app = scene("landing", light);
            app.home_intro.started = Some(1_000_000);
            app.presentation_time = Some(1_000_000 + step * 100);
            write(&format!("landing-intro-{theme}"), step as usize, &app);
        }
        let shimmer = crate::ink::SHIMMER_SWEEP_MS / STEP;
        for frame in 0..shimmer {
            let mut app = scene("live", light);
            app.presentation_time = Some(frame * STEP);
            write(&format!("live-{theme}"), frame as usize, &app);
        }
        for kind in ["timeline", "gates"] {
            for tick in 0..breath {
                let mut app = scene(kind, light);
                app.presentation_time = Some(tick * STEP);
                write(&format!("{kind}-{theme}"), tick as usize, &app);
            }
        }
    }
}

/// A terminal-accurate HTML page of a frame: block elements fill exact half cells and
/// box-drawing strokes reach the cell edges, as terminal emulators draw them.
fn grid_body(grid: &crate::testing::Grid) -> String {
    let hex = |color: iocraft::Color, fallback: &str| match color {
        iocraft::Color::Rgb { r, g, b } => format!("#{r:02x}{g:02x}{b:02x}"),
        _ => fallback.to_owned(),
    };
    let mut body = String::new();
    for y in 0..grid.height {
        body.push_str("<div class=r>");
        for cell in grid.row(y) {
            let (fg, bg) = (hex(cell.fg, "#888888"), hex(cell.bg, "#000000"));
            let symbol = cell.symbol();
            let block = match symbol {
                "▀" => Some(format!("linear-gradient({fg} 50%,{bg} 50%)")),
                "▄" => Some(format!("linear-gradient({bg} 50%,{fg} 50%)")),
                "▌" => Some(format!("linear-gradient(90deg,{fg} 50%,{bg} 50%)")),
                "▐" => Some(format!("linear-gradient(90deg,{bg} 50%,{fg} 50%)")),
                "█" => Some(fg.clone()),
                "▗" | "▖" | "▝" | "▘" => {
                    let (left, right) = if matches!(symbol, "▗" | "▝") {
                        (&bg, &fg)
                    } else {
                        (&fg, &bg)
                    };
                    let top = if matches!(symbol, "▝" | "▘") {
                        "0"
                    } else {
                        "100%"
                    };
                    Some(format!(
                        "linear-gradient(90deg,{left} 50%,{right} 50%) 0 {top}/100% 50% no-repeat,{bg}"
                    ))
                }
                _ => None,
            };
            if let Some(fill) = block {
                body.push_str(&format!("<span style=\"background:{fill}\"> </span>"));
                continue;
            }
            let boxed = symbol
                .chars()
                .next()
                .is_some_and(|glyph| ('\u{2500}'..='\u{257f}').contains(&glyph));
            body.push_str(&format!(
                "<span{} style=\"color:{fg};background:{bg}{}\">{}</span>",
                if boxed { " class=b" } else { "" },
                if cell.bold { ";font-weight:700" } else { "" },
                symbol
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            ));
        }
        body.push_str("</div>");
    }
    body
}

fn grid_page(size: (usize, usize), body: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><style>body{{margin:0;font:14px/17px Menlo,monospace}}.r{{display:flex;height:17px}}.r span{{display:inline-block;width:1ch;height:17px;white-space:pre;text-align:center;overflow:visible}}.r span.b{{transform:scaleY(1.22)}}</style><body data-cols={} data-rows={}>{body}</body>",
        size.0, size.1
    )
}

#[test]
fn pending_gates_wear_a_breathing_bar_and_a_soft_title_band_without_a_frame() {
    let size = (200, 52);
    let still = |app: &mut App| {
        app.apply_settings(crate::settings::Settings::with(
            json!({"theme": {"name": "ycoding", "mode": "dark"}, "animations": false}),
        ));
    };
    let live = |app: &mut App| {
        app.system_light = false;
        app.apply_settings(crate::settings::Settings::with(
            json!({"theme": {"name": "ycoding", "mode": "dark"}}),
        ));
    };
    let render = |setup: &dyn Fn(&mut App), tick: u64| {
        let mut app = at_time(setup, tick * STEP);
        let frame = view::frame(&app, size);
        app.presentation_time = None;
        crate::testing::grid(&frame)
    };
    let cells = |grid: &crate::testing::Grid| {
        (0..grid.height)
            .flat_map(|y| (0..grid.width).map(move |x| (x as u16, y as u16)))
            .collect::<Vec<_>>()
    };
    let wire = |grid: &crate::testing::Grid| {
        cells(grid)
            .into_iter()
            .find(|at| {
                grid[*at].bold
                    && grid[*at]
                        .symbol()
                        .chars()
                        .any(|glyph| ('\u{2801}'..='\u{28ff}').contains(&glyph))
            })
            .expect("a pending wire dot")
    };
    let bars = |grid: &crate::testing::Grid| {
        let ink = grid[wire(grid)].fg;
        cells(grid)
            .into_iter()
            .filter(|at| grid[*at].symbol() == "▌" && grid[*at].fg == ink)
            .collect::<Vec<_>>()
    };
    let soft = crate::message::REMOVED_GUTTER;
    let dimmed = crate::dialog::dim_by(crate::dialog::style(soft, soft, false), 150)
        .background_color
        .unwrap();
    let (soft, dimmed) = (format!("{soft:?}"), format!("{dimmed:?}"));
    let titles = |grid: &crate::testing::Grid, band: &str| {
        bars(grid)
            .into_iter()
            .filter(|at| format!("{:?}", grid[(at.0 + 1, at.1)].bg) == band)
            .count()
    };

    let bright = render(&live, 0);
    let dim = render(&live, DIM / STEP + 1);
    for symbol in ["┏", "┓", "┗", "┛", "┃", "━━━━━━━━"] {
        assert!(
            !bright.rows().iter().any(|row| row.contains(symbol)),
            "no frame around a gate: {symbol}"
        );
    }
    assert_eq!(
        titles(&bright, &soft),
        3,
        "one soft title band per pending gate"
    );
    assert_eq!(titles(&dim, &dimmed), 3, "the band breathes with the wire");
    for at in bars(&bright) {
        assert!(!bright[at].bold, "the state bar is a plain block");
        assert_ne!(bright[at].fg, dim[at].fg, "the bar breathes");
        assert_eq!(dim[at].fg, dim[wire(&dim)].fg, "dim phase matches the wire");
    }

    let held = render(&still, 0);
    let later = render(&still, 4);
    assert!(!bars(&held).is_empty());
    for at in bars(&held) {
        assert_eq!(held[at].fg, later[at].fg, "animations off draw a still bar");
        assert_eq!(held[at].fg, bright[at].fg);
    }

    let mut app = three_gates();
    live(&mut app);
    app.presentation_time = Some(0);
    app.establish_decisions(decision::Kind::Permission, Vec::new());
    let fewer = crate::testing::grid(&view::frame(&app, size));
    assert_eq!(titles(&fewer, &soft), 2, "a settled gate loses its band");

    crate::sheet_view::painted::reset();
    let plain = render(&live, 0);
    let record = crate::sheet_view::painted::take();
    let plain_later = render(&live, 4);
    let gate = plain[wire(&plain)].fg;
    let origin = view::board_rows(&app, size).start as isize;
    let tops = record
        .sheets
        .iter()
        .filter_map(|(x, y, ..)| {
            let at = (u16::try_from(*x).ok()?, u16::try_from(*y + origin).ok()?);
            plain.cell(at).filter(|cell| cell.fg != gate)?;
            Some(at)
        })
        .collect::<Vec<_>>();
    assert!(!tops.is_empty());
    for at in tops {
        assert_eq!(
            (plain[at].fg, plain[at].bg),
            (plain_later[at].fg, plain_later[at].bg),
            "ordinary sheets do not glow"
        );
    }
}

#[test]
fn the_pending_gate_loop_moves_every_step_and_repeats_after_one_breath() {
    let size = (200, 52);
    let loop_ticks = crate::ink::BREATHE_MS / STEP;
    for light in [false, true] {
        let theme = if light { "daylight" } else { "dark" };
        let frame = |tick: u64| {
            let mut app = three_gates();
            app.presentation_time = Some(tick * STEP);
            app.system_light = light;
            if !light {
                app.apply_settings(crate::settings::Settings::with(
                    json!({"theme": {"name": "ycoding", "mode": "dark"}}),
                ));
            }
            crate::testing::grid(&view::frame(&app, size))
        };
        let frames = (0..=loop_ticks).map(frame).collect::<Vec<_>>();
        for pair in frames.windows(2) {
            assert_ne!(
                pair[0].rows(),
                pair[1].rows(),
                "{theme}: a tick changes the wires"
            );
        }
        assert_eq!(
            grid_body(&frames[0]),
            grid_body(&frames[loop_ticks as usize]),
            "{theme}: march and breath repeat together"
        );
        if let Ok(dir) = std::env::var("YCODING_CAPTURE_ATELIER_FRAMES") {
            let dir = std::path::Path::new(&dir).join(theme);
            std::fs::create_dir_all(&dir).unwrap();
            for (tick, grid) in frames.iter().take(loop_ticks as usize).enumerate() {
                std::fs::write(
                    dir.join(format!("frame-{tick:03}.html")),
                    grid_page(size, &grid_body(grid)),
                )
                .unwrap();
            }
        }
    }
}

#[test]
fn board_prompt_sheet_carries_its_real_image_inside_its_own_bounds() {
    use crate::graphics::{
        Picture,
        decode::tests::{png_bytes, solid},
    };
    let digest = "a".repeat(64);
    let mut app = fixture();
    app.transcript.messages[3]["files"] = json!([
        {"name":"notes.txt","mime":"text/plain"},
        {"name":"chart.png","mime":"image/png","content":{"digest":digest}},
    ]);
    app.sheets.view = View::Board;
    let slices = |app: &App, size| {
        let frame = view::frame(app, size);
        let rows = crate::testing::grid(&frame).rows();
        let images = frame
            .lines
            .iter()
            .enumerate()
            .flat_map(|(row, line)| line.images.iter().map(move |slice| (row, slice.clone())))
            .collect::<Vec<_>>();
        (rows, images)
    };
    let (rows, images) = slices(&app, (160, 48));
    let top = rows
        .iter()
        .position(|row| row.contains("PROMPT"))
        .expect("prompt 2 sheet");
    let footer = rows
        .iter()
        .skip(top)
        .position(|row| row.contains("└ 0 steps") || row.contains("└ 1 step"))
        .map(|offset| top + offset)
        .expect("prompt footer");
    assert_eq!(images.len(), crate::sheet_view::PHOTO_ROWS, "{images:?}");
    assert!(images.iter().all(|(row, slice)| {
        (top + 1..footer).contains(row)
            && &*slice.label == "chart.png"
            && slice.picture == Picture::Attachment(digest.clone())
            && usize::from(slice.col + slice.cols) <= 160
    }));
    assert!(app.pictures.take_wanted().contains(&digest));
    assert!(
        rows.iter()
            .any(|row| row.contains("@chart.png") && !row.contains("[@chart.png]")),
        "the file reference stays beside the image as plain text:\n{}",
        rows.join("\n")
    );

    app.pictures.scope(Some("ses_sheet"));
    app.pictures.loaded_for(
        "ses_sheet",
        digest.clone(),
        Ok(png_bytes(&solid(8, 4, [200, 40, 40, 255]))),
    );
    let (_, ready) = slices(&app, (160, 48));
    assert_eq!(ready.len(), crate::sheet_view::PHOTO_ROWS);
    assert!(
        ready
            .iter()
            .all(|(_, slice)| matches!(slice.picture, Picture::Ready(_)))
    );

    let (_, short) = slices(&app, (160, 24));
    assert!(short.is_empty(), "no room for an image at 160x24");
    let (_, plain) = slices(&fixture(), (160, 48));
    assert!(plain.is_empty(), "no attachment, no image");
}

fn three_gates() -> App {
    let mut app = fixture();
    app.transcript.messages[4]["content"][1]["name"] = json!("subagent");
    app.transcript.messages[4]["content"][1]["state"]["structured"] =
        json!({"sessionID": "ses_child"});
    app.transcript.messages[4]["content"][1]["state"]["input"] =
        json!({"agent": "explore", "description": "Check the bound"});
    permission(
        &mut app,
        json!({"id":"per_root","action":"bash","resources":["rm -rf target/tmp"]}),
    );
    app.establish_decisions(
        decision::Kind::Guardrail,
        vec![
            decision::Pending::parse(
                decision::Kind::Guardrail,
                "ses_sheet",
                &json!({"id":"grq_root","sessionID":"ses_sheet","action":"shell",
                    "reason":"Review the command","resources":["echo done"]}),
            )
            .unwrap(),
        ],
    );
    app.establish_decisions(
        decision::Kind::ChildQuestion,
        vec![
            decision::Pending::parse(
                decision::Kind::ChildQuestion,
                "ses_sheet",
                &json!({"sessionID":"ses_child","parentID":"ses_sheet",
                    "question":{"id":"ques_child","text":"Which path?"}}),
            )
            .unwrap(),
        ],
    );
    app.sheets.view = View::Board;
    app
}

fn at_time(setup: &dyn Fn(&mut App), time: u64) -> App {
    let mut app = three_gates();
    setup(&mut app);
    app.presentation_time = Some(time);
    app
}

#[test]
fn every_pending_decision_gets_a_gate_wired_to_the_sheet_that_raised_it() {
    let mut app = three_gates();
    let board = crate::sheet_view::model(&app);
    let pending = |board: &crate::sheet::Board| {
        board
            .wires
            .iter()
            .filter(|wire| wire.tone == crate::sheet::Tone::Pending)
            .map(|wire| (wire.from.clone(), wire.to.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(board.gates.len(), 3);
    assert_eq!(
        pending(&board),
        [
            (
                crate::sheet::Key::Agent("u2".into()),
                crate::sheet::Key::Gate(gate_identity(&app, "per_root"))
            ),
            (
                crate::sheet::Key::Agent("u2".into()),
                crate::sheet::Key::Gate(gate_identity(&app, "grq_root"))
            ),
            (
                crate::sheet::Key::Child("u2".into(), "ses_child".into()),
                crate::sheet::Key::Gate(gate_identity(&app, "ques_child"))
            ),
        ]
    );
    app.establish_decisions(decision::Kind::Permission, Vec::new());
    let board = crate::sheet_view::model(&app);
    assert_eq!(board.gates.len(), 2);
    assert_eq!(
        pending(&board)
            .into_iter()
            .map(|(_, to)| to)
            .collect::<Vec<_>>(),
        [
            crate::sheet::Key::Gate(gate_identity(&app, "grq_root")),
            crate::sheet::Key::Gate(gate_identity(&app, "ques_child"))
        ]
    );
}

#[test]
fn box_wires_read_as_dashes_marching_toward_an_arrowhead_on_their_gate() {
    let size = (200, 52);
    let boxed = |app: &mut App| {
        app.apply_settings(crate::settings::Settings::with(
            json!({"terminal": {"braille": false}}),
        ));
    };
    let render = |time: u64| {
        crate::sheet_view::painted::reset();
        let app = at_time(&boxed, time);
        let frame = view::frame(&app, size);
        (
            crate::testing::grid(&frame),
            crate::sheet_view::painted::take(),
        )
    };
    let (first, record) = render(1_000);
    let (same_step, _) = render(1_100);
    assert_eq!(first.rows(), same_step.rows(), "no change inside one step");
    assert_eq!(record.paths.len(), 3, "one curved wire per pending gate");
    assert!(
        record.paths.iter().flatten().all(|(_, row)| *row >= 2),
        "the caption row is outside the wire plane"
    );
    let origin = view::board_rows(&at_time(&boxed, 1_000), size).start as isize;
    let glyph = |grid: &crate::testing::Grid, cell: (usize, isize)| {
        grid.cell((cell.0 as u16, (cell.1 + origin) as u16))
            .map(|cell| cell.symbol().to_owned())
            .unwrap_or_default()
    };
    let mut checked = 0;
    for step in 0..3u64 {
        let (before, record) = render(1_000 + step * STEP);
        let (after, _) = render(1_000 + (step + 1) * STEP);
        let covered = |cell: &(usize, isize)| {
            record.sheets.iter().any(|(x, y, width, height)| {
                (*x..x + width).contains(&cell.0) && (*y..y + *height as isize).contains(&cell.1)
            })
        };
        let shared = |cell: &(usize, isize)| {
            record
                .paths
                .iter()
                .filter(|path| path.contains(cell))
                .count()
                > 1
        };
        for path in &record.paths {
            for index in 1..path.len() - 1 {
                let straight = |at: usize| {
                    path[at].1 == path[at - 1].1 && path[at].1 == path[at + 1].1
                        || path[at].0 == path[at - 1].0 && path[at].0 == path[at + 1].0
                };
                if index < 2
                    || !straight(index)
                    || !straight(index - 1)
                    || shared(&path[index])
                    || shared(&path[index - 1])
                    || covered(&path[index])
                    || covered(&path[index - 1])
                {
                    continue;
                }
                checked += 1;
                assert_eq!(
                    glyph(&after, path[index]),
                    glyph(&before, path[index - 1]),
                    "step {step}: the dash offset advances one cell toward the gate at path cell {index}"
                );
            }
        }
    }
    assert!(checked >= 40, "straight runs were compared: {checked}");
    let rows = first.rows();
    assert!(
        rows.iter().any(|row| row.contains("╌")) && rows.iter().any(|row| row.contains("╭")),
        "dashes with rounded corners"
    );
    for title in [
        "Permission request",
        "Guardrail review",
        "Subagent question",
    ] {
        let line = rows.iter().find(|line| line.contains(title)).unwrap();
        let arrow = line
            .find('▶')
            .unwrap_or_else(|| panic!("no arrowhead on {title}"));
        assert!(arrow < line.find(title).unwrap(), "{line}");
    }
}

#[test]
fn braille_wires_are_the_default_ink_and_their_dashes_march_toward_the_gate() {
    let size = (200, 52);
    let braille = |glyph: char| ('\u{2801}'..='\u{28ff}').contains(&glyph);
    let shown = screen(&at_time(&|_| {}, 1_000), size);
    assert!(shown.chars().any(braille), "{shown}");
    assert!(
        !shown.contains('╌'),
        "no box dashes while braille is on:\n{shown}"
    );
    assert_ne!(
        screen(&at_time(&|_| {}, 1_000), size),
        screen(&at_time(&|_| {}, 1_000 + STEP), size),
        "the dots move on a tick"
    );

    let curve = crate::wires::sweep((10, 10), (60, 30), 7, 0);
    let starts = |shift: f64| curve.dash_starts(shift);
    let (now, next) = (starts(0.0), starts(crate::wires::SPEED));
    assert!(now.len() >= 6, "{now:?}");
    for start in now.iter().filter(|at| **at < curve.length() - 12.0) {
        assert!(
            next.iter()
                .any(|at| (at - start - crate::wires::SPEED).abs() < 0.5),
            "a dash starting at {start} advances by {} toward the gate: {next:?}",
            crate::wires::SPEED
        );
    }
}

#[test]
fn each_pending_wire_fans_out_from_its_raiser_on_its_own_curve_and_phase() {
    let size = (200, 52);
    crate::sheet_view::painted::reset();
    let app = at_time(&|_| {}, 0);
    view::frame(&app, size);
    let record = crate::sheet_view::painted::take();
    let [first, second, third] = &record.paths[..] else {
        panic!("three wires: {}", record.paths.len());
    };
    assert_eq!(first[0], second[0], "wires from one raiser share an origin");
    assert_ne!(first[0], third[0]);
    assert!(
        first.last().unwrap().1 < second.last().unwrap().1
            && second.last().unwrap().1 < third.last().unwrap().1,
        "end points are distinct and ordered like the gates"
    );
    assert_ne!(first, second);
    for path in [first, second, third] {
        let (start, end) = (path[0], *path.last().unwrap());
        assert!(
            record
                .sheets
                .iter()
                .any(|(x, y, width, height)| start.0 == x + width
                    && (*y..y + *height as isize).contains(&start.1)),
            "{path:?} leaves a raiser's right edge"
        );
        assert!(
            record
                .sheets
                .iter()
                .any(|(x, y, _, height)| end.0 + 2 == *x
                    && (*y..y + *height as isize).contains(&end.1)),
            "{path:?} ends at a gate's left edge"
        );
        let (low, high) = (start.1.min(end.1), start.1.max(end.1));
        assert!(
            path.iter()
                .all(|cell| (low - 4..=high + 4).contains(&cell.1)),
            "no loop above or below the board"
        );
    }
    let phases = ["per_root", "grq_root", "ques_child"].map(|id| {
        crate::wires::seed(&format!(
            "{:?}",
            crate::sheet::Key::Gate(gate_identity(&app, id))
        )) % 8
    });
    assert!(
        phases.iter().any(|phase| *phase != phases[0]),
        "each wire runs on its own phase: {phases:?}"
    );
}

#[test]
fn gate_bands_breathe_between_two_intensities_and_wires_carry_no_halo() {
    let size = (200, 52);
    let halos = |time: u64| {
        let app = at_time(&|app| app.system_light = false, time);
        let frame = view::frame(&app, size);
        let mut counts = std::collections::BTreeMap::new();
        for line in &frame.lines {
            for (style, text) in terminal::cells(line, size.0) {
                if text == " "
                    && let Some(color) = style.background_color
                {
                    *counts.entry(format!("{color:?}")).or_insert(0usize) += 1;
                }
            }
        }
        (counts, frame)
    };
    let soft = crate::message::REMOVED_GUTTER;
    let dimmed = crate::dialog::dim_by(crate::dialog::style(soft, soft, false), 150)
        .background_color
        .unwrap();
    let (soft, dimmed) = (format!("{soft:?}"), format!("{dimmed:?}"));
    let bright = halos(0);
    let dim = halos(DIM + STEP);
    assert_ne!(bright.1, dim.1, "the glow breathes");
    let count = |counts: &std::collections::BTreeMap<String, usize>, key: &str| {
        counts.get(key).copied().unwrap_or(0)
    };
    assert!(count(&bright.0, &soft) > count(&dim.0, &soft));
    assert_eq!(count(&bright.0, &dimmed), 0, "{:?}", bright.0);
    assert!(count(&dim.0, &dimmed) > 0, "{:?}", dim.0);
    assert_eq!(
        bright.1,
        halos(crate::ink::BREATHE_MS).1,
        "breath and march repeat together"
    );
    for line in &bright.1.lines {
        let banded = terminal::cells(line, size.0).iter().any(|(style, _)| {
            style
                .background_color
                .is_some_and(|color| format!("{color:?}") == soft)
        });
        assert!(
            !banded || line.text.contains('▌'),
            "only a gate's title row is banded; wires carry no halo: {}",
            line.text
        );
    }
}

#[test]
fn the_board_animates_only_while_a_pending_wire_is_on_screen() {
    let size = (200, 52);
    let steady = |setup: &dyn Fn(&mut App)| {
        let at = |time: u64| view::frame(&at_time(setup, time), size).lines[1..size.1 - 6].to_vec();
        at(0) == at(250) && at(0) == at(1_000) && at(0) == at(2_250)
    };
    assert!(!steady(&|_| {}), "pending wire in the active Board moves");

    let off = |app: &mut App| {
        app.apply_settings(crate::settings::Settings::with(
            json!({"animations": false}),
        ));
    };
    assert!(steady(&off), "animations off draws a static line");
    let shown = screen(&at_time(&off, 0), size);
    assert!(
        shown
            .chars()
            .any(|glyph| ('\u{2801}'..='\u{28ff}').contains(&glyph))
            && shown.contains('▶'),
        "{shown}"
    );

    assert!(
        steady(&|app| app.sheets.view = View::Focus),
        "an inactive Board does not animate"
    );
    assert!(
        !steady(&|app| app.sheets.view = View::Timeline),
        "a pending gate on the active Timeline breathes"
    );
    assert!(
        steady(&|app| {
            app.sheets.view = View::Timeline;
            for kind in [
                decision::Kind::Permission,
                decision::Kind::Guardrail,
                decision::Kind::ChildQuestion,
            ] {
                app.establish_decisions(kind, Vec::new());
            }
        }),
        "a settled Timeline is still"
    );
    assert!(
        steady(&|app| {
            app.sheets.unit = Some("u1".into());
            app.sheets.focus = Some(crate::sheet::Key::Prompt("u1".into()));
            app.sheets.pinned = true;
        }),
        "the pending unit is not on screen"
    );
    assert!(
        steady(&|app| {
            for kind in [
                decision::Kind::Permission,
                decision::Kind::Guardrail,
                decision::Kind::ChildQuestion,
            ] {
                app.establish_decisions(kind, Vec::new());
            }
        }),
        "nothing pending, nothing moves"
    );
}

#[test]
fn only_the_active_view_is_computed() {
    let size = (160, 48);
    let built = |view: View| {
        crate::sheet::probe::reset();
        let mut app = studio();
        app.sheets.view = view;
        crate::sheet::probe::reset();
        let _ = view::frame(&app, size);
        (
            crate::sheet::probe::count("board"),
            crate::sheet::probe::count("timeline"),
        )
    };
    let (board, timeline) = built(View::Board);
    assert!(board >= 1 && timeline == 0, "{board} {timeline}");
    let (board, timeline) = built(View::Timeline);
    assert!(board == 0 && timeline >= 1, "{board} {timeline}");
    let (board, timeline) = built(View::Focus);
    assert!(board == 0 && timeline == 0, "{board} {timeline}");
}

#[test]
fn views_switch_from_focus_while_the_draft_keeps_its_text() {
    use crate::terminal::Key as Input;
    let size = (160, 48);
    for draft in ["", "half a thought"] {
        let strokes: [(&str, Vec<Input>, View); 5] = [
            (
                "leader 1",
                vec![Input::Ctrl('x'), Input::Char('1')],
                View::Board,
            ),
            (
                "leader 3",
                vec![Input::Ctrl('x'), Input::Char('3')],
                View::Timeline,
            ),
            (
                "leader 2",
                vec![Input::Ctrl('x'), Input::Char('2')],
                View::Focus,
            ),
            (
                "alt+1",
                crate::terminal::decode_input(b"\x1b[49;3u"),
                View::Board,
            ),
            (
                "leader tab",
                vec![Input::Ctrl('x'), Input::Tab],
                View::Focus,
            ),
        ];
        for (name, keys, expected) in strokes {
            let mut app = fixture();
            app.sheets.view = View::Focus;
            app.draft.insert(draft);
            if name == "leader tab" {
                app.sheets.view = View::Board;
            }
            for key in keys {
                app.edit(key, size);
            }
            assert_eq!(app.sheets.view, expected, "{name} with draft {draft:?}");
            assert_eq!(app.draft.text(), draft, "{name} left the draft alone");
        }
    }
    let mut app = fixture();
    app.sheets.view = View::Focus;
    app.edit(Input::Char('1'), size);
    assert_eq!(app.sheets.view, View::Focus);
    assert_eq!(app.draft.text(), "1", "bare digits still type in Focus");
}

/// Every whitespace run inside the status row is a single space within an item or the 3-column
/// gap between items; only the fill between the left and right groups is wider.
fn gaps(text: &str) -> Vec<usize> {
    let mut runs = Vec::new();
    let mut run = 0;
    for glyph in text.trim().chars() {
        if glyph == ' ' {
            run += 1;
        } else if run > 0 {
            runs.push(run);
            run = 0;
        }
    }
    let widest = runs.iter().copied().max().unwrap_or(0);
    if let Some(at) = runs.iter().position(|run| *run == widest) {
        runs.remove(at);
    }
    runs
}

#[test]
fn the_status_footer_reports_context_and_cache_only_when_reported() {
    for size in [(200, 52), (160, 48), (110, 50), (80, 24)] {
        let mut app = fixture();
        app.sheets.view = View::Focus;
        let status = |app: &App| {
            view::session_frame(app, size, "local", None, 0).lines
                [size.1 - crate::atelier::bar_rows(size.1) + 1]
                .clone()
        };
        let unreported = status(&app);
        assert!(
            !unreported.text.contains("ctx") && !unreported.text.contains("cache"),
            "{size:?}: unreported telemetry is hidden: {}",
            unreported.text
        );
        assert!(
            !unreported.text.contains("0%"),
            "never a fabricated 0: {}",
            unreported.text
        );
        assert!(unreported.text.contains("commands"), "{}", unreported.text);
        assert!(
            terminal::cells(&unreported, size.0)
                .iter()
                .all(|(style, _)| style.background_color == Some(crate::chrome::CHROME)),
            "{size:?}: no filled chip on the status row"
        );
        assert!(
            gaps(&unreported.text)
                .iter()
                .all(|run| [1, 3].contains(run)),
            "{size:?}: items sit exactly 3 columns apart: {:?} {}",
            gaps(&unreported.text),
            unreported.text
        );
        for (percent, ink) in [
            (33.0, crate::chrome::SUCCESS),
            (85.0, crate::chrome::WARNING),
            (97.0, crate::chrome::ERROR),
        ] {
            app.diagnostics = Some(json!({
                "context": {"percent": percent},
                "cache": {"readReported": true, "hitRatio": 0.62},
            }));
            let line = status(&app);
            let label = format!("ctx {percent}%");
            let at = line
                .text
                .find(&label)
                .unwrap_or_else(|| panic!("{size:?}: {label} in {}", line.text));
            let column = terminal::cell_width(&line.text[..at]);
            assert_eq!(
                terminal::cells(&line, size.0)[column].0.foreground_color,
                Some(ink),
                "{size:?}: {label} takes its threshold colour"
            );
            assert!(line.text.contains("cache 62%"), "{size:?}: {}", line.text);
            assert!(
                gaps(&line.text).iter().all(|run| [1, 3].contains(run)),
                "{size:?}: {}",
                line.text
            );
        }
        app.diagnostics = Some(json!({
            "context": {"percent": 40.0},
            "cache": {"readReported": false, "hitRatio": 0.0},
        }));
        let line = status(&app);
        assert!(
            line.text.contains("ctx 40%") && !line.text.contains("cache"),
            "{size:?}: an unreported cache read is hidden, not 0%: {}",
            line.text
        );
    }
}

#[test]
fn search_panels_distinguish_heading_and_field_from_the_sheet() {
    for kind in ["settings", "models"] {
        for light in [true, false] {
            let frame = view::frame(&scene(kind, light), (160, 48));
            let grid = crate::testing::grid(&frame);
            let rows = grid.rows();
            let field = rows
                .iter()
                .position(|row| row.contains("▌  Search"))
                .unwrap();
            assert!(rows[field - 2].contains("━━━─"), "{kind}");
            let start = terminal::cell_width(rows[field].split("Search").next().unwrap());
            assert_ne!(grid.row(field)[start].bg, grid.row(field - 1)[start].bg);
        }
    }
}

#[test]
fn management_pages_name_the_page_in_the_top_bar_over_the_page_links() {
    for size in [(200, 52), (160, 48), (110, 50), (80, 24)] {
        for (command, page) in [
            (Command::Settings, "Settings"),
            (Command::Status, "System"),
            (Command::Mcp, "MCP"),
            (Command::Swarm, "Team"),
        ] {
            let mut app = fixture();
            app.sheets.view = View::Focus;
            let _ = app.run(command);
            let rows = crate::testing::grid(&view::frame(&app, size)).rows();
            assert!(
                rows[crate::atelier::bar_rows(size.1) - 2].starts_with(" YCoding / ")
                    && rows[crate::atelier::bar_rows(size.1) - 2].contains(page),
                "{page} {size:?}: {}",
                rows[crate::atelier::bar_rows(size.1) - 2]
            );
            let links = &rows[crate::atelier::bar_rows(size.1) - 1];
            assert!(
                links.contains("Projects") && links.contains("Commands") && !links.contains('▔'),
                "{page} {size:?}: the page links sit under the bar with no tab ruled: {links}"
            );
        }
        let mut app = fixture();
        let _ = app.run(Command::Settings);
        let frame = view::frame(&app, size);
        assert!(
            frame.lines[size.1 - crate::atelier::bar_rows(size.1) + 1]
                .text
                .contains("commands"),
            "{size:?}: a sheet page keeps the status footer: {}",
            frame.lines[size.1 - crate::atelier::bar_rows(size.1) + 1].text
        );
    }
}

#[test]
fn full_frame_pages_draw_their_body_between_the_desk_row_and_the_status_footer() {
    for size in [(200, 52), (160, 48), (110, 50), (80, 24)] {
        for kind in ["usage", "team", "projects", "workspaces"] {
            let rows = crate::testing::grid(&view::frame(&scene(kind, false), size)).rows();
            let joined = rows.join("\n");
            assert!(
                rows[crate::atelier::bar_rows(size.1) - 2].starts_with(" YCoding / "),
                "{kind} {size:?}:\n{joined}"
            );
            assert!(
                rows[crate::atelier::bar_rows(size.1) - 1].contains("Projects"),
                "the page links take the desk row under the bar: {kind} {size:?}:\n{joined}"
            );
            assert!(
                rows[size.1 - crate::atelier::bar_rows(size.1)]
                    .trim()
                    .is_empty()
                    && rows[size.1 - crate::atelier::bar_rows(size.1) + 1].contains("commands"),
                "the body ends over the padding row and the status footer: {kind} {size:?}:\n{joined}"
            );
        }
    }
}

#[test]
fn usage_tabs_are_plain_text_with_the_active_tab_ruled_and_take_clicks_under_the_page_chrome() {
    let size = (160, 48);
    let mut app = scene("usage", false);
    let tabs = |app: &App| {
        let frame = view::frame(app, size);
        let rows = crate::testing::grid(&frame).rows();
        let row = rows
            .iter()
            .position(|row| row.contains("Models") && row.contains("Daily"))
            .unwrap_or_else(|| panic!("the tab row:\n{}", rows.join("\n")));
        (frame, rows, row)
    };
    let (frame, rows, row) = tabs(&app);
    assert!(!rows[row].contains('│'), "no tab separators: {}", rows[row]);
    let at = |rows: &[String], label: &str| {
        let byte = rows[row].find(label).unwrap();
        crate::terminal::cell_width(&rows[row][..byte])
    };
    assert!(rows[row].contains("Overview"));
    let overview = at(&rows, "Overview");
    let cells = crate::terminal::cells(&frame.lines[row], size.0);
    assert!(
        cells[overview]
            .0
            .attributes
            .has(crate::style::Attribute::Bold)
    );
    let rule = crate::terminal::cells(&frame.lines[row + 1], size.0);
    assert_eq!(rule[overview].1, "▔", "the active tab is ruled");
    let models = at(&rows, "Models");
    assert_eq!(rule[models].1, " ");
    assert!(matches!(
        app.edit(crate::terminal::Key::Click { row, col: models }, size),
        Action::Usage(_)
    ));
    let (frame, rows, after) = tabs(&app);
    assert_eq!(after, row, "the tab row keeps its place");
    let rule = crate::terminal::cells(&frame.lines[row + 1], size.0);
    let models = at(&rows, "Models");
    assert_eq!(
        rule[models].1, "▔",
        "a click on a tab under the page chrome selects it"
    );
    assert_eq!(rule[at(&rows, "Daily")].1, " ");
}

#[test]
fn wide_list_pages_show_the_focused_item_in_a_detail_pane_beside_the_list() {
    let hairline = |rows: &[String]| {
        rows.iter()
            .filter_map(|row| row.chars().position(|cell| cell == '│'))
            .collect::<std::collections::BTreeSet<_>>()
    };
    for size in [(200, 52), (160, 48)] {
        let rows = crate::testing::grid(&view::frame(&scene("mcp", false), size)).rows();
        let joined = rows.join("\n");
        let edge = hairline(&rows);
        assert_eq!(
            edge.len(),
            1,
            "one pane edge down the sheet {edge:?}:\n{joined}"
        );
        let edge = *edge.first().unwrap();
        let column = |needle: &str| {
            rows.iter()
                .find_map(|row| {
                    let byte = row.find(needle)?;
                    Some(terminal::cell_width(&row[..byte]))
                })
                .unwrap_or_else(|| panic!("{needle} {size:?}:\n{joined}"))
        };
        assert!(
            column("✗  linear") < edge && column("Failed") < edge,
            "{joined}"
        );
        for detail in ["Status", "✗ Failed", "spawn npx ENOENT", "space toggle"] {
            assert!(
                column(detail) > edge,
                "{detail} sits in the pane:\n{joined}"
            );
        }
        let rows = crate::testing::grid(&view::frame(&scene("skills", false), size)).rows();
        let joined = rows.join("\n");
        assert_eq!(hairline(&rows).len(), 1, "{joined}");
        for detail in ["Activated", "by tool", "Review the change for correctness"] {
            assert!(joined.contains(detail), "{detail}:\n{joined}");
        }
    }
    let size = (110, 50);
    let rows = crate::testing::grid(&view::frame(&scene("mcp", false), size)).rows();
    let joined = rows.join("\n");
    assert!(
        hairline(&rows).is_empty(),
        "a narrow sheet keeps one column:\n{joined}"
    );
    assert!(joined.contains("enter to view error"), "{joined}");
}

#[test]
fn the_team_page_centers_one_lead_card_and_keeps_selection_on_resize() {
    let mut app = scene("team", false);
    app.edit(Key::Char('t'), (160, 48));
    for (size, column) in [
        ((200, 52), 48),
        ((160, 48), 28),
        ((110, 50), 6),
        ((100, 40), 6),
        ((48, 24), 6),
    ] {
        let lines = crate::testing::grid(&view::frame(&app, size)).rows();
        let shown = lines.join("\n");
        let (row, col) = lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| {
                let at = line.find("Release checklist")?;
                Some((row, terminal::cell_width(&line[..at])))
            })
            .unwrap_or_else(|| panic!("{size:?}\n{shown}"));
        assert_eq!(col, column, "{shown}");
        if size.0 == 48 {
            assert_eq!(row, 4, "{shown}");
        }
        assert!(
            lines[row].contains("running") && lines[row].contains('▌'),
            "{shown}"
        );
        for expected in [
            "master",
            "current Session",
            "Review notes",
            "Verify",
            "All projects",
            "All machines",
            "3 sessions",
        ] {
            assert!(shown.contains(expected), "{expected}: {shown}");
        }
        for title in ["Release checklist", "Review notes", "Verify"] {
            assert_eq!(shown.matches(title).count(), 1, "{shown}");
        }
        assert!(shown.contains("├─") && shown.contains("└─"), "{shown}");
        assert!(
            !shown.contains(&crate::chrome::small_caps("beneath")),
            "{shown}"
        );
    }
    app.edit(Key::Down, (48, 24));
    let shown = screen(&app, (140, 42));
    assert!(
        shown
            .lines()
            .any(|line| line.contains('▌') && line.contains("Review notes")),
        "{shown}"
    );
    assert!(matches!(app.edit(Key::Enter,(140,42)),Action::Switch(id) if id=="ses_notes"));
}

#[test]
fn an_idle_session_draws_identical_frames_without_glow() {
    let size = (160, 48);
    for view in [View::Focus, View::Board, View::Timeline] {
        let mut app = fixture();
        app.sheets.view = view;
        app.transcript.running = false;
        let at = |app: &mut App, time: u64| {
            app.presentation_time = Some(time);
            view::frame(app, size)
        };
        let first = at(&mut app, 1_000);
        assert_eq!(first, at(&mut app, 1_250), "{view:?}");
        assert_eq!(first, at(&mut app, 9_000), "{view:?}");
    }
    let mut app = fixture();
    app.sheets.view = View::Focus;
    app.transcript.running = true;
    let composer = |app: &mut App, time: u64| {
        app.presentation_time = Some(time);
        let frame = view::frame(app, size);
        let top = frame
            .lines
            .iter()
            .rposition(|line| {
                line.text.trim_start().starts_with('▗') && line.text.trim_end().ends_with('▖')
            })
            .expect("the composer cap");
        frame.lines[top..].to_vec()
    };
    let still = composer(&mut app, 1_000);
    for time in [1_080, 1_400, 2_600] {
        assert_eq!(
            composer(&mut app, time),
            still,
            "a running Session keeps a plain composer: no glow, halo or shimmer on its edge"
        );
    }
}

mod pointer {
    use super::*;
    use crate::{atelier::Intent, palette::Command, sheet::Key as Sheet};

    fn spots(app: &App, size: (usize, usize)) -> Vec<crate::atelier::Hotspot> {
        view::hotspots(app, size)
    }

    fn find(
        app: &App,
        size: (usize, usize),
        wanted: impl Fn(&Intent) -> bool,
    ) -> Option<(usize, usize, Intent)> {
        spots(app, size)
            .iter()
            .filter(|spot| wanted(&spot.intent))
            .find_map(|spot| {
                let col = spot.cols.start;
                (crate::atelier::at(&spots(app, size), spot.row, col) == Some(&spot.intent))
                    .then(|| (spot.row, col, spot.intent.clone()))
            })
    }

    fn tap(
        app: &mut App,
        size: (usize, usize),
        wanted: impl Fn(&Intent) -> bool,
    ) -> (Action, Intent) {
        let (row, col, intent) = find(app, size, wanted).expect("a hotspot for the intent");
        app.edit(Key::MouseDown { row, col }, size);
        (app.edit(Key::Click { row, col }, size), intent)
    }

    #[test]
    fn view_tabs_switch_views_by_mouse_and_leave_the_draft_alone() {
        let size = (160, 48);
        for start in [View::Board, View::Focus, View::Timeline] {
            for target in [View::Board, View::Focus, View::Timeline] {
                let mut app = studio();
                app.sheets.view = start;
                app.draft.insert("keep this");
                let (action, _) = tap(&mut app, size, |intent| *intent == Intent::View(target));
                assert!(matches!(action, Action::None));
                assert_eq!(app.sheets.view, target, "{start:?} -> {target:?}");
                assert_eq!(app.draft.text(), "keep this");
            }
        }
    }

    #[test]
    fn board_sheets_focus_on_the_first_click_and_open_on_the_second() {
        let size = (160, 48);
        let mut app = studio();
        app.sheets.view = View::Board;
        let current = crate::sheet_view::focus(&app, &crate::sheet_view::model(&app));
        let (_, intent) = tap(&mut app, size, |intent| {
            matches!(intent, Intent::Sheet(key @ Sheet::Prompt(_)) if Some(key) != current.as_ref())
                || matches!(intent, Intent::Sheet(Sheet::Shell(_) | Sheet::Agent(_)))
        });
        let Intent::Sheet(key) = intent else {
            unreachable!()
        };
        let focused = crate::sheet_view::focus(&app, &crate::sheet_view::model(&app));
        assert_eq!(focused, Some(key.clone()), "the first click focuses");
        assert_eq!(app.sheets.view, View::Board);
        tap(&mut app, size, |intent| {
            *intent == Intent::Sheet(key.clone())
        });
        assert_eq!(app.sheets.view, View::Focus, "the second click opens");
    }

    #[test]
    fn the_folio_opens_the_first_unit_and_minimap_units_focus_their_sheet() {
        let size = (160, 48);
        let mut app = studio();
        app.sheets.view = View::Board;
        let first = crate::sheet_view::model(&app).units[0].id.clone();
        for _ in 0..2 {
            tap(&mut app, size, |intent| {
                *intent == Intent::Sheet(Sheet::Folio)
            });
        }
        assert_eq!(app.sheets.focus, Some(Sheet::Prompt(first)));

        let mut app = studio();
        app.sheets.view = View::Board;
        let board = crate::sheet_view::model(&app);
        let other = board.units[board.units.len() - 2].id.clone();
        tap(&mut app, size, |intent| {
            *intent == Intent::Unit(other.clone())
        });
        assert_eq!(app.sheets.focus, Some(Sheet::Prompt(other)));
    }

    #[test]
    fn timeline_ticks_focus_then_open_their_unit() {
        let size = (160, 48);
        let mut app = studio();
        app.sheets.view = View::Timeline;
        let latest = crate::sheet_view::model(&app)
            .units
            .last()
            .unwrap()
            .id
            .clone();
        let (_, intent) = tap(
            &mut app,
            size,
            |intent| matches!(intent, Intent::Tick(id) if *id != latest),
        );
        let Intent::Tick(id) = intent else {
            unreachable!()
        };
        assert_eq!(app.sheets.focus, Some(Sheet::Prompt(id.clone())));
        assert_eq!(app.sheets.view, View::Timeline);
        tap(&mut app, size, |intent| *intent == Intent::Tick(id.clone()));
        assert_eq!(app.sheets.view, View::Focus);
        assert_eq!(app.sheets.unit.as_deref(), Some(id.as_str()));
    }

    #[test]
    fn gate_actions_settle_by_mouse_through_the_key_path() {
        let size = (140, 40);
        let build = || {
            let mut app = fixture();
            permission(
                &mut app,
                json!({"id":"per_once","action":"read","resources":["notes/sample.md"]}),
            );
            app.sheets.view = View::Board;
            app
        };
        let labels = spots(&build(), size)
            .into_iter()
            .filter_map(|spot| match spot.intent {
                Intent::Gate(id, label) => Some((id, label)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(labels.len() >= 2, "{labels:?}");
        let mut replies = Vec::new();
        for (id, label) in labels {
            let mut app = build();
            let (action, _) = tap(&mut app, size, |intent| {
                *intent == Intent::Gate(id.clone(), label.clone())
            });
            let Action::Control(_, call, _) = action else {
                panic!("{label} did not settle");
            };
            replies.push((
                call.operation.to_string(),
                call.request["payload"]["reply"].clone(),
            ));
        }
        assert!(
            replies.contains(&("session.permission.reply".into(), json!("once"))),
            "{replies:?}"
        );
        assert!(
            replies
                .iter()
                .any(|(operation, _)| operation.as_str() == "session.permission.reject"),
            "{replies:?}"
        );
    }

    #[test]
    fn status_footer_items_run_the_command_their_key_runs() {
        let size = (200, 52);
        for command in [
            Command::Agents,
            Command::Models,
            Command::Approval,
            Command::Sandbox,
            Command::GoalToggle,
            Command::Defer,
        ] {
            for view in [View::Board, View::Focus, View::Timeline] {
                let mut clicked = studio();
                clicked.sheets.view = view;
                let (action, _) = tap(&mut clicked, size, |intent| *intent == Intent::Run(command));
                let mut keyed = studio();
                keyed.sheets.view = view;
                let expected = keyed.run(command);
                assert_eq!(
                    std::mem::discriminant(&action),
                    std::mem::discriminant(&expected),
                    "{command:?} in {view:?}"
                );
                assert_eq!(
                    std::mem::discriminant(&clicked.modal),
                    std::mem::discriminant(&keyed.modal),
                    "{command:?} in {view:?}"
                );
            }
        }
    }

    #[test]
    fn landing_model_is_selectable_without_session_telemetry() {
        let mut app = fixture();
        app.landing();
        app.diagnostics =
            Some(json!({"context":{"percent":33.0},"cache":{"readReported":true,"hitRatio":0.62}}));
        app.models =
            vec![json!({"providerID":"acme","id":"one","name":"One","enabled":true,"variants":[]})];
        let size = (160, 48);
        let (action, _) = tap(&mut app, size, |intent| {
            *intent == Intent::Run(Command::Models)
        });
        assert!(matches!(action, Action::Models));
        app.edit(Key::Enter, size);
        for size in [(80, 24), (160, 48)] {
            let frame = view::frame(&app, size);
            let footer = &frame.lines[size.1 - crate::atelier::bar_rows(size.1) + 1].text;
            assert!(footer.contains("ϟ acme/One"), "{footer}");
            assert!(
                !footer.contains("ctx") && !footer.contains("cache"),
                "{footer}"
            );
            assert!(find(&app, size, |intent| *intent == Intent::Run(Command::Models)).is_some());
        }
    }

    #[test]
    fn the_status_footer_names_the_model_the_next_message_uses() {
        let size = (200, 52);
        let mut app = studio();
        app.sheets.view = View::Focus;
        app.preferred_models.clear();
        app.preferred_agents.clear();
        app.agents = vec![
            json!({"id":"build","name":"Build","mode":"primary","model":{"providerID":"test","id":"agent-model"}}),
            json!({"id":"plain","name":"Plain","mode":"primary"}),
        ];
        app.models = ["own-model", "agent-model", "default-model"]
            .into_iter()
            .map(|id| json!({"providerID":"test","id":id,"name":id,"enabled":true}))
            .collect();
        app.catalog.default = Some(json!({"providerID":"test","id":"default-model"}));
        for (agent, own, expected) in [
            ("build", None, "agent-model"),
            ("plain", None, "default-model"),
            ("build", Some("own-model"), "own-model"),
            ("plain", None, "default-model"),
        ] {
            app.transcript.info["agent"] = json!(agent);
            app.transcript.info["model"] = own.map_or(
                serde_json::Value::Null,
                |id| json!({"providerID":"test","id":id}),
            );
            let line = view::session_frame(&app, size, "local", None, 0).lines
                [size.1 - crate::atelier::bar_rows(size.1) + 1]
                .clone();
            assert!(
                line.text.contains(expected),
                "{agent} {own:?}: {}",
                line.text
            );
        }
    }

    #[test]
    fn the_status_footer_offers_the_model_picker_when_no_model_is_chosen() {
        for size in [(200, 52), (110, 50)] {
            let mut app = studio();
            app.sheets.view = View::Focus;
            app.transcript.info["model"] = serde_json::Value::Null;
            app.preferred_models.clear();
            app.catalog.default = None;
            for agent in &mut app.agents {
                agent["model"] = serde_json::Value::Null;
            }
            assert!(crate::target::model(&app).is_none(), "no model is chosen");
            let line = view::session_frame(&app, size, "local", None, 0).lines
                [size.1 - crate::atelier::bar_rows(size.1) + 1]
                .clone();
            let at = line
                .text
                .find("ϟ Model")
                .unwrap_or_else(|| panic!("{size:?}: {}", line.text));
            let column = terminal::cell_width(&line.text[..at]);
            let cells = terminal::cells(&line, size.0);
            assert!(
                cells[column..column + 7]
                    .iter()
                    .all(|cell| cell.0.foreground_color == Some(crate::chrome::SUBDUED)),
                "{size:?}: the placeholder is muted, never a model name: {:?}",
                cells[column..column + 7]
                    .iter()
                    .map(|cell| (cell.1.clone(), cell.0.foreground_color))
                    .collect::<Vec<_>>()
            );
            let spot = spots(&app, size)
                .into_iter()
                .find(|spot| {
                    spot.row == size.1 - crate::atelier::bar_rows(size.1) + 1
                        && spot.cols.contains(&column)
                })
                .expect("the model item is a target");
            assert_eq!(spot.intent, Intent::Run(Command::Models));
        }
    }

    #[test]
    fn status_footer_keys_replay_their_bindings_when_clicked() {
        let size = (160, 48);
        let mut app = studio();
        app.sheets.view = View::Board;
        let footer = spots(&app, size)
            .into_iter()
            .filter(|spot| spot.row == size.1 - crate::atelier::bar_rows(size.1) + 1)
            .collect::<Vec<_>>();
        assert!(
            footer.len() >= 3,
            "every status item and key is a target: {}",
            footer.len()
        );
        let palette = footer
            .iter()
            .find(|spot| match &spot.intent {
                Intent::Keys(keys) => keys == &vec![Key::Ctrl('p')],
                _ => false,
            })
            .expect("the commands hint replays its binding");
        let (row, col) = (palette.row, palette.cols.start);
        app.edit(Key::MouseDown { row, col }, size);
        app.edit(Key::Click { row, col }, size);
        assert!(matches!(app.modal, Modal::Commands(_)));
    }

    #[test]
    fn the_wheel_pans_the_board_and_the_timeline_and_never_types() {
        let size = (160, 48);
        for view in [View::Board, View::Timeline] {
            let mut app = studio();
            app.sheets.view = view;
            app.draft.insert("keep");
            let before = crate::sheet_view::focus(&app, &crate::sheet_view::model(&app));
            let row = view::board_rows(&app, size).start + 3;
            app.edit(
                Key::Wheel {
                    up: true,
                    row,
                    col: 60,
                },
                size,
            );
            let after = crate::sheet_view::focus(&app, &crate::sheet_view::model(&app));
            if view == View::Timeline {
                assert!(
                    app.sheets.event.is_some(),
                    "the Timeline scrolls its events"
                );
            } else {
                assert_ne!(before, after, "{view:?} pans with the wheel");
            }
            assert_eq!(app.draft.text(), "keep");
        }
    }

    #[test]
    fn clicking_a_sheet_never_types_into_the_draft() {
        let size = (160, 48);
        let mut app = studio();
        app.sheets.view = View::Board;
        app.draft.insert("keep");
        tap(&mut app, size, |intent| matches!(intent, Intent::Sheet(_)));
        assert_eq!(app.draft.text(), "keep");
    }

    #[test]
    fn landing_chips_prefill_and_cards_open_by_mouse() {
        let size = (160, 48);
        let mut app = home();
        let (_, intent) = tap(&mut app, size, |intent| {
            matches!(intent, Intent::Prefill(_))
        });
        let Intent::Prefill(text) = intent else {
            unreachable!()
        };
        assert_eq!(app.draft.text(), text);
        let mut app = home();
        let (action, _) = tap(&mut app, size, |intent| {
            *intent == Intent::Switch("ses_a".into())
        });
        assert!(matches!(action, Action::Switch(id) if id == "ses_a"));
    }

    #[test]
    fn landing_chips_and_cards_are_reachable_by_keys() {
        let size = (160, 48);
        let items = crate::home::items(&home());
        assert!(items.len() >= 4, "chips and cards");
        let mut app = home();
        app.edit(Key::Right, size);
        assert_eq!(app.home_focus, Some(0));
        app.edit(Key::Left, size);
        assert_eq!(app.home_focus, Some(items.len() - 1), "selection wraps");
        app.edit(Key::Escape, size);
        assert_eq!(app.home_focus, None);

        app.edit(Key::Right, size);
        let Intent::Prefill(text) = items[0].intent.clone() else {
            panic!("the first item is a suggestion");
        };
        assert!(matches!(app.edit(Key::Enter, size), Action::None));
        assert_eq!(app.draft.text(), text);
        assert_eq!(app.home_focus, None);

        let mut app = home();
        for _ in 0..=items
            .iter()
            .position(|item| matches!(item.intent, Intent::Switch(_)))
            .unwrap()
        {
            app.edit(Key::Right, size);
        }
        assert!(matches!(app.edit(Key::Enter, size), Action::Switch(_)));

        let mut app = home();
        app.edit(Key::Right, size);
        app.edit(Key::Char('h'), size);
        assert_eq!(app.home_focus, None, "typing drops the selection");
        assert_eq!(app.draft.text(), "h");
        app.edit(Key::Right, size);
        assert_eq!(
            app.home_focus, None,
            "a draft keeps the arrow keys for editing"
        );
    }

    #[test]
    fn a_timeline_node_click_opens_focus_at_its_event() {
        let size = (160, 48);
        let mut app = river_studio();
        app.sheets.view = View::Timeline;
        let (_, intent) = tap(
            &mut app,
            size,
            |intent| matches!(intent, Intent::Event(message) if message == "a4"),
        );
        assert_eq!(intent, Intent::Event("a4".into()));
        assert_eq!(app.sheets.view, View::Focus);
        assert_eq!(
            app.transcript
                .anchor
                .as_ref()
                .map(|anchor| anchor.id.as_str()),
            Some("a4"),
            "Focus opens at the message of the event"
        );
        assert_eq!(app.draft.text(), "");
    }

    #[test]
    fn focus_has_no_prompt_map_hit_targets() {
        let mut app = studio();
        app.sheets.view = View::Focus;
        assert!(find(&app, (200, 52), |intent| matches!(intent, Intent::Event(_))).is_none());
    }
}

fn gutter(app: &App, size: (usize, usize)) -> Vec<String> {
    symbols(app, size)
        .iter()
        .map(|row| row.get(1).cloned().unwrap_or_default())
        .collect()
}

#[test]
fn the_focus_spine_puts_a_node_on_every_event_and_a_thread_between_them() {
    let mut app = studio();
    app.sheets.view = View::Focus;
    app.presentation_time = Some(0);
    let wide = gutter(&app, (140, 46));
    for node in ["●", "○", "◦", "│"] {
        assert!(
            wide.iter().any(|cell| cell == node),
            "missing {node}: {wide:?}"
        );
    }
    let prompt = symbols(&app, (140, 46))
        .iter()
        .position(|row| row[1] == "●")
        .expect("a prompt node");
    assert_eq!(
        symbols(&app, (140, 46))[prompt - 1][1],
        "│",
        "the thread runs into the prompt node at row {prompt}: {wide:?}\n{}",
        screen(&app, (140, 46))
    );
    let strip = crate::atelier::session_header_rows(&app, 46) - 1;
    let rows = symbols(&app, (140, 46));
    assert!(rows[strip][2..].concat().starts_with("Session: Atelier"));
    assert!(rows[strip].concat().trim_end().ends_with("140×46"));
    assert_eq!(gutter(&app, (99, 46))[strip], " ");

    let narrow = gutter(&app, (90, 46));
    for node in ["●", "○", "◦", "╎"] {
        assert!(
            !narrow.iter().any(|cell| cell == node),
            "no spine under 100 columns: {node}"
        );
    }
}

#[test]
fn the_focus_spine_flows_only_while_the_turn_runs_and_animations_are_on() {
    let size = (140, 46);
    let flow = |animations: bool, running: bool, time: u64| {
        let mut app = studio();
        app.sheets.view = View::Focus;
        app.transcript.running = running;
        app.presentation_time = Some(time);
        app.apply_settings(crate::settings::Settings::with(
            json!({"animations": animations}),
        ));
        gutter(&app, size)
    };
    let live = flow(true, true, 0);
    assert!(live.iter().any(|cell| cell == "╎"), "dashed live segment");
    assert_ne!(live, flow(true, true, 250), "the dashes march");
    assert_eq!(
        live,
        flow(true, true, 3 * STEP),
        "the loop repeats after three steps"
    );
    assert_eq!(
        flow(false, true, 0),
        flow(false, true, 250),
        "animations off draw a static thread"
    );
    assert_eq!(
        flow(true, false, 0),
        flow(true, false, 250),
        "an idle turn draws a static thread"
    );
    assert!(
        !flow(true, false, 0).iter().any(|cell| cell == "╎"),
        "no live segment once the turn settles"
    );
}

#[test]
fn focus_spine_reaches_the_live_edge_and_excludes_scrolled_or_narrow_views() {
    let size = (140, 46);
    let mut short = fixture();
    short.sheets.view = View::Focus;
    short.transcript.running = true;
    short.transcript.messages = vec![
        json!({"id": "u0", "type": "user", "text": "Run the check", "time": {"created": 1_000}}),
        assistant(
            "a0",
            1_500,
            None,
            json!([{
                "type": "tool",
                "id": "s0",
                "name": "bash",
                "state": {"status": "running", "input": {"command": "cargo test"}, "time": {"start": 2_000}}
            }]),
        ),
    ];
    short.presentation_time = Some(0);
    let at_zero = gutter(&short, size);
    assert!(
        at_zero.iter().filter(|cell| cell.as_str() == "╎").count() >= 4,
        "short running transcript draws a dashed spine across blank rows down to the live edge: {at_zero:?}"
    );
    short.presentation_time = Some(250);
    assert_ne!(
        at_zero,
        gutter(&short, size),
        "short transcript dashes march"
    );
    short.presentation_time = Some(3 * STEP);
    assert_eq!(
        at_zero,
        gutter(&short, size),
        "short transcript loop repeats after three steps"
    );
    assert!(
        !gutter(&short, (90, 46)).iter().any(|cell| cell == "╎"),
        "no live dashed spine below 100 columns"
    );

    short.transcript.running = false;
    assert!(
        !gutter(&short, size).iter().any(|cell| cell == "╎"),
        "settled short transcript drops the dashed live segment"
    );

    let mut scrolled = studio();
    scrolled.sheets.view = View::Focus;
    scrolled.transcript.running = true;
    scrolled.presentation_time = Some(0);
    for idx in 0..20 {
        scrolled.transcript.messages.push(json!({
            "id": format!("u_extra_{idx}"),
            "type": "user",
            "text": format!("Follow-up step {idx}"),
            "time": {"created": 10_000 + idx * 1_000}
        }));
    }
    view::scroll(&mut scrolled, size, true, Some(10));
    assert!(
        scrolled.transcript.anchor.is_some(),
        "scrolled-up running transcript moves off the live tail"
    );
    assert!(
        !gutter(&scrolled, size).iter().any(|cell| cell == "╎"),
        "scrolled-up running transcript omits the live dashed segment"
    );
}

#[test]
fn a_wire_goes_behind_a_sheet_and_draws_no_glyph_inside_its_rect() {
    let mut crossings = 0;
    for size in [(160, 48), (200, 50), (200, 52), (140, 40), (120, 40)] {
        for (name, build) in [
            ("studio", studio as fn() -> App),
            ("three gates", three_gates as fn() -> App),
        ] {
            for braille in [true, false] {
                let mut app = build();
                app.sheets.view = View::Board;
                app.apply_settings(crate::settings::Settings::with(
                    json!({"terminal": {"braille": braille}}),
                ));
                crate::sheet_view::painted::reset();
                let grid = crate::testing::grid(&view::frame(&app, size));
                let record = crate::sheet_view::painted::take();
                let at = format!("{name} {size:?} braille={braille}");
                assert!(!record.paths.is_empty(), "{at}");
                let inside = |(x, y, width, height): (usize, isize, usize, usize),
                              (col, row): (usize, isize)| {
                    (x..x + width).contains(&col) && (y..y + height as isize).contains(&row)
                };
                for cell in &record.wires {
                    for sheet in &record.sheets {
                        assert!(
                            !inside(*sheet, *cell),
                            "{at}: a wire cell {cell:?} is inside the sheet {sheet:?}"
                        );
                    }
                }
                crossings += record
                    .paths
                    .iter()
                    .flatten()
                    .filter(|cell| record.sheets.iter().any(|sheet| inside(*sheet, **cell)))
                    .count();
                let wire_glyph = |symbol: &str| {
                    symbol
                        .chars()
                        .any(|glyph| ('\u{2801}'..='\u{28ff}').contains(&glyph))
                        || symbol == "╌"
                        || symbol == "╎"
                        || symbol == "┼"
                };
                for sheet in &record.sheets {
                    for row in sheet.1.max(0)..sheet.1 + sheet.3 as isize {
                        for col in sheet.0..sheet.0 + sheet.2 {
                            let symbol = grid
                                .cell((col as u16, (row + 1) as u16))
                                .map(|cell| cell.symbol().to_owned())
                                .unwrap_or_default();
                            assert!(
                                !wire_glyph(&symbol),
                                "{at}: the wire glyph {symbol:?} is inside the sheet {sheet:?} at ({col}, {row})"
                            );
                        }
                    }
                }
            }
        }
    }
    assert!(
        crossings > 0,
        "the studio wire runs behind an intervening sheet"
    );
}

#[test]
fn three_gates_list_their_keyed_actions_as_plain_rows_and_fit_at_160x48() {
    let mut app = three_gates();
    app.sheets.view = View::Board;
    let size = (160, 48);
    let rows = symbols(&app, size)
        .iter()
        .map(|row| row.concat())
        .collect::<Vec<_>>();
    let joined = rows.join("\n");
    let gates = rows
        .iter()
        .filter(|row| row.contains("APPROVAL GATE"))
        .count();
    assert_eq!(gates, 3, "{joined}");
    for (key, gates) in [
        ("[y] Allow once", 2),
        ("[n] Deny", 2),
        ("[a] This Session", 1),
    ] {
        assert_eq!(
            rows.iter().filter(|row| row.contains(key)).count(),
            gates,
            "each approval gate lists {key} on its own row:\n{joined}"
        );
    }
    assert!(
        rows.iter()
            .any(|row| row.contains("└ Reply · enter to review")),
        "a question gate without keyed actions points to its review:\n{joined}"
    );
    for row in rows.iter().filter(|row| row.contains("[y] ")) {
        assert!(!row.contains("[n] "), "one keyed action per row: {row}");
        assert!(
            row.contains("▌ [y]"),
            "the default action leads with a cobalt bar: {row}"
        );
    }
    let frame = view::session_frame(&app, size, "local", None, 0);
    for line in frame
        .lines
        .iter()
        .filter(|line| line.text.contains("[y] Allow once"))
    {
        let cells = terminal::cells(line, size.0);
        let at = terminal::cell_width(&line.text[..line.text.find("Allow once").unwrap()]);
        assert_eq!(cells[at].0.foreground_color, Some(crate::chrome::INFO));
        assert!(cells[at].0.attributes.has(crate::style::Attribute::Bold));
        assert_ne!(
            cells[at].0.background_color,
            Some(crate::chrome::INFO),
            "a keyed action is text, never a filled chip"
        );
    }
}

fn the_timeline_text(app: &App, size: (usize, usize)) -> Vec<String> {
    symbols(app, size).iter().map(|row| row.concat()).collect()
}

#[test]
fn timeline_lanes_fork_run_in_parallel_and_merge_back_for_the_studio() {
    let mut app = river_studio();
    app.sheets.view = View::Timeline;
    app.presentation_time = Some(0);
    let rows = the_timeline_text(&app, (160, 40));
    let section = rows
        .iter()
        .position(|row| row.contains('●') && row.contains("Clear the stale benchmark"))
        .unwrap_or_else(|| panic!("the newest prompt opens its section:\n{}", rows.join("\n")));
    assert!(!rows[section].contains("05  Clear the stale benchmark"));
    let at = |needle: &str| {
        rows.iter()
            .skip(section)
            .position(|row| row.contains(needle))
            .map(|at| at + section)
    };
    let fork_a = at("├──╮").expect("the first subagent forks");
    let fork_b = at("├──┼──╮").expect("the second subagent forks across the first lane");
    let merge = at("├──╯").expect("the finished subagent merges back");
    let gate = at("needs you").expect("the pending gate");
    assert!(
        fork_a < fork_b && fork_b < merge && merge < gate,
        "{rows:#?}"
    );
    let parallel = rows[fork_b + 1..merge]
        .iter()
        .any(|row| row.contains("│  ╎"));
    assert!(
        parallel,
        "both lanes run beside the root events:\n{}",
        rows.join("\n")
    );
    assert!(
        rows[gate].contains('◆') && rows[merge + 1..=gate].iter().any(|row| row.contains('╎')),
        "the running lane stays open to the gate"
    );
    for row in &rows {
        assert!(terminal::cell_width(row) <= 160);
    }
    let ribbon = rows[crate::atelier::session_header_rows(&app, rows.len()) + 2].clone();
    assert!(
        ribbon.contains('━') && ribbon.contains('◆'),
        "ribbon with the waiting unit: {ribbon}"
    );
}

#[test]
fn the_timeline_moves_only_while_a_unit_runs_or_waits_and_animations_are_on() {
    let size = (160, 40);
    let at = |setup: &dyn Fn(&mut App), time: u64| {
        let mut app = river_studio();
        app.sheets.view = View::Timeline;
        setup(&mut app);
        app.presentation_time = Some(time);
        the_timeline_text(&app, size)
    };
    let frames = |setup: &dyn Fn(&mut App)| {
        (at(setup, 0) == at(setup, 250)) && at(setup, 0) == at(setup, 1_000)
    };
    assert!(!frames(&|_| {}), "a running unit flows");
    assert!(frames(&|app| {
        app.apply_settings(crate::settings::Settings::with(
            json!({"animations": false}),
        ));
    }));
    assert!(
        frames(&|app| {
            app.transcript.running = false;
            app.establish_decisions(decision::Kind::Permission, Vec::new());
            app.establish_decisions(decision::Kind::Guardrail, Vec::new());
            app.establish_decisions(decision::Kind::ChildQuestion, Vec::new());
            for message in &mut app.transcript.messages {
                if message["id"] == "a4" {
                    message["time"]["completed"] = json!(1);
                    message["error"] = Value::Null;
                    for part in message["content"].as_array_mut().unwrap() {
                        if part["state"]["status"] == "running" {
                            part["state"]["status"] = json!("completed");
                            part["state"]["time"]["end"] = json!(2);
                        }
                    }
                }
            }
        }),
        "a settled Session draws a still Timeline"
    );
}

mod landing_intro {
    use super::*;

    const START: u64 = 1_000_000;

    fn playing(at: u64, size: (usize, usize)) -> (App, (usize, usize)) {
        let mut app = home();
        app.home_intro.started = Some(START);
        app.presentation_time = Some(START + at);
        (app, size)
    }

    fn lines(app: &App, size: (usize, usize)) -> Vec<String> {
        symbols(app, size).iter().map(|row| row.concat()).collect()
    }

    fn painted(app: &App, size: (usize, usize)) -> Vec<terminal::Line> {
        view::frame(app, size).lines
    }

    /// The intro's borderless skeleton sheets: the panel-toned `▌` bar on every sheet row.
    fn bars(app: &App, size: (usize, usize)) -> Vec<(usize, usize)> {
        let frame = crate::home::frame(app, size, &[]).0;
        frame
            .lines
            .iter()
            .enumerate()
            .flat_map(|(row, line)| {
                terminal::cells(line, size.0)
                    .into_iter()
                    .enumerate()
                    .filter(|(_, (style, text))| {
                        text == "▌" && style.background_color == Some(crate::dialog::PANEL)
                    })
                    .map(move |(col, _)| (row, col))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The top-left cell of each skeleton sheet.
    fn tops(app: &App, size: (usize, usize)) -> Vec<(usize, usize)> {
        let bars = bars(app, size);
        bars.iter()
            .copied()
            .filter(|(row, col)| *row == 0 || !bars.contains(&(row - 1, *col)))
            .collect()
    }

    /// The gate sheet's `◆` below the top bar.
    fn gate(app: &App, size: (usize, usize)) -> bool {
        lines(app, size)[crate::atelier::bar_rows(size.1)..]
            .iter()
            .any(|row| row.contains('◆'))
    }

    #[test]
    fn the_greeting_follows_the_hour_and_names_no_one() {
        for (hour, text) in [
            (4, "Good night."),
            (5, "Good morning."),
            (11, "Good morning."),
            (12, "Good afternoon."),
            (16, "Good afternoon."),
            (17, "Good evening."),
            (21, "Good evening."),
            (22, "Good night."),
            (0, "Good night."),
        ] {
            assert_eq!(crate::intro::greeting(hour), text, "hour {hour}");
        }
        assert_eq!(crate::intro::hour_at(0, 0), 0);
        assert_eq!(crate::intro::hour_at(3_600_000 * 13, 0), 13);
        assert_eq!(
            crate::intro::hour_at(3_600_000 * 23, 7 * 3600),
            6,
            "the zone offset wraps the day"
        );
        assert_eq!(crate::intro::hour_at(0, -3600), 23);
        let (app, size) = playing(0, (120, 38));
        let shown = lines(&app, size).join("\n");
        assert!(
            shown.contains("Good evening. What shall we build?"),
            "the greeting and the question share one row:\n{shown}"
        );
    }

    #[test]
    fn the_intro_plays_once_through_small_medium_and_full_layouts_then_holds() {
        let size = (120, 38);
        let end = crate::intro::END;
        assert_eq!(
            crate::intro::sheets_at(0),
            0,
            "nothing before the first sheet"
        );
        assert_eq!(crate::intro::sheets_at(900), 1, "the prompt sheet");
        assert_eq!(crate::intro::sheets_at(1_500), 2, "the agent follows");
        assert_eq!(
            crate::intro::sheets_at(2_600),
            4,
            "the fork brings the subagents"
        );
        assert_eq!(crate::intro::sheets_at(end), 7, "the gate sheet is last");
        assert_eq!(crate::intro::sheets_at(end + 100_000), 7);

        let (app, _) = playing(2_600, size);
        assert!(!gate(&app, size), "no gate yet");
        let (app, _) = playing(end + 500, size);
        assert!(gate(&app, size), "the terracotta gate sheet");
        assert!(
            lines(&app, size)
                .iter()
                .all(|line| !(line.contains('╭') && line.contains('╮'))),
            "skeleton sheets are borderless; only wire elbows round their corners:\n{}",
            lines(&app, size).join("\n")
        );
        let widest = |at: u64| {
            let (app, size) = playing(at, size);
            tops(&app, size).len()
        };
        assert!(
            widest(900) < widest(end),
            "layouts step up as sheets arrive"
        );

        let (app, _) = playing(2_600, size);
        let (full, _) = playing(end, size);
        let first = |app: &App| tops(app, size).iter().map(|(_, col)| *col).min();
        assert!(
            first(&app) > first(&full),
            "the camera zooms from a small layout out to the full one"
        );
    }

    #[test]
    fn typing_stops_the_intro_and_leaves_it_on_its_settled_frame() {
        let size = (120, 38);
        let (mut app, size) = playing(2_000, size);
        assert!(crate::intro::moving(&app, size));
        app.edit(Key::Char('h'), size);
        assert!(!crate::intro::moving(&app, size), "a key stops the ticks");
        let frozen = painted(&app, size);
        app.presentation_time = Some(START + 2_250);
        assert_eq!(painted(&app, size), frozen);
        app.presentation_time = Some(START + 9_000);
        assert_eq!(
            painted(&app, size),
            frozen,
            "the frame no longer depends on the clock"
        );
        assert!(gate(&app, size), "it holds the final layout");

        let (mut app, size) = playing(2_000, size);
        app.edit(Key::Click { row: 1, col: 1 }, size);
        assert!(crate::intro::moving(&app, size), "a click is not typing");
    }

    #[test]
    fn leaving_and_returning_to_the_landing_plays_the_intro_again() {
        let size = (120, 38);
        let (mut app, _) = playing(2_000, size);
        app.edit(Key::Char('h'), size);
        assert!(app.home_intro.stopped);
        app.landing();
        assert!(!app.home_intro.stopped && app.home_intro.started.is_none());
    }

    #[test]
    fn animations_off_draw_no_intro() {
        let size = (120, 38);
        let off = |at: u64| {
            let (mut app, size) = playing(at, size);
            app.apply_settings(crate::settings::Settings::with(
                json!({"animations": false}),
            ));
            (crate::intro::moving(&app, size), lines(&app, size))
        };
        let (moving, early) = off(900);
        assert!(!moving);
        let (_, late) = off(crate::intro::END + 500);
        assert_eq!(early, late);
        let (mut app, _) = playing(crate::intro::END + 500, size);
        app.apply_settings(crate::settings::Settings::with(
            json!({"animations": false}),
        ));
        assert!(bars(&app, size).is_empty(), "no skeleton sheets: {late:?}");
    }

    #[test]
    fn terminals_under_one_hundred_by_thirty_skip_the_intro() {
        for size in [(99, 40), (140, 29), (80, 24)] {
            let (app, size) = playing(3_600, size);
            assert!(!crate::intro::eligible(&app, size), "{size:?}");
            assert!(!crate::intro::moving(&app, size));
            let early = painted(&app, size);
            let (later, _) = playing(crate::intro::END, size);
            assert_eq!(
                early,
                painted(&later, size),
                "{size:?} draws the same landing at any time"
            );
        }
        let (app, size) = playing(3_600, (100, 30));
        assert!(crate::intro::eligible(&app, size));
        assert!(crate::intro::moving(&app, size));
        let (app, size) = playing(3_600, (100, 40));
        assert!(
            !bars(&app, size).is_empty(),
            "a 100-column landing with room plays the intro"
        );
    }

    #[test]
    fn an_idle_landing_requests_no_tick_after_the_intro() {
        let size = (120, 38);
        let end = crate::intro::END;
        let (during, size) = playing(end + 100, size);
        assert!(
            crate::intro::moving(&during, size),
            "the gate breathes after the sequence"
        );
        let (a, _) = playing(end + 100, size);
        let (b, _) = playing(end + 1_300, size);
        let changed = painted(&a, size)
            .iter()
            .zip(painted(&b, size))
            .filter(|(left, right)| **left != *right)
            .count();
        assert!(
            (1..=10).contains(&changed),
            "{changed} rows changed: breathing touches the gate and its wire only"
        );

        let rest = end + crate::intro::HOLD + 1;
        let (idle, size) = playing(rest, size);
        assert!(
            !crate::intro::moving(&idle, size),
            "no tick once the landing rests"
        );
        let (later, _) = playing(rest + 777, size);
        assert_eq!(painted(&idle, size), painted(&later, size));
    }
}

#[test]
fn focus_wraps_long_prompts_at_the_available_edge() {
    let mut app = fixture();
    app.sheets.view = View::Focus;
    app.transcript.messages = vec![
        json!({"id":"u1","type":"user","text":"wide ".repeat(52),"time":{"created":1_000,"consumed":1_001}}),
    ];
    for width in [160, 200, 110] {
        let rows = the_timeline_text(&app, (width, 40));
        let row = rows.iter().find(|row| row.contains("wide wide")).unwrap();
        assert!(
            row.matches("wide").count() * 5 >= width.min(148) * 5 / 6 - 16,
            "{row}"
        );
        assert_eq!(
            rows.iter()
                .map(|line| line.matches("wide").count())
                .sum::<usize>(),
            52
        );
        assert!(
            rows.iter()
                .any(|line| line.contains('✓') && !line.contains("wide"))
        );
    }
}

#[test]
fn focus_centers_prompt_content_after_reflow() {
    for (text, heights) in [
        (format!("{}end", "wide ".repeat(15)), [2, 1, 2]),
        ("first\nsecond\nthird".to_owned(), [3, 3, 3]),
    ] {
        let mut app = fixture();
        app.system_light = false;
        app.sheets.view = View::Focus;
        app.transcript.messages = vec![
            json!({"id":"u1","type":"user","text":text,"time":{"created":1_000,"consumed":1_001}}),
        ];
        for (width, height) in [80, 140, 80].into_iter().zip(heights) {
            let grid = crate::testing::grid(&view::frame(&app, (width, 24)));
            let rows = grid.rows();
            let top = rows
                .iter()
                .position(|row| row.trim_end().ends_with('┐'))
                .unwrap();
            let bottom = rows
                .iter()
                .position(|row| row.trim_end().ends_with('┘'))
                .unwrap();
            let fill = crate::testing::rgb(crate::message::PROMPT);
            let left = grid
                .row(top)
                .iter()
                .position(|cell| cell.bg == fill)
                .unwrap();
            let right = rows[top].trim_end().chars().count() - 1;
            let bubble = |y| {
                grid.row(y)[left..right]
                    .iter()
                    .map(|cell| cell.symbol())
                    .collect::<String>()
            };
            assert_eq!(
                bottom - top,
                height + 1,
                "{}",
                rows[top..=bottom + 1].join("\n")
            );
            assert!(bubble(top).trim().is_empty() && bubble(bottom).trim().is_empty());
            for y in top..=bottom {
                assert!(grid.row(y)[left..right].iter().all(|cell| cell.bg == fill));
            }
            let content = (top + 1..bottom)
                .map(|y| {
                    assert_eq!(grid.row(y)[right].symbol(), "│");
                    let line = bubble(y);
                    assert_eq!(line.len() - line.trim_start().len(), 2);
                    line.trim().to_owned()
                })
                .collect::<Vec<_>>();
            assert_eq!(content.join(" "), text.replace('\n', " "));
            assert_eq!(grid.row(bottom + 1)[right].symbol(), "✓");
            assert_ne!(grid.row(bottom + 1)[right].bg, fill);
        }
    }
}

#[test]
fn focus_sets_each_prompt_as_an_inset_bubble() {
    let mut app = studio();
    app.sheets.view = View::Focus;
    app.presentation_time = Some(0);
    let wide = the_timeline_text(&app, (140, 46));
    let prompt = wide
        .iter()
        .position(|row| row.contains("Clear the stale benchmark"))
        .expect("the prompt");
    assert!(wide[prompt - 1].trim_end().ends_with('┐'));
    assert!(wide[prompt].trim_end().ends_with('│') && !wide[prompt].contains('▌'));
    assert!(!wide[prompt].contains("YOU") && wide[prompt].contains('●'));
    assert!(
        !wide
            .iter()
            .any(|row| row.contains("05 ────") || row.contains("04 ────"))
    );
    assert!(!wide[prompt].contains('✓') && !wide[prompt].contains('⧉'));
    assert!(wide[prompt + 1].trim_end().ends_with('┘'));
    assert!(wide[prompt + 2].trim_end().ends_with('✓'));
    let narrow = the_timeline_text(&app, (80, 46)).join("\n");
    assert!(
        !narrow.contains("▌ Clear") && !narrow.contains("05 ──"),
        "the bubble remains on narrow terminals:\n{narrow}"
    );
}

#[test]
fn focus_does_not_repeat_prompts_in_a_floating_list() {
    let mut app = studio();
    app.sheets.view = View::Focus;
    for size in [(200, 52), (160, 48), (120, 40)] {
        let text = screen(&app, size);
        assert!(!text.contains("01  Map the MoQ"), "{size:?}");
        assert!(!text.contains("Details ·"));
    }
}

#[test]
fn focus_tables_use_the_transcript_width_without_stretching_prose() {
    let mut app = fixture();
    app.sheets.view = View::Focus;
    let text = format!(
        "{}\n\n| Key | Value |\n| --- | --- |\n| A | B |\n\n> | Key | Value |\n> | --- | --- |\n> | C | D |",
        "prose ".repeat(45)
    );
    app.transcript.messages[4]["content"] = json!([{"type":"text", "text":text}]);
    for width in [200, 120, 80, 200] {
        let frame = view::frame(&app, (width, 48));
        let mut borders = 0;
        for row in &frame.lines {
            if row.text.contains('┐') && row.text.contains('┌') {
                borders += 1;
                assert_eq!(
                    terminal::cell_width(row.text.trim_end()),
                    (width - width.min(148)) / 2 + width.min(148) - 2
                );
            }
            if row.text.contains("prose") {
                assert!(terminal::cell_width(row.text.trim()) <= 140);
            }
        }
        assert_eq!(borders, 2);
    }
}

#[test]
fn tall_session_chrome_pads_the_outer_edges() {
    let mut app = fixture();
    app.autonomy = json!({"effective": {"execution": "full_access"}});
    for view in [View::Board, View::Focus, View::Timeline] {
        app.sheets.view = view;
        for (width, height) in [(200, 31), (200, 32), (80, 24), (200, 52)] {
            let frame = view::frame(&app, (width, height));
            let pad = usize::from(height >= 32);
            assert_eq!(frame.lines.len(), height);
            assert!(frame.lines[pad].text.contains("BOARD"));
            assert!(frame.lines[pad].text.contains("FULL ACCESS"));
            let footer = &frame.lines[height - 1 - pad].text;
            assert!(footer.contains("Full Access"), "{footer}");
            assert!(footer.contains("commands"));
            assert!(frame.lines[pad].text.starts_with(" YCoding   "));
            assert!(
                frame.lines[pad + 1]
                    .text
                    .chars()
                    .all(|c| matches!(c, ' ' | '▔'))
            );
            if pad > 0 {
                assert!(frame.lines[0].text.trim().is_empty());
                assert!(frame.lines[3].text.contains("Session:"));
                assert!(frame.lines[height - 1].text.trim().is_empty());
            }
            for y in [pad + 1, height - 2 - pad] {
                let expected = if pad > 0 {
                    crate::chrome::CHROME
                } else {
                    crate::chrome::BACKGROUND
                };
                for (style, _) in terminal::cells(&frame.lines[y], width) {
                    assert_eq!(
                        style.background_color,
                        Some(crate::ink::token(&app, expected))
                    );
                }
            }
        }
    }
}

#[test]
fn running_tab_signal_traverses_the_rule_without_moving_controls() {
    use crate::atelier::{Intent, at, top_bar};
    for size in [(80, 24), (200, 58)] {
        let row = usize::from(size.1 >= 32);
        let mut app = fixture();
        for (view, label) in [
            (View::Board, "BOARD"),
            (View::Focus, "FOCUS"),
            (View::Timeline, "TIMELINE"),
        ] {
            app.sheets.view = view;
            app.transcript.running = true;
            let draw = |app: &App, tick| {
                let (lines, spots) = top_bar(app, size, tick, None);
                let text = &lines[row].text;
                let start = terminal::cell_width(&text[..text.find(label).unwrap()]);
                assert_eq!(at(&spots, row, start), Some(&Intent::View(view)));
                assert!(at(&spots, row + 1, start).is_none());
                if row == 1 {
                    assert!(lines[0].mark.is_none() && lines[1].mark.is_some());
                    assert!(matches!(at(&spots, 3, 12), Some(Intent::Run(_))));
                }
                let cells = terminal::cells(&lines[row + 1], size.0);
                let edge = &cells[start..start + label.len()];
                assert_eq!(lines[row + 1].text.trim(), "▔".repeat(label.len()));
                edge.iter()
                    .map(|(style, _)| style.foreground_color)
                    .collect::<Vec<_>>()
            };
            let still = vec![Some(crate::chrome::ACTIVE); label.len()];
            for tick in 0..label.len() {
                let mut expected = still.clone();
                expected[tick] = Some(crate::chrome::TEXT);
                if tick > 0 {
                    expected[tick - 1] = Some(crate::chrome::INFO);
                }
                assert_eq!(draw(&app, tick), expected);
            }
            app.transcript.running = false;
            assert_eq!(draw(&app, 1), still);
            app.transcript.running = true;
            app.transcript.still = true;
            assert_eq!(draw(&app, 1), still);
            app.transcript.still = false;
            app.online = false;
            assert_eq!(draw(&app, 1), still);
            app.online = true;
            app.settings.update(&["animations"], json!(false)).unwrap();
            assert_eq!(draw(&app, 1), still);
            app.settings.update(&["animations"], json!(true)).unwrap();
        }
    }
}

#[test]
fn a_root_subagent_hangs_a_twig_off_the_spine() {
    let mut app = river_studio();
    app.sheets.view = View::Focus;
    app.presentation_time = Some(0);
    let wide = the_timeline_text(&app, (200, 52));
    let twig = wide
        .iter()
        .find(|row| row.contains("subagent explore"))
        .expect("the subagent row");
    assert!(twig.starts_with(&format!("{}├─", " ".repeat(27))), "{twig}");
    let narrow = the_timeline_text(&app, (80, 52));
    assert!(
        !narrow.iter().any(|row| row.contains("subagent explore")),
        "no twig where the spine is not drawn"
    );
}

fn live_row(app: &App, size: (usize, usize)) -> Option<(usize, crate::testing::Grid)> {
    let grid = crate::testing::grid(&view::frame(app, size));
    let row = grid
        .rows()
        .iter()
        .position(|row| row.contains("● Working"))?;
    Some((row, grid))
}

#[test]
fn lifecycle_one_live_row_keeps_the_reader_and_draft_still() {
    for size in [(209, 51), (80, 24)] {
        let mut app = fixture();
        app.rail.changes = Some(false);
        app.transcript.messages[4]["time"] = json!({"created":5100});
        app.draft.insert("retained draft");
        let mut position = None;
        let mut trace = Vec::new();
        let reader = crate::view::chat_geometry(&app, size);
        for (running, children, at) in [
            (true, 0, 6000),
            (true, 3, 26000),
            (true, 1, 36000),
            (false, 1, 36001),
            (false, 0, 36002),
        ] {
            app.transcript.clock = Some(at);
            app.transcript.running = running;
            app.subagents = children;
            let frame = view::frame(&app, size);
            let rows = &frame.lines;
            assert_eq!(
                crate::view::chat_geometry(&app, size),
                reader,
                "{size:?} {trace:?}"
            );
            let draft = rows
                .iter()
                .position(|row| row.text.contains("retained draft"))
                .unwrap();
            let activity = rows
                .iter()
                .position(|row| row.text.contains("● Working") || row.text.contains("Background"));
            let false_warning = rows.iter().any(|row| {
                row.text.contains("no events for 20s")
                    || row.text.contains("YCODING /")
                    || row.text.contains("cooking")
                    || row.text.contains("Synchronizing session")
            });
            trace.push((
                running,
                children,
                draft,
                activity,
                false_warning,
                crate::live::rows(&app, size.0).len(),
            ));
            if let Some(prev) = position {
                assert_eq!(prev, draft, "{size:?} {trace:?}");
            }
            position = Some(draft);
        }
        eprintln!("live geometry {size:?} {trace:?}");
        let live = trace[0].3.unwrap();
        assert!(
            trace[..4]
                .iter()
                .all(|row| row.3 == Some(live) && !row.4 && row.5 == 1),
            "{trace:?}"
        );
        assert_eq!(trace[4].3, None);
        assert_eq!(trace[4].5, 0);
    }
}

#[test]
fn signal_live_samples_hold_until_the_next_step() {
    let mut app = scene("live", false);
    app.transcript.clock = None;
    let mut sample = |time| {
        app.presentation_time = Some(time);
        let (row, grid) = live_row(&app, (80, 24)).unwrap();
        grid.row(row)[3..12]
            .iter()
            .map(|cell| cell.fg)
            .collect::<Vec<_>>()
    };
    let frames = (0..8)
        .map(|i| {
            let first = sample(i * 250);
            assert_eq!(first, sample(i * 250 + 249));
            first
        })
        .collect::<Vec<_>>();
    assert!(frames.windows(2).all(|pair| pair[0] != pair[1]));
    assert_eq!(frames[0][2..], sample(2_000)[2..]);
}

#[test]
fn the_live_row_shimmers_only_while_the_unit_runs_and_animations_are_on() {
    let size = (160, 48);
    let at = |setup: &dyn Fn(&mut App), time: u64| {
        let mut app = scene("live", false);
        setup(&mut app);
        app.presentation_time = Some(time);
        app.transcript.clock = None;
        live_row(&app, size)
    };
    let label = |found: &Option<(usize, crate::testing::Grid)>| {
        let (row, grid) = found.as_ref().expect("the live row");
        let start = grid.rows()[*row].find("Working").unwrap();
        let x = grid.rows()[*row][..start].chars().count();
        (0..7)
            .map(|cell| grid[((x + cell) as u16, *row as u16)].fg)
            .collect::<Vec<_>>()
    };
    let sweep = crate::ink::SHIMMER_SWEEP_MS;
    let frames = (0..8)
        .map(|step| label(&at(&|_| {}, step * sweep / 8)))
        .collect::<Vec<_>>();
    assert!(
        frames.windows(2).any(|pair| pair[0] != pair[1]),
        "a lighter band sweeps the label"
    );
    assert_eq!(
        label(&at(&|_| {}, 0)),
        label(&at(&|_| {}, sweep * 3)),
        "the sweep repeats"
    );
    let still = |app: &mut App| {
        app.apply_settings(crate::settings::Settings::with(
            json!({"theme": {"name": "ycoding", "mode": "dark"}, "animations": false}),
        ));
    };
    assert_eq!(
        at(&still, 0).map(|found| found.1.rows()),
        at(&still, sweep / 3).map(|found| found.1.rows()),
        "animations off draw a still row"
    );
    assert_eq!(label(&at(&still, 0)), label(&at(&still, sweep / 3)));
    let idle = |app: &mut App| app.transcript.running = false;
    assert!(at(&idle, 0).is_none(), "no live row once the unit settles");
    let board = |app: &mut App| app.sheets.view = View::Board;
    assert!(at(&board, 0).is_none(), "the live row belongs to Focus");
}

#[test]
fn silence_does_not_present_a_stall_or_change_the_live_tone() {
    let mut app = scene("live", false);
    app.apply_settings(crate::settings::Settings::with(
        json!({"theme":{"name":"ycoding","mode":"dark"},"animations":false}),
    ));
    let mut sample = |at| {
        app.transcript.clock = Some(at);
        let (row, grid) = live_row(&app, (160, 48)).unwrap();
        let text = &grid.rows()[row];
        assert!(!text.contains("no events"), "{text}");
        let x = text[..text.find("Working").unwrap()].chars().count();
        grid[(x as u16, row as u16)].fg
    };
    assert_eq!(sample(6_000), sample(86_000));
}

#[test]
fn board_and_timeline_composers_grow_wrap_scroll_and_hit_test_like_focus() {
    let size = (100, 30);
    for view in [View::Board, View::Timeline] {
        let mut app = fixture();
        app.sheets.view = view;
        let _ = app.edit(Key::Char('i'), size);
        let empty = view::composer_area(&app, size).unwrap();
        let draft = format!("first\n{}\nlast", "a".repeat(100));
        app.draft.insert(&draft);
        let area = view::composer_area(&app, size).unwrap();
        assert_eq!(area.rows, 4, "{view:?}");
        assert_eq!(area.top + 1, empty.top);
        let frame = view::frame(&app, size);
        assert!(frame.lines[area.top].text.contains("first"));
        assert_eq!(
            frame.cursor,
            Some(((area.left + 4) as u16, (area.top + 3) as u16))
        );
        let (row, col) = (area.top + 2, area.left + 1);
        let _ = app.edit(Key::MouseDown { row, col }, size);
        let _ = app.edit(Key::Click { row, col }, size);
        let _ = app.edit(Key::Char('X'), size);
        assert_eq!(app.draft.cursor(), "first\n".len() + area.width + 2);
        app.draft.replace(&format!("{}end", "row\n".repeat(40)));
        for size in [size, (160, 48), (80, 20)] {
            let frame = view::frame(&app, size);
            let area = view::composer_area(&app, size).unwrap();
            assert_eq!(area.rows, crate::atelier::max_text_rows(size.1));
            assert_eq!(
                usize::from(frame.cursor.unwrap().1),
                area.top + area.rows - 1
            );
            assert!(frame.lines[area.top + area.rows - 1].text.contains("end"));
            assert_eq!(frame.lines.len(), size.1);
            assert!(
                view::hotspots(&app, size)
                    .iter()
                    .any(|spot| spot.row >= size.1 - crate::atelier::bar_rows(size.1))
            );
        }
        app.draft.replace("short");
        assert_eq!(view::composer_area(&app, size).unwrap().top, empty.top);
        let _ = app.edit(Key::Escape, size);
        assert!(view::frame(&app, size).cursor.is_none());
        assert_eq!(app.draft.text(), "short");
    }
}

#[test]
fn the_composer_card_holds_three_text_rows_and_grows_to_two_fifths_then_scrolls() {
    let card_text_rows = |app: &App, size: (usize, usize)| {
        let rows = crate::testing::grid(&view::frame(app, size)).rows();
        let top = rows
            .iter()
            .rposition(|row| row.trim_start().starts_with('▗') && row.trim_end().ends_with('▖'))
            .expect("the composer cap");
        let bottom = rows
            .iter()
            .rposition(|row| row.trim_start().starts_with('▝') && row.trim_end().ends_with('▘'))
            .expect("the composer base");
        bottom - top - 1 - if size.0 >= 148 { 1 } else { 3 }
    };
    for size in [(100, 30), (160, 48), (200, 52)] {
        let mut app = studio();
        app.sheets.view = View::Focus;
        app.presentation_time = Some(0);
        assert_eq!(
            card_text_rows(&app, size),
            crate::atelier::MIN_TEXT_ROWS,
            "{size:?}: an empty draft keeps three text rows"
        );
        let long = (0..60)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        app.draft.insert(&long);
        let grown = card_text_rows(&app, size);
        assert_eq!(
            grown,
            crate::atelier::max_text_rows(size.1),
            "{size:?}: the card grows to about two fifths of the height"
        );
        assert!(grown + crate::atelier::CARD_ROWS <= size.1 * 2 / 5 + 1);
        let shown = screen(&app, size);
        assert!(
            shown.contains("line 59") && !shown.contains("line 0\n"),
            "{size:?}: the draft scrolls to the caret:\n{shown}"
        );
    }
}

#[test]
fn the_top_bar_is_one_row_over_a_desk_row_at_every_width_and_view() {
    for width in [80, 100, 160, 200] {
        let size = (width, 40);
        let mut screens = vec![("landing", home())];
        for (name, view) in [
            ("board", View::Board),
            ("focus", View::Focus),
            ("timeline", View::Timeline),
        ] {
            let mut app = atelier_rich();
            app.sheets.view = view;
            screens.push((name, app));
        }
        for (name, app) in &screens {
            let rows = crate::testing::grid(&view::frame(app, size)).rows();
            let header = 1;
            assert!(
                rows[header].starts_with(" Y"),
                "{name} {width}: {}",
                rows[header]
            );
            assert!(
                rows[header].contains('●'),
                "{name} {width}: {}",
                rows[header]
            );
            assert!(
                terminal::cell_width(&rows[header]) <= width,
                "{name} {width}: {}",
                rows[header]
            );
            assert!(
                rows[header + 1]
                    .chars()
                    .all(|cell| cell == ' ' || cell == '▔'),
                "{name} {width}: a desk row under the bar, marking only the active tab:\n{}",
                rows[header + 1]
            );
            assert_eq!(
                rows[header + 1].contains('▔'),
                *name != "landing" && rows[header].contains("FOCUS"),
                "{name} {width}: the rule marks the active tab when tabs show"
            );
            assert!(
                !rows[header + 1].contains("SANDBOXED") && !rows[header + 1].contains("TIMELINE"),
                "{name} {width}: nothing wraps"
            );
        }
    }
}

#[test]
fn each_subagent_keeps_one_hue_on_the_timeline_lane_and_the_focus_twig() {
    let size = (200, 52);
    let colour_at = |app: &App, needle: &str, glyph: char| {
        let grid = crate::testing::grid(&view::frame(app, size));
        let rows = grid.rows();
        let y = rows
            .iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("{needle}:\n{}", rows.join("\n")));
        let x = rows[y].chars().position(|cell| cell == glyph).unwrap();
        grid[(x as u16, y as u16)].fg
    };
    let mut app = atelier_rich();
    app.presentation_time = Some(0);
    app.sheets.view = View::Timeline;
    let lanes = [
        "explore · Audit the bench harness",
        "review · Probe flaky bench targets",
        "plan · Size the cache",
    ]
    .map(|label| colour_at(&app, label, '╮'));
    assert!(
        lanes[0] != lanes[1] || lanes[1] != lanes[2],
        "subagents get distinct hues: {lanes:?}"
    );
    app.sheets.view = View::Focus;
    let twig = colour_at(&app, "subagent review · Probe flaky bench targets", '├');
    assert_eq!(twig, lanes[1], "the Focus twig wears its Timeline lane hue");
}

#[test]
fn a_docked_composer_keeps_three_text_rows_while_a_gate_is_open() {
    for size in [(200, 52), (140, 40), (100, 30)] {
        let app = scene("focus", false);
        let rows = crate::testing::grid(&view::frame(&app, size)).rows();
        let joined = rows.join("\n");
        assert!(joined.contains("Permission · bash"), "{joined}");
        let top = rows
            .iter()
            .rposition(|row| row.trim_start().starts_with('▗') && row.trim_end().ends_with('▖'))
            .unwrap_or_else(|| panic!("the composer cap at {size:?}:\n{joined}"));
        let bottom = rows
            .iter()
            .rposition(|row| row.trim_start().starts_with('▝') && row.trim_end().ends_with('▘'))
            .unwrap_or_else(|| panic!("the composer base at {size:?}:\n{joined}"));
        let draft = rows
            .iter()
            .position(|row| row.contains("Message YCoding…"))
            .expect("the placeholder");
        assert_eq!(
            bottom - top - 1,
            1 + crate::atelier::MIN_TEXT_ROWS + 2,
            "padding, three text rows, the send row and padding at {size:?}:\n{joined}"
        );
        assert_eq!(draft, top + 2, "{size:?}:\n{joined}");
        assert!(
            rows[draft + 1]
                .trim()
                .trim_start_matches('▌')
                .trim()
                .is_empty(),
            "the send row keeps its distance from the placeholder at {size:?}:\n{joined}"
        );
    }
}

#[test]
fn tool_cards_in_focus_sit_between_rounded_half_block_caps() {
    let app = scene("focus", false);
    let rows = crate::testing::grid(&view::frame(&app, (200, 52))).rows();
    let edit = rows
        .iter()
        .position(|row| row.contains("← Edit apps/moq/src/credit.rs"))
        .expect("the edit card");
    assert!(rows[edit - 1].contains("▗▄▄") && rows[edit - 1].contains("▄▖"));
    assert!(rows[edit + 1].contains("▝▀▀") && rows[edit + 1].contains("▀▘"));
}

#[test]
fn the_timeline_separates_prompts_with_a_rule_and_ties_replies_to_the_thread() {
    let app = scene("timeline", false);
    for size in [(200, 52), (160, 42)] {
        let rows = the_timeline_text(&app, size);
        let joined = rows.join("\n");
        let prompt = rows
            .iter()
            .position(|row| row.contains('●') && row.contains("Clear the stale benchmark"))
            .unwrap_or_else(|| panic!("the newest prompt at {size:?}:\n{joined}"));
        assert!(
            rows[..prompt]
                .iter()
                .any(|row| row.contains("The carrier suite passes")),
            "the previous prompt's events lead into the newest at {size:?}:\n{joined}"
        );
        assert!(
            rows[prompt - 1].contains('┄'),
            "a rule above each prompt at {size:?}:\n{joined}"
        );
        let reply = rows
            .iter()
            .find(|row| row.contains("Three stale bench"))
            .expect("the reply card");
        assert!(
            reply.contains("○──"),
            "the leader leaves the reply node: {reply}"
        );
    }
}

#[test]
fn recent_sessions_stack_complete_titles_with_state_and_age() {
    let mut app = home();
    app.presentation_time = Some(1_000_000);
    let rows = the_timeline_text(&app, (200, 52));
    let label = rows
        .iter()
        .position(|row| row.contains("RECENT SESSIONS"))
        .unwrap();
    assert!(rows[label - 2].contains('▝') && !rows[label - 1].contains('▀'));
    let title = &rows[label + 1];
    assert!(
        title.contains("Credit window for the carrier / atelier")
            && title.contains("IDLE")
            && title.contains("0 min ago"),
        "{title}"
    );
    assert!(!title.contains('…'));
    assert!(rows[label + 2].contains("Fix the scroll anchor / studio"));
    assert!(rows[label + 3].contains("Daylight palette review / atelier"));
}

mod gauges {
    use super::*;

    fn reporting(context: Value, cache: Value) -> App {
        let mut app = fixture();
        app.diagnostics = Some(json!({
            "model": {"providerID": "test", "id": "test-model"},
            "context": context,
            "cache": cache,
        }));
        app
    }

    #[test]
    fn reported_context_and_cache_read_as_percent() {
        let app = reporting(
            json!({"percent": 33.0, "total": 33_000, "limit": 100_000}),
            json!({"hitRatio": 0.82, "readReported": true, "writeReported": true}),
        );
        assert_eq!(crate::rail::context_percent(&app), Some((33.0, "")));
        assert_eq!(crate::rail::cache_hit(&app), Some(82.0));
    }

    #[test]
    fn unreported_gauges_stay_unreported_and_never_zero() {
        let mut idle = fixture();
        idle.diagnostics = None;
        assert_eq!(crate::rail::context_percent(&idle), None);
        assert_eq!(crate::rail::cache_hit(&idle), None);
        let app = reporting(
            json!({}),
            json!({"hitRatio": 0.0, "readReported": false, "writeReported": false}),
        );
        assert_eq!(crate::rail::context_percent(&app), None);
        assert_eq!(
            crate::rail::cache_hit(&app),
            None,
            "a ratio the provider did not report reads is not a 0% hit"
        );
    }

    #[test]
    fn high_context_usage_is_reported_as_is_with_its_estimate_mark() {
        let mut app = reporting(
            json!({"percent": 97.0, "total": 97_000, "limit": 100_000}),
            json!({"readReported": false}),
        );
        assert_eq!(crate::rail::context_percent(&app), Some((97.0, "")));
        let diagnostics = app.diagnostics.as_mut().unwrap();
        diagnostics["model"] = json!({"providerID": "anthropic", "id": "opus"});
        diagnostics["cache"]["mechanism"] = json!("provider-reported");
        assert_eq!(crate::rail::context_percent(&app), Some((97.0, "~")));
    }

    #[test]
    fn the_speed_tier_names_fast_and_ultrafast_models_only() {
        let catalog = vec![
            json!({"providerID": "openai", "id": "solver", "name": "Solver"}),
            json!({"providerID": "openai", "id": "solver-fast", "name": "Solver Fast", "speed": {"base": "solver", "tier": "fast"}}),
            json!({"providerID": "openai", "id": "solver-ultrafast", "name": "Solver Ultrafast", "speed": {"base": "solver", "tier": "ultrafast"}}),
        ];
        let ink = |id: &str| {
            crate::chrome::model_speed_ink(&json!({"providerID": "openai", "id": id}), &catalog)
        };
        assert_eq!(ink("solver-fast"), Some(crate::chrome::FAST));
        assert_eq!(ink("solver-ultrafast"), Some(crate::chrome::ULTRAFAST));
        assert_eq!(ink("solver"), None);
    }
}

#[test]
fn the_ribbon_centers_ordinals_over_segments_and_a_reply_is_a_raised_card_on_the_thread() {
    let size = (200, 52);
    let mut app = river_studio();
    app.sheets.view = View::Timeline;
    app.presentation_time = Some(0);
    let _ = app.edit(Key::Char('h'), size);
    let _ = app.edit(Key::Char('h'), size);
    let grid = crate::testing::grid(&view::frame(&app, size));
    let at = |x: usize, y: usize| &grid[(x as u16, y as u16)];
    let rows = the_timeline_text(&app, size);
    let ribbon = rows.iter().position(|row| row.contains("━━━━")).unwrap();
    let desk = at(0, ribbon - 1).bg;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for x in 0..grid.width {
        if !["━", "╌", "▌", "◆"].contains(&at(x, ribbon).symbol()) {
            continue;
        }
        match runs.last_mut() {
            Some(run) if run.1 == x => run.1 = x + 1,
            _ => runs.push((x, x + 1)),
        }
    }
    assert_eq!(runs.len(), 5, "one segment per unit:\n{}", rows[ribbon]);
    for (index, (start, end)) in runs.iter().enumerate() {
        let label = (index + 1).to_string();
        let digits = (*start..*end)
            .filter(|x| at(*x, ribbon - 1).symbol() != " ")
            .collect::<Vec<_>>();
        let text = digits
            .iter()
            .map(|x| at(*x, ribbon - 1).symbol())
            .collect::<String>();
        assert_eq!(text, label, "the ordinal sits over its own segment");
        assert!(
            (2 * digits[0] + digits.len()).abs_diff(start + end) <= 1,
            "ordinal {label} is centered over {start}..{end}:\n{}",
            rows[ribbon - 1]
        );
        assert_eq!(
            format!("{:?}", at(digits[0], ribbon - 1).bg),
            format!("{desk:?}"),
            "no chip fill behind an ordinal"
        );
    }
    let underline = (0..grid.width)
        .filter(|x| at(*x, ribbon + 1).symbol() == "▔")
        .collect::<Vec<_>>();
    let selected = runs[3];
    assert_eq!(
        underline,
        (selected.0..selected.1).collect::<Vec<_>>(),
        "a thin underline spans exactly the selected segment"
    );
    assert!(at(selected.0 + (selected.1 - selected.0 - 1) / 2, ribbon - 1).bold);

    let y = rows
        .iter()
        .rposition(|row| row.contains("Added stalled_delta"))
        .unwrap();
    let node = (0..grid.width).find(|x| at(*x, y).symbol() == "○").unwrap();
    let card = (node + 1..grid.width)
        .find(|x| format!("{:?}", at(*x, y).bg) != format!("{desk:?}"))
        .expect("the reply sits on a filled card");
    assert!(card > node + 1, "a leader joins the node to the card");
    assert!(
        (node + 1..card).all(|x| at(x, y).symbol() == "─"),
        "the leader runs unbroken into the card:\n{}",
        rows[y]
    );
    let fill = format!("{:?}", at(card, y).bg);
    assert_eq!(at(card, y - 1).symbol(), "▗", "a raised cap tops the card");
    assert_eq!(
        at(card, y + 1).symbol(),
        "▝",
        "a raised base closes the card"
    );
    assert_eq!(format!("{:?}", at(card, y - 1).fg), fill);
    assert_eq!(format!("{:?}", at(card, y + 1).fg), fill);
    let text = rows[y].find("Added").unwrap();
    let text = terminal::cell_width(&rows[y][..text]);
    assert!(text >= card + 2, "the card pads its text");
    assert_eq!(format!("{:?}", at(text, y).bg), fill);
}

#[test]
fn board_and_timeline_complete_slash_commands() {
    for view in [View::Board, View::Timeline] {
        let size = (80, 24);
        let mut app = fixture();
        app.sheets.view = view;
        app.commands = vec![json!({"name":"ztest"}), json!({"name":"ztesttwo"})];
        app.edit(Key::Char('i'), size);
        app.edit(Key::Char('/'), size);
        assert!(screen(&app, size).contains("/ COMMANDS"), "{view:?}");
        app.edit(Key::Escape, size);
        assert!(app.sheets.composing);
        for c in "/ztest".chars() {
            app.edit(Key::Char(c), size);
        }
        let shown = screen(&app, size);
        let mut choices = shown
            .lines()
            .filter(|row| row.contains('┃') && row.contains("/ztest"));
        assert!(choices.next().unwrap().contains("/ztest "), "{shown}");
        assert!(choices.next().unwrap().contains("/ztesttwo"), "{shown}");
        app.edit(Key::Down, size);
        assert_eq!(app.slash, Some(1));
        app.edit(Key::Tab, size);
        assert_eq!(app.draft.text(), "/ztesttwo ");
        assert!(!screen(&app, size).contains("/ COMMANDS"));
        assert_eq!(app.sheets.view, view);
        assert!(!app.sheets.pinned);
        app.edit(Key::Escape, size);
        assert!(!app.sheets.composing);
    }
}

#[test]
fn board_and_timeline_complete_mentions() {
    for view in [View::Board, View::Timeline] {
        let size = (160, 48);
        let mut app = fixture();
        app.sheets.view = view;
        app.agents = vec![json!({"id":"helper","name":"Helper","mode":"subagent"})];
        for c in "i@hel".chars() {
            app.edit(Key::Char(c), size);
        }
        let frame = view::frame(&app, size);
        let (_, y) = frame.cursor.unwrap();
        assert!(
            frame.lines[usize::from(y) - 3].text.contains("@helper"),
            "{view:?}"
        );
        app.edit(Key::Enter, size);
        assert_eq!(app.draft.text(), "@helper ");
        assert!(app.sheets.composing);
        assert_eq!(app.sheets.view, view);
    }
}

#[test]
fn board_and_timeline_preview_draft_thumbnails() {
    use crate::graphics::decode::tests::{png_bytes, solid};
    for view in [View::Board, View::Timeline] {
        let mut app = fixture();
        app.sheets.view = view;
        app.edit(Key::Char('i'), (80, 24));
        app.draft.attach(
            ["one.png", "two.png"]
                .into_iter()
                .map(|name| crate::clipboard::File {
                    name: name.into(),
                    mime: "image/png",
                    bytes: png_bytes(&solid(80, 40, [255, 0, 0, 255])),
                })
                .collect(),
        );
        for size in [(80, 24), (160, 48)] {
            let frame = view::frame(&app, size);
            let (_, y) = frame.cursor.unwrap();
            let label = usize::from(y) - 3;
            assert!(
                frame.lines[label].text.contains("2 two.png"),
                "{view:?} {size:?}"
            );
            let row = label - crate::pictures::THUMB_ROWS;
            let col = usize::from(frame.lines[row].images[1].col);
            assert!(!view::board_rows(&app, size).contains(&row));
            app.edit(Key::MouseDown { row, col }, size);
            app.edit(Key::Click { row, col }, size);
            assert!(matches!(app.modal, Modal::Image(_)));
            assert!(screen(&app, size).contains("two.png"));
            app.edit(Key::Escape, size);
            assert!(app.sheets.composing);
            assert_eq!(app.sheets.view, view);
        }
    }
}

#[test]
fn the_board_composer_takes_the_keys_on_its_key_and_hands_them_back_on_escape() {
    let size = (160, 48);
    let mut app = fixture();
    app.sheets.view = View::Board;
    app.draft.replace("keep");
    let shown = screen(&app, size);
    assert!(shown.contains("i to write"), "{shown}");
    assert!(shown.contains("▸ "), "the Board has the keys: {shown}");
    assert!(view::frame(&app, size).cursor.is_none());

    let _ = app.edit(Key::Char('i'), size);
    assert!(app.sheets.composing);
    for key in [
        Key::Char(' '),
        Key::Char('h'),
        Key::Char('2'),
        Key::Paste("x".into()),
    ] {
        let _ = app.edit(key, size);
    }
    assert_eq!(app.draft.text(), "keep h2x");
    assert_eq!(app.sheets.view, View::Board);
    let frame = view::frame(&app, size);
    let shown = screen(&app, size);
    assert!(
        shown.contains("keep h2x") && shown.contains("enter send") && !shown.contains("i to write"),
        "{shown}"
    );
    assert!(
        !shown.contains("▸ "),
        "the Board's focus is parked while the composer has the keys: {shown}"
    );
    let (x, y) = frame.cursor.expect("a caret in the Board composer");
    assert_eq!(
        usize::from(x),
        crate::atelier::TEXT_COLUMN + terminal::cell_width("keep h2x")
    );
    let row = terminal::cells(&frame.lines[usize::from(y)], size.0);
    assert_eq!(row[1].1, "▌");
    assert_eq!(
        row[1].0.foreground_color,
        Some(crate::ink::token(&app, crate::chrome::ACTIVE)),
        "a cobalt edge marks the composer that types"
    );

    let _ = app.edit(Key::Escape, size);
    assert!(!app.sheets.composing);
    assert_eq!(app.sheets.view, View::Board);
    let _ = app.edit(Key::Char('h'), size);
    assert_eq!(
        app.draft.text(),
        "keep h2x",
        "board keys never reach the draft"
    );
    assert!(screen(&app, size).contains("▸ "));

    let _ = app.edit(Key::Char('i'), size);
    app.draft.replace("ship it");
    let _ = app.edit(Key::Enter, size);
    assert!(app.draft.text().is_empty(), "Enter sends from the Board");
    assert_eq!(app.sheets.view, View::Board);
    assert!(
        app.sheets.composing,
        "the composer keeps the keys after a send"
    );

    app.switch_view(View::Focus);
    app.switch_view(View::Board);
    assert!(
        !app.sheets.composing,
        "returning to the Board gives it the keys"
    );
}

#[test]
fn clicking_the_board_composer_gives_it_the_keys_and_a_sheet_click_takes_them_back() {
    let size = (160, 48);
    let mut app = studio();
    app.sheets.view = View::Board;
    app.draft.insert("keep");
    let area = view::composer_area(&app, size).expect("the Board composer takes clicks");
    let (row, col) = (area.top, area.left);
    let _ = app.edit(Key::MouseDown { row, col }, size);
    let _ = app.edit(Key::Click { row, col }, size);
    assert!(app.sheets.composing);
    let _ = app.edit(Key::Char('h'), size);
    assert_eq!(app.draft.text(), "hkeep", "the click placed the caret");
    let spots = view::hotspots(&app, size);
    let spot = spots
        .iter()
        .find(|spot| matches!(spot.intent, crate::atelier::Intent::Sheet(_)))
        .expect("a sheet hotspot");
    let (row, col) = (spot.row, spot.cols.start);
    let _ = app.edit(Key::MouseDown { row, col }, size);
    let _ = app.edit(Key::Click { row, col }, size);
    assert!(
        !app.sheets.composing,
        "a sheet click gives the Board the keys"
    );
    let _ = app.edit(Key::Char('k'), size);
    assert_eq!(app.draft.text(), "hkeep");
}

#[test]
fn working_agents_move_a_highlight_down_their_bar_without_moving_text() {
    use crate::atelier::Intent;
    use crate::sheet::Key as Sheet;
    let mut app = river_studio();
    for kind in [
        decision::Kind::Permission,
        decision::Kind::Guardrail,
        decision::Kind::ChildQuestion,
    ] {
        app.establish_decisions(kind, Vec::new());
    }
    app.sheets.view = View::Board;
    let unit = crate::sheet_view::model(&app)
        .units
        .last()
        .unwrap()
        .id
        .clone();
    for width in [90, 200] {
        let size = (width, 100);
        let spots = view::hotspots(&app, size);
        let mut draw = |time| {
            app.presentation_time = Some(time);
            crate::testing::grid(&view::frame(&app, size))
        };
        let before = draw(0);
        let after = draw(STEP);
        for (key, active) in [
            (Sheet::Agent(unit.clone()), true),
            (Sheet::Child(unit.clone(), "ses_child_probe".into()), true),
            (Sheet::Child(unit.clone(), "ses_child_audit".into()), false),
        ] {
            let spot = spots
                .iter()
                .find(|spot| matches!(&spot.intent, Intent::Sheet(candidate) if candidate == &key))
                .unwrap();
            let bar = |grid: &crate::testing::Grid, offset| {
                let cell = &grid.row(spot.row + offset)[spot.cols.start];
                assert_eq!(cell.symbol(), "▌", "{width} {key:?}");
                cell.fg
            };
            assert_eq!(bar(&before, 0) != bar(&after, 0), active, "{width} {key:?}");
            assert_eq!(bar(&before, 0), bar(&after, 2), "{width} {key:?}");
        }
    }
}

#[test]
fn only_wires_into_running_cards_move_and_only_while_animations_are_on() {
    use crate::sheet::{Key as Sheet, Tone};
    let settled = |mut app: App| {
        for kind in [
            decision::Kind::Permission,
            decision::Kind::Guardrail,
            decision::Kind::ChildQuestion,
        ] {
            app.establish_decisions(kind, Vec::new());
        }
        app.sheets.view = View::Board;
        app
    };
    let app = settled(river_studio());
    let board = crate::sheet_view::model(&app);
    let unit = board.units.last().unwrap().id.clone();
    let tone = |to: Sheet| {
        board
            .wires
            .iter()
            .find(|wire| wire.to == to)
            .map(|wire| wire.tone)
    };
    let running = [Sheet::Agent(unit.clone()), Sheet::Shell(unit.clone())];
    for key in running
        .iter()
        .chain([&Sheet::Child(unit.clone(), "ses_child_probe".into())])
    {
        assert_eq!(tone(key.clone()), Some(Tone::Running), "{key:?}");
    }
    assert_eq!(
        tone(Sheet::Child(unit.clone(), "ses_child_audit".into())),
        Some(Tone::Settled)
    );
    assert!(
        board
            .wires
            .iter()
            .filter(|wire| matches!(wire.to, Sheet::Diff(_)))
            .all(|wire| wire.tone != Tone::Running),
        "a diff is never a running card"
    );

    let size = (200, 52);
    let draw = |animations: bool, time: u64| {
        let mut app = settled(river_studio());
        if !animations {
            app.apply_settings(crate::settings::Settings::with(
                json!({"animations": false}),
            ));
        }
        app.presentation_time = Some(time);
        crate::sheet_view::painted::reset();
        let lines = view::frame(&app, size).lines;
        let record = crate::sheet_view::painted::take();
        let body = crate::view::board_rows(&app, size);
        (lines[body].to_vec(), record.marching)
    };
    let (still, marching) = draw(true, 0);
    assert_eq!(
        marching.iter().collect::<std::collections::BTreeSet<_>>(),
        running.iter().collect(),
        "only the drawn wires into running cards march"
    );
    assert_ne!(still, draw(true, 2 * STEP).0, "a running wire moves");
    let (off, marching) = draw(false, 0);
    assert!(marching.is_empty(), "animations off draws still wires");
    for time in [STEP, 2 * STEP, 5 * STEP, DIM] {
        assert_eq!(
            off,
            draw(false, time).0,
            "animations off is still at {time}"
        );
    }
    let mut done = fixture();
    done.sheets.view = View::Board;
    let mut at = |time: u64| {
        done.presentation_time = Some(time);
        view::frame(&done, size).lines
    };
    let first = at(0);
    assert!(
        [STEP, 2 * STEP, DIM]
            .into_iter()
            .all(|time| at(time) == first),
        "a settled Board is still"
    );
}

#[test]
fn the_focused_board_sheet_is_raised_above_its_neighbours() {
    let size = (160, 48);
    let mut app = fixture();
    app.sheets.view = View::Board;
    let frame = view::frame(&app, size);
    let rows = crate::testing::grid(&frame).rows();
    let title = |rows: &[String], needle: &str| {
        let y = rows.iter().position(|row| row.contains(needle)).unwrap();
        let x = terminal::cell_width(&rows[y][..rows[y].find(needle).unwrap()]);
        (x, y)
    };
    let fill = |frame: &terminal::Frame, (x, y): (usize, usize)| {
        terminal::cells(&frame.lines[y], size.0)[x]
            .0
            .background_color
    };
    let token = |color| Some(crate::ink::token(&app, color));
    let focused = title(&rows, "▸ ");
    assert_eq!(fill(&frame, focused), token(crate::chrome::RAISED));
    let other = rows
        .iter()
        .enumerate()
        .find_map(|(y, row)| {
            let at = row.find("PROMPT")?;
            if row.contains("01 PROMPT") {
                return None;
            }
            (!row[..at].ends_with("▸ ")).then(|| (terminal::cell_width(&row[..at]), y))
        })
        .expect("an unfocused sheet");
    assert_eq!(fill(&frame, other), token(crate::dialog::PANEL));
    assert_ne!(token(crate::dialog::PANEL), token(crate::chrome::RAISED));
    app.sheets.composing = true;
    let frame = view::frame(&app, size);
    assert_eq!(
        fill(&frame, focused),
        Some(crate::ink::token(&app, crate::dialog::PANEL)),
        "a parked focus lowers its sheet"
    );
}

#[test]
fn signal_structure_board_stays_aligned_through_resize() {
    let mut app = studio();
    app.sheets.view = View::Board;
    for size in [(160, 52), (120, 40), (80, 24), (144, 46), (160, 52)] {
        for time in [0, 250, 1750, 3750] {
            app.presentation_time = Some(time);
            let rows = the_timeline_text(&app, size);
            assert_eq!(rows.len(), size.1);
            assert!(rows.iter().all(|row| terminal::cell_width(row) <= size.0));
            if size.0 == 80 {
                assert!(rows[2].contains("MINIMAP"));
                assert!(rows[3].contains("Clear the stale"));
                assert!(rows.iter().any(|row| row.contains("APPROVAL GATE")));
                continue;
            }
            assert!(
                rows[3].contains("Session:") && rows[3].contains(&format!("{}×{}", size.0, size.1)),
                "{}",
                rows[3]
            );
            let cols = ["01 PROMPT", "02 AGENTS", "03 ARTIFACTS", "04 GATE"]
                .map(|name| terminal::cell_width(rows[5].split_once(name).expect(name).0));
            assert_eq!(cols[1] - cols[0], cols[2] - cols[1]);
            assert_eq!(cols[2] - cols[1], cols[3] - cols[2]);
            assert!(rows[5].contains("1 pending"));
            assert!(rows[5].contains("1 run"));
            assert!(rows[6..10].iter().any(|row| row.contains("APPROVAL GATE")));
        }
    }
}
#[test]
fn signal_structure_landing() {
    let rows = the_timeline_text(&home(), (144, 46));
    let y = |text: &str| rows.iter().position(|row| row.contains(text)).expect(text);
    assert!(y("SIGNAL TUI") < y("Message YCoding"));
    assert!(y("Message YCoding") < y("STARTER ACTIONS"));
    assert_eq!(y("[1]"), y("[4]"));
    assert!(y("[1]") < y("RECENT SESSIONS"));
    assert_eq!(
        y("Credit window for the carrier") + 1,
        y("Fix the scroll anchor")
    );
}
#[test]
fn signal_structure_focus_and_timeline() {
    let mut app = fixture();
    let grid = crate::testing::grid(&view::frame(&app, (140, 46)));
    let rows = grid.rows();
    let at = rows
        .iter()
        .position(|row| row.contains("Fix the overflow bug"))
        .unwrap();
    assert!(!rows.iter().any(|line| line.contains("YOU")));
    assert!(rows[at - 1].trim_end().ends_with('┐'));
    assert!(rows[at].trim_end().ends_with('│'));
    assert_eq!(grid.row(at)[123].bg, grid.row(at + 1)[123].bg);
    assert_ne!(grid.row(at)[123].bg, grid.row(at)[0].bg);
    app.sheets.view = View::Timeline;
    let size = (144, 46);
    app.edit(Key::Function(7, false), size);
    let rows = the_timeline_text(&app, size);
    let header = rows
        .iter()
        .find(|row| row.contains("EVENT STREAM"))
        .unwrap();
    let x = terminal::cell_width(header.split_once("INSPECTOR").unwrap().0);
    assert!((80..=96).contains(&x));
    assert!(rows.iter().any(|row| {
        row.chars()
            .skip(x)
            .collect::<String>()
            .contains("Fixed the overflow")
    }));
    app.edit(Key::Up, size);
    app.edit(Key::Up, size);
    let previous = the_timeline_text(&app, size);
    assert!(
        previous.iter().any(|line| line
            .chars()
            .skip(x)
            .collect::<String>()
            .contains("src/parse.rs")),
        "{}",
        previous.join("\n")
    );
    app.edit(Key::Function(7, false), size);
    assert!(!screen(&app, (80, 24)).contains("INSPECTOR"));
}

#[test]
fn board_renders_running_subagents_after_compaction_when_launch_tools_were_trimmed() {
    let mut app = App::new(
        Location {
            directory: "/sample/compacted".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_compacted".into()),
    );
    app.online = true;
    app.fresh = true;
    app.id = Some("ses_compacted".into());
    app.sheets.classic = true;
    app.sheets.view = View::Board;
    app.transcript.info = json!({"id": "ses_compacted", "title": "Post-compaction board"});
    app.transcript.running = true;
    app.transcript.messages = vec![json!({
        "id": "a_post",
        "type": "assistant",
        "agent": "architect",
        "model": {"id": "gpt-6.3-astra"},
        "time": {"created": 2_100},
        "content": [{"type": "tool", "callID": "t1", "name": "shell", "state": {"status": "completed", "input": {"command": "cargo test"}}}],
        "error": Value::Null,
    })];
    app.subagents = 4;
    crate::composer::apply(
        &mut app,
        crate::composer::Outcome::Tasks(
            "ses_compacted".into(),
            true,
            0,
            Ok((
                json!({
                    "data": [
                        {"sessionID": "ses_r1", "agent": "zeus", "model": {"id": "neon"}, "state": "running", "description": "Audit API", "time": {"created": 500, "updated": 600}},
                        {"sessionID": "ses_r2", "agent": "zeus", "model": {"id": "neon"}, "state": "running", "description": "Fix forms", "time": {"created": 510, "updated": 610}},
                        {"sessionID": "ses_r3", "agent": "occam", "model": {"id": "hydrogen"}, "state": "waiting", "description": "Check CSS", "time": {"created": 520, "updated": 620}},
                        {"sessionID": "ses_r4", "agent": "occam", "model": {"id": "hydrogen"}, "state": "running", "description": "Run e2e", "time": {"created": 530, "updated": 630}},
                    ],
                    "summary": {"total": 4, "active": 4, "running": 3, "waiting": 1},
                    "cursor": {},
                }),
                std::collections::BTreeMap::new(),
            )),
        ),
    );
    let rendered = the_timeline_text(&app, (160, 52)).join("\n");
    assert!(rendered.contains("Earlier prompt"), "{rendered}");
    assert!(rendered.contains("subagents 4"), "{rendered}");
    assert!(rendered.contains("5 agents"), "{rendered}");
    assert!(rendered.contains("Audit API"), "{rendered}");
    assert!(rendered.contains("Fix forms"), "{rendered}");
}

#[test]
fn signal_companion_pickers() {
    let mut app = home();
    let size = (144, 50);
    app.run(Command::Sessions);
    let first = screen(&app, size);
    let right = |s: &str| {
        s.lines()
            .map(|line| line.chars().skip(101).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(right(&first).contains("SESSION PREVIEW"), "{first}");
    assert!(!screen(&app, (110, 50)).contains("SESSION PREVIEW"));
    let mut app = fixture();
    app.models = vec![
        json!({"providerID":"acme","id":"solver","name":"Solver","enabled":true,"variants":[],"limit":{"context":32768}}),
    ];
    app.run(Command::Models);
    let model = screen(&app, size);
    assert!(
        right(&model).contains("MODEL DETAILS") && right(&model).contains("Solver"),
        "{model}"
    );
    let at = model
        .lines()
        .position(|row| row.contains("Solver"))
        .unwrap();
    assert_eq!(crate::model::hit(&app, size, at, 123), None);
    assert!(!screen(&app, (80, 24)).contains("MODEL DETAILS"));
}
#[test]
fn signal_companion_footer() {
    let mut app = fixture();
    app.diagnostics =
        Some(json!({"context":{"percent":33.0},"cache":{"readReported":true,"hitRatio":0.62}}));
    let status = &crate::atelier::footer(&app, (200, 52), None).0[1].text;
    assert!(status.find("ctx 33%").unwrap() < status.find("cache 62%").unwrap());
    assert!(
        status.find("cache 62%").unwrap() < status.find("Goal").unwrap(),
        "{status}"
    );
}
#[test]
fn signal_companion_context() {
    let mut app = studio();
    app.sheets.view = View::Focus;
    app.run(Command::Sidebar);
    let rows = the_timeline_text(&app, (160, 48));
    let rail = rows
        .iter()
        .map(|s| s.chars().skip(110).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rail.contains("CHANGED FILES") && rail.contains("track.rs") && rail.contains("+48 −12"),
        "{rail}"
    );
    app.rail.toggle_section(crate::rail::Section::Context);
    assert!(!screen(&app, (160, 48)).contains("CHANGED FILES"));
}

#[test]
fn signal_event_evidence_belongs_to_the_cursor() {
    let mut app = studio();
    let size = (144, 46);
    app.sheets.view = View::Timeline;
    app.edit(Key::Function(7, false), size);
    let inspect = |app: &App| {
        the_timeline_text(app, size)
            .iter()
            .map(|row| row.chars().skip(84).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(!screen(&app, size).contains("GIT GRAPH"));
    assert!(inspect(&app).contains("rm -rf target/bench-tmp"));
    app.sheets.event = Some(("u2".into(), 2));
    let artifact = inspect(&app);
    assert!(
        artifact.contains("+48 −12") && artifact.contains("self.window.acquire"),
        "{artifact}"
    );
    app.sheets.event = Some(("u2".into(), 1));
    let read = inspect(&app);
    assert!(
        read.contains("read apps/moq/src/track.rs") && !read.contains("self.window.acquire"),
        "{read}"
    );
    app.sheets.view = View::Board;
    app.sheets.pinned = true;
    app.sheets.focus = Some(crate::sheet::Key::Prompt("u2".into()));
    let rows = the_timeline_text(&app, size);
    assert!(
        rows[5].contains("03 DIFF") && rows[5].contains("2 files"),
        "{}",
        rows[5]
    );
}

#[test]
fn signal_contrast_folio_text_uses_secondary_ink() {
    for light in [true, false] {
        let app = scene("board", light);
        let grid = crate::testing::grid(&view::frame(&app, (160, 48)));
        let rows = grid.rows();
        let (y, lead) = rows
            .iter()
            .enumerate()
            .find_map(|(y, line)| {
                let (lead, rest) = line.split_once("FOLIO")?;
                let (between, _) = rest.split_once("unit")?;
                Some((y, format!("{lead}FOLIO{between}")))
            })
            .expect("folio");
        let x = terminal::cell_width(&lead);
        let expected = crate::testing::rgb(crate::ink::token(&app, crate::chrome::SUBDUED));
        for cell in &grid.row(y)[x..x + 4] {
            assert_eq!(cell.fg, expected, "light={light}");
            assert_ne!(cell.fg, cell.bg);
        }
    }
}

#[test]
fn signal_contrast_session_picker_has_one_readable_pin_binding() {
    for light in [true, false] {
        let app = scene("sessions", light);
        let grid = crate::testing::grid(&view::frame(&app, (160, 48)));
        let rows = grid.rows();
        let (y, lead) = rows
            .iter()
            .enumerate()
            .find_map(|(y, line)| line.split_once("pin/unpin").map(|(lead, _)| (y, lead)))
            .expect("pin toggle hint");
        assert!(lead.ends_with("ctrl+f "));
        let x = terminal::cell_width(lead);
        let secondary = crate::testing::rgb(crate::ink::token(&app, crate::chrome::SUBDUED));
        for cell in &grid.row(y)[x..x + 7] {
            assert_eq!(cell.fg, secondary);
            assert_ne!(cell.fg, cell.bg);
        }
        assert_eq!(rows[y].matches(" pin").count(), 1, "{}", rows[y]);
        for size in [(80, 24), (32, 24)] {
            let narrow = screen(&app, size);
            assert_eq!(
                narrow.matches("ctrl+f pin/unpin").count(),
                1,
                "{size:?}: {narrow}"
            );
        }
    }
}

#[test]
fn reading_room_receipts() {
    let mut app = fixture();
    app.transcript.messages[3]["time"]["consumed"] = json!(5001);
    for size in [(209, 58), (80, 32), (42, 32)] {
        let grid = crate::testing::grid(&view::frame(&app, size));
        let rows = grid.rows();
        let at = rows
            .iter()
            .position(|line| line.contains("Fix the overflow bug"))
            .unwrap();
        assert!(!rows.iter().any(|line| line.contains("YOU")));
        assert!(rows[at - 1].trim_end().ends_with('┐'));
        assert!(rows[at].trim_end().ends_with('│'));
        assert!(!rows[at].contains('✓'));
        assert!(rows[at + 1].contains('┘'));
        assert_eq!(rows[at + 2].trim(), "✓✓");
        let end = terminal::cell_width(rows[at + 1].trim_end());
        assert_eq!(terminal::cell_width(rows[at + 2].trim_end()), end);
        assert!(
            rows.iter()
                .any(|line| line.contains("╰─ YCoding") && line.contains("build"))
        );
        let area = view::composer_area(&app, size).unwrap();
        if size.0 == 209 {
            assert!(area.left >= 30);
            assert!(end <= 179);
        }
    }
}
#[test]
fn reading_room_panels() {
    let mut app = fixture();
    app.list = vec![
        json!({"id":"ses_other","title":"Other thread"}),
        app.transcript.info.clone(),
    ];
    let size = (209, 58);
    let initial = screen(&app, size);
    assert!(initial.contains("Sessions") && initial.contains("Changes"));
    assert!(!initial.contains("Other thread") && !initial.contains("CHANGES"));
    app.edit(Key::Function(6, false), size);
    assert!(screen(&app, size).contains("Other thread"));
    app.edit(Key::Char('O'), size);
    assert!(matches!(app.edit(Key::Enter,size),Action::Switch(id) if id=="ses_other"));
    assert!(app.draft.text().is_empty());
    app.edit(Key::Function(7, false), size);
    let both = screen(&app, size);
    assert!(both.contains("CHANGES") && both.contains("Other thread"));
    app.edit(Key::Function(6, false), size);
    assert!(!screen(&app, size).contains("Other thread"));
    assert!(screen(&app, size).contains("CHANGES"));
    app.edit(Key::Function(7, false), size);
    assert!(!screen(&app, size).contains("CHANGES"));
    assert!(screen(&app, (42, 26)).contains("Panels"));
}
#[test]
fn reading_room_timeline() {
    let mut app = studio();
    app.sheets.view = View::Timeline;
    let size = (209, 58);
    assert!(!screen(&app, size).contains("INSPECTOR"));
    app.edit(Key::Function(7, false), size);
    app.sheets.event = Some(("u2".into(), 2));
    assert!(screen(&app, size).contains("self.window.acquire"));
    app.sheets.event = Some(("u2".into(), 1));
    assert!(!screen(&app, size).contains("self.window.acquire"));
    app.edit(Key::Function(7, false), size);
    assert!(!screen(&app, size).contains("INSPECTOR"));
}
#[test]
fn reading_room_render_and_capture() {
    for light in [false, true] {
        let mut app = fixture();
        app.apply_settings(crate::settings::Settings::with(json!({"theme":{"name":"ycoding","mode":if light {"light"} else {"dark"}}, "animations":false})));
        app.system_light = light;
        app.transcript.info["title"] = json!("Reverse sorting");
        app.list = vec![
            app.transcript.info.clone(),
            json!({"id":"ses_other","title":"Session pagination"}),
            json!({"id":"ses_sort","title":"Build warnings"}),
        ];
        app.transcript.messages[0]["text"] = json!(
            "Reverse the sort order without losing my place.\n\nKeep equal timestamps stable. When I switch direction, the record I have open should stay selected, even if its position in the list changes.\n\nShow me which tests cover the change, and what happens to rows that share the same date."
        );
        app.transcript.messages[0]["time"]["consumed"] = json!(1001);
        app.transcript.messages[1]["content"] = json!([
            tool("t1", "read", json!({"filePath":"src/page.ts"})),
            tool("t2", "glob", json!({"pattern":"*.ts"})),
            timed(
                "t3",
                "shell",
                "completed",
                json!({"command":"bun test selection.test.ts"}),
                1150,
                1190
            )
        ]);
        app.transcript.messages[1]["content"][2]["state"]["structured"] = json!({"exit":0});
        app.transcript.messages[2]["content"] = json!([{"type":"text","text":"**The selected row now stays in view.**\n\nThe list reverses by date. Rows with the same timestamp keep their original order. I saved the selected record by ID instead of its position, so moving it no longer changes which record is open.\n\nHere’s how the two cases compare:\n\n| Case | Before | Now |\n| --- | --- | --- |\n| Reverse order | Jumps to the first row | Keeps the current record |\n| Equal timestamps | Changes their order | Preserves the original order |"}]);
        app.transcript.messages[3]["text"] = json!("What happens if I reverse twice?");
        app.transcript.messages[3]["time"]["consumed"] = json!(5001);
        app.transcript.messages[4]["content"] = json!([{"type":"text","text":"**You land on the same row, in the original order.**\n\nThe second reversal restores the order of the date groups. Neither reversal changes the selected ID."}]);
        app.changes = vec![
            json!({"placementMessageID":"a2","path":"src/page.ts","additions":1,"deletions":1,"files":[{"diff":"@@ -38,3 +38,3 @@\n const rows = sorted(items)\n-const selected = rows[index]\n+const selected = byId.get(id)\n reveal(selected)"}]}),
        ];
        let capture = |app: &App, name: &str, size: (usize, usize)| {
            let frame = view::frame(app, size);
            let grid = crate::testing::grid(&frame);
            let rows = grid.rows();
            assert!(rows.iter().all(|row| terminal::cell_width(row) <= size.0));
            if let Ok(dir) = std::env::var("YCODING_CAPTURE_ATELIER_DIR") {
                let dir = std::path::Path::new(&dir);
                std::fs::create_dir_all(dir).unwrap();
                let theme = if light { "daylight" } else { "dark" };
                let stem = format!("{name}-{}x{}-{theme}", size.0, size.1);
                std::fs::write(
                    dir.join(format!("{stem}.html")),
                    grid_page(size, &grid_body(&grid)),
                )
                .unwrap();
                std::fs::write(dir.join(format!("{stem}.txt")), rows.join("\n")).unwrap();
            }
        };
        let size = (209, 58);
        for size in [size, (80, 24), (42, 32)] {
            capture(&app, "focus-default", size);
        }
        app.edit(Key::Function(8, false), (42, 32));
        capture(&app, "focus-panels", (42, 32));
        app.edit(Key::Escape, (42, 32));
        app.edit(Key::Function(6, false), size);
        capture(&app, "focus-sessions", size);
        app.edit(Key::Function(7, false), size);
        let both = screen(&app, size);
        assert!(
            both.contains("CHECKS")
                && both.contains("bun test selection.test.ts")
                && both.contains("byId.get(id)"),
            "{both}"
        );
        capture(&app, "focus-both", size);
        app.edit(Key::Function(6, false), size);
        capture(&app, "focus-changes", size);
        capture(&app, "focus-changes", (80, 24));
        app.edit(Key::Function(7, false), size);
        app.sheets.view = View::Timeline;
        app.transcript.messages[1]["content"]
            .as_array_mut()
            .unwrap()
            .insert(
                2,
                timed(
                    "edit",
                    "edit",
                    "completed",
                    json!({"filePath":"src/page.ts"}),
                    1101,
                    1149,
                ),
            );
        capture(&app, "timeline-default", size);
        let model = crate::sheet_view::model(&app);
        let chronology = crate::river::chronology(&model);
        let artifact = chronology
            .items
            .iter()
            .position(|&(unit, row)| chronology.rows[unit][row].label == "src/page.ts")
            .unwrap();
        app.sheets.event = Some(chronology.key(&model, artifact));
        app.edit(Key::Function(7, false), size);
        assert!(screen(&app, size).contains("byId.get(id)"));
        capture(&app, "timeline-inspector", size);
        capture(&app, "timeline-inspector", (42, 32));
    }
}
#[test]
fn reading_room_panel_scope() {
    let mut app = fixture();
    let size = (160, 46);
    app.apply_settings(crate::settings::Settings::with(
        json!({"session":{"sidebar":"hide"}}),
    ));
    app.draft.insert("keep");
    app.edit(Key::Function(7, false), size);
    assert!(
        app.settings.sidebar_hidden() && app.rail.hidden,
        "changing a panel must not change CLI or Dot preferences"
    );
    assert!(screen(&app, size).contains("CHANGES"));
    app.edit(Key::Function(6, false), size);
    app.edit(Key::Char('x'), size);
    app.edit(Key::Escape, size);
    app.edit(Key::Char('y'), size);
    assert_eq!(app.draft.text(), "keepy");
    app.switch("child".into());
    app.transcript.info = json!({"id":"child","parentID":"ses_sheet","title":"Independent"});
    assert!(!screen(&app, size).contains("CHANGES") && !screen(&app, size).contains("SESSIONS"));
    app.edit(Key::Function(7, false), size);
    assert!(screen(&app, size).contains("CHANGES"));
    app.switch("ses_sheet".into());
    app.transcript.info = json!({"id":"ses_sheet","title":"Parent"});
    assert!(!screen(&app, size).contains("CHANGES") && !screen(&app, size).contains("SESSIONS"));
    assert_eq!(app.draft.text(), "keepy");
}

#[test]
fn reading_room_narrow_inspector_covers_the_event_stream() {
    let mut app = fixture();
    app.sheets.view = View::Timeline;
    let size = (42, 32);
    app.edit(Key::Function(7, false), size);
    let text = screen(&app, size);
    assert!(text.contains("INSPECTOR"));
    assert!(!text.contains("Fix the overflow bug"), "{text}");
    assert!(text.contains("Fixed the overflow."), "{text}");
}

#[test]
fn reading_room_resting_prose() {
    let mut app = fixture();
    let size = (209, 58);
    app.apply_settings(crate::settings::Settings::with(
        json!({"theme":{"name":"ycoding","mode":"dark"}}),
    ));
    let grid = crate::testing::grid(&view::frame(&app, size));
    let rows = grid.rows();
    let at = |needle: &str| rows.iter().position(|row| row.contains(needle)).unwrap();
    assert_eq!(
        grid.row(at("Fix the overflow bug"))[162].bg,
        iocraft::Color::Rgb {
            r: 23,
            g: 36,
            b: 59
        }
    );
    assert!(!rows[at("The parser is recursive descent.")].contains('│'));
    let row = at("Message YCoding…");
    assert!(rows[row - 1].contains('▗') && rows[row + 4].contains('▘'));
}

#[test]
fn reading_room_menu_isolates_navigation() {
    let mut app = fixture();
    let size = (42, 32);
    app.draft.insert("local draft");
    app.edit(Key::Function(8, false), size);
    assert!(screen(&app, size).contains("Sessions"));
    app.edit(Key::Click { row: 8, col: 8 }, size);
    assert!(!screen(&app, size).contains("Sessions"));
    app.edit(Key::Function(8, false), size);
    app.edit(Key::Down, size);
    app.edit(Key::Enter, size);
    assert!(screen(&app, size).contains("CHANGES"));
    app.edit(Key::Escape, size);
    assert!(!screen(&app, size).contains("CHANGES"));
    assert_eq!(app.draft.text(), "local draft");
}
#[test]
fn reading_room_shell_checks_use_process_outcome() {
    for (structured, label) in [
        (json!({"exit":1}), "exit 1"),
        (json!({"exit":0.0}), "exit 0"),
        (json!({"timeout":true,"exit":0}), "timed out"),
        (json!({"memoryLimit":true}), "memory limit"),
        (json!({}), "no result recorded"),
    ] {
        let mut app = fixture();
        let mut check = tool("t3", "shell", json!({"command":"bun test"}));
        check["state"]["structured"] = structured;
        app.transcript.messages[4]["content"] = json!([check]);
        app.edit(Key::Function(7, false), (209, 58));
        let grid = crate::testing::grid(&view::frame(&app, (209, 58)));
        let rows = grid.rows();
        let labels = rows
            .iter()
            .map(|line| line.chars().skip(159).collect::<String>())
            .collect::<Vec<_>>();
        for heading in ["CHECKS", "ACTIVITY"] {
            let at = labels
                .iter()
                .position(|line| line.contains(heading))
                .unwrap()
                + 1;
            assert!(
                labels[at].contains(label),
                "{} expected {label} for {heading}",
                labels[at]
            );
            let x = 159 + terminal::cell_width(labels[at].split_once(label).unwrap().0);
            let ink = match label {
                "exit 0" => crate::chrome::SUCCESS,
                "no result recorded" => crate::chrome::SUBDUED,
                _ => crate::chrome::ERROR,
            };
            assert_eq!(
                grid.row(at)[x].fg,
                crate::testing::rgb(crate::ink::token(&app, ink))
            );
        }
    }
}
#[test]
fn reading_room_header_motion_respects_reduced_motion() {
    let size = (209, 58);
    for animations in [true, false] {
        let mut app = fixture();
        app.apply_settings(crate::settings::Settings::with(
            json!({"animations":animations}),
        ));
        app.presentation_time = Some(1000);
        let click = |app: &mut App, label: &str| {
            let rows = crate::testing::grid(&view::frame(app, size)).rows();
            let (row, lead) = rows
                .iter()
                .enumerate()
                .find_map(|(y, row)| row.split_once(label).map(|(prefix, _)| (y, prefix)))
                .unwrap();
            let col = terminal::cell_width(lead);
            app.edit(Key::MouseDown { row, col }, size);
            app.edit(Key::Click { row, col }, size)
        };
        assert!(matches!(click(&mut app, "Sessions ›"), Action::List));
        let sample = |app: &mut App, instant| {
            app.presentation_time = Some(instant);
            let frame = view::frame(app, size);
            frame.lines[1].clone()
        };
        let start = sample(&mut app, 1000);
        let middle = sample(&mut app, 1075);
        let end = sample(&mut app, 1150);
        assert_eq!(start.text, middle.text);
        assert_eq!(start != middle, animations);
        assert_eq!(middle != end, animations);
        assert_eq!(end, sample(&mut app, 1250));
        click(&mut app, "SESSIONS   ‹");
        assert!(app.rail.sessions.is_none());
        click(&mut app, "Changes ‹");
        assert!(screen(&app, size).contains("CHANGES"));
        app.edit(Key::Click { row: 4, col: 205 }, size);
        assert!(!screen(&app, size).contains("CHANGES"));
    }
}

#[test]
fn reading_room_recenter_keeps_links_copy_and_cursor() {
    let mut app = fixture();
    app.transcript.messages[3]["text"] = json!("See [the spec](https://example.test/spec) today");
    let size = (209, 58);
    for key in [None, Some(6), Some(7), Some(6), Some(7)] {
        if let Some(n) = key {
            app.edit(Key::Function(n, false), size);
        }
        if app.rail.sessions.as_ref().is_some_and(|s| s.focused) {
            app.edit(Key::Escape, size);
        }
        let frame = view::frame(&app, size);
        let (y, line) = frame
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("the spec"))
            .unwrap();
        let x = terminal::cell_width(line.text.split_once("the spec").unwrap().0);
        assert!(
            line.links
                .iter()
                .any(|link| link.cols.contains(&x) && link.url == "https://example.test/spec")
        );
        let point = view::transcript_point(&app, size, (y, x), false).unwrap();
        let source = view::transcript_line(&app, size, &point).unwrap();
        assert_eq!(source.links, line.links);
        let area = view::composer_area(&app, size).unwrap();
        assert_eq!(frame.cursor, Some((area.left as u16, area.top as u16)));
        assert_eq!(
            view::composer_hit(&app, size, area.top, area.left)
                .unwrap()
                .1,
            0
        );
    }
}

#[test]
fn board_running_prompt_and_agent_footers_show_live_elapsed_time() {
    let mut app = fixture();
    app.sheets.view = View::Board;
    app.draft.replace("keep draft");
    app.transcript.running = true;
    app.transcript.clock = Some(70_000);
    app.transcript.messages[4]["time"] = json!({"created": 5_100});
    for size in [(160, 48), (80, 24)] {
        let shown = screen(&app, size);
        assert!(
            shown.contains("1m05s"),
            "missing live elapsed time at {size:?}:\n{shown}"
        );
    }
    assert_eq!(app.draft.text(), "keep draft");
}

#[test]
fn narrow_board_tall_sheet_keeps_title_visible_and_gate_keeps_actions_visible() {
    let mut app = fixture();
    app.sheets.view = View::Board;
    app.transcript.messages[3]["text"] = json!(
        "Top headline stays visible even when this prompt body wraps across many lines in a short terminal viewport so the reader never loses context or orientation."
    );
    app.sheets.pinned = true;
    app.sheets.unit = Some("u2".into());
    app.sheets.focus = Some(crate::sheet::Key::Prompt("u2".into()));
    let prompt_frame = screen(&app, (80, 14));
    assert!(
        prompt_frame.contains("PROMPT"),
        "tall non-gate sheet should keep its title visible:\n{prompt_frame}"
    );
    assert!(
        prompt_frame.contains("Top headline"),
        "tall non-gate sheet should keep its opening line visible:\n{prompt_frame}"
    );

    let mut gate_app = fixture();
    gate_app.sheets.view = View::Board;
    permission(
        &mut gate_app,
        json!({
            "id": "per_tall",
            "action": "shell",
            "resources": ["command/line/one", "command/line/two", "command/line/three"],
            "save": ["command/*"]
        }),
    );
    let gate_id = gate_identity(&gate_app, "per_tall");
    gate_app.sheets.pinned = true;
    gate_app.sheets.unit = Some("u2".into());
    gate_app.sheets.focus = Some(crate::sheet::Key::Gate(gate_id));
    let gate_frame = screen(&gate_app, (80, 16));
    assert!(
        gate_frame.contains("[y] Allow once") || gate_frame.contains("[n] Deny"),
        "tall gate sheet should keep keyed actions visible:\n{gate_frame}"
    );
}

#[test]
fn narrow_live_row_preserves_agent_count_without_false_silence_warning() {
    let mut app = fixture();
    app.transcript.running = true;
    app.subagents = 3;
    app.transcript.messages[4]["time"] = json!({"created": 5_100});
    app.transcript.clock = Some(5_100 + 25_000);
    let rows = crate::live::rows(&app, 60);
    let joined = rows
        .into_iter()
        .map(|line| line.text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !joined.contains("no events") && joined.contains("3 subagents") && !joined.contains('\n'),
        "one line must retain the agent count without warning:\n{joined}"
    );
}

#[test]
fn board_collapsed_lane_hides_sheets_and_keeps_header_and_gate_count() {
    let mut app = fixture();
    app.sheets.view = View::Board;
    permission(
        &mut app,
        json!({
            "id": "per_collapsed",
            "action": "shell",
            "resources": ["command/check"],
            "save": ["command/*"]
        }),
    );
    let size = (160, 48);
    let (_, spots) = crate::sheet_view::region(&app, size.0, size.1, 0);
    for lane in 0..crate::sheet::LANES {
        assert!(
            spots
                .iter()
                .any(|spot| spot.row == 1 && spot.intent == crate::atelier::Intent::Lane(lane)),
            "missing Intent::Lane({lane}) hotspot on lane header row"
        );
    }
    let gate_spot = view::hotspots(&app, size)
        .into_iter()
        .find(|spot| spot.intent == crate::atelier::Intent::Lane(3))
        .expect("missing gate lane hotspot in view::hotspots");
    app.edit(
        Key::MouseDown {
            row: gate_spot.row,
            col: gate_spot.cols.start,
        },
        size,
    );
    let action = app.edit(
        Key::Click {
            row: gate_spot.row,
            col: gate_spot.cols.start,
        },
        size,
    );
    assert!(matches!(action, Action::None));
    assert!(app.sheets.lane_collapsed(3));
    app.sheets.toggle_lane(1);
    let shown = screen(&app, size);
    assert!(
        shown.contains("▸ 02 AGENTS"),
        "missing collapsed header:\n{shown}"
    );
    assert!(
        shown.contains("▸ 04 GATE"),
        "missing collapsed gate header:\n{shown}"
    );
    assert!(
        shown.contains("1 pending"),
        "missing pending gate count:\n{shown}"
    );
    assert!(
        !shown.contains("[y] Allow once"),
        "collapsed gate lane should hide gate sheet body:\n{shown}"
    );
    let (_, collapsed_spots) = crate::sheet_view::region(&app, size.0, size.1, 0);
    assert!(
        collapsed_spots
            .iter()
            .any(|spot| spot.row == 1 && spot.intent == crate::atelier::Intent::Lane(3)),
        "collapsed gate lane header must stay clickable to re-expand"
    );
    app.edit(
        Key::MouseDown {
            row: gate_spot.row,
            col: gate_spot.cols.start,
        },
        size,
    );
    app.edit(
        Key::Click {
            row: gate_spot.row,
            col: gate_spot.cols.start,
        },
        size,
    );
    assert!(!app.sheets.lane_collapsed(3));
    assert!(screen(&app, size).contains("[y] Allow once"));
}

#[test]
fn timeline_80x24_keeps_sandboxed_label_visible_alongside_panels() {
    let size = (80, 24);
    let mut app = fixture();
    app.transcript.info["title"] = json!("Acceptance workspace");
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
    app.sheets.view = View::Timeline;
    let rows = crate::testing::grid(&view::frame(&app, size)).rows();
    let header = &rows[0];
    assert!(
        terminal::cell_width(header) <= size.0,
        "header overflows 80 cols: {header:?}"
    );
    assert!(
        header.contains("TIMELINE")
            && header.contains("● ready")
            && header.contains("● SANDBOXED")
            && header.contains("Panels ▾"),
        "expected SANDBOXED label alongside Panels on 80x24 Timeline: {header:?}"
    );
    assert!(
        !header.contains("●   Panels ▾"),
        "header left an orphan execution dot without its label: {header:?}"
    );
}

#[test]
fn top_bar_80x24_follows_design_drop_order_with_flexible_title() {
    let mut app = fixture();
    app.transcript.info["title"] = json!("Acceptance workspace");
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
    app.sheets.view = View::Timeline;
    let sandboxed = crate::testing::grid(&view::frame(&app, (80, 24))).rows()[0].clone();
    assert!(terminal::cell_width(&sandboxed) <= 80, "{sandboxed:?}");
    assert!(
        sandboxed.starts_with(" YCoding   ")
            && sandboxed.contains("Accep…")
            && sandboxed.contains("TIMELINE")
            && sandboxed.contains("● ready")
            && sandboxed.contains("● SANDBOXED")
            && sandboxed.contains("Panels ▾"),
        "80x24 Timeline dropped wordmark, title, or mode: {sandboxed:?}"
    );

    app.autonomy["effective"]["execution"] = json!("full_access");
    app.sheets.view = View::Focus;
    let full_access = crate::testing::grid(&view::frame(&app, (80, 24))).rows()[0].clone();
    assert!(terminal::cell_width(&full_access) <= 80, "{full_access:?}");
    assert!(
        full_access.starts_with(" YCoding   ")
            && full_access.contains("FOCUS")
            && full_access.contains("● ready")
            && full_access.contains("● FULL ACCESS")
            && full_access.contains("Panels ▾"),
        "80x24 Focus Full Access dropped wordmark or mode: {full_access:?}"
    );

    app.autonomy["effective"]["execution"] = json!("sandboxed");
    app.transcript.info["title"] = json!("FixtureRenameCheck");
    let tall = crate::testing::grid(&view::frame(&app, (80, 32))).rows();
    assert!(
        tall[3].contains("FixtureRenameCheck"),
        "80x32 Session strip truncated title: {:?}",
        tall[3]
    );
}

#[test]
fn board_ignores_unfocused_slash_focus_until_compose_mode_or_view_key() {
    let size = (80, 24);
    let mut app = fixture();
    app.sheets.view = View::Board;
    app.sheets.composing = false;
    let shown = screen(&app, size);
    assert!(shown.contains("i to write"), "{shown}");

    for ch in "/focus".chars() {
        let _ = app.edit(Key::Char(ch), size);
    }
    assert!(app.slash.is_none());
    assert_eq!(app.sheets.view, View::Board);
    assert!(
        app.draft.text().is_empty(),
        "unfocused Board keys must not reach the draft"
    );

    let _ = app.edit(Key::Char('i'), size);
    assert!(app.sheets.composing);
    for ch in "/focus".chars() {
        let _ = app.edit(Key::Char(ch), size);
    }
    let _ = app.edit(Key::Enter, size);
    assert_eq!(app.sheets.view, View::Focus);
    assert!(app.draft.text().is_empty());

    app.switch_view(View::Board);
    assert!(!app.sheets.composing);
    let _ = app.edit(Key::Char('2'), size);
    assert_eq!(app.sheets.view, View::Focus);
    assert!(app.draft.text().is_empty());
}

#[test]
fn a_dialog_over_the_board_receives_its_own_keys() {
    let size = (140, 42);
    let mut app = fixture();
    app.sheets.view = View::Board;
    app.run(Command::Timeline);
    assert!(crate::history::engaged(&app));
    app.edit(Key::Down, size);
    app.edit(Key::Enter, size);
    let shown = screen(&app, size);
    assert!(shown.contains("Message actions"), "{shown}");
    app.edit(Key::Escape, size);
    assert!(!crate::history::engaged(&app));
    assert_eq!(app.sheets.view, View::Board);
    app.skills = Default::default();
    assert!(crate::skills::open_conflict(&mut app).is_some());
    app.edit(Key::Escape, size);
    assert!(!crate::skills::engaged(&app));
}

#[test]
fn board_of_a_child_session_names_the_parent_and_up_returns_to_it() {
    let size = (140, 42);
    let mut app = fixture();
    app.sheets.view = View::Board;
    app.transcript.info["parentID"] = json!("ses_root");
    let shown = screen(&app, size);
    assert!(shown.contains("↑ parent"), "{shown}");
    app.sheets.unit = None;
    assert!(matches!(
        app.edit(Key::Up, size),
        Action::Switch(id) if id == "ses_root"
    ));
    app.transcript
        .info
        .as_object_mut()
        .unwrap()
        .remove("parentID");
    assert!(!screen(&app, size).contains("↑ parent"));
    assert!(matches!(app.edit(Key::Up, size), Action::None));
}

#[test]
fn up_from_the_first_card_of_a_child_session_returns_to_its_parent_on_the_three_column_board() {
    let size = (140, 42);
    let mut app = fixture();
    app.sheets.classic = false;
    app.sheets.view = View::Board;
    app.sheets.unit = None;
    let cards = crate::sheet_view::model(&app).units.len();
    assert!(cards > 0);
    for _ in 0..=cards {
        assert!(matches!(app.edit(Key::Up, size), Action::None));
    }
    app.sheets.unit = None;
    app.transcript.info["parentID"] = json!("ses_root");
    for _ in 1..cards {
        assert!(matches!(app.edit(Key::Up, size), Action::None));
    }
    assert!(matches!(
        app.edit(Key::Up, size),
        Action::Switch(id) if id == "ses_root"
    ));
}

fn spot_for(app: &App, size: (usize, usize), command: Command) -> crate::atelier::Intent {
    view::hotspots(app, size)
        .into_iter()
        .map(|spot| spot.intent)
        .find(|intent| *intent == crate::atelier::Intent::Run(command))
        .unwrap_or_else(|| panic!("no control for {command:?}"))
}

#[test]
fn a_running_turn_with_an_empty_draft_offers_stop_and_a_draft_offers_steer() {
    let size = (100, 40);
    let mut app = fixture();
    app.transcript.running = true;
    let shown = screen(&app, size);
    assert!(shown.contains("escape stop"), "{shown}");
    assert!(!shown.contains("enter send"), "{shown}");
    let stop = spot_for(&app, size, Command::Interrupt);
    assert!(matches!(
        app.perform_intent(stop, size),
        Action::Control(_, _, "Interrupt")
    ));
    app.draft.insert("use a stack instead");
    let steering = screen(&app, size);
    assert!(steering.contains("enter steer"), "{steering}");
    assert!(!steering.contains("escape stop"), "{steering}");
}

#[test]
fn the_composer_card_opens_model_sessions_and_the_meeting_and_voice_menus_by_mouse() {
    use crate::tool_page::Kind;
    for size in [(80, 24), (200, 58)] {
        let mut app = fixture();
        app.capabilities = crate::meeting::Capabilities::from_value(serde_json::json!({
            "enabled": true,
            "configured": true,
            "voice_enabled": true,
            "voice_configured": true
        }));
        let shown = screen(&app, size);
        assert!(
            shown.contains("model  sessions  meeting  voice"),
            "{size:?}:\n{shown}"
        );
        for (kind, rows) in [
            (
                Kind::VoiceMenu,
                [
                    "Start voice conversation",
                    "Start a meeting",
                    "Voice & audio",
                ],
            ),
            (
                Kind::MeetingMenu,
                ["Start a meeting", "Live Control", "Voice & audio"],
            ),
        ] {
            let control = spot_for(&app, size, Command::Tool(kind));
            app.perform_intent(control, size);
            let menu = screen(&app, size);
            let mut rest = menu.as_str();
            for row in rows {
                let at = rest
                    .find(row)
                    .unwrap_or_else(|| panic!("{size:?} {row}:\n{menu}"));
                rest = &rest[at + row.len()..];
            }
            app.edit(Key::Escape, size);
            assert!(matches!(app.modal, Modal::None), "{size:?}");
        }
    }
}

#[test]
fn a_wide_window_opens_context_on_first_use_and_remembers_it_closed() {
    let size = (160, 48);
    let mut app = fixture();
    assert!(!crate::rail::visible(&app));
    app.rail.wide = true;
    assert!(crate::rail::visible(&app));
    app.perform_intent(
        crate::atelier::Intent::Panel(crate::rail::Panel::Evidence),
        size,
    );
    assert!(!crate::rail::visible(&app));
    assert!(app.settings.sidebar_hidden());
    app.run(Command::Sidebar);
    assert!(crate::rail::visible(&app));
    assert!(!app.settings.sidebar_hidden());
    app.rail.wide = false;
    app.perform_intent(
        crate::atelier::Intent::Panel(crate::rail::Panel::Evidence),
        (100, 40),
    );
    assert!(!app.settings.sidebar_hidden());
}

#[test]
fn a_restarted_tui_fills_the_saved_lane_from_the_runtime_and_opens_from_it() {
    let size = (160, 48);
    let mut app = fixture();
    app.sheets.view = View::Board;
    let before = screen(&app, size);
    assert!(!before.contains("05 SAVED"), "{before}");
    crate::answer::listed(
        &mut app,
        "ses_sheet",
        Ok(json!({"truncated": false, "blocks": [{
            "messageID": "a2", "part": 0, "blockID": "plan", "head": 1,
            "entries": [{"id": "kept-1", "action": "save", "label": "Scenario 1",
                "revision": 1, "content": "{\"values\":{}}", "created": 1}],
        }]})),
    );
    let shown = screen(&app, size);
    assert!(shown.contains("05 SAVED"), "{shown}");
    assert!(shown.contains("Scenario 1"), "{shown}");
    app.perform_intent(
        crate::atelier::Intent::Sheet(crate::sheet::Key::Saved(0)),
        size,
    );
    assert!(matches!(app.modal, Modal::None));
    app.edit(Key::Enter, size);
    assert!(matches!(app.modal, Modal::Answer(_)));
}

#[test]
fn a_prompt_typed_while_the_runtime_is_down_stays_on_the_board_as_waiting_to_send() {
    let size = (140, 42);
    let mut app = fixture();
    app.sheets.view = View::Board;
    app.online = false;
    app.fresh = false;
    app.edit(Key::Char('i'), size);
    app.draft.insert("Offline prompt kept");
    let Action::Send(prompt) = app.edit(Key::Enter, size) else {
        panic!("Enter did not send the draft");
    };
    let submission = Submission {
        id: "msg_offline".into(),
        prompt,
        state: SendState::Queued,
        epoch: app.epoch.clone(),
        admitted: None,
    };
    app.begin_submission(submission, true);
    assert!(app.draft.text().is_empty());

    let shown = screen(&app, size);
    assert!(shown.contains("Offline prompt kept"), "{shown}");
    assert!(shown.contains("waiting to send"), "{shown}");

    app.transcript.messages.push(
        json!({"id":"msg_offline","type":"user","text":"Offline prompt kept","time":{"created":9_000}}),
    );
    let shown = screen(&app, size);
    assert!(!shown.contains("waiting to send"), "{shown}");
    assert_eq!(crate::sheet_view::model(&app).units.len(), 3);
}

#[test]
fn every_dialog_and_its_typed_text_survive_a_focus_change_and_a_late_settings_reply() {
    let size = (120, 40);
    let commands = [
        Command::Commands,
        Command::Help,
        Command::Sessions,
        Command::Models,
        Command::Agents,
        Command::Mcp,
        Command::Timeline,
        Command::Rename,
        Command::Reviews,
        Command::DecisionHistory,
        Command::Pending,
        Command::Shells,
        Command::Changes,
        Command::Context,
        Command::SessionMemory,
        Command::Swarm,
        Command::Running,
        Command::Workspaces,
        Command::Usage,
    ];
    let question = || {
        decision::Pending::parse(
            decision::Kind::Question,
            "ses_sheet",
            &json!({"id":"qst_focus","sessionID":"ses_sheet","questions":[{"header":"Target branch","question":"Pick a target"}]}),
        )
        .unwrap()
    };
    let mut lost = Vec::new();
    let mut opened = 0;
    for command in commands.map(Some).into_iter().chain([None]) {
        let mut app = fixture();
        app.transcript.still = true;
        app.presentation_time = Some(10_000_000);
        match command {
            Some(command) => {
                app.run(command);
            }
            None => {
                app.establish_decisions(decision::Kind::Question, vec![question()]);
                app.run(Command::Reviews);
                app.edit(Key::Enter, size);
                assert!(matches!(app.modal, Modal::Decision));
            }
        }
        if matches!(app.modal, Modal::None | Modal::Service(_)) {
            continue;
        }
        for character in "zq".chars() {
            app.edit(Key::Char(character), size);
        }
        if matches!(app.modal, Modal::None) {
            continue;
        }
        opened += 1;
        let kind = std::mem::discriminant(&app.modal);
        let before = screen(&app, size);
        app.edit(Key::Focus(false), size);
        app.edit(Key::Focus(true), size);
        let focused = std::mem::discriminant(&app.modal) == kind && screen(&app, size) == before;
        crate::controls::settle(
            &mut app,
            1,
            crate::controls::Topic::Switches,
            Ok(json!({"data":{}})),
        );
        let replied = std::mem::discriminant(&app.modal) == kind && screen(&app, size) == before;
        if !focused || !replied {
            lost.push(format!("{command:?}: focus {focused}, reply {replied}"));
        }
    }
    assert!(opened >= 10, "only {opened} dialogs opened");
    assert!(lost.is_empty(), "{opened} dialogs, lost: {lost:#?}");

    let mut app = fixture();
    app.run(Command::Privacy);
    assert!(matches!(app.modal, Modal::Service(_)));
    app.edit(Key::Focus(false), size);
    assert!(matches!(
        app.edit(Key::Focus(true), size),
        Action::Service(requests) if !requests.is_empty()
    ));
    assert!(matches!(app.modal, Modal::Service(_)));
}

#[test]
fn removing_the_open_agent_says_so_on_the_parent_session() {
    let mut app = fixture();
    app.switch("ses_child".into());
    app.transcript.info =
        json!({"id":"ses_child","parentID":"ses_sheet","agent":"zeus","title":"Review"});
    app.observe_removal(&json!({"type":"session.deleted","data":{"sessionID":"ses_child"}}));
    app.switch("ses_sheet".into());
    app.transcript.info = json!({"id":"ses_sheet","title":"Atelier"});
    let shown = screen(&app, (140, 42));
    assert!(
        shown.contains("The zeus agent was removed · back to its parent"),
        "{shown}"
    );
}

#[test]
fn pending_decisions_head_the_open_sessions_requests_with_its_title() {
    let mut app = fixture();
    let question = decision::Pending::parse(
        decision::Kind::Question,
        "ses_sheet",
        &json!({"id":"qst_head","sessionID":"ses_sheet","questions":[{"header":"Channel","question":"Which channel?"}]}),
    )
    .unwrap();
    app.establish_decisions(decision::Kind::Question, vec![question]);
    app.run(Command::Reviews);
    let shown = screen(&app, (120, 40));
    let rows: Vec<&str> = shown.lines().collect();
    let heading = rows
        .iter()
        .position(|row| row.contains("Notifications inbox"))
        .unwrap();
    assert!(
        rows[heading..].iter().any(|row| row.contains("Atelier")),
        "{shown}"
    );
    assert!(!shown.contains("ses_sheet"), "{shown}");
}

#[test]
fn the_board_opens_sessions_without_losing_the_draft_or_more() {
    for size in [(140, 42), (80, 28)] {
        let mut app = fixture();
        app.sheets.view = View::Board;
        app.sheets.classic = false;
        app.draft.insert("private draft");
        let frame = view::frame(&app, size);
        let (row, line) = frame
            .lines
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("More ›"))
            .unwrap();
        let col = terminal::cell_width(&line.text[..line.text.find("Sessions").unwrap()]);
        let spots = view::hotspots(&app, size);
        assert_eq!(
            crate::atelier::at(&spots, row, col),
            Some(&crate::atelier::Intent::Run(Command::Sessions))
        );
        let more = terminal::cell_width(&line.text[..line.text.find("More ›").unwrap()]);
        assert_eq!(
            crate::atelier::at(&spots, row, more),
            Some(&crate::atelier::Intent::Classic)
        );
        app.edit(Key::MouseDown { row, col }, size);
        app.edit(Key::Click { row, col }, size);
        assert!(matches!(app.modal, Modal::Sessions(_)));
        assert_eq!(app.draft.text(), "private draft");
        assert!(!app.has_local_submissions());
    }
}

#[test]
fn saved_documents_open_the_exact_attachment_or_written_path_and_keep_changes_separate() {
    let mut app = fixture();
    app.sheets.view = View::Board;
    app.sheets.column = 2;
    app.sheets.classic = false;
    app.draft.insert("unsent");
    app.transcript.messages[0]["files"] = json!([
        {"name":"weekly.md","content":{"digest":"one"}},
        {"name":"weekly.md","content":{"digest":"two"}}
    ]);
    let mut failed = tool("bad", "write", json!({"path":"ghost.md"}));
    failed["state"]["status"] = json!("failed");
    app.transcript.messages[4]["content"] = json!([
        tool("w1", "write", json!({"path":"reports/weekly.md"})),
        tool("w2", "edit", json!({"filePath":"reports/weekly.md"})),
        failed
    ]);
    app.changes =
        vec![json!({"placementMessageID":"a3","path":"src/bike.rs","additions":1,"deletions":0})];
    let size = (140, 42);
    let rows = view::frame(&app, size).lines;
    let slots = rows
        .iter()
        .enumerate()
        .filter_map(|(row, line)| {
            let column = line.text.rfind("weekly.md")?;
            Some((row, terminal::cell_width(&line.text[..column])))
        })
        .collect::<Vec<_>>();
    assert_eq!(slots.len(), 3, "{}", screen(&app, size));
    assert!(!screen(&app, size).contains("ghost.md"));
    let (diff_row, diff_col) = rows
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            let at = line.text.rfind("src/bike.rs")?;
            let col = terminal::cell_width(&line.text[..at]);
            (col > 100).then_some((row, col))
        })
        .unwrap();
    assert_eq!(
        crate::atelier::at(&view::hotspots(&app, size), diff_row, diff_col),
        Some(&crate::atelier::Intent::Run(Command::Diff))
    );
    let (row, col) = slots[1];
    app.edit(Key::MouseDown { row, col }, size);
    app.transcript.messages[0]["files"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    assert!(matches!(
        app.edit(Key::Click { row, col }, size),
        Action::None
    ));
    assert!(matches!(app.modal, Modal::None));
    app.edit(Key::MouseDown { row, col }, size);
    assert!(
        matches!(app.edit(Key::Click{row,col},size),Action::Files(crate::files::Op::Attachment{session,digest,..}) if session=="ses_sheet" && digest=="one")
    );
    assert!(matches!(app.modal, Modal::Files(_)));
    app.edit(Key::Escape, size);
    if matches!(app.modal, Modal::Files(_)) {
        app.edit(Key::Escape, size);
    }
    app.edit(Key::Down, size);
    assert!(
        matches!(app.edit(Key::Enter,size),Action::Files(crate::files::Op::Call{operation:"session.artifact.resolve",session:Some(session),request,..}) if session=="ses_sheet" && request["params"]["path"]=="reports/weekly.md")
    );
    assert_eq!(app.draft.text(), "unsent");
    assert!(!app.has_local_submissions());
}

#[test]
fn the_timeline_keeps_the_live_title_and_starters_above_the_draft() {
    let mut app = fixture();
    app.sheets.view = View::Timeline;
    app.sheets.classic = false;
    let title = "Run the watcher and delegate review to 東京";
    app.transcript.messages[3]["text"] = json!(title);
    app.subagents = 1;
    let size = (140, 42);
    let shown = screen(&app, size);
    for word in [
        title,
        "Open in Focus",
        "Fixed the overflow.",
        "Explore a bicycle",
        "↳ Office",
    ] {
        assert!(shown.contains(word), "{word}\n{shown}");
    }
    let (row, col) = shown
        .lines()
        .enumerate()
        .find_map(|(row, line)| {
            line.find("Explore a bicycle")
                .map(|at| (row, terminal::cell_width(&line[..at])))
        })
        .unwrap();
    app.edit(Key::MouseDown { row, col }, size);
    app.edit(Key::Click { row, col }, size);
    assert!(app.draft.text().contains("bicycle") && app.sheets.composing);
    assert!(!app.has_local_submissions());
    assert!(!screen(&app, size).contains("› Explore a bicycle"));
}

#[test]
fn the_side_panes_preserve_whole_commands_and_target_the_open_panel() {
    let mut app = fixture();
    app.rail.changes = Some(true);
    app.rail.tab = crate::rail::Tab::Activity;
    app.transcript.messages[3]["text"] = json!(format!(
        "Run the watcher and delegate review to the Paris office. {}",
        "Verify the report. ".repeat(40)
    ));
    app.shells = vec![crate::shell::Shell {
        id: "sh_build".into(),
        owner: "ses_sheet".into(),
        session: "Atelier".into(),
        label: "Builder".into(),
        location: None,
        info: json!({"command":"echo reviewing-api-handler; sleep 900","cwd":"/repo/terminal","status":"running","time":{"started":1000}}),
    }];
    app.presentation_time = Some(12_000);
    let size = (140, 42);
    let panel = |app: &App| {
        screen(app, size)
            .lines()
            .map(|row| row.chars().skip(99).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    };
    crate::sheet::probe::reset();
    let shown = panel(&app);
    assert_eq!(
        crate::sheet::probe::count("board") + crate::sheet::probe::count("timeline"),
        0
    );
    for label in [
        "Paris office",
        "Fixed the overflow.",
        "sleep 900",
        "This machine",
        "terminal",
        "Builder",
    ] {
        assert!(shown.contains(label), "{label}\n{shown}");
    }
    app.rail.tab = crate::rail::Tab::Sessions;
    app.settle_sessions(Ok(vec![
        app.transcript.info.clone(),
        json!({"id":"ses_other","title":"Atelier"}),
    ]));
    let shown = panel(&app);
    assert_eq!(shown.matches("Remove").count(), 2, "{shown}");
    assert_eq!(
        shown
            .lines()
            .filter(|line| line.contains("▌") && line.contains("Atelier"))
            .count(),
        1,
        "{shown}"
    );
    for (label, target) in [
        ("▦", crate::rail::Panel::Menu),
        ("×", crate::rail::Panel::Evidence),
    ] {
        let rows = view::frame(&app, size).lines;
        let (row, line) = rows
            .iter()
            .enumerate()
            .find(|(_, line)| line.text.contains("SESSIONS"))
            .unwrap();
        let col = terminal::cell_width(&line.text[..line.text.rfind(label).unwrap()]);
        assert_eq!(
            crate::atelier::at(&view::hotspots(&app, size), row, col),
            Some(&crate::atelier::Intent::Panel(target))
        );
        app.edit(Key::MouseDown { row, col }, size);
        app.edit(Key::Click { row, col }, size);
        if target == crate::rail::Panel::Menu {
            assert!(app.rail.menu.is_some());
            app.edit(Key::Escape, size);
        }
    }
    assert!(!crate::rail::visible(&app));
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn the_board_wraps_each_prompt_and_keeps_the_target_on_each_line() {
    let mut app = fixture();
    app.sheets.view = View::Board;
    app.sheets.classic = false;
    app.transcript.messages[0]["text"] = json!(
        "Check every pending operation across both projects and report the final state for 東京"
    );
    for size in [(140, 42), (100, 30)] {
        let frame = view::frame(&app, size);
        let column = frame
            .lines
            .iter()
            .map(|line| line.text.split('│').next().unwrap().trim())
            .collect::<Vec<_>>();
        let from = column
            .iter()
            .position(|s| s.starts_with("Check every"))
            .unwrap();
        let end = column.iter().position(|s| s.ends_with("東京")).unwrap();
        assert!(end > from);
        assert_eq!(
            column[from..=end].join(" "),
            app.transcript.messages[0]["text"].as_str().unwrap()
        );
        for row in from..=end {
            assert_eq!(
                crate::atelier::at(&view::hotspots(&app, size), row, 1),
                Some(&crate::atelier::Intent::Unit("u1".into()))
            );
        }
        assert!(column[end + 1..].contains(&"Fix the overflow bug"));
    }
}

#[test]
fn running_work_opens_office_and_five_safe_starters_on_board_and_focus() {
    for view_kind in [View::Board, View::Focus] {
        let size = (140, 42);
        for label in [
            "↳ Office",
            "Start a meeting",
            "Explore a bicycle",
            "Test VS Code",
            "Rollout scenarios",
            "Open artifacts",
        ] {
            let mut app = fixture();
            app.sheets.view = view_kind;
            app.sheets.classic = false;
            app.rail.changes = Some(true);
            app.subagents = 1;
            if view_kind == View::Focus {
                let shown = screen(&app, size);
                assert!(
                    shown.contains("Background")
                        && !shown.contains("Explore a bicycle")
                        && !shown.contains("YCODING /"),
                    "{shown}"
                );
                app.rail.tab = crate::rail::Tab::Running;
            }
            let frame = view::frame(&app, size);
            let (row, col) = frame
                .lines
                .iter()
                .enumerate()
                .find_map(|(row, line)| {
                    let i = line.text.find(label)?;
                    Some((row, terminal::cell_width(&line.text[..i])))
                })
                .unwrap_or_else(|| panic!("missing {label}: {}", screen(&app, size)));
            app.edit(Key::MouseDown { row, col }, size);
            app.edit(Key::Click { row, col }, size);
            match label {
                "↳ Office" => assert!(app.office_visible()),
                "Start a meeting" => assert!(matches!(app.modal, Modal::Meeting)),
                "Open artifacts" => assert!(matches!(app.modal, Modal::Files(_))),
                _ => {
                    assert!(
                        app.draft.text().to_lowercase().contains(
                            label
                                .split_whitespace()
                                .last()
                                .unwrap()
                                .to_lowercase()
                                .as_str()
                        )
                    );
                    assert!(matches!(app.modal, Modal::None));
                    assert!(!screen(&app, size).contains("› Explore a bicycle"));
                    assert!(view_kind == View::Focus || app.sheets.composing);
                }
            }
            assert!(!app.has_local_submissions());
        }
    }
}

#[test]
fn the_board_shows_three_columns_and_keeps_the_unit_cards_behind_more() {
    let mut app = fixture();
    app.sheets.classic = false;
    app.sheets.view = View::Board;
    let shown = |app: &App, size| {
        crate::testing::grid(&view::frame(app, size))
            .rows()
            .join("\n")
    };
    let wide = shown(&app, (160, 48));
    for needle in [
        "CONVERSATION",
        "WORKING RESULT",
        "SAVED",
        "Fix the overflow bug",
        "More ›",
    ] {
        assert!(wide.contains(needle), "{needle}: {wide}");
    }
    let narrow = shown(&app, (80, 40));
    assert!(
        narrow.contains("Working result") && !narrow.contains("WORKING RESULT"),
        "{narrow}"
    );
    app.sheets.view = View::Timeline;
    let timeline = shown(&app, (160, 48));
    assert!(
        timeline.contains("Timeline") && timeline.contains("Open in Focus"),
        "{timeline}"
    );
    app.sheets.classic = true;
    assert!(!shown(&app, (160, 48)).contains("Open in Focus"));
}

#[test]
fn the_board_saved_column_keeps_its_text_above_the_files_link() {
    let mut app = fixture();
    app.transcript.messages[4]["content"] = json!([{"type":"text","text":"No documents"}]);
    app.sheets.classic = false;
    app.sheets.view = View::Board;
    app.sheets.column = 2;
    let rows_between = |app: &App, size, first: &str| {
        let shown = screen(app, size);
        let row = |needle: &str| {
            shown
                .lines()
                .position(|line| line.rsplit('│').next().unwrap_or(line).contains(needle))
                .unwrap_or_else(|| panic!("{needle} at {size:?}\n{shown}"))
        };
        row("Files and artifacts ›") - row(first)
    };
    for size in [(80, 24), (140, 42)] {
        assert_eq!(rows_between(&app, size, "Nothing saved yet"), 2);
    }
    app.changes =
        vec![json!({"placementMessageID":"a3","path":"src/parse.rs","additions":2,"deletions":1})];
    for size in [(80, 24), (140, 42)] {
        assert_eq!(rows_between(&app, size, "src/parse.rs"), 2);
        assert!(!screen(&app, size).contains("Nothing saved yet"));
    }
    app.sheets.classic = true;
    assert!(!screen(&app, (160, 48)).contains("05 SAVED"));
    app.sheets.classic = false;
    crate::answer::listed(
        &mut app,
        "ses_sheet",
        Ok(json!({"blocks":[{
            "messageID":"a3","part":2,"blockID":"rollout",
            "entries":[{"id":"sc_1","label":"Canary","revision":1,"content":"{\"values\":{}}"}]
        }]})),
    );
    for size in [(80, 24), (140, 42)] {
        assert_eq!(rows_between(&app, size, "Canary · revision 1"), 4);
        assert_eq!(rows_between(&app, size, "src/parse.rs"), 2);
        assert!(!screen(&app, size).contains("Nothing saved yet"));
    }
}

#[test]
fn the_board_saved_column_counts_what_does_not_fit_and_keeps_the_files_link() {
    let mut app = fixture();
    app.transcript.messages[4]["content"] = json!([{"type":"text","text":"Changed files"}]);
    app.sheets.classic = false;
    app.sheets.view = View::Board;
    app.sheets.column = 2;
    let changed = |count: usize| {
        (0..count)
            .map(|index| {
                json!({"placementMessageID":"a3","path":format!("src/f{index:02}.rs"),
                    "additions":1,"deletions":0})
            })
            .collect::<Vec<_>>()
    };
    for (count, size) in [
        (40, (80, 24)),
        (40, (140, 42)),
        (2, (80, 24)),
        (2, (140, 42)),
    ] {
        app.changes = changed(count);
        let shown = screen(&app, size);
        let column = shown
            .lines()
            .map(|line| line.rsplit('│').next().unwrap_or(line).trim())
            .collect::<Vec<_>>();
        let listed = column.iter().filter(|line| line.contains("src/f")).count();
        let more = column
            .iter()
            .find_map(|line| line.strip_suffix(" more")?.parse::<usize>().ok());
        assert!(
            column
                .iter()
                .any(|line| line.contains("Files and artifacts ›")),
            "{size:?}\n{shown}"
        );
        if count == 2 {
            assert_eq!((listed, more), (2, None), "{size:?}\n{shown}");
        } else {
            assert!(listed > 0 && listed < count, "{size:?}\n{shown}");
            assert_eq!(more, Some(count - listed), "{size:?}\n{shown}");
            let width = size.0 - crate::rail::inset(&app, size.0);
            let height = view::board_rows(&app, size).len();
            let (lines, spots) = crate::sheet_view::region(&app, width, height, 0);
            let label = format!("{} more", count - listed);
            let (row, column) = lines
                .iter()
                .enumerate()
                .find_map(|(row, line)| {
                    let at = line.text.find(&label)?;
                    Some((row, line.text[..at].chars().count()))
                })
                .unwrap();
            let spot = spots
                .iter()
                .find(|spot| spot.row == row && spot.cols.contains(&column))
                .unwrap();
            assert!(
                matches!(spot.intent, crate::atelier::Intent::Run(Command::Diff)),
                "{size:?}"
            );
        }
    }
    app.changes = changed(40);
    let shortest = screen(&app, (80, 14));
    assert!(shortest.contains("Files and artifacts ›"), "{shortest}");
    assert!(
        !shortest
            .lines()
            .any(|line| line.trim_end().ends_with(" more")),
        "{shortest}"
    );
    let shorter = screen(&app, (80, 13));
    assert!(!shorter.contains("Files and artifacts ›"), "{shorter}");
    assert!(
        !shorter
            .lines()
            .any(|line| line.trim_end().ends_with(" more")),
        "{shorter}"
    );
    assert!(shorter.contains("Captured changes 40 files"), "{shorter}");
}

#[test]
fn a_model_without_a_known_limit_keeps_its_measured_context_in_the_rail() {
    let mut app = fixture();
    let shown = |app: &App| {
        crate::rail::render(app, 50, 50.0, 50)
            .lines
            .into_iter()
            .map(|line| line.text)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let model = json!({"providerID":"llama","id":"qwen3-8b"});
    app.diagnostics = Some(json!({"model":model,"context":{"total":1203}}));
    let unknown = shown(&app);
    assert!(unknown.contains("1,203 / unknown"), "{unknown}");
    app.diagnostics = Some(json!({"model":model,"context":{"total":1203,"limit":100000}}));
    let known = shown(&app);
    assert!(known.contains("1,203 / 100,000"), "{known}");
}
