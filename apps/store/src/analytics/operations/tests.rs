use super::*;
use std::path::PathBuf;

struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ycoding-operations-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        super::super::worker::private_root(&path).unwrap();
        Self(path)
    }

    fn open(&self, version: &str, build: &str, at_ms: u64) -> history::History {
        history::History::open(
            &self.0,
            super::super::STORAGE_BYTES,
            &Identity::new(version, build).unwrap(),
            at_ms,
        )
        .unwrap()
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn sample(metric: Metric, at_ms: u64, value: u64, outcome: Outcome, workload: u16) -> Sample {
    Sample {
        at_ms,
        captured: Instant::now(),
        metric,
        value,
        outcome,
        workload,
        key: 0,
    }
}

fn append(db: &mut history::History, samples: impl IntoIterator<Item = Sample>) {
    let mut evidence = Evidence::default();
    let batch = samples
        .into_iter()
        .map(|sample| evidence.observe(sample))
        .collect::<Vec<_>>();
    assert_eq!(db.append(&batch).unwrap(), batch.len());
}

#[test]
fn cqrs_measurements_have_closed_labels_and_units() {
    for (label, unit) in [
        ("runtime_footprint_bytes", "bytes"),
        ("runtime_threads", "count"),
        ("runtime_descriptors", "count"),
        ("runtime_sockets", "count"),
        ("core_active_tasks", "count"),
        ("core_queued_jobs", "count"),
        ("event_subscribers", "count"),
        ("store_active_snapshots", "count"),
        ("session_view_cache_hit", "count"),
        ("session_view_cache_eviction", "count"),
        ("session_view_cached_bytes", "bytes"),
        ("session_view_store_rows", "count"),
        ("event_publication_micros", "microseconds"),
        ("event_subscriber_lag_micros", "microseconds"),
        ("event_subscriber_depth", "count"),
        ("event_subscriber_overflow", "count"),
        ("store_commit_overlap", "count"),
    ] {
        let metric = Metric::parse(label).unwrap();
        assert_eq!(metric.as_str(), label);
        assert_eq!(metric.unit(), unit);
    }
}

#[test]
fn transcript_metrics_have_bounded_percentiles_and_fixed_labels() {
    let root = Root::new();
    let start = 10 * DAY_MS;
    let mut db = root.open("1.0.0", "test", start);
    for (metric, unit) in [
        (Metric::CoreReactorHeartbeatAgeMicros, "microseconds"),
        (Metric::ReadReactorHeartbeatAgeMicros, "microseconds"),
        (Metric::TranscriptCacheHit, "count"),
        (Metric::TranscriptProjectionMicros, "microseconds"),
        (Metric::TranscriptRowsDecoded, "count"),
        (Metric::TranscriptSnapshotReadMicros, "microseconds"),
        (Metric::TranscriptSnapshotBytes, "bytes"),
        (Metric::TranscriptSessionBytes, "bytes"),
        (Metric::TranscriptResidentBytes, "bytes"),
        (Metric::TranscriptDirtyKeys, "count"),
        (Metric::TranscriptProjectionLagMicros, "microseconds"),
    ] {
        assert_eq!(metric.unit(), unit);
        assert_eq!(Metric::parse(metric.as_str()).unwrap(), metric);
        append(
            &mut db,
            (1..=100).map(|n| sample(metric, start + n, n, Outcome::Ok, 0)),
        );
    }
    let report = db.report(start + 100, 0).unwrap();
    for row in &report.rows {
        assert_eq!(row.cohort, None);
        assert_eq!(row.samples, 100);
        assert!((row.p50.unwrap() - 50.5).abs() < 1e-10);
        assert!((row.p95.unwrap() - 95.05).abs() < 1e-10);
        assert!((row.p99.unwrap() - 99.01).abs() < 1e-10);
    }
    assert_eq!(report.rows.len(), 11);
}

#[test]
fn transcript_snapshot_metrics_separate_phase_and_transport_cohorts() {
    let root = Root::new();
    let start = 10 * DAY_MS;
    let mut db = root.open("1.0.0", "test", start);
    for metric in [
        Metric::TranscriptSnapshotReadMicros,
        Metric::TranscriptSnapshotSerializeMicros,
        Metric::TranscriptSnapshotBytes,
    ] {
        append(
            &mut db,
            (1..=4).map(|workload| {
                sample(
                    metric,
                    start + u64::from(workload),
                    u64::from(workload),
                    Outcome::Ok,
                    workload,
                )
            }),
        );
    }
    let report = db.report(start + 4, 0).unwrap();
    for metric in [
        Metric::TranscriptSnapshotReadMicros,
        Metric::TranscriptSnapshotSerializeMicros,
        Metric::TranscriptSnapshotBytes,
    ] {
        let rows = report
            .rows
            .iter()
            .filter(|row| row.metric == metric)
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 4);
        for (row, cohort) in rows.iter().zip([
            "local_newest",
            "remote_newest",
            "local_older",
            "remote_older",
        ]) {
            assert_eq!(row.cohort, Some(cohort));
            assert_eq!(row.samples, 1);
            assert_eq!((row.p50, row.p95, row.p99), (None, None, None));
        }
    }
    assert_eq!(TranscriptSnapshotCohort::new(false, false) as u16, 1);
    assert_eq!(TranscriptSnapshotCohort::new(true, false) as u16, 2);
    assert_eq!(TranscriptSnapshotCohort::new(false, true) as u16, 3);
    assert_eq!(TranscriptSnapshotCohort::new(true, true) as u16, 4);
    assert_eq!(
        Metric::TranscriptSnapshotSerializeMicros.unit(),
        "microseconds"
    );
}

