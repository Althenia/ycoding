use native_executor::projection::{Projection, history};
use serde_json::{Value, json};

const THREAD: &str = "ses_projection";
const CHILD: &str = "ses_child";

fn envelope(thread: &str, seq: u64, name: &str, mut data: Value) -> Value {
    data["sessionID"] = json!(thread);
    json!({"id":format!("evt_{thread}_{seq}"),"created":1000 + seq,"type":name,"sourceEpoch":"test-epoch",
        "durable":{"aggregateID":thread,"seq":seq,"version":1},"data":data})
}

fn transient(seq: u64, name: &str, data: Value) -> Value {
    let mut event = envelope(THREAD, seq, name, data);
    event.as_object_mut().unwrap().remove("durable");
    event
}

fn feed(p: &mut Projection, seq: u64, name: &str, data: Value) -> Vec<Value> {
    p.event(THREAD, &envelope(THREAD, seq, name, data)).unwrap()
}

fn snapshot(items: Value, seq: u64) -> Value {
    json!({"data":{"session":{"id":THREAD,"location":{"directory":"/fixture"}},"messages":items,
        "watermark":{"type":"log.synced","aggregateID":THREAD,"seq":seq},"sourceEpoch":"test-epoch"}})
}

fn notification<'a>(messages: &'a [Value], method: &str) -> &'a Value {
    &messages.iter().find(|n| n["method"] == method).unwrap()["params"]
}

fn prompt(p: &mut Projection) -> Vec<Value> {
    feed(
        p,
        1,
        "session.input.admitted",
        json!({"inputID":"msg_prompt","input":{"type":"user","delivery":"steer","data":{"text":"Check fixtures"}}}),
    );
    feed(p, 2, "session.execution.started", json!({}));
    feed(
        p,
        3,
        "session.input.promoted",
        json!({"inputID":"msg_prompt"}),
    )
}

fn associate(p: &mut Projection) {
    feed(
        p,
        4,
        "session.step.started",
        json!({"assistantMessageID":"msg_assistant","agent":"build","model":{"providerID":"fixture","modelID":"model"}}),
    );
    feed(
        p,
        5,
        "session.input.consumed",
        json!({"inputIDs":["msg_prompt"]}),
    );
}

fn child_launch(parent: &str, assistant: &str, call: &str, agent: &str) -> Value {
    json!({"type":"launched","parentID":parent,"parentAssistantMessageID":assistant,"toolCallID":call,
        "inputID":"msg_child","description":"Inspect","agent":agent,"model":{"providerID":"fixture","id":"test"},
        "promptDigest":"digest","background":true,"delivery":"steer"})
}

fn task(thread: &str, seq: u64, change: Value) -> Value {
    use ycoding_schema::{DomainDecode, session_event::TaskUpdated};
    let event = envelope(
        thread,
        seq,
        "session.task.updated",
        json!({"change":change}),
    );
    let data = ycoding_schema::parse_json(&event["data"].to_string()).unwrap();
    assert!(
        TaskUpdated::decode(&data).is_ok(),
        "invalid task fixture: {data:?}"
    );
    event
}

