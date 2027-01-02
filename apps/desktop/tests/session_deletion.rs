mod workspace_support;

use maitake_sync::WaitQueue;
use serde_json::json;
use std::sync::Arc;
use workspace_support::{Script, get, json_domain, operation, request_data, success};
use ycoding_desktop::{Workspace, WorkspaceError, application::SessionChange};

const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";

#[cfg(unix)]
#[compio::test]
#[ignore = "requires YCODING_TEST_BIN_DIR with the locally built runtime and TUI"]
async fn native_deletion_reconnects_to_a_disposable_runtime_and_preserves_the_fork() {
    use ring::rand::{SecureRandom, SystemRandom};
    use std::{
        io::{BufRead, BufReader},
        os::unix::fs::DirBuilderExt,
        path::PathBuf,
        process::{Child, Command, Stdio},
    };
    use ycoding_desktop::client::{Cancellation, ClientFactory, Endpoint, NativeClientFactory};

    struct Private(PathBuf, Option<Child>);
    impl Drop for Private {
        fn drop(&mut self) {
            if let Some(mut server) = self.1.take() {
                drop(server.stdin.take());
                let _ = server.wait();
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let bin = PathBuf::from(std::env::var_os("YCODING_TEST_BIN_DIR").unwrap());
    assert!(bin.is_absolute());
    let mut bytes = [0; 32];
    SystemRandom::new().fill(&mut bytes).unwrap();
    let password = bytes.iter().fold(String::new(), |mut text, b| {
        use std::fmt::Write;
        write!(text, "{b:02x}").unwrap();
        text
    });
    let home = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("desktop-delete-{}", std::process::id()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&home)
        .unwrap();
    let mut private = Private(home.clone(), None);
    let command = |name: &str| {
        let mut cmd = Command::new(bin.join(name));
        cmd.env_clear()
            .current_dir(&home)
            .env("HOME", &home)
            .env("CFFIXED_USER_HOME", &home)
            .env("TMPDIR", &home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_STATE_HOME", home.join("state"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("YCODING_PASSWORD", &password)
            .env("YCODING_DISABLE_MODELS_FETCH", "true")
            .env("YCODING_DISABLE_AUTOUPDATE", "true")
            .env("YCODING_DISABLE_UPDATE_CHECK", "true")
            .env("YCODING_CONFIG_PROJECT_DISABLE", "true");
        cmd
    };
    let runtime = || command("ycoding-runtime");
    let paths = runtime().arg("--paths").output().unwrap();
    assert!(paths.status.success());
    let paths: serde_json::Value = serde_json::from_slice(&paths.stdout).unwrap();
    for key in ["config", "data", "state", "cache"] {
        assert!(
            PathBuf::from(paths[key].as_str().unwrap()).starts_with(home.canonicalize().unwrap())
        );
    }
    let workspace = Workspace::default().with_deletion_journal(&home.join("preferences.json"));
    let journal = home.join("pending-deletions.json");
    let mut pair = None;
    for revision in 1..=2 {
        let server = private.1.insert(
            runtime()
                .args(["serve", "--stdio", "--port", "0", "--hostname", "127.0.0.1"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut line = String::new();
        BufReader::new(server.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        let ready: serde_json::Value = serde_json::from_str(&line).unwrap();
        let origin = ready["url"].as_str().unwrap();
        assert!(origin.starts_with("http://127.0.0.1:"));
        let endpoint = Endpoint::Explicit {
            origin: origin.parse().unwrap(),
            password: Some(password.clone()),
        };
        let connection = NativeClientFactory::new()
            .acquire(&endpoint, Cancellation::default())
            .await
            .unwrap();
        assert_eq!(connection.health.pid, server.id());
        workspace
            .connect(revision, connection.client.clone())
            .unwrap();
        if revision == 1 {
            let result = command("ycoding-tui")
                .args(["api", "session.create", "--server", origin])
                .output()
                .unwrap();
            assert!(result.status.success());
            let row: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
            let id = row["data"]["id"].as_str().unwrap();
            let fork = workspace
                .manage_session(revision, id, SessionChange::Fork(None))
                .await
                .unwrap()
                .value
                .unwrap();
            assert_ne!(id, fork.id);
            workspace
                .manage_session(revision, id, SessionChange::RemoveFromWorkspace)
                .await
                .unwrap();
            assert!(workspace.session(id).await.unwrap().value.removed.is_some());
            workspace
                .manage_session(revision, id, SessionChange::Unarchive)
                .await
                .unwrap();
            assert!(workspace.session(id).await.unwrap().value.removed.is_none());
            assert!(!journal.exists());
            std::fs::create_dir(&journal).unwrap();
            assert!(matches!(
                workspace
                    .manage_session(revision, id, SessionChange::Delete)
                    .await,
                Err(WorkspaceError::NotSent(_))
            ));
            assert_eq!(workspace.session(id).await.unwrap().value.id, id);
            std::fs::remove_dir(&journal).unwrap();
            workspace
                .manage_session(revision, id, SessionChange::Delete)
                .await
                .unwrap();
            assert_eq!(std::fs::read(&journal).unwrap(), b"[]");
            pair = Some((id.to_owned(), fork.id));
        }
        let (id, fork) = pair.as_ref().unwrap();
        assert!(matches!(
            workspace.session(id).await,
            Err(WorkspaceError::SessionRemoved)
        ));
        assert_eq!(&workspace.session(fork).await.unwrap().value.id, fork);
        workspace.disconnect();
        connection.client.close().await.unwrap();
        drop(server.stdin.take());
        assert!(server.wait().unwrap().success());
        private.1.take();
    }
}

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