#[test]
fn transcript_export_metrics_separate_transport_cohorts() {
    let root = Root::new();
    let start = 10 * DAY_MS;
    let mut db = root.open("1.0.0", "test", start);
    for metric in [
        Metric::TranscriptExportWorkMicros,
        Metric::TranscriptExportSerializeMicros,
        Metric::TranscriptExportBytes,
    ] {
        append(
            &mut db,
            [
                sample(metric, start + 1, 10, Outcome::Ok, 1),
                sample(metric, start + 2, 20, Outcome::Ok, 2),
            ],
        );
    }
    let report = db.report(start + 2, 0).unwrap();
    for metric in [
        Metric::TranscriptExportWorkMicros,
        Metric::TranscriptExportSerializeMicros,
        Metric::TranscriptExportBytes,
    ] {
        let rows = report
            .rows
            .iter()
            .filter(|row| row.metric == metric)
            .collect::<Vec<_>>();
        assert_eq!(
            rows.iter().map(|row| row.cohort).collect::<Vec<_>>(),
            [Some("local"), Some("remote")]
        );
        assert_eq!((rows[0].mean, rows[1].mean), (10.0, 20.0));
    }
}

#[test]
fn transcript_prepare_and_committed_retirement_metrics_keep_distinct_units_and_samples() {
    let root = Root::new();
    let start = 10 * DAY_MS;
    let mut db = root.open("1.0.0", "test", start);
    for (metric, unit, values) in [
        (Metric::TranscriptPrepareMicros, "microseconds", [3, 9]),
        (Metric::TranscriptRetiredRows, "count", [1, 3]),
        (Metric::TranscriptRetiredDisplayBytes, "bytes", [120, 500]),
    ] {
        assert_eq!(metric.unit(), unit);
        assert_eq!(Metric::parse(metric.as_str()).unwrap(), metric);
        append(
            &mut db,
            values
                .into_iter()
                .enumerate()
                .map(|(i, value)| sample(metric, start + i as u64, value, Outcome::Ok, 0)),
        );
    }
    let report = db.report(start + 1, 0).unwrap();
    for (metric, mean) in [
        (Metric::TranscriptPrepareMicros, 6.0),
        (Metric::TranscriptRetiredRows, 2.0),
        (Metric::TranscriptRetiredDisplayBytes, 310.0),
    ] {
        let row = report.rows.iter().find(|row| row.metric == metric).unwrap();
        assert_eq!((row.samples, row.failures, row.mean), (2, 0, mean));
        assert_eq!((row.p50, row.p95, row.p99), (None, None, None));
    }
}

#[test]
fn transcript_segment_no_payload_is_distinct_from_conditional_head_match() {
    let root = Root::new();
    let start = 10 * DAY_MS;
    let mut db = root.open("1.0.0", "test", start);
    append(
        &mut db,
        [
            sample(
                Metric::TranscriptConditionalMatch,
                start + 1,
                0,
                Outcome::Ok,
                0,
            ),
            sample(
                Metric::TranscriptSegmentNoPayload,
                start + 2,
                1,
                Outcome::Ok,
                0,
            ),
            sample(
                Metric::TranscriptSegmentNoPayload,
                start + 3,
                0,
                Outcome::Ok,
                0,
            ),
        ],
    );
    let report = db.report(start + 3, 0).unwrap();
    let head = report
        .rows
        .iter()
        .find(|row| row.metric == Metric::TranscriptConditionalMatch)
        .unwrap();
    let segment = report
        .rows
        .iter()
        .find(|row| row.metric == Metric::TranscriptSegmentNoPayload)
        .unwrap();
    assert_eq!((head.samples, head.mean), (1, 0.0));
    assert_eq!((segment.samples, segment.mean), (2, 0.5));
    assert_eq!(Metric::TranscriptSegmentNoPayload.unit(), "count");
    assert_eq!(
        Metric::parse("transcript_segment_no_payload").unwrap(),
        Metric::TranscriptSegmentNoPayload
    );
}

