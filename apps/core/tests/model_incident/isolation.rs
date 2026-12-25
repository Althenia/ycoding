use super::*;
use std::{
    cmp::Reverse,
    collections::BTreeMap,
    sync::{Mutex, mpsc},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use ycoding_store::{TableSpec, model_incident::BUCKET_MILLIS};

fn reference(rows: &[Incident], input: &ReportInput) -> Vec<Summary> {
    let mut groups = BTreeMap::new();
    for incident in rows {
        let time = incident.time_created;
        if input.from.is_some_and(|from| time < from) || input.to.is_some_and(|to| time >= to) {
            continue;
        }
        let agent = (input.group.0.as_str() == Some("agent")).then_some(&incident.agent);
        let counts = groups
            .entry((&incident.provider_id, &incident.model_id, agent))
            .or_insert([0; 4]);
        let kind = match incident.kind.as_str().unwrap() {
            "fallback" => 0,
            "guardrail-escalated" => 1,
            "guardrail-rejected" => 2,
            other => panic!("unexpected fixture kind {other}"),
        };
        counts[kind] += 1;
        counts[3] = time.max(counts[3]);
    }
    let mut groups = groups.into_iter().collect::<Vec<_>>();
    groups.sort_by_key(|(_, counts)| Reverse((counts[..3].iter().sum::<i64>(), counts[3])));
    groups
        .into_iter()
        .map(|((provider, model, agent), counts)| {
            owned(
                provider.as_str().unwrap(),
                model.as_str().unwrap(),
                agent.map(|a| a.as_str().unwrap()),
                counts,
            )
        })
        .collect()
}

async fn compare_pages(service: &Service, rows: &[Incident], input: ReportInput) {
    let expected = reference(rows, &input);
    let limit = 73;
    let offsets = (0..expected.len())
        .step_by(limit)
        .chain([expected.len(), expected.len() + 1]);
    let pages = futures_util::future::join_all(offsets.map(|offset| {
        let request = ReportInput {
            offset: Some(offset as i64),
            limit: Some(limit as i64),
            ..input.clone()
        };
        async move { (offset, service.report(request).await.unwrap()) }
    }))
    .await;
    for (offset, report) in pages {
        assert_eq!(report.groups.get(), expected.len() as i64, "{input:?}");
        assert_eq!(
            summary(&report),
            &expected[offset.min(expected.len())..(offset + limit).min(expected.len())],
            "{input:?} offset={offset}"
        );
    }
}

fn sample(i: usize, time: i64) -> Incident {
    let kind = ["fallback", "guardrail-escalated", "guardrail-rejected"][i % 3];
    Incident {
        provider_id: if i.is_multiple_of(5) {
            s("alternate")
        } else {
            s("local")
        },
        model_id: format!("model-{:03}", i % 521).into(),
        agent: if i.is_multiple_of(2) {
            s("build")
        } else {
            s("plan")
        },
        ..row(
            &format!("inc_sample_{i}"),
            kind,
            time,
            &format!("req_{i}"),
            &[],
        )
    }
}

#[compio::test]
async fn isolation_incident_pages_match_reference_across_ties_edits_and_deletion() {
    let store = store();
    let start = NOW - 7 * DAY;
    let mut rows = (0..1042).map(|i| sample(i, start)).collect::<Vec<_>>();
    rows.extend([
        sample(1042, start - 1),
        sample(1043, NOW - 1),
        sample(1044, NOW),
    ]);
    put(&store, rows.clone());
    let owner = Service::new(store.client());
    owner.report(report_input("model")).await.unwrap();
    let reads = store.read_statement(usize::MAX);
    let service = Service::new(reads.client().clone());
    for group in ["model", "agent"] {
        for (from, to) in [
            (None, None),
            (Some(start), Some(NOW)),
            (Some(start), Some(start)),
            (Some(start + 1), None),
        ] {
            compare_pages(
                &service,
                &rows,
                ReportInput {
                    from,
                    to,
                    ..report_input(group)
                },
            )
            .await;
        }
    }
    let removed = IncidentTable::primary_key(&rows.remove(1043));
    rows[1].time_created = NOW;
    rows[1].agent = s("reassigned");
    let changed = rows[1].clone();
    store
        .submit(move |tx| {
            IncidentTable::put(tx, &changed)?;
            tx.delete::<IncidentTable>(&removed)
        })
        .unwrap()
        .await
        .unwrap();
    for group in ["agent", "model"] {
        compare_pages(
            &service,
            &rows,
            ReportInput {
                from: Some(start),
                to: Some(NOW),
                ..report_input(group)
            },
        )
        .await;
        compare_pages(&service, &rows, report_input(group)).await;
    }
    assert_eq!(reads.usage(), Default::default());
}

#[compio::test]
async fn isolation_incident_overflow_coalesces_history_and_prepares_common_windows() {
    let store = store();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let tomorrow = now - now % DAY + DAY;
    let start = tomorrow - 5 * DAY + 1;
    let to = start + 2 * BUCKET_MILLIS;
    let mut rows = (0..522).map(|i| sample(i, start)).collect::<Vec<_>>();
    rows.extend([
        sample(522, start - 1),
        sample(523, to - 1),
        sample(524, to),
        sample(525, start + BUCKET_MILLIS),
    ]);
    rows.extend((0..32_769).map(|i| row(&format!("inc_recent_{i}"), "fallback", now, "", &[])));
    put(&store, rows.clone());
    let owner = Service::new(store.client());
    owner.report(report_input("agent")).await.unwrap();
    let reads = store.read_statement(usize::MAX);
    let service = Service::new(reads.client().clone());
    let arbitrary = ReportInput {
        from: Some(start),
        to: Some(to),
        ..report_input("agent")
    };
    compare_pages(&service, &rows, arbitrary.clone()).await;
    let cold = reads.usage();
    assert!(!cold.tables.contains_key(IncidentTable::NAME));
    assert!(
        cold.rows <= 525,
        "repeated archive scans for sibling pages: {cold:?}"
    );
    assert_eq!(store.active_snapshots(), 0);
    compare_pages(&service, &rows, arbitrary.clone()).await;
    assert_eq!(reads.usage(), cold, "warm history was recomputed");
    let ordinary = store.read_statement(usize::MAX);
    let normal = Service::new(ordinary.client().clone());
    for group in ["model", "agent"] {
        for days in [7, 30] {
            for (from, to) in [
                (tomorrow - days * DAY, Some(tomorrow)),
                (now - days * DAY, None),
            ] {
                compare_pages(
                    &normal,
                    &rows,
                    ReportInput {
                        from: Some(from),
                        to,
                        ..report_input(group)
                    },
                )
                .await;
            }
        }
    }
    let removed = IncidentTable::primary_key(&rows.remove(0));
    rows[0].time_created = to;
    let moved = rows[0].clone();
    store
        .submit(move |tx| {
            tx.delete::<IncidentTable>(&removed)?;
            IncidentTable::put(tx, &moved)
        })
        .unwrap()
        .await
        .unwrap();
    compare_pages(&service, &rows, arbitrary).await;
    compare_pages(
        &normal,
        &rows,
        ReportInput {
            from: Some(tomorrow - 7 * DAY),
            to: Some(tomorrow),
            ..report_input("model")
        },
    )
    .await;
    eprintln!(
        "incident overflow arbitrary cold={cold:?} revised={:?} ordinary={:?}",
        reads.usage(),
        ordinary.usage()
    );
    assert_eq!(
        ordinary.usage(),
        Default::default(),
        "ordinary windows scanned archived history"
    );
    assert_eq!(store.active_snapshots(), 0);
}

#[compio::test]
async fn isolation_incident_report_drops_a_deleted_incident_once_its_deletion_is_published() {
    let store = store();
    let incident = row("inc_delayed", "fallback", 12, "", &[]);
    let key = IncidentTable::primary_key(&incident);
    put(&store, vec![incident]);
    let (send, entered) = mpsc::channel();
    let (release, receive) = mpsc::channel();
    let receive = Mutex::new(receive);
    let _gate = store.observe_projections(move |tables, _, _, _| {
        if tables.contains(&IncidentTable::NAME) {
            send.send(()).unwrap();
            receive
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            return false;
        }
        true
    });
    let service = Service::new(store.client());
    let input = ReportInput {
        from: Some(11),
        to: Some(13),
        ..report_input("model")
    };
    let old = service.report(input.clone()).await.unwrap();
    assert_eq!(old.groups.get(), 1);
    let receipt = store
        .submit(move |tx| tx.delete::<IncidentTable>(&key))
        .unwrap();
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(incidents(&store).is_empty());
    let mut request = std::pin::pin!(service.report(input.clone()));
    let during = futures_util::poll!(request.as_mut());
    release.send(()).unwrap();
    assert!(receipt.await.unwrap());
    let result = match during {
        std::task::Poll::Ready(result) => result,
        std::task::Poll::Pending => request.await,
    };
    let current = service.report(input).await.unwrap();
    assert_eq!(current.groups.get(), 0);
    assert!(current.rows.is_empty());
    match result {
        Ok(report) => assert!(report == old || report == current, "{report:?}"),
        Err(Error::Store(error)) => assert!(ycoding_core::session::index::is_recovering(&error)),
        Err(error) => panic!("unexpected delayed-invalidation error: {error}"),
    }
}
