use std::{
    future::Future,
    ops::Bound,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicI64, AtomicUsize, Ordering},
        mpsc,
    },
    task::{Context, Waker},
    time::Duration,
};
use ycoding_core::{
    session::retention::Settings,
    telemetry::{Error, MAX_ROWS, Service},
    ycoding_schema::{DomainDecode, DomainEncode, parse_json, telemetry},
    ycoding_store::{
        Catalog, Metadata, Options, Receipt, Store, TableDeclaration, TableSpec, analytics,
        resources, session::Document, usage_cells,
    },
};

const RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const DAY: i64 = 24 * 60 * 60 * 1000;

const CATALOG: Catalog = Catalog::new(
    1,
    &[
        TableDeclaration::of::<resources::ConsentTable>(),
        TableDeclaration::of::<resources::KvTable>(),
        TableDeclaration::of::<resources::LatencyTable>(),
        TableDeclaration::of::<resources::SequenceTable>(),
        TableDeclaration::of::<resources::RequestTable>(),
        TableDeclaration::of::<resources::UsageTable>(),
        TableDeclaration::of::<resources::UsageAnalyticsRequestTable>(),
        TableDeclaration::of::<resources::ProviderQuotaSnapshotTable>(),
        TableDeclaration::of::<resources::ProviderQuotaSampleTable>(),
        TableDeclaration::of::<ycoding_store::project::ProjectTable>(),
        TableDeclaration::of::<ycoding_store::session::SessionTable>(),
        TableDeclaration::of::<ycoding_store::session::TaskTable>(),
        TableDeclaration::of::<analytics::DeliveryTable>(),
        TableDeclaration::of::<analytics::IntentTable>(),
        TableDeclaration::of::<usage_cells::CellTable>(),
        TableDeclaration::of::<usage_cells::LeafTable>(),
        TableDeclaration::of::<usage_cells::SampleTable>(),
        TableDeclaration::of::<usage_cells::UnpricedTable>(),
        TableDeclaration::of::<usage_cells::BackfillTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::analytics::facts::FactTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::analytics::facts::BackfillTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::analytics::facts::CursorTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::workspace_view::ViewTable>(),
        TableDeclaration::of::<ycoding_core::ycoding_store::workspace_view::SourceTable>(),
    ],
);
#[path = "report_support/mod.rs"]
mod report_support;
struct ReportStore {
    _reports: report_support::Reports,
    store: Option<Store>,
}
impl std::ops::Deref for ReportStore {
    type Target = Store;
    fn deref(&self) -> &Store {
        self.store.as_ref().unwrap()
    }
}
impl ReportStore {
    fn shutdown(mut self) -> Result<(), ycoding_store::Error> {
        self.store.take().unwrap().shutdown()
    }
}
fn sample() -> telemetry::Sample {
    telemetry::Sample::decode(&parse_json(r#"{"kind":"request","at":"2026-10-04T12:00:00.000Z","operation":"session.list","outcome":"ok","queueMs":5,"settlementMs":20,"totalMs":25}"#).unwrap()).unwrap()
}
fn world() -> (ReportStore, Service, Arc<AtomicI64>) {
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([1; 16], 1)).unwrap();
    let time = Arc::new(AtomicI64::new(0));
    let clock = time.clone();
    let service = Service::with_clock(
        store.client(),
        Arc::new(move || clock.load(Ordering::SeqCst)),
        Arc::new(Settings::default),
    );
    let reports = report_support::start(store.client());
    (
        ReportStore {
            _reports: reports,
            store: Some(store),
        },
        service,
        time,
    )
}
async fn consent(service: &Service, enabled: bool) {
    service
        .set_consent(telemetry::ConsentInput {
            enabled,
            notice_version: telemetry::NoticeVersion,
        })
        .await
        .unwrap();
}

async fn erased(store: &Store) {
    ycoding_core::exec::timeout(Duration::from_secs(10), async {
        loop {
            let done = {
                let snapshot = store.client().snapshot().unwrap();
                let purging = snapshot
                    .get::<analytics::DeliveryTable>(&[])
                    .unwrap()
                    .is_some_and(|state| state.purge_all || !state.purges.is_empty());
                !purging && !resources::telemetry_erasure_owed(&snapshot).unwrap()
            };
            if done {
                return;
            }
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn hold_writer(store: &Store) -> (Receipt<()>, mpsc::Sender<()>) {
    let (held, started) = futures_channel::oneshot::channel();
    let (release, barrier) = mpsc::channel();
    let writer = store
        .client()
        .submit(move |_| {
            held.send(()).unwrap();
            barrier.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(())
        })
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), started)
        .await
        .unwrap()
        .unwrap();
    (writer, release)
}

fn assert_pending(future: Pin<&mut impl Future>) {
    assert!(
        future
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
}

#[compio::test]
async fn held_writer_append_settles_with_unchanged_consent_and_exact_samples() {
    let (store, service, time) = world();
    time.store(17, Ordering::SeqCst);
    consent(&service, true).await;
    let chosen = service.consent().unwrap();
    let client = telemetry::Sample::decode(&parse_json(r#"{"kind":"client","at":"2026-10-04T12:00:00.000Z","surface":"tui","metric":"stream.delay","durationMs":75}"#).unwrap()).unwrap();
    let samples = vec![sample(), client];
    time.store(123, Ordering::SeqCst);
    let (writer, release) = hold_writer(&store).await;
    let mut append = std::pin::pin!(service.append(samples.clone()));
    assert_pending(append.as_mut());
    assert_eq!(service.consent().unwrap(), chosen);
    assert!(
        store
            .client()
            .snapshot()
            .unwrap()
            .scan::<resources::LatencyTable>(Bound::Unbounded, Bound::Unbounded, 10)
            .unwrap()
            .is_empty()
    );
    release.send(()).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), writer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        ycoding_core::exec::timeout(Duration::from_secs(5), append)
            .await
            .unwrap(),
        Ok(2)
    );
    assert_eq!(service.consent().unwrap(), chosen);
    let page = service.list(None, None).await.unwrap();
    assert_eq!(
        page.data,
        samples
            .into_iter()
            .rev()
            .map(|sample| telemetry::PageEntry {
                received_at: ycoding_core::ycoding_schema::schema::Int::new(123).unwrap(),
                sample,
            })
            .collect::<Vec<_>>()
    );
    assert!(page.cursor.next.is_none());
    store.shutdown().unwrap();
}

#[compio::test]
async fn held_writer_preserves_append_and_revocation_order() {
    for revoke_first in [false, true] {
        let (store, service, time) = world();
        consent(&service, true).await;
        service.append(vec![sample()]).await.unwrap();
        let chosen = service.consent().unwrap();
        time.store(42, Ordering::SeqCst);
        let (writer, release) = hold_writer(&store).await;
        let mut append = std::pin::pin!(service.append(vec![sample()]));
        let mut revoke = std::pin::pin!(service.set_consent(telemetry::ConsentInput {
            enabled: false,
            notice_version: telemetry::NoticeVersion,
        }));
        if revoke_first {
            assert_pending(revoke.as_mut());
            assert_pending(append.as_mut());
        } else {
            assert_pending(append.as_mut());
            assert_pending(revoke.as_mut());
        }
        assert_eq!(service.consent().unwrap(), chosen);
        assert_eq!(
            store
                .client()
                .snapshot()
                .unwrap()
                .scan::<resources::LatencyTable>(Bound::Unbounded, Bound::Unbounded, 10)
                .unwrap()
                .len(),
            1
        );
        release.send(()).unwrap();
        ycoding_core::exec::timeout(Duration::from_secs(5), writer)
            .await
            .unwrap()
            .unwrap();
        let (appended, revoked) = ycoding_core::exec::timeout(Duration::from_secs(5), async {
            futures_util::join!(append, revoke)
        })
        .await
        .unwrap();
        assert_eq!(
            appended,
            if revoke_first {
                Err(Error::Disabled)
            } else {
                Ok(1)
            },
            "revoke_first={revoke_first}"
        );
        let revoked = revoked.unwrap();
        erased(&store).await;
        assert!(!revoked.enabled);
        assert_eq!(revoked.decided_at.get(), 42);
        assert_eq!(service.consent().unwrap().consent, Some(revoked));
        assert!(
            store
                .client()
                .snapshot()
                .unwrap()
                .scan::<resources::LatencyTable>(Bound::Unbounded, Bound::Unbounded, 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(service.append(vec![sample()]).await, Err(Error::Disabled));
        assert!(service.list(None, None).await.unwrap().data.is_empty());
        consent(&service, true).await;
        assert!(service.list(None, None).await.unwrap().data.is_empty());
        store.shutdown().unwrap();
    }
}

#[compio::test]
async fn defaults_version_fences_opt_out_purge_and_no_disabled_writes() {
    let (store, service, _) = world();
    assert!(service.consent().unwrap().consent.is_none());
    assert_eq!(service.append(vec![sample()]).await, Err(Error::Disabled));
    assert!(service.list(None, None).await.unwrap().data.is_empty());
    consent(&service, true).await;
    assert_eq!(
        service.consent().unwrap().consent.unwrap().decided_at.get(),
        0
    );
    service.append(vec![sample()]).await.unwrap();
    store
        .client()
        .submit(|tx| {
            resources::ConsentTable::put(
                tx,
                &resources::Consent {
                    id: 1,
                    enabled: 1,
                    notice_version: 2,
                    decided_at: 0,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    assert_eq!(service.append(vec![sample()]).await, Err(Error::Disabled));
    assert!(service.list(None, None).await.unwrap().data.is_empty());
    assert_eq!(service.consent(), Err(Error::InvalidConsent));
    store
        .client()
        .submit(|tx| {
            resources::ConsentTable::put(
                tx,
                &resources::Consent {
                    id: 1,
                    enabled: 1,
                    notice_version: 1,
                    decided_at: -1,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    assert_eq!(service.consent(), Err(Error::InvalidConsent));
    assert_eq!(service.append(vec![sample()]).await, Err(Error::Disabled));
    assert!(service.list(None, None).await.unwrap().data.is_empty());
    consent(&service, false).await;
    erased(&store).await;
    assert!(
        store
            .client()
            .snapshot()
            .unwrap()
            .scan::<resources::LatencyTable>(Bound::Unbounded, Bound::Unbounded, 10)
            .unwrap()
            .is_empty()
    );
    consent(&service, true).await;
    assert!(service.list(None, None).await.unwrap().data.is_empty());
    store.shutdown().unwrap();
}

const OFF: telemetry::ConsentInput = telemetry::ConsentInput {
    enabled: false,
    notice_version: telemetry::NoticeVersion,
};

#[compio::test]
async fn changing_collection_period_drops_the_verified_work_window_but_not_operational_state() {
    let (store, service, clock) = world();
    let client = store.client();
    let present = |key: &str| {
        resources::get_kv(&client.snapshot().unwrap(), &key.into())
            .unwrap()
            .is_some()
    };
    consent(&service, true).await;
    client
        .submit(|tx| {
            let empty = Document::new(parse_json("[]").unwrap())?;
            resources::set_kv(tx, &"telemetry.verified.v1".into(), &empty, 1)?;
            resources::set_kv(tx, &"learning.control".into(), &empty, 1)
        })
        .unwrap()
        .await
        .unwrap();
    assert!(present("telemetry.verified.v1"));
    clock.store(2, Ordering::SeqCst);
    consent(&service, false).await;
    assert!(
        !present("telemetry.verified.v1"),
        "withdrawal must immediately forget the learning window"
    );
    clock.store(3, Ordering::SeqCst);
    consent(&service, true).await;
    assert!(!present("telemetry.verified.v1"));
    assert!(present("learning.control"));
    drop(service);
    store.shutdown().unwrap();
}

#[compio::test]
async fn turning_off_answers_before_anything_is_erased_and_erases_behind() {
    let (store, service, _) = world();
    consent(&service, true).await;
    service.append(vec![sample(); 3]).await.unwrap();
    let revoked = service.set_consent(OFF).await.unwrap();
    assert!(!revoked.enabled);
    assert_eq!(count_rows(&store), 3);
    assert!(service.list(None, None).await.unwrap().data.is_empty());
    erased(&store).await;
    assert_eq!(count_rows(&store), 0);
    store.shutdown().unwrap();
}

#[compio::test]
async fn turning_off_twice_then_on_at_once_erases_the_old_rows_and_keeps_the_new_ones() {
    let (store, service, _) = world();
    consent(&service, true).await;
    service.append(vec![sample(); 3]).await.unwrap();
    service.set_consent(OFF).await.unwrap();
    service.set_consent(OFF).await.unwrap();
    consent(&service, true).await;
    assert_eq!(count_rows(&store), 0);
    service.append(vec![sample()]).await.unwrap();
    erased(&store).await;
    assert_eq!(count_rows(&store), 1);
    store.shutdown().unwrap();
}

#[compio::test]
async fn an_erasure_owed_at_restart_is_finished_by_housekeeping() {
    let (store, service, _) = world();
    consent(&service, true).await;
    service.append(vec![sample(); 3]).await.unwrap();
    store
        .client()
        .submit(|tx| {
            resources::ConsentTable::put(
                tx,
                &resources::Consent {
                    id: 1,
                    enabled: 0,
                    notice_version: 1,
                    decided_at: 0,
                },
            )?;
            resources::begin_telemetry_erasure(tx, 0)
        })
        .unwrap()
        .await
        .unwrap();
    let (stop, shutdown) = see::sync::channel(false);
    let task = service.housekeeping(shutdown, |_| {}).await.unwrap();
    erased(&store).await;
    assert_eq!(count_rows(&store), 0);
    stop.send(true).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn a_mirror_purge_left_by_0_4_6_stopped_while_turning_off_is_finished_by_housekeeping() {
    let (store, service, _) = world();
    store
        .client()
        .submit(|tx| {
            resources::ConsentTable::put(
                tx,
                &resources::Consent {
                    id: 1,
                    enabled: 0,
                    notice_version: 1,
                    decided_at: 0,
                },
            )?;
            analytics::privacy_changed(tx, Vec::new(), true).map(|_| ())
        })
        .unwrap()
        .await
        .unwrap();
    let (stop, shutdown) = see::sync::channel(false);
    let task = service.housekeeping(shutdown, |_| {}).await.unwrap();
    erased(&store).await;
    stop.send(true).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn a_mirror_purge_that_fails_stays_owed_and_is_finished_by_the_next_housekeeping() {
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([1; 16], 1)).unwrap();
    let service = Service::with_clock(store.client(), Arc::new(|| 0), Arc::new(Settings::default));
    consent(&service, true).await;
    service.append(vec![sample()]).await.unwrap();
    service.set_consent(OFF).await.unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(10), async {
        while resources::telemetry_erasure_owed(&store.client().snapshot().unwrap()).unwrap() {
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(count_rows(&store), 0);
    let reports = report_support::start(store.client());
    let (stop, shutdown) = see::sync::channel(false);
    let task = service.housekeeping(shutdown, |_| {}).await.unwrap();
    erased(&store).await;
    stop.send(true).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    drop(reports);
    store.shutdown().unwrap();
}

async fn refuse_one_erase_batch(store: &Store) {
    let (held, started) = mpsc::channel();
    let (release, barrier) = mpsc::channel::<()>();
    let writer = store
        .client()
        .submit(move |_| {
            held.send(()).unwrap();
            barrier.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(())
        })
        .unwrap();
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut queued = Vec::new();
    let refused = loop {
        match store.client().submit_background(|_| Ok(())) {
            Ok(receipt) => queued.push(receipt),
            Err(error) => break error,
        }
    };
    assert!(matches!(
        refused,
        ycoding_core::ycoding_store::Error::QueueFull
    ));
    ycoding_core::exec::sleep(Duration::from_millis(100)).await;
    release.send(()).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), writer)
        .await
        .unwrap()
        .unwrap();
    for receipt in queued {
        receipt.await.unwrap();
    }
}

async fn turned_off_with_two_batches_owed() -> (ReportStore, Service) {
    let (store, service, _) = world();
    consent(&service, true).await;
    for _ in 0..10 {
        service.append(vec![sample(); 20]).await.unwrap();
    }
    service.set_consent(OFF).await.unwrap();
    refuse_one_erase_batch(&store).await;
    assert_eq!(count_rows(&store), 200);
    (store, service)
}

#[compio::test]
async fn an_erase_batch_the_store_refuses_is_retried_without_a_restart() {
    let (store, _service) = turned_off_with_two_batches_owed().await;
    erased(&store).await;
    assert_eq!(count_rows(&store), 0);
    store.shutdown().unwrap();
}

#[compio::test]
async fn turning_on_after_a_refused_erase_batch_finishes_the_erasure_once() {
    let (store, service) = turned_off_with_two_batches_owed().await;
    consent(&service, true).await;
    assert_eq!(count_rows(&store), 0);
    service.append(vec![sample()]).await.unwrap();
    ycoding_core::exec::sleep(Duration::from_millis(1500)).await;
    assert_eq!(count_rows(&store), 1);
    erased(&store).await;
    store.shutdown().unwrap();
}

#[compio::test]
async fn validates_batch_sample_bounds_calendar_reason_arithmetic_and_privacy() {
    let (store, service, _) = world();
    consent(&service, true).await;
    for size in [0, 21] {
        assert_eq!(
            service.append(vec![sample(); size]).await,
            Err(Error::InvalidSample)
        );
    }
    assert_eq!(service.append(vec![sample(); 20]).await.unwrap(), 20);
    for value in [
        r#"{"kind":"request","at":"2026-02-30T12:00:00.000Z","operation":"session.list","outcome":"ok","queueMs":5,"settlementMs":20,"totalMs":25}"#,
        r#"{"kind":"request","at":"2026-10-04T12:00:00.000Z","operation":"session.list","outcome":"ok","queueMs":5,"settlementMs":19,"totalMs":25}"#,
        r#"{"kind":"request","at":"2026-10-04T12:00:00.000Z","operation":"session.list","outcome":"ok","reason":"cancelled","queueMs":5,"totalMs":5}"#,
        r#"{"kind":"request","at":"2026-10-04T12:00:00.000Z","operation":"session.list","outcome":"unavailable","queueMs":5,"totalMs":6}"#,
    ] {
        assert_eq!(
            service
                .append(vec![
                    telemetry::Sample::decode(&parse_json(value).unwrap()).unwrap()
                ])
                .await,
            Err(Error::InvalidSample)
        );
    }
    for value in [
        r#"{"kind":"long-task","at":"2026-10-04T12:00:00.000Z","durationMs":49}"#,
        r#"{"kind":"client","at":"2026-10-04T12:00:00.000Z","surface":"web","metric":"prompt.admit","durationMs":600001}"#,
        r#"{"kind":"client","at":"2026-10-04T12:00:00.000Z","surface":"web","metric":"prompt.admit","durationMs":1,"account":"synthetic-private"}"#,
        r#"{"kind":"request","at":"2026-10-04T12:00:00.000Z","operation":"session.private-id","outcome":"ok","queueMs":0,"totalMs":0}"#,
    ] {
        assert!(
            telemetry::Sample::<telemetry::Operation>::decode(&parse_json(value).unwrap()).is_err()
        );
    }
    let mut invalid = sample();
    if let telemetry::Sample::Request(row) = &mut invalid {
        row.queue_ms = ycoding_core::ycoding_schema::schema::Int::new(-1).unwrap();
    }
    assert_eq!(
        service.append(vec![invalid]).await,
        Err(Error::InvalidSample)
    );
    let page = service.list(None, None).await.unwrap();
    assert_eq!(page.data.len(), 20);
    let encoded = ycoding_core::ycoding_schema::stringify_json(&page.encode());
    for excluded in [
        "sessionID",
        "account",
        "credential",
        "payload",
        "receivedAt\":1",
    ] {
        assert!(!encoded.contains(excluded));
    }
    assert!(
        telemetry::ConsentInput::decode(
            &parse_json(r#"{"enabled":true,"noticeVersion":2}"#).unwrap()
        )
        .is_err()
    );
    assert!(
        telemetry::ConsentInput::decode(
            &parse_json(r#"{"enabled":true,"noticeVersion":1,"extra":true}"#).unwrap()
        )
        .is_err()
    );
    store.shutdown().unwrap();
}

#[compio::test]
async fn receipt_clock_newest_pages_all_sample_kinds_and_canonical_cursors() {
    let (store, service, time) = world();
    consent(&service, true).await;
    time.store(123, Ordering::SeqCst);
    let task = telemetry::Sample::decode(
        &parse_json(r#"{"kind":"long-task","at":"2024-02-29T12:00:00.000Z","durationMs":50}"#)
            .unwrap(),
    )
    .unwrap();
    let client = telemetry::Sample::decode(&parse_json(r#"{"kind":"client","at":"2026-10-04T12:00:00.000Z","surface":"tui","metric":"stream.delay","durationMs":600000}"#).unwrap()).unwrap();
    service
        .append(vec![sample(), task.clone(), client.clone()])
        .await
        .unwrap();
    let first = service.list(Some(1), None).await.unwrap();
    assert_eq!(first.data[0].sample, client);
    assert_eq!(first.data[0].received_at.get(), 123);
    assert_eq!(first.cursor.next.as_ref().unwrap().as_str(), Some("Mw"));
    let second = service
        .list(Some(1), first.cursor.next.as_ref().unwrap().as_str())
        .await
        .unwrap();
    assert_eq!(second.data[0].sample, task);
    let third = service
        .list(Some(1), second.cursor.next.as_ref().unwrap().as_str())
        .await
        .unwrap();
    assert_eq!(third.data[0].sample, sample());
    assert!(third.cursor.next.is_none());
    for cursor in [
        "",
        "not-a-cursor",
        "MA",
        "MDE",
        "Mw==",
        "Mx",
        "LTE",
        "OTAwNzE5OTI1NDc0MDk5Mg",
        "IA",
    ] {
        assert_eq!(
            service.list(None, Some(cursor)).await,
            Err(Error::InvalidCursor),
            "{cursor}"
        );
    }
    for limit in [0, 201] {
        assert_eq!(
            service.list(Some(limit), None).await,
            Err(Error::InvalidLimit)
        );
    }
    store.shutdown().unwrap();
}

#[compio::test]
async fn retired_operation_rows_do_not_use_page_slots_or_hide_current_samples() {
    let (store, service, _) = world();
    consent(&service, true).await;
    let current = sample();
    service.append(vec![current.clone()]).await.unwrap();
    store
        .client()
        .submit(|tx| {
            for operation in ["artifact.demo.export", "local.app.list", "session.dots.send"] {
                let raw = parse_json(&format!(
                    r#"{{"kind":"request","at":"2026-10-04T12:00:00.000Z","operation":"{operation}","outcome":"ok","queueMs":0,"totalMs":0}}"#,
                ))
                .unwrap();
                resources::append_latency(tx, 0, &Document::new(raw)?)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    service.append(vec![current.clone()]).await.unwrap();
    let first = service.list(Some(1), None).await.unwrap();
    assert_eq!(first.data.len(), 1);
    assert_eq!(first.data[0].sample.encode(), current.encode());
    let next = first.cursor.next.unwrap();
    let last = service.list(Some(1), next.as_str()).await.unwrap();
    assert_eq!(last.data.len(), 1);
    assert_eq!(last.data[0].sample.encode(), current.encode());
    assert!(last.cursor.next.is_none());
}

fn assert_trim_left_reports_readable(store: &Store) {
    let delivery = store
        .client()
        .snapshot()
        .unwrap()
        .get::<analytics::DeliveryTable>(&[])
        .unwrap()
        .unwrap();
    assert!(!delivery.purge_all);
    assert_eq!(delivery.purges, vec![b"deleted-rows".to_vec()]);
}

fn privacy_generation(store: &Store) -> u64 {
    store
        .client()
        .snapshot()
        .unwrap()
        .get::<analytics::DeliveryTable>(&[])
        .unwrap()
        .unwrap()
        .privacy
}

#[compio::test]
async fn retention_boundary_read_write_housekeeping_and_ten_thousand_cap() {
    let (store, service, time) = world();
    consent(&service, true).await;
    service.append(vec![sample()]).await.unwrap();
    time.store(RETENTION_MS, Ordering::SeqCst);
    assert_eq!(service.list(None, None).await.unwrap().data.len(), 1);
    time.fetch_add(1, Ordering::SeqCst);
    service.prune().await.unwrap();
    assert!(service.list(None, None).await.unwrap().data.is_empty());
    let value = Document::new(sample().encode()).unwrap();
    for offset in (0..MAX_ROWS).step_by(1000) {
        let value = value.clone();
        store
            .client()
            .submit(move |tx| {
                for _ in offset..(offset + 1000).min(MAX_ROWS) {
                    resources::append_latency(tx, RETENTION_MS + 1, &value)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
    }
    let before = privacy_generation(&store);
    service.append(vec![sample(), sample()]).await.unwrap();
    assert_eq!(privacy_generation(&store), before);
    let snapshot = store.client().snapshot().unwrap();
    let rows = snapshot
        .scan::<resources::LatencyTable>(Bound::Unbounded, Bound::Unbounded, MAX_ROWS + 1)
        .unwrap();
    assert_eq!(rows.len(), MAX_ROWS);
    assert_eq!(rows[0].id, 4);
    drop(snapshot);
    assert_trim_left_reports_readable(&store);
    assert_eq!(service.list(None, None).await.unwrap().data.len(), 60);
    time.store(2 * RETENTION_MS + 2, Ordering::SeqCst);
    service.append(vec![sample()]).await.unwrap();
    assert_trim_left_reports_readable(&store);
    assert_eq!(service.list(None, None).await.unwrap().data.len(), 1);
    time.store(3 * RETENTION_MS + 3, Ordering::SeqCst);
    let (stop, shutdown) = see::sync::channel(false);
    let task = service
        .housekeeping(shutdown, |_| panic!("unexpected housekeeping failure"))
        .await
        .unwrap();
    assert!(
        store
            .client()
            .snapshot()
            .unwrap()
            .scan::<resources::LatencyTable>(Bound::Unbounded, Bound::Unbounded, 1)
            .unwrap()
            .is_empty()
    );
    stop.send(true).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    store.shutdown().unwrap();
}

#[compio::test]
async fn append_acknowledges_committed_samples_while_the_mirror_is_offline() {
    for privacy_purge in [false, true] {
        let store = Store::disposable(Options::core(), CATALOG, Metadata::new([1; 16], 1)).unwrap();
        let client = store.client();
        let service = Service::with_clock(
            client.clone(),
            Arc::new(|| RETENTION_MS + 1),
            Arc::new(Settings::default),
        );
        consent(&service, true).await;
        let expired = Document::new(sample().encode()).unwrap();
        client
            .submit(move |tx| resources::append_latency(tx, 0, &expired).map(|_| ()))
            .unwrap()
            .await
            .unwrap();
        if privacy_purge {
            client
                .submit(|tx| analytics::privacy_changed(tx, Vec::new(), true).map(|_| ()))
                .unwrap()
                .await
                .unwrap();
        }
        let before = privacy_generation(&store);
        assert!(matches!(
            client.analytics(),
            Err(analytics::Error::Unavailable)
        ));
        assert_eq!(service.append(vec![sample()]).await, Ok(1));
        assert_eq!(count_rows(&store), 1);
        assert_eq!(privacy_generation(&store), before);
        if !privacy_purge {
            assert_trim_left_reports_readable(&store);
        }
        ycoding_core::exec::spawn_blocking(move || {
            let _reports = report_support::start(client.clone());
            let handle = client.analytics().unwrap();
            let query = || {
                vec![
                    analytics::Query {
                        sql: "SELECT count(*) FROM web_latency",
                        parameters: vec![],
                        max_rows: 1,
                    },
                    analytics::Query {
                        sql: "SELECT id, received_at FROM web_latency",
                        parameters: vec![],
                        max_rows: 1,
                    },
                ]
            };
            let one_sample = vec![
                vec![vec![analytics::Value::BigInt(1)]],
                vec![vec![
                    analytics::Value::BigInt(2),
                    analytics::Value::BigInt(RETENTION_MS + 1),
                ]],
            ];
            if privacy_purge {
                assert!(matches!(
                    handle.report(query()),
                    Err(analytics::Error::Privacy)
                ));
            } else {
                assert_eq!(handle.report(query()).unwrap(), one_sample);
            }
            while handle.maintain().unwrap() == analytics::Maintenance::Pending {}
            assert_eq!(handle.report(query()).unwrap(), one_sample);
        })
        .await
        .unwrap();
        store.shutdown().unwrap();
    }
}

#[compio::test]
async fn consent_samples_and_sequence_survive_reopen() {
    let path = std::env::temp_dir().join(format!(
        "ycoding-telemetry-parity-{}.redb",
        std::process::id()
    ));
    let store =
        Store::initialize(&path, Options::core(), CATALOG, Metadata::new([2; 16], 1)).unwrap();
    let service = Service::with_clock(store.client(), Arc::new(|| 42), Arc::new(Settings::default));
    let reports = report_support::start(store.client());
    consent(&service, true).await;
    service.append(vec![sample()]).await.unwrap();
    store.shutdown().unwrap();
    drop(reports);
    let store = Store::open(&path, Options::core(), CATALOG).unwrap();
    let reports = report_support::start(store.client());
    let service = Service::with_clock(store.client(), Arc::new(|| 50), Arc::new(Settings::default));
    assert_eq!(
        service.consent().unwrap().consent.unwrap().decided_at.get(),
        42
    );
    assert_eq!(
        service.list(None, None).await.unwrap().data[0].sample,
        sample()
    );
    consent(&service, false).await;
    consent(&service, true).await;
    erased(&store).await;
    service.append(vec![sample(), sample()]).await.unwrap();
    assert_eq!(
        service
            .list(Some(1), None)
            .await
            .unwrap()
            .cursor
            .next
            .unwrap()
            .as_str(),
        Some("Mw")
    );
    store.shutdown().unwrap();
    drop(reports);
    std::fs::remove_file(path).unwrap();
}

#[compio::test]
async fn concurrent_revocation_never_leaves_old_or_post_opt_out_rows() {
    let (store, service, _) = world();
    consent(&service, true).await;
    let (appended, revoked) = futures_util::join!(
        service.append(vec![sample()]),
        service.set_consent(telemetry::ConsentInput {
            enabled: false,
            notice_version: telemetry::NoticeVersion
        })
    );
    assert!(appended == Ok(1) || appended == Err(Error::Disabled));
    revoked.unwrap();
    erased(&store).await;
    assert_eq!(service.append(vec![sample()]).await, Err(Error::Disabled));
    assert!(service.list(None, None).await.unwrap().data.is_empty());
    store.shutdown().unwrap();
}

fn world_with_days(days: Arc<AtomicI64>) -> (ReportStore, Service, Arc<AtomicI64>) {
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([1; 16], 1)).unwrap();
    let time = Arc::new(AtomicI64::new(0));
    let clock = time.clone();
    let service = Service::with_clock(
        store.client(),
        Arc::new(move || clock.load(Ordering::SeqCst)),
        Arc::new(move || Settings {
            latency_days: days.load(Ordering::SeqCst),
            ..Settings::default()
        }),
    );
    let reports = report_support::start(store.client());
    (
        ReportStore {
            _reports: reports,
            store: Some(store),
        },
        service,
        time,
    )
}

#[compio::test]
async fn latency_days_is_read_at_every_operation_with_a_strict_receipt_boundary() {
    let days = Arc::new(AtomicI64::new(2));
    let (store, service, time) = world_with_days(days.clone());
    consent(&service, true).await;
    service.append(vec![sample()]).await.unwrap();

    time.store(DAY + 1, Ordering::SeqCst);
    assert_eq!(service.list(None, None).await.unwrap().data.len(), 1);
    assert_eq!(count_rows(&store), 1);
    days.store(1, Ordering::SeqCst);
    assert!(service.list(None, None).await.unwrap().data.is_empty());
    assert_eq!(count_rows(&store), 1);
    service.prune().await.unwrap();
    assert_eq!(count_rows(&store), 0);

    time.store(0, Ordering::SeqCst);
    service.append(vec![sample()]).await.unwrap();
    time.store(DAY, Ordering::SeqCst);
    service.prune().await.unwrap();
    assert_eq!(count_rows(&store), 1);
    assert_eq!(service.list(None, None).await.unwrap().data.len(), 1);
    time.store(DAY + 1, Ordering::SeqCst);
    service.prune().await.unwrap();
    assert_eq!(count_rows(&store), 0);
    store.shutdown().unwrap();
}

#[compio::test]
async fn an_append_prunes_rows_older_than_the_current_latency_days() {
    let days = Arc::new(AtomicI64::new(5));
    let (store, service, time) = world_with_days(days.clone());
    consent(&service, true).await;
    service.append(vec![sample()]).await.unwrap();
    days.store(1, Ordering::SeqCst);
    time.store(DAY + 1, Ordering::SeqCst);
    service.append(vec![sample()]).await.unwrap();
    assert_eq!(count_rows(&store), 1);
    assert_trim_left_reports_readable(&store);
    assert_eq!(service.list(None, None).await.unwrap().data.len(), 1);
    store.shutdown().unwrap();
}

fn count_rows(store: &Store) -> usize {
    store
        .client()
        .snapshot()
        .unwrap()
        .scan::<resources::LatencyTable>(Bound::Unbounded, Bound::Unbounded, MAX_ROWS + 1)
        .unwrap()
        .len()
}

#[compio::test]
async fn housekeeping_prunes_exactly_once_before_returning_a_task_that_joins_on_shutdown() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([1; 16], 1)).unwrap();
    let time = Arc::new(AtomicI64::new(0));
    let clock = time.clone();
    let service = Service::with_clock(
        store.client(),
        Arc::new(move || clock.load(Ordering::SeqCst)),
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Settings::default()
        }),
    );
    let reports = report_support::start(store.client());
    consent(&service, true).await;
    service.append(vec![sample()]).await.unwrap();
    calls.store(0, Ordering::SeqCst);
    time.store(RETENTION_MS + 1, Ordering::SeqCst);

    let (stop, shutdown) = see::sync::channel(false);
    let task = service
        .housekeeping(shutdown, |_| panic!("unexpected housekeeping failure"))
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        store
            .client()
            .snapshot()
            .unwrap()
            .scan::<resources::LatencyTable>(Bound::Unbounded, Bound::Unbounded, 1)
            .unwrap()
            .is_empty()
    );
    for _ in 0..10 {
        ycoding_core::exec::yield_now().await;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!task.is_finished());
    stop.send(true).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(reports);
    store.shutdown().unwrap();
}

#[compio::test]
async fn housekeeping_keeps_reports_fenced_after_a_purge_deadline_until_the_worker_retries() {
    static PAGES: AtomicUsize = AtomicUsize::new(0);
    const SOURCES: &[analytics::Source] = &[analytics::Source {
        name: "report_fixture",
        version: 1,
        columns: &[analytics::Column {
            name: "value",
            kind: analytics::ColumnType::Integer,
        }],
        allowed: |_, _| Ok(true),
        load: |_, _| Ok(None),
        page: |_, _, _| {
            if PAGES.fetch_add(1, Ordering::SeqCst) == 0 {
                std::thread::sleep(analytics::REPORT_DEADLINE + Duration::from_millis(100));
            }
            Ok(Vec::new())
        },
    }];
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([1; 16], 1)).unwrap();
    let client = store.client();
    let service = Service::with_clock(
        client.clone(),
        Arc::new(|| RETENTION_MS + 1),
        Arc::new(Settings::default),
    );
    let sample = Document::new(sample().encode()).unwrap();
    client
        .submit(move |tx| resources::append_latency(tx, 0, &sample).map(|_| ()))
        .unwrap()
        .await
        .unwrap();
    let reports = report_support::start_sources(client.clone(), SOURCES, false);
    client
        .submit(|tx| analytics::privacy_changed(tx, Vec::new(), true).map(|_| ()))
        .unwrap()
        .await
        .unwrap();
    let (purged, settled) = futures_channel::oneshot::channel();
    let purged = std::sync::Mutex::new(Some(purged));
    let snapshot_client = client.clone();
    let _observation = client.observe_commits(move |tables| {
        if tables.contains(&analytics::DeliveryTable::NAME)
            && snapshot_client
                .snapshot()
                .unwrap()
                .get::<analytics::DeliveryTable>(&[])
                .unwrap()
                .is_some_and(|delivery| delivery.purges.is_empty() && !delivery.purge_all)
        {
            let _ = purged.lock().unwrap().take().unwrap().send(());
            return false;
        }
        true
    });
    let logged = Arc::new(AtomicUsize::new(0));
    let count = logged.clone();
    let handle = client.analytics().unwrap();
    let (stop, shutdown) = see::sync::channel(false);
    let task = service
        .housekeeping(shutdown, move |error| {
            assert_eq!(error.category(), "analytics maintenance deadline exceeded");
            assert!(matches!(
                handle.report(vec![analytics::Query {
                    sql: "SELECT 1",
                    parameters: Vec::new(),
                    max_rows: 1,
                }]),
                Err(analytics::Error::Privacy)
            ));
            count.fetch_add(1, Ordering::SeqCst);
        })
        .await
        .unwrap();
    assert_eq!(logged.load(Ordering::SeqCst), 1);
    assert_eq!(count_rows(&store), 0);
    ycoding_core::exec::timeout(Duration::from_secs(15), settled)
        .await
        .unwrap()
        .unwrap();
    assert!(PAGES.load(Ordering::SeqCst) >= 2);
    stop.send(true).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    drop(reports);
    store.shutdown().unwrap();
}

#[compio::test]
async fn housekeeping_keeps_a_source_store_failure_fatal() {
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([1; 16], 1)).unwrap();
    let service = Service::new(store.client(), Arc::new(Settings::default));
    store.shutdown().unwrap();

    let (_stop, shutdown) = see::sync::channel(false);
    let error = service
        .housekeeping(shutdown, |_| panic!("source failure was deferred"))
        .await
        .unwrap_err();
    assert_eq!(error.category(), "storage closed");
}

#[compio::test]
async fn housekeeping_that_is_already_stopped_returns_a_finished_task_without_pruning() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([1; 16], 1)).unwrap();
    let service = Service::with_clock(
        store.client(),
        Arc::new(|| 0),
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Settings::default()
        }),
    );
    let (_stop, shutdown) = see::sync::channel(true);
    let task = service
        .housekeeping(shutdown, |_| panic!("unexpected housekeeping failure"))
        .await
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    store.shutdown().unwrap();
}

#[compio::test]
async fn isolated_latency_page_filters_expired_rows_without_waiting_for_the_writer() {
    let (store, service, time) = world();
    consent(&service, true).await;
    service.append(vec![sample()]).await.unwrap();
    time.store(1, Ordering::SeqCst);
    service.append(vec![sample()]).await.unwrap();
    time.store(RETENTION_MS + 1, Ordering::SeqCst);
    let (writer, release) = hold_writer(&store).await;
    let result =
        ycoding_core::exec::timeout(Duration::from_secs(1), service.list(None, None)).await;
    release.send(()).unwrap();
    writer.await.unwrap();
    let page = result.expect("read waited for a write").unwrap();
    assert_eq!(page.data.len(), 1);
    assert_eq!(page.data[0].received_at.get(), 1);
    assert!(page.cursor.next.is_none());
    assert_eq!(count_rows(&store), 2);
    service.prune().await.unwrap();
    assert_eq!(count_rows(&store), 1);
    store.shutdown().unwrap();
}
