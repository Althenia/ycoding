use std::{
    ops::Bound,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use ycoding_core::session::{fork::Need, revert, store::Service};
use ycoding_schema::{JsonValue, parse_json, session, session_message};
use ycoding_store::{
    IndexOrder, KeyPart, Metadata, Options, ProjectionObservation, Store, TableSpec,
    resources::{KvTable, set_kv},
    session::{
        AdmissionReceipt, AdmissionReceiptTable, Document, Event, EventTable, Message,
        MessageTable, NewEvent, Pending, PendingTable, SessionTable, TranscriptRowTable,
        reserve_sequence, transcript::NOTICE, transcript_row_key,
    },
    tuple_key,
};

#[path = "session_support/checkpoint.rs"]
mod checkpoint;
#[path = "session_support/mod.rs"]
mod support;

const PARENT: &str = "ses_one";
const BATCH: usize = 250;

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn fill(store: &Store, owner: &'static str, from: usize, through: usize) {
    for start in (from..=through).step_by(BATCH) {
        let end = through.min(start + BATCH - 1);
        store
            .submit(move |tx| {
                reserve_sequence(tx, &owner.into(), end as i64)?;
                for seq in start..=end {
                    MessageTable::insert(
                        tx,
                        &Message {
                            id: format!("msg_{owner}_{seq:06}").into(),
                            session_id: owner.into(),
                            type_: "user".into(),
                            seq: seq as i64,
                            time_created: seq as i64,
                            time_updated: seq as i64,
                            data: parse_json(&format!(
                                r#"{{"text":"message {seq}","time":{{"created":{seq}}}}}"#
                            ))
                            .unwrap(),
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    }
}

fn rows(store: &Store, owner: &str) -> Vec<(i64, String, String)> {
    let snapshot = store.snapshot().unwrap();
    let mut after = None;
    let mut found = Vec::new();
    loop {
        let page = ycoding_store::session::messages(
            &snapshot,
            &owner.into(),
            Bound::Unbounded,
            Bound::Unbounded,
            IndexOrder::Ascending,
            after.as_ref(),
            128,
        )
        .unwrap();
        let Some(last) = page.last() else {
            return found;
        };
        after = Some(last.cursor.clone());
        found.extend(page.into_iter().map(|row| {
            (
                row.record.seq,
                row.record.id.to_utf8().unwrap(),
                ycoding_schema::stringify_json(&row.record.data),
            )
        }));
    }
}

fn content(store: &Store, owner: &str) -> Vec<(i64, String)> {
    rows(store, owner)
        .into_iter()
        .map(|(seq, _, data)| (seq, data))
        .collect()
}

fn copies(store: &Store) -> usize {
    store
        .snapshot()
        .unwrap()
        .scan::<KvTable>(Bound::Unbounded, Bound::Unbounded, 100_000)
        .unwrap()
        .iter()
        .filter(|row| {
            row.key
                .as_str()
                .is_some_and(|key| key.starts_with("fork-copy:") || key.starts_with("fork-parent:"))
        })
        .count()
}

struct Hold {
    entered: mpsc::Receiver<()>,
    release: mpsc::Sender<()>,
    _observation: ProjectionObservation,
}

fn hold_after(
    store: &Store,
    committed: impl Fn(&[&'static str], &[(&'static str, Vec<u8>)]) -> bool + Send + Sync + 'static,
) -> Hold {
    let (enter, entered) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Mutex::new(Some(released));
    let _observation = store.observe_projections(move |tables, keys, _, _| {
        if committed(tables, keys)
            && let Some(released) = released.lock().unwrap().take()
        {
            enter.send(()).unwrap();
            released.recv().unwrap();
        }
        true
    });
    Hold {
        entered,
        release,
        _observation,
    }
}

async fn until_committed<F: Future>(mut work: Pin<&mut F>, hold: &Hold) {
    let started = Instant::now();
    loop {
        assert!(futures_util::poll!(work.as_mut()).is_pending());
        if hold.entered.try_recv().is_ok() {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(20));
        ycoding_core::exec::sleep(Duration::from_millis(1)).await;
    }
}

fn child_of(store: &Store, parent: &str) -> session::Id {
    let children = store
        .snapshot()
        .unwrap()
        .scan::<SessionTable>(Bound::Unbounded, Bound::Unbounded, 100)
        .unwrap()
        .into_iter()
        .filter(|row| row.fork_session_id == Some(parent.into()))
        .collect::<Vec<_>>();
    assert_eq!(children.len(), 1);
    session::Id::new(children[0].id.clone()).unwrap()
}

async fn paused_fork(store: &Store, parent: &str) -> session::Id {
    let waiting = copies(store);
    let service = Service::new(store.client());
    let owner = id(parent);
    let hold = hold_after(store, |tables, _| tables.contains(&SessionTable::NAME));
    let mut fork = Box::pin(service.fork(&owner, None));
    until_committed(fork.as_mut(), &hold).await;
    drop(fork);
    drop(service);
    hold.release.send(()).unwrap();
    store.submit(|_| Ok(())).unwrap().await.unwrap();
    let child = child_of(store, parent);
    let copied = content(store, &name(&child)).len();
    assert!(0 < copied && copied < content(store, parent).len());
    assert_eq!(copies(store), waiting + 2);
    child
}

fn stage(owner: &session::Id, target: &str) -> NewEvent {
    NewEvent {
        id: format!("evt_stage_{target}").into(),
        aggregate_id: owner.as_lossless().clone(),
        created: 40,
        type_: "session.revert.staged.1".into(),
        data: parse_json(&format!(
            r#"{{"sessionID":"{}","revert":{{"messageID":"{target}","files":[]}}}}"#,
            owner.as_lossless().to_utf8().unwrap()
        ))
        .unwrap(),
    }
}

async fn undo(service: &Service, owner: &session::Id, target: &str) {
    service.publish(stage(owner, target)).await.unwrap();
    let info = service.get(owner).unwrap().unwrap();
    revert::commit(service, &info, 41).await.unwrap();
}

async fn stop_after_first_undo_batch(store: &Store, owner: &session::Id, target: &str) {
    let service = Service::new(store.client());
    service.publish(stage(owner, target)).await.unwrap();
    let info = service.get(owner).unwrap().unwrap();
    let hold = hold_after(store, unfinished_undo);
    let mut commit = Box::pin(revert::commit(&service, &info, 41));
    until_committed(commit.as_mut(), &hold).await;
    drop(commit);
    drop(service);
    hold.release.send(()).unwrap();
    store.submit(|_| Ok(())).unwrap().await.unwrap();
}

fn unfinished_undo(_: &[&'static str], keys: &[(&'static str, Vec<u8>)]) -> bool {
    let prefix = tuple_key(&[KeyPart::String(&"revert-finish:".into())]);
    keys.iter().any(|(table, primary)| {
        *table == KvTable::NAME && primary.starts_with(&prefix[..prefix.len() - 2])
    })
}

fn name(id: &session::Id) -> String {
    id.as_lossless().to_utf8().unwrap()
}

#[compio::test]
async fn a_long_uncompacted_fork_copies_every_message_in_order() {
    let store = support::store();
    let service = Service::new(store.client());
    fill(&store, PARENT, 1, 6_000);
    let before = content(&store, PARENT);
    let child = service.fork(&id(PARENT), None).await.unwrap().id;
    service.fork_ready(&child, Need::Whole).await.unwrap();
    assert_eq!(content(&store, &name(&child)), before);
    assert_eq!(content(&store, PARENT), before);
    assert_eq!(copies(&store), 0);
}

#[compio::test]
async fn a_paused_copy_lets_other_writes_through_and_keeps_the_newest_messages_ready() {
    let store = support::store();
    fill(&store, PARENT, 1, 1_000);
    let child = paused_fork(&store, PARENT).await;
    let ready = content(&store, &name(&child));
    assert!(ready.len() < 1_000);
    assert_eq!(ready.last(), content(&store, PARENT).last());
    fill(&store, "ses_two", 1, 1);
    fill(&store, PARENT, 1_001, 1_001);
    assert_eq!(copies(&store), 2);
    let service = Service::new(store.client());
    service.fork_ready(&child, Need::Whole).await.unwrap();
    assert_eq!(
        content(&store, &name(&child)),
        content(&store, PARENT)[..1_000]
    );
}

#[compio::test]
async fn a_fork_of_a_paused_fork_has_the_whole_history() {
    let store = support::store();
    fill(&store, PARENT, 1, 1_000);
    let child = paused_fork(&store, PARENT).await;
    let service = Service::new(store.client());
    let grandchild = service.fork(&child, None).await.unwrap().id;
    service.fork_ready(&grandchild, Need::Whole).await.unwrap();
    let expected = content(&store, PARENT);
    assert_eq!(content(&store, &name(&child)), expected);
    assert_eq!(content(&store, &name(&grandchild)), expected);
}

#[compio::test]
async fn an_undo_in_a_paused_fork_brings_nothing_back() {
    let store = support::store();
    fill(&store, PARENT, 1, 1_000);
    let child = paused_fork(&store, PARENT).await;
    let service = Service::new(store.client());
    let owner = name(&child);
    let target = rows(&store, &owner)
        .into_iter()
        .find(|(seq, ..)| *seq == 950)
        .unwrap()
        .1;
    undo(&service, &child, &target).await;
    service.fork_ready(&child, Need::Whole).await.unwrap();
    assert_eq!(content(&store, &owner), content(&store, PARENT)[..949]);
    assert_eq!(content(&store, PARENT).len(), 1_000);
    assert_eq!(copies(&store), 0);
}

#[compio::test]
async fn an_undo_in_the_parent_leaves_a_paused_fork_complete() {
    let store = support::store();
    fill(&store, PARENT, 1, 1_000);
    let before = content(&store, PARENT);
    let child = paused_fork(&store, PARENT).await;
    let service = Service::new(store.client());
    undo(&service, &id(PARENT), "msg_ses_one_000010").await;
    assert_eq!(content(&store, PARENT), before[..9]);
    assert_eq!(content(&store, &name(&child)), before);
}

#[compio::test]
async fn removing_a_paused_fork_or_its_parent_leaves_no_half_history() {
    for remove_parent in [false, true] {
        let store = support::store();
        fill(&store, PARENT, 1, 1_000);
        let before = content(&store, PARENT);
        let child = paused_fork(&store, PARENT).await;
        let service = Service::new(store.client());
        let (gone, kept) = if remove_parent {
            (PARENT.to_owned(), name(&child))
        } else {
            (name(&child), PARENT.to_owned())
        };
        service.remove(&id(&gone)).await.unwrap();
        eventually("the removal finishes by itself", || {
            content(&store, &gone).is_empty() && purges(&store) == 0
        })
        .await;
        assert!(content(&store, &gone).is_empty());
        assert_eq!(content(&store, &kept), before);
        assert!(service.get(&id(&gone)).unwrap().is_none());
        assert_eq!(copies(&store), 0);
    }
}

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[compio::test]
async fn a_paused_copy_and_a_half_finished_undo_survive_a_restart() {
    let home =
        Home(std::env::temp_dir().join(format!("ycoding-fork-restart-{}", std::process::id())));
    std::fs::create_dir_all(&home.0).unwrap();
    let path = home.0.join("core.redb");
    let store = Store::initialize(
        &path,
        Options::core(),
        support::CATALOG,
        Metadata::new([8; 16], 1),
    )
    .unwrap();
    store.submit(support::seed).unwrap().wait().unwrap();
    fill(&store, PARENT, 1, 1_000);
    fill(&store, "ses_two", 1, 2_000);
    let expected = content(&store, PARENT);
    let kept = content(&store, "ses_two")[..4].to_vec();
    let child = paused_fork(&store, PARENT).await;
    store.shutdown().unwrap();

    let store = Store::open(&path, Options::core(), support::CATALOG).unwrap();
    let service = Service::new(store.client());
    service.fork_ready(&child, Need::Whole).await.unwrap();
    assert_eq!(content(&store, &name(&child)), expected);
    drop(service);
    let two = id("ses_two");
    stop_after_first_undo_batch(&store, &two, "msg_ses_two_000005").await;
    let left = content(&store, "ses_two").len();
    assert!(kept.len() < left && left < 2_000);
    store.shutdown().unwrap();

    let store = Store::open(&path, Options::core(), support::CATALOG).unwrap();
    let service = Service::new(store.client());
    let info = service.get(&two).unwrap().unwrap();
    revert::commit(&service, &info, 42).await.unwrap();
    assert_eq!(content(&store, "ses_two"), kept);
    assert!(service.get(&two).unwrap().unwrap().revert.is_none());
    drop(service);
    store.shutdown().unwrap();
}

#[compio::test]
async fn unrelated_stored_values_do_not_count_against_a_fork_or_an_undo() {
    let store = support::store();
    let service = Service::new(store.client());
    fill(&store, PARENT, 1, 20);
    for start in (0..70_000).step_by(5_000) {
        store
            .submit(move |tx| {
                for index in start..start + 5_000 {
                    set_kv(
                        tx,
                        &format!("fork-copyz:{index:06}").into(),
                        &Document::new(JsonValue::Bool(true))?,
                        1,
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
    }
    let child = service.fork(&id(PARENT), None).await.unwrap().id;
    assert_eq!(content(&store, &name(&child)), content(&store, PARENT));
    undo(&service, &id(PARENT), "msg_ses_one_000010").await;
    assert_eq!(content(&store, PARENT).len(), 9);
}

#[compio::test]
async fn a_large_undo_and_a_large_removal_finish_in_bounded_writes() {
    let store = support::store();
    let service = Service::new(store.client());
    fill(&store, PARENT, 1, 12_000);
    let before = content(&store, PARENT);
    undo(&service, &id(PARENT), "msg_ses_one_000100").await;
    assert_eq!(content(&store, PARENT), before[..99]);
    fill(&store, "ses_two", 1, 12_000);
    service.remove(&id("ses_two")).await.unwrap();
    eventually("the removal finishes by itself", || purges(&store) == 0).await;
    assert!(content(&store, "ses_two").is_empty());
    assert_eq!(content(&store, PARENT), before[..99]);
}

#[compio::test]
async fn a_fork_of_a_partly_pruned_session_copies_what_is_left_and_keeps_its_summary() {
    let store = support::store();
    let service = Service::new(store.client());
    let scenario = checkpoint::scenario(&store.client(), &service, "ses_main", 1).await;
    let gone = scenario.ids.first_user.clone();
    store
        .submit(move |tx| {
            tx.delete::<MessageTable>(&tuple_key(&[KeyPart::String(&gone.as_str().into())]))
        })
        .unwrap()
        .await
        .unwrap();
    let child = service.fork(&scenario.session, None).await.unwrap().id;
    let settled = |owner: &session::Id| {
        service
            .transcript(owner)
            .unwrap()
            .into_iter()
            .filter(|message| {
                !matches!(
                    message,
                    session_message::Info::Compaction(
                        session_message::Compaction::Pending(_)
                            | session_message::Compaction::Running(_)
                    )
                )
            })
            .count()
    };
    assert_eq!(settled(&child), settled(&scenario.session));
    assert!(
        ycoding_core::session::history_pruning::checkpoint(&store.snapshot().unwrap(), &child)
            .unwrap()
            .is_some_and(|found| found.text.to_utf8().unwrap().contains(checkpoint::SUMMARY))
    );
    compio::time::timeout(
        Duration::from_secs(5),
        service.fork_ready(&child, Need::Whole),
    )
    .await
    .unwrap()
    .unwrap();
}

#[compio::test]
async fn very_large_messages_can_be_forked_and_undone_whole() {
    let store = support::store();
    let service = Service::new(store.client());
    for seq in 1..=24_i64 {
        store
            .submit(move |tx| {
                reserve_sequence(tx, &PARENT.into(), seq)?;
                MessageTable::insert(
                    tx,
                    &Message {
                        id: format!("msg_large_{seq:02}").into(),
                        session_id: PARENT.into(),
                        type_: "user".into(),
                        seq,
                        time_created: seq,
                        time_updated: seq,
                        data: parse_json(&format!(
                            r#"{{"text":"{}","time":{{"created":{seq}}}}}"#,
                            "large ".repeat(500_000)
                        ))
                        .unwrap(),
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
    }
    let before = content(&store, PARENT);
    let child = service.fork(&id(PARENT), None).await.unwrap().id;
    let deadline = Instant::now() + Duration::from_secs(300);
    while let Err(error) = service.fork_ready(&child, Need::Whole).await {
        assert!(format!("{error:?}").contains("fork_copying"), "{error:?}");
        assert!(Instant::now() < deadline, "the copy did not finish");
    }
    assert!(content(&store, &name(&child)) == before);
    undo(&service, &id(PARENT), "msg_large_03").await;
    assert!(content(&store, PARENT) == before[..2]);
    assert!(content(&store, &name(&child)) == before);
}

#[compio::test]
async fn an_unreadable_message_in_a_long_history_stops_a_fork_or_undo_that_needs_it() {
    let store = support::store();
    let service = Service::new(store.client());
    fill(&store, PARENT, 1, 700);
    store
        .submit(|tx| {
            let row = tuple_key(&[KeyPart::String(&"msg_ses_one_000600".into())]);
            let mut message = tx.get::<MessageTable>(&row)?.unwrap();
            tx.delete::<MessageTable>(&row)?;
            message.data = parse_json(r#"{"unexpected":true}"#).unwrap();
            MessageTable::insert(tx, &message)
        })
        .unwrap()
        .await
        .unwrap();
    let before = content(&store, PARENT);
    let boundary = |seq: usize| session_message::Id::new(format!("msg_ses_one_{seq:06}")).unwrap();
    assert!(service.fork(&id(PARENT), None).await.is_err());
    assert!(matches!(
        revert::plan(&store.client(), &id(PARENT), &boundary(10)),
        Err(revert::Error::NoSnapshot { .. })
    ));
    assert_eq!(content(&store, PARENT), before);
    assert_eq!(copies(&store), 0);
    assert!(service.fork(&id(PARENT), Some(boundary(600))).await.is_ok());
    assert!(revert::plan(&store.client(), &id(PARENT), &boundary(601)).is_ok());
}

async fn eventually(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what}");
        ycoding_core::exec::sleep(Duration::from_millis(20)).await;
    }
}

#[compio::test]
async fn waiting_for_a_fork_on_a_full_disk_ends_with_the_reason_and_the_copy_finishes_by_itself() {
    let store = support::store();
    let free = Arc::new(AtomicU64::new(u64::MAX));
    let reading = free.clone();
    store
        .client()
        .require_free_space(move || Some(reading.load(Ordering::SeqCst)));
    fill(&store, PARENT, 1, 1_000);
    let before = content(&store, PARENT);
    let child = paused_fork(&store, PARENT).await;

    free.store(0, Ordering::SeqCst);
    let service = Service::new(store.client());
    let mut cancelled = Box::pin(service.fork_ready(&child, Need::Context));
    assert!(futures_util::poll!(cancelled.as_mut()).is_pending());
    drop(cancelled);
    let waiting = futures_util::future::join3(
        service.fork_ready(&child, Need::Context),
        service.fork_ready(&child, Need::Context),
        service.fork_ready(&child, Need::Whole),
    );
    let (first, second, whole) = ycoding_core::exec::timeout(Duration::from_secs(9), waiting)
        .await
        .expect("a full disk must not hold the Session");
    for outcome in [first, second, whole] {
        assert!(matches!(outcome, Err(ycoding_store::Error::DiskFull)));
    }

    free.store(u64::MAX, Ordering::SeqCst);
    eventually("the copy goes on when space returns", || {
        copies(&store) == 0
    })
    .await;
    assert_eq!(content(&store, &name(&child)), before);
}

#[compio::test]
async fn a_fork_whose_caller_goes_away_is_completed_by_the_running_service() {
    let store = support::store();
    fill(&store, PARENT, 1, 1_000);
    fill(&store, "ses_two", 1, 900);
    let expected = [PARENT, "ses_two"].map(|parent| content(&store, parent));
    let service = Service::new(store.client());
    for parent in [PARENT, "ses_two"] {
        let owner = id(parent);
        let hold = hold_after(&store, |tables, _| tables.contains(&SessionTable::NAME));
        let mut fork = Box::pin(service.fork(&owner, None));
        until_committed(fork.as_mut(), &hold).await;
        drop(fork);
        hold.release.send(()).unwrap();
    }
    eventually("both forks are completed without another request", || {
        copies(&store) == 0
    })
    .await;
    for (parent, expected) in [PARENT, "ses_two"].into_iter().zip(expected) {
        let child = child_of(&store, parent);
        assert_eq!(content(&store, &name(&child)), expected);
        assert_eq!(content(&store, parent), expected);
    }
}

#[compio::test]
async fn an_undo_whose_caller_goes_away_is_completed_by_the_running_service() {
    let store = support::store();
    fill(&store, PARENT, 1, 2_000);
    let kept = content(&store, PARENT)[..4].to_vec();
    let owner = id(PARENT);
    let service = Service::new(store.client());
    service
        .publish(stage(&owner, "msg_ses_one_000005"))
        .await
        .unwrap();
    let info = service.get(&owner).unwrap().unwrap();
    let hold = hold_after(&store, unfinished_undo);
    let mut commit = Box::pin(revert::commit(&service, &info, 41));
    until_committed(commit.as_mut(), &hold).await;
    drop(commit);
    assert!(content(&store, PARENT).len() > kept.len());
    hold.release.send(()).unwrap();
    eventually("the undo is completed without another request", || {
        service.get(&owner).unwrap().unwrap().revert.is_none()
    })
    .await;
    assert_eq!(content(&store, PARENT), kept);
}

fn purges(store: &Store) -> usize {
    values(store, |key| key.starts_with("session-purge:"))
}

fn values(store: &Store, matches: impl Fn(&str) -> bool) -> usize {
    store
        .snapshot()
        .unwrap()
        .scan::<KvTable>(Bound::Unbounded, Bound::Unbounded, 200_000)
        .unwrap()
        .iter()
        .filter(|row| row.key.as_str().is_some_and(&matches))
        .count()
}

fn recalled(store: &Store) -> usize {
    values(store, |key| key.starts_with("session-recall:"))
}

async fn recall_and_wait(store: &Store, owner: &'static str, recalled: i64, waiting: i64) {
    for start in (0..recalled).step_by(BATCH) {
        store
            .submit(move |tx| {
                for index in start..(start + BATCH as i64).min(recalled) {
                    let after = if index < 5 { 3 } else { 10 + index };
                    set_kv(
                        tx,
                        &format!(r#"session-recall:"{owner}":"msg_recall_{index:06}""#).into(),
                        &Document::new(
                            parse_json(&format!(
                                r#"{{"after":{after},"location":"here","blocks":[]}}"#
                            ))
                            .unwrap(),
                        )?,
                        1,
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
    }
    for start in (0..waiting).step_by(BATCH) {
        store
            .submit(move |tx| {
                for index in start..(start + BATCH as i64).min(waiting) {
                    PendingTable::insert(
                        tx,
                        &Pending {
                            id: format!("msg_waiting_{owner}_{index:06}").into(),
                            session_id: owner.into(),
                            type_: "synthetic".into(),
                            data: parse_json(r#"{"text":"queued"}"#).unwrap(),
                            delivery: Some("queue".into()),
                            admitted_seq: 1_000 + index,
                            time_created: 1,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
    }
}

#[compio::test]
async fn an_undo_with_tens_of_thousands_of_recalled_and_waiting_entries_finishes_in_small_writes() {
    const RECALLED: i64 = 24_000;
    const WAITING: i64 = 12_000;
    let store = support::store();
    fill(&store, PARENT, 1, 600);
    let before = content(&store, PARENT);
    recall_and_wait(&store, PARENT, RECALLED, WAITING).await;
    let largest = Arc::new(AtomicU64::new(0));
    let measured = largest.clone();
    let _observed = store.observe_projections(move |_, keys, _, _| {
        let removed = keys
            .iter()
            .filter(|(table, _)| {
                [MessageTable::NAME, PendingTable::NAME, KvTable::NAME].contains(table)
            })
            .count();
        measured.fetch_max(removed as u64, Ordering::SeqCst);
        true
    });
    let service = Service::new(store.client());
    undo(&service, &id(PARENT), "msg_ses_one_000010").await;
    assert_eq!(content(&store, PARENT), before[..9]);
    assert_eq!(recalled(&store), 5);
    assert!(
        store
            .snapshot()
            .unwrap()
            .scan::<PendingTable>(Bound::Unbounded, Bound::Unbounded, 1)
            .unwrap()
            .is_empty()
    );
    let largest = largest.load(Ordering::SeqCst);
    assert!(largest <= 510, "one write changed {largest} entries");
}

async fn written_files(store: &Store, owner: &'static str, count: i64) {
    for start in (1..=count).step_by(BATCH) {
        store
            .submit(move |tx| {
                let end = count.min(start + BATCH as i64 - 1);
                reserve_sequence(tx, &owner.into(), end)?;
                for seq in start..=end {
                    let id = format!("msg_{owner}_{seq:06}");
                    MessageTable::insert(
                        tx,
                        &Message {
                            id: id.as_str().into(),
                            session_id: owner.into(),
                            type_: "assistant".into(),
                            seq,
                            time_created: seq,
                            time_updated: seq,
                            data: parse_json(&format!(
                                r#"{{"time":{{"created":{seq},"completed":{seq}}},"agent":"build","model":{{"id":"model","providerID":"provider"}},"content":[{{"type":"tool","id":"call_{seq}","name":"write","time":{{"created":{seq},"completed":{seq}}},"state":{{"status":"completed","input":{{"path":"file-{seq}"}},"content":[],"structured":{{}}}}}}]}}"#
                            ))
                            .unwrap(),
                        },
                    )?;
                    AdmissionReceiptTable::insert(
                        tx,
                        &AdmissionReceipt {
                            id: id.into(),
                            session_id: owner.into(),
                            type_: "synthetic".into(),
                            delivery: Some("steer".into()),
                            admitted_seq: seq,
                            time_created: seq,
                            text_digest: None,
                            input_origin: None,
                            coordination_group_id: None,
                            notice_source: None,
                            notice_group_id: None,
                            notice_member_session_id: None,
                            notice_member_sequence: None,
                            caused_by: None,
                            goal_decision: None,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
    }
}

fn left_of(store: &Store, owner: &str) -> [usize; 4] {
    let snapshot = store.snapshot().unwrap();
    [
        content(store, owner).len(),
        snapshot
            .scan::<PendingTable>(Bound::Unbounded, Bound::Unbounded, 100_000)
            .unwrap()
            .iter()
            .filter(|row| row.session_id == owner.into())
            .count(),
        snapshot
            .scan::<AdmissionReceiptTable>(Bound::Unbounded, Bound::Unbounded, 100_000)
            .unwrap()
            .iter()
            .filter(|row| row.session_id == owner.into())
            .count(),
        values(store, |key| {
            key.contains(owner) && !key.starts_with("session-deleted:")
        }),
    ]
}

#[compio::test]
async fn a_removal_whose_caller_goes_away_clears_a_long_working_session_completely() {
    const FILES: i64 = 12_000;
    const RECALLED: i64 = 24_000;
    const WAITING: i64 = 12_000;
    let store = support::store();
    written_files(&store, "ses_two", FILES).await;
    recall_and_wait(&store, "ses_two", RECALLED, WAITING).await;
    written_files(&store, PARENT, 40).await;
    recall_and_wait(&store, PARENT, 30, 20).await;
    let kept = left_of(&store, PARENT);
    let before = left_of(&store, "ses_two");
    assert_eq!(
        before[..3],
        [FILES, WAITING, FILES].map(|count| count as usize)
    );
    assert!(before[3] >= (FILES + RECALLED) as usize);

    let service = Service::new(store.client());
    let owner = id("ses_two");
    let hold = hold_after(&store, |tables, _| tables.contains(&SessionTable::NAME));
    let mut removal = Box::pin(service.remove(&owner));
    until_committed(removal.as_mut(), &hold).await;
    drop(removal);
    assert!(service.get(&owner).unwrap().is_none());
    assert_eq!(purges(&store), 1);
    hold.release.send(()).unwrap();

    eventually("the removal finishes by itself", || {
        left_of(&store, "ses_two") == [0; 4]
    })
    .await;
    assert_eq!(left_of(&store, PARENT), kept);
}

#[compio::test]
async fn a_removal_interrupted_by_a_stop_is_finished_by_the_next_service() {
    let store = support::store();
    written_files(&store, "ses_two", 9_000).await;
    recall_and_wait(&store, "ses_two", 9_000, 9_000).await;
    store
        .submit(|tx| ycoding_store::session::delete(tx, &"ses_two".into()))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(purges(&store), 1);
    assert_ne!(left_of(&store, "ses_two")[..3], [0; 3]);

    let service = Service::new(store.client());
    eventually("the next service finishes the removal", || {
        purges(&store) == 0 && left_of(&store, "ses_two")[..3] == [0; 3]
    })
    .await;
    assert!(service.get(&id("ses_two")).unwrap().is_none());
}

const LONG: i64 = 3_000;
const MALFORMED: i64 = 700;

fn instructions(store: &Store, owner: &'static str) {
    for start in (1..=LONG).step_by(BATCH) {
        store
            .submit(move |tx| {
                reserve_sequence(tx, &owner.into(), start)?;
                for seq in start..(start + BATCH as i64).min(LONG + 1) {
                    let data = match seq {
                        MALFORMED => "null".into(),
                        _ => format!(
                            r#"{{"sessionID":"{owner}","delta":{{"core/key":"{seq:064x}"}}}}"#
                        ),
                    };
                    EventTable::insert(
                        tx,
                        &Event {
                            id: format!("evt_{owner}_{seq:06}").into(),
                            aggregate_id: owner.into(),
                            seq,
                            created: seq,
                            type_: "session.instructions.updated.2".into(),
                            data: parse_json(&data).unwrap(),
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    }
    store
        .submit(move |tx| {
            reserve_sequence(tx, &owner.into(), LONG + 1)?;
            MessageTable::insert(
                tx,
                &Message {
                    id: "msg_after_instructions".into(),
                    session_id: owner.into(),
                    type_: "user".into(),
                    seq: LONG + 1,
                    time_created: 1,
                    time_updated: 1,
                    data: parse_json(r#"{"text":"hello","time":{"created":1}}"#).unwrap(),
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn notices(store: &Store, owner: &str) -> usize {
    let owner = owner.into();
    store
        .snapshot()
        .unwrap()
        .scan::<TranscriptRowTable>(
            Bound::Included(&transcript_row_key(&owner, NOTICE, i64::MIN)),
            Bound::Included(&transcript_row_key(&owner, NOTICE, i64::MAX)),
            100_000,
        )
        .unwrap()
        .len()
}

#[compio::test]
async fn a_fork_with_thousands_of_instruction_notices_prepares_them_in_small_writes_and_after_a_restart()
 {
    let home =
        Home(std::env::temp_dir().join(format!("ycoding-fork-notices-{}", std::process::id())));
    std::fs::create_dir_all(&home.0).unwrap();
    let path = home.0.join("core.redb");
    let store = Store::initialize(
        &path,
        Options::core(),
        support::CATALOG,
        Metadata::new([9; 16], 1),
    )
    .unwrap();
    store.submit(support::seed).unwrap().wait().unwrap();
    instructions(&store, PARENT);
    let sizes = Arc::new(Mutex::new(Vec::new()));
    let measured = sizes.clone();
    let observed = store.observe_projections(move |_, keys, _, _| {
        let rows = keys
            .iter()
            .filter(|(table, _)| *table == TranscriptRowTable::NAME)
            .count();
        measured.lock().unwrap().push(rows);
        true
    });
    let service = Service::new(store.client());
    let child = service.fork(&id(PARENT), None).await.unwrap().id;
    service.fork_ready(&child, Need::Context).await.unwrap();
    let state = service
        .rebuild_instruction_state(&child)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        state.current_values.value(),
        &parse_json(&format!(r#"{{"core/key":"{LONG:064x}"}}"#)).unwrap()
    );
    drop(observed);
    drop(service);
    store.shutdown().unwrap();

    let store = Store::open(&path, Options::core(), support::CATALOG).unwrap();
    let service = Service::new(store.client());
    let expected = LONG as usize - 2;
    eventually("every readable notice is prepared", || {
        let sent = Instant::now();
        store.submit(|_| Ok(())).unwrap().wait().unwrap();
        assert!(
            sent.elapsed() < Duration::from_secs(1),
            "a foreground write waited for the notices"
        );
        notices(&store, &name(&child)) == expected
    })
    .await;
    let largest = sizes.lock().unwrap().iter().copied().max().unwrap();
    assert!(largest <= 201, "one write prepared {largest} rows");
    drop(service);
    store.shutdown().unwrap();
}
