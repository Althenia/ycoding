mod workspace_support;

use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::Notify;
use workspace_support::{Script, get, json_domain, operation, request_data, success};
use ycoding_desktop::{
    Workspace, WorkspaceError,
    client::ClientError,
    workspace::{Draft, DraftTarget, PageInput},
};

#[tokio::test]
async fn disconnected_workspace_does_not_send() {
    assert!(matches!(
        Workspace::default().stop("ses_example").await,
        Err(WorkspaceError::NotSent(_))
    ));
}

#[tokio::test]
async fn session_cursor_stays_bound_and_refresh_keeps_earlier_cursor() {
    let client = Script::new(|request| {
        Box::pin(async move {
            assert_eq!(operation(&request).diagnostic_name, "session.list");
            Ok(success(
                request,
                json!({"data":{"data":[],"cursor":{"next":"first"}}}),
            ))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let first = workspace
        .sessions(PageInput {
            search: format!("  {}  ", "é".repeat(128)),
            cursor: None,
        })
        .await
        .unwrap();
    let cursor = first.value.next.unwrap();
    workspace.sessions(PageInput::default()).await.unwrap();
    workspace
        .sessions(PageInput {
            search: String::new(),
            cursor: Some((first.revision, cursor.clone())),
        })
        .await
        .unwrap();
    let beyond = workspace
        .sessions(PageInput {
            search: "é".repeat(129),
            cursor: None,
        })
        .await;
    assert!(beyond.is_err());
    let calls = client.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        get(&request_data(&calls[0]), "query"),
        &json_domain(json!({"limit":40,"search":"é".repeat(128)}))
    );
    assert_eq!(
        get(&request_data(&calls[1]), "query"),
        &json_domain(json!({"limit":40}))
    );
    let page = request_data(&calls[2]);
    let page = get(&page, "query");
    assert_eq!(get(page, "cursor"), &json_domain(json!("first")));
    assert_eq!(get(page, "limit"), &json_domain(json!(40)));
    workspace.disconnect();
    workspace.connect(2, client.clone()).unwrap();
    assert!(
        workspace
            .sessions(PageInput {
                search: String::new(),
                cursor: Some((1, cursor.clone()))
            })
            .await
            .is_err()
    );
    assert!(
        workspace
            .sessions(PageInput {
                search: String::new(),
                cursor: Some((2, cursor))
            })
            .await
            .is_err()
    );
    assert_eq!(client.calls().len(), 3);
}

#[tokio::test]
async fn pin_late_result_is_unconfirmed_and_is_not_sent_again() {
    let entered = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let client = Script::new({
        let (entered, finish) = (entered.clone(), finish.clone());
        move |request| {
            let (entered, finish) = (entered.clone(), finish.clone());
            Box::pin(async move {
                entered.notify_one();
                finish.notified().await;
                Ok(success(request, json!({"data":{}})))
            })
        }
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let pending = tokio::spawn({
        let workspace = workspace.clone();
        async move { workspace.pin(1, "ses_example", true).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    workspace.connect(2, client.clone()).unwrap();
    finish.notify_one();
    assert!(matches!(
        pending.await.unwrap(),
        Err(WorkspaceError::NotConfirmed(_))
    ));
    assert!(matches!(
        workspace.pin(1, "ses_example", false).await,
        Err(WorkspaceError::NotSent(_))
    ));
    assert_eq!(client.calls().len(), 1);
    assert_eq!(operation(&client.calls()[0]).diagnostic_name, "session.pin");
}

#[tokio::test]
async fn explicit_draft_retry_keeps_both_ids_and_rechecks_inventory() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_22345678-1234-4abc-8def-123456789abc";
    let prompts = AtomicUsize::new(0);
    let client = Script::new(move |request| {
        let result = match operation(&request).diagnostic_name.as_str() {
            "project.inventory" => Ok(success(
                request,
                json!({"data":{"data":[{"projectID":"prj_example","projectWorktree":"/synthetic","directory":"/synthetic","sessions":0,"timeActive":0,"available":true}],"cursor":{}}}),
            )),
            "session.create" => Ok(success(
                request,
                json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Draft","location":{"directory":"/synthetic"}}}),
            )),
            "session.prompt" if prompts.fetch_add(1, Ordering::SeqCst) == 0 => {
                Err(ClientError::Unavailable)
            }
            "session.prompt" => Ok(success(
                request,
                json!({"data":{"admittedSeq":1,"id":MESSAGE,"sessionID":SESSION,"timeCreated":1,"type":"user","data":{"text":"Exact draft"},"delivery":"queue"}}),
            )),
            operation => panic!("unexpected {operation}"),
        };
        Box::pin(async move { result })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        target: DraftTarget::New {
            directory: Some("/synthetic".into()),
        },
        text: "Exact draft".into(),
    };
    assert!(matches!(
        workspace.send(&draft).await,
        Err(WorkspaceError::NotConfirmed(_))
    ));
    assert_eq!(client.calls().len(), 3);
    assert_eq!(workspace.send(&draft).await.unwrap().value, SESSION);
    let calls = client.calls();
    assert_eq!(
        calls
            .iter()
            .map(|request| operation(request).diagnostic_name.as_str())
            .collect::<Vec<_>>(),
        [
            "project.inventory",
            "session.create",
            "session.prompt",
            "project.inventory",
            "session.create",
            "session.prompt"
        ]
    );
    assert_eq!(calls[1].payload, calls[4].payload);
    assert_eq!(calls[2].payload, calls[5].payload);
    assert_eq!(
        get(get(&request_data(&calls[1]), "payload"), "id"),
        &json_domain(json!(SESSION))
    );
    assert_eq!(
        get(get(&request_data(&calls[2]), "payload"), "id"),
        &json_domain(json!(MESSAGE))
    );
}