#[test]
fn live_text_and_recovery_share_exact_promoted_turn_and_items() {
    let mut live = Projection::default();
    let promoted = prompt(&mut live);
    assert_eq!(
        notification(&promoted, "turn/started")["turn"]["id"],
        "msg_prompt"
    );
    assert_eq!(
        notification(&promoted, "item/completed")["item"]["content"],
        json!([{"type":"text","text":"Check fixtures","text_elements":[]}])
    );
    associate(&mut live);
    let fragment = json!({"assistantMessageID":"msg_assistant","ordinal":0});
    let started = feed(&mut live, 6, "session.text.started", fragment.clone());
    let start = notification(&started, "item/started");
    assert_eq!(start["turnId"], "msg_prompt");
    assert_eq!(start["startedAtMs"], 1006);
    let delta = transient(
        20,
        "session.text.delta",
        json!({"assistantMessageID":"msg_assistant","ordinal":0,"delta":"Checked"}),
    );
    let streamed = live.event(THREAD, &delta).unwrap();
    assert_eq!(
        notification(&streamed, "item/agentMessage/delta")["itemId"],
        start["item"]["id"]
    );
    assert!(live.event(THREAD, &delta).unwrap().is_empty());
    let ended = feed(
        &mut live,
        7,
        "session.text.ended",
        json!({"assistantMessageID":"msg_assistant","ordinal":0,"text":"Checked fixtures","phase":"final_answer"}),
    );
    assert_eq!(
        notification(&ended, "item/completed")["item"]["text"],
        "Checked fixtures"
    );
    let step = feed(
        &mut live,
        8,
        "session.step.ended",
        json!({"assistantMessageID":"msg_assistant","finish":"stop"}),
    );
    assert!(!step.iter().any(|n| n["method"] == "turn/completed"));
    let settled = feed(&mut live, 9, "session.execution.succeeded", json!({}));
    let turn = &notification(&settled, "turn/completed")["turn"];
    assert_eq!(turn["id"], "msg_prompt");
    assert_eq!(turn["status"], "completed");
    assert!(
        live.event(
            THREAD,
            &envelope(THREAD, 9, "session.execution.succeeded", json!({}))
        )
        .unwrap()
        .is_empty()
    );

    let mut recovered = Projection::default();
    prompt(&mut recovered);
    associate(&mut recovered);
    feed(
        &mut recovered,
        8,
        "session.step.ended",
        json!({"assistantMessageID":"msg_assistant","finish":"stop"}),
    );
    feed(&mut recovered, 9, "session.execution.succeeded", json!({}));
    let snap = snapshot(
        json!([
            {"type":"user","id":"msg_prompt","text":"Check fixtures","time":{"created":1003,"consumed":1005}},
            {"type":"assistant","id":"msg_assistant","time":{"created":1004,"completed":1008},"finish":"stop",
             "content":[{"type":"text","text":"Checked fixtures","phase":"final_answer","time":{"created":1006,"completed":1007}}]}
        ]),
        9,
    );
    assert_eq!(recovered.prime(THREAD, &snap).unwrap(), vec![turn.clone()]);
}

#[test]
fn terminal_and_thread_status_are_native_facts() {
    for (event, fields, status) in [
        (
            "session.execution.failed",
            json!({"error":{"type":"internal","message":"Provider unavailable"}}),
            "failed",
        ),
        (
            "session.execution.interrupted",
            json!({"reason":"user"}),
            "interrupted",
        ),
    ] {
        let mut p = Projection::default();
        prompt(&mut p);
        associate(&mut p);
        let idle = p
            .event(
                THREAD,
                &transient(20, "session.status", json!({"status":{"type":"idle"}})),
            )
            .unwrap();
        assert!(!idle.iter().any(|n| n["method"] == "turn/completed"));
        let settled = feed(&mut p, 6, event, fields);
        let turn = &notification(&settled, "turn/completed")["turn"];
        assert_eq!(turn["id"], "msg_prompt");
        assert_eq!(turn["status"], status);
        if status == "failed" {
            let error = notification(&settled, "error");
            assert_eq!(error["error"]["message"], "Provider unavailable");
            assert_eq!(error["willRetry"], false);
        }
    }
    let mut p = Projection::default();
    let busy = p
        .event(
            THREAD,
            &transient(21, "session.status", json!({"status":{"type":"busy"}})),
        )
        .unwrap();
    assert_eq!(
        notification(&busy, "thread/status/changed")["status"],
        json!({"type":"active","activeFlags":[]})
    );
}

