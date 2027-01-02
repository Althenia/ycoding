use std::{
    ops::Bound,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use ycoding_core::{
    session::{
        compaction_job::AdmitInput, history_pruning, live_state, pending::Request, revert,
        store::Service,
    },
    usage_view,
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, ObjectEncoder, event, parse_json, session,
    session_compaction, session_message, session_pending,
};
use ycoding_store::{
    IndexOrder, IndexQuery, Options, Store, TableSpec,
    resources::{Request as LedgerRow, RequestTable},
    session::{
        AdmissionReceiptTable, ContextStateTable, Document, EventTable, MessageTable, SessionTable,
        latest_sequence,
    },
    usage_cells,
};

#[path = "session_support/mod.rs"]
mod support;

#[path = "session_support/checkpoint.rs"]
mod checkpoint;

#[path = "report_support/mod.rs"]
mod report_support;

#[path = "report_support/prepared.rs"]
mod prepared_support;

const DAY: i64 = 24 * 60 * 60 * 1000;
fn image_limit(_: &ycoding_schema::LosslessString) -> Result<usize, ycoding_store::Error> {
    Ok(ycoding_core::resources::tool_output_store::MAX_BYTES)
}

fn none() -> Vec<session::Id> {
    Vec::new()
}

fn file_store(path: &std::path::Path, identity: u8) -> Store {
    let fixture = support::store();
    let projects = fixture
        .snapshot()
        .unwrap()
        .scan::<ycoding_store::project::ProjectTable>(Bound::Unbounded, Bound::Unbounded, 10)
        .unwrap();
    let store = Store::initialize(
        path,
        ycoding_store::Options::core(),
        fixture.catalog(),
        ycoding_store::Metadata::new([identity; 16], 1),
    )
    .unwrap();
    store
        .submit(move |tx| {
            for project in projects {
                ycoding_store::project::ProjectTable::insert(tx, &project)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    store
}

fn rows(store: &Store, session: &str) -> Vec<ycoding_store::session::Message> {
    ycoding_store::session::messages(
        &store.snapshot().unwrap(),
        &session.into(),
        Bound::Unbounded,
        Bound::Unbounded,
        IndexOrder::Ascending,
        None,
        100_000,
    )
    .unwrap()
    .into_iter()
    .map(|row| row.record)
    .collect()
}

fn events(store: &Store, session: &str) -> Vec<ycoding_store::session::Event> {
    let prefix = checkpoint::key(session);
    store
        .snapshot()
        .unwrap()
        .index_range::<EventTable>(
            "event_aggregate_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 100_000,
            },
        )
        .unwrap()
        .into_iter()
        .map(|row| row.record)
        .collect()
}

fn counts(store: &Store, session: &str) -> (usize, usize) {
    (rows(store, session).len(), events(store, session).len())
}

fn ledger(store: &Store) -> Vec<LedgerRow> {
    store
        .snapshot()
        .unwrap()
        .scan::<RequestTable>(Bound::Unbounded, Bound::Unbounded, 1000)
        .unwrap()
}

fn request_row(id: &str, session: &str, input: Option<&str>, cost: Option<f64>) -> LedgerRow {
    LedgerRow {
        id: id.into(),
        session_id: session.into(),
        input_id: input.map(Into::into),
        assistant_message_id: None,
        connection_identity_digest: None,
        source: "step".into(),
        agent: "build".into(),
        model: Document::new(parse_json(r#"{"providerID":"test","id":"summary-model"}"#).unwrap())
            .unwrap(),
        route_id: "openai-chat".into(),
        prompt_cache_key: "key".into(),
        system_digest: "system".into(),
        tool_digest: "tools".into(),
        request: 1,
        attempts: 1,
        invalidation: "none".into(),
        continuation: "full".into(),
        cache_read_reported: None,
        cache_write_reported: None,
        usage_reported: None,
        timing: None,
        cost,
        tokens: Document::new(
            parse_json(r#"{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}"#)
                .unwrap(),
        )
        .unwrap(),
        time_created: 1_000,
        usage_anchor: None,
        outcome: None,
    }
}

fn totals(store: &Store, session: &str) -> (f64, i64, i64) {
    let row = store
        .snapshot()
        .unwrap()
        .get::<SessionTable>(&checkpoint::key(session))
        .unwrap()
        .unwrap();
    (row.cost, row.tokens_input, row.tokens_output)
}

fn admission(session: &str, input: &str, kind: &str, text: &str) -> Request {
    Request {
        id: checkpoint::message_id(input),
        session_id: checkpoint::id(session),
        input: session_pending::Message::decode(
            &parse_json(&format!(
                r#"{{"type":"{kind}","data":{{"text":"{text}"}},"delivery":"steer"}}"#
            ))
            .unwrap(),
        )
        .unwrap(),
        event_id: event::Id::new(format!("evt_retry_{text}").replace(' ', "_")).unwrap(),
        created: 9_000,
    }
}

fn admitted_text(row: &ycoding_store::session::Pending) -> String {
    let JsonValue::Object(data) = &row.data else {
        panic!()
    };
    let Some(JsonValue::String(text)) = data.get(&"text".into()) else {
        panic!()
    };
    text.to_utf8().unwrap()
}

struct NoSnapshots;

impl revert::Snapshots for NoSnapshots {
    fn capture(&self) -> Option<ycoding_schema::snapshot::Id> {
        None
    }

    fn files(
        &self,
        _: &ycoding_schema::snapshot::Id,
        _: &ycoding_schema::snapshot::Id,
    ) -> Result<Vec<ycoding_schema::schema::RelativePath>, revert::SnapshotFailure> {
        Ok(Vec::new())
    }

    fn restore(
        &self,
        _: &[(
            ycoding_schema::schema::RelativePath,
            ycoding_schema::snapshot::Id,
        )],
    ) -> Result<(), revert::SnapshotFailure> {
        Ok(())
    }

    fn diff(
        &self,
        _: &ycoding_schema::snapshot::Id,
        _: &ycoding_schema::snapshot::Id,
        _: &[ycoding_schema::schema::RelativePath],
    ) -> Result<Vec<ycoding_schema::file_diff::Info>, revert::SnapshotFailure> {
        Ok(Vec::new())
    }
}

async fn stage_revert(service: &Service, session: &session::Id, to: &str) {
    let info = service.get(session).unwrap().unwrap();
    revert::stage(
        service,
        &NoSnapshots,
        &info,
        &checkpoint::message_id(to),
        false,
        9_500,
    )
    .await
    .unwrap();
}

#[compio::test]
async fn a_compacted_session_keeps_every_message_its_context_and_its_usage() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let scenario = checkpoint::scenario(&client, &service, "ses_main", 1_000).await;
    let session = &scenario.session;
    checkpoint::publish(
        &service,
        "ses_main",
        "session.usage.recorded.1",
        1_000,
        r#","source":"decision","cost":0.25,"tokens":{"input":3,"output":2,"reasoning":0,"cache":{"read":0,"write":0}}"#,
    )
    .await;
    let first_user = scenario.ids.first_user.clone();
    client
        .submit(move |tx| {
            RequestTable::insert(
                tx,
                &request_row("preq_covered", "ses_main", Some(&first_user), Some(0.5)),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let state = || {
        let snapshot = store.snapshot().unwrap();
        (
            rows(&store, "ses_main"),
            service.compaction_history(session).unwrap(),
            totals(&store, "ses_main"),
            ledger(&store),
            latest_sequence(&snapshot, &"ses_main".into()).unwrap(),
            service.model_history(session).unwrap(),
            service.transcript(session).unwrap(),
            live_state::capture(&snapshot, session).unwrap(),
        )
    };
    let before = state();
    assert!(before.0.iter().any(|row| row.seq < scenario.through));
    assert!(matches!(
        &before.5[0].message,
        session_message::Info::Synthetic(synthetic)
            if synthetic.text.to_utf8().unwrap().contains("conversation-checkpoint")
    ));

    for now in [1_000, 1_000 + 8 * DAY] {
        let swept = service.prune_history(now, none, image_limit).await.unwrap();
        assert!(swept.failures.is_empty());
        assert_eq!(swept.pruned.messages, 0);
        assert_eq!(state(), before);
    }
}

#[compio::test]
async fn a_summary_survives_a_store_whose_covered_messages_an_earlier_version_removed() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let scenario = checkpoint::scenario(&client, &service, "ses_prepared", 1_000).await;
    assert_eq!(
        history_pruning::checkpoint(&store.snapshot().unwrap(), &scenario.session)
            .unwrap()
            .unwrap()
            .text
            .as_str(),
        Some(checkpoint::SUMMARY)
    );

    checkpoint::remove_covered(&store.client(), "ses_prepared", scenario.through);
    for obsolete in [
        &scenario.ids.first_user,
        &scenario.ids.fork_target,
        &scenario.ids.boundary,
    ] {
        assert!(
            store
                .snapshot()
                .unwrap()
                .get::<MessageTable>(&checkpoint::key(obsolete))
                .unwrap()
                .is_none()
        );
    }
    let prepared = history_pruning::checkpoint(&store.snapshot().unwrap(), &scenario.session)
        .unwrap()
        .unwrap();
    assert_eq!(prepared.text.as_str(), Some(checkpoint::SUMMARY));
    assert_eq!(
        service.model_history(&scenario.session).unwrap()[0]
            .message
            .encode(),
        history_pruning::checkpoint_message(&prepared)
            .unwrap()
            .message
            .encode()
    );
    assert!(
        !service
            .ensure_compaction_revision(&scenario.session, 1_001)
            .await
            .unwrap()
            .1
    );
    let left = rows(&store, "ses_prepared");
    assert_eq!(
        service.recent(&scenario.session, 1_000).unwrap().len(),
        left.len()
    );
}

#[compio::test]
async fn prepared_usage_invalidates_when_admission_receipts_are_backfilled() {
    let store = support::store();
    let client = store.client();
    let sessions = Service::new(client.clone());
    checkpoint::session(&client, "ses_usage_receipt");
    let input = checkpoint::user(
        &sessions,
        "ses_usage_receipt",
        "Attribute this request",
        1_000,
    )
    .await;
    let receipt = checkpoint::key(&input);
    let request_input = input.clone();
    client
        .submit(move |tx| {
            tx.delete::<AdmissionReceiptTable>(&receipt)?;
            RequestTable::insert(
                tx,
                &request_row(
                    "preq_usage_receipt",
                    "ses_usage_receipt",
                    Some(&request_input),
                    Some(0.5),
                ),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let _reports = report_support::start(client.clone());
    let views = usage_view::Service::new(sessions.clone(), None);
    prepared_support::publish(&client, &views);
    let revision = views.read_prepared(&[]).unwrap().unwrap().revision;
    let handle = client.analytics().unwrap();
    let attribution = || {
        handle
            .usage_data()
            .unwrap()
            .unwrap()
            .hints
            .values()
            .find(|hint| hint.input.input_id.as_lossless().as_str() == Some(input.as_str()))
            .unwrap()
            .resolved
            .clone()
    };
    assert!(!handle.usage_outdated().unwrap());
    assert_eq!(attribution(), None);
    let source_versions = client
        .snapshot()
        .unwrap()
        .versions(&[SessionTable::NAME, MessageTable::NAME, EventTable::NAME])
        .unwrap();

    sessions.backfill_admissions().await.unwrap();

    let snapshot = client.snapshot().unwrap();
    assert!(source_versions.current(&snapshot));
    assert!(
        snapshot
            .get::<AdmissionReceiptTable>(&checkpoint::key(&input))
            .unwrap()
            .is_some()
    );
    drop(snapshot);
    assert!(handle.usage_outdated().unwrap());
    assert_eq!(attribution(), None);
    assert_eq!(
        views.read_prepared(&[]).unwrap().unwrap().revision,
        revision,
        "reads serve the last good revision until republication"
    );

    prepared_support::publish(&client, &views);
    assert!(!handle.usage_outdated().unwrap());
    assert_ne!(
        views.read_prepared(&[]).unwrap().unwrap().revision,
        revision
    );
    let anchor = attribution().unwrap();
    assert_eq!(
        anchor.session_id.as_lossless().as_str(),
        Some("ses_usage_receipt")
    );
    assert_eq!(anchor.input_id.as_lossless().as_str(), Some(input.as_str()));
}

#[test]
fn usage_pricing_releases_its_source_snapshot_and_rejects_stale_publication() {
    let store = support::store();
    let client = store.client();
    client
        .submit(|tx| {
            let mut request = request_row("preq_unpriced", "ses_one", None, None);
            request.usage_reported = Some(1);
            RequestTable::insert(tx, &request)
        })
        .unwrap()
        .wait()
        .unwrap();
    let _reports = report_support::start(client.clone());
    while !usage_cells::maintain(&client).unwrap() {}
    let observed = Arc::new(AtomicUsize::new(0));
    let changed = Arc::new(AtomicBool::new(false));
    let pricing_client = client.clone();
    let pricing_observed = observed.clone();
    let pricing_changed = changed.clone();
    let pricing: usage_view::PricingReader = Arc::new(move |_| {
        let mut snapshots = Vec::new();
        for _ in 0..Options::core().max_snapshots {
            match pricing_client.transcript_snapshot() {
                Ok(snapshot) => snapshots.push(snapshot),
                Err(ycoding_store::Error::SnapshotLimit) => break,
                Err(error) => return Err(error),
            }
        }
        pricing_observed.store(snapshots.len(), Ordering::SeqCst);
        drop(snapshots);
        if !pricing_changed.swap(true, Ordering::SeqCst) {
            pricing_client
                .submit(|tx| {
                    let key = checkpoint::key("ses_one");
                    let mut session = tx.get::<SessionTable>(&key)?.unwrap();
                    session.time_updated += 1;
                    SessionTable::put(tx, &session)
                })?
                .wait()?;
        }
        Ok(None)
    });
    let views = usage_view::Service::new(Service::new(client), Some(pricing));

    assert!(views.publish().unwrap());
    assert!(changed.load(Ordering::SeqCst));
    assert_eq!(
        observed.load(Ordering::SeqCst),
        Options::core().max_snapshots
    );
    assert!(views.refresh_in().unwrap().is_some());
}

#[compio::test]
async fn admission_receipt_rejects_unbounded_metadata_provenance() {
    let store = support::store();
    let service = Service::new(store.client());
    let body = "PRIVATE_BODY_SENTINEL".repeat(2_000);
    let request = Request {
        id: session_message::Id::new("msg_metadata_provenance").unwrap(),
        session_id: session::Id::new("ses_one").unwrap(),
        input: session_pending::Message::decode(
            &ObjectEncoder::new()
                .field("type", "synthetic")
                .field(
                    "data",
                    &ObjectEncoder::new()
                        .field("text", "ordinary synthetic input")
                        .field(
                            "metadata",
                            &ObjectEncoder::new()
                                .field("source", body.as_str())
                                .field("groupID", body.as_str())
                                .field("memberSessionID", body.as_str())
                                .field("inputOrigin", body.as_str())
                                .field("memberSequence", &9_223_372_036_854_775_808.0)
                                .field(
                                    "goalDecision",
                                    &ObjectEncoder::new()
                                        .field("outcome", body.as_str())
                                        .field(
                                            "candidate",
                                            &ObjectEncoder::new()
                                                .field("fingerprint", body.as_str())
                                                .finish(),
                                        )
                                        .finish(),
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .field("delivery", "steer")
                .finish(),
        )
        .unwrap(),
        event_id: event::Id::new("evt_metadata_provenance").unwrap(),
        created: 9_000,
    };
    service.admit(request.clone()).await.unwrap();
    let receipt = service
        .admission(&request.session_id, &request.id, "synthetic")
        .unwrap()
        .unwrap();
    assert!(receipt.input_origin.is_none());
    assert!(receipt.coordination_group_id.is_none());
    assert!(receipt.notice_source.is_none());
    assert!(receipt.notice_group_id.is_none());
    assert!(receipt.notice_member_session_id.is_none());
    assert!(receipt.notice_member_sequence.is_none());
    assert!(receipt.goal_decision.is_none());
    assert!(!format!("{receipt:?}").contains(&body));
}

#[compio::test]
async fn legacy_admission_receipts_are_ready_before_pruning() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let scenario = checkpoint::scenario(&client, &service, "ses_legacy", 1_000).await;
    let id = session_message::Id::new(scenario.ids.covered_user.as_str()).unwrap();
    let admitted = events(&store, "ses_legacy")
        .into_iter()
        .find(|event| {
            matches!(&event.data, JsonValue::Object(data)
            if data.get(&"inputID".into()) == Some(&JsonValue::String(id.as_lossless().clone())))
        })
        .unwrap();
    let key = checkpoint::key(&scenario.ids.covered_user);
    client
        .submit(move |tx| tx.delete::<AdmissionReceiptTable>(&key))
        .unwrap()
        .await
        .unwrap();
    assert!(
        service
            .admission(&scenario.session, &id, "user")
            .unwrap()
            .is_none()
    );

    service.backfill_admissions().await.unwrap();
    let receipt = service
        .admission(&scenario.session, &id, "user")
        .unwrap()
        .unwrap();
    assert_eq!(receipt.admitted_seq, admitted.seq);
    assert_eq!(receipt.time_created, admitted.created);
    assert_eq!(
        receipt
            .text_digest
            .as_ref()
            .and_then(|digest| digest.as_str()),
        Some(
            ycoding_core::session::prompt_cache::sha256(
                &ycoding_core::session::prompt_cache::canonical_json(&JsonValue::String(
                    "Third request".into()
                ))
            )
            .as_str()
        )
    );
    service.backfill_admissions().await.unwrap();
    assert_eq!(
        service.admission(&scenario.session, &id, "user").unwrap(),
        Some(receipt)
    );
}

#[compio::test]
async fn a_retry_of_a_prompt_an_earlier_version_removed_returns_original_admission_until_revert() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let scenario = checkpoint::scenario(&client, &service, "ses_main", 1_000).await;
    let session = &scenario.session;
    let covered = scenario.ids.covered_user.clone();
    let original = events(&store, "ses_main")
        .into_iter()
        .find(|event| {
            event.type_.as_str() == Some("session.input.admitted.1")
                && matches!(&event.data, JsonValue::Object(data)
                    if data.get(&"inputID".into()) == Some(&JsonValue::String(covered.as_str().into())))
        })
        .unwrap();
    checkpoint::remove_covered(&store.client(), "ses_main", scenario.through);
    let admitted = EventTable::primary_key(&original);
    store
        .submit(move |tx| tx.delete::<EventTable>(&admitted))
        .unwrap()
        .await
        .unwrap();
    let present = || {
        store
            .snapshot()
            .unwrap()
            .get::<MessageTable>(&checkpoint::key(&covered))
            .unwrap()
            .is_some()
    };
    assert!(!present());
    let before = counts(&store, "ses_main");
    assert!(
        !events(&store, "ses_main")
            .iter()
            .any(|event| event.id == original.id)
    );
    let receipt = service
        .admission(
            session,
            &session_message::Id::new(covered.as_str()).unwrap(),
            "user",
        )
        .unwrap()
        .unwrap();
    assert_eq!(receipt.id.to_utf8().unwrap(), covered);
    assert_eq!(receipt.admitted_seq, original.seq);
    assert_eq!(receipt.time_created, original.created);
    assert!(matches!(
        service
            .admit(admission("ses_main", &covered, "user", "Changed text"))
            .await,
        Err(ycoding_store::Error::Domain {
            kind: "history_pruned",
            ..
        })
    ));
    assert!(service.pending_list(session).unwrap().is_empty());
    assert!(!present());
    assert_eq!(counts(&store, "ses_main"), before);

    let synthetic = service
        .admit(admission(
            "ses_main",
            &covered,
            "synthetic",
            "Synthetic reuse",
        ))
        .await
        .unwrap_err();
    assert!(matches!(
        synthetic,
        ycoding_store::Error::Domain {
            kind: "input_identity",
            ..
        }
    ));
    assert_eq!(counts(&store, "ses_main"), before);

    stage_revert(&service, session, &scenario.ids.tail_user).await;
    let info = service.get(session).unwrap().unwrap();
    revert::commit(&service, &info, 9_600).await.unwrap();
    let readmitted = service
        .admit(admission("ses_main", &covered, "user", "Changed again"))
        .await
        .unwrap();
    assert!(readmitted.admitted_seq > original.seq);
    assert_eq!(admitted_text(&readmitted), "Changed again");
    assert_eq!(
        service
            .pending_list(session)
            .unwrap()
            .iter()
            .map(|row| row.id.to_utf8().unwrap())
            .collect::<Vec<_>>(),
        [covered]
    );
}

#[compio::test]
async fn startup_backfill_and_repeated_sweep_are_idempotent() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    checkpoint::scenario(&client, &service, "ses_first", 1).await;
    checkpoint::scenario(&client, &service, "ses_second", 1).await;
    let before = [counts(&store, "ses_first"), counts(&store, "ses_second")];
    let swept = service
        .prune_history(120_000, none, image_limit)
        .await
        .unwrap();
    let after = [counts(&store, "ses_first"), counts(&store, "ses_second")];
    assert!(swept.failures.is_empty());
    assert_eq!([after[0].0, after[1].0], [before[0].0, before[1].0]);
    assert_eq!(swept.pruned.messages, 0);
    assert_eq!(
        swept.pruned.events,
        before[0].1 - after[0].1 + before[1].1 - after[1].1
    );
    let repeated = service
        .prune_history(120_000, none, image_limit)
        .await
        .unwrap();
    assert_eq!(repeated.pruned, history_pruning::Pruned::default());
    assert!(repeated.failures.is_empty());
    assert_eq!(
        [counts(&store, "ses_first"), counts(&store, "ses_second")],
        after
    );
}

#[compio::test]
async fn summary_floor_may_precede_the_context_state_boundary() {
    let store = support::store();
    let service = Service::new(store.client());
    let scenario = checkpoint::scenario(&store.client(), &service, "ses_main", 1).await;
    let tail = scenario.ids.failed_tail.clone();
    store
        .submit(move |tx| {
            let message = tx.get::<MessageTable>(&checkpoint::key(&tail))?.unwrap();
            let mut state = tx
                .get::<ContextStateTable>(&checkpoint::key("ses_main"))?
                .unwrap();
            state.covered_through_seq = Some(message.seq);
            state.covered_through_message_id = Some(message.id);
            ContextStateTable::put(tx, &state)
        })
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        history_pruning::checkpoint(&store.snapshot().unwrap(), &scenario.session)
            .unwrap()
            .unwrap()
            .through,
        scenario.through
    );
}

#[compio::test]
async fn a_second_compaction_builds_on_the_same_summary_after_covered_rows_are_gone_and_a_reopen() {
    use ycoding_core::session::{
        compaction::{self, Input, LiveState},
        compaction_job::{EndInput, Lease, Target},
        compaction_policy::Resolved,
        compaction_summary::checkpoint_memory,
        context_manifest::{CoveredThrough, Manifest, RollingSummary, payload_digest},
        summary_toon::{self, Confidence, Fact, Memory},
    };
    use ycoding_schema::schema::NonNegativeInt;
    let directory =
        std::env::temp_dir().join(format!("ycoding-core-recompact-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("core.redb");
    let store = file_store(&path, 46);
    let catalog = store.catalog();
    let client = store.client();
    let service = Service::new(client.clone());
    let name = "ses_recompact";
    let session = checkpoint::id(name);
    checkpoint::session(&client, name);
    checkpoint::user(&service, name, "Keep release verification in view", 1).await;
    let message = checkpoint::run(
        &service,
        name,
        "Release plan",
        checkpoint::Outcome::Succeeded,
        2,
    )
    .await;
    let message_id = checkpoint::message_id(&message);
    let row = client
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&checkpoint::key(&message))
        .unwrap()
        .unwrap();
    let admit = |revision| AdmitInput {
        id: None,
        session: session.clone(),
        trigger: session_compaction::Trigger::Automatic,
        requested_through_message: message_id.clone(),
        requested_through_seq: row.seq,
        base_context_revision: revision,
        target_max_input_tokens: 4000,
        config_digest: "d".repeat(64),
        pressure: None,
    };
    let number = |value| NonNegativeInt::new(value).unwrap();
    let boundary = CoveredThrough {
        message_id: message_id.clone(),
        seq: number(row.seq),
    };
    let memory = Memory {
        through_sequence: row.seq,
        objective: "Release verification".into(),
        in_progress: vec![],
        pending: vec![],
        blocked: vec![],
        decision: vec![],
        skill: vec![],
        requirements: vec![],
        acceptance_criteria: vec![],
        current_state: "Release verification is pending".into(),
        facts: (0..16)
            .map(|index| Fact {
                text: format!(
                    "Superseded trace {index}: {}",
                    "redundant status detail ".repeat(80)
                ),
                confidence: Confidence::Confirmed,
            })
            .collect(),
        preferences: vec![],
        constraints: vec![],
        completed: vec![],
        unresolved: vec![],
        important_identifiers: vec![],
        continuation: "Verify the release".into(),
    };
    let first = Manifest {
        base_context_revision: number(0),
        covered_through: boundary.clone(),
        protected_state: vec![],
        exclusions: vec![],
        summary: Some(RollingSummary {
            text: summary_toon::encode(&memory).into(),
            covered_through: boundary.clone(),
            digest: payload_digest(&row.data).into(),
        }),
        remote: None,
        remote_item: None,
        input_tokens: 20_000,
        retained_tokens: 8_000,
    };
    let lease = |now| Lease {
        owner: "owner".into(),
        now,
        expires_at: now + 10,
    };
    let settlement =
        |job: &ycoding_store::session::Job, revision, manifest: Manifest, now| EndInput {
            basis: None,
            fence: None,
            id: session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap(),
            owner: "owner".into(),
            revision,
            boundary: session_compaction::Boundary {
                message_id: boundary.message_id.clone(),
                seq: boundary.seq,
            },
            metrics: session_compaction::Metrics {
                excluded_messages: number(0),
                excluded_parts: number(0),
                input_tokens: number(manifest.input_tokens),
                retained_tokens: number(manifest.retained_tokens),
            },
            manifest,
            now,
        };
    service.compaction_admit(admit(0), 3).await.unwrap();
    let job = service
        .compaction_claim(Target::Session(session.clone()), lease(4))
        .await
        .unwrap()
        .unwrap();
    let ended = service
        .compaction_end(settlement(&job, 1, first, 5))
        .await
        .unwrap();
    let fork = service.fork(&session, None).await.unwrap();
    let inherited = service.model_history(&fork.id).unwrap();
    assert_eq!(
        checkpoint_memory(row.seq, &inherited[0].message),
        Some(memory)
    );
    let policy = Resolved {
        max_manifest_bytes: 4096,
        ..Resolved::default()
    };
    assert_eq!(ended.status.as_str(), Some("ended"));
    service.compaction_admit(admit(1), 7).await.unwrap();
    let job = service
        .compaction_claim(Target::Session(session.clone()), lease(8))
        .await
        .unwrap()
        .unwrap();
    let expected = compaction::manifest(Input {
        store: &service,
        job: &job,
        policy: &policy,
        helper_input_tokens: None,
        rank: None,
        token_ratio: 1.0,
        overhead_tokens: 0,
        generate: None,
        live_state: Arc::new(|_| Ok(LiveState::default())),
    })
    .await
    .unwrap();
    checkpoint::remove_covered(&store.client(), name, row.seq);
    assert!(
        client
            .snapshot()
            .unwrap()
            .get::<MessageTable>(&checkpoint::key(&message))
            .unwrap()
            .is_none()
    );
    drop(service);
    store.shutdown().unwrap();
    assert_eq!(
        client.active_snapshots(),
        0,
        "shutdown must release snapshots"
    );
    drop(client);
    let reopened = Store::open(&path, Options::core(), catalog).unwrap();
    let service = Service::new(reopened.client());
    let manifest = compaction::manifest(Input {
        store: &service,
        job: &job,
        policy: &policy,
        helper_input_tokens: None,
        rank: None,
        token_ratio: 1.0,
        overhead_tokens: 0,
        generate: None,
        live_state: Arc::new(|_| Ok(LiveState::default())),
    })
    .await
    .unwrap();
    assert_eq!(manifest, expected);
    assert!(manifest.retained_tokens < manifest.input_tokens);
    let ended = service
        .compaction_end(settlement(&job, 2, manifest.clone(), 9))
        .await
        .unwrap();
    assert_eq!(
        service
            .compaction_end(settlement(&job, 2, manifest, 9))
            .await
            .unwrap(),
        ended
    );
    let snapshot = reopened.snapshot().unwrap();
    let current = history_pruning::checkpoint(&snapshot, &session)
        .unwrap()
        .unwrap();
    assert_eq!(current.state.revision, 2);
    assert_eq!(current.through, row.seq);
    drop(snapshot);
    drop(service);
    reopened.shutdown().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[compio::test]
async fn file_pruning_waits_for_backup_without_blocking_runtime_or_writer_and_restores() {
    use ycoding_store::{Options, backup};
    let directory =
        std::env::temp_dir().join(format!("ycoding-core-prune-backup-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("core.redb");
    let store = file_store(&path, 42);
    let client = store.client();
    let service = Service::new(client.clone());
    checkpoint::scenario(&client, &service, "ses_backup", 1).await;
    let before = counts(&store, "ses_backup");
    let original_messages = rows(&store, "ses_backup");
    let original_events = events(&store, "ses_backup");
    let (entered, started) = futures_channel::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let backup_client = client.clone();
    let worker = std::thread::spawn(move || {
        backup_client
            .prepare_pruning(2, |_| {
                entered.send(()).unwrap();
                wait.recv().unwrap();
                Ok(u64::MAX)
            })
            .unwrap()
    });
    started.await.unwrap();
    use futures_util::FutureExt;
    let mut pruning = std::pin::pin!(service.prune_history(120_000, none, image_limit).fuse());
    futures_util::select! {
        result = pruning.as_mut() => panic!("pruning settled before backup: {result:?}"),
        result = ycoding_core::exec::timeout(std::time::Duration::from_secs(5), async {
            ycoding_core::exec::yield_now().await;
            client.submit(|_| Ok(())).unwrap().await.unwrap();
        }).fuse() => result.unwrap(),
    }
    assert_eq!(counts(&store, "ses_backup"), before);
    assert!(!backup::path(&path).exists());
    assert!(!backup::marker(&path).exists());
    release.send(()).unwrap();
    let pruned = ycoding_core::exec::timeout(std::time::Duration::from_secs(10), &mut pruning)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(worker.join().unwrap(), backup::Status::Ready);
    assert!(pruned.failures.is_empty());
    assert!(pruned.pruned.events > 0);
    assert!(backup::marker(&path).is_file());
    let restored_path = directory.join("restored.redb");
    std::fs::copy(backup::path(&path), &restored_path).unwrap();
    let restored = Store::open(&restored_path, Options::core(), store.catalog()).unwrap();
    assert_eq!(counts(&restored, "ses_backup"), before);
    assert_eq!(rows(&restored, "ses_backup"), original_messages);
    assert_eq!(events(&restored, "ses_backup"), original_events);
    restored.shutdown().unwrap();
    store.shutdown().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[compio::test]
async fn invalid_backup_keeps_all_rows_until_retry() {
    use ycoding_store::backup;
    let directory = std::env::temp_dir().join(format!(
        "ycoding-core-refused-backup-{}",
        std::process::id()
    ));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("core.redb");
    let store = file_store(&path, 43);
    let service = Service::new(store.client());
    checkpoint::scenario(&store.client(), &service, "ses_backup", 1).await;
    let before = counts(&store, "ses_backup");
    std::fs::write(backup::path(&path), b"invalid backup").unwrap();
    assert_eq!(
        service
            .prune_history(120_000, none, image_limit)
            .await
            .unwrap()
            .pruned,
        history_pruning::Pruned::default()
    );
    assert_eq!(counts(&store, "ses_backup"), before);
    assert_eq!(service.retain(30 * DAY, 7, none).await.unwrap().deleted, 0);
    assert_eq!(counts(&store, "ses_backup"), before);
    assert!(!backup::marker(&path).exists());
    std::fs::remove_file(backup::path(&path)).unwrap();
    assert!(
        service
            .prune_history(120_001, none, image_limit)
            .await
            .unwrap()
            .pruned
            .events
            > 0
    );
    assert!(backup::marker(&path).is_file());
    drop(service);
    store.shutdown().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[compio::test]
async fn empty_sweeps_do_not_seal_backup_and_first_retention_deletion_is_restorable() {
    use ycoding_store::{Options, backup};
    let directory =
        std::env::temp_dir().join(format!("ycoding-core-lazy-backup-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("core.redb");
    let store = file_store(&path, 44);
    let service = Service::new(store.client());
    assert_eq!(
        service
            .prune_history(30 * DAY, none, image_limit)
            .await
            .unwrap()
            .pruned,
        history_pruning::Pruned::default()
    );
    assert_eq!(service.retain(30 * DAY, 7, none).await.unwrap().deleted, 0);
    assert!(
        service
            .remove_idle(&checkpoint::id("ses_absent"), 30 * DAY, 23 * DAY, none)
            .await
            .unwrap()
            .members
            .is_empty()
    );
    assert!(!backup::path(&path).exists());
    assert!(!backup::marker(&path).exists());
    checkpoint::session(&store.client(), "ses_idle");
    let original = service.get(&checkpoint::id("ses_idle")).unwrap().unwrap();
    std::fs::write(backup::path(&path), b"invalid backup").unwrap();
    assert_eq!(service.retain(30 * DAY, 7, none).await.unwrap().deleted, 0);
    assert_eq!(
        service.get(&checkpoint::id("ses_idle")).unwrap(),
        Some(original.clone())
    );
    std::fs::remove_file(backup::path(&path)).unwrap();
    assert_eq!(service.retain(30 * DAY, 7, none).await.unwrap().deleted, 1);
    assert!(service.get(&checkpoint::id("ses_idle")).unwrap().is_none());
    assert!(backup::marker(&path).is_file());
    let restored_path = directory.join("restored.redb");
    std::fs::copy(backup::path(&path), &restored_path).unwrap();
    let restored = Store::open(&restored_path, Options::core(), store.catalog()).unwrap();
    assert_eq!(
        Service::new(restored.client())
            .get(&checkpoint::id("ses_idle"))
            .unwrap(),
        Some(original)
    );
    restored.shutdown().unwrap();
    store.shutdown().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[compio::test]
async fn settled_sweep_keeps_projections_context_and_latest_lifecycle_at_exact_grace() {
    let store = support::store();
    let service = Service::new(store.client());
    let name = "ses_grace";
    let id = checkpoint::id(name);
    checkpoint::session(&store.client(), name);
    checkpoint::user(&service, name, "Request", 1).await;
    checkpoint::observe(&service, name, "team-view", "Earlier", 1).await;
    checkpoint::run(&service, name, "Error", checkpoint::Outcome::Failed, 1).await;
    checkpoint::observe(&service, name, "team-view", "Later", 2).await;
    checkpoint::run(&service, name, "Answer", checkpoint::Outcome::Succeeded, 2).await;
    checkpoint::publish(
        &service,
        name,
        "session.synthetic.1",
        3,
        r#", "text":"After terminal""#,
    )
    .await;
    let original = events(&store, name);
    let model = service.model_history(&id).unwrap();
    let transcript = service.transcript(&id).unwrap();
    assert_eq!(
        service
            .prune_history(60_001, none, image_limit)
            .await
            .unwrap()
            .pruned
            .events,
        0
    );
    let expected: Vec<_> = original
        .iter()
        .filter(|e| match e.type_.as_str().unwrap() {
            "session.execution.started.1" | "session.step.started.1" => !original
                .iter()
                .any(|later| later.type_ == e.type_ && later.seq > e.seq),
            "session.tool.success.1"
            | "session.tool.failed.1"
            | "session.input.consumed.1"
            | "session.text.started.1"
            | "session.text.ended.1"
            | "session.tool.input.started.1"
            | "session.tool.called.1" => false,
            _ => true,
        })
        .cloned()
        .collect();
    let sweep = service
        .prune_history(60_002, none, image_limit)
        .await
        .unwrap();
    assert!(sweep.failures.is_empty());
    assert_eq!(sweep.pruned.events, original.len() - expected.len());
    assert_eq!(events(&store, name), expected);
    assert_eq!(service.model_history(&id).unwrap(), model);
    assert_eq!(service.transcript(&id).unwrap(), transcript);
    assert_eq!(
        service
            .prune_history(60_002, none, image_limit)
            .await
            .unwrap()
            .pruned
            .events,
        0
    );
}

#[compio::test]
async fn settled_sweep_retires_only_legacy_progress_through_terminal_while_busy() {
    let store = support::store();
    let service = Service::new(store.client());
    let name = "ses_progress";
    checkpoint::session(&store.client(), name);
    checkpoint::publish(&service, name, "session.execution.started.1", 1, "").await;
    let legacy = || {
        let event = checkpoint::event(
            name,
            "session.tool.progress.1",
            1,
            r#","assistantMessageID":"msg_legacy","callID":"legacy","structured":{},"content":[]"#,
        );
        store
            .submit(move |tx| ycoding_store::session::append(tx, &event, None).map(|_| ()))
            .unwrap()
            .wait()
            .unwrap();
    };
    legacy();
    checkpoint::publish(&service, name, "session.execution.succeeded.1", 1, "").await;
    checkpoint::publish(&service, name, "session.execution.started.1", 2, "").await;
    legacy();
    let mut expected = events(&store, name);
    let progress = expected
        .iter()
        .position(|e| e.type_.as_str() == Some("session.tool.progress.1"))
        .unwrap();
    expected.remove(progress);
    let sweep = service
        .prune_history(3, move || vec![checkpoint::id(name)], image_limit)
        .await
        .unwrap();
    assert!(sweep.failures.is_empty());
    assert_eq!(sweep.pruned.events, 1);
    assert_eq!(events(&store, name), expected);
}

#[compio::test]
async fn settled_sweep_replaces_projected_fork_images_at_exact_idle_boundary() {
    let store = support::store();
    let service = Service::new(store.client());
    let name = "ses_image";
    checkpoint::session(&store.client(), name);
    checkpoint::publish(&service, name, "session.execution.started.1", 1, "").await;
    let id = "msg_image";
    let at = format!(r#","assistantMessageID":"{id}""#);
    for (kind, fields) in [
        (
            "session.step.started.1",
            r#","agent":"build","model":{"providerID":"test","id":"test"}"#,
        ),
        (
            "session.tool.input.started.1",
            r#","callID":"c","name":"capture""#,
        ),
        (
            "session.tool.called.1",
            r#","callID":"c","input":{},"executed":false"#,
        ),
        (
            "session.tool.success.1",
            r#","callID":"c","executed":false,"structured":{"keep":"notes","nested":["LARGE"]},"result":[{"type":"file","mime":"image/jpeg","uri":"data:image/jpeg;base64,eHl6"},{"type":"file","mime":"image/webp","uri":"data:image/webp;base64,MTIz"}],"content":[{"type":"file","mime":"image/png","uri":"data:image/png;base64,YWJj"},{"type":"text","text":"caption"}]"#,
        ),
        (
            "session.step.ended.1",
            r#","finish":"stop","cost":0,"tokens":{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}"#,
        ),
    ] {
        checkpoint::publish(
            &service,
            name,
            kind,
            1,
            &format!("{at}{fields}").replace("LARGE", &"A".repeat(51_204)),
        )
        .await;
    }
    checkpoint::publish(&service, name, "session.execution.succeeded.1", 1, "").await;
    let fork = service.fork(&checkpoint::id(name), None).await.unwrap();
    let child = fork.id.as_lossless().to_utf8().unwrap();
    checkpoint::publish(&service, &child, "session.execution.started.1", 2, "").await;
    checkpoint::publish(&service, &child, "session.execution.succeeded.1", 2, "").await;
    checkpoint::compaction(
        &store.client(),
        &service,
        name,
        id,
        checkpoint::Compaction::Ended,
        3,
    )
    .await;
    let message = |session: &str| {
        rows(&store, session)
            .into_iter()
            .find(|row| row.type_.as_str() == Some("assistant"))
            .unwrap()
            .data
    };
    let inherited = message(&child);
    assert!(ycoding_schema::stringify_json(&inherited).contains("YWJj"));
    assert!(
        service
            .prune_history(DAY, none, image_limit)
            .await
            .unwrap()
            .failures
            .is_empty()
    );
    let settled = || {
        events(&store, name)
            .iter()
            .any(|e| e.type_.as_str() == Some("session.tool.success.1"))
    };
    assert!(settled());
    assert!(
        service
            .prune_history(DAY + 1, none, image_limit)
            .await
            .unwrap()
            .failures
            .is_empty()
    );
    assert!(!settled());
    assert_eq!(message(&child), inherited);
    assert!(
        service
            .prune_history(DAY + 2, none, image_limit)
            .await
            .unwrap()
            .failures
            .is_empty()
    );
    let rewritten = ycoding_schema::stringify_json(&message(&child));
    assert!(rewritten.contains("[Image removed from stored history: image/png, 1 KiB]"));
    assert!(rewritten.contains("[Image removed from stored history: image/jpeg, 1 KiB]"));
    assert!(rewritten.contains("[Image removed from stored history: image/webp, 1 KiB]"));
    assert!(
        ["YWJj", "eHl6", "MTIz"]
            .iter()
            .all(|data| !rewritten.contains(data))
    );
    assert!(rewritten.contains("[51204 bytes of base64 data omitted]"));
    assert!(rewritten.contains("caption") && rewritten.contains("notes"));
    let covered = ycoding_schema::stringify_json(&message(name));
    assert!(covered.contains("YWJj") && !covered.contains("[Image removed"));
    assert_eq!(
        service.transcript(&checkpoint::id(name)).unwrap()[0].id(),
        &checkpoint::message_id(id)
    );
    assert!(!settled());
}

#[compio::test]
async fn settled_sweep_preserves_unprojected_call_evidence() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let name = "ses_damaged";
    checkpoint::session(&client, name);
    let assistant =
        checkpoint::run(&service, name, "Answer", checkpoint::Outcome::Succeeded, 1).await;
    client
        .submit(move |tx| {
            let mut row = tx
                .get::<MessageTable>(&checkpoint::key(&assistant))?
                .unwrap();
            let JsonValue::Object(fields) = &mut row.data else {
                unreachable!()
            };
            fields.insert("content".into(), JsonValue::Array(vec![]));
            MessageTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    let success = events(&store, name)
        .into_iter()
        .find(|e| e.type_.as_str() == Some("session.tool.success.1"))
        .unwrap();
    service
        .prune_history(60_001, none, image_limit)
        .await
        .unwrap();
    assert!(events(&store, name).contains(&success));
}

#[compio::test]
async fn settled_sweep_invalid_backup_bounded_pause_and_reopen_keep_original() {
    use ycoding_store::{Options, backup};
    let dir = std::env::temp_dir().join(format!("ycoding-settled-backup-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("eligible.redb");
    let store = file_store(&path, 46);
    let client = store.client();
    let service = Service::new(client.clone());
    let name = "ses_resume";
    let id = checkpoint::id(name);
    checkpoint::session(&client, name);
    checkpoint::publish(&service, name, "session.execution.started.1", 1, "").await;
    for i in 0..204 {
        checkpoint::publish(
            &service,
            name,
            "session.synthetic.1",
            1,
            &format!(r#","text":"note {i}""#),
        )
        .await;
    }
    checkpoint::publish(&service, name, "session.execution.succeeded.1", 2, "").await;
    let original = events(&store, name);
    let first = checkpoint::key(original[1].id.as_str().unwrap());
    std::fs::write(backup::path(&path), b"not a backup").unwrap();
    assert_eq!(
        service
            .prune_history(60_002, none, image_limit)
            .await
            .unwrap()
            .pruned
            .events,
        0
    );
    assert_eq!(events(&store, name), original);
    std::fs::remove_file(backup::path(&path)).unwrap();
    let observing = client.clone();
    let partial = service
        .prune_settled(
            &id,
            60_002,
            move || {
                if observing
                    .snapshot()
                    .unwrap()
                    .get::<EventTable>(&first)
                    .unwrap()
                    .is_none()
                {
                    vec![checkpoint::id(name)]
                } else {
                    Vec::new()
                }
            },
            image_limit,
        )
        .await
        .unwrap();
    assert_eq!(partial.events, 99);
    let catalog = store.catalog();
    drop(service);
    drop(client);
    store.shutdown().unwrap();
    let copy = dir.join("restored.redb");
    std::fs::copy(backup::path(&path), &copy).unwrap();
    let restored = Store::open(&copy, Options::core(), catalog).unwrap();
    assert_eq!(events(&restored, name), original);
    restored.shutdown().unwrap();
    let reopened = Store::open(&path, Options::core(), catalog).unwrap();
    let service = Service::new(reopened.client());
    assert_eq!(
        service
            .prune_history(60_003, none, image_limit)
            .await
            .unwrap()
            .pruned
            .events,
        105
    );
    assert_eq!(
        service
            .prune_history(60_003, none, image_limit)
            .await
            .unwrap()
            .pruned
            .events,
        0
    );
    assert_eq!(counts(&reopened, name), (204, 2));
    drop(service);
    reopened.shutdown().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[compio::test]
async fn settled_sweep_exempts_remote_staged_busy_and_newer_executions() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let busy = checkpoint::id("ses_busy");
    for name in [
        "ses_remote",
        "ses_staged",
        "ses_busy",
        "ses_newer",
        "ses_unchecked",
    ] {
        checkpoint::session(&client, name);
        let message = checkpoint::user(&service, name, "Request", 1).await;
        let answer = checkpoint::run(
            &service,
            name,
            "Response",
            checkpoint::Outcome::Succeeded,
            1,
        )
        .await;
        match name {
            "ses_remote" => {
                checkpoint::compaction(
                    &client,
                    &service,
                    name,
                    &answer,
                    checkpoint::Compaction::Remote,
                    2,
                )
                .await;
            }
            "ses_staged" => stage_revert(&service, &checkpoint::id(name), &message).await,
            "ses_newer" => {
                checkpoint::publish(&service, name, "session.execution.started.1", 2, "").await
            }
            "ses_unchecked" => {
                service
                    .compaction_admit(
                        AdmitInput {
                            id: None,
                            session: checkpoint::id(name),
                            trigger: session_compaction::Trigger::Manual,
                            requested_through_message: checkpoint::message_id(&answer),
                            requested_through_seq: checkpoint::seq(&client, &answer),
                            base_context_revision: 0,
                            target_max_input_tokens: 1000,
                            config_digest: "a".repeat(64),
                            pressure: None,
                        },
                        2,
                    )
                    .await
                    .unwrap();
            }
            _ => {}
        }
    }
    let state = || {
        [
            "ses_remote",
            "ses_staged",
            "ses_busy",
            "ses_newer",
            "ses_unchecked",
        ]
        .map(|n| (events(&store, n), rows(&store, n)))
    };
    let before = state();
    let sweep = service
        .prune_history(DAY + 1, move || vec![busy.clone()], image_limit)
        .await
        .unwrap();
    assert!(sweep.failures.is_empty());
    assert_eq!(sweep.pruned, history_pruning::Pruned::default());
    assert_eq!(state(), before);
}

#[compio::test]
async fn settled_sweep_does_not_erase_an_unchecked_work_declaration() {
    use ycoding_core::{
        job::Jobs,
        session::completion::{Completion, Page},
    };
    let store = support::store();
    let service = Service::new(store.client());
    let name = "ses_unverified";
    let id = checkpoint::id(name);
    checkpoint::session(&store.client(), name);
    checkpoint::user(&service, name, "Finish", 1).await;
    checkpoint::publish(&service, name, "session.execution.started.1", 1, "").await;
    let at = r#","assistantMessageID":"msg_declare""#;
    for (kind, fields) in [
        (
            "session.step.started.1",
            r#","agent":"build","model":{"providerID":"test","id":"test"}"#,
        ),
        (
            "session.tool.input.started.1",
            r#","callID":"declare","name":"task_complete""#,
        ),
        (
            "session.tool.called.1",
            r#","callID":"declare","input":{},"executed":false"#,
        ),
        (
            "session.tool.success.1",
            r#","callID":"declare","executed":false,"content":[],"structured":{"recorded":true}"#,
        ),
        (
            "session.step.ended.1",
            r#","finish":"tool-calls","cost":0,"tokens":{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}"#,
        ),
    ] {
        checkpoint::publish(&service, name, kind, 1, &format!("{at}{fields}")).await;
    }
    let at = r#","assistantMessageID":"msg_done""#;
    for (kind, fields) in [
        (
            "session.step.started.1",
            r#","agent":"build","model":{"providerID":"test","id":"test"}"#,
        ),
        ("session.text.started.1", r#","ordinal":0"#),
        ("session.text.ended.1", r#","ordinal":0,"text":"Done""#),
        (
            "session.step.ended.1",
            r#","finish":"stop","cost":0,"tokens":{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}"#,
        ),
    ] {
        checkpoint::publish(&service, name, kind, 1, &format!("{at}{fields}")).await;
    }
    checkpoint::publish(&service, name, "session.execution.succeeded.1", 1, "").await;
    service
        .prune_history(60_001, none, image_limit)
        .await
        .unwrap();
    let completion = Completion::new(service.clone(), Jobs::new());
    let active = id.clone();
    completion
        .complete(&id, Arc::new(move || vec![active.clone()]))
        .await
        .unwrap();
    assert_eq!(
        completion
            .latest(Page {
                after: None,
                limit: 10
            })
            .unwrap()
            .data
            .len(),
        1
    );
    let sweep = service
        .prune_history(60_002, none, image_limit)
        .await
        .unwrap();
    assert!(sweep.failures.is_empty());
    assert!(sweep.pruned.events > 0);
    assert_eq!(
        completion
            .latest(Page {
                after: None,
                limit: 10
            })
            .unwrap()
            .data
            .len(),
        1
    );
}

#[compio::test]
async fn settled_sweep_removes_the_last_request_event_without_losing_reset_order() {
    check_request_order(false).await;
}

#[compio::test]
async fn settled_sweep_keeps_step_reset_order_past_helper_requests() {
    check_request_order(true).await;
}

async fn check_request_order(helper: bool) {
    use ycoding_core::session::provider_request::Begin;
    let store = support::store();
    let service = Service::new(store.client());
    let name = "ses_request_order";
    let id = checkpoint::id(name);
    checkpoint::session(&store.client(), name);
    checkpoint::publish(&service, name, "session.execution.started.1", 1, "").await;
    let digest = "c".repeat(64);
    checkpoint::publish(&service,name,"session.provider.request.recorded.1",1,&format!(r#", "id":"prq_last","source":"step","agent":"build","model":{{"providerID":"openai","id":"gpt"}},"routeID":"test","promptCacheKey":"abcdefghijkl","systemDigest":"{digest}","toolDigest":"{digest}","request":1,"attempts":1,"invalidation":"first-request","continuation":"full","tokens":{{"input":1,"output":0,"reasoning":0,"cache":{{"read":0,"write":0}}}},"time":1"#)).await;
    if helper {
        checkpoint::publish(&service,name,"session.provider.request.recorded.1",2,&format!(r#", "id":"prq_helper","source":"title","agent":"build","model":{{"providerID":"openai","id":"gpt"}},"routeID":"test","promptCacheKey":"abcdefghijkl","systemDigest":"{digest}","toolDigest":"{digest}","request":2,"attempts":1,"invalidation":"first-request","continuation":"full","tokens":{{"input":1,"output":0,"reasoning":0,"cache":{{"read":0,"write":0}}}},"time":1"#)).await;
    }
    checkpoint::publish(&service, name, "session.execution.succeeded.1", 1, "").await;
    let begin = Begin {
        session: id.clone(),
        model: ycoding_schema::model::Ref::decode(
            &parse_json(r#"{"providerID":"openai","id":"gpt"}"#).unwrap(),
        )
        .unwrap(),
        route_id: "test".into(),
        connection_identity_digest: None,
        prompt_cache_key: "abcdefghijkl".into(),
        system_digest: digest.clone(),
        tool_digest: digest,
    };
    let requests = ledger(&store);
    assert_eq!(requests.len(), if helper { 2 } else { 1 });
    let sweep = service
        .prune_history(60_001, none, image_limit)
        .await
        .unwrap();
    assert!(sweep.failures.is_empty());
    assert_eq!(ledger(&store), requests);
    assert!(
        !events(&store, name)
            .iter()
            .any(|event| event.type_.as_str() == Some("session.provider.request.recorded.1"))
    );
    assert_eq!(
        service
            .begin_provider_request(&begin)
            .await
            .unwrap()
            .default_invalidation,
        "provider-not-reported"
    );
    checkpoint::publish(
        &service,
        name,
        "session.moved.1",
        1,
        r#", "location":{"directory":"/test-moved"}"#,
    )
    .await;
    assert_eq!(
        service
            .begin_provider_request(&begin)
            .await
            .unwrap()
            .default_invalidation,
        "prefix-changed"
    );
    let receipt = ycoding_store::session::request_position_key(id.as_lossless());
    let position =
        || ycoding_store::resources::get_kv(&store.snapshot().unwrap(), &receipt).unwrap();
    assert!(position().is_some());
    assert_eq!(service.remove(&id).await.unwrap(), vec![id]);
    assert!(position().is_none());
}

#[compio::test]
async fn settled_sweep_keeps_delivery_evidence_only_after_the_pending_admission() {
    use ycoding_store::coordination::{Group, GroupTable, Member, MemberTable};
    let store = support::store();
    let service = Service::new(store.client());
    let name = "ses_member_history";
    checkpoint::session(&store.client(), name);
    checkpoint::session(&store.client(), "ses_coordinator");
    store
        .submit(move |tx| {
            GroupTable::insert(
                tx,
                &Group {
                    id: "cgrp_history".into(),
                    name: "History".into(),
                    revision: 1,
                    master_session_id: "ses_coordinator".into(),
                    concurrency: None,
                    delegated_decisions: None,
                    time_created: 1,
                    time_updated: 1,
                    outcome: None,
                },
            )?;
            MemberTable::insert(
                tx,
                &Member {
                    group_id: "cgrp_history".into(),
                    session_id: name.into(),
                    owner_session_id: None,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    checkpoint::run(&service, name, "Prior", checkpoint::Outcome::Succeeded, 1).await;
    checkpoint::admit(&service, name, "msg_coord_pending", "Pending", 2).await;
    checkpoint::run(&service, name, "After", checkpoint::Outcome::Failed, 2).await;
    checkpoint::run(&service, name, "Next", checkpoint::Outcome::Succeeded, 3).await;
    let event_starts = || {
        events(&store, name)
            .into_iter()
            .filter(|e| e.type_.as_str() == Some("session.execution.started.1"))
            .map(|e| e.created)
            .collect::<Vec<_>>()
    };
    assert_eq!(event_starts(), vec![1, 2, 3]);
    service
        .prune_history(60_003, none, image_limit)
        .await
        .unwrap();
    assert_eq!(event_starts(), vec![2, 3]);
    service
        .promote_input(&checkpoint::id(name), &"msg_coord_pending".into(), 60_004)
        .await
        .unwrap();
    service
        .prune_history(60_004, none, image_limit)
        .await
        .unwrap();
    assert_eq!(event_starts(), vec![3]);
}

#[compio::test]
async fn settled_sweep_prunes_shell_updates_by_shell_identity_and_preserves_output() {
    let store = support::store();
    let service = Service::new(store.client());
    let name = "ses_shell_history";
    let id = checkpoint::id(name);
    checkpoint::session(&store.client(), name);
    checkpoint::publish(&service, name, "session.execution.started.1", 1, "").await;
    for (kind, status, extra) in [
        ("session.shell.started.1", "running", ""),
        (
            "session.shell.ended.1",
            "exited",
            r#", "output":{"output":"result","cursor":6,"size":6,"truncated":false}"#,
        ),
    ] {
        checkpoint::publish(&service,name,kind,1,&format!(r#", "shell":{{"id":"sh_history","command":"true","cwd":"/test","shell":"sh","file":"out","status":"{status}","metadata":{{}},"time":{{"started":1}}}}{extra}"#)).await;
    }
    checkpoint::publish(&service, name, "session.execution.succeeded.1", 1, "").await;
    let transcript = service.transcript(&id).unwrap();
    let sweep = service
        .prune_history(60_001, none, image_limit)
        .await
        .unwrap();
    assert!(sweep.failures.is_empty());
    assert_eq!(sweep.pruned.events, 2);
    assert_eq!(service.transcript(&id).unwrap(), transcript);
}

#[compio::test]
async fn settled_image_pass_skips_write_transactions_for_messages_without_images() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let name = "ses_no_images_noop";
    let id = checkpoint::id(name);
    checkpoint::session(&client, name);
    checkpoint::run(&service, name, "first", checkpoint::Outcome::Succeeded, 1).await;
    checkpoint::run(&service, name, "second", checkpoint::Outcome::Succeeded, 2).await;
    assert_eq!(
        service
            .prune_settled(&id, 60_003, none, image_limit)
            .await
            .unwrap()
            .messages,
        0
    );

    let before_writes = client.storage_metrics().unwrap().committed_writes;
    let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let held_writer = client
        .submit(move |_| {
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        })
        .unwrap();
    entered_rx.recv().unwrap();

    let pruned = ycoding_core::exec::timeout(
        std::time::Duration::from_secs(2),
        service.prune_settled(&id, DAY + 3, none, image_limit),
    )
    .await
    .expect("no-op settled image pass must not submit a write transaction")
    .unwrap();
    assert_eq!(pruned.events, 0);
    assert_eq!(pruned.messages, 0);

    release_tx.send(()).unwrap();
    held_writer.await.unwrap();
    assert_eq!(
        client.storage_metrics().unwrap().committed_writes,
        before_writes
    );
    assert_eq!(client.active_snapshots(), 0);
}

fn exposed_jobs(store: &Store, session: &str) -> usize {
    exposed_in(&store.snapshot().unwrap(), session)
}

fn exposed_in(snapshot: &ycoding_store::Snapshot, session: &str) -> usize {
    let state = snapshot
        .get::<ContextStateTable>(&checkpoint::key(session))
        .unwrap()
        .unwrap();
    let digest = state.manifest_digest.unwrap().to_utf8().unwrap();
    snapshot
        .index::<ycoding_store::session::JobTable>(
            "session_compaction_job_manifest_idx",
            &checkpoint::key(&digest),
            None,
            10,
        )
        .unwrap()
        .len()
}

async fn name_the_active_summary(store: &Store, session: &str, job: &str) {
    use ycoding_store::session::{Job, JobTable};
    let (session, job) = (session.to_string(), job.to_string());
    store
        .submit(move |tx| {
            let state = tx
                .get::<ContextStateTable>(&checkpoint::key(&session))?
                .unwrap();
            let row = tx.get::<JobTable>(&checkpoint::key(&job))?.unwrap();
            JobTable::put(
                tx,
                &Job {
                    manifest_digest: state.manifest_digest,
                    ..row
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
}

#[compio::test]
async fn an_ended_job_never_names_the_active_summary_so_version_0_4_6_removes_nothing() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let kept = checkpoint::scenario(&client, &service, "ses_kept", 1_000).await;
    let gone = checkpoint::scenario(&client, &service, "ses_gone", 1_000).await;
    assert_eq!(exposed_jobs(&store, "ses_kept"), 0);
    assert_eq!(service.protect_covered_history(2_000).await.unwrap(), 0);

    name_the_active_summary(&store, "ses_kept", &kept.job).await;
    name_the_active_summary(&store, "ses_gone", &gone.job).await;
    checkpoint::remove_covered(&client, "ses_gone", gone.through);
    let state = || {
        (
            rows(&store, "ses_kept"),
            service.model_history(&kept.session).unwrap(),
            service.compaction_history(&kept.session).unwrap(),
        )
    };
    let before = state();
    assert_eq!(exposed_jobs(&store, "ses_kept"), 1);
    assert_eq!(service.protect_covered_history(3_000).await.unwrap(), 1);
    assert_eq!(exposed_jobs(&store, "ses_kept"), 0);
    assert_eq!(exposed_jobs(&store, "ses_gone"), 1);
    assert_eq!(state(), before);
    assert_eq!(service.protect_covered_history(4_000).await.unwrap(), 0);
}

const UPDATED: [&str; 6] = [
    "ses_update_a",
    "ses_update_b",
    "ses_update_c",
    "ses_update_d",
    "ses_update_e",
    "ses_update_f",
];

/// Leaves a compacted Session as version 0.4.6 does: a marker, and two ended jobs that name the
/// active summary.
async fn mark_as_version_0_4_6(store: &Store, scenario: checkpoint::Scenario) {
    use ycoding_store::session::{
        Job, JobTable, TranscriptCheckpoint, TranscriptCheckpointTable, TranscriptRetirement,
        TranscriptRetirementTable,
    };
    store
        .submit(move |tx| {
            let session = scenario.session.as_lossless();
            let name = session.to_utf8().unwrap();
            let state = tx
                .get::<ContextStateTable>(&checkpoint::key(&name))?
                .unwrap();
            let digest = state.manifest_digest.unwrap();
            let job = Job {
                manifest_digest: Some(digest.clone()),
                ..tx.get::<JobTable>(&checkpoint::key(&scenario.job))?
                    .unwrap()
            };
            JobTable::put(tx, &job)?;
            TranscriptCheckpointTable::insert(
                tx,
                &TranscriptCheckpoint {
                    session_id: session.clone(),
                    seq: scenario.through,
                    manifest_digest: digest.clone(),
                    context_revision: state.revision,
                    activated: state.time_activated.unwrap(),
                    job_id: job.id.clone(),
                    boundary_id: scenario.ids.boundary.as_str().into(),
                    boundary_revision: None,
                    boundary_source: None,
                    id: format!("msg_compaction_{}", digest.to_utf8().unwrap()).into(),
                    revision: "1".into(),
                },
            )?;
            TranscriptRetirementTable::put(
                tx,
                &TranscriptRetirement {
                    session_id: session.clone(),
                    through: scenario.through,
                },
            )?;
            JobTable::insert(
                tx,
                &Job {
                    id: format!("cmp_second_{name}").into(),
                    ..job
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
}

#[compio::test]
async fn an_update_exposes_no_changed_session_to_version_0_4_6_after_any_commit() {
    use ycoding_store::session::TranscriptCheckpointTable;
    let store = support::store();
    let service = Service::new(store.client());
    let mut scenarios = Vec::new();
    for name in UPDATED {
        scenarios.push(checkpoint::scenario(&store.client(), &service, name, 1_000).await);
    }
    let state = || {
        UPDATED.map(|name| {
            (
                rows(&store, name),
                service.model_history(&checkpoint::id(name)).unwrap(),
            )
        })
    };
    let before = state();
    let marked = || {
        let snapshot = store.snapshot().unwrap();
        let marks = UPDATED.map(|name| {
            snapshot
                .get::<TranscriptCheckpointTable>(&checkpoint::key(name))
                .unwrap()
                .is_some()
        });
        let exposed = UPDATED.map(|name| exposed_in(&snapshot, name));
        assert_eq!(exposed, marks.map(|marked| if marked { 2 } else { 0 }));
        marks.into_iter().filter(|marked| *marked).count()
    };
    assert_eq!(marked(), 0);
    let gate = |held: std::sync::mpsc::Receiver<()>| {
        store
            .submit(move |_| {
                let _ = held.recv();
                Ok(())
            })
            .unwrap()
    };
    let (open, held) = std::sync::mpsc::channel();
    let writer = gate(held);
    let mut marking = Box::pin(futures_util::future::join_all(
        scenarios
            .into_iter()
            .map(|scenario| mark_as_version_0_4_6(&store, scenario)),
    ));
    assert!(futures_util::poll!(marking.as_mut()).is_pending());
    drop(open);
    writer.await.unwrap();
    marking.await;
    let mut update = std::pin::pin!(service.protect_covered_history(3_000));
    let mut finished = false;
    while !finished {
        finished = futures_util::poll!(update.as_mut()).is_ready();
        marked();
        store.submit(|_| Ok(())).unwrap().await.unwrap();
    }
    service.protect_covered_history(4_000).await.unwrap();
    assert_eq!(marked(), 0);
    assert_eq!(state(), before);
    assert_eq!(service.protect_covered_history(5_000).await.unwrap(), 0);
}

#[compio::test]
async fn an_update_passes_unreadable_restore_records_and_still_releases_every_session() {
    use ycoding_store::session::TranscriptCheckpointTable;
    const DAMAGED: [&str; 2] = ["ses_absent", "ses_update_c"];
    let store = support::store();
    let service = Service::new(store.client());
    let mut scenarios = Vec::new();
    for name in UPDATED {
        scenarios.push(checkpoint::scenario(&store.client(), &service, name, 1_000).await);
    }
    store
        .submit(|tx| {
            for name in DAMAGED {
                ycoding_store::resources::set_kv(
                    tx,
                    &format!("transcript-restore:{name}").into(),
                    &Document::new(parse_json(r#"{"sessionID":7}"#).unwrap())?,
                    2_000,
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    for scenario in scenarios {
        mark_as_version_0_4_6(&store, scenario).await;
    }
    let histories = || UPDATED.map(|name| service.model_history(&checkpoint::id(name)).unwrap());
    let before = histories();
    service.protect_covered_history(3_000).await.unwrap();
    let marked = store
        .snapshot()
        .unwrap()
        .scan::<TranscriptCheckpointTable>(Bound::Unbounded, Bound::Unbounded, 10)
        .unwrap()
        .len();
    assert_eq!(marked, 0);
    let restoring = || {
        let snapshot = store.snapshot().unwrap();
        UPDATED.into_iter().chain(DAMAGED).any(|name| {
            ycoding_store::resources::get_kv(
                &snapshot,
                &format!("transcript-restore:{name}").into(),
            )
            .unwrap()
            .is_some()
        })
    };
    ycoding_core::exec::timeout(std::time::Duration::from_secs(30), async {
        while restoring() {
            ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("an unreadable restore record stopped the ones behind it");
    assert_eq!(histories(), before);
}
