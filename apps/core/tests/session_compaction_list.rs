use ycoding_core::session::store::Service;
use ycoding_schema::{DomainEncode, JsonValue, parse_json, session};
use ycoding_store::{
    Error, Store,
    session::{Message, MessageTable, SessionTable},
};

#[path = "autonomy_support/mod.rs"]
mod support;

const JOBS: i64 = 105;
const WINDOW: usize = 100;

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn job_id(index: i64) -> String {
    format!("cmp_job{index:03}")
}

fn created(index: i64) -> i64 {
    1000 + index / 2
}

fn status(index: i64) -> &'static str {
    match index % 10 {
        3 => "failed",
        7 => "pending",
        _ => "completed",
    }
}

fn input_tokens(index: i64) -> i64 {
    1000 + index
}

fn data(job: &str, status: &str, created: i64, index: i64) -> String {
    let base = format!(r#""jobID":"{job}","trigger":"manual","time":{{"created":{created}}}"#);
    match status {
        "pending" => format!(r#"{{{base},"status":"pending"}}"#),
        "failed" => format!(
            r#"{{{base},"status":"failed","code":"provider_failed","error":{{"type":"provider","message":"failed"}}}}"#
        ),
        _ => format!(
            r#"{{{base},"status":"completed","revision":0,"boundary":{{"messageID":"msg_boundary","seq":0}},"metrics":{{"excludedMessages":{index},"excludedParts":1,"inputTokens":{},"retainedTokens":100}},"summary":"{}"}}"#,
            input_tokens(index),
            "x".repeat(2000)
        ),
    }
}

fn row(session: &str, message: String, seq: i64, data: &str) -> Message {
    Message {
        id: message.into(),
        session_id: session.into(),
        type_: "compaction".into(),
        seq,
        time_created: seq * 3,
        time_updated: seq * 3,
        data: parse_json(data).unwrap(),
    }
}

fn seed(store: &Store, rows: Vec<Message>) {
    store
        .submit(move |tx| {
            for row in &rows {
                MessageTable::insert(tx, row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn history(service: &Service, session: &str) -> JsonValue {
    service.compaction_history(&id(session)).unwrap().encode()
}

fn field<'a>(value: &'a JsonValue, name: &str) -> &'a JsonValue {
    let JsonValue::Object(object) = value else {
        panic!("object expected");
    };
    object.get(&name.into()).unwrap()
}

fn items(history: &JsonValue) -> &Vec<JsonValue> {
    let JsonValue::Array(items) = field(history, "data") else {
        panic!("data array expected");
    };
    items
}

fn job(history: &JsonValue, index: i64) -> &JsonValue {
    items(history)
        .iter()
        .find(|item| field(item, "jobID") == &JsonValue::String(job_id(index).as_str().into()))
        .unwrap()
}

fn expected(json: &str) -> JsonValue {
    parse_json(json).unwrap()
}

fn seeded() -> (Store, Service) {
    let store = support::store();
    let mut rows = (0..JOBS)
        .map(|index| {
            row(
                "ses_one",
                format!("msg_{}", job_id(index)),
                1000 - index,
                &data(&job_id(index), status(index), created(index), index),
            )
        })
        .collect::<Vec<_>>();
    rows.push(row(
        "ses_one",
        "msg_legacy_compaction".into(),
        2000,
        r#"{"reason":"auto","status":"completed","summary":"legacy","recent":"legacy","time":{"created":1}}"#,
    ));
    rows.push(row(
        "ses_two",
        "msg_cmp_bystander".into(),
        1,
        &data("cmp_bystander", "completed", 5000, 900),
    ));
    seed(&store, rows);
    store
        .submit(|tx| SessionTable::insert(tx, &support::record("ses_empty")))
        .unwrap()
        .wait()
        .unwrap();
    let service = Service::new(store.client());
    (store, service)
}

#[test]
fn summarizes_every_job_keyed_compaction_of_one_session_bounded_to_the_newest_100() {
    let (store, _service) = seeded();
    let read = store.read_statement(300);
    let history = history(&Service::new(read.client().clone()), "ses_one");
    assert_eq!(read.usage().tables.get("session_message"), None);
    let completed = (0..JOBS)
        .filter(|index| status(*index) == "completed")
        .collect::<Vec<_>>();
    let newest = (JOBS - WINDOW as i64)..JOBS;

    assert_eq!(
        items(&history)
            .iter()
            .map(|item| field(item, "jobID").clone())
            .collect::<Vec<_>>(),
        newest
            .clone()
            .map(|index| JsonValue::String(job_id(index).as_str().into()))
            .collect::<Vec<_>>()
    );
    assert_eq!(field(&history, "truncated"), &JsonValue::Bool(true));
    assert_eq!(
        field(&history, "completedCount"),
        &JsonValue::Number(completed.len() as f64)
    );
    assert_eq!(
        field(&history, "completedBefore"),
        &JsonValue::Number(
            completed
                .iter()
                .filter(|index| !newest.contains(index))
                .count() as f64
        )
    );
    assert_eq!(
        field(&history, "totalSavedTokens"),
        &JsonValue::Number(
            completed
                .iter()
                .map(|index| input_tokens(*index) - 100)
                .sum::<i64>() as f64
        )
    );
    assert_eq!(
        job(&history, 10),
        &expected(
            r#"{"jobID":"cmp_job010","trigger":"manual","status":"completed","created":1005,"metrics":{"excludedMessages":10,"excludedParts":1,"inputTokens":1010,"retainedTokens":100}}"#
        )
    );
    assert_eq!(
        job(&history, 103),
        &expected(
            r#"{"jobID":"cmp_job103","trigger":"manual","status":"failed","created":1051,"code":"provider_failed"}"#
        )
    );
    assert_eq!(
        job(&history, 97),
        &expected(r#"{"jobID":"cmp_job097","trigger":"manual","status":"pending","created":1048}"#)
    );
}

#[test]
fn indexed_history_preserves_totals_and_promotes_the_next_job_after_removal() {
    use ycoding_store::TableSpec;
    let (store, _service) = seeded();
    let reads = store.read_statement(usize::MAX);
    let service = Service::new(reads.client().clone());
    let before = reads.usage().rows;
    let first = history(&service, "ses_one");
    assert_eq!(items(&first).len(), WINDOW);
    assert!(
        reads.usage().rows - before <= (WINDOW + 1),
        "history read {} rows",
        reads.usage().rows - before
    );
    store
        .submit(|tx| {
            let last = row("ses_one", "msg_cmp_job104".into(), 896, "{}");
            tx.delete::<MessageTable>(&MessageTable::primary_key(&last))?;
            MessageTable::put(
                tx,
                &row(
                    "ses_one",
                    "msg_cmp_job000".into(),
                    1000,
                    &data("cmp_job000", "failed", 2000, 0),
                ),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let before = reads.usage().rows;
    let next = history(&service, "ses_one");
    assert_eq!(items(&next).len(), WINDOW);
    assert_eq!(
        field(&items(&next)[0], "jobID"),
        &JsonValue::String(job_id(5).into())
    );
    assert_eq!(
        field(&items(&next)[99], "jobID"),
        &JsonValue::String(job_id(0).into())
    );
    assert_eq!(field(&next, "completedCount"), &JsonValue::Number(82.0));
    assert_eq!(field(&next, "completedBefore"), &JsonValue::Number(3.0));
    assert!(reads.usage().rows - before <= (WINDOW + 1));
}

#[test]
fn an_empty_session_has_an_empty_history_and_a_missing_session_is_not_found() {
    let (_store, service) = seeded();
    assert_eq!(
        history(&service, "ses_empty"),
        expected(
            r#"{"data":[],"truncated":false,"completedBefore":0,"completedCount":0,"totalSavedTokens":0}"#
        )
    );
    assert!(matches!(
        service.compaction_history(&id("ses_missing")),
        Err(Error::Domain {
            kind: "not_found",
            ..
        })
    ));
}

#[test]
fn large_cold_history_reads_only_the_window_and_totals_even_after_a_rewrite() {
    use ycoding_store::TableSpec;
    let store = support::store();
    let count = 1200;
    seed(
        &store,
        (0..count)
            .map(|i| {
                row(
                    "ses_one",
                    format!("msg_job_{i}"),
                    count - i,
                    &data(&job_id(i), "completed", i, i),
                )
            })
            .collect(),
    );
    let owner = Service::new(store.client());
    let read = store.read_statement(usize::MAX);
    let service = Service::new(read.client().clone());
    let before = read.usage().rows;
    let first = history(&service, "ses_one");
    let rows = read.usage().rows - before;
    eprintln!("cold jobs={count} rows={rows}");
    assert_eq!(items(&first).len(), WINDOW);
    assert_eq!(field(&first, "completedBefore"), &JsonValue::Number(1100.));
    assert_eq!(
        field(&first, "totalSavedTokens"),
        &JsonValue::Number(1_799_400.)
    );
    assert!(rows <= WINDOW + 1, "cold history read {rows} rows");
    store
        .submit(move |tx| {
            tx.delete::<MessageTable>(&MessageTable::primary_key(&row(
                "ses_one",
                "msg_job_1199".into(),
                1,
                "{}",
            )))?;
            MessageTable::put(
                tx,
                &row(
                    "ses_one",
                    "msg_job_0".into(),
                    count,
                    &data("cmp_promoted", "failed", count, 0),
                ),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let before = read.usage().rows;
    let next = history(&service, "ses_one");
    let rows = read.usage().rows - before;
    eprintln!("updated jobs={} rows={rows}", count - 1);
    assert_eq!(
        field(&items(&next)[0], "jobID"),
        &JsonValue::String(job_id(1100).into())
    );
    assert_eq!(
        field(&items(&next)[99], "jobID"),
        &JsonValue::String("cmp_promoted".into())
    );
    assert_eq!(field(&next, "completedCount"), &JsonValue::Number(1198.));
    assert_eq!(
        field(&next, "totalSavedTokens"),
        &JsonValue::Number(1_796_401.)
    );
    assert!(rows <= WINDOW + 1, "updated history read {rows} rows");
    assert_eq!(next, history(&owner, "ses_one"));
}

#[test]
fn rejected_compaction_replacement_leaves_the_window_and_counts_unchanged() {
    let (store, service) = seeded();
    let before = history(&service, "ses_one");
    let result = store
        .submit(|tx| {
            MessageTable::put(
                tx,
                &row(
                    "ses_one",
                    "msg_cmp_job104".into(),
                    896,
                    &data("cmp_replaced", "failed", 5000, 104),
                ),
            )?;
            Err::<(), _>(tx.reject(Error::Rejected("synthetic rollback")))
        })
        .unwrap()
        .wait();
    assert!(matches!(result, Err(Error::Rejected("synthetic rollback"))));
    assert_eq!(history(&service, "ses_one"), before);
}
#[test]
fn history_update_and_read_cost_at_two_catalog_sizes() {
    use std::time::Instant;
    for count in [120, 1200] {
        let store = support::store();
        seed(
            &store,
            (0..count)
                .map(|i| {
                    row(
                        "ses_one",
                        format!("msg_scale_{i}"),
                        i,
                        &data(&job_id(i), "completed", i, i),
                    )
                })
                .collect(),
        );
        let owner = Service::new(store.client());
        let read = store.read_statement(usize::MAX);
        let service = Service::new(read.client().clone());
        let mut writes = Vec::new();
        let mut queries = Vec::new();
        for i in 0..20 {
            let failed = i % 2 == 0;
            let replacement = row(
                "ses_one",
                "msg_scale_0".into(),
                0,
                &data(
                    "cmp_replaced",
                    if failed { "failed" } else { "completed" },
                    count + i,
                    0,
                ),
            );
            let started = Instant::now();
            store
                .submit(move |tx| MessageTable::put(tx, &replacement))
                .unwrap()
                .wait()
                .unwrap();
            writes.push(started.elapsed().as_micros());
            let before = read.usage().rows;
            let started = Instant::now();
            let result = service.compaction_history(&id("ses_one")).unwrap();
            queries.push(started.elapsed().as_micros());
            assert_eq!(result.completed_count.get(), count - i64::from(failed));
            assert_eq!(result.data.len(), WINDOW);
            assert_eq!(result.data.last().unwrap().created.get(), count + i);
            assert_eq!(read.usage().rows - before, WINDOW + 1);
        }
        writes.sort_unstable();
        queries.sort_unstable();
        eprintln!(
            "jobs={count} trials=20 write_us median={} p95={} read_us median={} p95={} rows=101",
            writes[9], writes[18], queries[9], queries[18]
        );
        drop(owner);
    }
}

#[test]
fn compaction_owner_move_retires_the_last_counter_and_an_out_of_window_error_is_not_decoded() {
    let store = support::store();
    let hidden = row(
        "ses_one",
        "msg_bad".into(),
        0,
        r#"{"jobID":"cmp_invalid","time":{"created":1},"status":"failed"}"#,
    );
    let mut records = vec![hidden];
    records.extend((1..=100).map(|i| {
        row(
            "ses_one",
            format!("msg_move_{i}"),
            i,
            &data(&job_id(i), "completed", i + 1, i),
        )
    }));
    seed(&store, records);
    let service = Service::new(store.client());
    let first = history(&service, "ses_one");
    assert_eq!(items(&first).len(), WINDOW);
    assert_eq!(field(&first, "truncated"), &JsonValue::Bool(true));
    store
        .submit(|tx| {
            MessageTable::put(
                tx,
                &row(
                    "ses_two",
                    "msg_move_100".into(),
                    100,
                    &data(&job_id(100), "completed", 101, 100),
                ),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(matches!(
        service.compaction_history(&id("ses_one")),
        Err(Error::Record(_))
    ));
    assert_eq!(
        field(&history(&service, "ses_two"), "completedCount"),
        &JsonValue::Number(1.)
    );
    store
        .submit(|tx| {
            MessageTable::put(
                tx,
                &row(
                    "ses_one",
                    "msg_move_100".into(),
                    100,
                    &data(&job_id(100), "completed", 101, 100),
                ),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(history(&service, "ses_one"), first);
    assert!(items(&history(&service, "ses_two")).is_empty());
}

#[test]
fn removing_a_session_discards_history_totals_and_skill_metadata_together() {
    use std::ops::Bound::Unbounded;
    use ycoding_store::session::{
        self,
        diagnostics::{HistoryTable, SkillTable, TotalsTable},
    };
    let store = support::store();
    seed(
        &store,
        vec![row(
            "ses_one",
            "msg_remove".into(),
            1,
            &data("cmp_remove", "completed", 1, 1),
        )],
    );
    let service = Service::new(store.client());
    assert_eq!(items(&history(&service, "ses_one")).len(), 1);
    let snapshot = store.snapshot().unwrap();
    assert_eq!(
        snapshot
            .scan::<HistoryTable>(Unbounded, Unbounded, 2)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        snapshot
            .scan::<SkillTable>(Unbounded, Unbounded, 2)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        snapshot
            .scan::<TotalsTable>(Unbounded, Unbounded, 2)
            .unwrap()
            .len(),
        1
    );
    drop(snapshot);
    assert!(
        store
            .submit(|tx| session::delete(tx, &"ses_one".into()))
            .unwrap()
            .wait()
            .unwrap()
    );
    let snapshot = store.snapshot().unwrap();
    assert_eq!(
        snapshot
            .scan::<HistoryTable>(Unbounded, Unbounded, 2)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        snapshot
            .scan::<SkillTable>(Unbounded, Unbounded, 2)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        snapshot
            .scan::<TotalsTable>(Unbounded, Unbounded, 2)
            .unwrap()
            .len(),
        0
    );
}
