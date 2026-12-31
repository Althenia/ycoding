#[path = "support/legacy_lessons.rs"]
mod legacy_lessons;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use ycoding_core::{
    generation_activity,
    session::{
        retention::Settings,
        runner::{Clock, WallClock},
        store,
    },
    telemetry, usage_dashboard, usage_view,
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonObject, JsonValue, LosslessString, parse_json,
    usage_dashboard as domain,
};
use ycoding_store::{Metadata, Options, Store, native};

#[path = "report_support/prepared.rs"]
mod prepared_support;
#[path = "report_support/mod.rs"]
mod report_support;

fn feature<'a>(rows: &'a [JsonValue], id: &str) -> &'a JsonObject {
    let mut matching = rows.iter().filter_map(|row| match row {
        JsonValue::Object(row) if row.get(&"id".into()) == Some(&id.encode()) => Some(row),
        _ => None,
    });
    let row = matching.next().unwrap_or_else(|| panic!("missing {id}"));
    assert!(matching.next().is_none(), "duplicate {id}");
    row
}

fn export_dashboard(variable: &str, info: &domain::Info) {
    use std::io::Write;

    let Some(path) = std::env::var_os(variable) else {
        return;
    };
    let json = ycoding_schema::stringify_json(&info.encode());
    assert_eq!(
        &domain::Info::decode(&parse_json(&json).unwrap()).unwrap(),
        info
    );
    fs::File::create_new(&path)
        .unwrap_or_else(|error| panic!("fresh {variable} path required: {error}"))
        .write_all(json.as_bytes())
        .unwrap();
    assert!(
        fs::read_to_string(path).unwrap() == json,
        "{variable} changed"
    );
}

mod harness_dashboard {
    use super::*;
    use ycoding_core::{
        feature_value,
        harness::Ledger,
        session::refinement::{self, Limits, Mode, Stop, Task},
        tools::code_mode::Cancellation,
    };
    use ycoding_schema::{
        feature_value::{Report, Row},
        telemetry::{ConsentInput, NoticeVersion},
    };

    fn no_harness(report: &Report) {
        for row in &report.rows {
            assert!(
                !matches!(
                    row.id.as_str(),
                    Some(
                        "learning.comparison"
                            | "learning.discovery"
                            | "learning.verified"
                            | "service.harness_trial"
                    )
                ),
                "prior Harness evidence escaped its scope or collection period"
            );
        }
    }

    fn features(info: &domain::Info) -> &Report {
        let domain::Info::Ready(data) = info else {
            panic!("prepared dashboard unavailable");
        };
        let report = data
            .features
            .as_ref()
            .expect("prepared dashboard lacks features");
        assert_eq!(report.revision, data.revision);
        assert_eq!(report.as_of, data.as_of);
        assert_eq!(report.collection.as_str(), Some("enabled"));
        report
    }

    fn check_publication(
        create: impl FnOnce(&Storage, &str, &Ledger, &compio::runtime::Runtime) -> Row,
    ) {
        let mut identity = [0; 16];
        SystemRandom::new().fill(&mut identity).unwrap();
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new(identity, 1),
        )
        .unwrap();
        let client = store.client();
        let reports = report_support::start(client.clone());
        let runtime = compio::runtime::Runtime::new().unwrap();
        let consent = telemetry::Service::new(client.clone(), Arc::new(Settings::default));
        let set_consent = |enabled| {
            let state = runtime
                .block_on(consent.set_consent(ConsentInput {
                    enabled,
                    notice_version: NoticeVersion,
                }))
                .unwrap();
            assert_eq!(state.enabled, enabled);
            assert_eq!(consent.consent().unwrap().consent.as_ref(), Some(&state));
            state.decided_at.get()
        };
        assert!(consent.consent().unwrap().consent.is_none());
        let first = set_consent(true);
        let storage = Storage::new();
        let repository = repository_key();
        let directory = harness_directory(&storage, &repository);
        let ledger = Arc::new(Ledger::new(&directory));
        let views = usage_view::Service::new(store::Service::new(client.clone()), None);
        let dashboard = usage_dashboard::Service::new(
            views.clone(),
            generation_activity::Service::new(WallClock.now(), WallClock.nanos()),
            Arc::new(|| (WallClock.now(), WallClock.nanos())),
        );
        let input = domain::Input::decode(&parse_json("{}").unwrap()).unwrap();
        let read = || dashboard.read(domain::Quota::Preparing, &input);
        let publish = || {
            prepared_support::publish(&client, &views);
            let info = read();
            assert_eq!(domain::Info::decode(&info.encode()).unwrap(), info);
            let report = features(&info);
            let published = client.analytics().unwrap().usage_data().unwrap().unwrap();
            assert_eq!(report.revision, published.revision);
            assert_eq!(report.as_of, published.as_of);
            assert_eq!(views.features(&report.revision).as_ref(), Some(report));
            info
        };
        let hidden = |revision: &LosslessString| {
            if let Some(report) = views.features(revision) {
                no_harness(&report);
            }
            match read() {
                domain::Info::Ready(data) => {
                    if let Some(report) = data.features {
                        no_harness(&report);
                    }
                }
                domain::Info::Preparing { .. } => {}
                domain::Info::Error { .. } => panic!("scope change broke dashboard reads"),
            }
        };
        views.track_harness(&storage.0, &ledger);
        let expected = create(&storage, &repository, &ledger, &runtime);
        let check = |info: &domain::Info| {
            let report = features(info);
            let mut rows = report.rows.iter().filter(|row| row.id == expected.id);
            let row = rows.next().unwrap_or_else(|| {
                panic!(
                    "missing {} in prepared dashboard",
                    expected.id.as_str().unwrap()
                )
            });
            assert!(rows.next().is_none());
            assert_eq!(
                row, &expected,
                "dashboard differs from sanitized CLI comparison"
            );
            let serialized = ycoding_schema::stringify_json(&info.encode());
            assert!(!serialized.contains(&repository));
            assert!(!serialized.contains(storage.0.to_str().unwrap()));
            assert_eq!(features(&read()), report, "lost the prepared report");
        };
        let earlier = publish();
        check(&earlier);
        let weak = Arc::downgrade(&ledger);
        drop(ledger);
        assert!(
            weak.upgrade().is_none(),
            "Usage retained the Location ledger"
        );
        hidden(&features(&earlier).revision);
        no_harness(features(&publish()));

