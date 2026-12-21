use ycoding_core::session::{lifecycle::Change, store::Service};
use ycoding_schema::session;
use ycoding_store::session::{Todo, TodoTable};

#[path = "autonomy_support/mod.rs"]
mod support;

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn events(sessions: &Service, session: &str) -> usize {
    sessions.log(&id(session), None, 100).unwrap().events.len()
}

#[compio::test]
async fn archive_and_unarchive_toggle_the_archived_time_and_ignore_repeats() {
    let store = support::store();
    let sessions = Service::new(store.client());
    let archived =
        |sessions: &Service| sessions.get(&id("ses_one")).unwrap().unwrap().time.archived;

    assert!(
        sessions
            .change(&id("ses_one"), Change::Archive)
            .await
            .unwrap()
    );
    assert!(archived(&sessions).is_some());
    assert!(
        sessions
            .change(&id("ses_one"), Change::Archive)
            .await
            .unwrap()
    );
    assert_eq!(events(&sessions, "ses_one"), 1);

    assert!(
        sessions
            .change(&id("ses_one"), Change::Unarchive)
            .await
            .unwrap()
    );
    assert!(archived(&sessions).is_none());
    assert!(
        sessions
            .change(&id("ses_one"), Change::Unarchive)
            .await
            .unwrap()
    );
    assert_eq!(events(&sessions, "ses_one"), 2);
    assert_eq!(events(&sessions, "ses_two"), 0);
}

#[compio::test]
async fn pin_and_unpin_toggle_the_pinned_time_and_ignore_repeats() {
    let store = support::store();
    let sessions = Service::new(store.client());
    let pinned = |sessions: &Service| sessions.get(&id("ses_one")).unwrap().unwrap().time.pinned;

    assert!(sessions.change(&id("ses_one"), Change::Pin).await.unwrap());
    assert!(pinned(&sessions).is_some());
    assert!(sessions.change(&id("ses_one"), Change::Pin).await.unwrap());
    assert_eq!(events(&sessions, "ses_one"), 1);

    assert!(
        sessions
            .change(&id("ses_one"), Change::Unpin)
            .await
            .unwrap()
    );
    assert!(pinned(&sessions).is_none());
    assert!(
        sessions
            .change(&id("ses_one"), Change::Unpin)
            .await
            .unwrap()
    );
    assert_eq!(events(&sessions, "ses_one"), 2);
}

