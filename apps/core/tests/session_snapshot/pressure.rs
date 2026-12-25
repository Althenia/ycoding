use super::{Fixture, support};
use std::{fs, path::Path, time::Instant};
use ycoding_core::{
    generation_activity,
    session::{
        history::{SessionSnapshot, SnapshotHeadRequest},
        history_pruning,
        store::Service,
    },
};
use ycoding_schema::{LosslessString, parse_json, session_message};
use ycoding_store::{
    Client, Metadata, Options, StorageMetrics, Store, backup,
    native::{DatabaseKind, catalog},
    project::{Project, ProjectTable},
    session::{Message, MessageTable, SessionTable, reserve_sequence},
};

#[path = "../session_support/checkpoint.rs"]
mod checkpoint;

const HOT: &str = "ses_pressure_hot";
const ROWS: i64 = 128;
const SESSION_SWITCHES: usize = 68;
const SUSTAINED: u64 = 128;
const BURST_SIZE: u64 = 24;
const BURSTS: u64 = 16;
const WINDOW: usize = 16;

fn synthetic(owner: &str, seq: i64, revision: u64) -> Message {
    use std::fmt::Write;

    let mut text = format!("revision-{revision}:");
    let mut value = revision.wrapping_mul(0x9e3779b97f4a7c15) ^ (seq as u64);
    for _ in 0..512 {
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        write!(&mut text, "{value:016x}").unwrap();
    }
    Message {
        id: format!("msg_{owner}_{seq}").into(),
        session_id: owner.into(),
        type_: "synthetic".into(),
        seq,
        time_created: seq,
        time_updated: seq + revision as i64,
        data: parse_json(&format!(
            r#"{{"text":"{text}","time":{{"created":{seq}}}}}"#
        ))
        .unwrap(),
    }
}

fn measured(client: &Client, path: &Path) -> StorageMetrics {
    let metrics = client.storage_metrics().unwrap();
    assert_eq!(metrics.physical_bytes, fs::metadata(path).unwrap().len());
    metrics
}

fn report(
    label: &str,
    start: Instant,
    mutations: u64,
    before: &StorageMetrics,
    after: &StorageMetrics,
) {
    let writes = after.committed_writes - before.committed_writes;
    println!(
        "{label}: edits={mutations} elapsed_ms={:.2} committed_writes={writes} commits_per_edit={:.3} file_bytes={}->{} logical_live_bytes={}->{} index_bytes={}->{} active_snapshots={}->{}",
        start.elapsed().as_secs_f64() * 1000.0,
        writes as f64 / mutations as f64,
        before.physical_bytes,
        after.physical_bytes,
        before.logical_live_bytes,
        after.logical_live_bytes,
        before.index_bytes,
        after.index_bytes,
        before.active_snapshots,
        after.active_snapshots,
    );
    assert_eq!(writes, mutations);
}

fn assert_head(page: &SessionSnapshot, revision: u64) {
    let first = ROWS - WINDOW as i64 + 1;
    assert_eq!(page.watermark, Some(ROWS));
    assert_eq!(page.messages.len(), WINDOW);
    assert_eq!(page.before.as_ref(), page.cursors.first());
    for (seq, message) in (first..=ROWS).zip(&page.messages) {
        assert_eq!(
            message.id().as_lossless().as_str().unwrap(),
            format!("msg_{HOT}_{seq}")
        );
    }
    assert!(
        matches!(&*page.messages[WINDOW - 1], session_message::Info::Synthetic(row)
        if row.text.as_str().unwrap().starts_with(&format!("revision-{revision}:")))
    );
}