        let reopened = Arc::new(Ledger::new(directory));
        views.track_harness(&storage.0, &reopened);
        let current = publish();
        check(&current);
        let restored = features(&current);
        if expected.id.as_str() == Some("learning.discovery") {
            let prior = features(&earlier);
            assert_eq!(prior.revision, restored.revision);
            assert!(prior.as_of < restored.as_of);
            assert_eq!(prior.rows, restored.rows);
            assert!(
                prior
                    .rows
                    .iter()
                    .any(|row| row.id.as_str() == Some("service.harness"))
            );
            export_dashboard("YCODING_TEST_EARLIER_DASHBOARD", &earlier);
            export_dashboard("YCODING_TEST_USAGE_DASHBOARD", &current);
        }
        set_consent(false);
        hidden(&restored.revision);
        let resumed = set_consent(true);
        assert!(resumed > first);
        hidden(&restored.revision);
        no_harness(features(&publish()));
        drop((reopened, dashboard, views, consent, reports));
        store.shutdown().unwrap();
    }

    #[test]
    fn pending_assignment_matches_cli_until_scope_or_consent_ends() {
        check_publication(|storage, repository, ledger, runtime| {
            let row = runtime.block_on(assign_manifest(storage, repository, ledger));
            let comparison = ledger.status().unwrap().comparison;
            assert_eq!(comparison.eligible, 1);
            assert_eq!(comparison.offered.pending + comparison.withheld.pending, 1);
            assert_eq!(row.id.as_str(), Some("learning.comparison"));
            assert_eq!(row.eligible.unwrap().get(), 1);
            assert_eq!(
                row.reason.as_ref().unwrap().as_str(),
                Some("incomplete_follow_up")
            );
            assert_eq!(
                feature_value::lesson_comparison(&comparison).as_ref(),
                Some(&row)
            );
            row
        });
    }

    #[test]
    fn local_source_discovery_reaches_usage_and_respects_withdrawal_without_attributing_a_gain() {
        check_publication(|storage, repository, _, _| {
            let task = Task::prepare(checkout(), Path::new("apps/core/Cargo.toml")).unwrap();
            assert_eq!(task.repository(), repository);
            let summary = refinement::discover(
                &task,
                &storage.0,
                [
                    "docs/okf/harness.md",
                    "docs/okf/product-direction.md",
                    "docs/okf/provider-usage.md",
                ],
                Limits {
                    mode: Mode::Adaptive,
                    max_attempts: 12,
                    ..Default::default()
                },
                &Cancellation::default(),
            )
            .unwrap();
            let cycle = summary.active().unwrap();
            assert!(!summary.improvement_established);
            assert!(cycle.baseline.verified && cycle.incumbent.evaluation.verified);
            let row =
                feature_value::discovery_comparison(cycle).expect("registered discovery receipt");
            assert_eq!(row.id.as_str(), Some("learning.discovery"));
            assert_eq!(row.status.as_str(), Some("insufficient_evidence"));
            assert_eq!(row.observations.unwrap().get(), 7);
            assert_eq!(row.verified, row.observations);
            assert_eq!(row.failed.unwrap().get(), 0);
            assert!(row.effect.is_none() && row.known_cost.is_none() && row.arms.is_none());
            let receipt = row.receipt.as_str().unwrap();
            assert!(receipt.contains(&format!(
                "Transfer {} → {} calls",
                cycle.transfer_control.calls, cycle.incumbent.transfer.calls
            )));
            assert!(receipt.contains("No live change."));
            row
        });

        let mut identity = [0; 16];
        SystemRandom::new().fill(&mut identity).unwrap();
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new(identity, 1),
        )
        .unwrap();
        let client = store.client();
        let reports = report_support::start(client.clone());
        let consent = telemetry::Service::new(client.clone(), Arc::new(Settings::default));
        let enabled = compio::runtime::Runtime::new()
            .unwrap()
            .block_on(consent.set_consent(ConsentInput {
                enabled: true,
                notice_version: NoticeVersion,
            }))
            .unwrap();
        assert!(enabled.enabled);
        let storage = Storage::new();
        let task = Task::prepare(checkout(), Path::new("apps/core/Cargo.toml")).unwrap();
        let repository = task.repository();
        let ledger = Arc::new(Ledger::new(harness_directory(&storage, repository)));
        let views = usage_view::Service::new(store::Service::new(client.clone()), None);
        views.track_harness(&storage.0, &ledger);
        let dashboard = usage_dashboard::Service::new(
            views.clone(),
            generation_activity::Service::new(WallClock.now(), WallClock.nanos()),
            Arc::new(|| (WallClock.now(), WallClock.nanos())),
        );
        let input = domain::Input::decode(&parse_json("{}").unwrap()).unwrap();
        let limits = Limits {
            mode: Mode::Adaptive,
            max_attempts: 12,
            ..Limits::default()
        };
        let lineage = || refinement::lineage(&storage.0, repository).unwrap().json();
        let original = lineage();
        let [(first, earlier), (second, later)] = [
            [
                "docs/okf/harness.md",
                "docs/okf/product-direction.md",
                "docs/okf/provider-usage.md",
            ],
            [
                "docs/okf/meeting-intelligence.md",
                "docs/okf/repository-resources.md",
                "docs/okf/repository-preference.md",
            ],
        ]
        .map(|cases| {
            let summary =
                refinement::discover(&task, &storage.0, cases, limits, &Cancellation::default())
                    .unwrap();
            let durable = refinement::learning(&storage.0, repository).unwrap();
            assert_eq!(durable.json(), summary.json());
            assert!(!durable.improvement_established);
            assert_eq!(lineage(), original);
            assert!(
                refinement::load_prior(&storage.0, &task, limits)
                    .unwrap()
                    .is_none()
            );
            prepared_support::publish(&client, &views);
            let info = dashboard.read(domain::Quota::Preparing, &input);
            assert_eq!(domain::Info::decode(&info.encode()).unwrap(), info);
            let report = features(&info);
            assert_eq!(views.features(&report.revision).as_ref(), Some(report));
            (durable, info)
        });
        drop((dashboard, views, ledger, consent, reports));
        store.shutdown().unwrap();

        assert_ne!(features(&earlier).revision, features(&later).revision);
        assert_eq!(first.cycles.len(), 1);
        assert_eq!(second.cycles.len(), 2);
        let initial = first.active().unwrap();
        let next = second.active().unwrap();
        assert_eq!(
            serde_json::to_value(initial).unwrap(),
            serde_json::to_value(&second.cycles[0]).unwrap()
        );
        assert_eq!(next.parent.as_ref(), Some(&initial.revision));
        assert_eq!(next.choice, initial.next);
        assert_eq!(next.incumbent.policy, initial.retained_policy);
        assert!(initial.challenger.is_none());
        let rival = next.challenger.as_ref().unwrap();
        assert_ne!(rival.policy, next.incumbent.policy);
        assert_ne!(rival.proposal, next.incumbent.proposal);
        let charges = refinement::results(&storage.0, repository).unwrap();
        assert_eq!(charges.len(), 2);
        let mut missing = Vec::new();
        for (cycle, info, slots) in [(initial, earlier, 7), (next, later, 11)] {
            let charge = charges.iter().find(|row| row.id == cycle.attempt).unwrap();
            assert!(charge.finished_ms.is_some() && charge.stop.is_none());
            assert_eq!(charge.limits, task.limits(limits).unwrap());
            assert_eq!((cycle.probes, cycle.limit), (slots, limits.max_attempts));
            assert_eq!(charge.source_checks, Some(slots));
            assert!(charge.discovery.is_some() && charge.probes.is_empty());
            assert_eq!(
                (
                    charge.attempts,
                    charge.in_flight,
                    charge.tokens,
                    charge.cost_microusd
                ),
                (0, 0, Some(0), Some(0))
            );
            assert_eq!(
                (
                    cycle.provider_calls,
                    cycle.added_tokens,
                    cycle.provider_spend_microusd
                ),
                (0, 0, 0)
            );
            assert!(charge.incumbent_retained && charge.canary_revision.is_none());
            assert_eq!(cycle.retained_policy, cycle.incumbent.policy);

            let mut rows = features(&info)
                .rows
                .iter()
                .filter(|row| row.id.as_str() == Some("learning.discovery"));
            let row = rows.next().expect("prepared discovery receipt");
            assert!(rows.next().is_none());
            assert_eq!(
                Some(row),
                feature_value::discovery_comparison(cycle).as_ref()
            );
            assert_eq!(row.observations.unwrap().get(), i64::from(slots));
            assert_eq!(row.attempted, row.observations);
            assert_eq!(row.verified, row.observations);
            assert_eq!(row.failed.unwrap().get(), 0);
            assert_eq!(row.status.as_str(), Some("insufficient_evidence"));
            assert!(
                row.effect.is_none()
                    && row.known_cost.is_none()
                    && row.cost_per_verified.is_none()
                    && row.arms.is_none()
            );
            let receipt = row.receipt.as_str().unwrap();
            let mut expected = vec![
                format!(
                    "Transfer {} → {} calls; validation {} → {}",
                    cycle.transfer_control.calls,
                    cycle.incumbent.transfer.calls,
                    cycle.evaluation_control.calls,
                    cycle.incumbent.evaluation.calls
                ),
                format!("Independent verifier {} μs", cycle.verifier_micros),
                format!("Whole cycle {} μs", cycle.elapsed_micros),
                "Model 0 calls, 0 added tokens, 0 μUSD".to_owned(),
                format!(
                    "Retained {:?}; next {:?}",
                    cycle.retained_policy, cycle.next
                ),
                "Isolated Git only. No live change.".to_owned(),
            ];
            let transfer = &cycle.transfer_control;
            let evaluation = &cycle.evaluation_control;
            let mut measurements = vec![&cycle.baseline, transfer, evaluation];
            for run in std::iter::once(&cycle.incumbent).chain(&cycle.challenger) {
                measurements.extend([&run.probe, &run.composed, &run.transfer, &run.evaluation]);
                let calls = (transfer.calls + evaluation.calls) as i64
                    - (run.transfer.calls + run.evaluation.calls) as i64;
                let bytes = (transfer.bytes + evaluation.bytes) as i64
                    - (run.transfer.bytes + run.evaluation.bytes) as i64;
                let micros = (transfer.micros + evaluation.micros) as i64
                    - (run.transfer.micros + run.evaluation.micros) as i64;
                assert_eq!(
                    run.later_net_calls,
                    calls - (run.probe.calls + run.composed.calls) as i64
                );
                assert_eq!(
                    run.later_net_micros,
                    micros - (run.probe.micros + run.composed.micros) as i64
                );
                expected.push(format!(
                    "Control minus {:?} on later checks: {calls} calls, {bytes} bytes, {micros} μs",
                    run.policy
                ));
            }
            assert_eq!(measurements.len(), slots as usize);
            assert!(measurements.iter().all(|m| m.verified
                && m.missed == 0
                && m.stale == 0
                && m.calls > 0
                && m.bytes > 0
                && m.micros > 0));
            let calls = measurements.iter().map(|m| m.calls).sum::<usize>();
            let bytes = measurements.iter().map(|m| m.bytes).sum::<usize>();
            let micros = measurements.iter().map(|m| m.micros).sum::<u64>();
            assert!(cycle.verifier_micros > 0);
            assert!(cycle.elapsed_micros >= micros + cycle.verifier_micros);
            assert!(cycle.elapsed_micros <= charge.limits.max_latency_ms * 1000);
            expected.push(format!(
                "Experiment {calls} calls, {bytes} bytes, {micros} μs across {slots}/12 checks"
            ));
            expected.push(format!(
                "Net {} calls, {} μs after probes and composition",
                cycle.incumbent.later_net_calls, cycle.incumbent.later_net_micros
            ));
            missing.extend(expected.into_iter().filter(|item| !receipt.contains(item)));
        }
        assert!(
            missing.is_empty(),
            "missing measured discovery evidence: {missing:?}"
        );
    }

    #[test]
    fn latest_cancelled_trial_matches_cli_until_scope_or_consent_ends() {
        check_publication(|storage, repository, _, _| {
            let task = Task::prepare(checkout(), Path::new("apps/client/Cargo.toml")).unwrap();
            assert_eq!(task.repository(), repository);
            let earlier = task
                .reserve(
                    &storage.0,
                    Limits {
                        mode: Mode::Sequential,
                        ..Limits::default()
                    },
                    &Cancellation::default(),
                )
                .unwrap();
            let old_id = earlier.id().to_owned();
            drop(earlier);
            let id = cancel_reservation(storage, &task);
            let results = refinement::results(&storage.0, repository).unwrap();
            let [latest, previous] = results.as_slice() else {
                panic!("expected two real reservations")
            };
            assert_eq!(previous.id, old_id);
            assert_eq!(previous.stop, Some(Stop::Interrupted));
            assert_eq!(latest.id, id);
            assert_eq!(latest.stop, Some(Stop::Cancelled));
            assert_eq!(latest.attempts, 0);
            let row = feature_value::trial_comparison(latest).unwrap();
            assert_eq!(row.id.as_str(), Some("service.harness_trial"));
            assert_eq!(row.reason.as_ref().unwrap().as_str(), Some("cancelled"));
            assert_eq!(row.physical.unwrap().get(), 0);
            assert_eq!(row.cancelled.unwrap().get(), 1);
            assert_eq!(row.pending.unwrap().get(), 0);
            assert_eq!(row.observations.unwrap().get(), 0);
            assert!(row.known_cost.is_none() && row.verified.is_none() && row.effect.is_none());
            let serialized = ycoding_schema::stringify_json(&row.encode());
            for private in [task.id(), task.held_out_id(), task.revision(), &id, &old_id] {
                assert!(!serialized.contains(private));
            }
            row
        });
    }
}