#[test]
fn transcript_replacement_and_conditional_samples_preserve_zero_values() {
    let root = Root::new();
    let start = 10 * DAY_MS;
    let mut db = root.open("1.0.0", "test", start);
    for (metric, unit, values) in [
        (
            Metric::TranscriptReplacementReclaimedBytes,
            "bytes",
            [0, 40],
        ),
        (Metric::TranscriptConditionalMatch, "count", [0, 1]),
    ] {
        assert_eq!(metric.unit(), unit);
        assert_eq!(Metric::parse(metric.as_str()).unwrap(), metric);
        append(
            &mut db,
            values
                .into_iter()
                .enumerate()
                .map(|(n, value)| sample(metric, start + n as u64, value, Outcome::Ok, 0)),
        );
    }
    let report = db.report(start + 1, 0).unwrap();
    for (metric, mean) in [
        (Metric::TranscriptReplacementReclaimedBytes, 20.0),
        (Metric::TranscriptConditionalMatch, 0.5),
    ] {
        let row = report.rows.iter().find(|row| row.metric == metric).unwrap();
        assert_eq!(
            (row.samples, row.failures, row.mean, row.cohort),
            (2, 0, mean, None)
        );
    }
}

#[test]
fn transcript_cold_windows_are_grouped_by_fixed_reason() {
    let root = Root::new();
    let start = 10 * DAY_MS;
    let mut db = root.open("1.0.0", "test", start);
    append(
        &mut db,
        [
            sample(
                Metric::TranscriptColdWindow,
                start + 1,
                1,
                Outcome::Ok,
                TranscriptColdReason::Cold as u16,
            ),
            sample(
                Metric::TranscriptColdWindow,
                start + 2,
                1,
                Outcome::Ok,
                TranscriptColdReason::Overflow as u16,
            ),
            sample(
                Metric::TranscriptColdWindow,
                start + 3,
                1,
                Outcome::Ok,
                TranscriptColdReason::Fence as u16,
            ),
            sample(
                Metric::TranscriptColdWindow,
                start + 4,
                1,
                Outcome::Ok,
                8192,
            ),
        ],
    );
    let report = db.report(start + 4, 0).unwrap();
    let cohorts = report
        .rows
        .iter()
        .map(|row| (row.cohort, row.samples))
        .collect::<Vec<_>>();
    assert_eq!(
        cohorts,
        vec![
            (None, 1),
            (Some("cold"), 1),
            (Some("overflow"), 1),
            (Some("fence"), 1)
        ]
    );
}

#[test]
fn raw_quantiles_and_matched_build_regression_use_distinct_sample_gates() {
    let root = Root::new();
    let start = 60 * DAY_MS;
    let mut db = root.open("1.0.0", "old", start - DAY_MS);
    let controls = |db: &mut history::History, at, rss, unknown, mismatched_workload| {
        append(
            db,
            (1..=20).flat_map(|n| {
                [
                    sample(Metric::RuntimeCpuMicros, at + n, 100, Outcome::Ok, 1),
                    sample(Metric::RuntimeRssBytes, at + n, rss, Outcome::Ok, 1),
                    sample(
                        Metric::BlockingQueueWaitMicros,
                        at + n,
                        unknown,
                        Outcome::Ok,
                        0,
                    ),
                    sample(
                        Metric::StoreWriteMicros,
                        at + n,
                        unknown,
                        Outcome::Ok,
                        mismatched_workload,
                    ),
                ]
            }),
        );
    };
    for hour in [0, HOUR_MS] {
        controls(&mut db, start - DAY_MS + hour, 100, 20, 1);
        append(
            &mut db,
            (1..=20).map(|n| {
                sample(
                    Metric::RpcReadMicros,
                    start - DAY_MS + hour + n,
                    n * 10,
                    Outcome::Ok,
                    3,
                )
            }),
        );
        append(
            &mut db,
            [sample(
                Metric::RpcReadMicros,
                start - DAY_MS + hour + 30,
                9999,
                Outcome::Timeout,
                3,
            )],
        );
    }
    let prior = db.report(start - DAY_MS + 2 * HOUR_MS, 0).unwrap();
    drop(db);

    let mut db = root.open("1.0.0", "new", start);
    for hour in [0, HOUR_MS] {
        controls(&mut db, start + hour, 115, 200, 2);
        append(
            &mut db,
            (1..=20).map(|n| {
                sample(
                    Metric::RpcReadMicros,
                    start + hour + n,
                    n * 20,
                    Outcome::Ok,
                    3,
                )
            }),
        );
        append(
            &mut db,
            (1..=4).map(|n| sample(Metric::RpcWriteMicros, start + hour + n, n, Outcome::Ok, 7)),
        );
    }
    append(
        &mut db,
        [sample(
            Metric::StoreReadMicros,
            start + 10,
            7,
            Outcome::Failed,
            0,
        )],
    );
    let report = db.report(start + 2 * HOUR_MS, 9).unwrap();
    assert!(report.runtime_generation > prior.runtime_generation);
    assert_eq!(report.dropped_samples, 9);
    assert_eq!(report.window_start_ms, start);
    let row = report
        .rows
        .iter()
        .find(|row| row.metric == Metric::RpcReadMicros)
        .unwrap();
    assert_eq!((row.samples, row.failures, row.mean), (40, 0, 210.0));
    assert_eq!(row.last_observed_at_ms, start + HOUR_MS + 20);
    assert_eq!(row.cohort, None);
    assert_eq!(row.p50, Some(210.0));
    assert!((row.p95.unwrap() - 381.0).abs() < 1e-10);
    let sparse = report
        .rows
        .iter()
        .find(|row| row.metric == Metric::RpcWriteMicros)
        .unwrap();
    assert_eq!(
        (sparse.p50, sparse.p95, sparse.p99),
        (Some(2.5), None, None)
    );
    assert_eq!(report.incidents[0].outcome, Outcome::Failed);
    let [regression] = report.regressions.as_slice() else {
        panic!(
            "expected exactly one comparable cohort: {:?}",
            report.regressions
        );
    };
    assert_eq!(regression.workload, Some(3));
    assert_eq!(regression.baseline_build, "old");
    assert_eq!(
        (regression.baseline_samples, regression.current_samples),
        (40, 40)
    );
    assert_eq!(regression.change_fraction, 1.0);
    assert!(
        db.report(start + HOUR_MS, 0)
            .unwrap()
            .regressions
            .is_empty()
    );
}

