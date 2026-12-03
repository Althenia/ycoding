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
    let launched = p.event(CHILD, &envelope(CHILD, 1, "session.task.updated", json!({"change":{"type":"launched","parentID":THREAD,"parentAssistantMessageID":"msg_assistant","toolCallID":"call_child","inputID":"msg_child","description":"Inspect","agent":"explore","model":{"providerID":"fixture","modelID":"test"},"background":true,"delivery":"steer"}}))).unwrap();
    let spawn = notification(&launched, "item/started");
    assert_eq!(spawn["threadId"], THREAD);
    assert_eq!(spawn["turnId"], "msg_prompt");
    assert_eq!(spawn["item"]["type"], "collabAgentToolCall");
    assert_eq!(spawn["item"]["receiverThreadIds"], json!([CHILD]));
    assert!(
        launched
            .iter()
            .any(|n| n["params"]["item"]["type"] == "subAgentActivity")
    );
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
