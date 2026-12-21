use super::*;
use serde_json::{Value, json};

pub(super) const TITLE: &str = "Harden relay reconnect backoff";
const ROOT: &str = "ses_fixture";
const NOW: u64 = 1_797_552_000_000;
const RECONNECT_PATCH: &str = "@@ -1,2 +1,5 @@\n-    let delay = self.backoff.next();\n-    sleep(delay).await;\n+    let delay = self.backoff.next().min(MAX_DELAY);\n+    sleep(delay).await;\n+    if handshake.completed() {\n+        self.backoff.reset();\n+    }";

fn at(minutes: u64) -> u64 {
    NOW - minutes * 60_000
}

fn user(id: &str, text: &str, minutes: u64) -> Value {
    json!({"id":id,"type":"user","text":text,"time":{"created":at(minutes),"consumed":at(minutes)+500}})
}

fn assistant(id: &str, content: Vec<Value>, minutes: u64) -> Value {
    json!({"id":id,"type":"assistant","agent":"YCoding Agent","model":{"providerID":"openai","id":"gpt-6"},
        "content":content,"time":{"created":at(minutes),"completed":at(minutes)+60_000}})
}

fn text(value: &str) -> Value {
    json!({"type":"text","text":value})
}

fn tool(id: &str, name: &str, input: Value, output: &str, minutes: u64) -> Value {
    json!({"type":"tool","id":id,"name":name,"executed":true,
        "state":{"status":"completed","input":input,"content":[text(output)],"structured":{}},
        "time":{"created":at(minutes),"ran":at(minutes)+200,"completed":at(minutes)+800}})
}

fn subagent(index: usize, session: &str, description: &str, completed: bool) -> Value {
    let status = if completed { "completed" } else { "running" };
    let mut time = json!({"created":at(5),"ran":at(5)+200});
    if completed {
        time["completed"] = json!(at(2));
    }
    json!({"type":"tool","id":format!("call_board_subagent_{index}"),"name":"subagent","executed":true,
        "state":{"status":status,"input":{"agent":"researcher","description":description},"content":[],
            "structured":{"sessionID":session,"status":status}},"time":time})
}

fn session(id: &str, parent: Option<&str>, title: &str, running: bool) -> ui::SessionRow {
    ui::SessionRow {
        id: id.into(),
        title: title.into(),
        directory: Some("/workspace/ycoding".into()),
        parent_id: parent.map(Into::into),
        origin: None,
        activity: 2,
        archived: false,
        removed: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running,
        waiting: false,
    }
}

pub(super) fn relay() -> State {
    let mut state = atelier_state();
    state.chat.requests = Read::Ready(ui::AtRevision {
        revision: 1,
        value: vec![],
    });
    let child = |id: &str, title: &str, status: &str, progress: &str| ui::TeamChild {
        session_id: id.into(),
        title: title.into(),
        status: status.into(),
        agent: Some("researcher".into()),
        model: Some("gpt-6".into()),
        provider: Some("openai".into()),
        created: Some(at(5)),
        updated: Some(at(2)),
        progress: Some(progress.into()),
        ..Default::default()
    };
    state.team = Read::Ready(ui::AtRevision {
        revision: 1,
        value: ui::Team {
            session_id: ROOT.into(),
            total: 2,
            active: 1,
            children: vec![
                child(
                    "ses_audit_moq",
                    "Audit the MoQ carrier reconnect path",
                    "running",
                    "Reading the carrier retry loop.",
                ),
                child(
                    "ses_audit_ws",
                    "Audit the WebSocket fallback retry",
                    "completed",
                    "The fallback already caps its delay.",
                ),
            ],
            ..Default::default()
        },
    });
    state.companion = None;
    let root = session(ROOT, None, TITLE, true);
    state.chat.selected_session = Some(ROOT.into());
    state.chat.session = Some(root.clone());
    state.sessions = Read::Ready(ui::AtRevision {
        revision: 1,
        value: ui::SessionPage {
            items: vec![
                root,
                session(
                    "ses_audit_moq",
                    Some(ROOT),
                    "Audit the MoQ carrier reconnect path",
                    true,
                ),
                session(
                    "ses_audit_ws",
                    Some(ROOT),
                    "Audit the WebSocket fallback retry",
                    false,
                ),
            ],
            next: None,
        },
    });
    let messages = vec![
        user(
            "msg_board_trace",
            "Trace how the relay connector retries after the socket drops.",
            42,
        ),
        assistant(
            "msg_board_reply_trace",
            vec![
                json!({"type":"reasoning","text":"Start at the connector loop, then follow the backoff type."}),
                tool(
                    "call_board_read",
                    "read",
                    json!({"path":"apps/client/src/reconnect.rs"}),
                    "pub async fn reconnect(&mut self) { … }",
                    41,
                ),
                tool(
                    "call_board_grep",
                    "grep",
                    json!({"pattern":"Backoff::"}),
                    "apps/client/src/reconnect.rs:44",
                    41,
                ),
                text(
                    "The connector retries with no ceiling: `reconnect()` doubles the delay from 250 ms on every drop and never resets it after a successful handshake, so a flaky link waits minutes between attempts.",
                ),
            ],
            40,
        ),
        user(
            "msg_board_cap",
            "Cap the backoff at 30 seconds, reset it after a handshake, and cover both with tests.",
            30,
        ),
        assistant(
            "msg_board_reply_cap",
            vec![
                tool(
                    "call_board_cap_read",
                    "read",
                    json!({"path":"apps/client/src/reconnect.rs"}),
                    "const BASE: Duration",
                    29,
                ),
                tool(
                    "call_board_patch",
                    "apply_patch",
                    json!({"path":"apps/client/src/reconnect.rs"}),
                    "Updated 2 files",
                    28,
                ),
                text(
                    "Capped the retry delay at 30 s and reset it once a handshake completes. Six reconnect tests cover the cap, the reset and jitter bounds.",
                ),
            ],
            27,
        ),
        user(
            "msg_board_audit",
            "Check the other transports for the same unbounded retry, in parallel.",
            6,
        ),
        json!({"id":"msg_board_reply_audit","type":"assistant","agent":"YCoding Agent",
            "model":{"providerID":"openai","id":"gpt-6"},"time":{"created":at(5)},"content":[
            subagent(0, "ses_audit_moq", "Audit the MoQ carrier reconnect path", false),
            subagent(1, "ses_audit_ws", "Audit the WebSocket fallback retry", true),
        ]}),
    ];
    let raw = json!({"session":{"id":ROOT},"sourceEpoch":"relay-1",
        "watermark":{"aggregateID":ROOT,"seq":messages.len()},"messages":messages});
    let page = workspace::transcript_paging::Page::parse(&raw, ROOT).expect("relay transcript");
    history::install(&mut state, page, 1, 0).expect("relay history");
    let Read::Ready(origin) = &mut state.chat.captured_origins else {
        unreachable!()
    };
    let group = &mut Arc::make_mut(origin).groups[0];
    group.message = "msg_board_reply_cap".into();
    group.path = "apps/client/src/reconnect.rs".into();
    group.additions = 5;
    group.deletions = 2;
    group.files = vec![crate::captured_origin::File {
        path: group.path.clone(),
        patch: Some(RECONNECT_PATCH.into()),
    }];
    state.chat.image_previews.clear();
    state
}
