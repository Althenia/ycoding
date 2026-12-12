use native_executor::{Fault, Runtime, decisions::Decisions, projection::Projection};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use ycoding_client::Scope;

const SESSION: &str = "ses_fixture";
const THREAD: &str = "thread-fixture";
const DIGEST: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const ASSET: &str = "ycoding/artifact/read";
const PERMISSION: &str = "session.permission.list";
const GUARDRAIL: &str = "session.guardrail.request.list";
const QUESTION: &str = "session.question.list";
const FORM: &str = "session.form.list";
const REVIEW: &str = "session.review.list";
const CHILD: &str = "session.subagent.list";

type ExpectedCall = (&'static str, Scope, Value, Result<Value, Fault>);

#[derive(Default)]
struct Native {
    reads: Mutex<Vec<(&'static str, Value)>>,
    calls: Mutex<VecDeque<ExpectedCall>>,
    child_archived: AtomicBool,
}

impl Native {
    fn read(&self, operation: &'static str, value: Value) {
        let mut reads = self.reads.lock().unwrap();
        reads.retain(|(name, _)| *name != operation);
        reads.push((operation, value));
    }

    fn expect(
        &self,
        operation: &'static str,
        scope: Scope,
        request: Value,
        result: Result<Value, Fault>,
    ) {
        self.calls
            .lock()
            .unwrap()
            .push_back((operation, scope, request, result));
    }

    fn checked(&self) {
        assert!(self.calls.lock().unwrap().is_empty());
    }
}

impl Runtime for Native {
    async fn call(
        &self,
        operation: &'static str,
        scope: Scope,
        body: Value,
    ) -> Result<Value, Fault> {
        let session = || Scope::Session(SESSION.into());
        if operation == "session.get" && body["params"]["sessionID"] != SESSION {
            let id = body["params"]["sessionID"].as_str().unwrap();
            assert!(matches!(id, "ses_child" | "ses_other"));
            assert_eq!(scope, Scope::Session(id.into()));
            assert_eq!(body, json!({"params":{"sessionID":id}}));
            let mut row = json!({"id":id,"parentID":SESSION,"projectID":"proj_fixture","time":{},"location":{"directory":if id == "ses_other" {"/outside"} else {"/fixture"}}});
            if id == "ses_child" && self.child_archived.load(Ordering::Relaxed) {
                row["time"]["archived"] = json!(1);
            }
            return Ok(row);
        }
        match operation {
            PERMISSION | GUARDRAIL | QUESTION | FORM | REVIEW | CHILD | "session.get" => {
                if operation == CHILD {
                    assert_eq!(
                        body,
                        json!({"params":{"parentID":SESSION},"query":{"limit":10}})
                    );
                } else {
                    assert_eq!(body, json!({"params":{"sessionID": SESSION}}));
                }
                assert_eq!(
                    scope,
                    if operation == FORM {
                        Scope::Form(SESSION.into())
                    } else {
                        session()
                    }
                );
                Ok(self
                    .reads
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(name, _)| *name == operation)
                    .map(|(_, value)| value.clone())
                    .unwrap_or_else(|| match operation {
                        "session.get" => {
                            json!({"id":SESSION,"projectID":"proj_fixture","time":{},"location":{"directory":"/fixture"}})
                        }
                        CHILD => json!({"data":[],"cursor":{}}),
                        _ => json!([]),
                    }))
            }
            _ => {
                let expected = self
                    .calls
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("unexpected native mutation or artifact read");
                assert_eq!(
                    (operation, scope, body),
                    (expected.0, expected.1, expected.2)
                );
                expected.3
            }
        }
    }
}

fn response(id: &Value, content: Value) -> Value {
    json!({"id": id, "result": {"action":"accept", "content":content}})
}

fn resolved(id: &Value) -> Value {
    json!({"method":"serverRequest/resolved","params":{"threadId": THREAD, "requestId":id}})
}

#[compio::test]
async fn exact_terminal_event_resolves_each_stream_once_despite_a_stale_inventory() {
    let native = Native::default();
    let request = "per_fixture";
    native.read(
        PERMISSION,
        json!([{"id":request,"sessionID":SESSION,"action":"edit","resources":["/fixture/a"]}]),
    );
    let projection = Projection::default();
    let mut first = Decisions::default();
    let mut second = Decisions::default();
    let first_id = &first
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap()[0]["id"];
    let second_id = &second
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap()[0]["id"];
    let event = |kind: &str, session: &str, id: &str| json!({"type":kind,"data":{"sessionID":session,"rootSessionID":session,"requestID":id,"reply":"once"}});
    for unrelated in [
        event("guardrail.replied", SESSION, request),
        event("permission.replied", "ses_other", request),
        event("permission.replied", SESSION, "per_other"),
        json!({"type":"permission.asked","data":{"sessionID":SESSION,"id":request,"action":"edit","resources":["/fixture/a"]}}),
    ] {
        assert!(first.observe_settlement(&unrelated).unwrap().is_empty());
    }
    let terminal = event("permission.replied", SESSION, request);
    for (stream, id) in [(&mut first, first_id), (&mut second, second_id)] {
        assert_eq!(
            stream.observe_settlement(&terminal).unwrap(),
            vec![resolved(id)]
        );
        assert!(stream.observe_settlement(&terminal).unwrap().is_empty());
        assert!(
            stream
                .refresh(&native, &projection, THREAD, SESSION)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            stream
                .reply(
                    &native,
                    &projection,
                    id,
                    &response(id, json!({"choice":"once"}))
                )
                .await
                .is_err()
        );
    }
    let mut unseen = Decisions::default();
    assert!(unseen.observe_settlement(&terminal).unwrap().is_empty());
    assert!(
        unseen
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.checked();
}

#[compio::test]
async fn confirmed_absences_do_not_fill_the_live_fence_or_evict_a_stale_request() {
    let native = Native::default();
    let projection = Projection::default();
    let mut decisions = Decisions::default();
    native.read(
        PERMISSION,
        json!([{"id":"per_stale","sessionID":SESSION,"action":"edit","resources":["/fixture/a"]}]),
    );
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    let id = &frames[0]["id"];
    let terminal = |request: &str| json!({"type":"permission.replied","data":{"sessionID":SESSION,"requestID":request,"reply":"once"}});
    assert_eq!(
        decisions
            .observe_settlement(&terminal("per_stale"))
            .unwrap(),
        vec![resolved(id)]
    );
    for seq in 0..4097 {
        assert!(
            decisions
                .observe_settlement(&terminal(&format!("per_closed_{seq}")))
                .is_ok(),
            "an owner read confirmed absence before settlement {seq}"
        );
        assert!(
            decisions
                .refresh(&native, &projection, THREAD, SESSION)
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        decisions
            .reply(
                &native,
                &projection,
                id,
                &response(id, json!({"choice":"once"}))
            )
            .await
            .is_err()
    );
    native.checked();
}

#[compio::test]
async fn retained_history_resolves_open_cards_without_fencing_unseen_items() {
    let native = Native::default();
    let projection = Projection::default();
    let mut decisions = Decisions::default();
    native.read(REVIEW, json!([{"sessionID":SESSION,"rootSessionID":SESSION,"itemID":"rev_current","kind":"recovery","payload":{"type":"recovery","tools":[]}}]));
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    let id = &frames[0]["id"];
    let terminal = |item: &str| json!({"type":"session.review.decided","durable":{"aggregateID":SESSION},"data":{"sessionID":SESSION,"itemID":item,"decision":{"kind":"recovery","choice":"stop"}}});
    for seq in 0..4097 {
        let result =
            decisions.observe_replay_settlement(&terminal(&format!("rev_historical_{seq}")));
        assert!(
            matches!(result, Ok(ref frames) if frames.is_empty()),
            "replay of unseen item {seq} must not create a pending confirmation"
        );
    }
    assert_eq!(
        decisions
            .observe_replay_settlement(&terminal("rev_current"))
            .unwrap(),
        vec![resolved(id)]
    );
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.checked();
}

#[compio::test]
async fn terminal_form_and_child_events_resolve_only_their_exact_native_ids() {
    let native = Native::default();
    native.read(FORM, json!([{"id":"form_fixture","sessionID":SESSION,"title":"Data","fields":[{"key":"enable","type":"boolean"}]}]));
    native.read(CHILD, json!({"data":[{"parentID":SESSION,"sessionID":"ses_child","state":"waiting","question":{"id":"q_child","text":"What now?","time":1}}],"cursor":{}}));
    let mut projection = Projection::default();
    start_question(&mut projection);
    let mut decisions = Decisions::default();
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    let [form, child] = frames.as_slice() else {
        panic!("expected form and child cards: {frames:?}")
    };
    let form_id = &form["id"];
    let child_id = &child["id"];
    for unrelated in [
        json!({"type":"form.deferred","data":{"sessionID":SESSION,"requestID":"form_fixture","itemID":"rev_form"}}),
        json!({"type":"session.task.updated","durable":{"aggregateID":"ses_other"},"data":{"sessionID":"ses_child","change":{"type":"question_answered","answer":{"questionID":"q_child","text":"Keep going"}}}}),
        json!({"type":"session.task.updated","durable":{"aggregateID":"ses_child"},"data":{"sessionID":"ses_child","change":{"type":"question_answered","answer":{"questionID":"q_prior","text":"Keep going"}}}}),
    ] {
        assert!(decisions.observe_settlement(&unrelated).unwrap().is_empty());
    }
    let form_deferred = json!({"type":"form.deferred","data":{"sessionID":SESSION,"id":"form_fixture","itemID":"rev_form"}});
    assert_eq!(
        decisions.observe_settlement(&form_deferred).unwrap(),
        vec![resolved(form_id)]
    );
    native.read(REVIEW, json!([{"sessionID":SESSION,"rootSessionID":SESSION,"itemID":"rev_form","kind":"question","payload":{"type":"form","title":"Data","fields":[{"key":"enable","type":"boolean"}]}}]));
    let mut frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(frames.len(), 1);
    let review_id = frames.remove(0)["id"].clone();
    let child_answered = json!({"type":"session.task.updated","durable":{"aggregateID":"ses_child"},"data":{"sessionID":"ses_child","change":{"type":"question_answered","answer":{"questionID":"q_child","text":"Keep going"}}}});
    assert_eq!(
        decisions.observe_settlement(&child_answered).unwrap(),
        vec![resolved(child_id)]
    );
    let review_withdrawn = json!({"type":"session.review.withdrawn","durable":{"aggregateID":SESSION},"data":{"sessionID":SESSION,"itemID":"rev_form","reason":"reverted"}});
    assert_eq!(
        decisions.observe_settlement(&review_withdrawn).unwrap(),
        vec![resolved(&review_id)]
    );
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.checked();
}

#[compio::test]
async fn recovery_stop_resolves_the_review_but_continue_settles_the_same_id_recovery() {
    let native = Native::default();
    let projection = Projection::default();
    let mut decisions = Decisions::default();
    native.read(REVIEW, json!([{"rootSessionID":SESSION,"sessionID":"ses_child","itemID":"rev_fixture","kind":"recovery","payload":{"type":"recovery","tools":[]}}]));
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(frames.len(), 1);
    let review_id = &frames[0]["id"];
    let event = |choice: &str| json!({"type":"session.review.decided","durable":{"aggregateID":"ses_child"},"data":{"sessionID":"ses_child","itemID":"rev_fixture","decision":{"kind":"recovery","choice":choice}}});
    assert_eq!(
        decisions.observe_settlement(&event("stop")).unwrap(),
        vec![resolved(review_id)]
    );
    native.read(CHILD, json!({"data":[{"parentID":SESSION,"sessionID":"ses_child","state":"failed","stoppedRecovery":{"itemID":"rev_fixture"}}],"cursor":{}}));
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(frames.len(), 1);
    let stopped = &frames[0];
    assert_ne!(stopped["id"], *review_id);
    assert_eq!(
        stopped["params"]["requestedSchema"]["properties"]["choice"]["enum"],
        json!(["continue"])
    );
    assert!(
        decisions
            .observe_settlement(&event("stop"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        decisions.observe_settlement(&event("continue")).unwrap(),
        vec![resolved(&stopped["id"])]
    );
    native.child_archived.store(true, Ordering::Relaxed);
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.child_archived.store(false, Ordering::Relaxed);
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.checked();
}

fn event(projection: &mut Projection, seq: u64, name: &str, mut data: Value) -> Vec<Value> {
    data["sessionID"] = json!(THREAD);
    projection.event(THREAD, &json!({"id":format!("evt_{seq}"),"type":name,"created":seq,"sourceEpoch":"fixture","durable":{"aggregateID":THREAD,"seq":seq},"data":data})).unwrap()
}

fn start_question(projection: &mut Projection) -> Value {
    event(
        projection,
        1,
        "session.execution.started",
        json!({"appServerTurnID":"msg_prompt"}),
    );
    event(
        projection,
        2,
        "session.step.started",
        json!({"assistantMessageID":"msg_step"}),
    );
    let tool =
        json!({"assistantMessageID":"msg_step","callID":"tool_call","name":"question","input":{}});
    event(projection, 3, "session.tool.input.started", tool.clone());
    event(projection, 4, "session.tool.called", tool)
        .into_iter()
        .find(|frame| frame["method"] == "item/started")
        .unwrap()["params"]["item"]["id"]
        .clone()
}

#[compio::test]
async fn permission_replies_are_bound_to_the_emitted_id_and_cannot_widen_scope() {
    let native = Native::default();
    let projection = Projection::default();
    native.read(PERMISSION, json!([{"id":"per_fixture","sessionID":SESSION,"action":"edit","resources":["/fixture/a"]}]));
    let mut decisions = Decisions::default();
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(frames.len(), 1);
    let frame = &frames[0];
    assert_eq!(frame["method"], "mcpServer/elicitation/request");
    assert_eq!(frame["params"]["threadId"], THREAD);
    assert_eq!(frame["params"]["serverName"], "ycoding");
    assert_eq!(frame["params"]["mode"], "form");
    assert!(
        frame["params"]["message"]
            .as_str()
            .unwrap()
            .contains("/fixture/a")
    );
    assert!(frame["params"].get("turnId").is_none());
    assert_eq!(
        frame["params"]["requestedSchema"]["properties"]["choice"]["enum"],
        json!(["once", "reject"])
    );
    let id = &frame["id"];
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        decisions
            .reply(
                &native,
                &projection,
                id,
                &response(id, json!({"choice":"always"}))
            )
            .await
            .is_err()
    );
    let mut unrelated_client = Decisions::default();
    assert!(
        unrelated_client
            .reply(
                &native,
                &projection,
                id,
                &response(id, json!({"choice":"once"}))
            )
            .await
            .is_err()
    );
    let other_id = &unrelated_client
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap()[0]["id"];
    assert_ne!(id, other_id);
    native.expect("session.permission.reply", Scope::Session(SESSION.into()), json!({"params":{"sessionID":SESSION,"requestID":"per_fixture"},"payload":{"reply":"once"}}), Ok(json!({})));
    assert_eq!(
        decisions
            .reply(
                &native,
                &projection,
                id,
                &response(id, json!({"choice":"once"}))
            )
            .await
            .unwrap(),
        vec![resolved(id)]
    );
    assert!(
        decisions
            .reply(
                &native,
                &projection,
                id,
                &response(id, json!({"choice":"once"}))
            )
            .await
            .is_err()
    );
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.checked();
}

#[compio::test]
async fn changed_or_archived_native_request_cannot_be_settled_with_an_old_display() {
    let native = Native::default();
    let projection = Projection::default();
    let pending = |reason: &str| json!([{"id":"gr_fixture","sessionID":SESSION,"rootSessionID":SESSION,"action":"shell","resources":["fixture"],"reason":reason,"hardReview":true}]);
    native.read(GUARDRAIL, pending("first"));
    let mut decisions = Decisions::default();
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(frames.len(), 1);
    let frame = &frames[0];
    assert_eq!(
        frame["params"]["requestedSchema"]["properties"]["choice"]["enum"],
        json!(["once", "reject"])
    );
    native.read(GUARDRAIL, pending("changed"));
    let frames = decisions
        .reply(
            &native,
            &projection,
            &frame["id"],
            &response(&frame["id"], json!({"choice":"once"})),
        )
        .await
        .unwrap();
    assert_eq!(frames[0], resolved(&frame["id"]));
    let next = &frames[1];
    assert_ne!(next["id"], frame["id"]);
    native.read(
        "session.get",
        json!({"id":SESSION,"projectID":"proj_fixture","time":{"archived":1},"location":{"directory":"/fixture"}}),
    );
    assert_eq!(
        decisions
            .reply(
                &native,
                &projection,
                &next["id"],
                &response(&next["id"], json!({"choice":"once"}))
            )
            .await
            .unwrap(),
        vec![resolved(&next["id"])]
    );
    native.checked();
}

#[compio::test]
async fn native_question_cards_offer_exact_typed_question_and_child_answers() {
    let native = Native::default();
    native.read(QUESTION, json!([{"id":"que_fixture","sessionID":SESSION,"tool":{"messageID":"msg_step","callID":"tool_call"},"questions":[{"header":"Setup","question":"Choose one","options":[{"label":"A","description":"First"}],"custom":false},{"header":"Notes","question":"What else?","options":[]}]}]));
    native.read(CHILD, json!({"data":[{"parentID":SESSION,"sessionID":"ses_child","state":"waiting","question":{"id":"q_child","text":"What now?","time":1,"data":{"context":"private-fixture"}}}],"cursor":{}}));
    let mut decisions = Decisions::default();
    let mut projection = Projection::default();
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    let tool_item = start_question(&mut projection);
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(frames.len(), 2);
    let question = &frames[0];
    let child = &frames[1];
    assert_eq!(question["method"], "item/tool/requestUserInput");
    assert_eq!(child["method"], "item/tool/requestUserInput");
    assert_eq!(
        question["params"],
        json!({
            "threadId": THREAD, "turnId":"msg_prompt", "itemId":tool_item, "isBlocking":true,"autoResolutionMs":null,
            "questions":[{"id":"q1","header":"Setup","question":"Choose one","isOther":false,"isSecret":false,"options":[{"label":"A","description":"First"}]},{"id":"q2","header":"Notes","question":"What else?","isOther":true,"isSecret":false,"options":null}]
        })
    );
    assert_eq!(child["params"]["threadId"], THREAD);
    assert_eq!(child["params"]["turnId"], "msg_prompt");
    assert_eq!(child["params"]["itemId"], "q_child");
    assert_eq!(child["params"]["questions"][0]["question"], "What now?");
    assert!(!child.to_string().contains("private-fixture"));
    let answer = |id: &Value, answers: Value| json!({"id":id,"result":{"answers":answers}});
    let question_id = &question["id"];
    let child_id = &child["id"];
    let valid = json!({"q1":{"answers":["A"]},"q2":{"answers":["Details"]}});
    for invalid in [
        response(question_id, json!({"q1":"A","q2":"Details"})),
        answer(
            question_id,
            json!({"q1":{"answers":["B"]},"q2":{"answers":["Details"]}}),
        ),
        answer(question_id, json!({"q1":{"answers":["A"]}})),
        answer(
            question_id,
            json!({"q1":{"answers":["A"]},"q2":{"answers":[" "]}}),
        ),
        answer(
            question_id,
            json!({"q1":{"answers":["A"]},"q2":{"answers":["a","b"]}}),
        ),
        answer(
            question_id,
            json!({"q1":{"answers":["A"]},"q2":{"answers":["Details"]},"extra":{"answers":["Extra"]}}),
        ),
    ] {
        assert!(
            decisions
                .reply(&native, &projection, question_id, &invalid)
                .await
                .is_err()
        );
    }
    native.expect("session.question.reply", Scope::Session(SESSION.into()), json!({"params":{"sessionID":SESSION,"requestID":"que_fixture"},"payload":{"answers":[["A"],["Details"]]}}), Ok(json!({})));
    let frame = answer(question_id, valid);
    assert_eq!(
        decisions
            .reply(&native, &projection, question_id, &frame)
            .await
            .unwrap(),
        vec![resolved(question_id)]
    );
    assert!(
        decisions
            .reply(&native, &projection, question_id, &frame)
            .await
            .is_err()
    );
    assert!(
        decisions
            .reply(
                &native,
                &projection,
                child_id,
                &answer(child_id, json!({"data":{"answers":["not JSON"]}}))
            )
            .await
            .is_err()
    );
    let structured = json!({"budget":2});
    let frame = answer(
        child_id,
        json!({"text":{"answers":["Continue"]},"data":{"answers":[structured.to_string()]}}),
    );
    native.expect("session.subagent.answer", Scope::Session(SESSION.into()), json!({"params":{"parentID":SESSION,"childID":"ses_child","questionID":"q_child"},"payload":{"text":"Continue","data":structured}}), Ok(json!({})));
    assert_eq!(
        decisions
            .reply(&native, &projection, child_id, &frame)
            .await
            .unwrap(),
        vec![resolved(child_id)]
    );
    native.checked();
}

#[compio::test]
async fn only_representable_questions_are_offered_and_expired_turn_replies_do_not_dispatch() {
    let native = Native::default();
    let row = |id: &str, call: &str, multiple: bool, custom: bool| {
        json!({"id":id,"sessionID":SESSION,"tool":{"messageID":"msg_step","callID":call},"questions":[
            {"header":"Setup","question":"Choose","options":[{"label":"A","description":"First"},{"label":"B","description":"Second"}],"multiple":multiple,"custom":custom}
        ]})
    };
    let closed_multi = row("que_closed", "tool_call", true, false);
    native.read(
        QUESTION,
        json!([
            closed_multi,
            row("que_custom", "tool_call", true, true),
            row("que_other_call", "not_running", false, false)
        ]),
    );
    let mut projection = Projection::default();
    start_question(&mut projection);
    let mut decisions = Decisions::default();
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    let [multi] = frames.as_slice() else {
        panic!("only the exact closed multi-select is representable: {frames:?}");
    };
    assert_eq!(multi["method"], "mcpServer/elicitation/request");
    assert_eq!(multi["params"]["turnId"], "msg_prompt");
    assert_eq!(
        multi["params"]["requestedSchema"]["properties"]["q1"],
        json!({
            "type":"array", "title":"Setup", "minItems":1,
            "items":{"anyOf":[{"const":"A","title":"A"},{"const":"B","title":"B"}]}
        })
    );
    let id = &multi["id"];
    for invalid in [json!({"q1":["A","A"]}), json!({"q1":"[\"A\",\"B\"]"})] {
        assert!(
            decisions
                .reply(&native, &projection, id, &response(id, invalid))
                .await
                .is_err()
        );
    }
    native.expect("session.question.reply", Scope::Session(SESSION.into()), json!({"params":{"sessionID":SESSION,"requestID":"que_closed"},"payload":{"answers":[["B","A"]]}}), Ok(json!({})));
    assert_eq!(
        decisions
            .reply(
                &native,
                &projection,
                id,
                &response(id, json!({"q1":["B","A"]}))
            )
            .await
            .unwrap(),
        vec![resolved(id)]
    );

    native.read(
        QUESTION,
        json!([row("que_single", "tool_call", false, false)]),
    );
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    let id = &frames[0]["id"];
    let cleared = json!({"id":id,"result":{"answers":{}}});
    assert_eq!(
        decisions
            .reply(&native, &projection, id, &cleared)
            .await
            .unwrap(),
        vec![resolved(id)]
    );
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    decisions.close(THREAD);
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    let id = &frames[0]["id"];
    event(
        &mut projection,
        5,
        "session.execution.succeeded",
        json!({"appServerTurnID":"msg_prompt"}),
    );
    let late = json!({"id":id,"result":{"answers":{"q1":{"answers":["A"]}}}});
    assert_eq!(
        decisions
            .reply(&native, &projection, id, &late)
            .await
            .unwrap(),
        vec![resolved(id)]
    );
    assert!(
        decisions
            .reply(&native, &projection, id, &late)
            .await
            .is_err()
    );
    native.checked();
}

#[compio::test]
async fn form_and_recovery_dispatch_only_their_native_operations() {
    let native = Native::default();
    let projection = Projection::default();
    native.read(FORM, json!([{"id":"form_fixture","sessionID":SESSION,"title":"Data","fields":[{"key":"enable","type":"boolean"}]}]));
    native.read(CHILD, json!({"data":[{"parentID":SESSION,"sessionID":"ses_deferred","state":"waiting","question":{"id":"q_deferred","text":"Wait","time":1,"deferred":true}}],"cursor":{}}));
    native.read(REVIEW, json!([{"rootSessionID":SESSION,"sessionID":"ses_child","itemID":"rev_fixture","kind":"recovery","payload":{"type":"recovery","tools":[]}},{"rootSessionID":SESSION,"sessionID":"ses_other","itemID":"rev_outside","kind":"permission","payload":{"type":"permission","action":"edit","resources":["/outside"]}}]));
    let mut decisions = Decisions::default();
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(frames.len(), 2);
    let find = |prompt: &str| {
        &frames
            .iter()
            .find(|frame| {
                frame["params"]["message"]
                    .as_str()
                    .unwrap()
                    .starts_with(prompt)
            })
            .unwrap()["id"]
    };
    let inputs = [
        (
            find("YCoding Form"),
            json!({"fields":"{\"enable\":true}"}),
            "session.form.reply",
            Scope::Form(SESSION.into()),
            json!({"params":{"sessionID":SESSION,"formID":"form_fixture"},"payload":{"answer":{"enable":true}}}),
        ),
        (
            find("YCoding recovery"),
            json!({"choice":"stop"}),
            "session.review.decide",
            Scope::Session("ses_child".into()),
            json!({"params":{"sessionID":"ses_child","itemID":"rev_fixture"},"payload":{"decision":{"kind":"recovery","choice":"stop"}}}),
        ),
    ];
    for (id, result, operation, scope, body) in inputs {
        native.expect(operation, scope, body, Ok(json!({})));
        assert_eq!(
            decisions
                .reply(&native, &projection, id, &response(id, result))
                .await
                .unwrap(),
            vec![resolved(id)]
        );
    }
    native.checked();
}

#[compio::test]
async fn artifact_reads_only_a_native_managed_digest_and_never_spoofs_resource_routes() {
    let native = Native::default();
    for (method, params) in [
        (ASSET, json!({"threadId":THREAD,"digest":"../fixture"})),
        (
            ASSET,
            json!({"threadId":THREAD,"digest":DIGEST,"path":"/fixture"}),
        ),
        ("fs/readFile", json!({"path":"/fixture"})),
        (
            "mcpServer/resource/read",
            json!({"server":"ycoding","uri":"file:///fixture"}),
        ),
        ("thread/attachment/list", json!({"threadId":THREAD})),
    ] {
        assert!(
            Decisions::artifact(&native, method, SESSION, &params)
                .await
                .is_err()
        );
    }
    native.expect(
        "session.attachment.read",
        Scope::Session(SESSION.into()),
        json!({"params":{"sessionID":SESSION,"digest":DIGEST}}),
        Ok(json!({"metadata":{"mime":"text/plain","bytes":3},"bytes":[97,98,99]})),
    );
    assert_eq!(
        Decisions::artifact(
            &native,
            ASSET,
            SESSION,
            &json!({"threadId":THREAD,"digest":DIGEST})
        )
        .await,
        Ok(json!({"digest":DIGEST,"mime":"text/plain","bytes":[97,98,99]}))
    );
    native.expect(
        "session.attachment.read",
        Scope::Session(SESSION.into()),
        json!({"params":{"sessionID":SESSION,"digest":DIGEST}}),
        Err(Fault::invalid("Attachment not found in this Session")),
    );
    assert!(
        Decisions::artifact(
            &native,
            ASSET,
            SESSION,
            &json!({"threadId":THREAD,"digest":DIGEST})
        )
        .await
        .is_err()
    );
    native.checked();
}

#[compio::test]
async fn validation_can_be_corrected_but_an_uncertain_dispatch_is_never_replayed() {
    let native = Native::default();
    let projection = Projection::default();
    native.read(FORM, json!([{"id":"form_fixture","sessionID":SESSION,"title":"Fixture","fields":[{"key":"required","type":"boolean","required":true}]}]));
    let mut decisions = Decisions::default();
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(frames.len(), 1);
    let id = &frames[0]["id"];
    let request = |answer: Value| json!({"params":{"sessionID":SESSION,"formID":"form_fixture"},"payload":{"answer":answer}});
    let invalid = Fault::invalid("Missing required form field");
    native.expect(
        "session.form.reply",
        Scope::Form(SESSION.into()),
        request(json!({})),
        Err(invalid.clone()),
    );
    assert_eq!(
        decisions
            .reply(
                &native,
                &projection,
                id,
                &response(id, json!({"fields":"{}"}))
            )
            .await,
        Err(invalid)
    );
    let unknown = Fault::internal("Dispatch outcome unknown");
    native.expect(
        "session.form.reply",
        Scope::Form(SESSION.into()),
        request(json!({"required":true})),
        Err(unknown.clone()),
    );
    let result = response(id, json!({"fields":"{\"required\":true}"}));
    assert_eq!(
        decisions.reply(&native, &projection, id, &result).await,
        Err(unknown)
    );
    assert!(
        decisions
            .reply(&native, &projection, id, &result)
            .await
            .is_err()
    );
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.read(FORM, json!([]));
    assert_eq!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap(),
        vec![resolved(id)]
    );
    decisions.close(THREAD);
    assert!(
        decisions
            .reply(&native, &projection, id, &result)
            .await
            .is_err()
    );
    native.checked();
}

#[compio::test]
async fn uncertain_dispatch_survives_incomplete_inventory_until_confirmed_absent() {
    let native = Native::default();
    let projection = Projection::default();
    let pending = json!([{"id":"per_fixture","sessionID":SESSION,"action":"edit","resources":["/fixture/a"]}]);
    let owner = |time: Value| json!({"id":SESSION,"projectID":"proj_fixture","time":time,"location":{"directory":"/fixture"}});
    native.read(PERMISSION, pending.clone());
    let mut decisions = Decisions::default();
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    let id = &frames[0]["id"];
    let unknown = Fault::internal("Dispatch outcome unknown");
    native.expect("session.permission.reply", Scope::Session(SESSION.into()), json!({"params":{"sessionID":SESSION,"requestID":"per_fixture"},"payload":{"reply":"once"}}), Err(unknown.clone()));
    let reply = response(id, json!({"choice":"once"}));
    assert_eq!(
        decisions.reply(&native, &projection, id, &reply).await,
        Err(unknown)
    );

    native.read("session.get", owner(json!({"archived":1})));
    assert_eq!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap(),
        vec![resolved(id)]
    );
    decisions.close(THREAD);
    native.read("session.get", owner(json!({})));
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty(),
        "an incomplete inventory did not confirm the uncertain permission was absent"
    );
    assert!(
        decisions
            .reply(&native, &projection, id, &reply)
            .await
            .is_err()
    );

    native.read(PERMISSION, json!([]));
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.read(PERMISSION, pending);
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(frames.len(), 1);
    assert_ne!(frames[0]["id"], *id);
    native.checked();
}

#[compio::test]
async fn uncertain_dispatch_survives_hidden_inventory_until_terminal_settlement() {
    let native = Native::default();
    let projection = Projection::default();
    native.read(REVIEW, json!([{"rootSessionID":SESSION,"sessionID":"ses_child","itemID":"rev_fixture","kind":"recovery","payload":{"type":"recovery","tools":[]}}]));
    let mut decisions = Decisions::default();
    let frames = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    let id = &frames[0]["id"];
    let unknown = Fault::internal("Dispatch outcome unknown");
    native.expect("session.review.decide", Scope::Session("ses_child".into()), json!({"params":{"sessionID":"ses_child","itemID":"rev_fixture"},"payload":{"decision":{"kind":"recovery","choice":"stop"}}}), Err(unknown.clone()));
    let reply = response(id, json!({"choice":"stop"}));
    assert_eq!(
        decisions.reply(&native, &projection, id, &reply).await,
        Err(unknown)
    );

    native.child_archived.store(true, Ordering::Relaxed);
    assert_eq!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap(),
        vec![resolved(id)]
    );
    native.child_archived.store(false, Ordering::Relaxed);
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty(),
        "the hidden recovery review remained present in the native inventory"
    );
    assert!(
        decisions
            .reply(&native, &projection, id, &reply)
            .await
            .is_err()
    );

    let terminal = json!({"type":"session.review.decided","durable":{"aggregateID":"ses_child"},"data":{"sessionID":"ses_child","itemID":"rev_fixture","decision":{"kind":"recovery","choice":"stop"}}});
    assert!(decisions.observe_settlement(&terminal).unwrap().is_empty());
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.checked();
}

