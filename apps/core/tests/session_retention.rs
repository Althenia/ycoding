mod cut_support;

use cut_support::Cut;
use std::{
    collections::BTreeMap,
    fs,
    ops::Bound,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_core::{
    resources::config::{Configuration, LoadOptions, Roots},
    session::{orchestration, pending, retention, run_coordinator, store::Service},
};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, domain, event, instruction, parse_json, session,
    session_message, session_orchestration::NotificationType, session_pending, stringify_json,
    tool_invocation,
};
use ycoding_store::{
    Catalog, IndexOrder, IndexQuery, KeyPart, Metadata, Options, Store,
    native::{self, DatabaseKind},
    project, resources, session as tables, tuple_key,
};

fn catalog() -> Catalog {
    native::catalog(DatabaseKind::Core)
}

const DAY: i64 = 24 * 60 * 60 * 1000;
const NOW: i64 = 100 * DAY;
const OLD: i64 = NOW - 7 * DAY - 1;
const RECENT: i64 = NOW - 7 * DAY;
const CUTOFF: i64 = NOW - 7 * DAY;
const INSTRUCTIONS: &str = "session.instructions.updated.2";

#[derive(Default)]
struct Seed {
    id: &'static str,
    updated: i64,
    parent: Option<&'static str>,
    fork: Option<&'static str>,
    active: Option<i64>,
    pinned: bool,
    suspended: bool,
    goal: bool,
    pending: bool,
    instruction: Option<&'static str>,
    manifest: Option<&'static str>,
    provider_state: Option<&'static str>,
}

fn store() -> Store {
    let store = Store::disposable(Options::core(), catalog(), Metadata::new([9; 16], 1)).unwrap();
    seed_project(&store);
    store
}

