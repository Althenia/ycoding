use super::{Action, App, Key, Location, Selection, SessionControls, view};
use crate::{composer, settings::Settings, shell, terminal, testing};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

type Size = (usize, usize);
const WIDE: Size = (168, 48);
const SMALL: Size = (80, 24);
const ROOT: &str = "ses_harbor";
const WORK: [&str; 6] = [
    "Trace bins",
    "Draw axes",
    "Check hull",
    "Await gate",
    "fmtcheck",
    "lintgraph",
];

fn start() -> App {
    let mut app = App::new(
        Location {
            directory: std::env::temp_dir()
                .join(super::random_hex().unwrap())
                .to_string_lossy()
                .into_owned(),
            workspace_id: None,
        },
        Selection::Exact(ROOT.into()),
    );
    app.apply_settings(Settings::with(
        json!({"theme":{"mode":"dark"},"animations":false,"terminal":{"graphics":"text"}}),
    ));
    app.online = true;
    app.epoch = "epoch_port".into();
    app.presentation_time = Some(75_000);
    let session = json!({"id":ROOT,"scope":"bound","title":"Harbor chart","location":{"directory":app.location.directory}});
    app.shell_sync.observe_root(ROOT, &session);
    app.establish_snapshot(json!({"sourceEpoch":"epoch_port","session":session,"watermark":{"aggregateID":ROOT,"seq":1},"messages":[]}), "epoch_port", ROOT).unwrap();
    app.establish_controls(SessionControls {
        pending: Vec::new(),
        running: true,
    });
    app
}

fn task(id: &str, name: &str, description: &str, state: &str) -> Value {
    json!({
        "sessionID":format!("ses_{id}"),"parentID":ROOT,"agent":name,"description":description,
        "state":state,"model":{"providerID":"local","id":"chart"},"background":true,
        "revision":7,"run":2,"runStartedAt":42_000,"time":{"created":1000,"updated":60_000}
    })
}

fn workers() -> Vec<Value> {
    vec![
        task("bins", "Nila", WORK[0], "running"),
        task("axes", "Nila", WORK[1], "running"),
        task("hull", "Taro", WORK[2], "running"),
        task("gate", "Lumi", WORK[3], "waiting"),
    ]
}

fn read_tasks(app: &mut App) -> u64 {
    app.composer.refresh_tasks();
    let Some(composer::Op::Tasks {
        parent,
        top: true,
        cursor: None,
        generation,
    }) = composer::due(app)
    else {
        panic!("missing first task page")
    };
    assert_eq!(parent, ROOT);
    generation
}

fn agents(app: &mut App, tasks: Vec<Value>, summary: Value) {
    let generation = read_tasks(app);
    let mut page = json!({"data":tasks,"summary":summary,"cursor":{}});
    if page["summary"]["total"]
        .as_u64()
        .is_some_and(|n| n > page["data"].as_array().unwrap().len() as u64)
    {
        page["cursor"]["next"] = json!("older");
    }
    composer::apply(
        app,
        composer::Outcome::Tasks(
            ROOT.into(),
            true,
            generation,
            Ok((page, Default::default())),
        ),
    );
    assert!(app.composer.tasks_ready());
}

fn command(id: &str, owner: &str, text: &str, status: &str) -> shell::Shell {
    shell::Shell {
        id: id.into(),
        owner: owner.into(),
        session: "Harbor chart".into(),
        label: if owner == ROOT {
            "Main chat"
        } else {
            "Nila · Harbor chart"
        }
        .into(),
        location: None,
        info: json!({"id":id,"metadata":{"sessionID":owner},"command":text,"status":status,"time":{"started":52_000}}),
    }
}

fn commands() -> Vec<shell::Shell> {
    vec![
        command("sh_fmt", ROOT, WORK[4], "running"),
        command("sh_lint", "ses_bins", WORK[5], "running"),
    ]
}

fn shells(app: &mut App, rows: Vec<shell::Shell>, coverage: shell::Coverage) {
    app.shell_sync.ask();
    let (id, generation) = app
        .due_shells(Instant::now() + Duration::from_secs(3))
        .unwrap();
    assert_eq!(id, ROOT);
    app.settle_shells(
        generation,
        Ok(shell::Listing {
            shells: rows,
            partial: coverage != shell::Coverage::Complete,
            running_partial: coverage == shell::Coverage::Partial,
        }),
        Instant::now(),
    );
    assert_eq!(app.shell_coverage, coverage);
}

fn roster() -> App {
    let mut app = start();
    agents(
        &mut app,
        workers(),
        json!({"total":4,"active":4,"running":3,"waiting":1,"paused":0,"failed":0}),
    );
    shells(&mut app, commands(), shell::Coverage::Complete);
    app
}

#[track_caller]
fn local(app: &mut App, key: Key, size: Size) {
    assert!(
        matches!(app.edit(key.clone(), size), Action::None),
        "{key:?} unexpectedly dispatched work"
    );
    assert!(!app.has_unsent_submissions());
    assert_eq!(app.id.as_deref(), Some(ROOT));
}

fn type_text(app: &mut App, text: &str, size: Size) {
    for ch in text.chars() {
        local(app, Key::Char(ch), size);
    }
}

fn rows(app: &App, size: Size) -> Vec<String> {
    let grid = testing::grid(&view::frame(app, size));
    assert_eq!((grid.width, grid.height), size);
    grid.rows()
}

fn footer(app: &App, size: Size) -> String {
    rows(app, size)[size.1 - 3].clone()
}

#[track_caller]
fn includes(text: &str, labels: &[&str]) {
    for label in labels {
        assert!(text.contains(label), "missing {label:?}:\n{text}");
    }
}

#[track_caller]
fn excludes(text: &str, labels: &[&str]) {
    for label in labels {
        assert!(!text.contains(label), "unexpected {label:?}:\n{text}");
    }
}

