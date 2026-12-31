use super::*;
use crate::testing::{encode, localize};

const DIRECTORY: &str = "/tmp/ycoding/palette-keyboard";
const SESSION: &str = "ses_palette_keyboard";

fn oracle_app(selection: Selection) -> App {
    let mut app = App::new(
        Location {
            directory: DIRECTORY.into(),
            workspace_id: None,
        },
        selection,
    );
    app.online = true;
    app.fresh = true;
    app.branch = Some("main".into());
    app.agents = vec![json!({"id":"build","name":"Build","mode":"primary","hidden":false})];
    app.models = vec![json!({
        "providerID":"test","id":"test-model","name":"Test Model","enabled":true,"variants":[]
    })];
    app.catalog.settle(true, None);
    app
}

fn screen(app: &App, size: (usize, usize)) -> String {
    let mut frame = view::frame(app, size);
    localize(&mut frame);
    encode(&frame, (0, 0, size.0, size.1))
}

fn typed(app: &mut App, text: &str, size: (usize, usize)) {
    if text.starts_with('/') && !app.sheets.composing {
        assert!(matches!(app.edit(Key::Char('i'), size), Action::None));
    }
    for c in text.chars() {
        app.edit(Key::Char(c), size);
    }
}

#[test]
fn landing_autocomplete_matches_the_visible_composer_edges() {
    autocomplete_edges(|| oracle_app(Selection::Home));
}

#[test]
fn session_autocomplete_matches_the_visible_composer_edges() {
    use crate::sheet::View;
    for view in [View::Focus, View::Board, View::Timeline] {
        autocomplete_edges(|| {
            let mut app = oracle_app(Selection::Exact(SESSION.into()));
            app.switch_view(view);
            if view != View::Focus {
                app.edit(Key::Char('i'), (110, 50));
            }
            app
        });
    }
}

fn autocomplete_edges(app: impl Fn() -> App) {
    for size in [(80, 24), (110, 50), (133, 40), (211, 51)] {
        for trigger in ["/ss", "@", "#", "$"] {
            let mut app = app();
            typed(&mut app, trigger, size);
            let frame = view::frame(&app, size);
            let grid = crate::testing::grid(&frame);
            let (col, caret) = frame.cursor.expect("typing focuses the visible editor");
            let card = grid.row(usize::from(caret));
            let center = usize::from(col);
            let sheet = crate::testing::rgb(crate::chrome::SHEET);
            assert_eq!(card[center].bg, sheet, "{size:?} {trigger}");
            let left = card[..center]
                .iter()
                .rposition(|cell| cell.bg != sheet)
                .map_or(0, |at| at + 1);
            let right = center
                + card[center..]
                    .iter()
                    .take_while(|cell| cell.bg == sheet)
                    .count()
                - 1;
            assert_eq!(card[left].symbol(), "▌", "{size:?} {trigger}");
            let mut count = 0;
            for row in 0..usize::from(caret) {
                let cells = grid.row(row);
                if let Some(start) = cells.iter().position(|cell| cell.symbol() == "┃") {
                    assert_eq!(start, left, "{size:?} {trigger} row {row}");
                    assert_eq!(cells[right].symbol(), "┃", "{size:?} {trigger} row {row}");
                    count += 1;
                }
            }
            assert!(count > 0, "{size:?} {trigger}");
        }
    }
}