#[test]
fn recall_cohorts_keep_empty_selections_and_restorations_distinct() {
    use super::recall::Opportunity;
    let root = Root::new();
    let now = 2 * DAY_MS;
    let mut db = root.open("1.0", "", now - 100);
    for (lag, cohort) in [
        (8, Opportunity::NoMatch),
        (30, Opportunity::ReplayDelivered),
        (17, Opportunity::NoMatch),
    ] {
        append(
            &mut db,
            [sample(
                Metric::RecallOpportunity,
                now - lag,
                1,
                Outcome::Ok,
                cohort as u16,
            )],
        );
    }
    let report = db.report(now, 2).unwrap();
    assert_eq!(report.window_start_ms, now - 100);
    let observations: Vec<_> = report
        .rows
        .iter()
        .map(|row| (row.cohort, row.samples, row.last_observed_at_ms, row.p95))
        .collect();
    assert_eq!(
        observations,
        [
            (Some("no_match"), 2, now - 8, None),
            (Some("replay_delivered"), 1, now - 30, None)
        ]
    );
    assert!(report.incidents.is_empty());
    drop(db);
    let next = root.open("1.0", "", now + 1);
    assert!(next.report(now + 2, 0).unwrap().rows.is_empty());
}

#[test]
fn media_telemetry_separates_routes_outcomes_credits_and_verified_results() {
    for (label, unit) in [
        ("media_flow_included_estimate_credits", "credits"),
        ("media_flow_item_confirmed_credits", "credits"),
        ("media_width_pixels", "pixels"),
        ("media_height_pixels", "pixels"),
        ("media_duration_ms", "milliseconds"),
        ("media_bytes", "bytes"),
        ("media_input_tokens", "tokens"),
        ("media_output_tokens", "tokens"),
        ("media_total_tokens", "tokens"),
        ("media_results", "count"),
        ("media_completed", "count"),
        ("media_uncertain", "count"),
        ("media_cancelled", "count"),
        ("media_interrupted", "count"),
        ("media_failure_access", "count"),
        ("media_failure_quota", "count"),
        ("media_failure_policy", "count"),
        ("media_failure_provider", "count"),
        ("media_failure_verification", "count"),
        ("media_failure_storage", "count"),
        ("media_failure_timeout", "count"),
    ] {
        let metric = Metric::parse(label).unwrap_or_else(|_| panic!("unknown metric: {label}"));
        assert_eq!(metric.as_str(), label);
        assert_eq!(metric.unit(), unit);
        assert_eq!(metric.incident_class(), IncidentClass::Provider);
    }
    assert!(Metric::parse("media_private-marker").is_err());
    let root = Root::new();
    let now = 2 * DAY_MS;
    let mut db = root.open("1.0", "", now - 100);
    let estimate = Metric::parse("media_flow_included_estimate_credits").unwrap();
    let confirmed = Metric::parse("media_flow_item_confirmed_credits").unwrap();
    let results = Metric::parse("media_results").unwrap();
    let interrupted = Metric::parse("media_interrupted").unwrap();
    append(
        &mut db,
        [
            sample(estimate, now - 90, 7, Outcome::Ok, 5),
            sample(estimate, now - 80, 9, Outcome::Ok, 5),
            sample(confirmed, now - 75, 0, Outcome::Ok, 5),
            sample(estimate, now - 60, 2, Outcome::Ok, 12),
            sample(results, now - 50, 1, Outcome::Ok, 1),
            sample(results, now - 40, 1, Outcome::Ok, 4),
            sample(interrupted, now - 30, 1, Outcome::Failed, 12),
        ],
    );
    let report = db.report(now, 0).unwrap();
    let observation = |metric, name| {
        let row = report
            .rows
            .iter()
            .find(|row| row.metric == metric && row.cohort == Some(name))
            .unwrap();
        (row.samples, row.failures, row.mean, row.last_observed_at_ms)
    };
    assert_eq!(report.rows.len(), 6);
    assert_eq!(
        observation(estimate, "flow_omni_flash_1_2_generate"),
        (2, 0, 8.0, now - 80)
    );
    assert_eq!(
        observation(confirmed, "flow_omni_flash_1_2_generate"),
        (1, 0, 0.0, now - 75)
    );
    assert_eq!(
        observation(estimate, "flow_veo_3_1_lite_reference"),
        (1, 0, 2.0, now - 60)
    );
    assert_eq!(
        observation(results, "gpt_image_generate"),
        (1, 0, 1.0, now - 50)
    );
    assert_eq!(
        observation(results, "nano_banana_edit"),
        (1, 0, 1.0, now - 40)
    );
    assert_eq!(
        observation(interrupted, "flow_veo_3_1_lite_reference"),
        (1, 1, 1.0, now - 30)
    );
}