fn seed_project(store: &Store) {
    store
        .submit(|tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "global".into(),
                    worktree: "/project".into(),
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
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn digest(value: &str) -> LosslessString {
    ring::digest::digest(&ring::digest::SHA256, value.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        .as_str()
        .into()
}

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn json(text: &str) -> ycoding_schema::JsonValue {
    parse_json(text).unwrap()
}

fn seed(store: &Store, input: Seed) {
    store
        .submit(move |tx| {
            let sid: LosslessString = input.id.into();
            tables::SessionTable::insert(
                tx,
                &tables::Session {
                    id: sid.clone(),
                    project_id: "global".into(),
                    workspace_id: None,
                    parent_id: input.parent.map(Into::into),
                    fork_session_id: input.fork.map(Into::into),
                    fork_message_id: None,
                    fork_seq: input.fork.map(|_| 0),
                    directory: "/project".into(),
                    path: None,
                    title: input.id.into(),
                    cost: 0.0,
                    tokens_input: 0,
                    tokens_output: 0,
                    tokens_reasoning: 0,
                    tokens_cache_read: 0,
                    tokens_cache_write: 0,
                    revert: None,
                    permission: None,
                    autonomy: input.goal.then(|| {
                        json(r#"{"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual","goal":{"status":"active"}}"#)
                    }),
                    autonomy_revision: 0,
                    orchestration_revision: 0,
                    agent: None,
                    model: None,
                    profile_binding: None,
                    daybreak: None,
                    time_created: input.updated,
                    time_updated: input.updated,
                    time_archived: None,
                    time_removed: None,
                    time_active: input.active,
                    time_pinned: input.pinned.then_some(input.updated),
                    time_suspended: input.suspended.then_some(input.updated), usage_pruned_through: None, origin: None, scope: "bound".into(),
                },
            )?;
            tables::SequenceTable::put(
                tx,
                &tables::Sequence {
                    aggregate_id: sid.clone(),
                    seq: 1,
                    owner_id: None,
                },
            )?;
            tables::EventTable::insert(
                tx,
                &tables::Event {
                    id: format!("evt_{}_0", input.id).as_str().into(),
                    aggregate_id: sid.clone(),
                    seq: 0,
                    created: input.updated,
                    type_: "session.created.2".into(),
                    data: json(&format!(r#"{{"sessionID":"{}"}}"#, input.id)),
                },
            )?;
            tables::MessageTable::insert(
                tx,
                &tables::Message {
                    id: format!("msg_{}", input.id).as_str().into(),
                    session_id: sid.clone(),
                    type_: "user".into(),
                    seq: 0,
                    time_created: input.updated,
                    time_updated: input.updated,
                    data: json("{}"),
                },
            )?;
            tables::RevisionTable::insert(tx, &revision(&sid, 0, None))?;
            if input.pending {
                tables::PendingTable::insert(
                    tx,
                    &tables::Pending {
                        id: format!("msg_pending_{}", input.id).as_str().into(),
                        session_id: sid.clone(),
                        type_: "user".into(),
                        data: json("{}"),
                        delivery: None,
                        admitted_seq: 1,
                        time_created: input.updated,
                    },
                )?;
            }
            if let Some(value) = input.instruction {
                let hash = digest(value);
                instruction_blob(tx, &hash)?;
                let hash = hash.as_str().unwrap();
                tables::EventTable::insert(
                    tx,
                    &tables::Event {
                        id: format!("evt_{}_1", input.id).as_str().into(),
                        aggregate_id: sid.clone(),
                        seq: 1,
                        created: input.updated,
                        type_: INSTRUCTIONS.into(),
                        data: json(&format!(
                            r#"{{"sessionID":"{}","delta":{{"global/agents.md":"{hash}","project/old":"removed"}}}}"#,
                            input.id
                        )),
                    },
                )?;
                let values = tables::Document::<instruction::Values>::new(json(&format!(
                    r#"{{"global/agents.md":"{hash}"}}"#
                )))?;
                tables::InstructionStateTable::insert(
                    tx,
                    &tables::InstructionState {
                        session_id: sid.clone(),
                        epoch_start: 1,
                        through_seq: 1,
                        initial_values: values.clone(),
                        current_values: values,
                    },
                )?;
            }
            if let Some(value) = input.manifest {
                let hash = digest(value);
                if tx.get::<tables::ManifestTable>(&key(&hash))?.is_none() {
                    tables::ManifestTable::insert(
                        tx,
                        &tables::Manifest {
                            digest: hash.clone(),
                            schema_version: 1,
                            content: tables::Document::<domain::Json>::new(json("{}"))?,
                            input_tokens: 1,
                            retained_tokens: 1,
                            time_created: 0,
                        },
                    )?;
                }
                tables::RevisionTable::insert(tx, &revision(&sid, 1, Some(hash)))?;
            }
            if let Some(value) = input.provider_state {
                let hash = digest(value);
                resources::capture_state(
                    tx,
                    &resources::StateBlob {
                        digest: hash.clone(),
                        provider: "openai".into(),
                        model_id: "gpt-5.6".into(),
                        item_type: "reasoning".into(),
                        content: tables::Document::<domain::Json>::new(json("{}"))?,
                        time_created: 0,
                    },
                    &resources::StateLink {
                        session_id: sid.clone(),
                        message_id: format!("msg_{}", input.id).as_str().into(),
                        part_ordinal: 0,
                        part_kind: "reasoning".into(),
                        provider: "openai".into(),
                        model_id: "gpt-5.6".into(),
                        blob_digest: hash,
                        context_revision: 0,
                        time_created: 0,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn revision(
    session: &LosslessString,
    revision: i64,
    manifest: Option<LosslessString>,
) -> tables::Revision {
    tables::Revision {
        session_id: session.clone(),
        revision,
        parent_revision: (revision > 0).then(|| revision - 1),
        manifest_digest: manifest,
        covered_through_message_id: None,
        covered_through_seq: None,
        activation_event_id: None,
        activation_sequence: None,
        time_created: 0,
    }
}

fn instruction_blob(
    tx: &mut ycoding_store::Write<'_>,
    hash: &LosslessString,
) -> Result<(), ycoding_store::Error> {
    if tx
        .get::<tables::InstructionBlobTable>(&key(hash))?
        .is_none()
    {
        tables::InstructionBlobTable::insert(
            tx,
            &tables::InstructionBlob {
                hash: hash.clone(),
                value: Some(tables::Document::new(json(r#""text""#))?),
            },
        )?;
    }
    Ok(())
}

fn key(value: &LosslessString) -> Vec<u8> {
    tuple_key(&[KeyPart::String(value)])
}

fn update(
    store: &Store,
    session: &'static str,
    change: impl FnOnce(&mut tables::Session) + Send + 'static,
) {
    store
        .submit(move |tx| {
            let mut row = tx
                .get::<tables::SessionTable>(&key(&session.into()))?
                .unwrap();
            change(&mut row);
            tables::SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[derive(Debug, PartialEq)]
struct Rows {
    session: usize,
    sequence: usize,
    events: usize,
    messages: usize,
    revisions: usize,
}

const GONE: Rows = Rows {
    session: 0,
    sequence: 0,
    events: 0,
    messages: 0,
    revisions: 0,
};

fn rows(store: &Store, value: &str) -> Rows {
    let snapshot = store.snapshot().unwrap();
    let sid: LosslessString = value.into();
    let prefix = key(&sid);
    let mut upper = prefix.clone();
    *upper.last_mut().unwrap() += 1;
    let query = IndexQuery {
        lower: Bound::Unbounded,
        upper: Bound::Unbounded,
        prefix: Some(&prefix),
        order: IndexOrder::Ascending,
        after: None,
        limit: usize::MAX,
    };
    Rows {
        session: snapshot
            .get::<tables::SessionTable>(&prefix)
            .unwrap()
            .into_iter()
            .count(),
        sequence: snapshot
            .get::<tables::SequenceTable>(&prefix)
            .unwrap()
            .into_iter()
            .count(),
        events: snapshot
            .index_range::<tables::EventTable>("event_aggregate_seq_idx", query)
            .unwrap()
            .len(),
        messages: snapshot
            .index_range::<tables::MessageTable>("session_message_session_seq_idx", query)
            .unwrap()
            .len(),
        revisions: snapshot
            .scan::<tables::RevisionTable>(
                Bound::Included(&prefix),
                Bound::Excluded(&upper),
                usize::MAX,
            )
            .unwrap()
            .len(),
    }
}

#[derive(Debug, PartialEq)]
struct Blobs {
    instruction: usize,
    manifest: usize,
    provider_state: usize,
}

fn blobs(store: &Store, value: &str) -> Blobs {
    let snapshot = store.snapshot().unwrap();
    let hash = key(&digest(value));
    Blobs {
        instruction: snapshot
            .get::<tables::InstructionBlobTable>(&hash)
            .unwrap()
            .into_iter()
            .count(),
        manifest: snapshot
            .get::<tables::ManifestTable>(&hash)
            .unwrap()
            .into_iter()
            .count(),
        provider_state: snapshot
            .get::<resources::StateBlobTable>(&hash)
            .unwrap()
            .into_iter()
            .count(),
    }
}

fn removed(store: &Store, value: &str) {
    assert_eq!(rows(store, value), GONE, "{value}");
}

fn kept(store: &Store, value: &str) {
    assert_eq!(rows(store, value).session, 1, "{value}");
}

type Active = Arc<Mutex<Vec<session::Id>>>;
type Change = Box<dyn Fn(&Store, &Active)>;

fn active(set: &Active) -> impl Fn() -> Vec<session::Id> + Clone + Send + 'static {
    let set = set.clone();
    move || set.lock().unwrap().clone()
}

async fn cleanup(store: &Store, days: i64, set: &Active) -> usize {
    let sweep = Service::new(store.client())
        .retain(NOW, days, active(set))
        .await
        .unwrap();
    assert!(sweep.failures.is_empty(), "{:?}", sweep.failures);
    sweep.deleted
}

struct ParentWake(session::Id);

impl orchestration::Execution for ParentWake {
    fn wake(&self, owner: &session::Id) -> run_coordinator::Outcome {
        assert_eq!(owner, &self.0);
        Ok(())
    }

    fn resume(&self, _: &session::Id) -> run_coordinator::RunFuture {
        panic!("notification delivery must not explicitly resume a Session")
    }

    fn interrupt(&self, _: &session::Id) -> run_coordinator::RunFuture {
        panic!("notification delivery must not interrupt a Session")
    }
}

fn terminal_input(parent: &str, child: &str, state: &str) -> session_message::Id {
    let call_id: LosslessString = format!("call_{child}").into();
    let source = tool_invocation::Source::Assistant(tool_invocation::AssistantSource {
        message_id: session_message::Id::new(format!("msg_{parent}")).unwrap(),
        call_id: call_id.clone(),
    });
    let kind = match state {
        "completed" => NotificationType::Completed,
        "lost" => NotificationType::Lost,
        _ => panic!("no terminal result for {state}"),
    };
    orchestration::Launch::new(&id(parent), &source, &call_id).notification(2, &kind)
}

async fn managed_child(store: &Store, input: Seed, state: &str, delivered: bool) {
    let child = input.id;
    let parent = input.parent.unwrap();
    let created = input.updated;
    seed(store, input);
    let sessions = Service::new(store.client());
    let launch = format!(
        r#"{{"type":"launched","parentID":"{parent}","source":{{"type":"tool","messageID":"msg_{parent}","callID":"call_{child}"}},"invocationID":"call_{child}","inputID":"msg_{child}","description":"Review","agent":"zeus","model":{{"providerID":"local","id":"test"}},"promptDigest":"{}","background":true,"delivery":"steer"}}"#,
        "0".repeat(64)
    );
    let mut changes = vec![launch.as_str(), r#"{"type":"started"}"#];
    match state {
        "running" => {}
        "completed" => changes.push(r#"{"type":"completed","excerpt":"Done"}"#),
        "lost" => changes.push(r#"{"type":"lost"}"#),
        _ => panic!("unsupported fixture state {state}"),
    }
    for (index, change) in changes.iter().enumerate() {
        sessions
            .publish(tables::NewEvent {
                id: format!("evt_task_{child}_{index}").into(),
                aggregate_id: child.into(),
                created,
                type_: "session.task.updated.1".into(),
                data: json(&format!(r#"{{"sessionID":"{child}","change":{change}}}"#)),
            })
            .await
            .unwrap();
    }
    if delivered {
        let notifier =
            orchestration::Service::new(sessions.clone(), Arc::new(ParentWake(id(parent))));
        assert_eq!(notifier.dispatch_notifications().await.unwrap(), 1);
        assert_eq!(notifier.dispatch_notifications().await.unwrap(), 0);
        let input_id = terminal_input(parent, child, state);
        let pending = sessions.pending(&input_id).unwrap().expect("parent notice");
        let data = session_pending::SyntheticData::decode(&pending.data).unwrap();
        let metadata = data.metadata.unwrap();
        assert_eq!(
            metadata.get(&"childID".into()),
            Some(&JsonValue::String(child.into()))
        );
        assert_eq!(
            metadata.get(&"type".into()),
            Some(&JsonValue::String(state.into()))
        );
        assert_eq!(
            metadata.get(&"revision".into()),
            Some(&JsonValue::Number(2.0))
        );
        let snapshot = store.snapshot().unwrap();
        let receipt = snapshot
            .get::<tables::AdmissionReceiptTable>(&key(input_id.as_lossless()))
            .unwrap()
            .expect("terminal notice admission");
        assert_eq!(&receipt.id, input_id.as_lossless());
        assert_eq!(receipt.session_id.as_str(), Some(parent));
        assert_eq!(receipt.type_.as_str(), Some("synthetic"));
        assert_eq!(
            receipt.text_digest,
            Some(digest(&stringify_json(&JsonValue::String(data.text))))
        );
        let notice = tables::notification_by_transition(&snapshot, &child.into(), &state.into(), 2)
            .unwrap()
            .expect("projected terminal result");
        assert_eq!(notice.delivered, 1);
        assert!(notice.time_delivered.is_some());
    }
}

#[compio::test]
async fn finished_child_expires_without_waiting_for_its_parent_or_live_sibling() {
    let store = store();
    let parent = "ses_retained_parent";
    let child = "ses_expired_finished";
    let sibling = "ses_retained_sibling";
    seed(
        &store,
        Seed {
            id: parent,
            updated: NOW,
            instruction: Some("shared"),
            ..Seed::default()
        },
    );
    managed_child(
        &store,
        Seed {
            id: child,
            parent: Some(parent),
            updated: OLD,
            instruction: Some("shared"),
            manifest: Some("finished only"),
            ..Seed::default()
        },
        "completed",
        true,
    )
    .await;
    managed_child(
        &store,
        Seed {
            id: sibling,
            parent: Some(parent),
            updated: OLD,
            ..Seed::default()
        },
        "running",
        false,
    )
    .await;
    let before = [parent, sibling].map(|name| rows(&store, name));
    let active = Arc::new(Mutex::new(vec![id(sibling)]));
    let sessions = Service::new(store.client());
    assert!(sessions.idle_roots(CUTOFF).unwrap().is_empty());
    assert_eq!(cleanup(&store, 8, &active).await, 0);
    kept(&store, child);
    assert_eq!(cleanup(&store, 7, &active).await, 1);
    removed(&store, child);
    assert_eq!([parent, sibling].map(|name| rows(&store, name)), before);
    assert_eq!(blobs(&store, "shared").instruction, 1);
    assert_eq!(blobs(&store, "finished only").manifest, 0);
    assert!(sessions.get(&id(child)).unwrap().is_none());
    let snapshot = store.snapshot().unwrap();
    assert!(
        snapshot
            .get::<tables::TaskTable>(&key(&child.into()))
            .unwrap()
            .is_none()
    );
    assert!(
        tables::notification_by_transition(&snapshot, &child.into(), &"completed".into(), 2)
            .unwrap()
            .is_none()
    );
    assert!(
        snapshot
            .get::<tables::TaskTable>(&key(&sibling.into()))
            .unwrap()
            .is_some()
    );
    drop(snapshot);
    assert_eq!(cleanup(&store, 7, &active).await, 0);
    let error = sessions
        .publish(tables::NewEvent {
            id: "evt_late_finished".into(),
            aggregate_id: child.into(),
            created: NOW,
            type_: "session.renamed.1".into(),
            data: json(&format!(r#"{{"sessionID":"{child}","title":"Late"}}"#)),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            ycoding_store::Error::Domain {
                kind: "aggregate_deleted",
                ..
            }
        ),
        "{error:?}"
    );
    removed(&store, child);
}

#[compio::test]
async fn finished_child_retention_rejects_ambiguous_held_or_referenced_work() {
    let store = store();
    let parent = "ses_recent_owner";
    seed(
        &store,
        Seed {
            id: parent,
            updated: NOW,
            ..Seed::default()
        },
    );
    let protected = [
        "ses_exact_cutoff",
        "ses_active_cutoff",
        "ses_pinned_child",
        "ses_suspended_child",
        "ses_pending_child",
        "ses_lost_child",
        "ses_running_child",
        "ses_executing_child",
        "ses_child_with_descendant",
        "ses_fork_source",
        "ses_undelivered_child",
    ];
    for child in protected {
        let state = match child {
            "ses_lost_child" => "lost",
            "ses_running_child" => "running",
            _ => "completed",
        };
        managed_child(
            &store,
            Seed {
                id: child,
                parent: Some(parent),
                updated: if child == "ses_exact_cutoff" {
                    CUTOFF
                } else {
                    OLD
                },
                active: (child == "ses_active_cutoff").then_some(CUTOFF),
                pinned: child == "ses_pinned_child",
                suspended: child == "ses_suspended_child",
                pending: child == "ses_pending_child",
                ..Seed::default()
            },
            state,
            !matches!(child, "ses_undelivered_child" | "ses_running_child"),
        )
        .await;
    }
    seed(
        &store,
        Seed {
            id: "ses_not_managed",
            parent: Some(parent),
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_descendant",
            parent: Some("ses_child_with_descendant"),
            updated: NOW,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_retained_fork",
            fork: Some("ses_fork_source"),
            updated: NOW,
            ..Seed::default()
        },
    );
    let before = protected.map(|child| rows(&store, child));
    let active = Arc::new(Mutex::new(vec![id("ses_executing_child")]));
    assert_eq!(cleanup(&store, 7, &active).await, 0);
    assert_eq!(protected.map(|child| rows(&store, child)), before);
    for name in [
        parent,
        "ses_not_managed",
        "ses_descendant",
        "ses_retained_fork",
    ] {
        kept(&store, name);
    }
    let notice = tables::notification_by_transition(
        &store.snapshot().unwrap(),
        &"ses_undelivered_child".into(),
        &"completed".into(),
        2,
    )
    .unwrap()
    .unwrap();
    assert_eq!(notice.delivered, 0);
    active.lock().unwrap().clear();
    assert_eq!(cleanup(&store, 7, &active).await, 1);
    removed(&store, "ses_executing_child");
}

#[compio::test]
async fn finished_child_retention_requires_a_matching_terminal_admission_even_for_old_delivery_flags()
 {
    const PARENT: &str = "ses_notice_owner";
    const OTHER: &str = "ses_other_owner";
    const CONTROL: &str = "ses_delivery_proven";
    const CONFLICT: &str = "ses_quarantined";
    let store = store();
    for owner in [PARENT, OTHER] {
        seed(
            &store,
            Seed {
                id: owner,
                updated: NOW,
                ..Seed::default()
            },
        );
    }
    let damaged = [
        "ses_no_receipt",
        "ses_other_parent",
        "ses_other_kind",
        "ses_other_text",
        "ses_no_digest",
    ];
    for child in damaged.into_iter().chain([CONTROL, CONFLICT]) {
        managed_child(
            &store,
            Seed {
                id: child,
                parent: Some(PARENT),
                updated: OLD,
                ..Seed::default()
            },
            "completed",
            child != CONFLICT,
        )
        .await;
    }
    let sessions = Service::new(store.client());
    let input = terminal_input(PARENT, CONFLICT, "completed");
    let occupied = sessions
        .admit_input(pending::Request {
            id: input.clone(),
            session_id: id(PARENT),
            input: session_pending::Message::decode(&json(
                r#"{"type":"user","data":{"text":"unrelated input"},"delivery":"queue"}"#,
            ))
            .unwrap(),
            event_id: event::Id::new("evt_conflict").unwrap(),
            created: NOW,
        })
        .await
        .unwrap()
        .pending;
    let notifier = orchestration::Service::new(sessions.clone(), Arc::new(ParentWake(id(PARENT))));
    notifier.dispatch_notifications().await.unwrap();
    assert_eq!(notifier.dispatch_notifications().await.unwrap(), 0);
    store
        .submit(move |tx| {
            for child in damaged {
                let receipt_key = key(terminal_input(PARENT, child, "completed").as_lossless());
                let mut receipt = tx
                    .get::<tables::AdmissionReceiptTable>(&receipt_key)?
                    .unwrap();
                match child {
                    "ses_no_receipt" => {
                        assert!(tx.delete::<tables::AdmissionReceiptTable>(&receipt_key)?);
                        continue;
                    }
                    "ses_other_parent" => receipt.session_id = OTHER.into(),
                    "ses_other_kind" => receipt.type_ = "user".into(),
                    "ses_other_text" => receipt.text_digest = Some(digest("different input")),
                    "ses_no_digest" => receipt.text_digest = None,
                    _ => unreachable!(),
                }
                tables::AdmissionReceiptTable::put(tx, &receipt)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let before = damaged.map(|name| rows(&store, name));
    let control_id = terminal_input(PARENT, CONTROL, "completed");
    let receipt = sessions
        .admission(&id(PARENT), &control_id, "synthetic")
        .unwrap()
        .unwrap();
    let active = Active::default();
    assert_eq!(cleanup(&store, 7, &active).await, 1);
    removed(&store, CONTROL);
    assert_eq!(
        sessions
            .admission(&id(PARENT), &control_id, "synthetic")
            .unwrap(),
        Some(receipt)
    );
    assert_eq!(damaged.map(|name| rows(&store, name)), before);
    kept(&store, CONFLICT);
    assert_eq!(sessions.pending(&input).unwrap(), Some(occupied));
    assert_eq!(cleanup(&store, 7, &active).await, 0);
}

#[compio::test]
async fn finished_child_retention_requires_a_restorable_backup_and_rechecks_execution() {
    use ycoding_store::backup;

    let (directory, _) = configuration(None);
    let path = directory.0.join("core.redb");
    let store =
        Store::initialize(&path, Options::core(), catalog(), Metadata::new([9; 16], 1)).unwrap();
    seed_project(&store);
    let parent = "ses_recent_backup_owner";
    let child = "ses_finished_backup";
    seed(
        &store,
        Seed {
            id: parent,
            updated: NOW,
            ..Seed::default()
        },
    );
    managed_child(
        &store,
        Seed {
            id: child,
            parent: Some(parent),
            updated: OLD,
            ..Seed::default()
        },
        "completed",
        true,
    )
    .await;
    let original = rows(&store, child);
    let active = Active::default();
    fs::write(backup::path(&path), b"invalid backup").unwrap();
    assert_eq!(cleanup(&store, 7, &active).await, 0);
    assert!(!backup::marker(&path).exists());
    assert_eq!(rows(&store, child), original);
    fs::remove_file(backup::path(&path)).unwrap();

    let marker = backup::marker(&path);
    let sweep = Service::new(store.client())
        .retain(NOW, 7, move || {
            if marker.is_file() {
                vec![id(child)]
            } else {
                Vec::new()
            }
        })
        .await
        .unwrap();
    assert!(sweep.failures.is_empty(), "{:?}", sweep.failures);
    assert_eq!(sweep.deleted, 0, "execution started after selection");
    assert!(backup::marker(&path).is_file());
    assert_eq!(rows(&store, child), original);
    assert_eq!(cleanup(&store, 7, &active).await, 1);
    removed(&store, child);
    kept(&store, parent);
    let restored_path = directory.0.join("restored.redb");
    fs::copy(backup::path(&path), &restored_path).unwrap();
    let restored = Store::open(&restored_path, Options::core(), catalog()).unwrap();
    assert_eq!(rows(&restored, child), original);
    assert!(
        restored
            .snapshot()
            .unwrap()
            .get::<tables::TaskTable>(&key(&child.into()))
            .unwrap()
            .is_some()
    );
    restored.shutdown().unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn deletes_an_idle_family_with_its_events_projections_and_orphaned_blobs() {
    let store = store();
    seed(
        &store,
        Seed {
            id: "ses_old_root",
            updated: OLD,
            instruction: Some("old root"),
            manifest: Some("old manifest"),
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_old_child",
            parent: Some("ses_old_root"),
            updated: OLD,
            provider_state: Some("old reasoning"),
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_old_grandchild",
            parent: Some("ses_old_child"),
            updated: OLD,
            ..Seed::default()
        },
    );

    assert_eq!(cleanup(&store, 7, &Active::default()).await, 3);

    removed(&store, "ses_old_root");
    removed(&store, "ses_old_child");
    removed(&store, "ses_old_grandchild");
    assert_eq!(blobs(&store, "old root").instruction, 0);
    assert_eq!(blobs(&store, "old manifest").manifest, 0);
    assert_eq!(blobs(&store, "old reasoning").provider_state, 0);
}

#[compio::test]
async fn publishes_session_deleted_for_every_member_children_first() {
    let store = store();
    let published = Arc::new(Mutex::new(Vec::new()));
    let observed = published.clone();
    let _observation = store.observe_events(move |events| {
        observed.lock().unwrap().extend(
            events
                .iter()
                .map(|event| (event.type_.clone(), event.aggregate_id.clone())),
        );
        true
    });
    seed(
        &store,
        Seed {
            id: "ses_root",
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_child",
            parent: Some("ses_root"),
            updated: OLD,
            ..Seed::default()
        },
    );

    assert_eq!(cleanup(&store, 7, &Active::default()).await, 2);

    assert!(store.drain_observers(std::time::Duration::from_secs(5)));
    assert_eq!(
        *published.lock().unwrap(),
        vec![
            ("session.deleted.2".into(), "ses_child".into()),
            ("session.deleted.2".into(), "ses_root".into()),
        ]
    );
}

#[compio::test]
async fn keeps_families_with_any_activity_inside_the_retention_window() {
    let store = store();
    seed(
        &store,
        Seed {
            id: "ses_boundary",
            updated: RECENT,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_recent_child_root",
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_recent_child",
            parent: Some("ses_recent_child_root"),
            updated: RECENT,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_recent_active",
            updated: OLD,
            active: Some(RECENT),
            ..Seed::default()
        },
    );

    assert_eq!(cleanup(&store, 7, &Active::default()).await, 0);

    for value in [
        "ses_boundary",
        "ses_recent_child_root",
        "ses_recent_child",
        "ses_recent_active",
    ] {
        kept(&store, value);
    }
}

#[compio::test]
async fn keeps_exempt_families() {
    let store = store();
    seed(
        &store,
        Seed {
            id: "ses_pinned",
            updated: OLD,
            pinned: true,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_goal_root",
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_goal_child",
            parent: Some("ses_goal_root"),
            updated: OLD,
            goal: true,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_suspended",
            updated: OLD,
            suspended: true,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_pending_root",
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_pending_child",
            parent: Some("ses_pending_root"),
            updated: OLD,
            pending: true,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_running_root",
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_running_child",
            parent: Some("ses_running_root"),
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_fork_source",
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_fork",
            updated: RECENT,
            fork: Some("ses_fork_source"),
            ..Seed::default()
        },
    );
    let set = Active::new(Mutex::new(vec![id("ses_running_child")]));

    assert_eq!(cleanup(&store, 7, &set).await, 0);

    for value in [
        "ses_pinned",
        "ses_goal_root",
        "ses_goal_child",
        "ses_suspended",
        "ses_pending_root",
        "ses_pending_child",
        "ses_running_root",
        "ses_running_child",
        "ses_fork_source",
        "ses_fork",
    ] {
        kept(&store, value);
    }
}

#[compio::test]
async fn keeps_project_families_until_paused_work_closes() {
    use ycoding_store::coordination::{Group, GroupTable, Member, MemberTable};

    const WORK: &str = "coordination.work.cgrp_retention";
    let store = store();
    for (id, parent) in [
        ("ses_master", None),
        ("ses_member", None),
        ("ses_child", Some("ses_member")),
        ("ses_unrelated", None),
    ] {
        seed(
            &store,
            Seed {
                id,
                parent,
                updated: OLD,
                ..Seed::default()
            },
        );
    }
    store
        .submit(|tx| {
            GroupTable::insert(
                tx,
                &Group {
                    id: "cgrp_retention".into(),
                    name: "Retention".into(),
                    revision: 1,
                    master_session_id: "ses_master".into(),
                    concurrency: None,
                    delegated_decisions: None,
                    time_created: OLD,
                    time_updated: OLD,
                    outcome: None,
                },
            )?;
            MemberTable::insert(
                tx,
                &Member {
                    group_id: "cgrp_retention".into(),
                    session_id: "ses_member".into(),
                    owner_session_id: None,
                },
            )?;
            resources::set_kv(
                tx,
                &"coordination.paused.cgrp_retention".into(),
                &tables::Document::new(json("true"))?,
                OLD,
            )?;
            resources::set_kv(
                tx,
                &WORK.into(),
                &tables::Document::new(json(r#"{"open":true,"items":[{"status":"paused"}]}"#))?,
                OLD,
            )
        })
        .unwrap()
        .await
        .unwrap();

    let set = Active::default();
    assert_eq!(cleanup(&store, 7, &set).await, 1);
    removed(&store, "ses_unrelated");
    for session in ["ses_master", "ses_member", "ses_child"] {
        kept(&store, session);
    }

    store
        .submit(|tx| {
            resources::set_kv(
                tx,
                &WORK.into(),
                &tables::Document::new(json(r#"{"open":false,"items":[{"status":"completed"}]}"#))?,
                NOW,
            )
        })
        .unwrap()
        .await
        .unwrap();
    assert_eq!(cleanup(&store, 7, &set).await, 3);
    for session in ["ses_master", "ses_member", "ses_child"] {
        removed(&store, session);
    }
}

#[compio::test]
async fn idle_retention_seals_backup_only_for_an_eligible_family() {
    use ycoding_store::backup;

    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("session-idle-retention-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let directory = Directory(path);
    let path = directory.0.join("core.redb");
    let store =
        Store::initialize(&path, Options::core(), catalog(), Metadata::new([9; 16], 1)).unwrap();
    seed_project(&store);
    let root = "ses_idle_backup";
    let child = "ses_idle_backup_child";
    seed(
        &store,
        Seed {
            id: root,
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: child,
            parent: Some(root),
            updated: OLD,
            pinned: true,
            ..Seed::default()
        },
    );
    let sessions = Service::new(store.client());
    let artifacts = || {
        (
            backup::path(&path).is_file(),
            backup::marker(&path).is_file(),
        )
    };
    assert_eq!(sessions.idle_roots(CUTOFF).unwrap(), vec![id(root)]);
    let set = Active::default();
    assert_eq!(cleanup(&store, 7, &set).await, 0);
    kept(&store, root);
    kept(&store, child);
    assert_eq!(artifacts(), (false, false), "pinned descendant");

    update(&store, child, |row| row.time_pinned = None);
    let activity_checks = AtomicU64::new(0);
    let removal = sessions
        .remove_idle(&id(root), NOW, CUTOFF, move || {
            if activity_checks.fetch_add(1, Ordering::Relaxed) == 0 {
                Vec::new()
            } else {
                vec![id(child)]
            }
        })
        .await
        .unwrap();
    assert!(removal.members.is_empty());
    assert_eq!(artifacts(), (true, true));
    kept(&store, root);
    kept(&store, child);

    assert_eq!(cleanup(&store, 7, &set).await, 2);
    removed(&store, root);
    removed(&store, child);
    assert_eq!(artifacts(), (true, true));
    store.shutdown().unwrap();
}

#[compio::test]
async fn rechecks_a_selected_family_inside_its_deletion_transaction() {
    let store = store();
    let sessions = Service::new(store.client());
    seed(
        &store,
        Seed {
            id: "ses_touched",
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_untouched",
            updated: OLD,
            ..Seed::default()
        },
    );

    let selected = sessions.idle_roots(CUTOFF).unwrap();
    assert_eq!(selected, vec![id("ses_touched"), id("ses_untouched")]);
    update(&store, "ses_touched", |row| row.time_updated = NOW);

    let set = Active::default();
    let touched = sessions
        .remove_idle(&selected[0], NOW, CUTOFF, active(&set))
        .await
        .unwrap();
    let untouched = sessions
        .remove_idle(&selected[1], NOW, CUTOFF, active(&set))
        .await
        .unwrap();

    assert!(touched.members.is_empty());
    kept(&store, "ses_touched");
    assert_eq!(untouched.members, vec![id("ses_untouched")]);
    removed(&store, "ses_untouched");
}

#[compio::test]
async fn work_that_starts_between_scan_and_delete_keeps_the_family() {
    let store = store();
    let sessions = Service::new(store.client());
    let cases: [(&str, Change); 9] = [
        (
            "ses_race_activity",
            Box::new(|store: &Store, _: &Active| {
                update(store, "ses_race_activity_child", |row| {
                    row.time_active = Some(NOW)
                })
            }),
        ),
        (
            "ses_race_pending",
            Box::new(|store: &Store, _: &Active| {
                store
                    .submit(|tx| {
                        tables::PendingTable::insert(
                            tx,
                            &tables::Pending {
                                id: "msg_race_pending".into(),
                                session_id: "ses_race_pending_child".into(),
                                type_: "user".into(),
                                data: json("{}"),
                                delivery: Some("steer".into()),
                                admitted_seq: 2,
                                time_created: NOW,
                            },
                        )
                    })
                    .unwrap()
                    .wait()
                    .unwrap();
            }),
        ),
        (
            "ses_race_execution",
            Box::new(|_: &Store, set: &Active| {
                set.lock().unwrap().push(id("ses_race_execution_child"))
            }),
        ),
        (
            "ses_race_pin",
            Box::new(|store: &Store, _: &Active| {
                update(store, "ses_race_pin_child", |row| {
                    row.time_pinned = Some(NOW)
                })
            }),
        ),
        (
            "ses_race_suspend",
            Box::new(|store: &Store, _: &Active| {
                update(store, "ses_race_suspend_child", |row| {
                    row.time_suspended = Some(NOW)
                })
            }),
        ),
        (
            "ses_race_goal",
            Box::new(|store: &Store, _: &Active| {
                update(store, "ses_race_goal_child", |row| {
                    row.autonomy = Some(json(
                        r#"{"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual","goal":{"status":"active"}}"#,
                    ))
                })
            }),
        ),
        (
            "ses_race_fork",
            Box::new(|store: &Store, _: &Active| {
                seed(
                    store,
                    Seed {
                        id: "ses_race_forked",
                        updated: OLD,
                        fork: Some("ses_race_fork_child"),
                        ..Seed::default()
                    },
                )
            }),
        ),
        (
            "ses_race_new_child",
            Box::new(|store: &Store, _: &Active| {
                seed(
                    store,
                    Seed {
                        id: "ses_race_new_child_late",
                        parent: Some("ses_race_new_child"),
                        updated: NOW,
                        ..Seed::default()
                    },
                )
            }),
        ),
        (
            "ses_race_reparent",
            Box::new(|store: &Store, _: &Active| {
                update(store, "ses_race_reparent", |row| {
                    row.parent_id = Some("ses_race_host".into())
                })
            }),
        ),
    ];
    seed(
        &store,
        Seed {
            id: "ses_race_host",
            updated: NOW,
            ..Seed::default()
        },
    );
    for (root, _) in &cases {
        seed(
            &store,
            Seed {
                id: root,
                updated: OLD,
                ..Seed::default()
            },
        );
        let child: &'static str = format!("{root}_child").leak();
        seed(
            &store,
            Seed {
                id: child,
                parent: Some(*root),
                updated: OLD,
                ..Seed::default()
            },
        );
    }
    let selected = sessions.idle_roots(CUTOFF).unwrap();
    let set = Active::default();
    for (root, mutate) in &cases {
        assert!(
            selected.contains(&id(root)),
            "{root} selected before the race"
        );
        mutate(&store, &set);

        let removal = sessions
            .remove_idle(&id(root), NOW, CUTOFF, active(&set))
            .await
            .unwrap();

        assert!(removal.members.is_empty(), "{root}");
        kept(&store, root);
        kept(&store, &format!("{root}_child"));
    }
}

#[compio::test]
async fn deletion_racing_with_concurrent_writers_never_loses_a_touched_family() {
    let store = store();
    let sessions = Service::new(store.client());
    let names: Vec<&'static str> = (0..40)
        .map(|index| &*format!("ses_concurrent_{index:02}").leak())
        .collect();
    for name in names.iter().copied() {
        seed(
            &store,
            Seed {
                id: name,
                updated: OLD,
                ..Seed::default()
            },
        );
    }
    let selected = sessions.idle_roots(CUTOFF).unwrap();
    assert_eq!(selected.len(), names.len());
    let client = store.client();
    let writer = ycoding_core::exec::spawn(async move {
        let mut applied = Vec::new();
        for name in names.iter().copied().step_by(2) {
            let touched = client
                .submit(move |tx| {
                    let Some(mut row) = tx.get::<tables::SessionTable>(&key(&name.into()))? else {
                        return Ok(false);
                    };
                    row.time_updated = NOW;
                    tables::SessionTable::put(tx, &row)?;
                    Ok(true)
                })
                .unwrap()
                .await
                .unwrap();
            if touched {
                applied.push(name);
            }
            ycoding_core::exec::yield_now().await;
        }
        applied
    });
    let set = Active::default();
    let mut deleted = Vec::new();
    for root in &selected {
        deleted.extend(
            sessions
                .remove_idle(root, NOW, CUTOFF, active(&set))
                .await
                .unwrap()
                .members,
        );
        ycoding_core::exec::yield_now().await;
    }
    let applied = writer.await.unwrap();

    assert!(!applied.is_empty(), "the race touched no selected family");
    for name in &applied {
        assert!(
            !deleted.contains(&id(name)),
            "{name} deleted after its touch"
        );
        kept(&store, name);
    }
    for root in &selected {
        let present = rows(&store, root.as_lossless().as_str().unwrap()).session == 1;
        assert_ne!(present, deleted.contains(root), "{root:?}");
    }
}

#[compio::test]
async fn preserves_blobs_still_referenced_by_a_kept_session() {
    let store = store();
    seed(
        &store,
        Seed {
            id: "ses_shared_old",
            updated: OLD,
            instruction: Some("shared"),
            manifest: Some("shared"),
            provider_state: Some("shared"),
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_shared_kept",
            updated: RECENT,
            instruction: Some("shared"),
            manifest: Some("shared"),
            provider_state: Some("shared"),
            ..Seed::default()
        },
    );

    assert_eq!(cleanup(&store, 7, &Active::default()).await, 1);

    removed(&store, "ses_shared_old");
    kept(&store, "ses_shared_kept");
    assert_eq!(
        blobs(&store, "shared"),
        Blobs {
            instruction: 1,
            manifest: 1,
            provider_state: 1
        }
    );
}

#[compio::test]
async fn deletes_unreferenced_instruction_blobs_across_chunks_after_the_sweep() {
    let store = store();
    let values: Vec<String> = (0..1200).map(|index| format!("chunked {index}")).collect();
    seed(
        &store,
        Seed {
            id: "ses_chunked_old",
            updated: OLD,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_chunked_kept",
            updated: RECENT,
            instruction: Some("chunked 1100"),
            ..Seed::default()
        },
    );
    let delta = values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            format!(
                r#""global/chunked-{index}":"{}""#,
                digest(value).as_str().unwrap()
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let hashes: Vec<LosslessString> = values.iter().map(|value| digest(value)).collect();
    store
        .submit(move |tx| {
            for hash in &hashes {
                instruction_blob(tx, hash)?;
            }
            tables::EventTable::insert(
                tx,
                &tables::Event {
                    id: "evt_chunked".into(),
                    aggregate_id: "ses_chunked_old".into(),
                    seq: 1,
                    created: OLD,
                    type_: INSTRUCTIONS.into(),
                    data: json(&format!(
                        r#"{{"sessionID":"ses_chunked_old","delta":{{{delta}}}}}"#
                    )),
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();

    assert_eq!(cleanup(&store, 7, &Active::default()).await, 1);

    removed(&store, "ses_chunked_old");
    let remaining: Vec<&String> = values
        .iter()
        .filter(|value| blobs(&store, value).instruction == 1)
        .collect();
    assert_eq!(remaining, vec!["chunked 1100"]);
}

struct Directory(PathBuf);

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn configuration(document: Option<&str>) -> (Directory, Configuration) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "session-retention-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let roots = Roots::development(&root).unwrap();
    fs::create_dir_all(&roots.config).unwrap();
    if let Some(document) = document {
        fs::write(roots.config.join("ycoding.json"), document).unwrap();
    }
    let configuration = Configuration::load(LoadOptions {
        directory: roots.config.clone(),
        roots,
        project: false,
        file: None,
        content: None,
        env: BTreeMap::new(),
    })
    .unwrap();
    (Directory(root), configuration)
}

#[compio::test]
async fn uses_the_configured_retention_days() {
    let (_directory, config) = configuration(Some(r#"{"session_retention":{"days":3}}"#));
    assert!(config.diagnostics.is_empty(), "{:?}", config.diagnostics);
    let days = retention::days(&config);
    assert_eq!(days, 3);
    let store = store();
    seed(
        &store,
        Seed {
            id: "ses_four_days",
            updated: NOW - 4 * DAY,
            ..Seed::default()
        },
    );
    seed(
        &store,
        Seed {
            id: "ses_two_days",
            updated: NOW - 2 * DAY,
            ..Seed::default()
        },
    );

    assert_eq!(cleanup(&store, days, &Active::default()).await, 1);

    removed(&store, "ses_four_days");
    kept(&store, "ses_two_days");
}

#[test]
fn retention_days_default_to_seven_and_reject_non_positive_values() {
    let (_absent, absent) = configuration(None);
    assert_eq!(retention::days(&absent), retention::DEFAULT_DAYS);
    assert_eq!(retention::DEFAULT_DAYS, 7);
    for invalid in ["0", "-1", "1.5", r#""3""#] {
        let (_directory, config) = configuration(Some(&format!(
            r#"{{"session_retention":{{"days":{invalid}}}}}"#
        )));
        assert_eq!(config.diagnostics.len(), 1, "{invalid}");
        assert_eq!(retention::days(&config), 7, "{invalid}");
    }
}

fn cut(store: &Store, session: &'static str) {
    store
        .submit(move |tx| {
            let row = tx
                .get::<tables::SessionTable>(&key(&session.into()))?
                .unwrap();
            tx.put::<Cut<tables::SessionTable>>(&row)
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[compio::test]
async fn a_session_record_that_cannot_be_read_keeps_what_it_may_need_and_ends_no_sweep() {
    let store = store();
    for (id, updated, fork) in [
        ("ses_cut_old", OLD, None),
        ("ses_fork_source", OLD, None),
        ("ses_unrelated", OLD, None),
        ("ses_cut_fork", RECENT, Some("ses_fork_source")),
    ] {
        seed(
            &store,
            Seed {
                id,
                updated,
                fork,
                ..Seed::default()
            },
        );
    }
    store
        .submit(|tx| {
            tables::EventTable::insert(
                tx,
                &tables::Event {
                    id: "evt_cut_fork_forked".into(),
                    aggregate_id: "ses_cut_fork".into(),
                    seq: 1,
                    created: RECENT,
                    type_: "session.forked.2".into(),
                    data: json(r#"{"sessionID":"ses_cut_fork","parentID":"ses_fork_source"}"#),
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    cut(&store, "ses_cut_old");
    cut(&store, "ses_cut_fork");

    let sweep = Service::new(store.client())
        .retain(NOW, 7, active(&Active::default()))
        .await
        .expect("an unreadable record ends no sweep");

    assert_eq!(sweep.deleted, 1);
    removed(&store, "ses_unrelated");
    kept(&store, "ses_fork_source");
    let snapshot = store.snapshot().unwrap();
    for id in ["ses_cut_old", "ses_cut_fork"] {
        assert!(
            snapshot
                .get::<tables::SessionTable>(&key(&id.into()))
                .is_err(),
            "{id} stays as it is"
        );
    }
}
