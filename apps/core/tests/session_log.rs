use ycoding_core::session::{pending, store::Service};
use ycoding_core::ycoding_schema::{
    DomainDecode, event, session, session_delivery, session_message, session_pending,
};
use ycoding_core::ycoding_store::{
    Catalog, Metadata, Options, Store, TableDeclaration, analytics, project, session as tables,
};

const CATALOG: Catalog = Catalog::new(
    1,
    &[
        TableDeclaration::of::<project::ProjectTable>(),
        TableDeclaration::of::<project::WorkspaceTable>(),
        TableDeclaration::of::<tables::SessionTable>(),
        TableDeclaration::of::<tables::SequenceTable>(),
        TableDeclaration::of::<tables::EventTable>(),
        TableDeclaration::of::<tables::MessageTable>(),
        TableDeclaration::of::<tables::TranscriptRowTable>(),
        TableDeclaration::of::<tables::TranscriptBodyTable>(),
        TableDeclaration::of::<tables::TranscriptCheckpointTable>(),
        TableDeclaration::of::<tables::TranscriptEpochTable>(),
        TableDeclaration::of::<tables::TranscriptRebuildTable>(),
        TableDeclaration::of::<tables::TranscriptRetirementTable>(),
        TableDeclaration::of::<tables::PendingTable>(),
        TableDeclaration::of::<tables::collection::PageTable>(),
        TableDeclaration::of::<tables::attachment::ReferenceTable>(),
        TableDeclaration::of::<tables::AdmissionReceiptTable>(),
        TableDeclaration::of::<tables::RevisionTable>(),
        TableDeclaration::of::<tables::ContextStateTable>(),
        TableDeclaration::of::<tables::InstructionEntryTable>(),
        TableDeclaration::of::<tables::InstructionBlobTable>(),
        TableDeclaration::of::<tables::InstructionStateTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::resources::CredentialTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::resources::RequestTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::resources::UsageAnalyticsRequestTable>(
        ),
        TableDeclaration::of::<ycoding_core::ycoding_store::resources::UsageTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::resources::ContinuationGenerationTable>(
        ),
        TableDeclaration::of::<ycoding_core::ycoding_store::resources::ContinuationTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::resources::StateBlobTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::resources::StateLinkTable>(),
        TableDeclaration::of::<tables::ManifestTable>(),
        TableDeclaration::of::<tables::ExclusionTable>(),
        TableDeclaration::of::<analytics::DeliveryTable>(),
        TableDeclaration::of::<analytics::IntentTable>(),
    ],
);