#[test]
fn empty_publication_distinguishes_undecided_collection_from_no_observations() {
    let mut identity = [0; 16];
    SystemRandom::new().fill(&mut identity).unwrap();
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new(identity, 1),
    )
    .unwrap();
    let client = store.client();
    let reports = report_support::start(client.clone());
    let consent = telemetry::Service::new(client.clone(), Arc::new(Settings::default));
    assert!(consent.consent().unwrap().consent.is_none());
    let views = usage_view::Service::new(store::Service::new(client.clone()), None);
    let service = usage_dashboard::Service::new(
        views.clone(),
        generation_activity::Service::new(WallClock.now(), WallClock.nanos()),
        Arc::new(|| (WallClock.now(), WallClock.nanos())),
    );
    let input = domain::Input::decode(&parse_json("{}").unwrap()).unwrap();
    let read = || service.read(domain::Quota::Preparing, &input);
    assert!(matches!(read(), domain::Info::Preparing { .. }));
    prepared_support::publish(&client, &views);
    let position = client.projection_position();
    let ready = read();
    let domain::Info::Ready(data) = &ready else {
        panic!("empty Usage publication did not become ready");
    };
    let initial = client.analytics().unwrap().usage_data().unwrap().unwrap();
    assert_eq!(data.revision, initial.revision);
    assert_eq!(data.as_of, initial.as_of);
    assert_eq!(data.summary.logical.get(), 0);
    let JsonValue::Object(fields) = ready.encode() else {
        panic!("missing Usage dashboard");
    };
    let Some(JsonValue::Object(report)) = fields.get(&"features".into()) else {
        panic!("missing prepared feature evidence for an empty store");
    };
    let get = |key: &str| report.get(&LosslessString::from(key)).unwrap();
    assert_eq!(get("revision"), &data.revision.encode());
    assert_eq!(get("asOf"), &data.as_of.encode());
    assert_eq!(get("scope"), &"backend".encode());
    assert_eq!(get("status"), &"no_observations".encode());
    assert_eq!(get("collection"), &"undecided".encode());
    assert_eq!(get("legacy"), &JsonValue::Number(0.0));
    assert_eq!(get("unknown"), &JsonValue::Number(0.0));
    let JsonValue::Array(rows) = get("rows") else {
        panic!("missing prepared feature rows");
    };
    for id in ["service.provider", "service.harness", "service.recall"] {
        let row = feature(rows, id);
        assert_eq!(row.get(&"status".into()), Some(&"no_observations".encode()));
        assert_eq!(
            row.get(&"observations".into()),
            Some(&JsonValue::Number(0.0))
        );
        for key in [
            "verified",
            "knownCost",
            "costPerVerified",
            "effect",
            "arms",
            "trend",
            "p95Ms",
        ] {
            assert!(row.get(&key.into()).is_none(), "empty {id} invented {key}");
        }
    }
    let telemetry = feature(rows, "analytics.telemetry");
    assert_eq!(telemetry.get(&"status".into()), Some(&"disabled".encode()));
    assert!(telemetry.get(&"observations".into()).is_none());
    assert_eq!(domain::Info::decode(&ready.encode()).unwrap(), ready);
    let report = data.features.as_ref().unwrap();
    assert!(report.rows.iter().all(|row| row.tokens.is_none()
        && row.cache_read_tokens.is_none()
        && row.cache_write_tokens.is_none()));
    assert_eq!(&views.features(&data.revision).unwrap(), report);
    assert!(views.features(&LosslessString::default()).is_none());
    assert!(report.rows.len() <= ycoding_schema::feature_value::MAX_ROWS);
    for row in &report.rows {
        let line = include_str!("../../../specs/feature-inventory-runtime.tsv")
            .lines()
            .find(|line| line.split('\t').next() == row.id.as_str())
            .unwrap();
        let mut fields = line.split('\t').skip(1);
        assert_eq!(fields.next(), row.label.as_str());
        assert_eq!(
            fields.next().unwrap().parse::<i64>().unwrap(),
            row.version.get()
        );
        assert_eq!(fields.next(), row.coverage.as_str());
    }
    let mut duplicate = report.clone();
    duplicate.rows.push(report.rows[0].clone());
    assert!(ycoding_schema::feature_value::Report::decode(&duplicate.encode()).is_err());
    let mut too_long = report.clone();
    too_long.rows[0].receipt = "x"
        .repeat(ycoding_schema::feature_value::MAX_RECEIPT + 1)
        .into();
    assert!(ycoding_schema::feature_value::Report::decode(&too_long.encode()).is_err());
    let mut stale = ready.clone();
    let domain::Info::Ready(snapshot) = &mut stale else {
        unreachable!()
    };
    snapshot.revision = LosslessString::default();
    assert!(domain::Info::decode(&stale.encode()).is_err());
    let mut damaged = fields.clone();
    let Some(JsonValue::Object(evidence)) = damaged.get_mut(&"features".into()) else {
        panic!("missing evidence")
    };
    evidence.remove(&"revision".into());
    assert!(domain::Info::decode(&JsonValue::Object(damaged)).is_err());
    for _ in 0..3 {
        let JsonValue::Object(next) = read().encode() else {
            panic!("unavailable after read")
        };
        assert_eq!(next.get(&"features".into()), fields.get(&"features".into()));
    }
    assert_eq!(client.projection_position(), position);
    assert!(consent.consent().unwrap().consent.is_none());
    assert!(!client.analytics().unwrap().presentations_pending().unwrap());

    views.invalidate();
    prepared_support::publish(&client, &views);
    let published = client.analytics().unwrap().usage_data().unwrap().unwrap();
    assert_eq!(published.revision, data.revision);
    assert!(published.as_of > data.as_of);
    let mut crossed = data.clone();
    crossed.features = views.features(&published.revision);
    assert_eq!(crossed.features.as_ref().unwrap().as_of, published.as_of);
    assert!(
        domain::Info::decode(&domain::Info::Ready(crossed).encode()).is_err(),
        "a newer feature publication must not pass on matching revision alone"
    );
    let current = read();
    assert_eq!(domain::Info::decode(&current.encode()).unwrap(), current);
    let domain::Info::Ready(mut next) = current else {
        panic!("unchanged accounting must be republished");
    };
    assert_eq!(data.revision, next.revision);
    assert!(data.as_of < next.as_of);
    assert_eq!(next.as_of, published.as_of);
    assert_eq!(next.features.as_ref().unwrap().as_of, next.as_of);
    next.features = data.features.clone();
    assert!(
        domain::Info::decode(&domain::Info::Ready(next).encode()).is_err(),
        "an older feature publication must not pass on matching revision alone"
    );
    drop((service, views, reports));
    store.shutdown().unwrap();
    export_dashboard("YCODING_TEST_EMPTY_DASHBOARD", &ready);
}

