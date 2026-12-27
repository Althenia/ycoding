use super::*;

fn app() -> App {
    let location = Location {
        directory: "/srv/app".into(),
        workspace_id: None,
    };
    let mut app = App::new(location, Selection::Exact("ses_root".into()));
    app.online = true;
    app
}

fn screen(app: &App, size: (usize, usize)) -> String {
    crate::testing::grid(&view::frame(app, size))
        .rows()
        .join("\n")
}

fn shell(id: &str, status: &str, command: &str) -> shell::Shell {
    shell::Shell {
        id: id.into(),
        owner: "ses_root".into(),
        session: "Release plan".into(),
        label: "Main chat".into(),
        location: Some(Location {
            directory: "/srv/app".into(),
            workspace_id: None,
        }),
        info: json!({
            "status": status,
            "command": command,
            "cwd": "/Users/someone/.ycoding/data/tasks/a-long-folder/workspace",
            "time": {"started": 1},
        }),
    }
}

#[test]
fn a_shell_list_row_keeps_the_end_of_its_folder_at_every_width() {
    let mut app = app();
    app.shells = vec![shell("sh_1", "running", "echo watcher-ready; sleep 900")];
    app.modal = Modal::Shells(0);
    for width in [80, 100, 140, 200] {
        let shown = screen(&app, (width, 30));
        assert!(shown.contains("workspace"), "{width}:\n{shown}");
        assert!(shown.contains("running"), "{width}:\n{shown}");
    }
}

#[test]
fn the_shell_list_filters_by_state_and_stops_only_on_a_second_x() {
    let mut app = app();
    app.shells = vec![
        shell("sh_1", "running", "sleep 900"),
        shell("sh_2", "exited", "true-command"),
    ];
    app.modal = Modal::Shells(0);
    let size = (100, 30);
    app.edit(Key::Char('f'), size);
    let shown = screen(&app, size);
    assert!(
        shown.contains("Shells · running") && !shown.contains("true-command"),
        "{shown}"
    );
    app.edit(Key::Char('f'), size);
    let shown = screen(&app, size);
    assert!(
        shown.contains("Shells · ended") && !shown.contains("sleep 900"),
        "{shown}"
    );
    app.edit(Key::Char('f'), size);
    assert!(matches!(app.edit(Key::Char('x'), size), Action::None));
    assert!(screen(&app, size).contains("x again stops sleep 900"));
    assert!(matches!(
        app.edit(Key::Char('x'), size),
        Action::Drafting(crate::drafting::Op::KillShell { id, .. }) if id == "sh_1"
    ));
    app.edit(Key::Down, size);
    assert!(matches!(app.edit(Key::Char('x'), size), Action::None));
    assert!(matches!(
        app.edit(Key::Char('x'), size),
        Action::Composer(crate::composer::Op::ShellRecord { shell, restore: false, .. }) if shell == "sh_2"
    ));
}

#[test]
fn an_ended_command_page_shows_project_and_machine_and_removes_on_a_second_x() {
    let mut app = app();
    app.modal = Modal::ShellOutput {
        shell: shell("sh_2", "exited", "true-command"),
        text: String::new(),
        ansi: shell::EscapeState::default(),
        cursor: 0,
        back: 0,
    };
    let size = (140, 42);
    let shown = screen(&app, size);
    for expected in ["Project", "Machine", "This machine", "x remove"] {
        assert!(shown.contains(expected), "{expected}:\n{shown}");
    }
    assert!(matches!(app.edit(Key::Char('x'), size), Action::None));
    assert!(matches!(
        app.edit(Key::Char('x'), size),
        Action::Composer(crate::composer::Op::ShellRecord { restore: false, .. })
    ));
    assert!(matches!(app.modal, Modal::Shells(0)));
}

#[test]
fn context_breakdown_paints_the_whole_terminal_width() {
    let mut app = app();
    app.modal = Modal::Context(crate::context_page::Page::default());
    for size in [(60, 30), (80, 24), (140, 42)] {
        let frame = view::frame(&app, size);
        assert_eq!(frame.width, size.0);
    }
}

#[test]
fn prose_wraps_between_words() {
    let lines = terminal::wrap_words("a profile in ycoding.json.", 16);
    assert_eq!(lines, ["a profile in", "ycoding.json."]);
    assert_eq!(terminal::wrap_words("abcdefgh", 3), ["abc", "def", "gh"]);
}

#[test]
fn a_count_of_one_is_singular() {
    assert_eq!(crate::sheet_view::plural(1, "step"), "1 step");
    assert_eq!(crate::sheet_view::plural(0, "agent"), "0 agents");
    assert_eq!(crate::sheet_view::noun("1+", "shell"), "1+ shells");
}