fn store() -> ycoding_core::ycoding_store::Client {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "ycoding-session-log-{}-{}-{}.redb",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let store =
        Store::initialize(&path, Options::core(), CATALOG, Metadata::new([7; 16], 1)).unwrap();
    store
        .submit(|tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_log".into(),
                    worktree: "/log".into(),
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
            tables::SessionTable::insert(
                tx,
                &tables::Session {
                    id: "ses_log".into(),
                    project_id: "prj_log".into(),
                    workspace_id: None,
                    parent_id: None,
                    fork_session_id: None,
                    fork_message_id: None,
                    fork_seq: None,
                    directory: "/log".into(),
                    path: None,
                    title: "log".into(),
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
                },
            )?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let client = store.client();
    std::mem::forget(store);
    client
}

fn user_input(id: &str, session: &str, delivery: &str) -> pending::Request {
    pending::Request {
        id: session_message::Id::new(id).unwrap(),
        session_id: session::Id::new(session).unwrap(),
        input: session_pending::Message::User(session_pending::UserMessage {
            data: session_pending::UserData {
                text: format!("text of {id}").into(),
                files: None,
                agents: None,
                metadata: None,
            },
            delivery: session_delivery::Delivery::decode(
                &ycoding_core::ycoding_schema::JsonValue::String(delivery.into()),
            )
            .unwrap(),
        }),
        event_id: event::Id::new(format!("evt_{id}")).unwrap(),
        created: 7,
    }
}

#[compio::test]
async fn log_replays_admissions_after_a_cursor_with_a_watermark() {
    let service = Service::new(store());
    let id = session::Id::new("ses_log").unwrap();
    let empty = service.log(&id, None, 64).unwrap();
    assert!(empty.events.is_empty());
    assert_eq!(empty.watermark, None);

    service
        .admit(user_input("msg_log_1", "ses_log", "queue"))
        .await
        .unwrap();
    service
        .admit(user_input("msg_log_2", "ses_log", "steer"))
        .await
        .unwrap();

    let page = service.log(&id, None, 64).unwrap();
    assert_eq!(page.events.len(), 2);
    assert_eq!(page.watermark, Some(1));
    assert_eq!(page.events[0].seq, 0);
    assert_eq!(page.events[1].seq, 1);
    for entry in &page.events {
        assert_eq!(
            entry.event.0.event_type.as_str(),
            Some("session.input.admitted")
        );
    }

    let tail = service.log(&id, Some(0), 64).unwrap();
    assert_eq!(tail.events.len(), 1);
    assert_eq!(tail.events[0].seq, 1);
    assert_eq!(tail.watermark, Some(1));

    let drained = service.log(&id, Some(1), 64).unwrap();
    assert!(drained.events.is_empty());
    assert_eq!(drained.watermark, Some(1));

    let one = service.log(&id, None, 1).unwrap();
    assert_eq!(one.events.len(), 1);
    assert_eq!(one.events[0].seq, 0);
}

#[test]
fn log_rejects_unknown_sessions_and_bad_windows() {
    let service = Service::new(store());
    let missing = service
        .log(&session::Id::new("ses_absent").unwrap(), None, 64)
        .unwrap_err();
    assert!(matches!(
        missing,
        ycoding_core::ycoding_store::Error::Domain {
            kind: "not_found",
            ..
        }
    ));
    let id = session::Id::new("ses_log").unwrap();
    assert!(service.log(&id, None, 0).is_err());
    assert!(service.log(&id, None, 513).is_err());
    assert!(service.log(&id, Some(-1), 64).is_err());
}

const RECALL: &[&str] = &["session.cue.detected.1", "session.recall.recorded.1"];

async fn append(client: &ycoding_core::ycoding_store::Client, id: &str, type_: &str, data: &str) {
    let event = tables::NewEvent {
        id: id.into(),
        aggregate_id: "ses_log".into(),
        created: 9,
        type_: type_.into(),
        data: ycoding_core::ycoding_schema::parse_json(data).unwrap(),
    };
    client
        .submit(move |tx| tables::append(tx, &event, None))
        .unwrap()
        .await
        .unwrap();
}

const CUE: &str = r#"{"sessionID":"ses_log","cueID":"cue_a","kind":"path"}"#;
const RECALL_DATA: &str = r#"{"sessionID":"ses_log","key":"k","trigger":"cue","methods":["cue"],"outcome":"injected","items":[],"elapsedMs":0,"injectedTokens":1}"#;

#[compio::test]
async fn selected_log_returns_only_requested_types_in_seq_order_with_cursor_and_watermark() {
    let client = store();
    let service = Service::new(client.clone());
    let id = session::Id::new("ses_log").unwrap();
    append(&client, "evt_usage_1", "session.usage.recorded.1", r#"{"sessionID":"ses_log","source":"title","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}"#).await;
    append(&client, "evt_cue_a", "session.cue.detected.1", CUE).await;
    append(&client, "evt_usage_2", "session.usage.recorded.1", r#"{"sessionID":"ses_log","source":"title","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}"#).await;
    append(
        &client,
        "evt_recall_a",
        "session.recall.recorded.1",
        RECALL_DATA,
    )
    .await;
    append(
        &client,
        "evt_cue_b",
        "session.cue.detected.1",
        r#"{"sessionID":"ses_log","cueID":"cue_b","kind":"command"}"#,
    )
    .await;

    let first = service.log_selected(&id, RECALL, None, 2).unwrap();
    assert_eq!(
        first.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(first.next, Some(3));
    assert_eq!(first.watermark, Some(4));

    let second = service.log_selected(&id, RECALL, first.next, 2).unwrap();
    assert_eq!(second.events.iter().map(|e| e.seq).collect::<Vec<_>>(), [4]);
    assert_eq!(second.next, None);
    assert_eq!(second.watermark, Some(4));

    let exact = service.log_selected(&id, RECALL, None, 3).unwrap();
    assert_eq!(exact.events.len(), 3);
    assert_eq!(exact.next, None);

    let only_cues = service
        .log_selected(&id, &["session.cue.detected.1"], None, 512)
        .unwrap();
    assert_eq!(
        only_cues.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        [1, 4]
    );
    assert!(
        only_cues
            .events
            .iter()
            .all(|e| e.event.0.event_type.as_str() == Some("session.cue.detected"))
    );

    let none = service.log_selected(&id, RECALL, Some(4), 8).unwrap();
    assert!(none.events.is_empty());
    assert_eq!(none.next, None);
    assert_eq!(none.watermark, Some(4));
}

#[test]
fn selected_log_rejects_unknown_sessions_and_bad_windows() {
    let service = Service::new(store());
    let id = session::Id::new("ses_log").unwrap();
    assert!(service.log_selected(&id, RECALL, None, 0).is_err());
    assert!(service.log_selected(&id, RECALL, None, 513).is_err());
    assert!(service.log_selected(&id, RECALL, Some(-1), 8).is_err());
    assert!(service.log_selected(&id, &[], None, 8).is_err());
    assert!(matches!(
        service
            .log_selected(&session::Id::new("ses_absent").unwrap(), RECALL, None, 8)
            .unwrap_err(),
        ycoding_core::ycoding_store::Error::Domain {
            kind: "not_found",
            ..
        }
    ));
}