#[test]
fn missing_linkage_and_hidden_reasoning_do_not_invent_public_history() {
    let mut p = Projection::default();
    assert!(
        p.event(
            THREAD,
            &envelope(CHILD, 1, "session.execution.started", json!({}))
        )
        .is_err()
    );
    prompt(&mut p);
    feed(
        &mut p,
        4,
        "session.step.started",
        json!({"assistantMessageID":"msg_unlinked"}),
    );
    assert!(
        feed(
            &mut p,
            5,
            "session.reasoning.started",
            json!({"assistantMessageID":"msg_unlinked","ordinal":0})
        )
        .is_empty()
    );
    assert!(
        p.event(
            THREAD,
            &transient(
                20,
                "session.reasoning.delta",
                json!({"assistantMessageID":"msg_unlinked","ordinal":0,"delta":"private fixture"})
            )
        )
        .unwrap()
        .is_empty()
    );
    assert!(
        feed(
            &mut p,
            6,
            "session.reasoning.ended",
            json!({"assistantMessageID":"msg_unlinked","ordinal":0,"text":"private fixture"})
        )
        .is_empty()
    );
    let ended = feed(
        &mut p,
        7,
        "session.text.ended",
        json!({"assistantMessageID":"msg_unlinked","ordinal":0,"text":"Unlinked transcript"}),
    );
    assert_eq!(
        notification(&ended, "item/completed")["turnId"],
        "msg_unlinked"
    );
    let snap = snapshot(
        json!([
            {"type":"user","id":"msg_prompt","text":"Check fixtures","time":{"created":1003}},
            {"type":"assistant","id":"msg_unlinked","time":{"created":1004},"content":[
                {"type":"reasoning","text":"private fixture","state":{"fixture":"opaque"}},
                {"type":"text","text":"Unlinked transcript"}
            ]}
        ]),
        7,
    );
    let turns = history(&snap).unwrap();
    assert_eq!(
        turns
            .iter()
            .map(|t| t["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["msg_prompt", "msg_unlinked"]
    );
    assert_eq!(turns[1]["items"].as_array().unwrap().len(), 1);
    assert!(!json!(turns).to_string().contains("private fixture"));
    assert!(history(&json!({"data":{"messages":{"items":[]}}})).is_err());
}

#[test]
fn exact_child_link_publishes_activity_and_result_after_parent_settlement() {
    let mut p = Projection::default();
    prompt(&mut p);
    associate(&mut p);
    feed(
        &mut p,
        6,
        "session.tool.input.started",
        json!({"assistantMessageID":"msg_assistant","callID":"call_child","name":"subagent"}),
    );
    let called = feed(
        &mut p,
        7,
        "session.tool.called",
        json!({"assistantMessageID":"msg_assistant","callID":"call_child","input":{"agent":"explore","description":"Inspect","prompt":"Inspect"},"executed":false}),
    );
    assert!(
        called
            .iter()
            .all(|n| n["params"]["item"]["type"] != "dynamicToolCall")
    );
    let launch = task(
        CHILD,
        1,
        child_launch(THREAD, "msg_assistant", "call_child", "explore"),
    );
    let launched = p.event(CHILD, &launch);
    assert!(
        launched.is_ok(),
        "the native launch must accept the canonical task model reference"
    );
    let launched = launched.unwrap();
    let spawn = notification(&launched, "item/started");
    assert_eq!(spawn["threadId"], THREAD);
    assert_eq!(spawn["turnId"], "msg_prompt");
    assert_eq!(spawn["item"]["type"], "collabAgentToolCall");
    assert_eq!(spawn["item"]["receiverThreadIds"], json!([CHILD]));
    assert_eq!(spawn["item"]["model"], "test");
    assert_eq!(
        spawn["item"]["agentsStates"][CHILD]["status"],
        "pendingInit"
    );
    let activity = &notification(&launched, "item/completed")["item"];
    assert_eq!(activity["type"], "subAgentActivity");
    assert_eq!(activity["agentThreadId"], CHILD);
    assert_eq!(activity["agentPath"], format!("/root/{CHILD}"));
    feed(&mut p, 8, "session.execution.succeeded", json!({}));
    let ended = p
        .event(
            CHILD,
            &envelope(
                CHILD,
                2,
                "session.task.updated",
                json!({"change":{"type":"failed","error":"Child unavailable"}}),
            ),
        )
        .unwrap();
    let collab = ended
        .iter()
        .find(|n| {
            n["method"] == "item/completed" && n["params"]["item"]["type"] == "collabAgentToolCall"
        })
        .unwrap();
    assert_eq!(
        collab["params"]["item"]["agentsStates"][CHILD],
        json!({"status":"errored","message":"Child unavailable"})
    );
    assert_eq!(collab["params"]["turnId"], "msg_prompt");
    assert!(ended.iter().all(|n| n["params"]["threadId"] == THREAD));
}

#[test]
fn child_resume_replaces_status_in_the_original_turn_and_keeps_lifecycle_history() {
    let mut p = Projection::default();
    prompt(&mut p);
    associate(&mut p);
    let started = p
        .event(
            CHILD,
            &task(
                CHILD,
                1,
                child_launch(THREAD, "msg_assistant", "call_child", "explore"),
            ),
        )
        .unwrap();
    let item_id = notification(&started, "item/started")["item"]["id"].clone();
    feed(&mut p, 6, "session.execution.succeeded", json!({}));
    for (seq, change, method, state, status, message) in [
        (
            2,
            json!({"type":"started"}),
            "item/started",
            "running",
            "inProgress",
            Value::Null,
        ),
        (
            3,
            json!({"type":"progressed","progress":{"text":"Checking fixtures","time":1003}}),
            "item/started",
            "running",
            "inProgress",
            json!("Checking fixtures"),
        ),
        (
            4,
            json!({"type":"cancelled"}),
            "item/completed",
            "interrupted",
            "interrupted",
            Value::Null,
        ),
        (
            5,
            json!({"type":"resumed"}),
            "item/started",
            "running",
            "inProgress",
            Value::Null,
        ),
        (
            6,
            json!({"type":"completed","excerpt":"Fixtures checked"}),
            "item/completed",
            "completed",
            "completed",
            json!("Fixtures checked"),
        ),
    ] {
        let event = task(CHILD, seq, change);
        let frames = p.event(CHILD, &event).unwrap();
        let update = notification(&frames, method);
        assert_eq!(update["threadId"], THREAD);
        assert_eq!(update["turnId"], "msg_prompt");
        assert_eq!(update["item"]["id"], item_id);
        assert_eq!(update["item"]["status"], status);
        assert_eq!(
            update["item"]["agentsStates"][CHILD],
            json!({"status":state,"message":message})
        );
        assert!(p.event(CHILD, &event).unwrap().is_empty());
    }
    let turns = p.prime(THREAD, &snapshot(json!([]), 6)).unwrap();
    assert_eq!(turns[0]["id"], "msg_prompt");
    assert_eq!(turns[0]["status"], "completed");
    let items = turns[0]["items"].as_array().unwrap();
    assert_eq!(items.iter().filter(|item| item["id"] == item_id).count(), 1);
    assert_eq!(
        items.iter().find(|item| item["id"] == item_id).unwrap()["agentsStates"][CHILD]["message"],
        "Fixtures checked"
    );
    let activity = items
        .iter()
        .filter(|item| item["type"] == "subAgentActivity")
        .map(|item| {
            (
                item["agentThreadId"].as_str().unwrap(),
                item["kind"].as_str().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        activity,
        [
            (CHILD, "started"),
            (CHILD, "interrupted"),
            (CHILD, "interacted"),
            (CHILD, "completed")
        ]
    );
}

#[test]
fn reopening_a_parent_rehydrates_exact_child_activity_while_the_child_stays_open() {
    let mut p = Projection::default();
    prompt(&mut p);
    associate(&mut p);
    let launch = task(
        CHILD,
        1,
        child_launch(THREAD, "msg_assistant", "call_child", "explore"),
    );
    let first = p.event(CHILD, &launch).unwrap();
    let item_id = notification(&first, "item/started")["item"]["id"].clone();
    let result = task(
        CHILD,
        2,
        json!({"type":"completed","excerpt":"Child result"}),
    );
    p.event(CHILD, &result).unwrap();
    p.forget(THREAD);
    assert!(p.event(CHILD, &launch).unwrap().is_empty());
    assert!(p.event(CHILD, &result).unwrap().is_empty());
    feed(
        &mut p,
        1,
        "session.work.completed",
        json!({"assistantMessageID":"msg_assistant","inputID":"msg_prompt"}),
    );
    let turns = p.prime(THREAD, &snapshot(json!([
        {"type":"user","id":"msg_prompt","text":"Check fixtures","time":{"created":1001}}
    ]), 2)).unwrap();
    let items = turns[0]["items"].as_array().unwrap();
    let collab = items.iter().find(|item| item["id"] == item_id).expect("retained child appears in reopened parent history even if the launching assistant row is unavailable");
    assert_eq!(
        collab["agentsStates"][CHILD],
        json!({"status":"completed","message":"Child result"})
    );
    assert_eq!(
        items
            .iter()
            .filter(|item| item["agentThreadId"] == CHILD)
            .count(),
        2
    );
}

#[test]
fn nested_child_activity_uses_the_same_native_path_on_live_and_replayed_turns() {
    const GRANDCHILD: &str = "ses_grandchild";
    let mut p = Projection::default();
    p.set_agent_path(CHILD, format!("/root/ses_outer/{CHILD}"));
    p.event(
        CHILD,
        &envelope(
            CHILD,
            2,
            "session.execution.started",
            json!({"appServerTurnID":"msg_child_turn"}),
        ),
    )
    .unwrap();
    p.event(
        CHILD,
        &envelope(
            CHILD,
            3,
            "session.step.started",
            json!({"assistantMessageID":"msg_child_step"}),
        ),
    )
    .unwrap();
    let frames = p
        .event(
            GRANDCHILD,
            &task(
                GRANDCHILD,
                1,
                child_launch(CHILD, "msg_child_step", "call_grandchild", "worker"),
            ),
        )
        .unwrap();
    let event = notification(&frames, "item/completed");
    assert_eq!(event["threadId"], CHILD);
    assert_eq!(event["turnId"], "msg_child_turn");
    assert_eq!(
        event["item"]["agentPath"],
        format!("/root/ses_outer/{CHILD}/{GRANDCHILD}")
    );
    assert_eq!(p.turns(CHILD)[0]["items"][1], event["item"]);
}

#[test]
fn live_decision_turn_requires_an_exact_current_link_and_running_tool() {
    let mut p = Projection::default();
    let tool = Some(("msg_assistant", "call_review"));
    assert_eq!(p.live_decision_turn(THREAD, tool), None);
    prompt(&mut p);
    assert_eq!(p.live_decision_turn(THREAD, None), None);
    associate(&mut p);
    assert_eq!(
        p.live_decision_turn(THREAD, None),
        Some(("msg_prompt", None))
    );
    feed(
        &mut p,
        6,
        "session.tool.input.started",
        json!({"assistantMessageID":"msg_assistant","callID":"call_review","name":"shell"}),
    );
    assert_eq!(p.live_decision_turn(THREAD, tool), None);
    let called = feed(
        &mut p,
        7,
        "session.tool.called",
        json!({"assistantMessageID":"msg_assistant","callID":"call_review","input":{"command":"pwd"},"executed":false}),
    );
    let id = notification(&called, "item/started")["item"]["id"]
        .as_str()
        .unwrap();
    assert_eq!(
        p.live_decision_turn(THREAD, tool),
        Some(("msg_prompt", Some(id.into())))
    );
    assert_eq!(
        p.live_decision_turn(THREAD, Some(("msg_other", "call_review"))),
        None
    );
    assert_eq!(p.live_decision_turn(CHILD, tool), None);
    feed(
        &mut p,
        8,
        "session.tool.success",
        json!({"assistantMessageID":"msg_assistant","callID":"call_review","content":[]}),
    );
    assert_eq!(p.live_decision_turn(THREAD, tool), None);
    feed(
        &mut p,
        9,
        "session.step.ended",
        json!({"assistantMessageID":"msg_assistant","finish":"tool-calls"}),
    );
    assert_eq!(
        p.live_decision_turn(THREAD, None),
        Some(("msg_prompt", None))
    );
    feed(&mut p, 10, "session.execution.succeeded", json!({}));
    assert_eq!(p.live_decision_turn(THREAD, None), None);
    assert_eq!(p.live_decision_turn(THREAD, tool), None);

    let mut unlinked = Projection::default();
    feed(&mut unlinked, 1, "session.execution.started", json!({}));
    feed(
        &mut unlinked,
        2,
        "session.step.started",
        json!({"assistantMessageID":"msg_assistant"}),
    );
    feed(
        &mut unlinked,
        3,
        "session.tool.input.started",
        json!({"assistantMessageID":"msg_assistant","callID":"call_review","name":"shell"}),
    );
    feed(
        &mut unlinked,
        4,
        "session.tool.called",
        json!({"assistantMessageID":"msg_assistant","callID":"call_review","input":{"command":"pwd"},"executed":false}),
    );
    assert_eq!(unlinked.turns(THREAD)[0]["id"], "msg_assistant");
    assert_eq!(unlinked.live_decision_turn(THREAD, tool), None);
    assert_eq!(unlinked.live_decision_turn(THREAD, None), None);
}

#[test]
fn shell_and_tool_receipts_keep_status_output_and_file_kinds() {
    let mut p = Projection::default();
    let shell = json!({"id":"sh_fixture","command":"fixture-check","cwd":"/fixture","shell":"sh","file":"/fixture/capture","status":"running","time":{"started":1001},"metadata":{}});
    let started = feed(&mut p, 1, "session.shell.started", json!({"shell":shell}));
    let item = &notification(&started, "item/started")["item"];
    assert_eq!(item["type"], "commandExecution");
    assert_eq!(item["cwd"], "/fixture");
    let mut terminal = shell;
    terminal["status"] = json!("exited");
    terminal["exit"] = json!(2);
    terminal["time"]["completed"] = json!(1002);
    let ended = feed(
        &mut p,
        2,
        "session.shell.ended",
        json!({"shell":terminal,"output":{"output":"fixture failed\n","size":15,"cursor":15,"truncated":false}}),
    );
    let item = &notification(&ended, "item/completed")["item"];
    assert_eq!(item["aggregatedOutput"], "fixture failed\n");
    assert_eq!(item["exitCode"], 2);
    assert_eq!(item["status"], "failed");
    let snap = snapshot(
        json!([{"type":"shell","id":"msg_shell","shellID":"sh_fixture","command":"fixture-check","status":"exited","exit":2,"metadata":{"dots":{"cwd":"/fixture"}},"time":{"created":1001,"completed":1002},"output":{"output":"fixture failed\n","size":15,"cursor":15,"truncated":false}}]),
        2,
    );
    assert_eq!(p.prime(THREAD, &snap).unwrap(), history(&snap).unwrap());

    feed(
        &mut p,
        3,
        "session.step.started",
        json!({"assistantMessageID":"msg_edit"}),
    );
    feed(
        &mut p,
        4,
        "session.tool.input.started",
        json!({"assistantMessageID":"msg_edit","callID":"call_edit","name":"edit"}),
    );
    feed(
        &mut p,
        5,
        "session.tool.called",
        json!({"assistantMessageID":"msg_edit","callID":"call_edit","input":{"file":"fixture.txt"},"executed":false}),
    );
    let done = feed(
        &mut p,
        6,
        "session.tool.success",
        json!({"assistantMessageID":"msg_edit","callID":"call_edit","structured":{"files":[{"file":"fixture.txt","patch":"+fixture\n","additions":1,"deletions":0,"status":"added"}]},"content":[{"type":"text","text":"Edited"}],"executed":false}),
    );
    assert!(done.iter().any(
        |n| n["method"] == "item/completed" && n["params"]["item"]["type"] == "dynamicToolCall"
    ));
    let file = done
        .iter()
        .find(|n| n["method"] == "item/completed" && n["params"]["item"]["type"] == "fileChange")
        .unwrap();
    assert_eq!(
        file["params"]["item"]["changes"],
        json!([{"path":"fixture.txt","diff":"+fixture\n","kind":{"type":"add"}}])
    );
}

#[test]
fn successful_read_output_matches_in_live_items_and_retained_history() {
    for (path, structured, content, expected) in [
        (
            "probe.txt",
            json!({"uri":"file:///fixture/probe.txt","name":"probe.txt","content":"reference fixture only","encoding":"utf8","mime":"text/plain"}),
            json!([]),
            json!([{"type":"inputText","text":{"content":"reference fixture only","encoding":"utf8","mime":"text/plain","name":"probe.txt","uri":"file:///fixture/probe.txt"}}]),
        ),
        (
            "sample.png",
            json!({"uri":"file:///fixture/sample.png","name":"sample.png","content":"","encoding":"base64","mime":"image/png"}),
            json!([{"type":"text","text":"Image read successfully"},
                {"type":"file","uri":"data:image/png;base64,iVBORw0KGgo=","mime":"image/png","name":"sample.png"}]),
            json!([{"type":"inputText","text":"Image read successfully"},
                {"type":"inputImage","imageUrl":"data:image/png;base64,iVBORw0KGgo="}]),
        ),
    ] {
        let mut p = Projection::default();
        prompt(&mut p);
        associate(&mut p);
        feed(
            &mut p,
            6,
            "session.tool.input.started",
            json!({"assistantMessageID":"msg_assistant","callID":"call_read","name":"read"}),
        );
        let input = json!({"path":path});
        let started = feed(
            &mut p,
            7,
            "session.tool.called",
            json!({"assistantMessageID":"msg_assistant","callID":"call_read","input":input,"executed":false}),
        );
        assert_eq!(
            notification(&started, "item/started")["item"]["contentItems"],
            json!([])
        );
        let done = feed(
            &mut p,
            11,
            "session.tool.success",
            json!({"assistantMessageID":"msg_assistant","callID":"call_read","structured":structured,"content":content,"executed":false}),
        );
        let item = &notification(&done, "item/completed")["item"];
        let mut output = item["contentItems"].clone();
        if content.as_array().unwrap().is_empty() {
            assert_eq!(
                output.as_array().unwrap().len(),
                1,
                "live result for {path}"
            );
            output[0]["text"] = serde_json::from_str(output[0]["text"].as_str().unwrap()).unwrap();
        }
        assert_eq!(output, expected, "live result for {path}");
        assert_eq!(item["durationMs"], 4);
        let retained = snapshot(
            json!([
                {"type":"user","id":"msg_prompt","text":"Check fixtures","time":{"created":1003,"consumed":1005}},
                {"type":"assistant","id":"msg_assistant","time":{"created":1004},"content":[
                    {"type":"tool","id":"call_read","name":"read","time":{"created":1006,"ran":1007,"completed":1011},
                    "state":{"status":"completed","input":input,"structured":structured,"content":content}}]}
            ]),
            11,
        );
        assert_eq!(
            history(&retained)
                .unwrap()
                .iter()
                .flat_map(|turn| turn["items"].as_array().unwrap())
                .find(|retained| retained["id"] == item["id"]),
            Some(item),
            "retained result for {path}"
        );
    }
}

#[test]
fn explicit_steer_metadata_appends_user_item_to_the_same_turn() {
    let mut p = Projection::default();
    prompt(&mut p);
    associate(&mut p);
    feed(
        &mut p,
        6,
        "session.step.ended",
        json!({"assistantMessageID":"msg_assistant","finish":"tool-calls"}),
    );
    feed(
        &mut p,
        7,
        "session.input.admitted",
        json!({"inputID":"msg_steer","input":{"type":"user","delivery":"steer","data":{"text":"Then summarize","metadata":{"appServerTurnID":"msg_prompt"}}}}),
    );
    let steer = feed(
        &mut p,
        8,
        "session.input.promoted",
        json!({"inputID":"msg_steer"}),
    );
    assert_eq!(
        notification(&steer, "item/completed")["turnId"],
        "msg_prompt"
    );
    assert!(!steer.iter().any(|n| n["method"] == "turn/started"));
    let from_snapshot = history(&snapshot(json!([
        {"type":"user","id":"msg_prompt","text":"Check fixtures","time":{"created":1003}},
        {"type":"user","id":"msg_steer","text":"Then summarize","time":{"created":1008},"metadata":{"appServerTurnID":"msg_prompt"}}
    ]), 8)).unwrap();
    assert_eq!(from_snapshot.len(), 1);
    assert_eq!(from_snapshot[0]["items"].as_array().unwrap().len(), 2);
}

#[test]
fn work_receipt_restores_exact_turn_when_consumption_was_pruned() {
    let mut p = Projection::default();
    prompt(&mut p);
    feed(
        &mut p,
        4,
        "session.step.started",
        json!({"assistantMessageID":"msg_assistant"}),
    );
    feed(
        &mut p,
        8,
        "session.step.ended",
        json!({"assistantMessageID":"msg_assistant","finish":"stop"}),
    );
    feed(&mut p, 9, "session.execution.succeeded", json!({}));
    feed(
        &mut p,
        10,
        "session.work.completed",
        json!({"inputID":"msg_prompt","assistantMessageID":"msg_assistant"}),
    );
    let turns = p.prime(THREAD, &snapshot(json!([
        {"type":"user","id":"msg_prompt","text":"Check fixtures","time":{"created":1003,"consumed":1005}},
        {"type":"assistant","id":"msg_assistant","time":{"created":1004,"completed":1008},"finish":"stop",
         "content":[{"type":"text","text":"Checked fixtures","phase":"final_answer"}]}
    ]), 10)).unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["id"], "msg_prompt");
    assert_eq!(turns[0]["status"], "completed");
    assert_eq!(turns[0]["durationMs"], 6);
    assert_eq!(turns[0]["items"][1]["text"], "Checked fixtures");
}

#[test]
fn only_marked_public_summary_is_visible_and_recoverable() {
    let mut live = Projection::default();
    prompt(&mut live);
    associate(&mut live);
    assert!(
        feed(
            &mut live,
            6,
            "session.reasoning.started",
            json!({"assistantMessageID":"msg_assistant","ordinal":0})
        )
        .is_empty()
    );
    assert!(
        live.event(
            THREAD,
            &transient(
                20,
                "session.reasoning.delta",
                json!({"assistantMessageID":"msg_assistant","ordinal":0,"delta":"hidden fixture"})
            )
        )
        .unwrap()
        .is_empty()
    );
    let ended = feed(
        &mut live,
        7,
        "session.reasoning.ended",
        json!({"assistantMessageID":"msg_assistant","ordinal":0,"text":"hidden fixture plus public fixture","state":{"displaySummary":"Public fixture","reasoningEncryptedContent":"opaque fixture"}}),
    );
    let delta = notification(&ended, "item/reasoning/summaryTextDelta");
    assert_eq!(delta["turnId"], "msg_prompt");
    assert_eq!(delta["summaryIndex"], 0);
    assert_eq!(delta["delta"], "Public fixture");
    let item = &notification(&ended, "item/completed")["item"];
    assert_eq!(item["id"], delta["itemId"]);
    assert_eq!(item["type"], "reasoning");
    assert_eq!(item["summary"], json!(["Public fixture"]));
    assert_eq!(item["content"], json!([]));
    assert!(!json!(ended).to_string().contains("hidden fixture"));
    assert!(!json!(ended).to_string().contains("opaque fixture"));
    let mut replay = Projection::default();
    prompt(&mut replay);
    associate(&mut replay);
    assert_eq!(replay.prime(THREAD,&snapshot(json!([
        {"type":"user","id":"msg_prompt","text":"Check fixtures","time":{"created":1003}},
        {"type":"assistant","id":"msg_assistant","time":{"created":1004},"content":[
            {"type":"reasoning","text":"hidden fixture plus public fixture","state":{"displaySummary":"Public fixture","reasoningEncryptedContent":"opaque fixture"}}
        ]}
    ]),7)).unwrap()[0]["items"][1], *item);
}

#[test]
fn native_turn_binding_settles_interrupt_before_promotion_without_claiming_waiting_input() {
    let mut live = Projection::default();
    feed(
        &mut live,
        1,
        "session.input.admitted",
        json!({"inputID":"msg_waiting","input":{"type":"user","delivery":"steer","data":{"text":"Unrelated waiting fixture"}}}),
    );
    let started = feed(
        &mut live,
        2,
        "session.execution.started",
        json!({"appServerTurnID":"msg_cancelled"}),
    );
    assert_eq!(
        notification(&started, "turn/started")["turn"]["id"],
        "msg_cancelled"
    );
    let terminal = feed(
        &mut live,
        3,
        "session.execution.interrupted",
        json!({"appServerTurnID":"msg_cancelled","reason":"user"}),
    );
    let turn = &notification(&terminal, "turn/completed")["turn"];
    assert_eq!(turn["id"], "msg_cancelled");
    assert_eq!(turn["status"], "interrupted");
    assert_eq!(turn["items"], json!([]));
    assert_eq!(
        live.prime(THREAD, &snapshot(json!([]), 3)).unwrap(),
        vec![turn.clone()]
    );

    let mut recovered = Projection::default();
    let terminal = feed(
        &mut recovered,
        3,
        "session.execution.interrupted",
        json!({"appServerTurnID":"msg_cancelled","reason":"user"}),
    );
    let turn = &notification(&terminal, "turn/completed")["turn"];
    assert_eq!(turn["id"], "msg_cancelled");
    assert_eq!(turn["startedAt"], Value::Null);
    assert_eq!(turn["durationMs"], Value::Null);
}
