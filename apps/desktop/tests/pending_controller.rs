mod workspace_support;

use maitake_sync::WaitQueue;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use workspace_support::{Script, get, json_domain, operation, request_data, success};
use ycoding_desktop::{
    Workspace, WorkspaceError,
    pending::PendingAnswer,
    ui::{Allow, AnswerValue, Decision, ReviewDecision},
};
use ycoding_protocol::v5;

fn permission(revision: u64) -> PendingAnswer {
    PendingAnswer {
        revision,
        selected_session_id: "ses_selected".into(),
        owner_session_id: "ses_selected".into(),
        request_id: "per_exact".into(),
        decision: Decision::Permission {
            reply: Allow::Reject,
            message: Some("No".into()),
        },
    }
}

#[compio::test]
async fn late_list_after_reconnection_never_sends_answer() {
    let entered = Arc::new(WaitQueue::new());
    let finish = Arc::new(WaitQueue::new());
    let client = Script::new({
        let (entered, finish) = (entered.clone(), finish.clone());
        move |request| {
            let (entered, finish) = (entered.clone(), finish.clone());
            Box::pin(async move {
                assert_eq!(
                    operation(&request).diagnostic_name,
                    "session.permission.list"
                );
                entered.wake();
                let _ = finish.wait().await;
                Ok(success(
                    request,
                    json!({"data":[{"id":"per_exact","sessionID":"ses_selected","action":"read","resources":[]}]}),
                ))
            })
        }
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let answer = compio::runtime::spawn({
        let workspace = workspace.clone();
        async move { workspace.answer(permission(1)).await }
    });
    compio::time::timeout(std::time::Duration::from_secs(2), entered.wait())
        .await
        .unwrap()
        .unwrap();
    workspace.connect(2, client.clone()).unwrap();
    finish.wake();
    assert!(matches!(
        answer.await.unwrap(),
        Err(WorkspaceError::NotSent(_))
    ));
    assert!(matches!(
        workspace.answer(permission(1)).await,
        Err(WorkspaceError::NotSent(_))
    ));
    assert_eq!(client.calls().len(), 1);
}

#[compio::test]
async fn in_flight_permission_reply_is_not_confirmed_or_replayed() {
    let entered = Arc::new(WaitQueue::new());
    let finish = Arc::new(WaitQueue::new());
    let client = Script::new({
        let (entered, finish) = (entered.clone(), finish.clone());
        move |request| {
            let (entered, finish) = (entered.clone(), finish.clone());
            Box::pin(async move {
                Ok(match operation(&request).diagnostic_name.as_str() {
                    "session.permission.list" => success(
                        request,
                        json!({"data":[{"id":"per_exact","sessionID":"ses_selected","action":"read","resources":[]}]}),
                    ),
                    "session.permission.reply" => {
                        entered.wake();
                        let _ = finish.wait().await;
                        success(request, json!({"data":{}}))
                    }
                    operation => panic!("unexpected {operation}"),
                })
            })
        }
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let answer = compio::runtime::spawn({
        let workspace = workspace.clone();
        async move { workspace.answer(permission(1)).await }
    });
    compio::time::timeout(std::time::Duration::from_secs(2), entered.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        workspace.answer(permission(1)).await,
        Err(WorkspaceError::NotSent(_))
    ));
    workspace.connect(2, client.clone()).unwrap();
    finish.wake();
    assert!(matches!(
        answer.await.unwrap(),
        Err(WorkspaceError::NotConfirmed(_))
    ));
    let calls = client.calls();
    assert_eq!(calls.len(), 2);
    let request = request_data(&calls[1]);
    assert_eq!(
        get(get(&request, "payload"), "reply"),
        &json_domain(json!("reject"))
    );
    assert_eq!(
        get(get(&request, "payload"), "message"),
        &json_domain(json!("No"))
    );
}

#[compio::test]
async fn form_reply_round_trips_literal_proto_key_and_cancel_refuses_settled_form() {
    let open = Arc::new(AtomicBool::new(true));
    let client = Script::new({
        let open = open.clone();
        move |request| {
            let open = open.clone();
            Box::pin(async move {
                Ok(match operation(&request).diagnostic_name.as_str() {
                    "session.form.list" => success(
                        request,
                        if open.load(Ordering::SeqCst) {
                            json!({"data":[{"id":"form_exact","sessionID":"ses_selected","title":"Confirm","fields":[{"key":"__proto__","type":"string"}]}]})
                        } else {
                            json!({"data":[]})
                        },
                    ),
                    "session.form.reply" => {
                        open.store(false, Ordering::SeqCst);
                        success(request, json!({"data":{}}))
                    }
                    operation => panic!("unexpected {operation}"),
                })
            })
        }
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let mut answer = PendingAnswer {
        request_id: "form_exact".into(),
        decision: Decision::Form(
            [("__proto__".into(), AnswerValue::Text("literal".into()))]
                .into_iter()
                .collect(),
        ),
        ..permission(1)
    };
    workspace.answer(answer.clone()).await.unwrap();
    answer.decision = Decision::CancelForm;
    assert!(matches!(
        workspace.answer(answer).await,
        Err(WorkspaceError::NotSent(_))
    ));
    let calls = client.calls();
    assert_eq!(calls.len(), 3);
    assert!(
        matches!(&calls[1].scope.target,Some(v5::scope::Target::Form(id)) if id == "ses_selected")
    );
    let payload = request_data(&calls[1]);
    assert_eq!(
        get(get(get(&payload, "payload"), "answer"), "__proto__"),
        &json_domain(json!("literal"))
    );
}

#[compio::test]
async fn recovery_review_targets_listed_item_and_owning_session() {
    let client = Script::new(|request| {
        Box::pin(async move {
            Ok(match operation(&request).diagnostic_name.as_str() {
                "session.review.list" => success(
                    request,
                    json!({"data":[{"itemID":"rvw_recovery","kind":"recovery","reason":"restart","origin":{"requestID":"req_recovery"},"payload":{"type":"recovery","tools":[{"messageID":"msg_interrupted","callID":"call_edit","name":"edit"}]},"sessionID":"ses_child","rootSessionID":"ses_selected","sessionTitle":"Child","created":1}]}),
                ),
                "session.review.decide" => success(request, json!({"data":{}})),
                operation => panic!("unexpected {operation}"),
            })
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    workspace
        .answer(PendingAnswer {
            owner_session_id: "ses_child".into(),
            request_id: "rvw_recovery".into(),
            decision: Decision::Review(ReviewDecision::ContinueRecovery),
            ..permission(1)
        })
        .await
        .unwrap();
    let calls = client.calls();
    assert_eq!(calls.len(), 2);
    assert!(
        matches!(&calls[0].scope.target,Some(v5::scope::Target::Session(id)) if id == "ses_selected")
    );
    assert!(
        matches!(&calls[1].scope.target,Some(v5::scope::Target::Session(id)) if id == "ses_child")
    );
    let request = request_data(&calls[1]);
    assert_eq!(
        get(get(&request, "params"), "itemID"),
        &json_domain(json!("rvw_recovery"))
    );
    assert_eq!(
        get(get(get(&request, "payload"), "decision"), "choice"),
        &json_domain(json!("continue"))
    );
}

#[compio::test]
async fn pending_preserves_always_patterns_sorts_oldest_first_and_omits_awaiting_input_cue() {
    let client = Script::new(|request| {
        Box::pin(async move {
            Ok(match operation(&request).diagnostic_name.as_str() {
                "session.permission.list" => success(
                    request,
                    json!({"data":[{
                        "id":"per_newer",
                        "sessionID":"ses_selected",
                        "action":"shell",
                        "resources":["python script.py"],
                        "save":["python *"]
                    }]}),
                ),
                "session.form.list" | "session.question.list" | "session.review.list" => {
                    success(request, json!({"data":[]}))
                }
                "session.guardrail.request.list" => success(
                    request,
                    json!({"data":[{
                        "id":"grq_older",
                        "rootSessionID":"ses_selected",
                        "sessionID":"ses_child",
                        "action":"shell",
                        "resources":["git push --force"],
                        "ruleIDs":["force-push"],
                        "reason":"Force push rewrites history",
                        "created":100
                    }]}),
                ),
                "session.get" => success(
                    request,
                    json!({"data":{
                        "id":"ses_selected","projectID":"prj_example","scope":"bound",
                        "cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                        "time":{"created":1,"updated":1},"title":"Root",
                        "location":{"directory":"/synthetic"}
                    }}),
                ),
                "session.subagent.list" => success(
                    request,
                    json!({"data":{"data":[{
                        "sessionID":"ses_child",
                        "parentID":"ses_selected",
                        "description":"Migration task",
                        "agent":"general",
                        "model":{"providerID":"openai","id":"gpt-5.6"},
                        "background":true,
                        "state":"waiting",
                        "revision":1,
                        "time":{"created":200,"updated":200},
                        "question":{"id":"qst_child","text":"Proceed with migration?","time":200}
                    }],"summary":{"total":1,"active":1,"waiting":1,"running":0},"cursor":{}}}),
                ),
                operation => panic!("unexpected {operation}"),
            })
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client).unwrap();
    let rows = workspace
        .pending("ses_selected")
        .await
        .unwrap()
        .value
        .data
        .into_rows();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].id, "grq_older");
    assert_eq!(rows[1].id, "qst_child");
    assert_eq!(rows[2].id, "per_newer");
    assert!(!rows[1].title.to_lowercase().contains("awaiting input"));
    let ycoding_desktop::ui::DisplayValue::Fields(fields) = &rows[2].details else {
        panic!("expected permission detail fields");
    };
    assert_eq!(
        fields.get("save"),
        Some(&ycoding_desktop::ui::DisplayValue::List(vec![
            ycoding_desktop::ui::DisplayValue::Text("python *".into())
        ]))
    );
}
