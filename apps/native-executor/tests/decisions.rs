use native_executor::{Fault, Runtime, decisions::Decisions};
use serde_json::{Value, json};
use std::{collections::VecDeque, sync::Mutex};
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
            return Ok(
                json!({"id":id,"parentID":SESSION,"projectID":"proj_fixture","time":{},"location":{"directory":if id == "ses_other" {"/outside"} else {"/fixture"}}}),
            );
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

#[tokio::test]
async fn permission_replies_are_bound_to_the_emitted_id_and_cannot_widen_scope() {
    let native = Native::default();
    native.read(PERMISSION, json!([{"id":"per_fixture","sessionID":SESSION,"action":"edit","resources":["/fixture/a"]}]));
    let mut decisions = Decisions::default();
    let frames = decisions.refresh(&native, THREAD, SESSION).await.unwrap();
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
            .refresh(&native, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        decisions
            .reply(&native, id, &response(id, json!({"choice":"always"})))
            .await
            .is_err()
    );
    let mut unrelated_client = Decisions::default();
    assert!(
        unrelated_client
            .reply(&native, id, &response(id, json!({"choice":"once"})))
            .await
            .is_err()
    );
    let other_id = &unrelated_client
        .refresh(&native, THREAD, SESSION)
        .await
        .unwrap()[0]["id"];
    assert_ne!(id, other_id);
    native.expect("session.permission.reply", Scope::Session(SESSION.into()), json!({"params":{"sessionID":SESSION,"requestID":"per_fixture"},"payload":{"reply":"once"}}), Ok(json!({})));
    assert_eq!(
        decisions
            .reply(&native, id, &response(id, json!({"choice":"once"})))
            .await
            .unwrap(),
        vec![resolved(id)]
    );
    assert!(
        decisions
            .reply(&native, id, &response(id, json!({"choice":"once"})))
            .await
            .is_err()
    );
    assert!(
        decisions
            .refresh(&native, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.checked();
}

#[tokio::test]
async fn changed_or_archived_native_request_cannot_be_settled_with_an_old_display() {
    let native = Native::default();
    let pending = |reason: &str| json!([{"id":"gr_fixture","sessionID":SESSION,"rootSessionID":SESSION,"action":"shell","resources":["fixture"],"reason":reason,"hardReview":true}]);
    native.read(GUARDRAIL, pending("first"));
    let mut decisions = Decisions::default();
    let frames = decisions.refresh(&native, THREAD, SESSION).await.unwrap();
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
                &next["id"],
                &response(&next["id"], json!({"choice":"once"}))
            )
            .await
            .unwrap(),
        vec![resolved(&next["id"])]
    );
    native.checked();
}