#[compio::test]
async fn explicit_client_cancel_and_error_never_reject_the_native_request() {
    let native = Native::default();
    let projection = Projection::default();
    native.read(PERMISSION,json!([{"id":"per_fixture","sessionID":SESSION,"action":"edit","resources":["/fixture/a"]}]));
    let mut decisions = Decisions::default();
    let first = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(first.len(), 1);
    let id = &first[0]["id"];
    assert_eq!(
        decisions
            .reply(
                &native,
                &projection,
                id,
                &json!({"id":id,"error":{"code":-32603,"message":"Disconnected"}})
            )
            .await
            .unwrap(),
        vec![resolved(id)]
    );
    assert!(
        decisions
            .refresh(&native, &projection, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    decisions.close(THREAD);
    let reopened = decisions
        .refresh(&native, &projection, THREAD, SESSION)
        .await
        .unwrap();
    assert_eq!(reopened.len(), 1);
    let reopened_id = &reopened[0]["id"];
    assert_ne!(id, reopened_id);
    assert_eq!(
        decisions
            .reply(
                &native,
                &projection,
                reopened_id,
                &json!({"id":reopened_id,"result":{"action":"cancel"}})
            )
            .await
            .unwrap(),
        vec![resolved(reopened_id)]
    );
    native.checked();
}
