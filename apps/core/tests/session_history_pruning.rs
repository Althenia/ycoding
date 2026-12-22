use std::{
    collections::BTreeSet,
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
        AdmissionReceiptTable, AttachmentRetirementTable, ContextStateTable, Document, EventTable,
        JobTable, MessageTable, SessionTable, latest_sequence,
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
const RETAINED_ERRORS: [&str; 4] = [
    "session.compaction.failed.2",
    "session.execution.failed.1",
    "session.step.failed.1",
    "session.tool.failed.1",
];
const RETAINED_HISTORY: [&str; 4] = [
    "session.compaction.admitted.2",
    "session.compaction.started.2",
    "session.context.observed.1:team-view",
    "session.input.promoted.1",
];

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

fn types_below(store: &Store, session: &str, through: i64) -> Vec<String> {
    events(store, session)
        .into_iter()
        .filter(|event| event.seq < through)
        .map(|event| {
            let type_ = event.type_.to_utf8().unwrap();
            match &event.data {
                JsonValue::Object(data) if type_ == "session.context.observed.1" => {
                    match data.get(&"source".into()) {
                        Some(JsonValue::String(source)) => {
                            format!("{type_}:{}", source.to_utf8().unwrap())
                        }
                        _ => type_,
                    }
                }
                _ => type_,
            }
        })
        .collect()
}

fn distinct(types: &[String]) -> Vec<String> {
    types
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn sorted(values: &[&str]) -> Vec<String> {
    let mut values = values
        .iter()
        .map(|value| value.to_string())
        .collect::<Vec<_>>();
    values.sort();
    values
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
async fn pruning_preserves_required_rows_events_usage_and_request_ledger() {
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
    let (first_user, first_answer) = (
        scenario.ids.first_user.clone(),
        scenario.ids.first_answer.clone(),
    );
    client
        .submit(move |tx| {
            RequestTable::insert(
                tx,
                &LedgerRow {
                    id: "preq_covered".into(),
                    session_id: "ses_main".into(),
                    input_id: Some(first_user.as_str().into()),
                    assistant_message_id: Some(first_answer.as_str().into()),
                    connection_identity_digest: None,
                    source: "step".into(),
                    agent: "build".into(),
                    model: Document::new(
                        parse_json(r#"{"providerID":"test","id":"summary-model"}"#).unwrap(),
                    )?,
                    route_id: "openai-chat".into(),
                    prompt_cache_key: "key".into(),
                    system_digest: "system".into(),
                    tool_digest: "tools".into(),
                    request: 1,
                    attempts: 1,
                    invalidation: "none".into(),
                    continuation: "full".into(),
                    cache_read_reported: None,
                    usage_reported: None,
                    timing: None,
                    cost: Some(0.5),
                    tokens: Document::new(
                        parse_json(
                            r#"{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}"#,
                        )
                        .unwrap(),
                    )?,
                    time_created: 1_000,
                    usage_anchor: None,
                    outcome: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let before = counts(&store, "ses_main");
    let history = service.compaction_history(session).unwrap();
    let usage = totals(&store, "ses_main");
    let requests = ledger(&store);
    let sequence = latest_sequence(&store.snapshot().unwrap(), &"ses_main".into()).unwrap();
    assert!(usage.0 > 0.0);
    assert_eq!(requests.len(), 1);

    let pruned = service.prune_compacted(session, 1_000, none).await.unwrap();
    let after = counts(&store, "ses_main");
    assert!(pruned.messages > 0);
    assert_eq!(pruned.messages, before.0 - after.0);
    assert_eq!(pruned.events, before.1 - after.1);

    let remaining = rows(&store, "ses_main");
    let below = remaining
        .iter()
        .filter(|row| row.seq <= scenario.through)
        .collect::<Vec<_>>();
    assert_eq!(
        below
            .iter()
            .map(|row| {
                let job = match &row.data {
                    JsonValue::Object(data) => match data.get(&"jobID".into()) {
                        Some(JsonValue::String(job)) => job.to_utf8().unwrap(),
                        job => panic!("covered row without a compaction job: {job:?}"),
                    },
                    data => panic!("unexpected covered row data: {data:?}"),
                };
                (row.type_.to_utf8().unwrap(), job)
            })
            .collect::<Vec<_>>(),
        [("compaction".to_string(), scenario.failed_job.clone())]
    );
    let ids = remaining
        .iter()
        .map(|row| row.id.to_utf8().unwrap())
        .collect::<Vec<_>>();
    for kept in [
        &scenario.ids.tail_user,
        &scenario.ids.tail_answer,
        &scenario.ids.failed_tail,
    ] {
        assert!(ids.contains(kept));
    }
    let mut compactions = remaining
        .iter()
        .filter(|row| row.type_.as_str() == Some("compaction"))
        .map(|row| match &row.data {
            JsonValue::Object(data) => match data.get(&"status".into()) {
                Some(JsonValue::String(status)) => status.to_utf8().unwrap(),
                status => panic!("unexpected retained compaction status: {status:?}"),
            },
            data => panic!("unexpected retained compaction data: {data:?}"),
        })
        .collect::<Vec<_>>();
    compactions.sort();
    assert_eq!(compactions, ["completed", "failed", "failed"]);

    let types = types_below(&store, "ses_main", scenario.through);
    let mut expected = sorted(&RETAINED_HISTORY);
    expected.extend(sorted(&RETAINED_ERRORS));
    expected.sort();
    assert_eq!(distinct(&types), expected);
    assert_eq!(
        types
            .iter()
            .filter(|type_| *type_ == "session.input.consumed.1")
            .count(),
        0
    );
    assert_eq!(
        types
            .iter()
            .filter(|type_| *type_ == "session.input.promoted.1")
            .count(),
        3
    );

    let kept = service.compaction_history(session).unwrap();
    assert_eq!(kept, history);
    assert_eq!(kept.total_saved_tokens.encode(), JsonValue::Number(900.0));
    assert_eq!(kept.completed_count.encode(), JsonValue::Number(1.0));
    assert_eq!(
        kept.data
            .iter()
            .filter(|job| job.status.encode() == JsonValue::String("failed".into()))
            .count(),
        2
    );
    assert_eq!(
        kept.data
            .iter()
            .filter(|job| job.status.encode() == JsonValue::String("completed".into()))
            .count(),
        1
    );
    assert_eq!(totals(&store, "ses_main"), usage);
    assert_eq!(ledger(&store), requests);
    assert_eq!(
        latest_sequence(&store.snapshot().unwrap(), &"ses_main".into()).unwrap(),
        sequence
    );

    checkpoint::publish(
        &service,
        "ses_main",
        "session.synthetic.1",
        1_000,
        r#","text":"After pruning""#,
    )
    .await;
    let appended = events(&store, "ses_main");
    assert_eq!(appended.last().unwrap().seq, sequence + 1);

    assert_eq!(
        service.prune_compacted(session, 1_000, none).await.unwrap(),
        history_pruning::Pruned::default()
    );
    assert_eq!(counts(&store, "ses_main"), (after.0 + 1, after.1 + 1));
}

#[compio::test]
async fn committed_checkpoint_is_prepared_and_survives_removal_of_covered_messages() {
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

    service
        .prune_compacted(&scenario.session, 1_000, none)
        .await
        .unwrap();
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
    assert_eq!(
        service.transcript(&scenario.session).unwrap()[0].encode(),
        history_pruning::checkpoint_message(&prepared)
            .unwrap()
            .message
            .encode()
    );
}

#[compio::test]
async fn covering_job_errors_expire_after_seven_days() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let scenario = checkpoint::scenario(&client, &service, "ses_main", 1_000).await;
    let session = &scenario.session;
    let errors = || {
        let mut found = types_below(&store, "ses_main", scenario.through)
            .into_iter()
            .filter(|type_| RETAINED_ERRORS.contains(&type_.as_str()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        found.sort();
        found
    };

    service.prune_compacted(session, 1_000, none).await.unwrap();
    assert_eq!(errors(), sorted(&RETAINED_ERRORS));
    service
        .prune_compacted(session, 1_000 + 7 * DAY - 1, none)
        .await
        .unwrap();
    assert_eq!(errors(), sorted(&RETAINED_ERRORS));

    let expired = service
        .prune_compacted(session, 1_000 + 7 * DAY, none)
        .await
        .unwrap();
    assert_eq!(expired.messages, 0);
    assert!(expired.events > 0);
    assert!(errors().is_empty());
    assert_eq!(
        distinct(&types_below(&store, "ses_main", scenario.through)),
        sorted(&RETAINED_HISTORY)
    );
    assert!(
        events(&store, "ses_main")
            .iter()
            .filter(|event| event.seq > scenario.through)
            .any(|event| event.type_.as_str() == Some("session.step.failed.1"))
    );
    assert_eq!(
        service
            .prune_compacted(session, 1_000 + 7 * DAY, none)
            .await
            .unwrap(),
        history_pruning::Pruned::default()
    );
}

#[compio::test]
async fn pruning_rechecks_active_revert_job_and_digest_per_batch() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());

    let mut untouched = Vec::new();
    for (name, kind) in [
        ("ses_failed", checkpoint::Compaction::Failed),
        ("ses_remote", checkpoint::Compaction::Remote),
    ] {
        checkpoint::session(&client, name);
        checkpoint::user(&service, name, "Only request", 1).await;
        let answer = checkpoint::run(
            &service,
            name,
            "Only answer",
            checkpoint::Outcome::Succeeded,
            1,
        )
        .await;
        checkpoint::compaction(&client, &service, name, &answer, kind, 1).await;
        checkpoint::user(&service, name, "Later request", 1).await;
        untouched.push(name);
    }

    let pending = checkpoint::scenario(&client, &service, "ses_pending", 1).await;
    let revision = store
        .snapshot()
        .unwrap()
        .get::<ContextStateTable>(&checkpoint::key("ses_pending"))
        .unwrap()
        .unwrap()
        .revision;
    service
        .compaction_admit(
            AdmitInput {
                id: None,
                session: pending.session.clone(),
                trigger: session_compaction::Trigger::Manual,
                requested_through_message: checkpoint::message_id(&pending.ids.failed_tail),
                requested_through_seq: checkpoint::seq(&client, &pending.ids.failed_tail),
                base_context_revision: revision,
                target_max_input_tokens: 1000,
                config_digest: "d".repeat(64),
                pressure: None,
            },
            1,
        )
        .await
        .unwrap();
    untouched.push("ses_pending");

    let staged = checkpoint::scenario(&client, &service, "ses_staged", 1).await;
    stage_revert(&service, &staged.session, &staged.ids.tail_user).await;
    untouched.push("ses_staged");

    let changed = checkpoint::scenario(&client, &service, "ses_changed", 1).await;
    let boundary = changed.ids.boundary.clone();
    client
        .submit(move |tx| {
            let mut row = tx
                .get::<MessageTable>(&checkpoint::key(&boundary))?
                .unwrap();
            let JsonValue::Object(data) = &mut row.data else {
                panic!()
            };
            data.insert("finish".into(), JsonValue::String("length".into()));
            MessageTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    untouched.push("ses_changed");

    let running = checkpoint::scenario(&client, &service, "ses_running", 1).await;
    let before = untouched
        .iter()
        .map(|name| counts(&store, name))
        .collect::<Vec<_>>();
    let running_before = counts(&store, "ses_running");
    let busy = running.session.clone();
    let swept = service
        .prune_history(2, move || vec![busy.clone()], image_limit)
        .await
        .unwrap();
    assert_eq!(swept.pruned, history_pruning::Pruned::default());
    assert!(swept.failures.is_empty());
    assert_eq!(counts(&store, "ses_running"), running_before);
    assert_eq!(
        untouched
            .iter()
            .map(|name| counts(&store, name))
            .collect::<Vec<_>>(),
        before
    );

    checkpoint::publish(
        &service,
        "ses_running",
        "session.execution.started.1",
        2,
        "",
    )
    .await;
    let deferred = service.prune_history(2, none, image_limit).await.unwrap();
    assert!(deferred.failures.is_empty());
    assert_eq!(
        deferred.pruned.messages, 0,
        "history pruning ignored an unsettled execution"
    );
    checkpoint::publish(
        &service,
        "ses_running",
        "session.execution.succeeded.1",
        2,
        "",
    )
    .await;
    let resumed = service.prune_history(2, none, image_limit).await.unwrap();
    assert!(resumed.pruned.messages > 0);
    assert!(counts(&store, "ses_running").0 < running_before.0);
    assert_eq!(
        untouched
            .iter()
            .map(|name| counts(&store, name))
            .collect::<Vec<_>>(),
        before
    );

    checkpoint::session(&client, "ses_bulk");
    checkpoint::user(&service, "ses_bulk", "Bulk request", 1).await;
    for index in 0..1_100 {
        checkpoint::publish(
            &service,
            "ses_bulk",
            "session.synthetic.1",
            1,
            &format!(r#","text":"Covered note {index}""#),
        )
        .await;
    }
    let boundary = checkpoint::run(
        &service,
        "ses_bulk",
        "Bulk answer",
        checkpoint::Outcome::Succeeded,
        1,
    )
    .await;
    checkpoint::compaction(
        &client,
        &service,
        "ses_bulk",
        &boundary,
        checkpoint::Compaction::Ended,
        1,
    )
    .await;
    let through = checkpoint::seq(&client, &boundary);
    let bulk = checkpoint::id("ses_bulk");
    let bulk_before = counts(&store, "ses_bulk");
    let covered_messages = rows(&store, "ses_bulk")
        .iter()
        .filter(|row| row.seq <= through)
        .count();
    let first_deletable = checkpoint::key(rows(&store, "ses_bulk")[1].id.as_str().unwrap());
    let (observed, target) = (client.clone(), bulk.clone());
    let first_batch = service
        .prune_compacted(&bulk, 2, move || {
            if observed
                .snapshot()
                .unwrap()
                .get::<MessageTable>(&first_deletable)
                .unwrap()
                .is_none()
            {
                vec![target.clone()]
            } else {
                Vec::new()
            }
        })
        .await
        .unwrap();
    assert_eq!(first_batch.messages, 50);
    assert_eq!(first_batch.events, 0);
    assert_eq!(
        counts(&store, "ses_bulk"),
        (bulk_before.0 - 50, bulk_before.1)
    );

    let rest = service.prune_compacted(&bulk, 2, none).await.unwrap();
    assert_eq!(first_batch.messages + rest.messages, covered_messages);
    assert_eq!(rest.events, bulk_before.1 - counts(&store, "ses_bulk").1);
    let below = rows(&store, "ses_bulk")
        .into_iter()
        .filter(|row| row.seq < through)
        .map(|row| row.id.to_utf8().unwrap())
        .collect::<Vec<_>>();
    assert!(below.is_empty());
    assert!(
        !types_below(&store, "ses_bulk", through)
            .iter()
            .any(|type_| type_ == "session.synthetic.1")
    );
}

#[compio::test]
async fn covered_attachment_creates_durable_retirement_candidate() {
    let store = support::store();
    let service = Service::new(store.client());
    let scenario = checkpoint::scenario(&store.client(), &service, "ses_main", 1_000).await;
    let digest = "a".repeat(64);
    let content = parse_json(&format!(
        r#"[{{"content":{{"type":"managed","digest":"{digest}","bytes":1,"path":"attachments/sha256/aa/{digest}"}},"mime":"text/plain"}}]"#
    )).unwrap();
    let id = scenario.ids.first_user.clone();
    store
        .submit(move |tx| {
            let mut row = tx.get::<MessageTable>(&checkpoint::key(&id))?.unwrap();
            let JsonValue::Object(ref mut data) = row.data else {
                panic!()
            };
            data.insert("files".into(), content);
            MessageTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();

    service
        .prune_compacted(&scenario.session, 1_000, none)
        .await
        .unwrap();
    let candidate = store
        .snapshot()
        .unwrap()
        .get::<AttachmentRetirementTable>(&checkpoint::key(&digest))
        .unwrap();
    assert!(
        candidate.is_some(),
        "covered managed file needs a durable cleanup candidate"
    );
}

#[compio::test]
async fn pruning_retires_covered_legacy_compaction_rows_without_job_identity() {
    let store = support::store();
    let service = Service::new(store.client());
    let scenario =
        checkpoint::scenario(&store.client(), &service, "ses_legacy_compaction", 1_000).await;
    let legacy = scenario.ids.first_user.clone();
    let id = legacy.clone();
    store
        .submit(move |tx| {
            let mut row = tx.get::<MessageTable>(&checkpoint::key(&id))?.unwrap();
            row.type_ = "compaction".into();
            row.data = parse_json(
                r#"{"status":"completed","reason":"legacy","summary":"LEGACY_SUMMARY_SENTINEL","recent":"","time":{"created":1000}}"#,
            )
            .unwrap();
            MessageTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    let history = service.compaction_history(&scenario.session).unwrap();

    service
        .prune_compacted(&scenario.session, 1_000, none)
        .await
        .unwrap();

    let remaining = rows(&store, "ses_legacy_compaction");
    assert!(
        remaining
            .iter()
            .all(|row| row.id.as_str() != Some(legacy.as_str())),
        "a covered compaction row without a jobID is not read by compaction history"
    );
    assert!(
        remaining
            .iter()
            .all(|row| !ycoding_schema::stringify_json(&row.data)
                .contains("LEGACY_SUMMARY_SENTINEL"))
    );
    assert_eq!(
        service.compaction_history(&scenario.session).unwrap(),
        history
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
    assert!(views.read_prepared(&[]).unwrap().is_some());
    let attribution = || {
        client
            .analytics()
            .unwrap()
            .usage_data()
            .unwrap()
            .map(|data| {
                data.hints
                    .values()
                    .find(|hint| hint.input.input_id.as_lossless().as_str() == Some(input.as_str()))
                    .and_then(|hint| hint.resolved.clone())
            })
    };
    assert_eq!(attribution(), Some(None));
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
    assert_eq!(
        attribution(),
        None,
        "prepared Usage must not survive an admission-receipt source change"
    );
    assert!(
        views.read_prepared(&[]).unwrap().is_some(),
        "reads serve the last good revision until republication"
    );

    prepared_support::publish(&client, &views);
    let anchor = attribution().unwrap().unwrap();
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

    assert!(!views.publish().unwrap());
    assert!(changed.load(Ordering::SeqCst));
    assert_eq!(
        observed.load(Ordering::SeqCst),
        Options::core().max_snapshots
    );
    assert!(views.read_prepared(&[]).unwrap().is_none());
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
async fn pruned_prompt_retry_returns_original_admission_until_revert() {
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
    assert!(
        service
            .prune_compacted(session, 1_000, none)
            .await
            .unwrap()
            .messages
            > 0
    );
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
async fn pruning_changes_neither_next_provider_request_nor_live_state() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    let scenario = checkpoint::scenario(&client, &service, "ses_main", 1_000).await;
    let session = &scenario.session;
    let state = || {
        let snapshot = store.snapshot().unwrap();
        (
            service.model_history(session).unwrap(),
            live_state::capture(&snapshot, session).unwrap(),
            service.latest(session, "user").unwrap(),
            service.latest(session, "assistant").unwrap(),
            service.recent(session, 12).unwrap(),
            service.first_user_message_if_only(session).unwrap(),
            service.transcript(session).unwrap(),
            service.unsettled_tool_messages(session).unwrap(),
        )
    };
    let before = state();
    assert!(matches!(
        &before.0[0].message,
        session_message::Info::Synthetic(synthetic)
            if synthetic.text.to_utf8().unwrap().contains("conversation-checkpoint")
    ));
    assert!(
        service
            .prune_compacted(session, 1_000, none)
            .await
            .unwrap()
            .messages
            > 0
    );
    assert_eq!(state(), before);
}

#[compio::test]
async fn startup_backfill_and_repeated_sweep_are_idempotent() {
    let store = support::store();
    let client = store.client();
    let service = Service::new(client.clone());
    checkpoint::scenario(&client, &service, "ses_first", 1).await;
    checkpoint::scenario(&client, &service, "ses_second", 1).await;
    let before = [counts(&store, "ses_first"), counts(&store, "ses_second")];
    let swept = service.prune_history(2, none, image_limit).await.unwrap();
    let after = [counts(&store, "ses_first"), counts(&store, "ses_second")];
    assert!(swept.failures.is_empty());
    assert!(after[0].0 < before[0].0);
    assert!(after[1].0 < before[1].0);
    assert_eq!(
        swept.pruned.messages,
        before[0].0 - after[0].0 + before[1].0 - after[1].0
    );
    assert_eq!(
        swept.pruned.events,
        before[0].1 - after[0].1 + before[1].1 - after[1].1
    );
    let repeated = service.prune_history(2, none, image_limit).await.unwrap();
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
    assert!(
        service
            .prune_compacted(&scenario.session, 2, none)
            .await
            .unwrap()
            .messages
            > 0
    );
}

#[compio::test]
async fn activation_event_cutoff_preserves_references_to_a_retained_tail_message() {
    let store = support::store();
    let service = Service::new(store.client());
    checkpoint::session(&store.client(), "ses_tail_during_compaction");
    checkpoint::user(&service, "ses_tail_during_compaction", "Covered request", 1).await;
    let boundary = checkpoint::run(
        &service,
        "ses_tail_during_compaction",
        "Covered answer",
        checkpoint::Outcome::Succeeded,
        1,
    )
    .await;
    let (_, tail) = checkpoint::compaction_with_tail(
        &store.client(),
        &service,
        "ses_tail_during_compaction",
        &boundary,
        1,
        "Retained tail",
    )
    .await;
    let consumed = events(&store, "ses_tail_during_compaction")
        .into_iter()
        .find(|event| {
            event.type_.as_str() == Some("session.input.consumed.1")
                && matches!(
                    &event.data,
                    JsonValue::Object(data)
                        if matches!(
                            data.get(&"inputIDs".into()),
                            Some(JsonValue::Array(inputs))
                                if inputs.iter().any(|input| matches!(input, JsonValue::String(id) if id.as_str() == Some(tail.as_str())))
                        )
                )
        })
        .unwrap();

    service
        .prune_compacted(&checkpoint::id("ses_tail_during_compaction"), 2, none)
        .await
        .unwrap();

    assert!(
        rows(&store, "ses_tail_during_compaction")
            .iter()
            .any(|row| row.id.as_str() == Some(&tail))
    );
    assert!(events(&store, "ses_tail_during_compaction").contains(&consumed));
}

#[compio::test]
async fn every_batch_rechecks_checkpoint_and_session_fences() {
    for fence in [
        "sequence", "digest", "revert", "pending", "running", "ended", "boundary", "session",
    ] {
        let store = support::store();
        let client = store.client();
        let service = Service::new(client.clone());
        checkpoint::session(&client, "ses_bulk");
        let first = checkpoint::user(&service, "ses_bulk", "First request", 1).await;
        for index in 0..410 {
            checkpoint::publish(
                &service,
                "ses_bulk",
                "session.synthetic.1",
                1,
                &format!(r#", "text":"Note {index}""#),
            )
            .await;
        }
        let boundary = checkpoint::run(
            &service,
            "ses_bulk",
            "Answer",
            checkpoint::Outcome::Succeeded,
            1,
        )
        .await;
        let job = checkpoint::compaction(
            &client,
            &service,
            "ses_bulk",
            &boundary,
            checkpoint::Compaction::Ended,
            1,
        )
        .await;
        let before = counts(&store, "ses_bulk");
        let (start, started) = std::sync::mpsc::channel();
        let observed = client.clone();
        let writer = std::thread::spawn(move || {
            started.recv().unwrap();
            client
                .submit(move |tx| {
                    match fence {
                        "sequence" | "digest" => {
                            let mut state = tx
                                .get::<ContextStateTable>(&checkpoint::key("ses_bulk"))?
                                .unwrap();
                            if fence == "sequence" {
                                state.covered_through_seq =
                                    state.covered_through_seq.map(|seq| seq - 1);
                            }
                            if fence == "digest" {
                                state.manifest_digest = None;
                            }
                            ContextStateTable::put(tx, &state)?;
                        }
                        "revert" => {
                            let mut row = tx
                                .get::<SessionTable>(&checkpoint::key("ses_bulk"))?
                                .unwrap();
                            row.revert = Some(Document::new(
                                parse_json(&format!(r#"{{"messageID":"{boundary}"}}"#)).unwrap(),
                            )?);
                            SessionTable::put(tx, &row)?;
                        }
                        "pending" | "running" => {
                            let mut row = tx.get::<JobTable>(&checkpoint::key(&job))?.unwrap();
                            row.id = "cmp_extra".into();
                            row.status = fence.into();
                            row.time_ended = None;
                            row.manifest_digest = None;
                            row.time_started = (fence == "running").then_some(1);
                            row.lease_owner = (fence == "running").then(|| "owner".into());
                            row.lease_expires_at = (fence == "running").then_some(60_000);
                            JobTable::insert(tx, &row)?;
                        }
                        "ended" => {
                            tx.delete::<JobTable>(&checkpoint::key(&job))?;
                        }
                        "boundary" => {
                            let mut row = tx
                                .get::<MessageTable>(&checkpoint::key(&boundary))?
                                .unwrap();
                            let JsonValue::Object(data) = &mut row.data else {
                                panic!()
                            };
                            data.insert("finish".into(), JsonValue::String("length".into()));
                            MessageTable::put(tx, &row)?;
                        }
                        "session" => {
                            tx.delete::<SessionTable>(&checkpoint::key("ses_bulk"))?;
                        }
                        _ => unreachable!(),
                    }
                    Ok(())
                })
                .unwrap()
                .wait()
                .unwrap();
        });
        let first = checkpoint::key(&first);
        let target = checkpoint::id("ses_bulk");
        let pruning_target = target.clone();
        let triggered = Arc::new(AtomicBool::new(false));
        let pruned = service
            .prune_compacted(&pruning_target, 2, move || {
                if !triggered.load(Ordering::SeqCst)
                    && observed
                        .snapshot()
                        .unwrap()
                        .get::<MessageTable>(&first)
                        .unwrap()
                        .is_none()
                    && !triggered.swap(true, Ordering::SeqCst)
                {
                    start.send(()).unwrap();
                    return vec![target.clone()];
                }
                Vec::new()
            })
            .await
            .unwrap();
        writer.join().unwrap();
        assert_eq!(pruned.messages, 50, "{fence}");
        assert_eq!(pruned.events, 0, "{fence}");
        assert_eq!(
            service
                .prune_compacted(&checkpoint::id("ses_bulk"), 2, none)
                .await
                .unwrap(),
            history_pruning::Pruned::default(),
            "{fence}"
        );
        assert_eq!(events(&store, "ses_bulk").len(), before.1, "{fence}");
    }
}

#[compio::test]
async fn mandatory_recompaction_uses_the_same_checkpoint_after_prune_and_reopen() {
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
        trigger: session_compaction::Trigger::Mandatory,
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
    let anticipated = ycoding_store::session::Job {
        base_context_revision: 1,
        ..ended
    };
    let expected = compaction::manifest(Input {
        store: &service,
        job: &anticipated,
        policy: &policy,
        helper_context_window: None,
        context_window: 0,
        token_ratio: 1.0,
        overhead_tokens: 0,
        generate: None,
        live_state: Arc::new(|_| Ok(LiveState::default())),
    })
    .await
    .unwrap();
    assert!(
        service
            .prune_compacted(&session, 6, none)
            .await
            .unwrap()
            .messages
            > 0
    );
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
    service.compaction_admit(admit(1), 7).await.unwrap();
    let job = service
        .compaction_claim(Target::Session(session.clone()), lease(8))
        .await
        .unwrap()
        .unwrap();
    let manifest = compaction::manifest(Input {
        store: &service,
        job: &job,
        policy: &policy,
        helper_context_window: None,
        context_window: 0,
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
    let scenario = checkpoint::scenario(&client, &service, "ses_backup", 1).await;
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
    let mut pruning = std::pin::pin!(service.prune_compacted(&scenario.session, 2, none).fuse());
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
    assert!(pruned.messages > 0 && pruned.events > 0);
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
async fn invalid_backup_keeps_all_compacted_rows_until_retry() {
    use ycoding_store::backup;
    let directory = std::env::temp_dir().join(format!(
        "ycoding-core-refused-backup-{}",
        std::process::id()
    ));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("core.redb");
    let store = file_store(&path, 43);
    let service = Service::new(store.client());
    let scenario = checkpoint::scenario(&store.client(), &service, "ses_backup", 1).await;
    let before = counts(&store, "ses_backup");
    std::fs::write(backup::path(&path), b"invalid backup").unwrap();
    assert_eq!(
        service
            .prune_compacted(&scenario.session, 2, none)
            .await
            .unwrap(),
        history_pruning::Pruned::default()
    );
    assert_eq!(
        service
            .prune_history(3, none, image_limit)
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
            .prune_history(4, none, image_limit)
            .await
            .unwrap()
            .pruned
            .messages
            > 0
    );
    assert!(backup::marker(&path).is_file());
    drop(service);
    store.shutdown().unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[compio::test]
async fn checkpoint_sweeps_seal_backup_only_when_eligible_rows_can_be_deleted() {
    use ycoding_store::backup;
    let directory = std::env::temp_dir().join(format!(
        "ycoding-core-checkpoint-noop-{}",
        std::process::id()
    ));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("core.redb");
    let store = file_store(&path, 45);
    let client = store.client();
    let service = Service::new(client.clone());
    let artifacts = || {
        (
            backup::path(&path).is_file(),
            backup::marker(&path).is_file(),
        )
    };
    let empty_sweep = service.prune_history(1, none, image_limit).await.unwrap();
    let after_empty = artifacts();

    let covered = checkpoint::scenario(&client, &service, "ses_checkpoint_covered", 1).await;
    let active = covered.session.clone();
    let before = counts(&store, "ses_checkpoint_covered");
    let busy_sweep = service
        .prune_history(2, move || vec![active.clone()], image_limit)
        .await
        .unwrap();
    let after_busy = artifacts();
    let busy_counts = counts(&store, "ses_checkpoint_covered");

    let name = "ses_checkpoint_minimal";
    let minimal = checkpoint::id(name);
    checkpoint::session(&client, name);
    checkpoint::publish(&service, name, "session.execution.started.1", 1, "").await;
    let boundary = checkpoint::user(&service, name, "First request", 1).await;
    checkpoint::publish(&service, name, "session.execution.succeeded.1", 1, "").await;
    checkpoint::compaction(
        &client,
        &service,
        name,
        &boundary,
        checkpoint::Compaction::Ended,
        1,
    )
    .await;
    assert!(
        history_pruning::checkpoint(&store.snapshot().unwrap(), &minimal)
            .unwrap()
            .is_some()
    );
    let active = covered.session.clone();
    let minimal_sweep = service
        .prune_history(2, move || vec![active.clone()], image_limit)
        .await
        .unwrap();
    let after_minimal = artifacts();

    checkpoint::publish(&service, name, "session.execution.started.1", 3, "").await;
    checkpoint::publish(&service, name, "session.execution.succeeded.1", 3, "").await;
    let event_only = service.prune_compacted(&minimal, 4, none).await.unwrap();
    let after_event_only = artifacts();
    let eligible_sweep = service.prune_history(4, none, image_limit).await.unwrap();
    let after_eligible = artifacts();
    drop(service);
    drop(client);
    store.shutdown().unwrap();
    std::fs::remove_dir_all(directory).unwrap();

    assert!(empty_sweep.failures.is_empty());
    assert_eq!(empty_sweep.pruned, history_pruning::Pruned::default());
    assert_eq!(after_empty, (false, false), "no deletable rows");
    assert!(busy_sweep.failures.is_empty());
    assert_eq!(busy_sweep.pruned, history_pruning::Pruned::default());
    assert_eq!(busy_counts, before);
    assert_eq!(after_busy, (false, false), "executing Session");
    assert!(minimal_sweep.failures.is_empty());
    assert_eq!(
        minimal_sweep.pruned,
        history_pruning::Pruned {
            messages: 1,
            events: 2,
        }
    );
    assert_eq!(after_minimal, (true, true));
    assert_eq!(event_only.messages, 0);
    assert_eq!(event_only.events, 2);
    assert_eq!(after_event_only, (true, true));
    assert!(eligible_sweep.failures.is_empty());
    assert!(eligible_sweep.pruned.messages > 0 && eligible_sweep.pruned.events > 0);
    assert_eq!(after_eligible, (true, true));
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
    assert!(
        !events(&store, name)
            .iter()
            .any(|e| e.type_.as_str() == Some("session.tool.success.1"))
    );
    assert!(
        service
            .prune_history(DAY + 1, none, image_limit)
            .await
            .unwrap()
            .failures
            .is_empty()
    );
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
    assert!(
        rows(&store, name)
            .iter()
            .all(|row| row.id.as_str() != Some(id))
    );
    let prepared = history_pruning::checkpoint(&store.snapshot().unwrap(), &checkpoint::id(name))
        .unwrap()
        .unwrap();
    assert_eq!(
        service.transcript(&checkpoint::id(name)).unwrap()[0].encode(),
        history_pruning::checkpoint_message(&prepared)
            .unwrap()
            .message
            .encode()
    );
    assert!(
        !events(&store, name)
            .iter()
            .any(|e| e.type_.as_str() == Some("session.tool.success.1"))
    );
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