#[test]
fn settled_fallback_cancellations_are_distinct_from_provider_failures() {
    let root = Root::new();
    let now = 2 * DAY_MS;
    let mut db = root.open("1.0", "", now - 100);
    append(
        &mut db,
        [Outcome::Ok, Outcome::Failed, Outcome::Cancelled]
            .map(|outcome| sample(Metric::QuotaModelFallback, now, 1, outcome, 0)),
    );
    let report = db.report(now, 0).unwrap();
    let rows: Vec<_> = report
        .rows
        .iter()
        .map(|row| (row.cohort, row.samples, row.failures))
        .collect();
    assert_eq!(
        rows,
        [
            (Some("cancelled"), 1, 1),
            (Some("failed"), 1, 1),
            (Some("completed"), 1, 0)
        ]
    );
}

#[test]
fn retention_keeps_weighted_hourly_statistics_and_opaque_keys_stay_in_memory() {
    let root = Root::new();
    let now = 60 * DAY_MS;
    let mut db = root.open("1.0.0", "old", now - 32 * DAY_MS);
    append(
        &mut db,
        [sample(
            Metric::StoreReadMicros,
            now - 31 * DAY_MS,
            1,
            Outcome::Ok,
            0,
        )],
    );
    append(
        &mut db,
        [sample(
            Metric::StoreReadMicros,
            now - 2 * DAY_MS,
            100,
            Outcome::Ok,
            0,
        )],
    );
    append(
        &mut db,
        (0..9).map(|n| {
            sample(
                Metric::StoreReadMicros,
                now - 2 * DAY_MS + n,
                10,
                Outcome::Ok,
                0,
            )
        }),
    );
    let mut evidence = Evidence::default();
    let mut first = sample(Metric::RpcReadMicros, now - 5, 1, Outcome::Ok, 1);
    first.key = 17849877245932041320;
    let mut second = sample(Metric::MoqTransport, now, 1, Outcome::Timeout, 0);
    second.key = first.key;
    let batch = [evidence.observe(first), evidence.observe(second)];
    db.append(&batch).unwrap();
    db.prune(now).unwrap();
    let report = db.report(now, 0).unwrap();
    let [incident] = report.incidents.as_slice() else {
        panic!("expected one incident")
    };
    assert_eq!(
        (
            incident.metric,
            incident.outcome,
            incident.preceding_samples,
            incident.key_matches
        ),
        (Metric::MoqTransport, Outcome::Timeout, 1, 1)
    );
    assert_eq!(
        db.connection
            .query_row("SELECT count(*) FROM operations_raw", [], |row| row
                .get::<_, u64>(0))
            .unwrap(),
        2
    );
    assert_eq!(db.connection.query_row("SELECT sum(samples)::UBIGINT, sum(total)::UBIGINT, min(minimum), max(maximum) FROM operations_hourly WHERE metric = ?", [Metric::StoreReadMicros.as_str()], |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?, row.get::<_, u64>(2)?, row.get::<_, u64>(3)?))).unwrap(), (10, 190, 10, 100));
    assert_eq!(db.connection.query_row("SELECT count(*) FROM duckdb_columns() WHERE table_name LIKE 'operations_%' AND column_name IN ('key', 'session_id', 'provider', 'payload')", [], |row| row.get::<_, u64>(0)).unwrap(), 0);
    assert!(Identity::new("private/path", "build").is_none());
    append(
        &mut db,
        [sample(Metric::MemoryTransition, now, 1, Outcome::Ok, 0)],
    );
    let report = db.report(now, 0).unwrap();
    assert!(
        report
            .incidents
            .iter()
            .any(|incident| incident.metric == Metric::MemoryTransition
                && incident.outcome == Outcome::Ok)
    );
    assert_eq!(
        report
            .rows
            .iter()
            .find(|row| row.metric == Metric::MemoryTransition)
            .unwrap()
            .failures,
        0
    );
}

