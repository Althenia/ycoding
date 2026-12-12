use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use ycoding_core::{
    resources::attachment_store::{Error as AttachmentError, Store as AttachmentStore},
    session::store::Service,
};
use ycoding_schema::{
    DomainEncode, JsonValue, ObjectEncoder,
    prompt::{FileAttachment, ManagedAttachmentContent},
    session,
};
use ycoding_store::session::{
    AttachmentRetirementTable, Event, EventTable, Message, MessageTable, Sequence, SequenceTable,
    SessionTable,
};

#[path = "session_support/mod.rs"]
mod support;

#[path = "session_support/checkpoint.rs"]
mod checkpoint;

const DAY: i64 = 24 * 60 * 60 * 1000;
const NOW: i64 = 100 * DAY;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ycoding-attachment-retirement-gc-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn none() -> Vec<session::Id> {
    Vec::new()
}

fn file_array(content: &ManagedAttachmentContent) -> JsonValue {
    JsonValue::Array(vec![
        FileAttachment {
            content: content.clone(),
            mime: "text/plain".into(),
            name: None,
            description: None,
            mention: None,
        }
        .encode(),
    ])
}

fn message_with_attachment(
    id: &str,
    session_id: &str,
    seq: i64,
    time: i64,
    content: &ManagedAttachmentContent,
) -> Message {
    Message {
        id: id.into(),
        session_id: session_id.into(),
        type_: "user".into(),
        seq,
        time_created: time,
        time_updated: time,
        data: ObjectEncoder::new()
            .field("text", "attachment message")
            .field("files", &file_array(content))
            .finish(),
    }
}

fn admitted_event_with_attachment(
    id: &str,
    session_id: &str,
    seq: i64,
    time: i64,
    content: &ManagedAttachmentContent,
) -> Event {
    let input = ObjectEncoder::new()
        .field("type", "user")
        .field(
            "data",
            &ObjectEncoder::new()
                .field("text", "attachment event")
                .field("files", &file_array(content))
                .finish(),
        )
        .field("delivery", "steer")
        .finish();
    Event {
        id: id.into(),
        aggregate_id: session_id.into(),
        seq,
        created: time,
        type_: "session.input.admitted.1".into(),
        data: ObjectEncoder::new()
            .field("sessionID", session_id)
            .field("input", &input)
            .finish(),
    }
}

#[compio::test]
async fn compacted_history_pruning_unlinks_managed_blob_and_clears_retirement_row() {
    let temp = Temp::new();
    let attachments = AttachmentStore::new(temp.0.join("data")).unwrap();
    let content = attachments.import(b"compacted attachment payload").unwrap();
    let digest = content.digest.0.as_str().unwrap().to_owned();
    let blob_path = attachments.absolute_path(&content).unwrap();
    let shard_dir = blob_path.parent().unwrap().to_path_buf();
    assert!(blob_path.exists());

    let store = support::store();
    let service = Service::new(store.client());
    let scenario = checkpoint::scenario(&store.client(), &service, "ses_main", 1_000).await;
    let first_user = scenario.ids.first_user.clone();
    let files = file_array(&content);
    store
        .submit(move |tx| {
            let mut row = tx
                .get::<MessageTable>(&checkpoint::key(&first_user))?
                .unwrap();
            let JsonValue::Object(ref mut data) = row.data else {
                panic!("expected object message data");
            };
            data.insert("files".into(), files);
            MessageTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();

    service
        .prune_compacted(&scenario.session, 1_000, none)
        .await
        .unwrap();
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<AttachmentRetirementTable>(&checkpoint::key(&digest))
            .unwrap()
            .is_some()
    );
    assert!(blob_path.exists());

    let removed = service
        .sweep_retired_attachments(&attachments)
        .await
        .unwrap();
    assert_eq!(removed, 1);
    assert!(!blob_path.exists());
    assert!(
        !shard_dir.exists()
            || std::fs::read_dir(&shard_dir)
                .unwrap()
                .filter_map(Result::ok)
                .all(|entry| entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with('.')))
    );
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<AttachmentRetirementTable>(&checkpoint::key(&digest))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        service
            .sweep_retired_attachments(&attachments)
            .await
            .unwrap(),
        0
    );
}