#[test]
fn stale_feature_owner_rebuilds_after_an_equal_revision_is_republished() {
    let mut identity = [0; 16];
    SystemRandom::new().fill(&mut identity).unwrap();
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new(identity, 1),
    )
    .unwrap();
    let client = store.client();
    let reports = report_support::start(client.clone());
    let views = usage_view::Service::new(store::Service::new(client.clone()), None);
    let other = usage_view::Service::new(store::Service::new(client.clone()), None);
    let dashboard = usage_dashboard::Service::new(
        views.clone(),
        generation_activity::Service::new(WallClock.now(), WallClock.nanos()),
        Arc::new(|| (WallClock.now(), WallClock.nanos())),
    );
    let query = domain::Input::decode(&parse_json("{}").unwrap()).unwrap();
    let read = || {
        let domain::Info::Ready(data) = dashboard.read(domain::Quota::Preparing, &query) else {
            panic!("accounting must stay readable")
        };
        data
    };
    prepared_support::publish(&client, &views);
    let first = read();
    assert_eq!(first.features.as_ref().unwrap().as_of, first.as_of);
    prepared_support::publish(&client, &other);
    let crossed = read();
    assert_eq!(first.revision, crossed.revision);
    assert!(first.as_of < crossed.as_of);
    assert!(
        crossed.features.is_none(),
        "must not serve the stale report"
    );
    prepared_support::publish(&client, &views);
    let recovered = read();
    let report = recovered
        .features
        .expect("a skipped feature publication must recover");
    assert_eq!(report.as_of, recovered.as_of);
    assert_eq!(report.revision, recovered.revision);
    assert_eq!(report.rows, first.features.unwrap().rows);
    prepared_support::publish(&client, &views);
    assert_eq!(
        read().features,
        Some(report),
        "an idle wake must reuse the report"
    );
    drop((dashboard, other, views, reports));
    store.shutdown().unwrap();
}