#[compio::test]
#[ignore = "manual real-file transcript pressure and restore measurement"]
async fn transcript_pressure_reuses_storage_evicts_heads_and_restores_checkpoints() {
    let fixture = Fixture::outside_any_repository();
    let path = fixture.0.join("pressure.redb");
    let catalog = catalog(DatabaseKind::Core);
    let store =
        Store::initialize(&path, Options::core(), catalog, Metadata::new([81; 16], 1)).unwrap();
    let client = store.client();
    client
        .submit(|tx| {
            ProjectTable::insert(
                tx,
                &Project {
                    id: "prj_one".into(),
                    worktree: "/project".into(),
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
            SessionTable::insert(tx, &support::record(HOT))?;
            reserve_sequence(tx, &HOT.into(), ROWS)?;
            for seq in 1..=ROWS {
                MessageTable::insert(tx, &synthetic(HOT, seq, 0))?;
            }
            for offset in 0..SESSION_SWITCHES {
                let owner = format!("ses_pressure_switch_{offset}");
                SessionTable::insert(tx, &support::record(&owner))?;
                reserve_sequence(tx, &owner.as_str().into(), 1)?;
                MessageTable::insert(tx, &synthetic(&owner, 1, offset as u64))?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    checkpoint::session(&client, HOT);
    let id = checkpoint::id(HOT);
    let service = Service::new(client.clone());
    let activity = generation_activity::Service::new(0, 0);
    let head = service
        .snapshot_staged_async(&id, WINDOW, None, &activity)
        .await
        .unwrap();
    assert_head(&head, 0);

    let baseline = measured(&client, &path);
    let started = Instant::now();
    let mut max_sampled = baseline.active_snapshots;
    for revision in 1..=SUSTAINED {
        client
            .submit(move |tx| MessageTable::put(tx, &synthetic(HOT, ROWS, revision)))
            .unwrap()
            .await
            .unwrap();
        max_sampled = max_sampled.max(client.active_snapshots());
        let page = service
            .snapshot_staged_async(&id, WINDOW, None, &activity)
            .await
            .unwrap();
        assert_head(&page, revision);
    }
    let sustained = measured(&client, &path);
    report("sustained", started, SUSTAINED, &baseline, &sustained);
    let started = Instant::now();
    for burst in 0..BURSTS {
        let begin = SUSTAINED + burst * BURST_SIZE + 1;
        let end = begin + BURST_SIZE - 1;
        let receipts = (begin..=end)
            .map(|revision| {
                client
                    .submit(move |tx| MessageTable::put(tx, &synthetic(HOT, ROWS, revision)))
                    .unwrap()
            })
            .collect::<Vec<_>>();
        for receipt in receipts {
            receipt.await.unwrap();
            max_sampled = max_sampled.max(client.active_snapshots());
        }
        let page = service
            .snapshot_staged_async(&id, WINDOW, None, &activity)
            .await
            .unwrap();
        assert_head(&page, end);
    }
    let burst = measured(&client, &path);
    report("burst", started, BURST_SIZE * BURSTS, &sustained, &burst);
    println!(
        "pressure: max_sampled_active_snapshots={max_sampled}, snapshot_limit={}",
        burst.max_snapshots
    );
    assert!(max_sampled <= burst.max_snapshots);

    let known = LosslessString::default();
    let conditional = |known| {
        Some(SnapshotHeadRequest {
            known,
            source_epoch: "pressure",
            bounds: (u64::MAX, u64::MAX),
        })
    };
    let (_, original) = service
        .snapshot_conditional_async(&id, WINDOW, None, &activity, conditional(&known))
        .await
        .unwrap();
    let original = LosslessString::from(original.unwrap().token);
    for offset in 0..SESSION_SWITCHES {
        let owner = format!("ses_pressure_switch_{offset}");
        let page = service
            .snapshot_staged_async(&checkpoint::id(&owner), 1, None, &activity)
            .await
            .unwrap();
        assert_eq!(page.watermark, Some(1));
        assert_eq!(
            page.messages[0].id().as_lossless().as_str().unwrap(),
            format!("msg_{owner}_1")
        );
    }
    let (back, replacement) = service
        .snapshot_conditional_async(&id, WINDOW, None, &activity, conditional(&original))
        .await
        .unwrap();
    let replacement = replacement.unwrap();
    assert!(replacement.unchanged);
    assert_eq!(replacement.token.as_str(), original.as_str().unwrap());
    assert!(back.messages.is_empty());
    println!("session_switches={SESSION_SWITCHES}, durable_head_token_stable=true");

    let mut saved = None;
    let mut latest = None;
    for cycle in 1..=2i64 {
        let now = 10_000 * cycle;
        checkpoint::user(&service, HOT, "Compaction request", now).await;
        let boundary = checkpoint::run(
            &service,
            HOT,
            "Compaction boundary",
            checkpoint::Outcome::Succeeded,
            now,
        )
        .await;
        let (_, tail) = checkpoint::compaction_with_tail(
            &client,
            &service,
            HOT,
            &boundary,
            now + 10,
            "Retained request",
        )
        .await;
        let page = service
            .snapshot_staged_async(&id, 100, None, &activity)
            .await
            .unwrap();
        assert!(page.before.is_none());
        assert!(
            matches!(&*page.messages[0], session_message::Info::Synthetic(row)
            if row.description.as_ref().and_then(LosslessString::as_str) == Some("Compaction checkpoint"))
        );
        assert!(
            page.messages
                .iter()
                .any(|message| message.id().as_lossless().as_str() == Some(tail.as_str()))
        );
        assert!(
            !page
                .messages
                .iter()
                .any(|message| message.id().as_lossless().as_str() == Some(boundary.as_str()))
        );
        assert_eq!(page, service.snapshot(&id, 100, None, &activity).unwrap());
        if cycle == 1 {
            assert_eq!(
                client
                    .prepare_pruning(now, history_pruning::free_bytes)
                    .unwrap(),
                backup::Status::Ready
            );
            saved = Some(page.clone());
        }
        latest = Some(page);
    }
    let before_compact = measured(&client, &path);
    drop(service);
    store.shutdown().unwrap();
    assert_eq!(client.active_snapshots(), 0);
    let compacted = Store::compact(&path).unwrap();
    let restore_path = fixture.0.join("restored.redb");
    let backup_bytes = fs::copy(backup::path(&path), &restore_path).unwrap();
    let mut reopened_bytes = 0;
    for (path, expected) in [(&path, latest.unwrap()), (&restore_path, saved.unwrap())] {
        let store = Store::open(path, Options::core(), catalog).unwrap();
        let service = Service::new(store.client());
        assert_eq!(
            service
                .snapshot_staged_async(&id, 100, None, &activity)
                .await
                .unwrap(),
            expected
        );
        if path != &restore_path {
            reopened_bytes = measured(&store, path).physical_bytes;
        }
        drop(service);
        store.shutdown().unwrap();
    }
    println!(
        "checkpoint_restore: logical_compactions=2 offline_compacted={compacted} precompact_file_bytes={} reopened_file_bytes={reopened_bytes} restored_backup_file_bytes={backup_bytes} final_active_snapshots={}",
        before_compact.physical_bytes,
        client.active_snapshots()
    );
}
