use std::ops::Bound;
use ycoding_schema::{JsonValue, parse_json};
use ycoding_store::{
    Catalog, Metadata, Options, Store, TableDeclaration, TableSpec, project, session,
};

const SAVED_LIMIT: usize = 128 * 1024 * 1024;
const NOTE: &str = "[YCoding left out ";

const CATALOG: Catalog = Catalog::new(
    1,
    &[
        TableDeclaration::of::<project::ProjectTable>(),
        TableDeclaration::of::<project::WorkspaceTable>(),
        TableDeclaration::of::<project::DirectoryTable>(),
        TableDeclaration::of::<project::PermissionTable>(),
        TableDeclaration::of::<ycoding_store::database_format::MigrationTable>(),
        TableDeclaration::of::<ycoding_store::database_format::DatabaseFormatTable>(),
        TableDeclaration::of::<session::SequenceTable>(),
        TableDeclaration::of::<session::EventTable>(),
        TableDeclaration::of::<session::SessionTable>(),
        TableDeclaration::of::<session::MessageTable>(),
        TableDeclaration::of::<session::TranscriptRowTable>(),
        TableDeclaration::of::<session::TranscriptBodyTable>(),
        TableDeclaration::of::<session::TranscriptCheckpointTable>(),
        TableDeclaration::of::<session::PendingTable>(),
        TableDeclaration::of::<session::AdmissionReceiptTable>(),
        TableDeclaration::of::<session::TodoTable>(),
        TableDeclaration::of::<session::TodoStateTable>(),
        TableDeclaration::of::<session::FileChangeTable>(),
        TableDeclaration::of::<session::TaskTable>(),
        TableDeclaration::of::<session::NotificationTable>(),
        TableDeclaration::of::<session::ManifestTable>(),
        TableDeclaration::of::<session::JobTable>(),
        TableDeclaration::of::<session::RevisionTable>(),
        TableDeclaration::of::<session::ContextStateTable>(),
        TableDeclaration::of::<session::ExclusionTable>(),
        TableDeclaration::of::<session::InstructionEntryTable>(),
        TableDeclaration::of::<session::InstructionBlobTable>(),
        TableDeclaration::of::<session::InstructionStateTable>(),
        TableDeclaration::of::<ycoding_store::resources::CredentialTable>(),
        TableDeclaration::of::<ycoding_store::resources::KvTable>(),
        TableDeclaration::of::<ycoding_store::resources::ShellTable>(),
        TableDeclaration::of::<ycoding_store::resources::ConsentTable>(),
        TableDeclaration::of::<ycoding_store::resources::MigrationTable>(),
        TableDeclaration::of::<ycoding_store::resources::SequenceTable>(),
        TableDeclaration::of::<ycoding_store::resources::ContinuationGenerationTable>(),
        TableDeclaration::of::<ycoding_store::resources::ContinuationTable>(),
        TableDeclaration::of::<ycoding_store::resources::StateBlobTable>(),
        TableDeclaration::of::<ycoding_store::resources::StateLinkTable>(),
        TableDeclaration::of::<ycoding_store::resources::RequestTable>(),
        TableDeclaration::of::<ycoding_store::resources::UsageTable>(),
        TableDeclaration::of::<ycoding_store::resources::LatencyTable>(),
        TableDeclaration::of::<ycoding_store::analytics::DeliveryTable>(),
        TableDeclaration::of::<ycoding_store::analytics::IntentTable>(),
        TableDeclaration::of::<ycoding_store::coordination::GroupTable>(),
        TableDeclaration::of::<ycoding_store::coordination::MemberTable>(),
    ],
);

fn root() -> project::Project {
    project::Project {
        id: "p".into(),
        worktree: "/p".into(),
        vcs: None,
        name: None,
        icon_url: None,
        icon_url_override: None,
        icon_color: None,
        time_created: 0,
        time_updated: 0,
        time_initialized: None,
        sandboxes: vec![],
        commands: None,
    }
}

