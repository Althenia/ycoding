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
    let wire = request_data(&calls[0]);
    let params = get(&wire, "params");
    let ycoding_protocol::domain_json::Domain::Text(command) = get(params, "commandID") else {
        panic!("missing removal command ID")
    };
    assert!((1..=128).contains(&command.len()));
    assert_eq!(
        params,
        &json_domain(json!({"sessionID":SESSION,"commandID":String::from_utf16(command).unwrap()}))
    );
    assert!(
        matches!(calls[0].scope.target.as_ref(),Some(ycoding_protocol::v5::scope::Target::Session(id)) if id==SESSION)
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

#[compio::test]
async fn repeated_delete_while_awaiting_confirmation_sends_one_request() {
    let entered = Arc::new(WaitQueue::new());
    let finish = Arc::new(WaitQueue::new());
    let client = Script::new({
        let (entered, finish) = (entered.clone(), finish.clone());
        let count = std::sync::atomic::AtomicUsize::new(0);
        move |request| {
            let first = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            let (entered, finish) = (entered.clone(), finish.clone());
            Box::pin(async move {
                if first {
                    entered.wake();
                    let _ = finish.wait().await;
                }
                Ok(success(request, json!({"data":{}})))
            })
        }
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let deleting = compio::runtime::spawn({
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
    let second = workspace
        .manage_session(1, SESSION, SessionChange::Delete)
        .await;
    finish.wake();
    deleting.await.unwrap().unwrap();
    assert!(matches!(second, Err(WorkspaceError::NotSent(_))));
    assert_eq!(client.calls().len(), 1);
}

#[compio::test]
async fn reversible_changes_keep_their_wire_contract_and_never_issue_delete() {
    let client =
        Script::new(|request| Box::pin(async move { Ok(success(request, json!({"data":{}}))) }));
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    for change in [
        SessionChange::Archive,
        SessionChange::Unarchive,
        SessionChange::RemoveFromWorkspace,
        SessionChange::Unarchive,
    ] {
        workspace.manage_session(1, SESSION, change).await.unwrap();
    }
    let calls = client.calls();
    assert_eq!(calls.len(), 4);
    for (index, call) in calls.iter().enumerate() {
        assert_eq!(
            operation(call).diagnostic_name,
            if index % 2 == 0 {
                "session.archive"
            } else {
                "session.unarchive"
            }
        );
        let mut expected = json!({"params":{"sessionID":SESSION}});
        if index == 2 {
            expected["payload"] = json!({"removed":true});
        }
        workspace_support::assert_request_data(call, expected);
    }
}

#[compio::test]
async fn a_retry_after_a_lost_reply_uses_the_original_command_for_only_that_session() {
    let n = std::sync::atomic::AtomicUsize::new(0);
    let client = Script::new(move |request| {
        let first = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        Box::pin(async move {
            assert_eq!(operation(&request).diagnostic_name, "session.remove");
            if first {
                return Err(ycoding_desktop::client::ClientError::Unavailable);
            }
            Ok(success(request, json!({"data":{}})))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    assert!(matches!(
        workspace
            .manage_session(1, SESSION, SessionChange::Delete)
            .await,
        Err(WorkspaceError::NotConfirmed(_))
    ));
    workspace
        .manage_session(1, SESSION, SessionChange::Delete)
        .await
        .unwrap();
    workspace
        .manage_session(1, "ses_other", SessionChange::Delete)
        .await
        .unwrap();
    let calls = client.calls();
    assert_eq!(calls.len(), 3);
    let command = |i: usize| get(get(&request_data(&calls[i]), "params"), "commandID").clone();
    assert_eq!(command(0), command(1));
    assert_ne!(command(1), command(2));
}
