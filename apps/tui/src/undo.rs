use crate::{
    actions, chrome,
    session::{App, Modal},
    style::{Attribute, Color, ContentStyle},
    terminal::{self, Frame, Key, Line},
    wire,
};
use serde_json::{Value, json};
use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
};
use ycoding_client::{Client, Location, Scope};

static SERIAL: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Op {
    pub serial: u64,
    pub directory: String,
    pub workspace: Option<String>,
}

pub(crate) async fn perform(client: &Client, op: Op) -> (u64, io::Result<Value>) {
    let result = wire::read(
        client,
        "vcs.diff",
        Scope::Location(Location {
            directory: op.directory,
            workspace_id: op.workspace,
        }),
        json!({"query":{"mode":"working"}}),
    )
    .await;
    (op.serial, result)
}

#[derive(Debug)]
enum Phase {
    Reading,
    Review,
    Checking,
    Changed,
    Unavailable(String),
}

#[derive(Debug)]
pub(crate) struct State {
    session: String,
    staged: Option<String>,
    epoch: String,
    message: String,
    text: String,
    turn: Option<usize>,
    files: Vec<String>,
    tree: Value,
    serial: u64,
    scroll: usize,
    phase: Phase,
    unchecked: Option<String>,
}

pub(crate) fn prompt<'a>(app: &App, message: &'a Value) -> Option<(&'a str, &'a str)> {
    if message["type"] != "user"
        || wire::field(message, "sessionID").is_some_and(|id| Some(id) != app.id.as_deref())
    {
        return None;
    }
    Some((wire::field(message, "id")?, wire::field(message, "text")?))
}

pub(crate) fn target<'a>(app: &'a App, id: &str) -> Option<&'a str> {
    app.transcript.before_staged().iter().find_map(|row| {
        let (message, text) = prompt(app, row)?;
        (message == id).then_some(text)
    })
}