fn record(id: &str) -> session::Session {
    session::Session {
        id: id.into(),
        project_id: "p".into(),
        workspace_id: None,
        parent_id: None,
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: "".into(),
        path: None,
        title: "title".into(),
        cost: -0.0,
        tokens_input: -1,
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
        time_created: i64::MIN,
        time_updated: i64::MAX,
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

fn store() -> Store {
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([2; 16], 1)).unwrap();
    store
        .submit(|tx| {
            project::ProjectTable::put(tx, &root())?;
            session::SessionTable::insert(tx, &record("s"))
        })
        .unwrap()
        .wait()
        .unwrap();
    store
}

fn image(name: &str, units: usize) -> String {
    format!(
        r#"{{"type":"file","uri":"data:image/png;base64,{}","mime":"image/png","name":"{name}"}}"#,
        "A".repeat(units)
    )
}

fn assistant(parts: &str) -> session::Message {
    session::Message {
        id: "msg_large".into(),
        session_id: "s".into(),
        type_: "assistant".into(),
        seq: 3,
        time_created: 5,
        time_updated: 6,
        data: parse_json(&format!(
            r#"{{"time":{{"created":1}},"agent":"build","model":{{"providerID":"local","id":"test"}},"tokens":{{"input":7,"output":9,"reasoning":0,"cache":{{"read":0,"write":0}}}},"content":[{{"type":"tool","id":"call_1","name":"edit","state":{{"status":"completed","input":{{}},"content":[],"structured":{{}}}},"time":{{"created":1,"completed":2}}}},{parts}]}}"#
        ))
        .unwrap(),
    }
}

fn saved(store: &Store, message: &session::Message) -> session::Message {
    let row = message.clone();
    store
        .submit(move |tx| session::MessageTable::insert(tx, &row))
        .unwrap()
        .wait()
        .unwrap();
    let read = store
        .snapshot()
        .unwrap()
        .get::<session::MessageTable>(&session::MessageTable::primary_key(message))
        .unwrap()
        .unwrap();
    read.info().unwrap();
    read
}

fn field<'a>(value: &'a JsonValue, name: &str) -> &'a JsonValue {
    let JsonValue::Object(object) = value else {
        panic!("not an object");
    };
    object.get(&name.into()).unwrap()
}

fn part(message: &session::Message, index: usize) -> &JsonValue {
    let JsonValue::Array(parts) = field(&message.data, "content") else {
        panic!("no content");
    };
    &parts[index]
}

fn text<'a>(value: &'a JsonValue, name: &str) -> &'a str {
    let JsonValue::String(text) = field(value, name) else {
        panic!("not a string");
    };
    text.as_str().unwrap()
}

#[test]
fn a_message_above_the_saving_limit_is_saved_with_only_its_longest_text_shortened() {
    let store = store();
    let original = assistant(&format!(
        r#"{{"type":"text","text":"{}"}},{{"type":"text","text":"{}"}}"#,
        "a".repeat(40 * 1024 * 1024),
        "b".repeat(30 * 1024 * 1024)
    ));
    let read = saved(&store, &original);

    let longest = text(part(&read, 1), "text");
    let (kept, note) = longest.split_once('\n').unwrap();
    assert_eq!(kept.len(), 512 * 1024);
    assert!(kept.bytes().all(|byte| byte == b'a'));
    assert_eq!(
        note,
        "[YCoding left out 79 MB here: this message was too large to keep]"
    );
    assert_eq!(part(&read, 2), part(&original, 2));
    assert_eq!(part(&read, 0), part(&original, 0));
    assert_eq!(field(&read.data, "tokens"), field(&original.data, "tokens"));
    assert!(session::MessageTable::logical_size(&original).unwrap() <= SAVED_LIMIT + 1);

    let snapshot = store.snapshot().unwrap();
    for index in session::MessageTable::INDEXES {
        let key = session::MessageTable::index_key(index, &original)
            .unwrap()
            .unwrap();
        let found = snapshot
            .index::<session::MessageTable>(index.name, &key, None, 2)
            .unwrap();
        assert_eq!(found.len(), 1, "{}", index.name);
        assert_eq!(found[0].id, original.id);
    }
}

#[test]
fn images_that_are_too_large_together_are_replaced_whole_and_never_cut() {
    let store = store();
    let original = assistant(&format!(
        r#"{{"type":"tool","id":"call_2","name":"read","state":{{"status":"completed","input":{{}},"content":[{},{},{}],"structured":{{}}}},"time":{{"created":1,"completed":2}}}}"#,
        image("one.png", 24 * 1024 * 1024),
        image("two.png", 24 * 1024 * 1024),
        image("three.png", 24 * 1024 * 1024)
    ));
    let read = saved(&store, &original);

    let images = |message: &session::Message| {
        let JsonValue::Array(images) = field(field(part(message, 1), "state"), "content") else {
            panic!("no tool content");
        };
        images.clone()
    };
    let (kept, left) = (images(&read), images(&original));
    for image in &kept[..2] {
        assert_eq!(text(image, "type"), "text");
        assert!(text(image, "text").starts_with(NOTE));
    }
    assert_eq!(kept[2], left[2]);
}

