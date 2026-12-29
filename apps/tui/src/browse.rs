use crate::{
    actions::{Variant, toast},
    history::Clip,
    palette::Command,
    session::{App, Modal},
    terminal::Key,
    transcript::Anchor,
    wire::field,
};
use serde_json::Value;

#[derive(Default)]
pub(crate) struct State {
    failed: bool,
    owner: Option<Owner>,
    focus: Option<(Owner, char, Option<u64>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Owner {
    pub session: String,
    pub project: String,
}

pub(crate) enum Next {
    None,
    Older,
    Clip(Clip),
    Projects,
}

pub(crate) fn run(app: &mut App, command: Command) -> Next {
    match command {
        Command::CopyLast => copy_last(app),
        Command::LoadOlder | Command::RetryHistory if app.transcript.before.is_some() => {
            app.browse.failed = false;
            Next::Older
        }
        Command::ProjectMembers | Command::ProjectSettings => {
            let Some(owner) = current(app).cloned() else {
                return Next::None;
            };
            let view = if command == Command::ProjectMembers {
                'm'
            } else {
                's'
            };
            project_view(app, owner, view, None);
            Next::Projects
        }
        _ => Next::None,
    }
}

pub(crate) fn moved(app: &mut App, command: Command, size: (usize, usize)) -> Next {
    let rows = crate::view::chat_rows(app, size).max(1);
    let step = match command {
        Command::LineUp | Command::LineDown => 1,
        Command::HalfPageUp | Command::HalfPageDown => (rows / 4).max(1),
        Command::NextMessage => return step(app, size, true, false),
        Command::PreviousMessage => return step(app, size, false, false),
        Command::NextUser => return step(app, size, true, true),
        Command::PreviousUser => return step(app, size, false, true),
        _ => return Next::None,
    };
    let back = matches!(command, Command::LineUp | Command::HalfPageUp);
    if crate::view::scroll(app, size, back, Some(step)) && app.transcript.before.is_some() {
        return Next::Older;
    }
    Next::None
}

fn step(app: &mut App, size: (usize, usize), forward: bool, users: bool) -> Next {
    let (starts, top) = crate::view::message_starts(app, size);
    let candidates = starts
        .into_iter()
        .filter_map(|(id, start)| {
            let message = app
                .transcript
                .messages
                .iter()
                .find(|message| field(message, "id") == Some(id.as_str()))?;
            let kind = field(message, "type")?;
            let text = |value: &Value| value.as_str().is_some_and(|text| !text.trim().is_empty());
            let eligible = match kind {
                "user" => text(&message["text"]),
                "assistant" if !users => message["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|part| part["type"] == "text" && text(&part["text"])),
                _ => false,
            };
            eligible.then(|| (id, start + 1, usize::from(kind == "user")))
        })
        .collect::<Vec<_>>();
    let current = app
        .navigation
        .aligned
        .as_ref()
        .and_then(|id| candidates.iter().position(|(item, ..)| item == id));
    let target = match current {
        Some(at) if forward => candidates.get(at + 1),
        Some(at) => at.checked_sub(1).and_then(|at| candidates.get(at)),
        None if forward => candidates.iter().find(|(_, y, _)| *y > top),
        None => candidates.iter().rev().find(|(_, y, _)| *y < top),
    };
    let Some((id, _, line)) = target.cloned() else {
        return if !forward && app.transcript.before.is_some() {
            Next::Older
        } else {
            Next::None
        };
    };
    align(app, id, line);
    Next::None
}

pub(crate) fn align(app: &mut App, id: String, line: usize) {
    app.transcript.anchor = Some(Anchor {
        id: id.clone(),
        line,
    });
    app.navigation.aligned = Some(id);
}

fn copy_last(app: &mut App) -> Next {
    let Some(message) = app.transcript.before_staged().iter().rev().find(|message| {
        message["type"] == "assistant"
            && field(message, "sessionID").is_none_or(|id| Some(id) == app.id.as_deref())
    }) else {
        if app.transcript.older_than_newest() {
            crate::actions::request_history(app, Command::CopyLast);
            return Next::Older;
        }
        toast(
            app,
            Variant::Error,
            None,
            "No assistant messages found",
            5000,
        );
        return Next::None;
    };
    let texts = message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .map(|part| part["text"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    if texts.is_empty() {
        toast(
            app,
            Variant::Error,
            None,
            "No text parts found in last assistant message",
            5000,
        );
        return Next::None;
    }
    let text = texts.join("\n").trim().to_owned();
    if text.is_empty() {
        toast(
            app,
            Variant::Error,
            None,
            "No text content found in last assistant message",
            5000,
        );
        return Next::None;
    }
    Next::Clip(Clip {
        text,
        success: Some("Message copied to clipboard!"),
        failure: "Failed to copy to clipboard",
    })
}

pub(crate) fn failed(app: &App) -> bool {
    app.browse.failed
}

pub(crate) fn paged(app: &mut App, ok: bool) {
    app.browse.failed = !ok;
}

pub(crate) fn owned(app: &App) -> bool {
    current(app).is_some()
}

fn current(app: &App) -> Option<&Owner> {
    app.browse
        .owner
        .as_ref()
        .filter(|owner| app.id.as_ref() == Some(&owner.session))
}

pub(crate) fn settle_owner(app: &mut App, owner: Option<Owner>) {
    app.browse.owner = owner;
}

pub(crate) fn project_view(app: &mut App, owner: Owner, view: char, revision: Option<u64>) {
    app.browse.focus = Some((owner, view, revision));
    let mut projects =
        crate::projects::Projects::new(app.id.clone(), crate::session::epoch_millis());
    projects.home_key = app.keymap.label("projects.home", false);
    app.modal = Modal::Projects(Box::new(projects));
}

pub(crate) fn focus(app: &mut App) {
    let Some((owner, view, revision)) = app.browse.focus.take() else {
        return;
    };
    let Modal::Projects(state) = &mut app.modal else {
        return;
    };
    if app.id.as_ref() != Some(&owner.session)
        || state.current.as_ref() != Some(&owner.session)
        || state.error.is_some()
        || state.busy.is_some()
        || state.confirm.is_some()
        || state.form.editing.is_some()
    {
        return;
    }
    let Some(items) = &state.items else {
        app.browse.focus = Some((owner, view, revision));
        return;
    };
    state.view = crate::project_views::View::List;
    state.pane = None;
    let Some(index) = items.iter().position(|item| {
        item.id == owner.project
            && item.role(&owner.session).is_some()
            && revision.is_none_or(|version| version == item.revision)
    }) else {
        state.failure = Some("The Project changed. Select it again.".into());
        return;
    };
    state.select_index(index);
    if view == 'h' {
        state.open_home();
    } else {
        state.key(&Key::Char(view));
    }
}

#[cfg(test)]
pub(crate) fn sample() -> App {
    use serde_json::json;
    let mut app = App::new(
        ycoding_client::Location {
            directory: "/tmp/ycoding/palette-keyboard".into(),
            workspace_id: None,
        },
        crate::launch::Selection::Exact("ses_palette_keyboard".into()),
    );
    app.online = true;
    app.fresh = true;
    app.transcript.info = json!({
        "id": "ses_palette_keyboard",
        "title": "Palette keyboard",
        "agent": "build",
        "model": {"providerID": "test", "id": "test-model"},
    });
    app.transcript.messages = (0..6)
        .flat_map(|index| {
            let answer = (1..=4)
                .map(|line| format!("Answer {} line {line}", index + 1))
                .collect::<Vec<_>>()
                .join("\n\n");
            [
                json!({"id": format!("msg_user_{index}"), "type": "user", "text": format!("Question {}", index + 1),
                    "time": {"created": index * 10_000 + 1, "consumed": index * 10_000 + 2}}),
                json!({"id": format!("msg_assistant_{index}"), "type": "assistant", "agent": "build",
                    "model": {"providerID": "test", "id": "test-model"},
                    "content": [{"type": "text", "text": answer}], "finish": "stop",
                    "time": {"created": index * 10_000 + 2_000, "completed": index * 10_000 + 4_000}}),
            ]
        })
        .collect();
    app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
    app.agents = vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
    app.branch = Some("main".into());
    app.autonomy = json!({
        "mode": "normal", "permissions": "manual", "guardrails": "manual", "answers": "manual",
        "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual",
            "inherited": {}, "deferred": false, "guardrailsEnabled": true},
    });
    app.transcript.still = true;
    app.transcript.zone = Some(0);
    app
}

#[cfg(test)]
pub(crate) fn palette(app: &mut App, title: &str, size: (usize, usize)) {
    app.press(Key::Ctrl('x'), size);
    app.press(Key::Char('/'), size);
    for letter in title.chars() {
        app.press(Key::Char(letter), size);
    }
    app.press(Key::Enter, size);
}

#[cfg(test)]
pub(crate) fn check(name: &str, app: &App, size: (usize, usize)) -> Option<String> {
    let mut frame = crate::view::session_frame(app, size, "local", None, 0);
    crate::actions::overlay(app, &mut frame, size);
    if let Some(panel) = crate::skills::panel_for(app, size) {
        crate::dialog::overlay(&mut frame, panel);
    }
    crate::actions::present_toast(app.actions.toast.as_ref(), &mut frame, size);
    let label = format!("commands-{name}-{}x{}", size.0, size.1);
    crate::testing::compare(
        &label,
        &crate::testing::fixture(&format!("{label}.panel")),
        &crate::testing::encode(&frame, (0, 0, size.0, size.1)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn copy_last_assistant_message_matches_the_bun_oracle() {
        let size = (110, 50);
        let mut app = sample();
        let clip = match run(&mut app, Command::CopyLast) {
            Next::Clip(clip) => clip,
            _ => panic!("expected a clip"),
        };
        assert_eq!(
            clip.text,
            "Answer 6 line 1\n\nAnswer 6 line 2\n\nAnswer 6 line 3\n\nAnswer 6 line 4"
        );
        crate::history::copied(&mut app, &clip, Ok(()));
        let failure = check("copy-last", &app, size);
        assert!(failure.is_none(), "{}", failure.unwrap_or_default());
        app.transcript.info["revert"] = json!({"messageID": "msg_assistant_5"});
        let Next::Clip(clip) = run(&mut app, Command::CopyLast) else {
            panic!("expected a clip");
        };
        assert!(clip.text.starts_with("Answer 5 line 1"));
        app.transcript
            .messages
            .retain(|message| message["type"] == "user");
        assert!(matches!(run(&mut app, Command::CopyLast), Next::None));
        assert_eq!(
            app.actions
                .toast
                .as_ref()
                .map(|toast| toast.message.as_str()),
            Some("No assistant messages found")
        );
    }

    #[test]
    fn leader_o_copies_and_history_rows_follow_the_paging_state() {
        let size = (110, 50);
        let mut app = sample();
        app.press(Key::Ctrl('x'), size);
        assert_eq!(app.probe(Key::Char('o'), size), "clip");
        let titles = |app: &App| {
            crate::palette::options(app)
                .0
                .into_iter()
                .map(|option| option.title)
                .collect::<Vec<_>>()
        };
        assert!(
            !titles(&app)
                .iter()
                .any(|title| title == "Load older history")
        );
        app.transcript.before = Some("cursor".into());
        assert!(
            titles(&app)
                .iter()
                .any(|title| title == "Load older history")
        );
        assert!(!titles(&app).iter().any(|title| title == "Retry history"));
        paged(&mut app, false);
        assert!(titles(&app).iter().any(|title| title == "Retry history"));
        assert!(matches!(run(&mut app, Command::RetryHistory), Next::Older));
        assert!(!failed(&app));
    }

    #[test]
    fn message_steps_follow_bun_boundaries() {
        let size = (110, 50);
        let mut app = sample();
        assert!(matches!(
            moved(&mut app, Command::PreviousMessage, size),
            Next::None
        ));
        let first = app.navigation.aligned.clone().unwrap();
        moved(&mut app, Command::PreviousMessage, size);
        let second = app.navigation.aligned.clone().unwrap();
        assert_ne!(first, second);
        moved(&mut app, Command::NextMessage, size);
        assert_eq!(app.navigation.aligned.as_ref(), Some(&first));
        moved(&mut app, Command::PreviousUser, size);
        assert!(
            app.navigation
                .aligned
                .as_ref()
                .unwrap()
                .starts_with("msg_user_")
        );
        let anchor = app.transcript.anchor.clone().unwrap();
        assert_eq!(anchor.line, 1);
        app.navigation.aligned = None;
        app.transcript.anchor = None;
        moved(&mut app, Command::LineUp, size);
        let up = app.transcript.anchor.clone().unwrap();
        moved(&mut app, Command::HalfPageUp, size);
        assert_ne!(app.transcript.anchor.clone().unwrap(), up);
        moved(&mut app, Command::LineDown, size);
        moved(&mut app, Command::HalfPageDown, size);
    }

    #[test]
    fn wheel_scrolls_the_transcript_body_only() {
        let size = (110, 50);
        let mut app = sample();
        app.press(
            Key::Wheel {
                up: true,
                row: 0,
                col: 0,
            },
            size,
        );
        assert!(app.transcript.anchor.is_none());
        app.press(
            Key::Wheel {
                up: true,
                row: 10,
                col: 0,
            },
            size,
        );
        assert!(app.transcript.anchor.is_none());
        app.press(
            Key::Wheel {
                up: true,
                row: 10,
                col: 2,
            },
            size,
        );
        let up = app.transcript.anchor.clone().unwrap();
        app.press(
            Key::Wheel {
                up: true,
                row: 10,
                col: 2,
            },
            size,
        );
        assert_ne!(app.transcript.anchor.clone().unwrap(), up);
        for _ in 0..40 {
            app.press(
                Key::Wheel {
                    up: false,
                    row: 10,
                    col: 2,
                },
                size,
            );
        }
        assert!(app.transcript.anchor.is_none());
    }

    #[test]
    fn project_rows_need_a_project_session() {
        let size = (110, 50);
        let mut app = sample();
        let titles = |app: &App| {
            crate::palette::options(app)
                .0
                .into_iter()
                .map(|option| option.title)
                .collect::<Vec<_>>()
        };
        assert!(!titles(&app).iter().any(|title| title == "Project settings"));
        settle_owner(
            &mut app,
            Some(Owner {
                session: "ses_palette_keyboard".into(),
                project: "proj_b".into(),
            }),
        );
        assert!(titles(&app).iter().any(|title| title == "Project members"));
        assert!(titles(&app).iter().any(|title| title == "Project settings"));
        assert_eq!(
            crate::palette::slash(&app, "project-settings"),
            Some(Command::ProjectSettings)
        );
        palette(&mut app, "Project settings", size);
        assert!(matches!(app.modal, Modal::Projects(_)));
        let member = |session: &str| {
            json!({"sessionID": session, "title": session, "state": {"type": "idle"},
                "location": {"directory": "/tmp"}, "lastActivity": 0})
        };
        let project = |id: &str, master: &str| {
            crate::projects::Project::parse(&json!({
                "id": id, "name": id, "active": true, "master": member(master),
                "members": [member("ses_palette_keyboard")], "revision": 1, "time": {"created": 1},
            }))
            .unwrap()
        };
        if let Modal::Projects(state) = &mut app.modal {
            state.apply(
                Ok(crate::projects::Snapshot {
                    projects: vec![project("proj_a", "ses_a"), project("proj_b", "ses_b")],
                    global: None,
                    roots: Vec::new(),
                    recipients: Default::default(),
                    adopted: false,
                }),
                0,
            );
        }
        focus(&mut app);
        let Modal::Projects(state) = &app.modal else {
            panic!("expected projects");
        };
        assert_eq!(state.view, crate::project_views::View::Settings);
        assert_eq!(
            state.project_ref().map(|project| project.id.as_str()),
            Some("proj_b")
        );
    }
}
