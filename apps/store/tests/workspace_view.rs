use std::{
    collections::BTreeMap,
    ops::Bound,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use ycoding_schema::LosslessString;
use ycoding_store::{
    KeyPart, Metadata, Options, Snapshot, Store,
    analytics::facts,
    native::{self, DatabaseKind},
    project, session, tuple_key, workspace_view,
};

struct Root(PathBuf);
impl Root {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "ycoding-workspace-view-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn file(&self) -> PathBuf {
        self.0.join("core.redb")
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn create(root: &Root) -> Store {
    Store::initialize(
        root.file(),
        Options::core(),
        native::catalog(DatabaseKind::Core),
        Metadata::new([71; 16], 1),
    )
    .unwrap()
}

fn project_row(id: &str, worktree: &str, name: Option<&str>) -> project::Project {
    project::Project {
        id: id.into(),
        worktree: worktree.into(),
        vcs: None,
        name: name.map(Into::into),
        icon_url: None,
        icon_url_override: None,
        icon_color: None,
        time_created: 1,
        time_updated: 1,
        time_initialized: None,
        sandboxes: vec![],
        commands: None,
    }
}

fn session_row(
    id: &str,
    project: &str,
    directory: &str,
    workspace: Option<&str>,
) -> session::Session {
    session::Session {
        id: id.into(),
        project_id: project.into(),
        workspace_id: workspace.map(Into::into),
        parent_id: None,
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: directory.into(),
        path: None,
        title: "synthetic".into(),
        cost: 0.0,
        tokens_input: 0,
        tokens_output: 0,
        tokens_reasoning: 0,
        tokens_cache_read: 0,
        tokens_cache_write: 0,
        revert: None,
        permission: None,
        autonomy: None,
        autonomy_revision: 0,
        orchestration_revision: 0,
        agent: None,
        model: None,
        profile_binding: None,
        daybreak: None,
        time_created: 1,
        time_updated: 1,
        time_archived: None,
        time_removed: None,
        time_active: None,
        time_pinned: None,
        time_suspended: None,
        usage_pruned_through: None,
        origin: None,
        scope: "bound".into(),
    }
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self, bound: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % bound
    }
}

const PROJECTS: [&str; 3] = ["prj_a", "prj_b", "global"];
const DIRECTORIES: [&str; 4] = ["/w/one", "/w/two", "/w/three/./x", "/w/three/y/.."];
const WORKSPACES: [Option<&str>; 3] = [None, Some("wrk_a"), Some("wrk_b")];

fn worktree(project: &str) -> &'static str {
    if project == "global" { "/" } else { "/w/root" }
}