#[test]
fn landing_top_bar_and_footer_hints_frame_the_slash_popup() {
    for size in [(110, 50), (80, 24), (140, 40)] {
        let mut app = oracle_app(Selection::Home);
        typed(&mut app, "/", size);
        let frame = view::frame(&app, size);
        let top = &frame.lines[1].text;
        assert!(
            top.trim_start().starts_with("▚▞  YCoding"),
            "{size:?}: {top}"
        );
        assert!(top.contains("Sessions ›"), "{size:?}: {top}");
        assert!(
            !frame
                .lines
                .iter()
                .any(|line| line.text.contains("WORKSPACE"))
        );
        let finder = if size.0 < 110 {
            "F2  Menu"
        } else {
            "F2  All screens"
        };
        assert!(top.trim_end().ends_with(finder), "{size:?}: {top}");
        assert!(!frame.lines[0].text.contains("Connecting"));
        let footer = &frame.lines[size.1 - 3].text;
        assert!(
            footer.contains("Approval: Always Ask")
                && footer.contains("Sandboxed")
                && footer.trim_end().ends_with("F1 Keys"),
            "{size:?}: {footer}"
        );
        assert!(frame.lines[size.1 - 2..].iter().all(|line| line.blank()));
        let (x, y) = frame.cursor.expect("slash input is focused");
        let input = &frame.lines[usize::from(y)];
        assert!(input.text.contains("❯  /") && input.text.trim_end().ends_with('↵'));
        assert_eq!(terminal::cells(input, size.0)[usize::from(x) - 1].1, "/");
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("COMMANDS")),
            "{size:?}"
        );
        assert!(matches!(app.edit(Key::Escape, size), Action::None));
        assert!(app.slash.is_none() && app.receipt.is_none());
        assert_eq!(app.draft.text(), "/");
    }
}

