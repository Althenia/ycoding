use super::{Recorded, Service, key, projections, record_with, report_support};
use std::{ops::Bound::Unbounded, sync::Arc};
use ycoding_core::{
    session::{
        retention::Settings,
        runner::{Clock, WallClock},
    },
    telemetry,
};
use ycoding_schema::telemetry::{CURRENT_NOTICE_VERSION, ConsentInput, NoticeVersion};
use ycoding_store::{
    Options, Store,
    analytics::{self, Query, Value},
    native,
    resources::{self, DiagnosticRequestTable, RequestTable, UsageAnalyticsRequestTable},
    usage_cells::{self, CellTable, LeafTable, SampleTable, UnpricedTable},
};

fn set_consent(store: &Store, enabled: bool) {
    let service = telemetry::Service::new(store.client(), Arc::new(Settings::default));
    let decision = compio::runtime::Runtime::new()
        .unwrap()
        .block_on(service.set_consent(ConsentInput {
            enabled,
            notice_version: NoticeVersion,
        }))
        .unwrap();
    assert_eq!(decision.enabled, enabled);
    assert_eq!(service.consent().unwrap().consent, Some(decision));
}

fn begin_revocation(store: &Store) {
    store
        .submit(|tx| {
            let decided_at = WallClock.now();
            resources::ConsentTable::put(
                tx,
                &resources::Consent {
                    id: 1,
                    enabled: 0,
                    notice_version: CURRENT_NOTICE_VERSION,
                    decided_at,
                },
            )?;
            resources::begin_telemetry_erasure(tx, decided_at)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_fenced(store);
}

fn assert_fenced(store: &Store) {
    assert!(resources::telemetry_erasure_owed(&store.snapshot().unwrap()).unwrap());
    assert!(matches!(
        crate::analytics_count(store),
        Err(analytics::Error::Privacy)
    ));
}

fn start(run: &Recorded) -> report_support::Reports {
    report_support::run(
        run.store.client(),
        analytics::reports::SOURCES,
        true,
        Some(run.directory.0.join("analytics")),
    )
}

fn assert_receipt(run: &Recorded, deleted: bool, timed: bool) {
    let identity = key(run.id.as_str().unwrap());
    let snapshot = run.store.snapshot().unwrap();
    let ledger = snapshot.get::<RequestTable>(&identity).unwrap();
    let diagnostic = snapshot.get::<DiagnosticRequestTable>(&identity).unwrap();
    let fact = snapshot
        .get::<UsageAnalyticsRequestTable>(&identity)
        .unwrap()
        .expect("removal must retain the backend request");
    assert_eq!(fact.timing.is_some(), timed, "retained backend latency");
    if let Some(timing) = &fact.timing {
        let timing = timing.domain().unwrap();
        assert!(timing.total_ms.is_some() && timing.retry_wait_ms.is_some());
        assert!(timing.first_output_ms.is_none());
    }
    assert_eq!(ledger.is_none(), deleted);
    assert_eq!(diagnostic.is_none(), deleted);
    if let Some(ledger) = ledger {
        assert_eq!(ledger.timing, fact.timing);
        assert_eq!(diagnostic.unwrap().timing, fact.timing);
        assert_eq!(ledger.tokens, fact.tokens);
        assert_eq!(ledger.measurement(), fact.measurement());
    }
    let cells = snapshot.scan::<CellTable>(Unbounded, Unbounded, 8).unwrap();
    let leaves = snapshot.scan::<LeafTable>(Unbounded, Unbounded, 7).unwrap();
    let samples = snapshot
        .scan::<SampleTable>(Unbounded, Unbounded, 7)
        .unwrap();
    let grains = if deleted { 3 } else { 6 };
    assert_eq!(cells.len(), grains + usize::from(!deleted));
    assert_eq!(leaves.len(), grains);
    assert_eq!(samples.len(), if timed { grains } else { 0 });
    assert!(samples.iter().all(|row| row.metric == 1 && row.count == 1));
    for row in cells
        .iter()
        .chain(leaves.iter().map(|leaf| &leaf.contribution))
    {
        assert_eq!(&row.counts[..2], &[1, 1]);
        assert_eq!(&row.counts[6..8], &[0, 1]);
        assert_eq!(&row.counts[11..13], &[0, i64::from(timed)]);
        if !timed {
            assert!(row.amounts[6].is_zero() && row.amounts[7].is_zero());
        }
    }
    drop(snapshot);
    projections(&run.store, &run.id, &run.expected, deleted);
    let queries = [
        "SELECT count(*), count(first_ms), count(total_ms) FROM session_provider_request",
        "SELECT count(*), count(first_ms), count(total_ms) FROM usage_analytics_request",
        "SELECT count(*), count(*) FILTER (WHERE first_samples > 0), count(*) FILTER (WHERE total_samples > 0) FROM usage_cell",
        "SELECT count(*), count(*) FILTER (WHERE first_samples > 0), count(*) FILTER (WHERE total_samples > 0) FROM usage_cell_leaf",
        "SELECT count(*) FROM usage_cell_sample WHERE metric IN (0,1)",
    ].map(|sql| Query { sql, parameters: vec![], max_rows: 1 });
    let rows = run
        .store
        .analytics()
        .unwrap()
        .report(queries.into())
        .unwrap();
    let counts = |n: usize| {
        vec![vec![
            Value::BigInt(n as i64),
            Value::BigInt(0),
            Value::BigInt(if timed { n as i64 } else { 0 }),
        ]]
    };
    assert_eq!(rows[0], counts(usize::from(!deleted)));
    assert_eq!(rows[1], counts(1));
    assert_eq!(rows[2], counts(cells.len()));
    assert_eq!(rows[3], counts(leaves.len()));
    assert_eq!(rows[4], [vec![Value::BigInt(samples.len() as i64)]]);
}

fn measured() -> Recorded {
    let run = record_with(1, |store| set_consent(store, true));
    while !usage_cells::maintain(&run.store).unwrap() {}
    while usage_cells::consume(&run.store).unwrap().position.behind() > 0 {}
    run
}

#[test]
fn pricing_contexts_keep_no_latency_across_replacement_and_revocation() {
    let run = measured();
    let _reports = start(&run);
    let prices = || {
        run.store
            .snapshot()
            .unwrap()
            .scan::<UnpricedTable>(Unbounded, Unbounded, 7)
            .unwrap()
    };
    let original = prices();
    assert_eq!(original.len(), 6);
    assert!(
        original
            .iter()
            .all(|row| row.requests == 1 && !row.usage_reported())
    );
    let identity = key(run.id.as_str().unwrap());
    run.store
        .submit(move |tx| {
            let request = tx.get::<RequestTable>(&identity)?.unwrap();
            let fact = tx.get::<UsageAnalyticsRequestTable>(&identity)?.unwrap();
            RequestTable::put(tx, &request)?;
            UsageAnalyticsRequestTable::put(tx, &fact)
        })
        .unwrap()
        .wait()
        .unwrap();
    while usage_cells::consume(&run.store).unwrap().position.behind() > 0 {}
    assert_receipt(&run, false, true);
    let replaced = prices();
    assert_eq!(replaced, original);
    set_consent(&run.store, false);
    set_consent(&run.store, true);
    run.store.analytics().unwrap().purge().unwrap();
    assert_receipt(&run, false, false);
    let revoked = prices();
    for row in replaced.iter().chain(&revoked) {
        assert_eq!(
            &row.cell.counts[11..13],
            &[0, 0],
            "latency in pricing context"
        );
        assert!(row.cell.amounts[6].is_zero() && row.cell.amounts[7].is_zero());
    }
    assert_eq!(revoked, original);
}

#[test]
fn revocation_erases_both_request_latencies_across_restart_and_reenable() {
    let mut run = measured();
    {
        let _reports = start(&run);
        assert_receipt(&run, false, true);
        begin_revocation(&run.store);
        assert!(
            run.store
                .submit(resources::erase_telemetry_batch)
                .unwrap()
                .wait()
                .unwrap()
        );
        assert_fenced(&run.store);
    }
    run.store.shutdown().unwrap();
    run.store = Store::open(
        run.directory.0.join("core.redb"),
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
    )
    .unwrap();
    let _reports = start(&run);
    assert_fenced(&run.store);
    set_consent(&run.store, true);
    assert!(!resources::telemetry_erasure_owed(&run.store.snapshot().unwrap()).unwrap());
    let handle = run.store.analytics().unwrap();
    handle.purge().unwrap();
    assert_receipt(&run, false, false);
    handle.rebuild().unwrap();
    assert_receipt(&run, false, false);
}

#[test]
fn revocation_also_erases_timings_of_removed_sessions() {
    let run = measured();
    let _reports = start(&run);
    let service = Service::new(run.store.client());
    assert_eq!(
        compio::runtime::Runtime::new()
            .unwrap()
            .block_on(service.remove(&run.session))
            .unwrap(),
        std::slice::from_ref(&run.session)
    );
    while run
        .store
        .submit_reclaim(ycoding_store::session::reclaim_next)
        .unwrap()
        .wait()
        .unwrap()
    {}
    while usage_cells::consume(&run.store).unwrap().position.behind() > 0 {}
    let handle = run.store.analytics().unwrap();
    handle.purge().unwrap();
    assert_receipt(&run, true, true);
    set_consent(&run.store, false);
    set_consent(&run.store, true);
    handle.purge().unwrap();
    assert_receipt(&run, true, false);
}

#[test]
fn advisory_wake_cannot_lift_the_privacy_fence_mid_erasure() {
    let run = measured();
    let _reports = start(&run);
    assert_receipt(&run, false, true);
    begin_revocation(&run.store);
    let handle = run.store.analytics().unwrap();
    handle.notify().unwrap();
    handle.maintain().unwrap();
    assert_fenced(&run.store);
}
