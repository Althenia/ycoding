use super::{Action, App, Key, Location, Selection, view};
use crate::{composer, testing};
use serde_json::{Value, json};
const SIZE: (usize, usize) = (168, 48);
fn task(id: &str, state: &str, preview: Value) -> Value {
    json!({"sessionID":id,"parentID":"ses_parent","state":state,"agent":"Zeus","revision":7,"run":2,"time":{"created":1},"retirement":preview})
}
fn start() -> App {
    let mut app = App::new(
        Location {
            directory: "/synthetic".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_parent".into()),
    );
    app.epoch = "epoch".into();
    app.online = true;
    app.fresh = true;
    app.establish_snapshot(json!({"sourceEpoch":"epoch","session":{"id":"ses_parent","title":"Parent","location":{"directory":"/synthetic"}},"watermark":{"aggregateID":"ses_parent","seq":1},"messages":[]}),"epoch","ses_parent").unwrap();
    app.composer.page = Some(composer::Page::listing(
        "ses_parent",
        vec![
            task("ses_live", "running", Value::Null),
            task("ses_first", "completed", json!({"eligible":true})),
            task("ses_second", "failed", json!({"eligible":true})),
            task(
                "ses_kept",
                "completed",
                json!({"eligible":false,"reason":"pinned"}),
            ),
            task("ses_unknown", "lost", Value::Null),
        ],
    ));
    app.composer.dirty = false;
    app
}
fn grid(app: &App) -> Vec<String> {
    testing::grid(&view::frame(app, SIZE)).rows()
}
fn local(app: &mut App, key: Key) {
    assert!(
        matches!(app.edit(key, SIZE), Action::None),
        "unexpected dispatch"
    );
}
fn click(app: &mut App, label: &str) {
    let (row, col) = grid(app)
        .iter()
        .enumerate()
        .find_map(|(row, text)| {
            let at = text.find(label)?;
            Some((row, crate::terminal::cell_width(&text[..at])))
        })
        .unwrap_or_else(|| panic!("missing {label}"));
    local(app, Key::MouseDown { row, col });
    local(app, Key::Click { row, col });
}
#[test]
fn finished_starts_folded_and_cancel_keeps_every_child() {
    let mut app = start();
    local(&mut app, Key::Char('t'));
    let first = grid(&app).join("\n");
    assert!(
        first.contains("Team & shells") && first.contains("Finished") && first.contains("ses_live")
    );
    assert!(!first.contains("ses_first"));
    click(&mut app, "Finished");
    let rows = grid(&app).join("\n");
    for text in [
        "ses_first",
        "ses_second",
        "ses_kept",
        "pinned",
        "ses_unknown",
        "lost",
    ] {
        assert!(rows.contains(text), "missing {text}");
    }
    click(&mut app, "Remove finished agents");
    let confirm = grid(&app).join("\n");
    assert!(
        confirm.contains("Confirm removal of 2 finished agents")
            && confirm.contains("ses_first")
            && confirm.contains("ses_second")
            && confirm.contains("revision 7")
    );
    local(&mut app, Key::Escape);
    assert!(!grid(&app).join("\n").contains("Confirm removal"));
    assert_eq!(app.composer.page.as_ref().unwrap().tasks.len(), 5);
    assert_eq!(composer::active_agents(&app), 1);
}
#[test]
fn stale_preview_never_confirms_replacement_targets() {
    let mut app = start();
    local(&mut app, Key::Char('t'));
    click(&mut app, "Finished");
    click(&mut app, "Remove finished agents");
    let tasks = &mut app.composer.page.as_mut().unwrap().tasks;
    tasks[1]["revision"] = json!(8);
    tasks[1]["state"] = json!("running");
    tasks.push(task("ses_new", "completed", json!({"eligible":true})));
    local(&mut app, Key::Enter);
    assert!(grid(&app).join("\n").contains("changed"));
    assert_eq!(composer::active_agents(&app), 2);
}