#[test]
fn bounded_capture_drops_without_waiting_or_replaying() {
    let (capture, receiver) = Capture::new();
    for n in 0..QUEUE_LIMIT + 28 {
        capture.enqueue(sample(Metric::RpcReadMicros, 10, n as u64, Outcome::Ok, 0));
    }
    assert_eq!(capture.dropped.load(Ordering::Relaxed), 28);
    assert_eq!(capture.depth.load(Ordering::Relaxed), QUEUE_LIMIT);
    assert_eq!(receiver.try_iter().count(), QUEUE_LIMIT);
    let mut limits = RateLimit::default();
    let event = sample(Metric::RpcReadMicros, 10, 50, Outcome::Ok, 0);
    assert!((0..8).all(|_| limits.admit(&event)));
    assert!(!limits.admit(&event));
    assert!(limits.admit(&Sample {
        outcome: Outcome::Timeout,
        ..event
    }));
    assert!(limits.admit(&Sample {
        at_ms: MINUTE_MS + 10,
        ..event
    }));
}

#[test]
#[ignore = "controlled DuckDB ingestion, rollover, footprint and raw accuracy workload"]
fn controlled_cost_growth_accuracy() {
    let n = 250_000;
    let began = Instant::now();
    for _ in 0..n {
        record(Metric::RpcReadMicros, 100, Outcome::Ok);
    }
    let disabled_ns = began.elapsed().as_nanos() / n;
    let (capture, receiver) = Capture::new();
    *CAPTURE.write().unwrap() = Some(capture.clone());
    let mut admitted_time = Duration::ZERO;
    let cycles = n / QUEUE_LIMIT as u128;
    for _ in 0..cycles {
        let began = Instant::now();
        for _ in 0..QUEUE_LIMIT {
            record(Metric::RpcReadMicros, 100, Outcome::Ok);
        }
        admitted_time += began.elapsed();
        assert_eq!(receiver.try_iter().count(), QUEUE_LIMIT);
        capture.depth.store(0, Ordering::Relaxed);
    }
    assert_eq!(capture.dropped.load(Ordering::Relaxed), 0);
    let queued_ns = admitted_time.as_nanos() / (cycles * QUEUE_LIMIT as u128);
    for _ in 0..QUEUE_LIMIT {
        record(Metric::RpcReadMicros, 100, Outcome::Ok);
    }
    let began = Instant::now();
    for _ in 0..n {
        record(Metric::RpcReadMicros, 100, Outcome::Ok);
    }
    let full_ns = began.elapsed().as_nanos() / n;
    CAPTURE.write().unwrap().take();
    assert_eq!(capture.dropped.load(Ordering::Relaxed), n as u64);
    eprintln!(
        "capture_disabled_ns={disabled_ns} capture_accepted_ns={queued_ns} capture_full_ns={full_ns}"
    );
    let root = Root::new();
    let now = 120 * DAY_MS;
    let mut db = root.open("1.0.0", "a", now - 4 * DAY_MS);
    let started = Instant::now();
    let mut bytes_at_24_hours = None;
    for hour in 0..72 {
        let at_ms = now - 72 * HOUR_MS + hour * HOUR_MS;
        for _ in 0..8 {
            append(
                &mut db,
                (1..=512).map(|value| {
                    sample(Metric::RpcReadMicros, at_ms + value, value, Outcome::Ok, 1)
                }),
            );
        }
        while db.prune(at_ms + HOUR_MS).unwrap() {}
        if hour == 23 {
            db.connection.execute_batch("CHECKPOINT").unwrap();
            bytes_at_24_hours = Some(super::super::numeric::storage_footprint(&root.0).0);
        }
    }
    let ingestion_ms = started.elapsed().as_millis();
    let report = db.report(now - 1, 0).unwrap();
    let mut query_us = (0..21)
        .map(|_| {
            let started = Instant::now();
            std::hint::black_box(db.report(now - 1, 0).unwrap());
            started.elapsed().as_micros()
        })
        .collect::<Vec<_>>();
    query_us.sort_unstable();
    let row = &report.rows[0];
    assert_eq!(row.samples, 24 * 4096);
    assert_eq!((row.mean, row.p50), (256.5, Some(256.5)));
    assert!((row.p95.unwrap() - 487.0).abs() < 1e-10);
    db.connection.execute_batch("CHECKPOINT").unwrap();
    let (size, allocated) = super::super::numeric::storage_footprint(&root.0);
    assert!(size < 64 * 1024 * 1024 && allocated < 64 * 1024 * 1024);
    assert!(started.elapsed() < Duration::from_secs(120));
    eprintln!(
        "accepted={} retained={} ingest_and_prune_ms={ingestion_ms} query_p50_us={} query_p95_us={} bytes_at_24h={} bytes_at_72h={size} allocated_at_72h={allocated} mean={} p50={} p95={}",
        72 * 4096,
        row.samples,
        query_us[10],
        query_us[19],
        bytes_at_24_hours.unwrap(),
        row.mean,
        row.p50.unwrap(),
        row.p95.unwrap()
    );
}