#[test]
fn landing_autonomy_footers_match_the_bun_oracle() {
    let mut failures = Vec::new();
    for (name, size, command) in [
        ("landing-auto-110x50", (110, 50), "/auto"),
        ("landing-auto-140x40", (140, 40), "/auto"),
    ] {
        let mut app = oracle_app(Selection::Home);
        typed(&mut app, command, size);
        app.edit(Key::Enter, size);
        assert!(matches!(app.modal, Modal::None), "{name}");
        failures.extend(crate::testing::shell::check(name, &screen(&app, size)));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn landing_prompt_without_a_model_warns_and_keeps_the_draft() {
    let size = (110, 50);
    let mut app = oracle_app(Selection::Home);
    app.models.clear();
    typed(&mut app, "hello", size);
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert_eq!(app.draft.text(), "hello");
    assert!(app.receipt.is_none());
    let name = "landing-model-warning-110x50";
    let failure = crate::testing::shell::check(name, &screen(&app, size));
    assert!(failure.is_none(), "{}", failure.unwrap_or_default());
}

#[test]
fn landing_prompt_waits_for_the_catalog_and_creates_with_the_default_agent_and_model() {
    let size = (110, 50);
    let mut app = oracle_app(Selection::Home);
    app.catalog = crate::target::Catalog::default();
    typed(&mut app, "hello", size);
    assert!(matches!(
        app.edit(Key::Enter, size),
        Action::Create(Some(_))
    ));
    assert!(app.draft.text().is_empty());
    assert!(app.actions.toast.is_none());
    assert!(app.has_unsent_submissions());
    assert!(matches!(
        app.prepare_retry_head(Instant::now()),
        OutboxDispatch::None
    ));
    app.catalog
        .settle(true, Some(json!({"providerID":"test","id":"test-model"})));
    assert!(matches!(
        app.prepare_retry_head(Instant::now()),
        OutboxDispatch::CreateSession
    ));
    assert_eq!(
        crate::target::agent(&app).and_then(|agent| wire::field(agent, "id")),
        Some("build")
    );
    assert_eq!(
        crate::target::model(&app),
        Some(json!({"providerID":"test","id":"test-model"}))
    );
    let frame = view::frame(&app, size);
    assert!(frame.lines.iter().any(|line| line.text.contains("hello")));
}

#[test]
fn session_prompt_with_an_unavailable_model_is_not_sent() {
    let size = (110, 50);
    let mut app = oracle_app(Selection::Exact(SESSION.into()));
    app.transcript.info =
        json!({"id":SESSION,"agent":"build","model":{"providerID":"gone","id":"retired"}});
    assert!(matches!(app.edit(Key::Char('i'), size), Action::None));
    assert!(view::frame(&app, size).cursor.is_some());
    typed(&mut app, "hello", size);
    assert!(matches!(app.modal, Modal::None));
    assert_eq!(app.draft.text(), "hello");
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert_eq!(app.draft.text(), "hello");
    assert!(app.receipt.is_none() && !app.has_unsent_submissions());
    assert!(
        app.actions
            .toast
            .as_ref()
            .unwrap()
            .message
            .starts_with("The selected model or effort is unavailable")
    );
    app.transcript.info["model"] = json!({"providerID":"test","id":"test-model"});
    assert!(matches!(app.edit(Key::Enter, size), Action::Send(_)));
}

#[compio::test]
async fn meeting_private_composer_reconciles_a_lost_wake_without_replay_or_cross_session_send() {
    use crate::meeting;

    const PRIVATE: &str = "ses_meeting_private";
    const TEXT: &str = "Review the private design";
    const SIZE: (usize, usize) = (110, 50);

    let room = |phase: &str, revision: u64| {
        json!({"meeting_id":"meet_fixture","session_id":PRIVATE,"phase":phase,"revision":revision,
            "mode":"when-addressed","muted":false,"speaking":false,"dropped_audio_ms":0,
            "speaking_enabled":false, "capture_state":"flowing", "source":"meet-tab", "include_mic":false})
    };
    let sync = |app: &mut App, session: &str, seq: u64, messages: Value| {
        let epoch = app.epoch.clone();
        app.establish_snapshot(
            json!({"sourceEpoch":epoch,"watermark":{"aggregateID":session,"seq":seq},
                "session":{"id":session,"agent":"build","location":{"directory":DIRECTORY},
                    "model":{"providerID":"test","id":"test-model"}},"messages":messages}),
            &epoch,
            session,
        )
        .unwrap();
        app.establish_controls(SessionControls {
            pending: Vec::new(),
            running: false,
        });
    };

    timeout(Duration::from_secs(10), async {
        let (client, mut peer) = crate::testing::peer().await;
        let mut app = oracle_app(Selection::Exact(SESSION.into()));
        app.bind_connection(app.location.clone(), client.source_epoch());
        typed(&mut app, "other session draft", SIZE);
        app.run(Command::Meetings);
        let job = meeting::due(&mut app, Instant::now()).unwrap();
        let (outcome, (name, body)) = futures_util::join!(
            job.perform(&client),
            peer.answer(json!({"enabled":true,"configured":true,"default_provider":"openai","default_profile":"work-openai"}))
        );
        assert_eq!(name, "meeting.capabilities");
        assert_eq!(body, json!({"include_voice_routes":true,"query":{}}));
        assert!(meeting::apply(&mut app, outcome).is_none());
        let job = meeting::due(&mut app, Instant::now()).unwrap();
        let (outcome, (name, body)) = futures_util::join!(
            job.perform(&client),
            peer.answer(json!({"phase":"idle","mode":"when-addressed","muted":false,"speaking_enabled":false,"speaking":false,"dropped_audio_ms":0,"revision":0}))
        );
        assert_eq!(name, "meeting.snapshot");
        assert_eq!(body, json!({"include_transcript_channels":true,"query":{}}));
        assert!(meeting::apply(&mut app, outcome).is_none());
        app.edit(Key::Enter, SIZE);
        let job = meeting::due(&mut app, Instant::now()).unwrap();
        let (outcome, (name, body)) =
            futures_util::join!(job.perform(&client), peer.answer(room("listening", 2)));
        assert_eq!(name, "meeting.start");
        assert_eq!(body, json!({"query":{},"request_id":body["request_id"],"capture_source":"meet-tab","include_mic":false}));
        let selected = meeting::apply(&mut app, outcome);
        assert_eq!(selected.as_deref(), Some(PRIVATE));
        app.open_session(selected.unwrap(), true);
        let dispatch = Instant::now();
        sync(&mut app, PRIVATE, 3, json!([]));
        assert_eq!(
            meeting::chat_label(&app).as_deref(),
            Some("Private · /meetings · Audio flowing")
        );
        assert!(app.draft.text().is_empty());
        typed(&mut app, TEXT, SIZE);
        assert!(matches!(app.edit(Key::Enter, SIZE), Action::Send(_)));
        assert!(meeting::due(&mut app, dispatch).is_none());
        let id = app.receipt.as_ref().unwrap().id.clone();
        assert!(id.starts_with("msg_"));
        let OutboxDispatch::AdmitHead(session) = app.prepare_retry_head(Instant::now()) else {
            panic!("expected private prompt admission");
        };
        assert_eq!(session, PRIVATE);
        let mut jobs = JoinSet::new();
        admit_head(&mut app, &mut jobs, &client, 1, session).unwrap();
        let mut admitted = json!({"id":id,"sessionID":PRIVATE,"type":"user","delivery":"steer",
            "admittedSeq":4,"timeCreated":10});
        let (name, body) = peer.answer(json!({"data":admitted})).await;
        assert_eq!(name, "session.prompt");
        assert_eq!(
            body,
            json!({"params":{"sessionID":PRIVATE},
            "payload":{"id":id,"text":TEXT,"delivery":"steer","resume":false}})
        );
        let Reply::Write(1, Mutation::Admitted, None, result) =
            jobs.join_next().await.unwrap().unwrap()
        else {
            panic!("missing admission receipt");
        };
        app.busy = None;
        assert!(app.settle_prompt(false, result));
        admitted["data"] = json!({"text":TEXT});
        app.establish_controls(SessionControls {
            pending: vec![admitted],
            running: false,
        });
        let OutboxDispatch::Wake(wake) = app.prepare_retry_head(Instant::now()) else {
            panic!("expected a single wake for the admitted prompt");
        };
        assert_eq!(wake.scope, Scope::Session(PRIVATE.into()));
        write(&mut jobs, &client, 1, Mutation::Woken, wake);
        let (name, wake) = peer.ignore().await;
        assert_eq!(name, "session.prompt");
        assert_eq!(
            wake,
            json!({"params":{"sessionID":PRIVATE},
            "payload":{"id":id,"text":TEXT,"delivery":"steer","resume":true}})
        );
        assert!(meeting::due(&mut app, dispatch).is_none());
        client.shutdown().await.unwrap();
        drop(peer);
        let Reply::Write(1, Mutation::Woken, None, result) =
            jobs.join_next().await.unwrap().unwrap()
        else {
            panic!("missing wake disposition");
        };
        assert!(matches!(result, Err(Settlement::Unknown)));
        app.busy = None;
        assert!(app.settle_prompt(true, result));
        app.disconnected("Connection lost");
        assert_eq!(app.receipt.as_ref().unwrap().state, SendState::Uncertain);
        let later = Instant::now() + SEND_RETRY_MAX;
        assert!(matches!(
            app.prepare_retry_head(later),
            OutboxDispatch::None
        ));

        let (client, mut peer) = crate::testing::peer().await;
        app.bind_connection(app.location.clone(), client.source_epoch());
        app.online = true;
        app.switch(SESSION.into());
        sync(&mut app, SESSION, 2, json!([]));
        assert_eq!(app.draft.text(), "other session draft");
        assert!(!app.has_local_submissions());
        assert!(matches!(
            app.prepare_retry_head(later),
            OutboxDispatch::None
        ));
        assert!(meeting::due(&mut app, later).is_none());
        app.switch(PRIVATE.into());
        assert_eq!(app.receipt.as_ref().unwrap().id, id);
        assert!(matches!(
            app.prepare_retry_head(later),
            OutboxDispatch::None
        ));
        let job = meeting::due(&mut app, later).unwrap();
        let (outcome, (name, body)) =
            futures_util::join!(job.perform(&client), peer.answer(room("listening", 3)));
        assert_eq!(name, "meeting.snapshot");
        assert_eq!(
            body,
            json!({"include_transcript_channels":true,"query":{},"meeting_id":"meet_fixture"})
        );
        assert!(meeting::apply(&mut app, outcome).is_none());
        sync(
            &mut app,
            PRIVATE,
            6,
            json!([{"id":id,"type":"user","text":TEXT,
            "time":{"created":10,"consumed":11}}]),
        );
        assert_eq!(app.transcript.messages.len(), 1);
        assert_eq!(app.transcript.messages[0]["id"], id);
        assert!(!app.has_local_submissions());
        assert!(matches!(
            app.prepare_retry_head(later),
            OutboxDispatch::None
        ));
        assert!(meeting::due(&mut app, dispatch).is_none());
        assert!(jobs.is_empty());
        client.shutdown().await.unwrap();
    })
    .await
    .expect("Meeting composer dispatch stalled");
}

fn listed(app: &mut App) {
    app.remote_runtime = true;
    app.services.backend = Some("V".into());
    // Match the historical fixture clock for both relative dates and activity frames.
    let now = 1_800_000_000_000;
    app.transcript.clock = Some(now);
    app.presentation_time = Some(now);
    let minute = 60_000;
    app.list = [
        (SESSION, "Palette keyboard", 5 * minute),
        ("ses_list_review", "Review the rail layout", 180 * minute),
        ("ses_list_yesterday", "Port the usage dashboard", 25 * 60 * minute),
        (
            "ses_list_old",
            "Investigate flaky shell output test",
            4 * 24 * 60 * minute,
        ),
    ]
    .into_iter()
    .map(|(id, title, age)| {
        json!({"id":id,"title":title,"location":{"directory":DIRECTORY},"time":{"updated":now - age - 1000}})
    })
    .collect();
}

fn opened(listing: impl Fn(&mut App), size: (usize, usize)) -> App {
    let mut app = oracle_app(Selection::Home);
    listing(&mut app);
    app.edit(Key::Ctrl('x'), size);
    assert!(matches!(app.edit(Key::Char('l'), size), Action::List));
    app
}

#[test]
fn switch_session_dialog_actions_match_the_bun_oracle() {
    let size = (110, 50);
    let mut failures = Vec::new();
    for (name, key) in [
        ("sessions-dialog-delete-110x50", Key::Ctrl('d')),
        ("sessions-dialog-archive-110x50", Key::Ctrl('a')),
        ("sessions-dialog-rename-110x50", Key::Ctrl('r')),
    ] {
        let mut app = opened(listed, size);
        app.edit(Key::Down, size);
        assert!(matches!(app.edit(key, size), Action::None), "{name}");
        failures.extend(crate::testing::shell::check(name, &screen(&app, size)));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn switch_session_dialog_actions_call_the_runtime_and_settle() {
    let size = (110, 50);
    let review = || "ses_list_review".to_owned();
    let mut app = opened(listed, size);
    app.edit(Key::Down, size);
    app.edit(Key::Ctrl('d'), size);
    assert!(
        matches!(app.edit(Key::Ctrl('d'), size), Action::Manage(crate::switcher::Op::Delete(id)) if id == review())
    );
    assert!(crate::switcher::apply(
        &mut app,
        crate::switcher::Outcome::Changed(
            crate::switcher::Op::Delete(review()),
            Err("gone".into())
        )
    ));
    assert!(
        app.actions
            .toast
            .as_ref()
            .is_some_and(|toast| toast.message == "Failed to delete session: gone")
    );
    app.edit(Key::Ctrl('d'), size);
    app.edit(Key::Up, size);
    let frame = view::frame(&app, size);
    assert!(
        !frame
            .lines
            .iter()
            .any(|line| line.text.contains("again to confirm"))
    );
    app.edit(Key::Down, size);
    assert!(
        matches!(app.edit(Key::Ctrl('f'), size), Action::Manage(crate::switcher::Op::Pin(id)) if id == review())
    );
    app.edit(Key::Ctrl('a'), size);
    app.edit(Key::Left, size);
    assert!(matches!(app.edit(Key::Enter, size), Action::None));
    assert!(matches!(app.modal, Modal::Sessions(_)));
    app.edit(Key::Ctrl('a'), size);
    assert!(matches!(app.edit(Key::Escape, size), Action::None));
    assert!(matches!(app.modal, Modal::Sessions(_)));
    app.edit(Key::Ctrl('a'), size);
    assert!(
        matches!(app.edit(Key::Enter, size), Action::Manage(crate::switcher::Op::Archive(id)) if id == review())
    );
    assert!(crate::switcher::apply(
        &mut app,
        crate::switcher::Outcome::Changed(crate::switcher::Op::Archive(review()), Ok(()))
    ));
    app.list[1]["time"]["archived"] = json!(1);
    app.edit(Key::Tab, size);
    let frame = view::frame(&app, size);
    assert!(frame.lines.iter().any(|line| {
        line.text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("Review the rail layout Archived · 3 hr ago")
    }));
    assert!(
        matches!(app.edit(Key::Ctrl('a'), size), Action::Manage(crate::switcher::Op::Unarchive(id)) if id == review())
    );
    app.edit(Key::Ctrl('r'), size);
    typed(&mut app, " now", size);
    assert!(matches!(
        app.edit(Key::Enter, size),
        Action::Manage(crate::switcher::Op::Rename(id, title)) if id == review() && title == "Review the rail layout now"
    ));
    assert!(crate::switcher::apply(
        &mut app,
        crate::switcher::Outcome::Changed(
            crate::switcher::Op::Rename(review(), "x".into()),
            Ok(())
        )
    ));
    assert!(app.actions.prompt.is_none());
    assert!(matches!(app.modal, Modal::None));
}

#[test]
fn switch_session_dialog_groups_match_the_bun_oracle() {
    let size = (110, 50);
    let mut app = opened(
        |app| {
            listed(app);
            app.list[2]["time"]["pinned"] = json!(10);
        },
        size,
    );
    crate::switcher::apply(
        &mut app,
        crate::switcher::Outcome::Activity(crate::switcher::Activity {
            waiting: Some(["ses_list_review".to_owned()].into()),
            running: Some(["ses_list_old".to_owned()].into()),
            ..Default::default()
        }),
    );
    let name = "sessions-dialog-groups-110x50";
    let actual = screen(&app, size);
    let failure = crate::testing::shell::check(name, &actual);
    assert!(failure.is_none(), "{}", failure.unwrap_or_default());
    assert!(matches!(
        app.edit(Key::Enter, size),
        Action::Switch(id) if id == "ses_list_yesterday"
    ));
}

#[test]
fn switch_session_search_uses_server_results() {
    let size = (110, 50);
    let mut app = opened(listed, size);
    let search = |app: &mut App| {
        let at = crate::switcher::search_at(app).expect("scheduled lookup");
        crate::switcher::take_search(app, at).expect("one lookup")
    };
    for c in "flaky".chars() {
        assert!(matches!(app.edit(Key::Char(c), size), Action::None));
    }
    let crate::switcher::Op::Search { query, serial } = search(&mut app) else {
        panic!("expected a Session search");
    };
    assert_eq!(query, "flaky");
    let found = json!({"id":"ses_far","title":"Older flaky run","location":{"directory":DIRECTORY},"time":{"updated":epoch_millis()}});
    crate::switcher::apply(
        &mut app,
        crate::switcher::Outcome::Searched {
            query,
            serial,
            result: Ok(vec![found]),
        },
    );
    let frame = view::frame(&app, size);
    assert!(
        frame
            .lines
            .iter()
            .any(|line| line.text.contains("Older flaky run"))
    );
    assert!(matches!(app.edit(Key::Enter, size), Action::Switch(id) if id == "ses_far"));
    assert!(matches!(app.edit(Key::Char('x'), size), Action::None));
    let crate::switcher::Op::Search {
        query,
        serial: latest,
    } = search(&mut app)
    else {
        panic!("expected the changed Session search");
    };
    crate::switcher::apply(
        &mut app,
        crate::switcher::Outcome::Searched {
            query: query.clone(),
            serial: latest,
            result: Err("offline".into()),
        },
    );
    crate::switcher::apply(
        &mut app,
        crate::switcher::Outcome::Searched {
            query: "flaky".into(),
            serial,
            result: Ok(vec![]),
        },
    );
    let frame = view::frame(&app, size);
    assert!(frame.lines.iter().any(|line| {
        line.text
            .contains("Could not search sessions. Change the search to try again.")
    }));
}

fn assert_page_heading(frame: &crate::terminal::Frame, size: (usize, usize), title: &str) {
    assert!(
        frame.lines[1].text.contains("▚▞ / Connect integration"),
        "{}",
        frame.lines[1].text
    );
    let (row, heading) = frame
        .lines
        .iter()
        .enumerate()
        .skip(4)
        .find(|(_, line)| line.text.contains(title))
        .expect("dialog heading is visible");
    assert!((4..size.1 - 4).contains(&row));
    let cells = crate::terminal::cells(heading, size.0);
    let left = cells
        .iter()
        .position(|cell| cell.0.background_color == Some(crate::dialog::PANEL))
        .unwrap();
    assert_eq!(left, 2);
    assert!(heading.text.find(title).unwrap() > left);
}

#[test]
fn landing_prompt_without_an_agent_opens_the_integration_dialog() {
    let size = (110, 50);
    let mut app = oracle_app(Selection::Home);
    app.agents.clear();
    typed(&mut app, "hello", size);
    assert!(matches!(app.edit(Key::Enter, size), Action::Integrations));
    assert_eq!(app.draft.text(), "hello");
    let openai = json!({"id":"openai","name":"OpenAI","methods":[{"type":"key"}],"connections":[]});
    assert!(
        app.integrations(Ok(json!({"data":[{"id":"x","connections":[{"id":"c"}]}]})))
            .is_none()
    );
    assert!(matches!(app.modal, Modal::None));
    assert!(
        app.integrations(Ok(json!({"data":[openai.clone()]})))
            .is_some()
    );
    crate::services::settle(
        &mut app,
        crate::services::Response::Connect(crate::connect::Response::Loaded(Ok((
            vec![openai],
            vec!["openai".into()],
        )))),
    );
    let frame = view::frame(&app, size);
    assert_page_heading(&frame, size, "Provider registry");
    assert!(frame.lines.iter().any(|line| line.text.contains("OpenAI")));
    assert_eq!(app.draft.text(), "hello");
}

#[test]
fn switch_session_dialog_matches_the_bun_oracle() {
    let size = (110, 50);
    let mut failures = Vec::new();
    for (name, selection) in [
        ("sessions-dialog-110x50", Selection::Exact(SESSION.into())),
        ("sessions-dialog-home-110x50", Selection::Home),
        ("sessions-dialog-empty-110x50", Selection::Home),
    ] {
        let mut app = oracle_app(selection);
        if app.id.is_some() {
            app.transcript.info = json!({
                "id":SESSION,"title":"Palette keyboard","agent":"build",
                "model":{"providerID":"test","id":"test-model"}
            });
            app.autonomy = json!({
                "mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual",
                "effective":{"permissions":"manual","guardrails":"manual","answers":"manual","inherited":{},"deferred":false,"guardrailsEnabled":true}
            });
        }
        if !name.contains("empty") {
            listed(&mut app);
        }
        app.edit(Key::Ctrl('x'), size);
        assert!(matches!(app.edit(Key::Char('l'), size), Action::List));
        failures.extend(crate::testing::shell::check(name, &screen(&app, size)));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn switch_session_dialog_filters_and_opens_the_chosen_session() {
    let size = (110, 50);
    let mut app = oracle_app(Selection::Exact(SESSION.into()));
    listed(&mut app);
    app.edit(Key::Ctrl('x'), size);
    app.edit(Key::Char('l'), size);
    let Modal::Sessions(select) = &app.modal else {
        panic!("expected the session dialog");
    };
    assert_eq!(select.selected, 0);
    typed(&mut app, "usage", size);
    let frame = view::frame(&app, size);
    assert!(frame.lines.iter().any(|line| {
        line.text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("Port the usage dashboard yesterday")
    }));
    assert!(
        !frame
            .lines
            .iter()
            .any(|line| line.text.contains("Review the rail layout"))
    );
    assert!(matches!(app.edit(Key::Enter, size), Action::Switch(id) if id == "ses_list_yesterday"));
    app.modal = Modal::None;
    app.edit(Key::Ctrl('x'), size);
    app.edit(Key::Char('l'), size);
    let row = view::frame(&app, size)
        .lines
        .iter()
        .position(|line| line.text.contains("Review the rail layout"))
        .unwrap();
    assert!(
        matches!(app.edit(Key::Click { row, col: 20 }, size), Action::Switch(id) if id == "ses_list_review")
    );
}

#[test]
fn landing_header_keeps_failed_operation_notices_visible() {
    let mut app = oracle_app(Selection::Home);
    app.status("Session creation is uncertain", true);
    let frame = view::frame(&app, (110, 50));
    assert!(
        frame.lines[1]
            .text
            .contains("Session creation is uncertain")
            && frame.lines[1].text.contains("YCoding")
            && frame.lines[0].blank()
    );
    app.status("Model selected for next prompt", false);
    let frame = view::frame(&app, (110, 50));
    assert!(frame.lines[1].text.contains("▚▞  YCoding"));
    assert!(
        !frame
            .lines
            .iter()
            .any(|line| line.text.contains("Session creation is uncertain"))
    );
    assert!(view::top_status(&app, 0).label.is_empty());
    assert!(!frame.lines[1].text.contains("ready"));
}