#[test]
fn a_message_below_the_saving_limit_is_saved_unchanged() {
    let store = store();
    let original = assistant(&format!(
        r#"{{"type":"text","text":"{}"}}"#,
        "a".repeat(60 * 1024 * 1024)
    ));
    assert_eq!(saved(&store, &original), original);
}

#[test]
fn oversized_events_and_pending_inputs_are_shortened_and_stay_listed() {
    let store = store();
    let data = parse_json(&format!(
        r#"{{"sessionID":"s","text":"{}"}}"#,
        "a".repeat(70 * 1024 * 1024)
    ))
    .unwrap();
    let pending = session::Pending {
        id: "msg_pending".into(),
        session_id: "s".into(),
        type_: "user".into(),
        data: data.clone(),
        delivery: Some("steer".into()),
        admitted_seq: 1,
        time_created: 1,
    };
    let event = session::Event {
        id: "evt_large".into(),
        aggregate_id: "s".into(),
        seq: 0,
        created: 1,
        type_: "session.synthetic.1".into(),
        data,
    };
    let (row, fact) = (pending.clone(), event.clone());
    store
        .submit(move |tx| {
            session::PendingTable::insert(tx, &row)?;
            session::SequenceTable::put(
                tx,
                &session::Sequence {
                    aggregate_id: "s".into(),
                    seq: 0,
                    owner_id: None,
                },
            )?;
            session::EventTable::insert(tx, &fact)
        })
        .unwrap()
        .wait()
        .unwrap();

    let snapshot = store.snapshot().unwrap();
    let pendings = snapshot
        .scan::<session::PendingTable>(Bound::Unbounded, Bound::Unbounded, 2)
        .unwrap();
    let events = snapshot
        .scan::<session::EventTable>(Bound::Unbounded, Bound::Unbounded, 2)
        .unwrap();
    for data in [&pendings[0].data, &events[0].data] {
        assert_eq!(text(data, "sessionID"), "s");
        assert!(text(data, "text").ends_with("this message was too large to keep]"));
    }
    assert!(session::PendingTable::logical_size(&pending).unwrap() <= SAVED_LIMIT + 1);
    assert!(session::EventTable::logical_size(&event).unwrap() <= SAVED_LIMIT + 1);
}

#[test]
fn the_transcript_copy_of_an_oversized_message_is_saved_shortened_in_the_same_write() {
    let store = store();
    let original = assistant(&format!(
        r#"{{"type":"text","text":"{}"}}"#,
        "a".repeat(70 * 1024 * 1024)
    ));
    let read = saved(&store, &original);

    let snapshot = store.snapshot().unwrap();
    let rows = snapshot
        .scan::<session::TranscriptRowTable>(Bound::Unbounded, Bound::Unbounded, 2)
        .unwrap();
    let bodies = snapshot
        .scan::<session::TranscriptBodyTable>(Bound::Unbounded, Bound::Unbounded, 2)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].bytes < 2 * 1024 * 1024);
    let body = session::Message {
        data: bodies[0].data.clone().unwrap(),
        ..read.clone()
    };
    assert_eq!(text(part(&body, 1), "text"), text(part(&read, 1), "text"));
}

#[test]
fn a_cut_raw_tool_input_stays_a_json_object_and_prompt_files_are_kept() {
    let store = store();
    let original = assistant(&format!(
        r#"{{"type":"tool","id":"call_2","name":"write","state":{{"status":"streaming","input":"{{\"content\":\"{}"}},"time":{{"created":1}}}}"#,
        "a".repeat(70 * 1024 * 1024)
    ));
    let read = saved(&store, &original);
    let JsonValue::Object(input) =
        parse_json(text(field(part(&read, 1), "state"), "input")).unwrap()
    else {
        panic!("the input is not an object");
    };
    assert!(input.get(&"omitted".into()).is_some());

    let prompt = session::Message {
        id: "msg_prompt".into(),
        type_: "user".into(),
        seq: 4,
        data: parse_json(&format!(
            r#"{{"text":"{}","files":[{{"content":{{"type":"managed","digest":"{digest}","bytes":3,"path":"attachments/sha256/aa/{digest}"}},"mime":"image/png"}}],"time":{{"created":1}}}}"#,
            "a".repeat(70 * 1024 * 1024),
            digest = "a".repeat(64),
        ))
        .unwrap(),
        ..original
    };
    let read = saved(&store, &prompt);
    assert_eq!(field(&read.data, "files"), field(&prompt.data, "files"));
}