#[compio::test]
async fn duplicate_pin_leaves_the_file_unchanged_and_pin_follows_a_queued_unpin() {
    use std::{future::Future, pin::pin, sync::mpsc, task::Context, task::Waker, time::Duration};
    use ycoding_store::{
        Metadata, Options, Store,
        native::{DatabaseKind, catalog},
        project::{Project, ProjectTable},
        session::SessionTable,
    };

    let path =
        std::env::temp_dir().join(format!("ycoding-session-pin-{}.redb", std::process::id()));
    let catalog = catalog(DatabaseKind::Core);
    let store =
        Store::initialize(&path, Options::core(), catalog, Metadata::new([7; 16], 1)).unwrap();
    store
        .submit(|tx| {
            let session = support::record("ses_one");
            ProjectTable::insert(
                tx,
                &Project {
                    id: session.project_id.clone(),
                    worktree: session.directory.clone(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            SessionTable::insert(tx, &session)
        })
        .unwrap()
        .wait()
        .unwrap();
    let session = id("ses_one");
    let pinned = |sessions: &Service| sessions.get(&session).unwrap().unwrap().time.pinned;
    let mut sessions = Service::new(store.client());
    assert!(sessions.change(&session, Change::Pin).await.unwrap());
    let first_pin = pinned(&sessions).unwrap();
    let file_before = std::fs::read(&path).unwrap();
    assert!(sessions.change(&session, Change::Pin).await.unwrap());
    assert_eq!(pinned(&sessions), Some(first_pin));
    assert_eq!(events(&sessions, "ses_one"), 1);
    assert!(std::fs::read(&path).unwrap() == file_before);

    let (started, entered) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let writer = store
        .submit(move |_| {
            started.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(())
        })
        .unwrap();
    entered.recv_timeout(Duration::from_secs(10)).unwrap();
    {
        let mut unpin = pin!(sessions.change(&session, Change::Unpin));
        let mut pin = pin!(sessions.change(&session, Change::Pin));
        let mut context = Context::from_waker(Waker::noop());
        assert!(unpin.as_mut().poll(&mut context).is_pending());
        assert!(pin.as_mut().poll(&mut context).is_pending());
        release.send(()).unwrap();
        writer.await.unwrap();
        assert!(unpin.await.unwrap());
        assert!(pin.await.unwrap());
    }
    let repinned = pinned(&sessions).unwrap();
    let history = sessions.log(&session, None, 100).unwrap();
    assert_eq!(history.events.len(), 3);
    store.shutdown().unwrap();

    let store = Store::open(&path, Options::core(), catalog).unwrap();
    sessions = Service::new(store.client());
    assert_eq!(pinned(&sessions), Some(repinned));
    assert_eq!(sessions.log(&session, None, 100).unwrap(), history);
    assert!(sessions.change(&session, Change::Unpin).await.unwrap());
    store.shutdown().unwrap();

    let store = Store::open(&path, Options::core(), catalog).unwrap();
    sessions = Service::new(store.client());
    assert!(pinned(&sessions).is_none());
    assert_eq!(events(&sessions, "ses_one"), 4);
    store.shutdown().unwrap();
    std::fs::remove_file(path).unwrap();
}

#[compio::test]
async fn rename_replaces_the_title_and_always_records_an_event() {
    let store = support::store();
    let sessions = Service::new(store.client());
    let title = |sessions: &Service| sessions.get(&id("ses_one")).unwrap().unwrap().title;

    assert!(
        sessions
            .change(&id("ses_one"), Change::Rename("Renamed".into()))
            .await
            .unwrap()
    );
    assert_eq!(title(&sessions), "Renamed".into());
    assert!(
        sessions
            .change(&id("ses_one"), Change::Rename("Renamed".into()))
            .await
            .unwrap()
    );
    assert_eq!(events(&sessions, "ses_one"), 2);
    assert_eq!(
        sessions.get(&id("ses_two")).unwrap().unwrap().title,
        "Test".into()
    );
}

#[compio::test]
async fn changes_to_an_unknown_session_report_it_missing_and_record_nothing() {
    let store = support::store();
    let sessions = Service::new(store.client());

    for change in [
        Change::Archive,
        Change::RemoveFromWorkspace,
        Change::Unarchive,
        Change::Pin,
        Change::Unpin,
        Change::Rename("x".into()),
    ] {
        assert!(!sessions.change(&id("ses_missing"), change).await.unwrap());
    }
    assert!(sessions.get(&id("ses_missing")).unwrap().is_none());
}

#[compio::test]
async fn todo_primary_pages_do_not_double_read_or_truncate_large_owners() {
    let store = support::store();
    let service = Service::new(store.client());
    store
        .submit(|tx| {
            for position in (0..260).rev() {
                TodoTable::insert(
                    tx,
                    &Todo {
                        session_id: "ses_one".into(),
                        content: format!("item {position}").into(),
                        status: "pending".into(),
                        priority: "medium".into(),
                        position,
                        time_created: 1,
                        time_updated: 1,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let read = store.read_statement(270);
    let rows = Service::new(read.client().clone())
        .todos(&id("ses_one"))
        .unwrap();
    assert_eq!(rows.len(), 260);
    assert_eq!(rows[128].content.as_str(), Some("item 128"));
    assert_eq!(
        service.todos_staged_async(&id("ses_one")).await.unwrap(),
        rows
    );
}

#[compio::test]
async fn todos_come_back_in_position_order_for_one_session_only() {
    let store = support::store();
    let sessions = Service::new(store.client());
    store
        .submit(|tx| {
            for (session, position, content) in [
                ("ses_one", 1, "second"),
                ("ses_one", 0, "first"),
                ("ses_two", 0, "elsewhere"),
            ] {
                TodoTable::insert(
                    tx,
                    &Todo {
                        session_id: session.into(),
                        content: content.into(),
                        status: "in_progress".into(),
                        priority: "high".into(),
                        position,
                        time_created: 1,
                        time_updated: 1,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();

    let todos = sessions.todos(&id("ses_one")).unwrap();

    assert_eq!(
        todos
            .iter()
            .map(|todo| todo.content.as_str().unwrap())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert_eq!(todos[0].status.as_str(), Some("in_progress"));
    assert_eq!(todos[0].priority.as_str(), Some("high"));
    assert!(sessions.todos(&id("ses_missing")).unwrap().is_empty());
}

#[compio::test]
async fn remove_from_workspace_marks_archive_subtype_persists_across_reload_and_unarchive_clears_both()
 {
    use ycoding_store::{
        KeyPart, Metadata, Options, Store,
        native::{DatabaseKind, catalog},
        project::{Project, ProjectTable},
        session::SessionTable,
        tuple_key,
    };

    let path = std::env::temp_dir().join(format!(
        "ycoding-session-remove-workspace-{}.redb",
        std::process::id()
    ));
    let catalog = catalog(DatabaseKind::Core);
    let store =
        Store::initialize(&path, Options::core(), catalog, Metadata::new([8; 16], 1)).unwrap();
    store
        .submit(|tx| {
            let one = support::record("ses_one");
            let two = support::record("ses_two");
            ProjectTable::insert(
                tx,
                &Project {
                    id: one.project_id.clone(),
                    worktree: one.directory.clone(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            SessionTable::insert(tx, &one)?;
            SessionTable::insert(tx, &two)
        })
        .unwrap()
        .wait()
        .unwrap();

    let one = id("ses_one");
    let two = id("ses_two");
    let sessions = Service::new(store.client());

    assert!(
        sessions
            .change(&one, Change::RemoveFromWorkspace)
            .await
            .unwrap()
    );
    let removed_info = sessions.get(&one).unwrap().unwrap();
    assert!(removed_info.time.archived.is_some());
    assert!(removed_info.time.removed.is_some());
    assert_eq!(events(&sessions, "ses_one"), 1);

    assert!(
        sessions
            .change(&one, Change::RemoveFromWorkspace)
            .await
            .unwrap()
    );
    assert!(sessions.change(&one, Change::Archive).await.unwrap());
    assert_eq!(events(&sessions, "ses_one"), 1);
    assert_eq!(
        sessions.get(&one).unwrap().unwrap().time.removed,
        removed_info.time.removed
    );

    assert!(sessions.change(&two, Change::Archive).await.unwrap());
    let regular_archived = sessions.get(&two).unwrap().unwrap();
    assert!(regular_archived.time.archived.is_some());
    assert!(regular_archived.time.removed.is_none());
    assert!(
        sessions
            .change(&two, Change::RemoveFromWorkspace)
            .await
            .unwrap()
    );
    let upgraded = sessions.get(&two).unwrap().unwrap();
    assert_eq!(upgraded.time.archived, regular_archived.time.archived);
    assert!(upgraded.time.removed.is_some());
    assert_eq!(events(&sessions, "ses_two"), 2);

    drop(sessions);
    store.shutdown().unwrap();

    let store = Store::open(&path, Options::core(), catalog).unwrap();
    let sessions = Service::new(store.client());
    let reloaded_one = sessions.get(&one).unwrap().unwrap();
    assert_eq!(reloaded_one.time.archived, removed_info.time.archived);
    assert_eq!(reloaded_one.time.removed, removed_info.time.removed);
    let row_one = store
        .client()
        .snapshot()
        .unwrap()
        .get::<SessionTable>(&tuple_key(&[KeyPart::String(one.as_lossless())]))
        .unwrap()
        .unwrap();
    assert_eq!(
        row_one.time_removed,
        removed_info.time.removed.map(|ts| ts.epoch_millis())
    );

    assert!(sessions.change(&one, Change::Unarchive).await.unwrap());
    let restored = sessions.get(&one).unwrap().unwrap();
    assert!(restored.time.archived.is_none());
    assert!(restored.time.removed.is_none());
    assert_eq!(events(&sessions, "ses_one"), 2);

    let deleted = sessions.remove(&two).await.unwrap();
    assert_eq!(deleted, vec![two.clone()]);
    assert!(
        !sessions
            .change(&two, Change::RemoveFromWorkspace)
            .await
            .unwrap()
    );
    assert!(!sessions.change(&two, Change::Unarchive).await.unwrap());
    assert!(sessions.get(&two).unwrap().is_none());

    drop(sessions);
    store.shutdown().unwrap();
    let _ = std::fs::remove_file(path);
}
