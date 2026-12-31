use super::{Action, App, Key, Location, Selection, view};
use crate::testing;
use serde_json::{Value, json};

const SIZE: (usize, usize) = (168, 48);
fn start(content: Vec<Value>) -> App {
    let mut app = App::new(
        Location {
            directory: "/isolated".into(),
            workspace_id: None,
        },
        Selection::Exact("ses_parent".into()),
    );
    app.transcript.messages =
        vec![json!({"type":"assistant","id":"msg_calls","content":content,"finish":"tool-calls"})];
    app
}
fn read(app: &App) -> String {
    testing::grid(&view::frame(app, SIZE)).rows().join("\n")
}
fn local(app: &mut App, key: Key) {
    assert!(
        matches!(app.edit(key, SIZE), Action::None),
        "reading recorded history must not start work"
    );
}
fn call(index: usize, term: &str) -> Value {
    let mut input = json!({"action":"history","search":term});
    if index > 15 {
        input["before"] = json!("long-internal-cursor-should-never-be-in-the-transcript");
    }
    json!({"type":"tool","name":"session_control","id":format!("part_{index}"),"state":{"status":"completed","input":input,"output":"raw-result-never-in-overview"},"time":{"created":1000+index*1000,"ran":1000+index*1000,"completed":2000+index*1000}})
}
#[test]
fn eighteen_recorded_searches_expand_to_fifteen_terms_without_an_effect() {
    let terms = [
        "modify",
        "podman",
        "virtual",
        "Linux",
        "linux",
        "guest",
        "gpt-",
        "subagent",
        "Astra",
        "Helium",
        "only use",
        "packag",
        "release from local only",
        "bro we release",
        "deployment",
        "credential",
        "gpt-",
        "Astra",
    ];
    let mut app = start(terms.iter().enumerate().map(|(i, t)| call(i, t)).collect());
    let before = app.transcript.messages.clone();
    let frame = read(&app);
    assert_eq!(frame.matches("Searched session history").count(), 1);
    assert!(frame.contains("18 calls") && frame.contains("18s"));
    assert!(!frame.contains("long-internal-cursor") && !frame.contains("raw-result-never"));
    local(&mut app, Key::Char('h'));
    let open = read(&app);
    assert!(open.contains("Session history") && open.contains("15 search terms"));
    for _ in 0..3 {
        local(&mut app, Key::Down);
    }
    local(&mut app, Key::Enter);
    let detail = read(&app);
    assert!(detail.contains("Linux") && detail.contains("linux"));
    assert!(detail.contains("part_3") && detail.contains("part_4"));
    local(&mut app, Key::Escape);
    local(&mut app, Key::Escape);
    assert_eq!(app.transcript.messages, before);
    assert_eq!(read(&app), frame);
}
#[test]
fn nested_searches_keep_error_and_reply_boundaries() {
    let nested = json!({"type":"tool","id":"part_exec","name":"execute","state":{"status":"completed","structured":{"toolCalls":[{"tool":"session_control","input":{"action":"history","search":"ภาษาไทย"},"status":"completed"},{"tool":"session_control","input":{"action":"history","search":"ภาษาไทย"},"status":"completed"}]}}});
    let mut failed = call(0, "denied");
    failed["state"]["status"] = json!("error");
    failed["state"]["error"] = json!({"message":"Access denied"});
    let app = start(vec![
        nested,
        failed,
        json!({"type":"text","text":"One answer"}),
        call(3, "again"),
    ]);
    let text = read(&app);
    assert_eq!(text.matches("Searched session history").count(), 2);
    assert!(
        text.contains("2 calls")
            && text.contains("1 call")
            && text.contains("One answer")
            && text.contains("Access denied")
    );
}