#[test]
fn a_narrow_decision_history_keeps_the_whole_date() {
    let mut state = crate::decision_history::HistoryState::default();
    state.settle(Ok(
        json!({"data": {"rootSessionID": "ses_root", "decisions": [{
            "sessionID": "ses_a",
            "created": 1_766_300_400_000u64,
            "requestID": "grq_1",
            "reply": "once",
            "decidedBy": "decision-model",
            "ruleIDs": ["shell-substitution-and-redirection"],
        }]}}),
    ));
    for width in [60, 90, 140, 200] {
        let shown = crate::decision_history::panel(&state, 0, (width, 30))
            .panel
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(shown.contains("2025-12-21"), "{width}:\n{shown}");
    }
}

#[test]
fn a_reply_that_only_draws_a_model_names_it_after_its_heading() {
    let reply = "Bicycle assembly:\n```ycoding-ui\n{\"v\":2,\"op\":\"create\",\"id\":\"bike\",\"kind\":\"assembly\",\"title\":\"Bicycle\",\"fallback\":\"Bicycle\",\"scene\":{\"units\":\"cm\",\"parts\":[{\"id\":\"frame\",\"label\":\"Frame\",\"shape\":{\"type\":\"box\",\"size\":[1,1,1]},\"position\":[0,0,0],\"explode\":[0,0,0]}]},\"views\":[{\"id\":\"scene\",\"type\":\"scene\",\"selected\":\"frame\"}]}\n```\n";
    assert_eq!(
        crate::answer::headline(reply),
        Some(Some("Bicycle assembly: ◇ Bicycle".to_owned()))
    );
}

#[test]
fn a_pending_request_keeps_the_age_its_event_was_sent_with() {
    let mut app = app();
    app.id = Some("ses_root".into());
    let item = json!({"id":"per_1","sessionID":"ses_root","rootSessionID":"ses_root","action":"shell","resources":["echo"]});
    app.apply_decision_event(&json!({"type":"permission.asked","created":1_000,"data":item}));
    assert_eq!(app.decisions[0].created(), Some(1_000));
    app.modal = Modal::Decisions(0);
    let shown = screen(&app, (100, 30));
    assert!(
        shown.contains("asked ") && !shown.contains("Not reported"),
        "{shown}"
    );
}

#[test]
fn context_breakdown_stands_beside_the_conversation_when_wide_and_alone_when_narrow() {
    let mut app = app();
    app.modal = Modal::Context(crate::context_page::Page::default());
    let column = |size: (usize, usize)| {
        screen(&app, size)
            .lines()
            .find_map(|line| {
                line.find("Context breakdown")
                    .map(|at| line[..at].chars().count())
            })
            .expect("heading")
    };
    assert!(column((140, 42)) >= 90);
    assert!(column((100, 40)) < 10);
    assert!(
        screen(&app, (140, 42))
            .lines()
            .nth(1)
            .is_some_and(|line| line.contains("Coding"))
    );
}

#[test]
fn the_runtime_monitor_is_a_popup_over_the_session() {
    let mut app = app();
    crate::services::open_monitor(&mut app);
    let shown = screen(&app, (140, 42));
    assert!(shown.contains("Runtime monitor"), "{shown}");
    assert!(
        !shown
            .lines()
            .next()
            .is_some_and(|line| line.contains("System")),
        "{shown}"
    );
}

fn waiting_question(app: &mut App) {
    app.fresh = true;
    app.transcript.info = json!({"id":"ses_root","title":"Release plan","location":{"directory":app.location.directory}});
    let request = decision::Pending::parse(
        decision::Kind::Question,
        "ses_root",
        &json!({"id":"qst_one","sessionID":"ses_root","questions":[{"question":"Which channel?","options":[{"label":"stable"}]}],
            "assessment":{"mode":"manual","sourceSessionID":"ses_root","fields":[{"key":"0","status":"not_assessed","reason":"Manual answers require your decision; no model assessment."}]}}),
    )
    .expect("question");
    app.establish_decisions(decision::Kind::Question, vec![request]);
    app.dock_live_decision();
    app.decision_page = true;
}

#[test]
fn a_waiting_request_names_its_session_and_shows_no_raw_state() {
    let mut app = app();
    waiting_question(&mut app);
    let shown = screen(&app, (140, 42));
    assert!(shown.contains("Release plan"), "{shown}");
    assert!(
        shown.contains("Answers manual · Manual answers require your decision"),
        "{shown}"
    );
    assert!(!shown.contains("ses_root"), "{shown}");
    assert!(!shown.contains("not_assessed"), "{shown}");
}

#[test]
fn a_cut_dialog_line_shows_that_it_is_cut() {
    let folder = "/srv/".to_owned() + &"long-folder-name/".repeat(12);
    let panel = crate::dialog::scrap::State::open(folder, "").frame((100, 30));
    let shown = crate::testing::grid(&panel).rows().join("\n");
    assert!(shown.contains("long-folder-name"), "{shown}");
    assert!(shown.contains('…'), "{shown}");
    assert!(!shown.contains(&"long-folder-name/".repeat(12)), "{shown}");
}