#[test]
fn harness_evaluation_keeps_legacy_and_live_workload_labels_distinct() {
    let source = include_str!("history.rs");
    let grouping = source.split_once("END AS cohort").unwrap().0;
    assert!(grouping.contains("metric = 'harness_evaluation'"));
    let projection = source
        .split_once("cohort: match (metric, workload, settlement.as_deref()) {")
        .unwrap()
        .1
        .split_once("_ => super::recall::workload_label")
        .unwrap()
        .0;
    for (workload, label) in [
        (1, "native_dry_run"),
        (2, "fixture"),
        (3, "reflection"),
        (4, "skip_capacity"),
        (5, "skip_scope"),
        (6, "skip_evidence"),
        (7, "skip_trial"),
        (8, "abstained"),
        (9, "skip_limit"),
    ] {
        let arm = format!("(Metric::HarnessEvaluation, {workload}, _) => Some(\"{label}\")");
        assert_eq!(projection.matches(&arm).count(), 1, "{workload}: {label}");
    }
    assert_eq!(projection.matches("Metric::HarnessEvaluation").count(), 9);
}

#[test]
fn harness_projection_maps_registered_workloads_without_relabeling_other_metrics() {
    let labels = [
        "native_dry_run",
        "fixture",
        "reflection",
        "skip_capacity",
        "skip_scope",
        "skip_evidence",
        "skip_trial",
        "abstained",
        "skip_limit",
    ];
    for (index, label) in labels.iter().enumerate() {
        let workload = index as u16 + 1;
        let group = history::group(Metric::HarnessEvaluation, workload, None).unwrap();
        assert_eq!(group.cohort, Some(*label), "workload {workload}");
        assert_eq!(group.rpc, None);
        for metric in [Metric::HarnessPrepareMicros, Metric::HarnessGuidanceBytes] {
            assert_eq!(history::group(metric, workload, None).unwrap().cohort, None);
        }
    }
    for workload in [0, 10, u16::MAX] {
        let group = history::group(Metric::HarnessEvaluation, workload, None).unwrap();
        assert_eq!((group.cohort, group.rpc), (None, None));
    }
}

#[test]
fn provider_measurement_v2_preserves_legacy_labels_and_has_an_unknown_group() {
    for (index, route) in [
        "openai_api",
        "codex",
        "anthropic_api",
        "claude_code",
        "gemini_api",
        "antigravity",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(ProviderRoute::label(1 + index as u16 * 4), Some(*route));
        for (group, suffix) in ["neither", "recall", "harness", "both", "unknown"]
            .iter()
            .enumerate()
        {
            let expected = format!("{route}_v2_{suffix}");
            assert_eq!(
                ProviderRoute::label(101 + index as u16 * 5 + group as u16),
                Some(expected.as_str())
            );
        }
    }
    assert_eq!(ProviderRoute::label(131), None);
    assert_eq!(
        recall::workload_label(Metric::RecallContextTokens, 5),
        Some("harness")
    );
    assert_eq!(
        recall::workload_label(Metric::RecallContextTokens, 6),
        Some("notice")
    );
}

#[test]
fn provider_context_cohorts_separate_auth_and_guidance_without_account_labels() {
    let metric = Metric::parse("provider_input_tokens").unwrap();
    assert_eq!(metric.unit(), "tokens");
    let root = Root::new();
    let mut db = root.open("1.0", "", DAY_MS);
    append(
        &mut db,
        [(1, 12), (2, 28), (4, 100), (5, 44), (1, 14)]
            .map(|(cohort, value)| sample(metric, DAY_MS + 1, value, Outcome::Ok, cohort)),
    );
    let report = db.report(DAY_MS + 2, 0).unwrap();
    let groups: Vec<_> = report
        .rows
        .iter()
        .map(|row| (row.cohort, row.samples, row.mean))
        .collect();
    assert_eq!(
        groups,
        [
            (Some("openai_api"), 2, 13.0),
            (Some("openai_api_recall"), 1, 28.0),
            (Some("openai_api_recall_harness"), 1, 100.0),
            (Some("codex"), 1, 44.0),
        ]
    );
}

#[test]
fn stream_performance_commit_phases_have_distinct_histories() {
    let root = Root::new();
    let start = 10 * DAY_MS;
    let mut db = root.open("1.0.0", "test", start);
    for label in [
        "store_commit_receipt_micros",
        "store_dispatch_micros",
        "store_observer_lag_micros",
    ] {
        let metric = Metric::parse(label).unwrap();
        assert_ne!(metric, Metric::StoreWriteMicros);
        assert_eq!(metric.unit(), "microseconds");
        assert_eq!(metric.as_str(), label);
        append(
            &mut db,
            (1..=100).map(|n| sample(metric, start + n, n, Outcome::Ok, 0)),
        );
    }
    let report = db.report(start + 100, 0).unwrap();
    assert_eq!(report.rows.len(), 3);
    for row in report.rows {
        assert_eq!(row.samples, 100);
        assert!((row.p99.unwrap() - 99.01).abs() < 1e-10);
    }
}