struct Storage(PathBuf);

impl Storage {
    fn new() -> Self {
        let root = std::env::temp_dir().join(owner().as_lossless().as_str().unwrap());
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn owner() -> ycoding_schema::session::Id {
    let mut bytes = [0; 14];
    SystemRandom::new().fill(&mut bytes).unwrap();
    ycoding_schema::session::Id::create(&mut Default::default(), WallClock.now() as f64, bytes)
        .unwrap()
}

fn checkout() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

fn cancel_reservation(storage: &Storage, task: &ycoding_core::session::refinement::Task) -> String {
    use ycoding_core::{
        session::refinement::{self, Limits, Mode},
        tools::code_mode::Cancellation,
    };
    let ticket = task
        .reserve(
            &storage.0,
            Limits {
                mode: Mode::Sequential,
                ..Limits::default()
            },
            &Cancellation::default(),
        )
        .unwrap();
    let id = ticket.id().to_owned();
    assert!(refinement::cancel(&storage.0, &id).unwrap());
    drop(ticket);
    id
}

#[test]
fn cancelled_real_reservation_has_no_probe_outcome_or_inferred_charge() {
    use ycoding_core::{
        feature_value,
        session::refinement::{self, Task},
    };
    let task = Task::prepare(checkout(), Path::new("apps/client/Cargo.toml")).unwrap();
    let storage = Storage::new();
    let id = cancel_reservation(&storage, &task);
    let rows = refinement::results(&storage.0, task.repository()).unwrap();
    assert_eq!(rows.len(), 1);
    let row = feature_value::trial_comparison(&rows[0]).unwrap();
    assert_eq!(row.reason.as_ref().unwrap().as_str(), Some("cancelled"));
    assert_eq!(row.cancelled.unwrap().get(), 1);
    assert_eq!(row.observations.unwrap().get(), 0);
    assert_eq!(row.physical.unwrap().get(), 0);
    assert!(row.arms.is_none() && row.effect.is_none() && row.verified.is_none());
    assert!(row.known_cost.is_none() && row.cost_per_verified.is_none());
    let text = ycoding_schema::stringify_json(&row.encode());
    for private in [
        task.repository(),
        &id,
        task.id(),
        task.held_out_id(),
        task.revision(),
    ] {
        assert!(!text.contains(private));
    }
    assert_eq!(
        ycoding_schema::feature_value::Row::decode(&row.encode()).unwrap(),
        row
    );
}

fn repository_key() -> String {
    use ycoding_core::platform::{git, worktree};
    let git = git::Service::new(1024 * 1024)
        .discover(checkout())
        .unwrap()
        .unwrap();
    worktree::repository_key(&git, "harness", checkout()).unwrap()
}

fn harness_directory(storage: &Storage, repository: &str) -> PathBuf {
    storage
        .0
        .join("repositories")
        .join(repository)
        .join("harness")
}

#[compio::test]
async fn reopened_lesson_assignment_does_not_claim_delivery_or_verified_success() {
    let storage = Storage::new();
    let repository = repository_key();
    let ledger = ycoding_core::harness::Ledger::new(harness_directory(&storage, &repository));
    assign_manifest(&storage, &repository, &ledger).await;
}

async fn assign_manifest(
    storage: &Storage,
    repository: &str,
    ledger: &ycoding_core::harness::Ledger,
) -> ycoding_schema::feature_value::Row {
    use ycoding_core::{
        feature_value,
        harness::{Draft, Ledger},
        resources::recall::event::{
            Delivery, Event, Failure, Kind, LessonScope, Lessons, NormalizedError,
        },
        tools::builtin::read_filesystem::{Page, read},
    };
    let directory = harness_directory(storage, repository);
    assert!(feature_value::lesson_comparison(&ledger.comparison().unwrap()).is_none());
    let path = "apps/schema/Cargo.toml";
    let manifest = checkout().join(path);
    let offset = fs::read_to_string(&manifest).unwrap().lines().count() + 1;
    let page = |offset| {
        read(
            &manifest,
            path,
            Page {
                offset: Some(offset),
                limit: Some(1),
            },
        )
    };
    let text = page(offset).unwrap_err().to_string();
    let error = NormalizedError::of(&text).unwrap();
    assert!(ycoding_schema::stringify_json(&page(1).unwrap()).contains("[package]"));
    let source = owner();
    let draft = Draft {
        cue: "Read exceeds the end of a package manifest".into(),
        lesson: "Start at line 1 to read the package header.".into(),
        tool: Some("read".into()),
        error: Some(error.clone()),
        path: Some(path.into()),
    };
    ledger
        .record(source.as_lossless().as_str().unwrap(), &draft)
        .unwrap();
    legacy_lessons::previously_active(&directory);
    let family = owner();
    let repeated = page(offset).unwrap_err().to_string();
    assert_eq!(text, repeated);
    let event = Event {
        session: family.clone(),
        agent: ycoding_core::resources::agent::DEFAULT_ID.into(),
        call: owner().as_lossless().to_utf8().unwrap(),
        tool: "read".into(),
        kind: Kind::ToolFailure,
        paths: vec![path.into()],
        failure: Some(Failure {
            text: repeated,
            error,
        }),
    };
    let scope = LessonScope {
        repository,
        family: &family,
        session: &family,
    };
    let choices = ledger.eligible(scope, &event).await;
    let [lesson] = choices.as_slice() else {
        panic!("expected a single real manifest lesson")
    };
    let selection = [Delivery {
        id: lesson.id.clone(),
        revision: lesson.revision.clone(),
        reason: lesson.matches(&event).unwrap().reason,
        withheld: false,
    }];
    let assigned = ledger.assign(scope, &event, &selection).await;
    let [trial] = assigned.as_slice() else {
        panic!("missing assignment")
    };
    let reopened = Ledger::new(directory);
    assert_eq!(reopened.assign(scope, &event, &selection).await, assigned);
    let row = feature_value::lesson_comparison(&reopened.comparison().unwrap()).unwrap();
    assert_eq!(row.status.as_str(), Some("partial"));
    assert_eq!(row.observations.unwrap().get(), 1);
    assert_eq!(row.assigned.unwrap().get(), 1);
    assert_eq!(row.pending.unwrap().get(), 1);
    assert_eq!(row.attempted.unwrap().get(), 0);
    assert_eq!(row.exposed.unwrap().get(), 0);
    assert!(row.verified.is_none() && row.effect.is_none() && row.cost_per_verified.is_none());
    let arms = row.arms.as_ref().unwrap();
    assert_eq!(arms.len(), 2);
    let actual = if trial.withheld {
        "withheld"
    } else {
        "offered"
    };
    for arm in arms {
        assert_eq!(
            arm.observations.get(),
            i64::from(arm.name.as_str() == Some(actual))
        );
        assert_eq!(arm.confirmed.unwrap().get(), 0);
        assert_eq!(arm.exposed.get(), 0);
        assert!(arm.verified.is_none());
    }
    let encoded = ycoding_schema::stringify_json(&row.encode());
    for private in [
        path,
        &draft.lesson,
        &draft.cue,
        &text,
        repository,
        &trial.trial,
        family.as_lossless().as_str().unwrap(),
    ] {
        assert!(!encoded.contains(private));
    }
    assert_eq!(
        ycoding_schema::feature_value::Row::decode(&row.encode()).unwrap(),
        row
    );
    row
}

#[test]
fn withdrawing_a_queued_input_refreshes_admission_without_execution() {
    use ycoding_core::{
        platform::{git, project_identity},
        session::pending::{Control, Request},
    };
    use ycoding_schema::{
        ObjectEncoder, event, location, schema::AbsolutePath, session, session_delivery::Delivery,
        session_message, session_pending,
    };
    use ycoding_store::{project::Project, session::NewEvent};

    let storage = Storage::new();
    let project = project_identity::resolve(&git::Service::new(1024 * 1024), &storage.0).unwrap();
    let location = location::Ref {
        directory: AbsolutePath::new(storage.0.to_str().unwrap()).unwrap(),
        workspace_id: None,
    };
    let mut identity = [0; 16];
    SystemRandom::new().fill(&mut identity).unwrap();
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new(identity, 1),
    )
    .unwrap();
    let client = store.client();
    let reports = report_support::start(client.clone());
    let sessions = store::Service::new(client.clone());
    let runtime = compio::runtime::Runtime::new().unwrap();
    let id = owner();
    let event_id = || {
        let mut bytes = [0; 14];
        SystemRandom::new().fill(&mut bytes).unwrap();
        event::Id::create(&mut Default::default(), WallClock.now() as f64, bytes).unwrap()
    };
    let now = WallClock.now();
    runtime
        .block_on(sessions.record_project(
            Project {
                id: project.id.as_str().into(),
                worktree: project.directory.to_str().unwrap().into(),
                vcs: project.vcs.map(|vcs| vcs.kind.as_str().into()),
                name: None,
                icon_url: None,
                icon_url_override: None,
                icon_color: None,
                time_created: now,
                time_updated: now,
                time_initialized: None,
                sandboxes: Vec::new(),
                commands: None,
            },
            Some(location.directory.as_lossless().clone()),
        ))
        .unwrap();
    let created = runtime
        .block_on(
            sessions.create(NewEvent {
                id: event_id().into_lossless(),
                aggregate_id: id.as_lossless().clone(),
                type_: "session.created.2".into(),
                created: now,
                data: ObjectEncoder::new()
                    .field("sessionID", &id)
                    .field("projectID", project.id.as_str())
                    .field("location", &location)
                    .field("scope", &session::Scope::Bound)
                    .field("title", "Queued input withdrawal")
                    .field("created", &(now as f64))
                    .finish(),
            }),
        )
        .unwrap();
    assert_eq!(created.id, id);
    assert!(sessions.pending_list(&id).unwrap().is_empty());
    let event_id = event_id();
    let input_id = session_message::Id::from_event(&event_id);
    let text = "Withdraw this queued input before any Step starts.";
    let admitted = runtime
        .block_on(sessions.admit_input(Request {
            id: input_id.clone(),
            session_id: id.clone(),
            event_id,
            created: WallClock.now(),
            input: session_pending::Message::User(session_pending::UserMessage {
                delivery: Delivery::Queue,
                data: session_pending::UserData {
                    text: text.into(),
                    files: None,
                    agents: None,
                    metadata: None,
                },
            }),
        }))
        .unwrap();
    assert!(admitted.fresh);
    let receipt = sessions.admission(&id, &input_id, "user").unwrap().unwrap();
    assert_eq!(&receipt.id, input_id.as_lossless());
    assert_eq!(receipt.delivery.as_ref().unwrap().as_str(), Some("queue"));
    assert_eq!(receipt.admitted_seq, admitted.pending.admitted_seq);
    assert_eq!(sessions.pending_list(&id).unwrap(), [admitted.pending]);
    assert!(sessions.message(&input_id).unwrap().is_none());

    let views = usage_view::Service::new(sessions.clone(), None);
    let dashboard = usage_dashboard::Service::new(
        views.clone(),
        generation_activity::Service::new(now, WallClock.nanos()),
        Arc::new(|| (WallClock.now(), WallClock.nanos())),
    );
    let query = domain::Input::decode(&parse_json("{}").unwrap()).unwrap();
    let read = || {
        let info = dashboard.read(domain::Quota::Preparing, &query);
        assert_eq!(domain::Info::decode(&info.encode()).unwrap(), info);
        let domain::Info::Ready(data) = info else {
            panic!("missing prepared Usage dashboard")
        };
        assert_eq!(data.summary.logical.get(), 0);
        assert_eq!(data.summary.physical.get(), 0);
        let report = data.features.expect("missing admission publication");
        assert_eq!(report.revision, data.revision);
        assert_eq!(report.as_of, data.as_of);
        assert_eq!(views.features(&data.revision).as_ref(), Some(&report));
        let serialized = ycoding_schema::stringify_json(&report.encode());
        for private in [
            text,
            id.as_lossless().as_str().unwrap(),
            input_id.as_lossless().as_str().unwrap(),
            storage.0.to_str().unwrap(),
        ] {
            assert!(
                !serialized.contains(private),
                "admission data leaked into Usage"
            );
        }
        report
    };
    let check = |report: &ycoding_schema::feature_value::Report, pending, unknown| {
        let mut rows = report
            .rows
            .iter()
            .filter(|row| row.id.as_str() == Some("run.admission"));
        let row = rows.next().expect("missing run.admission");
        assert!(rows.next().is_none(), "duplicate run.admission");
        assert_eq!(row.observations.unwrap().get(), 1);
        assert_eq!(
            row.pending.unwrap().get(),
            pending,
            "Usage disagrees with pending.list"
        );
        assert_eq!(row.verified.unwrap().get(), 0);
        assert_eq!(row.unknown.unwrap().get(), unknown);
        assert!(row.cost_per_verified.is_none());
        row.status.clone()
    };
    prepared_support::publish(&client, &views);
    let queued = read();
    assert_eq!(check(&queued, 1, 0).as_str(), Some("measured"));
    assert!(
        runtime
            .block_on(sessions.control_pending(&id, &input_id, Control::Remove, WallClock.now()))
            .unwrap()
    );
    assert!(sessions.pending_list(&id).unwrap().is_empty());
    assert!(sessions.pending(&input_id).unwrap().is_none());
    assert!(sessions.message(&input_id).unwrap().is_none());
    assert_eq!(
        sessions.admission(&id, &input_id, "user").unwrap().as_ref(),
        Some(&receipt)
    );
    prepared_support::publish(&client, &views);
    let withdrawn = read();
    assert_eq!(check(&withdrawn, 0, 1).as_str(), Some("partial"));
    assert!(withdrawn.as_of > queued.as_of);
    let position = client.projection_position();
    for _ in 0..3 {
        assert_eq!(read(), withdrawn);
    }
    assert_eq!(client.projection_position(), position);
    assert!(!client.analytics().unwrap().presentations_pending().unwrap());
    assert!(sessions.pending_list(&id).unwrap().is_empty());
    assert!(sessions.message(&input_id).unwrap().is_none());
    drop((dashboard, views, sessions, reports));
    store.shutdown().unwrap();
}