#[compio::test]
async fn retention_deletion_unlinks_managed_blobs_from_messages_and_events() {
    let temp = Temp::new();
    let attachments = AttachmentStore::new(temp.0.join("data")).unwrap();
    let msg_blob = attachments.import(b"expired message blob").unwrap();
    let evt_blob = attachments.import(b"expired event blob").unwrap();
    let msg_digest = msg_blob.digest.0.as_str().unwrap().to_owned();
    let evt_digest = evt_blob.digest.0.as_str().unwrap().to_owned();
    let msg_path = attachments.absolute_path(&msg_blob).unwrap();
    let evt_path = attachments.absolute_path(&evt_blob).unwrap();

    let store = support::store();
    let service = Service::new(store.client());
    let msg_row = message_with_attachment("msg_expired_1", "ses_one", 0, 1, &msg_blob);
    let evt_row = admitted_event_with_attachment("evt_expired_1", "ses_one", 0, 1, &evt_blob);
    store
        .submit(move |tx| {
            let mut keep = tx
                .get::<SessionTable>(&checkpoint::key("ses_two"))?
                .unwrap();
            keep.time_updated = NOW;
            SessionTable::put(tx, &keep)?;
            SequenceTable::put(
                tx,
                &Sequence {
                    aggregate_id: "ses_one".into(),
                    seq: 0,
                    owner_id: None,
                },
            )?;
            EventTable::insert(tx, &evt_row)?;
            MessageTable::insert(tx, &msg_row)
        })
        .unwrap()
        .wait()
        .unwrap();

    let sweep = service.retain(NOW, 7, none).await.unwrap();
    assert_eq!(sweep.deleted, 1);
    assert!(sweep.failures.is_empty());

    let snapshot = store.snapshot().unwrap();
    assert!(
        snapshot
            .get::<AttachmentRetirementTable>(&checkpoint::key(&msg_digest))
            .unwrap()
            .is_some()
    );
    assert!(
        snapshot
            .get::<AttachmentRetirementTable>(&checkpoint::key(&evt_digest))
            .unwrap()
            .is_some()
    );
    drop(snapshot);
    assert!(msg_path.exists());
    assert!(evt_path.exists());

    let removed = service
        .sweep_retired_attachments(&attachments)
        .await
        .unwrap();
    assert_eq!(removed, 2);
    assert!(!msg_path.exists());
    assert!(!evt_path.exists());
    let snapshot = store.snapshot().unwrap();
    assert!(
        snapshot
            .get::<AttachmentRetirementTable>(&checkpoint::key(&msg_digest))
            .unwrap()
            .is_none()
    );
    assert!(
        snapshot
            .get::<AttachmentRetirementTable>(&checkpoint::key(&evt_digest))
            .unwrap()
            .is_none()
    );
}