#[tokio::test]
async fn typed_input_child_and_recovery_dispatch_only_their_native_operations() {
    let native = Native::default();
    native.read(QUESTION, json!([{"id":"qu_fixture","sessionID":SESSION,"questions":[{"header":"Setup","question":"Choose one","options":[{"label":"A","description":"First"}],"custom":false}]}]));
    native.read(FORM, json!([{"id":"form_fixture","sessionID":SESSION,"title":"Data","fields":[{"key":"enable","type":"boolean"}]}]));
    native.read(CHILD, json!({"data":[{"parentID":SESSION,"sessionID":"ses_child","state":"waiting","question":{"id":"q_child","text":"What now?","time":1}},{"parentID":SESSION,"sessionID":"ses_deferred","state":"waiting","question":{"id":"q_deferred","text":"Wait","time":1,"deferred":true}}],"cursor":{}}));
    native.read(REVIEW, json!([{"rootSessionID":SESSION,"sessionID":"ses_child","itemID":"rev_fixture","kind":"recovery","payload":{"type":"recovery","tools":[]}},{"rootSessionID":SESSION,"sessionID":"ses_other","itemID":"rev_outside","kind":"permission","payload":{"type":"permission","action":"edit","resources":["/outside"]}}]));
    let mut decisions = Decisions::default();
    let frames = decisions.refresh(&native, THREAD, SESSION).await.unwrap();
    assert_eq!(frames.len(), 4);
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
    let session = || Scope::Session(SESSION.into());
    let question = find("YCoding Question");
    assert!(
        decisions
            .reply(&native, question, &response(question, json!({"q1":"B"})))
            .await
            .is_err()
    );
    let inputs = [
        (
            question,
            json!({"q1":"A"}),
            "session.question.reply",
            session(),
            json!({"params":{"sessionID":SESSION,"requestID":"qu_fixture"},"payload":{"answers":[["A"]]}}),
        ),
        (
            find("YCoding Form"),
            json!({"fields":"{\"enable\":true}"}),
            "session.form.reply",
            Scope::Form(SESSION.into()),
            json!({"params":{"sessionID":SESSION,"formID":"form_fixture"},"payload":{"answer":{"enable":true}}}),
        ),
        (
            find("YCoding child question"),
            json!({"text":"Continue", "data":"{\"budget\":2}"}),
            "session.subagent.answer",
            session(),
            json!({"params":{"parentID":SESSION,"childID":"ses_child","questionID":"q_child"},"payload":{"text":"Continue", "data":{"budget":2}}}),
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
                .reply(&native, id, &response(id, result))
                .await
                .unwrap(),
            vec![resolved(id)]
        );
    }
    native.checked();
}

#[tokio::test]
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

#[tokio::test]
async fn validation_can_be_corrected_but_an_uncertain_dispatch_is_never_replayed() {
    let native = Native::default();
    native.read(FORM, json!([{"id":"form_fixture","sessionID":SESSION,"title":"Fixture","fields":[{"key":"required","type":"boolean","required":true}]}]));
    let mut decisions = Decisions::default();
    let frames = decisions.refresh(&native, THREAD, SESSION).await.unwrap();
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
            .reply(&native, id, &response(id, json!({"fields":"{}"})))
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
    assert_eq!(decisions.reply(&native, id, &result).await, Err(unknown));
    assert!(decisions.reply(&native, id, &result).await.is_err());
    assert!(
        decisions
            .refresh(&native, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    native.read(FORM, json!([]));
    assert_eq!(
        decisions.refresh(&native, THREAD, SESSION).await.unwrap(),
        vec![resolved(id)]
    );
    decisions.close(THREAD);
    assert!(decisions.reply(&native, id, &result).await.is_err());
    native.checked();
}

#[tokio::test]
async fn explicit_client_cancel_and_error_never_reject_the_native_request() {
    let native = Native::default();
    native.read(PERMISSION,json!([{"id":"per_fixture","sessionID":SESSION,"action":"edit","resources":["/fixture/a"]}]));
    let mut decisions = Decisions::default();
    let first = decisions.refresh(&native, THREAD, SESSION).await.unwrap();
    assert_eq!(first.len(), 1);
    let id = &first[0]["id"];
    assert_eq!(
        decisions
            .reply(
                &native,
                id,
                &json!({"id":id,"error":{"code":-32603,"message":"Disconnected"}})
            )
            .await
            .unwrap(),
        vec![resolved(id)]
    );
    assert!(
        decisions
            .refresh(&native, THREAD, SESSION)
            .await
            .unwrap()
            .is_empty()
    );
    decisions.close(THREAD);
    let reopened = decisions.refresh(&native, THREAD, SESSION).await.unwrap();
    assert_eq!(reopened.len(), 1);
    let reopened_id = &reopened[0]["id"];
    assert_ne!(id, reopened_id);
    assert_eq!(
        decisions
            .reply(
                &native,
                reopened_id,
                &json!({"id":reopened_id,"result":{"action":"cancel"}})
            )
            .await
            .unwrap(),
        vec![resolved(reopened_id)]
    );
    native.checked();
}