fn region(app: &App, size: Size, (x, y, width, height): (usize, usize, usize, usize)) -> String {
    let grid = testing::grid(&view::frame(app, size));
    (y..y + height)
        .map(|row| {
            let mut line = String::new();
            let mut col = x;
            while col < x + width {
                let glyph = grid.row(row)[col].symbol();
                line.push_str(glyph);
                col += terminal::cell_width(glyph).max(1);
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[track_caller]
fn panel(app: &App, size: Size) -> String {
    assert!(app.inspecting() && !app.live_interrupt());
    let width = (size.0 * 95 / 100).min(120);
    let height = (size.1 * 93 / 100).min(31);
    let (x, y) = ((size.0 - width) / 2, (size.1 - height) / 2);
    let text = region(app, size, (x, y, width, height));
    excludes(&text, &["ses_", "sh_fmt", "sh_lint"]);
    text
}

fn detail(app: &App) -> String {
    assert!(app.inspecting());
    region(app, WIDE, (89, 8, 55, 31))
}

#[track_caller]
fn locate(app: &App, label: &str, size: Size) -> Size {
    let lines = rows(app, size);
    lines
        .iter()
        .enumerate()
        .find_map(|(row, line)| {
            let (left, _) = line.split_once(label)?;
            Some((terminal::cell_width(left), row))
        })
        .unwrap_or_else(|| panic!("missing {label:?}:\n{}", lines.join("\n")))
}

fn tap(app: &mut App, (col, row): Size, size: Size) {
    local(app, Key::MouseDown { row, col }, size);
    local(app, Key::Click { row, col }, size);
}

#[track_caller]
fn click(app: &mut App, label: &str, size: Size) {
    let at = locate(app, label, size);
    tap(app, at, size);
}

#[track_caller]
fn counter(app: &mut App, amount: &str, size: Size) {
    let line = footer(app, size);
    let mut positions = line.match_indices(amount).filter(|(i, _)| {
        !line[..*i].ends_with(|c: char| c == 'F' || c.is_ascii_digit())
            && !line[*i + amount.len()..].starts_with(|c: char| c.is_ascii_digit())
    });
    let (at, _) = positions
        .next()
        .unwrap_or_else(|| panic!("missing {amount} on footer: {line}"));
    assert!(
        positions.next().is_none(),
        "ambiguous {amount} on footer: {line}"
    );
    let (col, row) = (terminal::cell_width(&line[..at]), size.1 - 3);
    assert!(
        crate::atelier::at(&app.page_spots.borrow(), row, col).is_some(),
        "no target for {amount} on {line}"
    );
    tap(app, (col, row), size);
}

#[test]
fn footer_counts_only_running_work_and_opens_the_unfiltered_work_line() {
    let mut app = roster();
    let lines = rows(&app, WIDE);
    let status = &lines[WIDE.1 - 3];
    includes(status, &["3 subagents", "2 shells", "1 waiting", "F1 Keys"]);
    assert!(
        status.find("3 subagents") < status.find("2 shells")
            && status.find("2 shells") < status.find("1 waiting")
    );
    let work = &lines[WIDE.1 - 11];
    includes(work, &["Working", "Interrupt"]);
    excludes(work, &["agent", "shell", "waiting", "paused"]);
    for label in ["3 subagents", "2 shells", "1 waiting"] {
        assert_eq!(lines.iter().filter(|line| line.contains(label)).count(), 1);
    }
    let left = work.split_once("Working").unwrap().0;
    tap(&mut app, (terminal::cell_width(left), WIDE.1 - 11), WIDE);
    let open = panel(&app, WIDE);
    includes(
        &open,
        &[
            "Team & shells",
            "Harbor chart",
            "Active 6",
            "Finished 0",
            "Find a task",
            "Esc Close",
        ],
    );
    includes(&open, &WORK);
    local(&mut app, Key::Escape, WIDE);
    assert!(!app.inspecting() && app.live_interrupt());
}

#[test]
fn each_count_filters_only_its_runs_and_clearing_restores_all_active_rows() {
    for size in [WIDE, SMALL] {
        for (amount, label, subset) in [
            ("3", "Running agents", 0..3),
            ("2", "Running shells", 4..6),
            ("1", "On hold", 3..4),
        ] {
            let mut app = roster();
            counter(&mut app, amount, size);
            let filtered = panel(&app, size);
            includes(&filtered, &[label, "Active 6"]);
            for (index, task) in WORK.iter().enumerate() {
                assert_eq!(
                    filtered.contains(task),
                    subset.contains(&index),
                    "{label} {size:?}: {task}\n{filtered}"
                );
            }
            click(&mut app, label, size);
            let all = panel(&app, size);
            excludes(&all, &[label]);
            includes(&all, &WORK);
            local(&mut app, Key::Escape, size);
            assert!(!app.inspecting());
            assert!(composer::due(&mut app).is_none());
        }
    }
}

#[test]
fn eighty_columns_keeps_both_running_controls_with_waiting_and_paused() {
    for open in [false, true] {
        let mut app = roster();
        let mut tasks = workers();
        for i in 0..4 {
            tasks.push(task(
                &format!("dock{i}"),
                "Cora",
                &format!("Dock {i}"),
                "paused",
            ));
        }
        agents(
            &mut app,
            tasks,
            json!({"total":8,"active":8,"running":3,"waiting":1,"paused":4,"failed":0}),
        );
        if open {
            local(&mut app, Key::Char('r'), SMALL);
        }
        let status = footer(&app, SMALL);
        for (amount, scope) in [
            ("3", "Running agents"),
            ("2", "Running shells"),
            ("1", "On hold"),
            ("4", "On hold"),
        ] {
            counter(&mut app, amount, SMALL);
            let shown = panel(&app, SMALL);
            includes(&shown, &[scope, "Active 10"]);
            if scope == "On hold" {
                includes(&shown, &[WORK[3], "Dock 0", "Dock 3", "Waiting", "Paused"]);
                excludes(&shown, &[WORK[0], WORK[4]]);
            }
            local(&mut app, Key::Escape, SMALL);
            assert_eq!(footer(&app, SMALL), status);
        }
    }
}

#[test]
fn duplicates_and_foreign_or_superseded_runs_never_enter_the_roster() {
    let mut app = start();
    let current = task("bins", "Nila", "Current chart", "running");
    let mut older = task("bins", "Nila", "Retired chart", "completed");
    older["run"] = json!(1);
    older["revision"] = json!(5);
    let mut foreign = task("other", "Neri", "Other parent", "running");
    foreign["parentID"] = json!("ses_unrelated");
    agents(
        &mut app,
        vec![current.clone(), foreign, older, current],
        json!({"total":1,"active":1,"running":1,"waiting":0,"paused":0,"failed":0}),
    );
    let valid = command("sh_fmt", ROOT, WORK[4], "running");
    let mut mismatched = command("sh_mismatch", ROOT, "wrongowner", "running");
    mismatched.info["metadata"]["sessionID"] = json!("ses_unrelated");
    shells(
        &mut app,
        vec![valid.clone(), mismatched, valid],
        shell::Coverage::Complete,
    );
    includes(&footer(&app, WIDE), &["1 subagent", "1 shell"]);
    local(&mut app, Key::Char('T'), SMALL);
    let list = panel(&app, SMALL);
    includes(&list, &["Active 2", "Finished 0"]);
    excludes(
        &list,
        &["Neri", "Other parent", "Retired chart", "wrongowner"],
    );
    for label in ["Current chart", WORK[4]] {
        assert_eq!(list.matches(label).count(), 1, "{list}");
    }
}

#[test]
fn active_transitions_and_held_tasks_are_neither_running_nor_finished() {
    let mut app = start();
    let tasks = [
        "starting",
        "running",
        "supervising",
        "cancelling",
        "paused",
        "waiting",
        "completed",
        "cancelled",
        "failed",
        "lost",
    ]
    .map(|state| task(state, "Rook", &format!("job-{state}"), state));
    agents(
        &mut app,
        tasks.into(),
        json!({"total":10,"active":6,"running":1,"waiting":1,"paused":1,"failed":1}),
    );
    let mut failed = command("sh_error", ROOT, "badlint", "exited");
    failed.info["exit"] = json!(3);
    shells(
        &mut app,
        vec![
            command("sh_fmt", ROOT, WORK[4], "running"),
            failed,
            command("sh_done", ROOT, "notesdone", "exited"),
            command("sh_stop", ROOT, "buildstop", "killed"),
        ],
        shell::Coverage::Complete,
    );
    includes(
        &footer(&app, WIDE),
        &["1 subagent", "1 shell", "1 waiting", "1 paused"],
    );
    local(&mut app, Key::Char('t'), WIDE);
    let current = panel(&app, WIDE);
    let active = [
        "Starting",
        "Running",
        "Supervising",
        "Cancelling",
        "Paused",
        "Waiting",
        WORK[4],
    ];
    let finished = [
        "job-completed",
        "job-cancelled",
        "job-failed",
        "job-lost",
        "badlint",
        "notesdone",
        "buildstop",
    ];
    includes(&current, &["Active 7", "Finished 7"]);
    includes(&current, &active);
    excludes(&current, &finished);
    local(&mut app, Key::Right, WIDE);
    let history = panel(&app, WIDE);
    includes(&history, &finished);
    excludes(
        &history,
        &[
            "job-running",
            "job-waiting",
            "job-starting",
            "job-supervising",
            "job-cancelling",
            "job-paused",
            WORK[4],
        ],
    );
    local(&mut app, Key::Left, WIDE);
    includes(&panel(&app, WIDE), &active);
    local(&mut app, Key::Escape, WIDE);
    assert_eq!(app.composer.page.as_ref().unwrap().tasks.len(), 10);
    assert_eq!(app.shells.len(), 4);
}

#[test]
fn empty_partial_and_reconnecting_counts_are_not_interchangeable() {
    let mut app = start();
    let unread = footer(&app, WIDE);
    excludes(&unread, &["0 subagents", "0 shells"]);
    assert!(
        unread.contains('?') || unread.contains("not reported"),
        "{unread}"
    );
    agents(
        &mut app,
        vec![],
        json!({"total":0,"active":0,"running":0,"waiting":0,"paused":0,"failed":0}),
    );
    shells(&mut app, vec![], shell::Coverage::Complete);
    includes(&footer(&app, WIDE), &["0 subagents", "0 shells"]);
    local(&mut app, Key::Char('t'), WIDE);
    includes(
        &panel(&app, WIDE),
        &["Active 0", "Finished 0", "No active work"],
    );
    local(&mut app, Key::Escape, WIDE);
    agents(
        &mut app,
        vec![workers().remove(0)],
        json!({"total":13,"active":9,"running":7,"waiting":1,"paused":1,"failed":2}),
    );
    shells(&mut app, commands(), shell::Coverage::Partial);
    let partial = footer(&app, WIDE);
    includes(
        &partial,
        &["7 subagents", "2+ shells", "1 waiting", "1 paused"],
    );
    local(&mut app, Key::Char('t'), WIDE);
    includes(&panel(&app, WIDE), &["Active 11+", WORK[0]]);
    local(&mut app, Key::Escape, WIDE);
    shells(&mut app, commands(), shell::Coverage::History);
    includes(&footer(&app, WIDE), &["7 subagents", "2 shells"]);
    app.disconnected("Connection lost");
    let stale = footer(&app, WIDE);
    includes(&stale, &["7 subagents", "2 shells"]);
    assert!(
        ["stale", "reconnect", "offline", "connection lost"]
            .iter()
            .any(|label| stale.to_lowercase().contains(label)),
        "{stale}"
    );
}

#[test]
fn superseded_agent_reads_cannot_repopulate_an_empty_session() {
    let mut app = roster();
    let stale = read_tasks(&mut app);
    agents(
        &mut app,
        vec![],
        json!({"total":0,"active":0,"running":0,"waiting":0,"paused":0,"failed":0}),
    );
    composer::apply(
        &mut app,
        composer::Outcome::Tasks(
            ROOT.into(),
            true,
            stale,
            Ok((
                json!({"data":workers(),"summary":{"total":4,"active":4,"running":3,"waiting":1}}),
                Default::default(),
            )),
        ),
    );
    includes(&footer(&app, WIDE), &["0 subagents", "2 shells"]);
    local(&mut app, Key::Char('t'), WIDE);
    let active = panel(&app, WIDE);
    includes(&active, &["Active 2", WORK[4], WORK[5]]);
    excludes(&active, &[WORK[0], WORK[1], WORK[3]]);
}

fn names(list: &str) -> [String; 2] {
    let lines = list.lines().collect::<Vec<_>>();
    [WORK[0], WORK[1]].map(|assignment| {
        let pair = lines
            .windows(2)
            .find(|pair| pair[1].contains(assignment))
            .unwrap_or_else(|| panic!("{assignment} not in roster: {list}"));
        let (_, rest) = pair[0].split_once("Nila").expect("two-line Nila row");
        format!("Nila{}", rest.split("  ").next().unwrap())
            .trim()
            .to_owned()
    })
}

#[test]
fn disambiguation_and_selected_identity_survive_reordering_and_resize() {
    let mut app = roster();
    local(&mut app, Key::Char('t'), SMALL);
    let first = names(&panel(&app, SMALL));
    assert_ne!(
        first[0], first[1],
        "same-name workers must be distinguishable"
    );
    click(&mut app, WORK[1], SMALL);
    includes(&panel(&app, SMALL), &[&first[1], WORK[1], "Back"]);
    let mut reversed = workers();
    reversed.reverse();
    agents(
        &mut app,
        reversed,
        json!({"total":4,"active":4,"running":3,"waiting":1,"paused":0,"failed":0}),
    );
    for size in [WIDE, (96, 30), WIDE] {
        let shown = panel(&app, size);
        includes(&shown, &["Steer", "Stop", WORK[1]]);
        if size == WIDE {
            includes(&detail(&app), &[&first[1], WORK[1]]);
            excludes(&detail(&app), &[&first[0], WORK[0], "Taro", "Lumi"]);
        }
    }
    includes(&panel(&app, SMALL), &[&first[1], WORK[1], "Back"]);
    local(&mut app, Key::Escape, SMALL);
    assert_eq!(names(&panel(&app, SMALL)), first);
    for (name, assignment, absent) in [("Taro", WORK[2], "Lumi"), ("Lumi", WORK[3], "Taro")] {
        click(&mut app, name, SMALL);
        let shown = panel(&app, SMALL);
        includes(&shown, &[name, assignment, "Back"]);
        excludes(&shown, &[absent, "Nila"]);
        local(&mut app, Key::Escape, SMALL);
    }
}

#[test]
fn search_matches_names_assignments_kinds_and_states_without_global_shortcuts() {
    for (query, hits) in [
        ("taRO", 2..3),
        ("axes", 1..2),
        ("shell", 4..6),
        ("waiting", 3..4),
    ] {
        let mut app = roster();
        local(&mut app, Key::Char('T'), SMALL);
        local(&mut app, Key::Char('/'), SMALL);
        type_text(&mut app, query, SMALL);
        let shown = panel(&app, SMALL);
        for (i, entry) in WORK.iter().enumerate() {
            assert_eq!(
                shown.contains(entry),
                hits.contains(&i),
                "{query} {entry}: {shown}"
            );
        }
        local(&mut app, Key::Escape, SMALL);
        includes(&panel(&app, SMALL), &WORK);
        assert!(app.draft.text().is_empty());
    }
}

#[test]
fn keyboard_selection_enters_only_the_visible_row_and_back_returns_to_it() {
    let mut app = roster();
    app.apply_settings(Settings::with(
        json!({"animations":false,"keybinds":{"chat_team":"f12"}}),
    ));
    local(&mut app, Key::Function(12, false), SMALL);
    let list = panel(&app, SMALL);
    includes(&list, &WORK);
    excludes(&list, &["Steer", "Keep task", "Stop task"]);
    let order = list
        .lines()
        .filter_map(|line| WORK.iter().find(|label| line.contains(**label)))
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(order.len(), WORK.len());
    local(&mut app, Key::Down, SMALL);
    local(&mut app, Key::Enter, SMALL);
    let second = panel(&app, SMALL);
    includes(&second, &[order[1], "Back"]);
    excludes(&second, &[order[0], "Keep task", "Stop task"]);
    local(&mut app, Key::Escape, SMALL);
    includes(&panel(&app, SMALL), &WORK);
    local(&mut app, Key::Up, SMALL);
    local(&mut app, Key::Enter, SMALL);
    let first = panel(&app, SMALL);
    includes(&first, &[order[0], "Back"]);
    excludes(&first, &[order[1]]);
    local(&mut app, Key::Escape, SMALL);
    local(&mut app, Key::Escape, SMALL);
    assert!(app.live_interrupt() && !app.inspecting());
}

#[test]
fn chat_search_and_steer_own_typing_paste_arrows_and_escape() {
    let mut app = roster();
    local(&mut app, Key::Char('i'), WIDE);
    type_text(&mut app, "tTrRI,m", WIDE);
    local(&mut app, Key::Left, WIDE);
    local(&mut app, Key::Paste("界".into()), WIDE);
    let draft = "tTrRI,界m";
    assert_eq!(app.draft.text(), draft);
    let caret = app.draft.cursor();
    local(&mut app, Key::Escape, WIDE);
    assert!(!app.editing_draft() && app.live_interrupt());
    local(&mut app, Key::Char('T'), WIDE);
    local(&mut app, Key::Char('/'), WIDE);
    type_text(&mut app, "tRI", WIDE);
    local(&mut app, Key::Left, WIDE);
    local(&mut app, Key::Paste("界".into()), WIDE);
    let empty = panel(&app, WIDE);
    includes(&empty, &["tR界I", "No match"]);
    excludes(&empty, &WORK);
    local(&mut app, Key::Escape, WIDE);
    click(&mut app, WORK[2], WIDE);
    includes(&detail(&app), &["Taro", WORK[2]]);
    click(&mut app, "Steer", WIDE);
    type_text(&mut app, "tTRI,", WIDE);
    local(&mut app, Key::Left, WIDE);
    local(&mut app, Key::Paste("界".into()), WIDE);
    includes(&panel(&app, WIDE), &["tTRI界,", "Send"]);
    local(&mut app, Key::Escape, WIDE);
    includes(&detail(&app), &["Taro", "Steer"]);
    local(&mut app, Key::Escape, WIDE);
    assert!(!app.inspecting() && app.live_interrupt());
    assert_eq!(app.draft.text(), draft);
    assert_eq!(app.draft.cursor(), caret);
}

#[test]
fn stop_defaults_to_keep_and_a_press_cannot_follow_a_replaced_run() {
    let mut app = roster();
    local(&mut app, Key::Char('t'), WIDE);
    click(&mut app, WORK[2], WIDE);
    click(&mut app, "Stop", WIDE);
    includes(&panel(&app, WIDE), &["Keep task", "Stop task", "Taro"]);
    local(&mut app, Key::Enter, WIDE);
    excludes(&panel(&app, WIDE), &["Stop task", "Keep task"]);
    includes(&detail(&app), &["Taro", "Running", "Stop"]);
    click(&mut app, "Stop", WIDE);
    local(&mut app, Key::Escape, WIDE);
    includes(&detail(&app), &["Taro", "Running", "Stop"]);
    click(&mut app, "Stop", WIDE);
    let (col, row) = locate(&app, "Stop task", WIDE);
    local(&mut app, Key::MouseDown { col, row }, WIDE);
    let mut next = workers();
    next[2]["revision"] = json!(8);
    next[2]["run"] = json!(3);
    next[2]["description"] = json!("New hull");
    agents(
        &mut app,
        next,
        json!({"total":4,"active":4,"running":3,"waiting":1,"paused":0,"failed":0}),
    );
    local(&mut app, Key::Click { col, row }, WIDE);
    assert_eq!(
        app.composer.page.as_ref().unwrap().tasks[2]["state"],
        "running"
    );
    assert!(app.inspecting());
}

#[test]
fn running_opens_the_exact_sidebar_row_and_reserves_the_finished_summary() {
    let mut app = roster();
    let mut commands = commands();
    let mut failed = command("sh_error", ROOT, "badlint", "exited");
    failed.info["exit"] = json!(9);
    commands.push(failed);
    shells(&mut app, commands, shell::Coverage::Complete);
    local(&mut app, Key::Char('R'), WIDE);
    let shown = rows(&app, WIDE).join("\n");
    includes(
        &shown,
        &[
            "Activity",
            "Running",
            "Changes",
            "Context",
            "Team & shells",
            "Taro",
            "Nila",
            "Lumi",
            "Finished",
            "1 failed",
        ],
    );
    includes(&shown, &WORK);
    excludes(&shown, &["badlint", "ses_", "sh_fmt", "sh_lint"]);
    click(&mut app, "Taro", WIDE);
    includes(&detail(&app), &["Taro", WORK[2], "Steer"]);
    local(&mut app, Key::Escape, WIDE);
    click(&mut app, WORK[5], WIDE);
    includes(&detail(&app), &[WORK[5], "Output"]);
    excludes(&detail(&app), &[WORK[4], "Steer"]);
    local(&mut app, Key::Escape, WIDE);
    local(&mut app, Key::Char('r'), WIDE);
    let hidden = rows(&app, WIDE).join("\n");
    excludes(&hidden, &WORK);
    includes(
        &footer(&app, WIDE),
        &["3 subagents", "2 shells", "1 waiting"],
    );
}

const DRAWER_RESIZES: &[usize] = &[110, 119, 120, 119, 110];

#[track_caller]
fn check_team_drawer(mode: &str, tab: &str, stacked: bool, widths: &[usize]) {
    let size = (110, 50);
    let mut app = roster();
    app.apply_settings(Settings::with(json!({
        "theme":{"name":"ycoding", "mode":mode}, "animations":false, "terminal":{"graphics":"text"}
    })));
    app.set_terminal_width(size.0);
    local(&mut app, Key::Char('i'), size);
    type_text(&mut app, "kept draft", size);
    local(&mut app, Key::Left, size);
    local(&mut app, Key::Escape, size);
    let caret = app.draft.cursor();
    let rgb = |dark: u32, daylight: u32| {
        let code = if mode == "light" { daylight } else { dark };
        iocraft::Color::Rgb {
            r: (code >> 16) as u8,
            g: (code >> 8) as u8,
            b: code as u8,
        }
    };
    let desk = rgb(0x0d0e13, 0xf3f3f9);
    let sheet = rgb(0x181922, 0xffffff);
    let chat = testing::grid(&view::frame(&app, size));
    assert_eq!(chat.row(4)[0].bg, desk);
    assert_eq!(chat.row(42)[8].bg, sheet);
    local(&mut app, Key::Char('R'), size);
    if tab == "Activity" {
        click(&mut app, tab, size);
    }
    let drawer = testing::grid(&view::frame(&app, size));
    if stacked {
        local(&mut app, Key::Char('T'), size);
        assert!(app.team_open());
    }
    let (plain, paper, band, ink) = if stacked {
        (
            rgb(0x050608, 0x646467),
            rgb(0x0a0a0e, 0x696969),
            rgb(0x07080c, 0x616165),
            rgb(0x646467, 0x0a0a10),
        )
    } else {
        (
            desk,
            sheet,
            rgb(0x12131c, 0xebebf5),
            rgb(0xf2f2fa, 0x191927),
        )
    };
    for &width in widths {
        app.set_terminal_width(width);
        let grid = testing::grid(&view::frame(&app, (width, 50)));
        assert_eq!((grid.width, grid.height), (width, 50));
        let lines = grid.rows();
        let rail = width - 32;
        let (first, composer) = match width {
            110 => (0, 2..78),
            119 => (25, 29..87),
            120 => (25, 29..86),
            _ => unreachable!(),
        };
        let (canvas, card, text) = if width == 120 {
            (plain, paper, ink)
        } else if stacked {
            (
                rgb(0x040406, 0x48484b),
                rgb(0x07070a, 0x4c4c4c),
                rgb(0x48484b, 0x07070c),
            )
        } else {
            (
                rgb(0x090a0e, 0xb0b0b5),
                rgb(0x111219, 0xb9b9b9),
                rgb(0xb0b0b5, 0x12121c),
            )
        };
        let case = format!("{mode} {tab} {width} stacked={stacked}");
        assert_eq!(
            grid.row(3)[width - 1].bg,
            plain,
            "{case} outside drawer rows"
        );
        includes(&lines[5], &["Activity", "Running"]);
        let selected = rail + if tab == "Activity" { 1 } else { 10 };
        assert!(grid.row(5)[selected].bold, "{case} active tab");
        includes(&lines[45], &["Finished"]);
        if stacked {
            includes(&lines[10], &["Team & shells", "Harbor chart"]);
            for cell in &grid.row(9)[3..width - 3] {
                assert_eq!(
                    (cell.symbol(), cell.bg),
                    (" ", sheet),
                    "{case} Team padding"
                );
            }
        }
        let mut exposed = 0;
        for y in 4..46 {
            let covered = stacked && (9..40).contains(&y);
            let stop = if covered { 3 } else { rail };
            for x in first..stop {
                let expected = if y >= 41 && composer.contains(&x) {
                    card
                } else {
                    exposed += 1;
                    canvas
                };
                assert_eq!(grid.row(y)[x].bg, expected, "{case} chat ({x},{y})");
            }
            let start = if covered { width - 3 } else { rail };
            for x in start..width {
                let expected = if matches!(y, 4 | 45) && x > rail && x + 1 < width {
                    band
                } else {
                    paper
                };
                assert_eq!(grid.row(y)[x].bg, expected, "{case} drawer ({x},{y})");
            }
        }
        if width == 110 {
            assert_eq!(exposed, if stacked { 571 } else { 2896 }, "{case}");
        }
        let initial = &grid.row(42)[composer.start + 6];
        assert_eq!((initial.symbol(), initial.fg), ("k", text), "{case} draft");
    }
    app.set_terminal_width(size.0);
    let dismiss = |app: &mut App, parent: &testing::Grid| {
        local(app, Key::Escape, size);
        let restored = testing::grid(&view::frame(app, size));
        for y in 0..size.1 {
            for x in 0..size.0 {
                assert_eq!(
                    restored.row(y)[x],
                    parent.row(y)[x],
                    "{mode} {tab} restore ({x},{y})"
                );
            }
        }
        assert!(!app.editing_draft() && !app.inspecting());
        assert_eq!(app.draft.text(), "kept draft");
        assert_eq!(app.draft.cursor(), caret);
    };
    if stacked {
        dismiss(&mut app, &drawer);
    }
    dismiss(&mut app, &chat);
}

#[test]
fn team_drawer_dark_overlay_and_stack_survive_docking() {
    for tab in ["Running", "Activity"] {
        for stacked in [false, true] {
            check_team_drawer("dark", tab, stacked, DRAWER_RESIZES);
        }
    }
}

#[test]
fn team_drawer_daylight_docked_skips_the_drawer_tint() {
    for tab in ["Running", "Activity"] {
        for stacked in [false, true] {
            check_team_drawer("light", tab, stacked, &[120]);
        }
    }
}

#[test]
fn team_drawer_daylight_running_dims_the_exposed_chat() {
    check_team_drawer("light", "Running", false, DRAWER_RESIZES);
}

#[test]
fn team_drawer_daylight_activity_dims_the_exposed_chat() {
    check_team_drawer("light", "Activity", false, DRAWER_RESIZES);
}

#[test]
fn team_drawer_daylight_stacks_team_over_running() {
    check_team_drawer("light", "Running", true, DRAWER_RESIZES);
}

#[test]
fn team_drawer_daylight_stacks_team_over_activity() {
    check_team_drawer("light", "Activity", true, DRAWER_RESIZES);
}

#[test]
fn shift_i_inspects_input_without_editing_or_capturing_audio() {
    let mut app = roster();
    let settings = app.settings.snapshot();
    let preferences = app.voice.preferences().clone();
    let keys = terminal::decode_input(b"\x1b[105;2u");
    assert_eq!(keys, [Key::Char('I')]);
    local(&mut app, keys[0].clone(), SMALL);
    let shown = rows(&app, SMALL).join("\n");
    includes(
        &shown,
        &["Microphone input", "System default", "Voice chat", "Done"],
    );
    assert!(!app.editing_draft() && app.draft.text().is_empty());
    local(&mut app, Key::Escape, SMALL);
    excludes(&rows(&app, SMALL).join("\n"), &["Microphone input"]);
    assert_eq!(app.settings.snapshot(), settings);
    assert_eq!(app.voice.preferences(), &preferences);
    assert!(!crate::controls::capture_defaults(&app).1);
}

#[test]
fn remapped_running_audio_and_input_replace_the_navigation_shortcuts() {
    for (name, old, target) in [
        ("chat_running", 'r', "Trace bins"),
        ("chat_audio", ',', "Voice preview"),
        ("chat_input", 'I', "Microphone input"),
    ] {
        for remapped in [false, true] {
            let mut app = roster();
            if remapped {
                app.apply_settings(Settings::with(
                    json!({"animations":false,"keybinds":{(name):"f12"}}),
                ));
                assert_eq!(
                    app.keymap.commands(false, &Key::Function(12, false)),
                    [name]
                );
                assert!(!app.keymap.commands(false, &Key::Char(old)).contains(&name));
            }
            let trigger = if remapped {
                Key::Function(12, false)
            } else {
                Key::Char(old)
            };
            let prefs = app.voice.preferences().clone();
            local(&mut app, trigger.clone(), WIDE);
            let opened = rows(&app, WIDE).join("\n");
            includes(&opened, &[target]);
            if name == "chat_running" {
                includes(&opened, &["Running", "Finished", WORK[5]]);
                local(&mut app, trigger, WIDE);
                excludes(&rows(&app, WIDE).join("\n"), &WORK);
            } else {
                if name == "chat_audio" {
                    includes(&opened, &["Voice & audio", "Persona", "Input", "Output"]);
                    excludes(&opened, &["Microphone input"]);
                } else {
                    includes(&opened, &["Done", "Voice chat"]);
                }
                local(&mut app, Key::Escape, WIDE);
                excludes(&rows(&app, WIDE).join("\n"), &[target]);
            }
            assert!(app.draft.text().is_empty());
            assert_eq!(app.voice.preferences(), &prefs);
            assert!(!crate::controls::capture_defaults(&app).1);
        }
    }
}

#[test]
fn team_search_remap_moves_the_hint_and_keeps_navigation_keys_in_the_query() {
    let mut app = roster();
    app.apply_settings(Settings::with(
        json!({"animations":false,"keybinds":{"team_search":"f12"}}),
    ));
    local(&mut app, Key::Char('t'), WIDE);
    includes(&panel(&app, WIDE).to_uppercase(), &["F12"]);
    local(&mut app, Key::Char('/'), WIDE);
    assert!(view::frame(&app, WIDE).cursor.is_none());
    local(&mut app, Key::Function(12, false), WIDE);
    assert!(view::frame(&app, WIDE).cursor.is_some());
    type_text(&mut app, "Taro", WIDE);
    let matched = panel(&app, WIDE);
    includes(&matched, &[WORK[2]]);
    excludes(&matched, &[WORK[0], WORK[1], WORK[3], WORK[4], WORK[5]]);
    local(&mut app, Key::Escape, WIDE);
    includes(&panel(&app, WIDE), &WORK);
    assert!(app.draft.text().is_empty());
}

#[test]
fn team_next_and_previous_move_focus_between_keep_and_stop_without_dispatch() {
    for remapped in [false, true] {
        let mut app = roster();
        let (next, previous) = if remapped {
            app.apply_settings(Settings::with(
                json!({"animations":false,"keybinds":{"team_next":"f12","team_previous":"f13"}}),
            ));
            (Key::Function(12, false), Key::Function(13, false))
        } else {
            (Key::Tab, Key::BackTab)
        };
        local(&mut app, Key::Char('t'), WIDE);
        click(&mut app, WORK[2], WIDE);
        click(&mut app, "Stop", WIDE);
        let (keep, row) = locate(&app, "Keep task", WIDE);
        let (stop, stop_row) = locate(&app, "Stop task", WIDE);
        let focused = |app: &App| {
            let image = testing::grid(&view::frame(app, WIDE));
            [
                image.row(row)[keep].clone(),
                image.row(stop_row)[stop].clone(),
            ]
        };
        let first = focused(&app);
        if remapped {
            for old in [Key::Tab, Key::BackTab] {
                local(&mut app, old, WIDE);
                assert_eq!(focused(&app), first);
            }
        }
        local(&mut app, next, WIDE);
        let second = focused(&app);
        assert_ne!(second[0], first[0], "Keep task never lost focus");
        assert_ne!(second[1], first[1], "Stop task never acquired focus");
        local(&mut app, previous, WIDE);
        assert_eq!(focused(&app), first);
        local(&mut app, Key::Enter, WIDE);
        includes(&detail(&app), &["Taro", "Running", "Steer"]);
        excludes(&panel(&app, WIDE), &["Keep task", "Stop task"]);
    }
}

mod lifecycle {
    use super::*;
    use crate::team::{Control, Entry, Roster};

    fn entry(app: &App, id: &str) -> Entry {
        Roster::read(app)
            .entries
            .into_iter()
            .find(|row| row.target.id == id)
            .unwrap_or_else(|| panic!("missing task {id}"))
    }

    fn activate(app: &mut App, label: &str) -> Action {
        let (col, row) = locate(app, label, WIDE);
        local(app, Key::MouseDown { col, row }, WIDE);
        app.edit(Key::Click { col, row }, WIDE)
    }

    fn rebind(app: &mut App, epoch: &str) {
        if app.inspecting() {
            local(app, Key::Escape, WIDE);
        }
        super::super::task_control::disconnect(app);
        app.resubscribed();
        assert!(!app.can_write());
        app.bind_connection(app.location.clone(), epoch);
        let session = json!({"id":ROOT,"scope":"bound","title":"Harbor chart","location":{"directory":app.location.directory}});
        app.shell_sync.observe_root(ROOT, &session);
        app.establish_snapshot(json!({
            "sourceEpoch":epoch,"session":session,"watermark":{"aggregateID":ROOT,"seq":2},"messages":[]
        }),epoch,ROOT).unwrap();
        app.establish_controls(SessionControls {
            pending: Vec::new(),
            running: true,
        });
        assert!(app.can_write());
        assert!(!app.composer.tasks_ready());
    }

    const OTHER: &str = "ses_unrelated";

    fn cover_view(app: &mut App, id: &str) {
        assert_eq!(app.id.as_deref(), Some(id));
        let epoch = app.epoch.clone();
        let session =
            json!({"id":id,"scope":"bound","location":{"directory":app.location.directory}});
        app.shell_sync.observe_root(id, &session);
        app.establish_snapshot(json!({
            "sourceEpoch":epoch,"session":session,"watermark":{"aggregateID":id,"seq":2},"messages":[]
        }),&epoch,id).unwrap();
        app.establish_controls(SessionControls {
            pending: Vec::new(),
            running: true,
        });
        assert!(app.can_write());
        if id == ROOT {
            agents(
                app,
                workers(),
                json!({"total":4,"active":4,"running":3,"waiting":1,"paused":0,"failed":0}),
            );
        }
    }

    #[track_caller]
    fn automatic_read(app: &mut App) -> u64 {
        let now = Instant::now() + Duration::from_secs(3);
        let (view, generation) = app
            .due_shells(now)
            .expect("missing family refresh after switch");
        assert_eq!(Some(view.as_str()), app.id.as_deref());
        assert!(app.due_shells(now + Duration::from_secs(3)).is_none());
        generation
    }

    #[track_caller]
    fn verify_one_shell(app: &mut App, generation: u64) {
        let child = command("sh_lint", "ses_bins", WORK[5], "running");
        app.settle_shells(generation, Ok(vec![child].into()), Instant::now());
        let shown = footer(app, WIDE);
        includes(&shown, &["3 subagents", "1 shell", "1 waiting"]);
        excludes(&shown, &["1 shells", "Refreshing", "Stale", "2 shells"]);
        assert!(!Roster::counts(app).stale);
        assert!(
            app.due_shells(Instant::now() + Duration::from_secs(3))
                .is_none()
        );
        counter(app, "1 shell", WIDE);
        let list = panel(app, WIDE);
        includes(&list, &["Running shells", "Active 5", WORK[5]]);
        excludes(&list, &[WORK[4], "Last known state", "foreigncheck"]);
        let current = entry(app, "sh_lint");
        assert_eq!(current.target.owner, "ses_bins");
        assert_eq!(app.task_blocked(&current, &Control::Stop), None);
        assert!(matches!(activate(app, "Output"), Action::TeamTask(_)));
        assert!(app.task_detail(&current).is_some());
    }

    #[test]
    fn family_return_keeps_the_verified_mix_across_two_unsynced_switches() {
        let mut app = roster();
        let main = entry(&app, "sh_fmt");
        let child = entry(&app, "sh_lint");
        assert_eq!(main.target.owner, ROOT);
        assert_eq!(child.target.owner, "ses_bins");
        includes(&footer(&app, WIDE), &["2 shells"]);
        for _ in 0..2 {
            app.switch(OTHER.into());
            assert!(Roster::read(&app).entries.is_empty());
            excludes(&footer(&app, WIDE), &["3 subagents", "2 shells", "1 shell"]);
            app.switch(ROOT.into());
            assert!(!app.fresh);
            includes(
                &footer(&app, WIDE),
                &["3 subagents", "2 shells", "1 waiting", "Refreshing"],
            );
            assert_eq!(entry(&app, "sh_fmt").target, main.target);
            assert_eq!(entry(&app, "sh_lint").target, child.target);
            counter(&mut app, "2 shells", WIDE);
            let list = panel(&app, WIDE);
            includes(
                &list,
                &[
                    "Running shells",
                    "Active 6",
                    "Last known state",
                    WORK[4],
                    WORK[5],
                ],
            );
            excludes(&list, &WORK[..4]);
            local(&mut app, Key::Escape, WIDE);
        }
        cover_view(&mut app, ROOT);
        let read = automatic_read(&mut app);
        verify_one_shell(&mut app, read);
    }

    #[test]
    fn family_return_snapshot_and_agents_do_not_confirm_the_command_list() {
        let mut app = roster();
        app.switch(OTHER.into());
        app.switch(ROOT.into());
        cover_view(&mut app, ROOT);
        let read = automatic_read(&mut app);
        includes(&footer(&app, WIDE), &["2 shells", "Refreshing"]);
        assert!(Roster::read(&app).stale);
        verify_one_shell(&mut app, read);
    }

    #[test]
    fn family_return_does_not_authorize_output_or_stop_from_the_parked_list() {
        let mut app = roster();
        app.switch(OTHER.into());
        app.switch(ROOT.into());
        cover_view(&mut app, ROOT);
        let read = automatic_read(&mut app);
        for id in ["sh_fmt", "sh_lint"] {
            let row = entry(&app, id);
            for control in [Control::Output, Control::Stop] {
                assert!(
                    matches!(app.control_task(&row, control.clone()), Action::None),
                    "{control:?} dispatched for {id} before the family reply"
                );
                assert!(app.task_blocked(&row, &control).is_some());
            }
            assert_eq!(app.task_status(&row), None);
            assert_eq!(app.task_detail(&row), None);
        }
        verify_one_shell(&mut app, read);
    }

    #[test]
    fn family_return_rejects_a_late_reply_from_an_unrelated_owner() {
        let mut app = roster();
        let old = entry(&app, "sh_lint");
        app.switch(OTHER.into());
        cover_view(&mut app, OTHER);
        let foreign = automatic_read(&mut app);
        assert!(matches!(
            app.control_task(&old, Control::Output),
            Action::None
        ));
        app.switch(ROOT.into());
        cover_view(&mut app, ROOT);
        let current = automatic_read(&mut app);
        assert_ne!(current, foreign);
        let other = command("sh_foreign", OTHER, "foreigncheck", "running");
        app.settle_shells(foreign, Ok(vec![other].into()), Instant::now());
        includes(&footer(&app, WIDE), &["2 shells"]);
        assert!(
            Roster::read(&app)
                .entries
                .iter()
                .all(|row| row.target.owner != OTHER)
        );
        verify_one_shell(&mut app, current);
    }

    #[test]
    fn family_return_requires_a_new_read_even_for_the_same_family_and_epoch() {
        let mut app = roster();
        let reopen = |app: &mut App| {
            app.switch(OTHER.into());
            app.switch(ROOT.into());
            cover_view(app, ROOT);
            automatic_read(app)
        };
        let first = reopen(&mut app);
        let second = reopen(&mut app);
        assert_ne!(first, second);
        app.settle_shells(first, Ok(Vec::new().into()), Instant::now());
        includes(&footer(&app, WIDE), &["2 shells"]);
        verify_one_shell(&mut app, second);
    }

    #[test]
    fn family_return_discards_parked_work_when_the_source_epoch_changes() {
        let mut app = roster();
        app.switch(OTHER.into());
        app.bind_connection(app.location.clone(), "epoch_replacement");
        app.switch(ROOT.into());
        let visible = Roster::read(&app);
        assert_eq!(visible.running_shells, "?");
        assert_eq!(visible.running_agents, "?");
        assert!(visible.entries.is_empty());
        excludes(
            &footer(&app, WIDE),
            &["3 subagents", "2 shells", "1 waiting"],
        );
        cover_view(&mut app, ROOT);
        let read = automatic_read(&mut app);
        assert_eq!(Roster::counts(&app).running_shells, "?");
        verify_one_shell(&mut app, read);
    }

    #[test]
    fn family_return_failed_read_keeps_the_rows_blocked_until_a_paced_retry() {
        let mut app = roster();
        app.switch(OTHER.into());
        app.switch(ROOT.into());
        cover_view(&mut app, ROOT);
        let read = automatic_read(&mut app);
        let now = Instant::now();
        app.settle_shells(read, Err(std::io::ErrorKind::TimedOut.into()), now);
        includes(&footer(&app, WIDE), &["2 shells", "Stale"]);
        let child = entry(&app, "sh_lint");
        assert!(matches!(
            app.control_task(&child, Control::Stop),
            Action::None
        ));
        let retry = now + Duration::from_secs(2);
        assert_eq!(app.shell_sync.wake_at(), Some(retry));
        assert!(app.due_shells(retry - Duration::from_millis(1)).is_none());
        let (view, next) = app.due_shells(retry).unwrap();
        assert_eq!(view, ROOT);
        assert_ne!(read, next);
        verify_one_shell(&mut app, next);
    }

    fn begin_pause() -> App {
        let mut app = roster();
        local(&mut app, Key::Char('t'), WIDE);
        click(&mut app, WORK[2], WIDE);
        includes(&detail(&app), &["Taro", "Running", "Pause"]);
        assert!(matches!(activate(&mut app, "Pause"), Action::TeamTask(_)));
        let target = entry(&app, "ses_hull");
        assert!(app.task_status(&target).is_some());
        assert!(matches!(
            app.control_task(&target, Control::Pause),
            Action::None
        ));
        app
    }

    #[test]
    fn paused_listing_after_disconnect_allows_resume_and_confirmed_stop_once() {
        for next in [Control::Resume, Control::Stop] {
            let mut app = begin_pause();
            let old = entry(&app, "ses_hull");
            rebind(&mut app, "epoch_port");
            assert!(matches!(
                app.control_task(&old, Control::Pause),
                Action::None
            ));
            let mut updated = workers();
            updated[2]["revision"] = json!(8);
            updated[2]["state"] = json!("paused");
            agents(
                &mut app,
                updated,
                json!({"total":4,"active":4,"running":2,"waiting":1,"paused":1,"failed":0}),
            );
            shells(&mut app, commands(), shell::Coverage::Complete);
            let paused = entry(&app, "ses_hull");
            assert_eq!(paused.target, old.target);
            assert_eq!(paused.revision, Some(8));
            assert_eq!(paused.state, "Paused");
            assert!(matches!(
                app.control_task(&old, Control::Stop),
                Action::None
            ));
            assert_eq!(
                app.task_blocked(&paused, &next),
                None,
                "{next:?} stayed blocked on confirmed pause"
            );
            local(&mut app, Key::Char('t'), WIDE);
            click(&mut app, WORK[2], WIDE);
            let shown = detail(&app);
            includes(&shown, &["Taro", "Paused", "Resume", "Stop"]);
            excludes(
                &shown,
                &["Outcome unknown", "Check the outstanding request"],
            );
            let button = if next == Control::Stop {
                click(&mut app, "Stop", WIDE);
                includes(&detail(&app), &["Keep task", "Stop task"]);
                "Stop task"
            } else {
                "Resume"
            };
            assert!(
                matches!(activate(&mut app, button), Action::TeamTask(_)),
                "{next:?}"
            );
            assert!(matches!(app.control_task(&paused, next), Action::None));
            assert_eq!(
                entry(&app, "ses_hull").state,
                "Paused",
                "dispatch is not a receipt"
            );
        }
    }

    #[test]
    fn old_running_listing_after_disconnect_does_not_authorize_a_second_pause() {
        let mut app = begin_pause();
        let original = entry(&app, "ses_hull");
        rebind(&mut app, "epoch_port");
        for _ in 0..2 {
            agents(
                &mut app,
                workers(),
                json!({"total":4,"active":4,"running":3,"waiting":1,"paused":0,"failed":0}),
            );
            let same = entry(&app, "ses_hull");
            assert_eq!(same.target, original.target);
            assert_eq!(same.revision, original.revision);
            assert!(same.running);
            assert!(app.task_blocked(&same, &Control::Pause).is_some());
            assert!(matches!(
                app.control_task(&same, Control::Pause),
                Action::None
            ));
        }
        local(&mut app, Key::Char('t'), WIDE);
        click(&mut app, WORK[2], WIDE);
        includes(&detail(&app), &["Taro", "Running"]);
        click(&mut app, "Pause", WIDE);
        let other = entry(&app, "ses_bins");
        assert!(matches!(
            app.control_task(&other, Control::Pause),
            Action::TeamTask(_)
        ));
    }

    #[test]
    fn a_new_source_epoch_does_not_inherit_an_uncertain_command_for_the_same_ids() {
        let mut app = begin_pause();
        let old = entry(&app, "ses_hull");
        rebind(&mut app, "epoch_replacement");
        assert!(matches!(
            app.control_task(&old, Control::Pause),
            Action::None
        ));
        agents(
            &mut app,
            workers(),
            json!({"total":4,"active":4,"running":3,"waiting":1,"paused":0,"failed":0}),
        );
        shells(&mut app, commands(), shell::Coverage::Complete);
        let current = entry(&app, "ses_hull");
        assert_eq!(current.target, old.target);
        assert_eq!(current.revision, old.revision);
        assert_eq!(app.task_status(&current), None);
        assert!(matches!(
            app.control_task(&current, Control::Pause),
            Action::TeamTask(_)
        ));
        assert!(matches!(
            app.control_task(&current, Control::Pause),
            Action::None
        ));
    }

    fn failures(app: &mut App) {
        agents(
            app,
            vec![task("hull", "Taro", WORK[2], "failed")],
            json!({"total":1,"active":0,"running":0,"waiting":0,"paused":0,"failed":1}),
        );
        let mut shell = command("sh_fmt", ROOT, WORK[4], "exited");
        shell.info["exit"] = json!(7);
        shell.info["time"]["completed"] = json!(64_000);
        shells(app, vec![shell], shell::Coverage::Complete);
    }

    fn retry_once(id: &str, label: &str, sibling: &str) {
        let mut app = start();
        failures(&mut app);
        let failed = entry(&app, id);
        assert_eq!(failed.state, "Failed");
        local(&mut app, Key::Char('t'), WIDE);
        local(&mut app, Key::Right, WIDE);
        click(&mut app, label, WIDE);
        includes(&detail(&app), &[label, "Failed", "Try again"]);
        let (col, row) = locate(&app, "Try again", WIDE);
        assert!(matches!(
            activate(&mut app, "Try again"),
            Action::TeamTask(_)
        ));
        assert!(app.task_status(&failed).is_some());
        tap(&mut app, (col, row), WIDE);
        assert!(matches!(
            app.control_task(&failed, Control::Retry),
            Action::None
        ));
        assert_eq!(entry(&app, id).state, "Failed");
        assert_eq!(app.task_status(&entry(&app, sibling)), None);
        rebind(&mut app, "epoch_port");
        failures(&mut app);
        let unchanged = entry(&app, id);
        assert_eq!(unchanged.target, failed.target);
        assert!(matches!(
            app.control_task(&unchanged, Control::Retry),
            Action::None
        ));
        let other = entry(&app, sibling);
        assert!(matches!(
            app.control_task(&other, Control::Retry),
            Action::TeamTask(_)
        ));
    }

    #[test]
    fn agent_retry_is_not_duplicated_while_pending_or_after_lost_reply() {
        retry_once("ses_hull", WORK[2], "sh_fmt");
    }

    #[test]
    fn shell_retry_is_not_duplicated_while_pending_or_after_lost_reply() {
        retry_once("sh_fmt", WORK[4], "ses_hull");
    }

    #[test]
    fn off_page_summary_survives_a_page_with_only_finished_agents() {
        let mut app = start();
        let summary = json!({"total":14,"active":10,"running":5,"waiting":2,"paused":1,"failed":2});
        let mut first = vec![
            task("gate", "Lumi", WORK[3], "waiting"),
            task("hold", "Paz", "Hold course", "paused"),
            task("wind", "Mira", "Await wind", "waiting"),
            task("start", "Sun", "Plot track", "starting"),
        ];
        first.extend((0..5).map(|n| {
            task(
                &format!("worker{n}"),
                "Nila",
                &format!("Plot {n}"),
                "running",
            )
        }));
        first.push(task("watch", "Rei", "Watch chart", "supervising"));
        agents(&mut app, first, summary.clone());
        let mut jobs = commands();
        let mut error = command("sh_stale", ROOT, "lintfail", "exited");
        error.info["exit"] = json!(7);
        jobs.push(error);
        shells(&mut app, jobs, shell::Coverage::Complete);
        let counts = ["5 subagents", "2 shells", "2 waiting", "1 paused"];
        includes(&footer(&app, WIDE), &counts);
        counter(&mut app, "5", WIDE);
        includes(
            &panel(&app, WIDE),
            &[
                "Active 12",
                "Finished 5",
                "Running agents",
                "Plot 0",
                "Older agents",
            ],
        );
        let Action::Composer(composer::Op::Tasks {
            parent,
            cursor,
            top,
            generation,
        }) = activate(&mut app, "Older agents")
        else {
            panic!("Older agents did not request the next page")
        };
        assert_eq!(parent, ROOT);
        assert_eq!(cursor.as_deref(), Some("older"));
        assert!(!top);
        let older = json!({"data":[
            task("a","Uma","Run aground","failed"),task("b","Flo","Sunk","failed"),
            task("c","Jo","Docked","completed"),task("d","Rhys","Returned","cancelled")
        ],"cursor":{"previous":"newer"},"summary":summary});
        composer::apply(
            &mut app,
            composer::Outcome::Tasks(parent, top, generation, Ok((older, Default::default()))),
        );
        let other = panel(&app, WIDE);
        includes(
            &other,
            &[
                "Active 12",
                "Finished 5",
                "No matches on this page",
                "Newer agents",
            ],
        );
        excludes(&other, &["Plot 0", "Run aground", "No active work"]);
        local(&mut app, Key::Right, WIDE);
        includes(
            &panel(&app, WIDE),
            &["Run aground", "Sunk", "Docked", "Returned", "lintfail"],
        );
        local(&mut app, Key::Escape, WIDE);
        includes(&footer(&app, WIDE), &counts);
        local(&mut app, Key::Char('r'), WIDE);
        let rail = rows(&app, WIDE).join("\n");
        includes(&rail, &["5 running", "3 failed", "Newer subagents"]);
        excludes(
            &rail,
            &["Run aground", "Sunk", "Docked", "Returned", "lintfail"],
        );
        assert!(composer::due(&mut app).is_none());
    }

    #[test]
    fn off_page_failure_refreshes_totals_once_without_changing_the_visible_page() {
        let mut app = start();
        let pinned = (0..10)
            .map(|index| {
                let mut row = task(
                    &format!("pin{index}"),
                    "Rio",
                    &format!("Filed {index}"),
                    "completed",
                );
                row["pinnedAt"] = json!(61_000 + index);
                row
            })
            .collect::<Vec<_>>();
        agents(
            &mut app,
            pinned.clone(),
            json!({"total":14,"active":3,"running":2,"waiting":1,"paused":0,"failed":1}),
        );
        shells(&mut app, vec![], shell::Coverage::Complete);
        let before = ["2 subagents", "0 shells", "1 waiting"];
        includes(&footer(&app, WIDE), &before);
        let notice = |owner: &str| {
            super::super::normalize_index_notice(
                &json!({
                    "kind":"INDEX_NOTICE_TASK", "event_type":"session.task.updated.1",
                    "session_id":"ses_offscreen","parent_id":owner,"root_session_id":owner,
                    "detail":"failed","durable_seq":18
                }),
                "epoch_port",
            )
        };
        app.project_event(&notice("ses_neighbor"));
        assert!(composer::due(&mut app).is_none());
        for _ in 0..2 {
            app.project_event(&notice(ROOT));
        }
        let Some(composer::Op::Tasks {
            parent,
            top,
            cursor,
            generation,
        }) = composer::due(&mut app)
        else {
            panic!("a changed off-page run still needs an authoritative summary")
        };
        assert_eq!(parent, ROOT);
        assert!(top && cursor.is_none());
        assert!(composer::due(&mut app).is_none());
        let refreshed = json!({"data":pinned,"summary":{"total":14,"active":2,"running":1,"waiting":1,"paused":0,"failed":2},"cursor":{"next":"older"}});
        composer::apply(
            &mut app,
            composer::Outcome::Tasks(parent, top, generation, Ok((refreshed, Default::default()))),
        );
        let after = footer(&app, WIDE);
        includes(&after, &["1 subagent", "0 shells", "1 waiting"]);
        excludes(&after, &["2 subagents", "0 subagents"]);
        local(&mut app, Key::Char('t'), WIDE);
        let active = panel(&app, WIDE);
        includes(
            &active,
            &[
                "Active 2",
                "Finished 12",
                "No matches on this page",
                "Older agents",
            ],
        );
        excludes(&active, &["Filed 0", "No active work"]);
        local(&mut app, Key::Escape, WIDE);
        local(&mut app, Key::Char('r'), WIDE);
        let open = rows(&app, WIDE).join("\n");
        includes(&open, &["1 running", "2 failed", "Older subagents"]);
        excludes(&open, &["Filed 0", "No active work"]);
        assert!(composer::due(&mut app).is_none());
    }

    #[test]
    fn footer_sweep_76_to_82_keeps_priority_one_labels_intact() {
        let mut app = roster();
        app.switch(OTHER.into());
        app.switch(ROOT.into());
        cover_view(&mut app, ROOT);
        let read = automatic_read(&mut app);
        app.settle_shells(
            read,
            Err(std::io::ErrorKind::TimedOut.into()),
            Instant::now(),
        );
        app.autonomy["effective"]["execution"] = json!("full_access");
        app.repair_notice = Some("Repair Session, not kept".into());
        for width in 72..=82 {
            let (lines, _) = crate::atelier::footer(
                &app,
                (width, 24),
                Some(crate::meeting::CONSENT_PENDING.into()),
            );
            let row = usize::from(lines.len() >= 2);
            let line = &lines[row].text;
            assert!(
                terminal::cell_width(line) <= width,
                "width {width} overflowed: {line:?}"
            );
            includes(
                line,
                &[
                    "Full Access",
                    "Stale",
                    "Repair Session, not kept",
                    crate::meeting::CONSENT_PENDING,
                ],
            );
            excludes(line, &["Repair Session, not k…", "Waiting for local c…"]);
        }
    }
}