fn affected(app: &App, message: &str) -> Vec<String> {
    let mut files = Vec::new();
    for file in app
        .transcript
        .newest()
        .iter()
        .skip_while(|item| item["id"] != message)
        .filter(|item| item["type"] == "assistant")
        .flat_map(|item| item["snapshot"]["files"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
    {
        if !files.iter().any(|item| item == file) {
            files.push(file.to_owned());
        }
    }
    files
}

fn refusal(app: &App, message: &str) -> Option<String> {
    let replies = app
        .transcript
        .newest()
        .iter()
        .skip_while(|item| item["id"] != message)
        .filter(|item| item["type"] == "assistant");
    replies
        .filter(|item| {
            item["content"].as_array().is_some_and(|parts| {
                parts.iter().any(|part| {
                    matches!(
                        part["name"].as_str(),
                        Some("edit" | "write" | "patch" | "apply_patch" | "shell")
                    )
                })
            })
        })
        .find_map(|item| item["snapshot"]["unavailable"].as_str())
        .map(ycoding_client::wording::undo_unavailable)
}

fn turn(app: &App, message: &str) -> Option<usize> {
    if app.transcript.before.is_some() || app.transcript.away() {
        return None;
    }
    app.transcript
        .messages
        .iter()
        .filter(|item| item["type"] == "user")
        .position(|item| item["id"] == message)
        .map(|at| at + 1)
}

fn read(app: &App, state: &mut State) -> Op {
    state.serial = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
    Op {
        serial: state.serial,
        directory: app.session_directory().to_owned(),
        workspace: app.location.workspace_id.clone(),
    }
}

pub(crate) fn open(app: &mut App, message: String, text: String) -> actions::Next {
    let Some(session) = app.id.clone() else {
        return actions::Next::None;
    };
    if target(app, &message) != Some(text.as_str()) || app.transcript.running {
        app.status(
            "This turn is not available to undo. Review the current conversation.",
            true,
        );
        return actions::Next::None;
    }
    let files = affected(app, &message);
    let mut state = State {
        session,
        staged: app.transcript.staged_message().map(str::to_owned),
        epoch: app.backend_epoch().to_owned(),
        turn: turn(app, &message),
        phase: Phase::Reading,
        files,
        message,
        text,
        tree: Value::Null,
        serial: 0,
        scroll: 0,
        unchecked: None,
    };
    let next = match refusal(app, &state.message).filter(|_| state.files.is_empty()) {
        Some(reason) => {
            state.phase = Phase::Unavailable(reason);
            actions::Next::None
        }
        None => actions::Next::Review(read(app, &mut state)),
    };
    app.modal = Modal::Undo(Box::new(state));
    next
}

pub(crate) fn captures(key: &Key) -> bool {
    match key {
        Key::CtrlCPress | Key::Ctrl('c') => false,
        Key::Click { .. } | Key::Wheel { .. } | Key::Paste(_) => true,
        key => key.stroke().is_some(),
    }
}

impl State {
    fn current(&self, app: &App) -> bool {
        self.epoch == app.backend_epoch()
            && !app.transcript.running
            && self.staged.as_deref() == app.transcript.staged_message()
            && target(app, &self.message) == Some(self.text.as_str())
            && affected(app, &self.message) == self.files
    }

    fn stage(self) -> actions::Op {
        actions::Op::Undo(self.message, self.text, self.staged.unwrap_or_default())
    }
}

pub(crate) fn key(app: &mut App, key: Key) -> actions::Next {
    let mut state = match std::mem::take(&mut app.modal) {
        Modal::Undo(state) => state,
        other => {
            app.modal = other;
            return actions::Next::None;
        }
    };
    if app.id.as_deref() != Some(&state.session) {
        return actions::Next::None;
    }
    let mut next = actions::Next::None;
    match key {
        Key::Escape => return actions::Next::None,
        Key::Up => state.scroll = state.scroll.saturating_sub(1),
        Key::Down => state.scroll = (state.scroll + 1).min(state.files.len().saturating_sub(1)),
        Key::Enter if matches!(state.phase, Phase::Review) => {
            if state.unchecked.is_none() {
                state.phase = Phase::Checking;
                next = actions::Next::Review(read(app, &mut state));
            } else if state.current(app) {
                return actions::Next::Act(state.stage());
            } else {
                state.phase = Phase::Changed;
            }
        }
        Key::Char('r') if matches!(state.phase, Phase::Changed) || state.unchecked.is_some() => {
            let (message, text) = (state.message.clone(), state.text.clone());
            return open(app, message, text);
        }
        _ => {}
    }
    app.modal = Modal::Undo(state);
    next
}

pub(crate) fn settle(app: &mut App, serial: u64, result: io::Result<Value>) -> Option<actions::Op> {
    let mut state = match std::mem::take(&mut app.modal) {
        Modal::Undo(state) => state,
        other => {
            app.modal = other;
            return None;
        }
    };
    if app.id.as_deref() != Some(&state.session) {
        return None;
    }
    let checking = matches!(state.phase, Phase::Checking);
    if state.serial == serial && (checking || matches!(state.phase, Phase::Reading)) {
        if !state.current(app) {
            state.phase = Phase::Changed;
            app.modal = Modal::Undo(state);
            return None;
        }
        let result = if state.files.is_empty() {
            Ok(Value::Null)
        } else {
            result
        };
        match result {
            Err(error) => {
                state.unchecked = Some(error.to_string());
                state.phase = Phase::Review;
            }
            Ok(tree) if !checking => {
                state.tree = tree["data"].clone();
                state.phase = Phase::Review;
            }
            Ok(tree) => {
                if tree["data"] == state.tree {
                    return Some(state.stage());
                }
                state.phase = Phase::Changed;
            }
        }
    }
    app.modal = Modal::Undo(state);
    None
}

pub(crate) fn notice(app: &App) -> Option<String> {
    wire::field(&app.transcript.info["revert"], "messageID")?;
    let files = app.transcript.info["revert"]["files"]
        .as_array()
        .map_or(0, Vec::len);
    let key = app.keymap.display("messages_redo");
    let redo = if key.is_empty() {
        "/redo".to_owned()
    } else {
        format!("{key} or /redo")
    };
    let skipped = app.transcript.info["revert"]["skipped"]
        .as_array()
        .map_or(0, Vec::len);
    let kept = if skipped == 0 {
        String::new()
    } else {
        format!(" · {skipped} not restored")
    };
    Some(format!(
        "Revert staged · {files} {}{kept} · {redo} · next prompt keeps it",
        if files == 1 { "file" } else { "files" }
    ))
}

fn style(foreground: Color, background: Color, bold: bool) -> ContentStyle {
    let mut style = ContentStyle {
        foreground_color: Some(foreground),
        background_color: Some(background),
        ..ContentStyle::default()
    };
    if bold {
        style.attributes.set(Attribute::Bold);
    }
    style
}

fn row(text: &str, ink: Color, background: Color, width: usize) -> Line {
    let text = terminal::trim_cells(&terminal::safe(text), width.saturating_sub(4));
    chrome::line(
        vec![(style(ink, background, false), format!("  {text}"))],
        width,
        background,
    )
}

pub(crate) fn frame(state: &State, (width, height): (usize, usize)) -> Frame {
    let background = chrome::BACKGROUND;
    let mut lines: Vec<Line> = (0..height).map(|_| chrome::empty(width)).collect();
    if height < 8 || width < 20 {
        if let Some(first) = lines.first_mut() {
            *first = row("Esc cancel", chrome::SUBDUED, chrome::BAND, width);
        }
        return Frame {
            width,
            lines,
            cursor: None,
        };
    }
    lines[0] = row("Undo changes?", chrome::TEXT, chrome::BAND, width);
    let target = state.turn.map_or_else(
        || "your earlier prompt".to_owned(),
        |turn| format!("turn {turn}"),
    );
    let prompt = state.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (message, ink, footer) = match &state.phase {
        Phase::Reading => (
            "Checking the files…".to_owned(),
            chrome::SUBDUED,
            "Esc cancel",
        ),
        Phase::Review if state.files.is_empty() => (
            "No files change. The conversation goes back to before this message.".to_owned(),
            chrome::TEXT,
            "Enter undo · Esc cancel",
        ),
        Phase::Review => match &state.unchecked {
            Some(error) => (
                format!(
                    "Could not check for edits since the turn: {error}. Undo keeps edited files."
                ),
                chrome::ERROR,
                "Enter undo changes · r check again · Esc cancel",
            ),
            None => (
                format!("These files return to their versions before {target}:"),
                chrome::TEXT,
                "Enter undo changes · Esc cancel",
            ),
        },
        Phase::Checking => (
            "Checking the files again…".to_owned(),
            chrome::SUBDUED,
            "Esc cancel",
        ),
        Phase::Changed => (
            "Files changed since this preview. Nothing was restored.".to_owned(),
            chrome::ERROR,
            "r review again · Esc back",
        ),
        Phase::Unavailable(reason) => (reason.clone(), chrome::ERROR, "Esc back"),
    };
    lines[2] = row(&format!("“{prompt}”"), chrome::SUBDUED, background, width);
    let wrapped = terminal::wrap(&terminal::safe(&message), width.saturating_sub(4));
    let mut at = 4;
    for part in wrapped.iter().take(height - 6) {
        lines[at] = row(part, ink, background, width);
        at += 1;
    }
    if matches!(state.phase, Phase::Review | Phase::Checking) && !state.files.is_empty() {
        at += 1;
        let room = (height - 2).saturating_sub(at);
        let first = state.scroll.min(state.files.len().saturating_sub(room));
        for file in state.files.iter().skip(first).take(room) {
            lines[at] = row(file, chrome::TEXT, background, width);
            at += 1;
        }
        let count = state.files.len();
        lines[height - 2] = row(
            &format!("{count} {}", if count == 1 { "file" } else { "files" }),
            chrome::SUBDUED,
            background,
            width,
        );
    }
    lines[height - 1] = row(footer, chrome::SUBDUED, chrome::BAND, width);
    Frame {
        width,
        lines,
        cursor: None,
    }
}

#[cfg(test)]
mod tests {
    use super::Op;
    use crate::{
        actions,
        launch::Selection,
        session::{App, Modal},
        terminal::Key,
    };
    use serde_json::{Value, json};
    use std::io;
    use ycoding_client::Location;

    const SIZES: [(usize, usize); 2] = [(80, 24), (140, 42)];

    fn app() -> App {
        let mut app = App::new(
            Location {
                directory: "/work/app".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_undo".into()),
        );
        app.online = true;
        app.transcript.info = json!({"id":"ses_undo","location":{"directory":"/work/app"}});
        app.transcript.messages = vec![
            json!({"id":"msg_1","type":"user","text":"Say hello"}),
            json!({"id":"msg_2","type":"assistant","content":[]}),
            json!({"id":"msg_3","type":"user","text":"Extend the changelog"}),
            json!({"id":"msg_4","type":"assistant","content":[],
                "snapshot":{"start":"a","end":"b","files":["CHANGELOG.md","docs/notes.md"]}}),
        ];
        app
    }

    fn press(app: &mut App, key: Key) -> (Option<Op>, Option<actions::Op>) {
        app.undo_key(key, SIZES[0])
    }

    fn undo(app: &mut App) -> Option<Op> {
        press(app, Key::Ctrl('x'));
        press(app, Key::Char('u')).0
    }

    fn diff(patch: &str) -> io::Result<Value> {
        Ok(json!({"data":[{"file":"CHANGELOG.md","patch":patch}]}))
    }

    fn settle(app: &mut App, op: &Option<Op>, result: io::Result<Value>) -> Option<actions::Op> {
        super::settle(app, op.as_ref().expect("a read").serial, result)
    }

    fn shown(app: &App, size: (usize, usize)) -> String {
        crate::view::frame(app, size)
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn both(app: &App, expected: &[&str]) {
        for size in SIZES {
            let text = shown(app, size);
            for needle in expected {
                assert!(text.contains(needle), "{needle} at {size:?}\n{text}");
            }
        }
    }

    #[test]
    fn undo_previews_the_files_and_turn_and_escape_restores_nothing() {
        let mut app = app();
        app.draft.insert("keep this draft");
        let read = undo(&mut app);
        both(&app, &["Undo changes?", "Checking the files…"]);
        assert_eq!(press(&mut app, Key::Enter), (None, None));
        assert_eq!(settle(&mut app, &read, diff("one")), None);
        both(
            &app,
            &[
                "Extend the changelog",
                "before turn 2",
                "CHANGELOG.md",
                "docs/notes.md",
                "Enter undo changes · Esc cancel",
            ],
        );
        assert_eq!(press(&mut app, Key::Escape), (None, None));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.draft.text(), "keep this draft");
        assert_eq!(settle(&mut app, &read, diff("one")), None);
    }

    #[test]
    fn staged_boundary_cannot_change_after_the_undo_review() {
        let mut app = app();
        let read = undo(&mut app);
        assert_eq!(settle(&mut app, &read, diff("one")), None);
        let again = press(&mut app, Key::Enter).0;
        app.transcript.info["revert"] = json!({"messageID":"msg_1"});
        assert_eq!(settle(&mut app, &again, diff("one")), None);
        both(&app, &["Nothing was restored"]);
        assert_eq!(press(&mut app, Key::Enter), (None, None));
    }

    #[test]
    fn a_confirmed_undo_checks_again_and_stages_the_reviewed_boundary() {
        let mut app = app();
        let read = undo(&mut app);
        settle(&mut app, &read, diff("one"));
        let (again, stage) = press(&mut app, Key::Enter);
        assert_eq!(stage, None);
        assert_eq!(press(&mut app, Key::Enter), (None, None));
        let stage = settle(&mut app, &again, diff("one")).expect("a stage");
        assert_eq!(
            stage,
            actions::Op::Undo("msg_3".into(), "Extend the changelog".into(), String::new())
        );
        let call = actions::request("ses_undo", &stage, Default::default());
        assert_eq!(call.operation, "session.revert.stage");
        assert_eq!(
            call.request["payload"],
            json!({"messageID":"msg_3","staged":""})
        );
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn files_that_change_between_preview_and_confirm_are_not_restored() {
        let mut app = app();
        let read = undo(&mut app);
        settle(&mut app, &read, diff("one"));
        let again = press(&mut app, Key::Enter).0;
        assert_eq!(settle(&mut app, &again, diff("edited by hand")), None);
        both(
            &app,
            &["Files changed since this preview. Nothing was restored."],
        );
        assert_eq!(press(&mut app, Key::Enter), (None, None));
        let read = press(&mut app, Key::Char('r')).0;
        settle(&mut app, &read, diff("edited by hand"));
        both(&app, &["Enter undo changes"]);
    }

    #[test]
    fn a_turn_without_file_changes_still_takes_the_conversation_back() {
        let mut app = app();
        app.transcript.messages.truncate(2);
        let read = undo(&mut app);
        settle(&mut app, &read, Err(io::Error::other("not a repository")));
        both(
            &app,
            &[
                "No files change. The conversation goes back to before this message.",
                "Say hello",
                "Enter undo · Esc cancel",
            ],
        );
        let again = press(&mut app, Key::Enter).0;
        let stage =
            settle(&mut app, &again, Err(io::Error::other("not a repository"))).expect("a stage");
        assert_eq!(
            stage,
            actions::Op::Undo("msg_1".into(), "Say hello".into(), String::new())
        );
        actions::settle(&mut app, "ses_undo", stage, Ok(json!({"data":{}})));
        assert_eq!(app.draft.text(), "Say hello");
    }

    #[test]
    fn an_unreadable_working_tree_still_undoes_and_nothing_to_undo_restores_nothing() {
        let mut app = app();
        let read = undo(&mut app);
        settle(&mut app, &read, Err(io::Error::other("offline")));
        both(
            &app,
            &[
                "Could not check for edits since the turn: offline.",
                "CHANGELOG.md",
                "Enter undo changes · r check again",
            ],
        );
        let (read, stage) = press(&mut app, Key::Enter);
        assert_eq!(read, None);
        assert_eq!(
            stage.expect("a stage"),
            actions::Op::Undo("msg_3".into(), "Extend the changelog".into(), String::new())
        );

        let mut app = self::app();
        app.transcript.messages.clear();
        assert_eq!(undo(&mut app), None);
        assert!(matches!(app.modal, Modal::None));
        both(&app, &["Nothing to undo"]);
    }

    #[test]
    fn the_board_shows_the_message_that_is_steering_the_running_turn() {
        let mut app = app();
        app.transcript.pending = vec![json!({
            "id":"msg_9","type":"user","delivery":"steer","data":{"text":"also run the tests"}
        })];
        app.sheets.view = crate::sheet::View::Board;
        app.sheets.classic = true;
        app.transcript.running = true;
        assert!(shown(&app, (140, 42)).contains("Steering the running turn · also run the tests"));
        app.transcript.pending.clear();
        assert!(!shown(&app, (140, 42)).contains("Steering the running turn"));
    }

    #[test]
    fn a_held_message_is_never_called_steering_while_nothing_runs() {
        let mut app = app();
        app.transcript.pending = vec![json!({
            "id":"msg_9","type":"user","delivery":"steer","data":{"text":"also run the tests"}
        })];
        app.sheets.view = crate::sheet::View::Board;
        app.sheets.classic = true;
        app.transcript.running = false;
        assert!(shown(&app, (140, 42)).contains("Waiting to be sent · also run the tests"));
        app.transcript.event(
            "ses_undo",
            "epoch_a",
            &json!({"type":"session.status","sourceEpoch":"epoch_a","created":10,
                "data":{"sessionID":"ses_undo","status":{"type":"retry","attempt":0,"message":"Waiting","next":1}}}),
        );
        assert!(shown(&app, (140, 42)).contains("Waiting: the disk is full · also run the tests"));
    }

    #[test]
    fn a_pending_shell_notice_never_shows_as_the_steering_message() {
        let notice = json!({
            "id":"msg_10","type":"synthetic","delivery":"steer",
            "data":{"text":"<shell id=\"shell_1\" state=\"cancelled\">"}
        });
        let mut app = app();
        app.sheets.view = crate::sheet::View::Board;
        app.sheets.classic = true;
        app.transcript.running = true;
        app.transcript.pending = vec![
            json!({
                "id":"msg_9","type":"user","delivery":"steer",
                "data":{"text":"also run the tests"}
            }),
            notice.clone(),
        ];
        assert!(shown(&app, (140, 42)).contains("Steering the running turn · also run the tests"));
        app.transcript.pending = vec![notice];
        assert!(!shown(&app, (140, 42)).contains("Steering the running turn"));
    }

    #[test]
    fn a_staged_revert_stays_on_screen_until_it_is_cleared_or_committed() {
        let mut app = app();
        app.transcript.info["revert"] =
            json!({"messageID":"msg_3","files":[{"file":"CHANGELOG.md"}]});
        both(
            &app,
            &["Revert staged · 1 file ·", "/redo", "next prompt keeps it"],
        );
        app.sheets.view = crate::sheet::View::Board;
        app.sheets.classic = true;
        assert!(shown(&app, (140, 42)).contains("Revert staged · 1 file ·"));
        app.transcript.info["revert"] = Value::Null;
        for size in SIZES {
            assert!(!shown(&app, size).contains("Revert staged"));
        }
    }
}
