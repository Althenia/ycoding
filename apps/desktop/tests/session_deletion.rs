mod workspace_support;

use maitake_sync::WaitQueue;
use serde_json::json;
use std::sync::Arc;
use workspace_support::{Script, get, json_domain, operation, request_data, success};
use ycoding_desktop::{Workspace, WorkspaceError, application::SessionChange};

const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";

#[compio::test]
async fn an_accepted_delete_sends_exactly_one_remove_for_that_session() {
    let client =
        Script::new(|request| Box::pin(async move { Ok(success(request, json!({"data":{}}))) }));
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();

    workspace
        .manage_session(1, SESSION, SessionChange::Delete)
        .await
        .unwrap();

    let calls = client.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(operation(&calls[0]).diagnostic_name, "session.remove");
    assert_eq!(
        get(&request_data(&calls[0]), "params"),
        &json_domain(json!({"sessionID": SESSION}))
    );
}

#[compio::test]
async fn a_delete_reply_lost_to_a_reconnect_is_unconfirmed_and_never_sent_again() {
    let entered = Arc::new(WaitQueue::new());
    let finish = Arc::new(WaitQueue::new());
    let client = Script::new({
        let (entered, finish) = (entered.clone(), finish.clone());
        move |request| {
            let (entered, finish) = (entered.clone(), finish.clone());
            Box::pin(async move {
                entered.wake();
                let _ = finish.wait().await;
                Ok(success(request, json!({"data":{}})))
            })
        }
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let pending = compio::runtime::spawn({
        let workspace = workspace.clone();
        async move {
            workspace
                .manage_session(1, SESSION, SessionChange::Delete)
                .await
        }
    });
    compio::time::timeout(std::time::Duration::from_secs(2), entered.wait())
        .await
        .unwrap()
        .unwrap();
    workspace.connect(2, client.clone()).unwrap();
    finish.wake();

    assert!(matches!(
        pending.await.unwrap(),
        Err(WorkspaceError::NotConfirmed(_))
    ));
    assert!(matches!(
        workspace
            .manage_session(1, SESSION, SessionChange::Delete)
            .await,
        Err(WorkspaceError::NotSent(_))
    ));
    assert_eq!(client.calls().len(), 1);
    assert_eq!(
        operation(&client.calls()[0]).diagnostic_name,
        "session.remove"
    );
}