thread_local! {
    static PHASES: std::cell::RefCell<Vec<Metric>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn record_phase(metric: Metric) {
    if matches!(
        metric,
        Metric::StoreObserverLagMicros
            | Metric::StoreDispatchMicros
            | Metric::StoreCommitReceiptMicros
    ) {
        PHASES.with_borrow_mut(|phases| {
            if phases.len() == 2 {
                phases.remove(0);
            }
            phases.push(metric);
        });
    }
}

#[test]
fn stream_performance_receipt_sample_precedes_waker_and_observer_runs() {
    use std::{
        pin::Pin,
        task::{Context, Wake, Waker},
    };
    struct Woken(mpsc::Sender<Vec<Metric>>);
    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.send(PHASES.take()).unwrap();
        }
    }
    let store = crate::Store::disposable(
        crate::Options::core(),
        crate::native::catalog(crate::native::DatabaseKind::Core),
        crate::Metadata::new([3; 16], 1),
    )
    .unwrap();
    let (delivered, received) = mpsc::channel();
    let _observation = store.observe_events(move |_| delivered.send(PHASES.take()).is_ok());
    let (release, blocked) = mpsc::channel();
    let mut receipt = store
        .submit(move |tx| {
            blocked.recv_timeout(Duration::from_secs(5)).unwrap();
            crate::session::append(
                tx,
                &crate::session::NewEvent {
                    id: "sample".into(),
                    aggregate_id: "session".into(),
                    created: 1,
                    type_: "test.event.1".into(),
                    data: ycoding_schema::JsonValue::Null,
                },
                None,
            )
        })
        .unwrap();
    let (send, woken) = mpsc::channel();
    let waker = Waker::from(Arc::new(Woken(send)));
    assert!(
        Pin::new(&mut receipt)
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    release.send(()).unwrap();
    assert_eq!(
        woken.recv_timeout(Duration::from_secs(5)).unwrap(),
        [
            Metric::StoreDispatchMicros,
            Metric::StoreCommitReceiptMicros
        ]
    );
    assert_eq!(
        received.recv_timeout(Duration::from_secs(5)).unwrap(),
        [Metric::StoreObserverLagMicros]
    );
    store.shutdown().unwrap();
}

#[test]
fn remediation_metrics_have_expected_names_units_and_classes() {
    let cases = [
        (
            Metric::RetiringWorkers,
            "retiring_workers",
            "count",
            IncidentClass::Resource,
        ),
        (
            Metric::BlockingActiveWorkers,
            "blocking_active_workers",
            "count",
            IncidentClass::Resource,
        ),
        (
            Metric::BlockingQueuedJobs,
            "blocking_queued_jobs",
            "count",
            IncidentClass::Queue,
        ),
        (
            Metric::ReadActiveTasks,
            "read_active_tasks",
            "count",
            IncidentClass::Resource,
        ),
        (
            Metric::ReadQueuedJobs,
            "read_queued_jobs",
            "count",
            IncidentClass::Queue,
        ),
        (
            Metric::MoqCreditExhausted,
            "moq_credit_exhausted",
            "count",
            IncidentClass::Transport,
        ),
        (
            Metric::RemoteReconnectDurationMicros,
            "remote_reconnect_duration_micros",
            "microseconds",
            IncidentClass::Transport,
        ),
        (
            Metric::CancelLatencyMicros,
            "cancel_latency_micros",
            "microseconds",
            IncidentClass::Rpc,
        ),
    ];
    for (metric, name, unit, class) in cases {
        assert_eq!(metric.as_str(), name);
        assert_eq!(metric.unit(), unit);
        assert_eq!(metric.incident_class(), class);
    }
}

#[test]
fn idle_operations_worker_does_not_rewrite_report_without_new_samples() {
    let root = Root::new();
    let lease = Arc::new(std::fs::File::create(root.0.join("lease")).unwrap());
    let worker = Worker::start(
        root.0.clone(),
        lease,
        super::super::STORAGE_BYTES,
        Identity::new("0.1.0", "test").unwrap(),
        Watchdog::start().unwrap(),
    )
    .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let initial = loop {
        if let Some(report) = worker
            .stop
            .capture
            .report
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
        {
            break report;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "initial report did not publish"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let settled_at = initial.generated_at_ms;
    std::thread::sleep(Duration::from_millis(1500));
    let after = worker
        .stop
        .capture
        .report
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
        .unwrap();
    assert_eq!(
        after.generated_at_ms, settled_at,
        "idle worker should not republish reports without incoming samples"
    );
    drop(worker);
}

#[test]
fn rpc_identity_is_distinct_for_both_transports_including_the_upper_v5_range() {
    let mut seen = std::collections::BTreeSet::new();
    for operation in 1..=8192 {
        for remote in [false, true] {
            let rpc = Rpc { operation, remote };
            let key = rpc.encode().unwrap();
            assert!(seen.insert(key));
            assert_eq!(Rpc::decode(key), Some(rpc));
            if operation <= 4096 {
                assert_eq!(u32::from(key), operation + 4096 * u32::from(remote));
            }
        }
    }
    assert_eq!(Rpc::decode(0), None);
    assert_eq!(Rpc::decode(16385), None);
    for operation in [0, 8193, u32::MAX] {
        assert_eq!(
            Rpc {
                operation,
                remote: true
            }
            .encode(),
            None
        );
    }
}