#[compio::test]
async fn shared_digest_survives_first_session_deletion_and_unlinks_after_last_session() {
    let temp = Temp::new();
    let attachments = AttachmentStore::new(temp.0.join("data")).unwrap();
    let payload = b"shared content-addressed attachment";
    let shared = attachments.import(payload).unwrap();
    let digest = shared.digest.0.as_str().unwrap().to_owned();
    let blob_path = attachments.absolute_path(&shared).unwrap();

    let store = support::store();
    let service = Service::new(store.client());
    let msg_a = message_with_attachment("msg_shared_a", "ses_one", 0, 1, &shared);
    let evt_a = admitted_event_with_attachment("evt_shared_a", "ses_one", 0, 1, &shared);
    let msg_b = message_with_attachment("msg_shared_b", "ses_two", 0, NOW, &shared);
    let evt_b = admitted_event_with_attachment("evt_shared_b", "ses_two", 0, NOW, &shared);
    store
        .submit(move |tx| {
            let mut session_b = tx
                .get::<SessionTable>(&checkpoint::key("ses_two"))?
                .unwrap();
            session_b.time_updated = NOW;
            SessionTable::put(tx, &session_b)?;
            for sid in ["ses_one", "ses_two"] {
                SequenceTable::put(
                    tx,
                    &Sequence {
                        aggregate_id: sid.into(),
                        seq: 0,
                        owner_id: None,
                    },
                )?;
            }
            EventTable::insert(tx, &evt_a)?;
            MessageTable::insert(tx, &msg_a)?;
            EventTable::insert(tx, &evt_b)?;
            MessageTable::insert(tx, &msg_b)
        })
        .unwrap()
        .wait()
        .unwrap();

    let first_retain = service.retain(NOW, 7, none).await.unwrap();
    assert_eq!(first_retain.deleted, 1);
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<AttachmentRetirementTable>(&checkpoint::key(&digest))
            .unwrap()
            .is_some()
    );

    let first_gc = service
        .sweep_retired_attachments(&attachments)
        .await
        .unwrap();
    assert_eq!(first_gc, 0);
    assert!(blob_path.exists());
    assert_eq!(attachments.read(&shared).unwrap(), payload);
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<AttachmentRetirementTable>(&checkpoint::key(&digest))
            .unwrap()
            .is_none()
    );

    let second_retain = service.retain(NOW + 10 * DAY, 7, none).await.unwrap();
    assert_eq!(second_retain.deleted, 1);
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<AttachmentRetirementTable>(&checkpoint::key(&digest))
            .unwrap()
            .is_some()
    );

    let second_gc = service
        .sweep_retired_attachments(&attachments)
        .await
        .unwrap();
    assert_eq!(second_gc, 1);
    assert!(!blob_path.exists());
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<AttachmentRetirementTable>(&checkpoint::key(&digest))
            .unwrap()
            .is_none()
    );
}

#[test]
fn remove_blob_rejects_invalid_and_traversal_digests_without_touching_disk() {
    let temp = Temp::new();
    let data_root = temp.0.join("data");
    let attachments = AttachmentStore::new(data_root.clone()).unwrap();
    let valid = attachments.import(b"protected blob").unwrap();
    let valid_path = attachments.absolute_path(&valid).unwrap();
    let outside_sentinel = temp.0.join("sentinel.txt");
    let inside_sentinel = data_root.join("attachments/sentinel.txt");
    fs::write(&outside_sentinel, b"keep-outside").unwrap();
    fs::write(&inside_sentinel, b"keep-inside").unwrap();

    let short = "a".repeat(63);
    let long = "a".repeat(65);
    let upper = "A".repeat(64);
    let slash = format!("{}/{}", "a".repeat(31), "b".repeat(32));
    let non_hex = format!("{}g", "a".repeat(63));
    for bad in [
        "../etc/passwd",
        "../../sentinel.txt",
        "../sentinel.txt",
        "",
        short.as_str(),
        long.as_str(),
        upper.as_str(),
        slash.as_str(),
        non_hex.as_str(),
    ] {
        assert!(
            matches!(
                attachments.remove_blob(bad),
                Err(AttachmentError::InvalidReference)
            ),
            "expected InvalidReference for {bad:?}"
        );
    }

    assert_eq!(fs::read(&outside_sentinel).unwrap(), b"keep-outside");
    assert_eq!(fs::read(&inside_sentinel).unwrap(), b"keep-inside");
    assert!(valid_path.exists());
    assert_eq!(attachments.read(&valid).unwrap(), b"protected blob");

    let missing = "0".repeat(64);
    assert!(!attachments.remove_blob(&missing).unwrap());
    assert!(
        attachments
            .remove_blob(valid.digest.0.as_str().unwrap())
            .unwrap()
    );
    assert!(!valid_path.exists());
    assert!(
        !attachments
            .remove_blob(valid.digest.0.as_str().unwrap())
            .unwrap()
    );
}
