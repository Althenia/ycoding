use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use ycoding_core::{
    generation_activity,
    session::{revert, store::Service},
    ycoding_schema::{
        DomainEncode, JsonValue, parse_json, schema::RelativePath, session, session_message,
        snapshot,
    },
    ycoding_store::{
        Error, KeyPart, Metadata, Options, Store, TableSpec, native, project,
        session::{self as tables, transcript::MESSAGE},
        tuple_key,
    },
};

const DAMAGED: &str = "msg_b";

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn id() -> session::Id {
    session::Id::new("ses_one").unwrap()
}

fn message_id(value: &str) -> session_message::Id {
    session_message::Id::new(value).unwrap()
}

fn key(value: &str) -> Vec<u8> {
    tuple_key(&[KeyPart::String(&value.into())])
}

fn open(path: &std::path::Path) -> Store {
    Store::open(
        path,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
    )
    .unwrap()
}

fn stored(path: &std::path::Path, table: &str, key: &[u8]) -> Vec<u8> {
    let database = Database::open(path).unwrap();
    let read = database.begin_read().unwrap();
    let table = read
        .open_table(TableDefinition::<&[u8], &[u8]>::new(table))
        .unwrap();
    table.get(key).unwrap().unwrap().value().to_vec()
}

fn cut(path: &std::path::Path, table: &str, key: &[u8]) {
    let value = stored(path, table, key);
    let database = Database::open(path).unwrap();
    let write = database.begin_write().unwrap();
    write
        .open_table(TableDefinition::<&[u8], &[u8]>::new(table))
        .unwrap()
        .insert(key, &value[..value.len() / 2])
        .unwrap();
    write.commit().unwrap();
}