fn seed(store: &Store) {
    store
        .submit(|tx| {
            for id in PROJECTS {
                project::ProjectTable::put(tx, &project_row(id, worktree(id), None))?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn step(store: &Store, random: &mut Lcg, round: u64) {
    let id = format!("ses_{:02}", random.next(24));
    let project = PROJECTS[random.next(3) as usize];
    let directory = DIRECTORIES[random.next(4) as usize];
    let workspace = WORKSPACES[random.next(3) as usize];
    let action = random.next(10);
    let name = format!("name-{}", random.next(3));
    let extra = format!("/w/extra/{}", random.next(3));
    store
        .submit(move |tx| {
            match action {
                0..=4 => {
                    session::SessionTable::put(
                        tx,
                        &session::Session {
                            time_updated: round as i64,
                            ..session_row(&id, project, directory, workspace)
                        },
                    )?;
                }
                5 | 6 => {
                    session::delete(tx, &LosslessString::from(id.as_str()))?;
                }
                7 => {
                    project::ProjectTable::put(
                        tx,
                        &project_row(project, worktree(project), Some(&name)),
                    )?;
                }
                8 => {
                    project::DirectoryTable::put(
                        tx,
                        &project::Directory {
                            project_id: project.into(),
                            directory: extra.as_str().into(),
                            type_: None,
                            strategy: None,
                            time_created: 1,
                        },
                    )?;
                }
                _ => {
                    tx.delete::<project::DirectoryTable>(&tuple_key(&[
                        KeyPart::String(&LosslessString::from(project)),
                        KeyPart::String(&LosslessString::from(extra.as_str())),
                    ]))?;
                }
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn clean(directory: &str) -> String {
    let mut parts: Vec<&str> = vec![];
    for part in directory.split('/').filter(|part| !part.is_empty()) {
        match part {
            "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

type Entry = (String, String, Option<String>);
type Counts = (i64, i64, Option<String>);

fn oracle(snapshot: &Snapshot) -> BTreeMap<Entry, Counts> {
    let mut expected: BTreeMap<Entry, Counts> = BTreeMap::new();
    let projects = snapshot
        .scan::<project::ProjectTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap();
    let text = |value: &LosslessString| value.to_utf8().unwrap();
    let name = |project: &str, directory: &str| {
        projects
            .iter()
            .find(|row| text(&row.id) == project)
            .and_then(|row| row.name.as_ref().map(text))
            .unwrap_or_else(|| directory.rsplit('/').next().unwrap().to_string())
    };
    let mut add =
        |project: &str, directory: &str, workspace: Option<String>, sessions, declared| {
            let entry = expected
                .entry((project.into(), directory.into(), workspace))
                .or_insert((0, 0, Some(name(project, directory))));
            entry.0 += sessions;
            entry.1 += declared;
        };
    for row in &projects {
        if text(&row.id) != "global" && text(&row.worktree) != "/" {
            add(&text(&row.id), &clean(&text(&row.worktree)), None, 0, 1);
        }
    }
    for row in snapshot
        .scan::<project::DirectoryTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap()
    {
        add(
            &text(&row.project_id),
            &clean(&text(&row.directory)),
            None,
            0,
            1,
        );
    }
    for row in snapshot
        .scan::<session::SessionTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap()
    {
        add(
            &text(&row.project_id),
            &clean(&text(&row.directory)),
            row.workspace_id.as_ref().map(text),
            1,
            0,
        );
    }
    expected
}

fn view(snapshot: &Snapshot, sessions_only: bool) -> BTreeMap<Entry, Counts> {
    workspace_view::list(snapshot, sessions_only)
        .unwrap()
        .into_iter()
        .map(|row| {
            assert_eq!(
                row.id,
                workspace_view::view_id(&row.project_id, &row.directory, row.workspace_id.as_ref())
            );
            (
                (
                    row.project_id.to_utf8().unwrap(),
                    row.directory.to_utf8().unwrap(),
                    row.workspace_id.map(|id| id.to_utf8().unwrap()),
                ),
                (
                    row.sessions,
                    row.declared,
                    row.name.map(|name| name.to_utf8().unwrap()),
                ),
            )
        })
        .collect()
}

fn assert_matches_sources(store: &Store) {
    let snapshot = store.snapshot().unwrap();
    let expected = oracle(&snapshot);
    assert_eq!(view(&snapshot, false), expected, "full view");
    let sessions_only = expected
        .iter()
        .filter(|(_, counts)| counts.0 > 0)
        .map(|(key, counts)| (key.clone(), counts.clone()))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(view(&snapshot, true), sessions_only, "sessions index");
    let contributing = snapshot
        .scan::<session::SessionTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap()
        .len()
        + snapshot
            .scan::<project::DirectoryTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap()
            .len()
        + snapshot
            .scan::<project::ProjectTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap()
            .iter()
            .filter(|row| {
                row.id.to_utf8().unwrap() != "global" && row.worktree.to_utf8().unwrap() != "/"
            })
            .count();
    let shadows = snapshot
        .scan::<workspace_view::SourceTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap()
        .len();
    assert_eq!(
        shadows, contributing,
        "no orphaned or missing shadow entries"
    );
}

fn catch_up(store: &Store) -> usize {
    let client = store.client();
    let mut batches = 0;
    loop {
        let consumed = workspace_view::consume(&client).unwrap();
        batches += 1;
        if consumed.position.behind() == 0 {
            return batches;
        }
    }
}

fn dump(store: &Store) -> Vec<String> {
    let snapshot = store.snapshot().unwrap();
    let mut rows = workspace_view::list(&snapshot, false)
        .unwrap()
        .into_iter()
        .map(|row| format!("{row:?}"))
        .collect::<Vec<_>>();
    rows.extend(
        snapshot
            .scan::<workspace_view::SourceTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
            .unwrap()
            .into_iter()
            .map(|row| format!("{row:?}")),
    );
    rows
}

#[test]
fn source_writes_commit_without_touching_the_view_and_report_behind() {
    let root = Root::new("paused");
    let store = create(&root);
    let touched = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let observed = touched.clone();
    let _observation = store.client().observe_commits(move |tables| {
        observed.lock().unwrap().extend_from_slice(tables);
        true
    });
    seed(&store);
    let mut random = Lcg(7);
    for round in 0..120 {
        step(&store, &mut random, round);
    }
    assert!(store.drain_observers(std::time::Duration::from_secs(5)));
    let tables = touched.lock().unwrap().clone();
    assert!(!tables.is_empty());
    assert!(
        tables
            .iter()
            .all(|name| !name.starts_with("workspace_view")),
        "source writes touched a view table: {tables:?}"
    );
    let snapshot = store.snapshot().unwrap();
    assert!(workspace_view::list(&snapshot, false).unwrap().is_empty());
    let position = workspace_view::position(&snapshot).unwrap();
    assert_eq!(position.cursor, 0);
    assert!(position.behind() >= 90, "{position:?}");
    store.shutdown().unwrap();
}

#[test]
fn catch_up_matches_full_scan_oracle_and_replay_and_rebuild_are_identical() {
    let root = Root::new("oracle");
    let store = create(&root);
    seed(&store);
    let mut random = Lcg(11);
    for round in 0..400 {
        step(&store, &mut random, round);
        if round % 97 == 0 {
            catch_up(&store);
            assert_matches_sources(&store);
        }
    }
    let behind = workspace_view::position(&store.snapshot().unwrap())
        .unwrap()
        .behind();
    assert!(behind > 0);
    assert!(catch_up(&store) >= 1);
    assert_matches_sources(&store);
    let settled = dump(&store);
    let replay = workspace_view::consume(&store.client()).unwrap();
    assert!(!replay.changed && replay.position.behind() == 0);
    assert_eq!(dump(&store), settled, "replaying nothing changes nothing");
    workspace_view::reset(&store.client()).unwrap();
    assert!(dump(&store).is_empty());
    catch_up(&store);
    assert_matches_sources(&store);
    assert_eq!(
        dump(&store),
        settled,
        "cold rebuild equals incremental result"
    );
    store.shutdown().unwrap();
}

#[test]
fn cold_workspace_recovers_a_retired_prefix_and_post_reset_writes() {
    use ycoding_store::TableSpec;
    let root = Root::new("retired");
    let store = create(&root);
    seed(&store);
    catch_up(&store);
    store
        .submit(|tx| {
            for fact in tx.scan::<facts::FactTable>(Bound::Unbounded, Bound::Unbounded, 100)? {
                tx.delete::<facts::FactTable>(&facts::FactTable::primary_key(&fact))?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    workspace_view::reset(&store.client()).unwrap();
    store
        .submit(|tx| project::ProjectTable::put(tx, &project_row("prj_new", "/new", None)))
        .unwrap()
        .wait()
        .unwrap();
    workspace_view::consume(&store.client()).unwrap();
    store.shutdown().unwrap();
    let store = Store::open(
        root.file(),
        Options::core(),
        native::catalog(DatabaseKind::Core),
    )
    .unwrap();
    catch_up(&store);
    assert_matches_sources(&store);
    store.shutdown().unwrap();
}

#[test]
fn caught_up_views_do_not_need_background_writer_capacity() {
    use std::{sync::mpsc, time::Duration};
    use ycoding_store::{Error, usage_cells};

    let store = Store::disposable(
        Options {
            queue_capacity: 1,
            ..Options::core()
        },
        native::catalog(DatabaseKind::Core),
        Metadata::new([72; 16], 1),
    )
    .unwrap();
    seed(&store);
    catch_up(&store);
    assert_eq!(usage_cells::consume(&store).unwrap().position.behind(), 0);
    assert!((0..4).any(|_| usage_cells::maintain(&store).unwrap()));
    let (entered, parked) = mpsc::sync_channel(1);
    let (release, gate) = mpsc::sync_channel(1);
    let blocker = store
        .submit(move |_| {
            entered.send(()).unwrap();
            gate.recv_timeout(Duration::from_secs(10))
                .map_err(|_| Error::Rejected("writer gate expired"))
        })
        .unwrap();
    parked.recv_timeout(Duration::from_secs(5)).unwrap();
    let queued = store.submit_background(|_| Ok(())).unwrap();
    assert!(matches!(
        store.submit_background(|_| Ok(())),
        Err(Error::QueueFull)
    ));
    let workspace = workspace_view::consume(&store);
    let usage = usage_cells::consume(&store);
    release.send(()).unwrap();
    blocker.wait().unwrap();
    queued.wait().unwrap();
    store.shutdown().unwrap();

    for result in [workspace, usage] {
        let consumed = result.expect("caught-up view queued a write");
        assert!(!consumed.changed);
        assert_eq!(consumed.position.cursor, 3);
        assert_eq!(consumed.position.behind(), 0);
    }
}

#[test]
fn event_consumer_cannot_checkpoint_past_a_missing_journal_fact() {
    let root = Root::new("event-gap");
    let store = create(&root);
    let name = "test_events";
    facts::ensure_consumer(&store, name).unwrap();
    seed(&store);
    let batch = facts::read_event_batch(&store.snapshot().unwrap(), name, 64).unwrap();
    assert!(batch.events.is_empty());
    assert_eq!(batch.last_sequence, 3);
    assert!(
        store
            .submit(|tx| tx.delete::<facts::FactTable>(&tuple_key(&[KeyPart::I64(2)])))
            .unwrap()
            .wait()
            .unwrap()
    );
    let snapshot = store.snapshot().unwrap();
    assert_eq!(facts::retained_floor(&snapshot).unwrap(), 0);
    assert!(matches!(
        facts::read_event_batch(&snapshot, name, 64),
        Err(ycoding_store::Error::Incompatible(_))
    ));
    assert_eq!(facts::position(&snapshot, name).unwrap().cursor, 0);
    drop(snapshot);
    store.shutdown().unwrap();
}

#[test]
fn future_consumer_checkpoint_rejects_the_whole_transaction() {
    let root = Root::new("future-cursor");
    let store = create(&root);
    let name = "test_events";
    seed(&store);
    let initial = facts::ensure_consumer(&store, name).unwrap();
    facts::advance_consumer(&store, name, initial.high_water).unwrap();
    let before = facts::position(&store.snapshot().unwrap(), name).unwrap();
    let result = store
        .submit(move |tx| {
            project::ProjectTable::insert(tx, &project_row("prj_new", "/new", None))?;
            let _ = facts::advance_consumer_tx(tx, name, before.high_water + 2);
            Ok(())
        })
        .unwrap()
        .wait();
    assert!(
        result.is_err(),
        "future checkpoint and sibling mutation committed"
    );
    assert_eq!(
        facts::position(&store.snapshot().unwrap(), name).unwrap(),
        before
    );
    assert!(facts::advance_consumer(&store, name, before.high_water + 1).is_err());
    facts::advance_consumer(&store, name, before.high_water).unwrap();
    assert_eq!(
        facts::position(&store.snapshot().unwrap(), name).unwrap(),
        before
    );
    store.shutdown().unwrap();
}

#[test]
fn retirement_uses_both_durable_cursors_and_respects_snapshots_and_backup() {
    use ycoding_store::{TableSpec, backup, usage_cells};
    let journal_bytes = |rows: &[facts::Fact]| {
        rows.iter()
            .map(|row| {
                facts::FactTable::primary_key(row).len()
                    + facts::FactTable::encode(row).unwrap().len()
            })
            .sum::<usize>()
    };
    let root = Root::new("retirement");
    let store = create(&root);
    seed(&store);
    store
        .submit(|tx| {
            for n in 0..170 {
                session::SessionTable::put(
                    tx,
                    &session_row(&format!("sess_{n}"), "prj_a", "/journal", None),
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let pinned = store.snapshot().unwrap();
    let high = facts::position(&pinned, workspace_view::CONSUMER)
        .unwrap()
        .high_water;
    assert_eq!(high, 173);
    while usage_cells::consume(&store).unwrap().position.behind() > 0 {}
    assert_eq!(
        facts::retire_batch(&store, 1, None, |_| panic!("missing cursor")).unwrap(),
        facts::Retirement::Idle
    );
    assert!(!backup::path(&root.file()).exists());
    assert_eq!(workspace_view::consume(&store).unwrap().position.cursor, 64);
    assert!(matches!(
        facts::retire_batch(&store, 2, None, |_| Ok(0)).unwrap(),
        facts::Retirement::Blocked { .. }
    ));
    assert_eq!(
        facts::retained_floor(&store.snapshot().unwrap()).unwrap(),
        0
    );
    let client = store.client();
    assert_eq!(
        facts::retire_batch(&store, 3, None, |_| {
            client
                .submit(|tx| facts::rewind(tx, workspace_view::CONSUMER))?
                .wait()?;
            Ok(u64::MAX)
        })
        .unwrap(),
        facts::Retirement::Idle
    );
    assert_eq!(
        facts::retained_floor(&store.snapshot().unwrap()).unwrap(),
        0
    );
    assert_eq!(workspace_view::consume(&store).unwrap().position.cursor, 64);
    store
        .submit(|tx| tx.put::<facts::BackfillTable>(&facts::Backfill::default()))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        facts::retire_batch(&store, 3, None, |_| panic!("seeding")).unwrap(),
        facts::Retirement::Idle
    );
    assert_eq!(
        facts::retained_floor(&store.snapshot().unwrap()).unwrap(),
        0
    );
    store
        .submit(|tx| tx.delete::<facts::BackfillTable>(&[]).map(drop))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        facts::retire_batch(&store, 3, None, |_| panic!("sealed")).unwrap(),
        facts::Retirement::Retired(64)
    );
    assert_eq!(
        facts::page(&store.snapshot().unwrap(), 0, 1).unwrap()[0].sequence,
        65
    );
    let before = facts::page(&pinned, 0, 200).unwrap();
    let after = facts::page(&store.snapshot().unwrap(), 0, 200).unwrap();
    assert_eq!(before.len(), 173);
    assert_eq!(after, before[64..]);
    assert_eq!(
        journal_bytes(&before) - journal_bytes(&before[..64]),
        journal_bytes(&after)
    );
    println!(
        "journal rows and encoded key/value bytes: {} rows / {} bytes before, {} rows / {} bytes after first retirement",
        before.len(),
        journal_bytes(&before),
        after.len(),
        journal_bytes(&after)
    );
    drop(pinned);
    catch_up(&store);
    assert_matches_sources(&store);
    assert_eq!(
        facts::retire_batch(&store, 4, None, |_| panic!("sealed")).unwrap(),
        facts::Retirement::Retired(100)
    );
    assert_eq!(
        facts::retire_batch(&store, 5, None, |_| panic!("sealed")).unwrap(),
        facts::Retirement::Retired(9)
    );
    assert!(
        facts::page(&store.snapshot().unwrap(), 0, 1)
            .unwrap()
            .is_empty()
    );
    store
        .submit(|tx| facts::rewind(tx, workspace_view::CONSUMER))
        .unwrap()
        .wait()
        .unwrap();
    assert!(workspace_view::rebuilding(&store.snapshot().unwrap()).unwrap());
    workspace_view::consume(&store).unwrap();
    store.shutdown().unwrap();
    let store = Store::open(
        root.file(),
        Options::core(),
        native::catalog(DatabaseKind::Core),
    )
    .unwrap();
    store
        .submit(|tx| session::delete(tx, &"sess_13".into()).map(drop))
        .unwrap()
        .wait()
        .unwrap();
    catch_up(&store);
    assert_matches_sources(&store);
    let snap = store.snapshot().unwrap();
    assert!(!workspace_view::rebuilding(&snap).unwrap());
    assert_eq!(workspace_view::position(&snap).unwrap().cursor, high + 1);
    assert_eq!(facts::retained_floor(&snap).unwrap(), high);
    assert_eq!(usage_cells::position(&snap).unwrap().behind(), 1);
    drop(snap);
    assert_eq!(
        facts::retire_batch(&store, 6, None, |_| panic!("lagging Usage")).unwrap(),
        facts::Retirement::Idle
    );
    while usage_cells::consume(&store).unwrap().position.behind() != 0 {}
    assert_eq!(
        facts::retire_batch(&store, 7, None, |_| panic!("sealed")).unwrap(),
        facts::Retirement::Retired(1)
    );
    store.shutdown().unwrap();
}

#[test]
fn restart_mid_catch_up_neither_loses_nor_repeats_changes() {
    let uninterrupted = {
        let root = Root::new("uninterrupted");
        let store = create(&root);
        seed(&store);
        let mut random = Lcg(23);
        for round in 0..300 {
            step(&store, &mut random, round);
        }
        catch_up(&store);
        let result = dump(&store);
        store.shutdown().unwrap();
        result
    };
    let root = Root::new("restarted");
    let store = create(&root);
    seed(&store);
    let mut random = Lcg(23);
    for round in 0..300 {
        step(&store, &mut random, round);
    }
    let mut partial = Vec::new();
    for _ in 0..3 {
        let consumed = workspace_view::consume(&store.client()).unwrap();
        assert!(consumed.position.behind() > 0);
        partial.push(consumed.position.cursor);
    }
    assert!(partial.windows(2).all(|pair| pair[0] < pair[1]));
    store.shutdown().unwrap();
    let store = Store::open(
        root.file(),
        Options::core(),
        native::catalog(DatabaseKind::Core),
    )
    .unwrap();
    let resumed = workspace_view::position(&store.snapshot().unwrap()).unwrap();
    assert_eq!(resumed.cursor, *partial.last().unwrap());
    catch_up(&store);
    assert_matches_sources(&store);
    assert_eq!(dump(&store), uninterrupted);
    store.shutdown().unwrap();
}

#[test]
fn a_batch_that_fails_midway_leaves_view_and_cursor_untouched() {
    let root = Root::new("failed");
    let store = create(&root);
    seed(&store);
    let mut random = Lcg(5);
    for round in 0..40 {
        step(&store, &mut random, round);
    }
    workspace_view::consume(&store.client()).unwrap();
    let before = dump(&store);
    let position = workspace_view::position(&store.snapshot().unwrap()).unwrap();
    for round in 40..60 {
        step(&store, &mut random, round);
    }
    let behind = workspace_view::position(&store.snapshot().unwrap()).unwrap();
    let failure = facts::consume(&store.client(), workspace_view::CONSUMER, 64, |tx, fact| {
        tx.put::<workspace_view::ViewTable>(&workspace_view::View {
            id: "wsp_poison".into(),
            project_id: "prj_a".into(),
            directory: "/poison".into(),
            workspace_id: None,
            name: None,
            sessions: 1,
            declared: 0,
        })?;
        if fact.sequence % 7 == 0 {
            return Err(ycoding_store::Error::Rejected("injected failure"));
        }
        Ok(true)
    });
    assert!(failure.is_err());
    assert_eq!(dump(&store), before);
    let after = workspace_view::position(&store.snapshot().unwrap()).unwrap();
    assert_eq!(after.cursor, position.cursor);
    assert_eq!(after.high_water, behind.high_water);
    catch_up(&store);
    assert_matches_sources(&store);
    store.shutdown().unwrap();
}

#[test]
fn index_reads_touch_rows_proportional_to_the_page_not_the_table() {
    let root = Root::new("index-proof");
    let store = create(&root);
    seed(&store);
    store
        .submit(|tx| {
            for index in 0..600 {
                session::SessionTable::put(
                    tx,
                    &session_row(
                        &format!("ses_a_{index:04}"),
                        "prj_a",
                        &format!("/w/a/{index}"),
                        None,
                    ),
                )?;
            }
            for index in 0..10 {
                session::SessionTable::put(
                    tx,
                    &session_row(
                        &format!("ses_b_{index:04}"),
                        "prj_b",
                        &format!("/w/b/{index}"),
                        None,
                    ),
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    catch_up(&store);

    let prefix = tuple_key(&[KeyPart::String(&LosslessString::from("prj_b"))]);
    let indexed = store.client().read_statement(1_000_000);
    let page = indexed
        .client()
        .snapshot()
        .unwrap()
        .index_range::<workspace_view::ViewTable>(
            "workspace_view_project_idx",
            ycoding_store::IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: ycoding_store::IndexOrder::Ascending,
                after: None,
                limit: 1000,
            },
        )
        .unwrap();
    assert_eq!(page.len(), 11);
    assert!(
        indexed.usage().rows <= 2 * page.len(),
        "{:?}",
        indexed.usage()
    );

    let scanned = store.client().read_statement(1_000_000);
    let all = workspace_view::list(&scanned.client().snapshot().unwrap(), true).unwrap();
    assert_eq!(all.len(), 610);
    assert!(scanned.usage().rows >= 610);
    store.shutdown().unwrap();
}