fn seed(name: &str) -> (Home, PathBuf) {
    let home = Home(
        std::env::temp_dir().join(format!("ycoding-unreadable-{name}-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(&home.0).unwrap();
    let path = home.0.join("core.redb");
    let store = Store::initialize(
        &path,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([9; 16], 1),
    )
    .unwrap();
    store
        .submit(|tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_one".into(),
                    worktree: "/project".into(),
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
            tables::SessionTable::insert(tx, &record())?;
            for (id, type_, seq, data) in [
                ("msg_a", "user", 1, r#"{"text":"one","time":{"created":1}}"#),
                (
                    DAMAGED,
                    "assistant",
                    2,
                    r#"{"agent":"build","model":{"id":"m","providerID":"p"},"content":[{"type":"text","id":"t","text":"two"}],"time":{"created":2,"completed":2}}"#,
                ),
                ("msg_c", "user", 3, r#"{"text":"three","time":{"created":3}}"#),
            ] {
                tables::MessageTable::insert(
                    tx,
                    &tables::Message {
                        id: id.into(),
                        session_id: "ses_one".into(),
                        type_: type_.into(),
                        seq,
                        time_created: seq,
                        time_updated: seq,
                        data: parse_json(data).unwrap(),
                    },
                )?;
            }
            Ok::<_, Error>(())
        })
        .unwrap()
        .wait()
        .unwrap();
    drop(store);
    (home, path)
}

fn record() -> tables::Session {
    tables::Session {
        id: "ses_one".into(),
        project_id: "prj_one".into(),
        workspace_id: None,
        parent_id: None,
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: "/project".into(),
        path: None,
        title: "Test".into(),
        cost: 0.0,
        tokens_input: 0,
        tokens_output: 0,
        tokens_reasoning: 0,
        tokens_cache_read: 0,
        tokens_cache_write: 0,
        revert: None,
        permission: None,
        autonomy: None,
        autonomy_revision: 0,
        orchestration_revision: 0,
        agent: None,
        model: None,
        profile_binding: None,
        daybreak: None,
        time_created: 1,
        time_updated: 1,
        time_archived: None,
        time_removed: None,
        time_active: None,
        time_pinned: None,
        time_suspended: None,
        usage_pruned_through: None,
        origin: None,
        scope: "bound".into(),
    }
}

fn damaged_message(name: &str) -> (Home, PathBuf) {
    let (home, path) = seed(name);
    cut(&path, tables::MessageTable::NAME, &key(DAMAGED));
    cut(
        &path,
        tables::TranscriptBodyTable::NAME,
        &tables::transcript_row_key(&"ses_one".into(), MESSAGE, 2),
    );
    (home, path)
}

fn text(message: &session_message::Info) -> String {
    let JsonValue::Object(fields) = message.encode() else {
        panic!()
    };
    let id = match fields.get(&"id".into()) {
        Some(JsonValue::String(id)) => id.as_str().unwrap().to_owned(),
        _ => panic!(),
    };
    match fields.get(&"error".into()) {
        Some(JsonValue::Object(error)) => match error.get(&"message".into()) {
            Some(JsonValue::String(message)) => format!("{id}: {}", message.as_str().unwrap()),
            _ => panic!(),
        },
        _ => id,
    }
}

fn shown() -> [&'static str; 3] {
    [
        "msg_a",
        "msg_b: Message msg_b can't be read. It is still stored.",
        "msg_c",
    ]
}

fn page(
    service: &Service,
    limit: usize,
    before: Option<&str>,
) -> Result<(Vec<String>, Option<String>), Error> {
    let page = service.snapshot(
        &id(),
        limit,
        before,
        &generation_activity::Service::new(0, 0),
    )?;
    Ok((
        page.messages.iter().map(|message| text(message)).collect(),
        page.before,
    ))
}

#[test]
fn the_page_shows_one_line_for_the_message_and_scrolling_back_passes_over_it() {
    let (_home, path) = damaged_message("page");
    let before = stored(&path, tables::MessageTable::NAME, &key(DAMAGED));
    let store = open(&path);
    let service = Service::new(store.client());
    assert_eq!(page(&service, 10, None).unwrap().0, shown());
    let mut cursor = None;
    let mut walked = Vec::new();
    for _ in 0..4 {
        let (messages, older) = page(&service, 1, cursor.as_deref()).unwrap();
        walked.splice(0..0, messages);
        cursor = older;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(walked, shown());
    assert_eq!(page(&service, 10, None).unwrap().0, shown());
    drop(service);
    drop(store);
    assert_eq!(
        stored(&path, tables::MessageTable::NAME, &key(DAMAGED)),
        before
    );
}

#[test]
fn a_rebuild_after_an_upgrade_finishes_and_keeps_the_line_in_place() {
    let (_home, path) = damaged_message("rebuild");
    let store = open(&path);
    let service = Service::new(store.client());
    store
        .submit(|tx| {
            tx.put::<tables::TranscriptRebuildTable>(&tables::TranscriptRebuild {
                message_after: None,
                session_after: None,
                messages_done: 0,
            })
        })
        .unwrap()
        .wait()
        .unwrap();
    let started = Instant::now();
    let messages = loop {
        match page(&service, 10, None) {
            Ok((messages, _)) => break messages,
            Err(error) => {
                assert!(started.elapsed() < Duration::from_secs(10), "{error:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    assert_eq!(messages, shown());
}

const NOTICES: i64 = 1_500;

fn long_session_before_an_upgrade(name: &str) -> (Home, PathBuf) {
    let (home, path) = seed(name);
    let store = open(&path);
    store
        .submit(|tx| tables::reserve_sequence(tx, &"ses_one".into(), 10))
        .unwrap()
        .wait()
        .unwrap();
    for start in (10..10 + NOTICES).step_by(250) {
        store
            .submit(move |tx| {
                for seq in start..start + 250 {
                    let mut message = tx
                        .get::<tables::MessageTable>(&key("msg_a"))?
                        .expect("seeded message");
                    message.id = format!("msg_long_{seq:06}").into();
                    message.seq = seq * 2;
                    tables::MessageTable::insert(tx, &message)?;
                    tables::EventTable::insert(
                        tx,
                        &tables::Event {
                            id: format!("evt_long_{seq:06}").into(),
                            aggregate_id: "ses_one".into(),
                            seq: seq * 2 + 1,
                            created: seq,
                            type_: "session.instructions.updated.2".into(),
                            data: parse_json(&format!(
                                r#"{{"sessionID":"ses_one","delta":{{"core/key":"{seq:064x}"}}}}"#
                            ))
                            .unwrap(),
                        },
                    )?;
                }
                tables::reserve_sequence(tx, &"ses_one".into(), (start + 250) * 2)
            })
            .unwrap()
            .wait()
            .unwrap();
    }
    drop(store);
    for message in [DAMAGED, "msg_long_000900"] {
        cut(&path, tables::MessageTable::NAME, &key(message));
    }
    cut(&path, tables::EventTable::NAME, &key("evt_long_000901"));
    let database = Database::open(&path).unwrap();
    let write = database.begin_write().unwrap();
    for table in [
        tables::TranscriptRowTable::NAME,
        tables::TranscriptBodyTable::NAME,
    ] {
        write
            .open_table(TableDefinition::<&[u8], &[u8]>::new(table))
            .unwrap()
            .retain(|_, _| false)
            .unwrap();
    }
    write.commit().unwrap();
    drop(database);
    (home, path)
}

fn everything(service: &Service) -> Result<Vec<String>, Error> {
    let mut found = Vec::new();
    let mut before = None;
    loop {
        let (messages, older) = page(service, 200, before.as_deref())?;
        found.splice(0..0, messages);
        let Some(older) = older else {
            return Ok(found);
        };
        before = Some(older);
    }
}

#[test]
fn an_upgrade_of_a_long_session_with_damage_continues_after_a_stop_and_pages_stay_small() {
    let (_home, path) = long_session_before_an_upgrade("long");
    let store = open(&path);
    store
        .submit(|tx| {
            tx.put::<tables::TranscriptRebuildTable>(&tables::TranscriptRebuild {
                message_after: None,
                session_after: None,
                messages_done: 0,
            })
        })
        .unwrap()
        .wait()
        .unwrap();
    let largest = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let measured = largest.clone();
    let observed = store.observe_projections(move |_, keys, _, _| {
        let rows = keys
            .iter()
            .filter(|(table, _)| *table == tables::TranscriptRowTable::NAME)
            .count();
        measured.fetch_max(rows, std::sync::atomic::Ordering::SeqCst);
        true
    });
    let service = Service::new(store.client());
    std::thread::sleep(Duration::from_millis(50));
    drop(observed);
    drop(service);
    store.shutdown().unwrap();

    let store = open(&path);
    let service = Service::new(store.client());
    let started = Instant::now();
    let expected = 3 + NOTICES as usize * 2 - 2;
    let found = loop {
        let sent = Instant::now();
        store.submit(|_| Ok(())).unwrap().wait().unwrap();
        assert!(
            sent.elapsed() < Duration::from_secs(1),
            "a foreground write waited for the upgrade"
        );
        match everything(&service) {
            Ok(found) if found.len() == expected => break found,
            other => {
                assert!(
                    started.elapsed() < Duration::from_secs(60),
                    "{:?}",
                    other.map(|found| found.len())
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    };
    assert_eq!(found[..3], shown());
    assert_eq!(
        found
            .iter()
            .filter(|line| line.contains("can't be read"))
            .count(),
        2
    );
    assert!(largest.load(std::sync::atomic::Ordering::SeqCst) <= 128);
    drop(service);
    store.shutdown().unwrap();

    let last = (9 + NOTICES) * 2 + 1;
    cut(
        &path,
        tables::TranscriptRowTable::NAME,
        &tables::transcript_row_key(&"ses_one".into(), tables::transcript::NOTICE, last - 4),
    );
    let store = open(&path);
    let read = store.read_statement(5_000);
    let service = Service::new(read.client().clone());
    let (newest, older) = page(&service, 20, None).unwrap();
    let mut expected = found[found.len() - 25..].to_vec();
    expected.remove(20);
    assert_eq!(newest, expected[expected.len() - 20..]);
    assert!(older.is_some());
    let rows = read.usage().tables[tables::TranscriptRowTable::NAME];
    assert!(rows <= 400, "one page read {rows} transcript rows");
}

#[test]
fn what_the_model_reads_leaves_the_message_out() {
    let (_home, path) = damaged_message("history");
    let store = open(&path);
    let service = Service::new(store.client());
    let read = |messages: Vec<session_message::Info>| messages.iter().map(text).collect::<Vec<_>>();
    assert_eq!(read(service.context(&id()).unwrap()), ["msg_a", "msg_c"]);
    assert_eq!(read(service.recent(&id(), 10).unwrap()), ["msg_a", "msg_c"]);
    assert_eq!(service.latest(&id(), "assistant").unwrap(), None);
}

#[test]
fn the_live_state_leaves_out_only_an_unreadable_todo() {
    let (_home, path) = seed("live");
    let store = open(&path);
    store
        .submit(|tx| {
            for (position, content) in [(0, "first"), (1, "second")] {
                tables::TodoTable::insert(
                    tx,
                    &tables::Todo {
                        session_id: "ses_one".into(),
                        content: content.into(),
                        status: "pending".into(),
                        priority: "low".into(),
                        position,
                        time_created: 1,
                        time_updated: 1,
                    },
                )?;
            }
            Ok::<_, Error>(())
        })
        .unwrap()
        .wait()
        .unwrap();
    drop(store);
    cut(
        &path,
        tables::TodoTable::NAME,
        &tuple_key(&[KeyPart::String(&"ses_one".into()), KeyPart::I64(0)]),
    );
    let store = open(&path);
    let capture =
        ycoding_core::session::live_state::capture(&store.snapshot().unwrap(), &id()).unwrap();
    assert_eq!(capture.todos.len(), 1);
}

#[test]
fn the_session_log_passes_over_an_unreadable_event() {
    let (_home, path) = seed("log");
    let store = open(&path);
    store
        .submit(|tx| {
            for number in 1..=3 {
                tables::append(
                    tx,
                    &tables::NewEvent {
                        id: format!("evt_{number}").into(),
                        aggregate_id: "ses_one".into(),
                        created: number,
                        type_: "session.revert.cleared.1".into(),
                        data: parse_json(r#"{"sessionID":"ses_one"}"#).unwrap(),
                    },
                    None,
                )?;
            }
            Ok::<_, Error>(())
        })
        .unwrap()
        .wait()
        .unwrap();
    drop(store);
    cut(&path, tables::EventTable::NAME, &key("evt_2"));
    let store = open(&path);
    let service = Service::new(store.client());
    let events = service.log(&id(), None, 10).unwrap().events;
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        [0, 2]
    );
}

struct Untouched;

impl revert::Snapshots for Untouched {
    fn capture(&self) -> Option<snapshot::Id> {
        None
    }

    fn files(
        &self,
        _: &snapshot::Id,
        _: &snapshot::Id,
    ) -> Result<Vec<RelativePath>, revert::SnapshotFailure> {
        Ok(Vec::new())
    }

    fn restore(&self, _: &[(RelativePath, snapshot::Id)]) -> Result<(), revert::SnapshotFailure> {
        Ok(())
    }

    fn diff(
        &self,
        _: &snapshot::Id,
        _: &snapshot::Id,
        _: &[RelativePath],
    ) -> Result<Vec<ycoding_core::ycoding_schema::file_diff::Info>, revert::SnapshotFailure> {
        Ok(Vec::new())
    }
}

#[compio::test]
async fn undo_refuses_with_a_reason_only_when_it_would_remove_the_message() {
    let (_home, path) = damaged_message("undo");
    let store = open(&path);
    let service = Service::new(store.client());
    let session = service
        .snapshot(&id(), 1, None, &generation_activity::Service::new(0, 0))
        .unwrap()
        .session;
    let stage = |to: &'static str| {
        let (service, session) = (service.clone(), session.clone());
        async move {
            revert::stage(&service, &Untouched, &session, &message_id(to), false, 10)
                .await
                .err()
                .map(|error| error.to_string())
        }
    };
    let refused = stage("msg_a").await.unwrap();
    assert!(refused.contains("can't be read"), "{refused}");
    let after = stage("msg_c").await;
    assert!(
        after
            .as_ref()
            .is_none_or(|error| !error.contains("can't be read")),
        "{after:?}"
    );
}

#[compio::test]
async fn fork_refuses_with_a_reason_only_when_it_would_copy_the_message() {
    let (_home, path) = damaged_message("fork");
    let store = open(&path);
    let service = Service::new(store.client());
    let refused = service.fork(&id(), None).await.unwrap_err();
    assert!(
        matches!(refused, Error::Rejected(reason) if reason.contains("can't be read")),
        "{refused:?}"
    );
    service
        .fork(&id(), Some(message_id("msg_a")))
        .await
        .unwrap();
}

#[test]
fn captured_changes_list_the_readable_messages() {
    let (_home, path) = damaged_message("captured");
    let store = open(&path);
    let service = Service::new(store.client());
    let inputs = service.captured_inputs(&id(), None, 10).unwrap().data;
    assert_eq!(
        inputs
            .iter()
            .map(|input| input.id.clone())
            .collect::<Vec<_>>(),
        [message_id("msg_a"), message_id("msg_c")]
    );
    let attribution = service.captured_attribution(&id(), 1 << 20, None).unwrap();
    assert!(
        attribution
            .items()
            .all(|input| input.id != message_id(DAMAGED))
    );
}
