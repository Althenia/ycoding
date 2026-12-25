use super::*;

#[test]
fn session_cleanup_only_defers_unavailable_or_timed_out_derived_analytics() {
    use ycoding_core::{session::cleanups::Error, ycoding_store};
    use ycoding_store::analytics::Error as AnalyticsError;

    assert_eq!(
        session_cleanup_deferral(&Error::Analytics(AnalyticsError::Deadline)),
        Some("analytics maintenance deadline exceeded")
    );
    assert_eq!(
        session_cleanup_deferral(&Error::Analytics(AnalyticsError::Unavailable)),
        Some("analytics engine unavailable")
    );
    assert_eq!(
        session_cleanup_deferral(&Error::DataHousekeeping("worktrees")),
        Some("data directory housekeeping unavailable")
    );
    for error in [
        Error::Store(ycoding_store::Error::Closed),
        Error::Analytics(AnalyticsError::Store(ycoding_store::Error::Closed)),
        Error::Analytics(AnalyticsError::Invalid),
    ] {
        assert_eq!(session_cleanup_deferral(&error), None);
    }
}

#[cfg(unix)]
#[compio::test]
async fn housekeeping_retries_abandoned_stages_and_preserves_live_paths() {
    use std::fs::{self, File, OpenOptions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::{Duration, UNIX_EPOCH};
    let f = fixture("{}", "{}");
    let now = crate::ids::now_millis();
    let cutoff = UNIX_EPOCH + Duration::from_millis(now as u64 - 7 * 86_400_000);
    let old = cutoff - Duration::from_secs(1);
    let store = attachment_store::Store::new(f.roots.data.clone()).unwrap();
    let reference = store.import(b"retained during admission").unwrap();
    let blob = store.absolute_path(&reference).unwrap();
    File::open(&blob).unwrap().set_modified(old).unwrap();
    let imports = blob.parent().unwrap().join(".imports");
    let cache = f.roots.cache.join(".catalog-writes");
    for dir in [&imports, &cache] {
        fs::create_dir_all(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let stage = |dir: &std::path::Path, name, time| {
        let path = dir.join(name);
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .unwrap();
        file.set_modified(time).unwrap();
        path
    };
    let abandoned = stage(&cache, "stage-42-1", old);
    let interrupted = stage(&imports, "stage-42-2", old);
    let boundary = stage(&cache, "stage-42-3", cutoff);
    let held = stage(&imports, "stage-42-4", old);
    let writer = File::open(&held).unwrap();
    writer.lock().unwrap();
    let user = stage(&cache, "notes", old);
    let outside = stage(&f.directory(), "stage-42-5", old);
    symlink(&outside, cache.join("stage-42-5")).unwrap();
    let unexpected = stage(&imports, "stage-42-6", old);
    fs::set_permissions(&unexpected, fs::Permissions::from_mode(0o666)).unwrap();
    let (sleeps, receiver) = async_channel::unbounded();
    let clock = Arc::new(Clock {
        now: AtomicI64::new(now),
        sleeps,
    });
    let maintenance = Maintenance::new(&f.factory);
    maintenance
        .spawn(
            f.sessions(),
            f.locations(),
            f.factory.clone(),
            clock.clone(),
            Arc::new(Vec::new),
        )
        .unwrap();
    let mut timers = vec![];
    let tick = hourly(&receiver, &mut timers).await;
    assert!(
        !abandoned.exists() && !interrupted.exists(),
        "startup retained abandoned stages"
    );
    assert!(
        boundary.exists()
            && held.exists()
            && user.exists()
            && outside.exists()
            && unexpected.exists()
    );
    assert!(cache.join("stage-42-5").is_symlink());
    assert_eq!(
        store.read(&reference).unwrap(),
        b"retained during admission"
    );
    drop(writer);
    fs::set_permissions(&unexpected, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&cache, f.directory().join("saved-cache")).unwrap();
    symlink(f.directory(), &cache).unwrap();
    clock.now.store(now + 3_600_000, Ordering::SeqCst);
    tick.release.send(()).unwrap();
    let _next = hourly(&receiver, &mut timers).await;
    assert!(!held.exists() && !unexpected.exists());
    assert!(outside.exists() && f.directory().join("saved-cache/stage-42-3").exists());
    assert_eq!(
        store.read(&reference).unwrap(),
        b"retained during admission"
    );
    maintenance.stop().await.unwrap();
}

#[test]
fn empty_retention_preserves_analytics_but_deletions_and_pending_purges_require_it() {
    let store = Store::disposable(
        Options::core(),
        ycoding_core::ycoding_store::native::catalog(
            ycoding_core::ycoding_store::native::DatabaseKind::Core,
        ),
        Metadata::new([31; 16], 1),
    )
    .unwrap();
    let client = store.client();
    assert!(matches!(
        client.analytics(),
        Err(ycoding_core::ycoding_store::analytics::Error::Unavailable)
    ));
    assert!(reconcile_retention_analytics(&client, 0, || false).is_ok());
    assert!(matches!(
        reconcile_retention_analytics(&client, 1, || false),
        Err(ycoding_core::ycoding_store::analytics::Error::Unavailable)
    ));
    for all in [false, true] {
        store
            .submit(move |tx| {
                ycoding_core::ycoding_store::analytics::privacy_changed(tx, vec![1], true)?;
                if all {
                    let mut state = tx
                        .get::<ycoding_core::ycoding_store::analytics::DeliveryTable>(&[])?
                        .unwrap();
                    state.purges.clear();
                    state.purge_all = true;
                    tx.put::<ycoding_core::ycoding_store::analytics::DeliveryTable>(&state)?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(matches!(
            reconcile_retention_analytics(&client, 0, || false),
            Err(ycoding_core::ycoding_store::analytics::Error::Unavailable)
        ));
    }
}
use ycoding_core::ycoding_schema::ObjectEncoder;
use ycoding_core::ycoding_store::{
    KeyPart,
    session::{
        ContextState, ContextStateTable, Job, JobTable, Manifest, ManifestTable, Message,
        MessageTable, Revision, RevisionTable,
    },
    tuple_key,
};

#[compio::test]
async fn first_location_boot_refreshes_copies_once_and_reload_does_not_repeat_it() {
    let f = fixture("{}", "{}");
    let missing = f
        .directory()
        .join("missing-copy")
        .to_str()
        .unwrap()
        .to_owned();
    let row = ycoding_core::ycoding_store::project::Directory {
        project_id: "prj_one".into(),
        directory: missing.clone().into(),
        type_: Some("copy".into()),
        strategy: Some("git_worktree".into()),
        time_created: 1,
    };
    let first = row.clone();
    f.store
        .submit(move |tx| ycoding_core::ycoding_store::project::DirectoryTable::insert(tx, &first))
        .unwrap()
        .await
        .unwrap();
    let notify = Arc::new(maitake_sync::WaitQueue::new());
    let wake = notify.clone();
    let updates = f
        .feed
        .subscribe_types(
            ycoding_core::event_feed::Scope::Global,
            &["project.directories.updated"],
            move || wake.wake(),
        )
        .unwrap();
    let locations = f.locations();
    let held = f.services(&locations);
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        loop {
            if f.store
                .client()
                .snapshot()
                .unwrap()
                .scan::<ycoding_core::ycoding_store::project::DirectoryTable>(
                    std::ops::Bound::Unbounded,
                    std::ops::Bound::Unbounded,
                    100,
                )
                .unwrap()
                .iter()
                .all(|row| row.directory.as_str() != Some(&missing))
            {
                break;
            }
            let _ = notify.wait().await;
        }
    })
    .await
    .unwrap();
    f.store
        .submit(move |tx| ycoding_core::ycoding_store::project::DirectoryTable::insert(tx, &row))
        .unwrap()
        .await
        .unwrap();
    let _again = f.services(&locations);
    locations.reload(&held.info).unwrap();
    locations.close().unwrap();
    assert!(
        f.store
            .client()
            .snapshot()
            .unwrap()
            .scan::<ycoding_core::ycoding_store::project::DirectoryTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                100
            )
            .unwrap()
            .iter()
            .any(|row| row.directory.as_str() == Some(&missing)),
        "reload and repeated acquire cannot repeat the boot-only refresh"
    );
    assert_eq!(std::iter::from_fn(|| updates.next().unwrap()).count(), 1);
}

#[compio::test]
async fn repository_observer_publishes_files_and_head_and_joins_on_eviction() {
    let f = fixture("{}", "{}");
    assert!(
        std::process::Command::new("git")
            .args(["init", "--quiet", "-b", "main"])
            .current_dir(f.directory())
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(f.directory().join(".git/ycoding"), "prj_one").unwrap();
    let notify = Arc::new(maitake_sync::WaitQueue::new());
    let wake = notify.clone();
    let changes = f
        .feed
        .subscribe_types(
            ycoding_core::event_feed::Scope::Global,
            &["filesystem.changed", "vcs.branch.updated"],
            move || wake.wake(),
        )
        .unwrap();
    let locations = f.locations();
    let held = f.services(&locations);
    std::fs::write(f.directory().join("observed.txt"), "Observed content").unwrap();
    std::fs::write(f.directory().join(".git/HEAD"), "ref: refs/heads/next\n").unwrap();
    let mut filesystem = false;
    let mut branch = false;
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        while !(filesystem && branch) {
            let _ = notify.wait().await;
            while let Some(item) = changes.next().unwrap() {
                let ycoding_core::event_feed::Payload::Ephemeral(event) = &item.payload else {
                    panic!()
                };
                assert_eq!(
                    event.location.as_ref().unwrap().directory,
                    held.info.directory
                );
                match &event.data {
                    ycoding_core::event_feed::Data::FilesystemChanged(data) => {
                        filesystem |= data
                            .file
                            .as_str()
                            .is_some_and(|file| file.ends_with("observed.txt"))
                    }
                    ycoding_core::event_feed::Data::VcsBranchUpdated(data) => {
                        branch |=
                            data.branch.as_ref().and_then(|branch| branch.as_str()) == Some("next")
                    }
                    _ => panic!(),
                }
            }
        }
    })
    .await
    .unwrap();
    locations
        .evict(held.info.directory.as_lossless(), None)
        .unwrap();
    assert_eq!(
        f.factory.globals.watcher.active_count().unwrap(),
        0,
        "eviction joins configuration and repository observer subscriptions even with a held generation"
    );
    locations.close().unwrap();
}

#[test]
fn home_location_without_a_repository_has_no_ordinary_filesystem_observer_to_join() {
    let f = fixture("{}", "{}");
    let locations = f.locations();
    let home = locations
        .location(&f.roots.home.to_str().unwrap().into(), None)
        .unwrap();
    assert!(home.production.is_some());
    locations.close().unwrap();
}

#[compio::test]
async fn startup_and_hourly_sweep_prune_settled_events_and_keep_compacted_messages() {
    use ycoding_core::ycoding_store::session::{EventTable, NewEvent, append};
    let f = fixture("{}", "{}");
    let now = crate::ids::now_millis();
    f.store
        .submit(move |tx| {
            for name in ["local", "remote", "active"] {
                let id = format!("ses_{name}");
                let mut row = catalog_fixture::record(&id);
                row.time_updated = now;
                SessionTable::insert(tx, &row)?;
                RevisionTable::insert(
                    tx,
                    &Revision {
                        session_id: id.as_str().into(),
                        revision: 0,
                        parent_revision: None,
                        manifest_digest: None,
                        covered_through_message_id: None,
                        covered_through_seq: None,
                        activation_event_id: None,
                        activation_sequence: None,
                        time_created: now,
                    },
                )?;
                let data = parse_json(&format!(
                    r#"{{"text":"Covered {name}","time":{{"created":{now}}}}}"#
                ))
                .unwrap();
                for seq in 1..=206 {
                    MessageTable::insert(
                        tx,
                        &Message {
                            id: format!("msg_{name}_{seq}").into(),
                            session_id: id.as_str().into(),
                            type_: "synthetic".into(),
                            seq,
                            time_created: now,
                            time_updated: now,
                            data: data.clone(),
                        },
                    )?;
                }
                MessageTable::insert(
                    tx,
                    &Message {
                        id: format!("msg_note_{name}").into(),
                        session_id: id.as_str().into(),
                        type_: "synthetic".into(),
                        seq: 0,
                        time_created: now,
                        time_updated: now,
                        data: data.clone(),
                    },
                )?;
                for (event, kind) in [
                    ("start", "session.execution.started.1"),
                    ("note", "session.synthetic.1"),
                    ("end", "session.execution.succeeded.1"),
                ] {
                    append(
                        tx,
                        &NewEvent {
                            id: format!("evt_{event}_{name}").into(),
                            aggregate_id: id.as_str().into(),
                            created: now - 120_000,
                            type_: kind.into(),
                            data: parse_json(&format!(
                                r#"{{"sessionID":"{id}","text":"Finished"}}"#
                            ))
                            .unwrap(),
                        },
                        None,
                    )?;
                }
                let boundary = format!("msg_{name}_206");
                let covered = ObjectEncoder::new()
                    .field("messageID", boundary.as_str())
                    .field("seq", &206.0)
                    .finish();
                let manifest = ObjectEncoder::new()
                    .field("schemaVersion", &1.0)
                    .field("baseContextRevision", &0.0)
                    .field("coveredThrough", &covered)
                    .field("protectedState", &JsonValue::Array(vec![]))
                    .field("exclusions", &JsonValue::Array(vec![]))
                    .field("inputTokens", &1000.0)
                    .field("retainedTokens", &100.0);
                let manifest = if name == "remote" {
                    manifest.field(
                        "remote",
                        &parse_json(&format!(
                            r#"{{"provider":"openai","modelID":"gpt-5.6","digest":"{}","itemID":"item_remote","retained":[]}}"#,
                            "a".repeat(64)
                        ))
                        .unwrap(),
                    )
                } else {
                    manifest.field(
                        "summary",
                        &ObjectEncoder::new()
                            .field("text", "Summary")
                            .field("coveredThrough", &covered)
                            .field("digest", &ycoding_core::instructions::hash(&data).encode())
                            .finish(),
                    )
                }
                .finish();
                let digest = ycoding_core::session::context_manifest::payload_digest(&manifest);
                ManifestTable::insert(
                    tx,
                    &Manifest {
                        digest: digest.as_str().into(),
                        schema_version: 1,
                        content: Document::new(manifest)?,
                        input_tokens: 1000,
                        retained_tokens: 100,
                        time_created: now,
                    },
                )?;
                ContextStateTable::insert(
                    tx,
                    &ContextState {
                        session_id: id.as_str().into(),
                        status: "active".into(),
                        revision: 0,
                        manifest_digest: Some(digest.as_str().into()),
                        covered_through_message_id: Some(boundary.as_str().into()),
                        covered_through_seq: Some(206),
                        activated_event_id: Some(format!("evt_{name}").into()),
                        time_activated: Some(now),
                        error_code: None,
                    },
                )?;
                JobTable::insert(
                    tx,
                    &Job {
                        id: format!("cmp_{name}").into(),
                        session_id: id.as_str().into(),
                        legacy_input_id: None,
                        trigger: "manual".into(),
                        requested_through_message_id: boundary.into(),
                        requested_through_seq: 206,
                        base_context_revision: 0,
                        target_max_input_tokens: Some(1000),
                        config_digest: Some("a".repeat(64).into()),
                        status: "ended".into(),
                        lease_owner: None,
                        lease_expires_at: None,
                        attempts: 1,
                        manifest_digest: Some(digest.into()),
                        error_code: None,
                        error_message: None,
                        time_created: now,
                        time_started: Some(now),
                        time_ended: Some(now),
                        usage_anchor: None,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let (sleeps, receiver) = async_channel::unbounded();
    let clock = Arc::new(Clock {
        now: AtomicI64::new(now),
        sleeps,
    });
    let active = Arc::new(Mutex::new(vec![session::Id::new("ses_active").unwrap()]));
    let activity = active.clone();
    let maintenance = Maintenance::new(&f.factory);
    maintenance
        .spawn(
            f.sessions(),
            f.locations(),
            f.factory.clone(),
            clock.clone(),
            Arc::new(move || activity.lock().unwrap().clone()),
        )
        .unwrap();
    let present = |name: &str| {
        f.store
            .snapshot()
            .unwrap()
            .get::<MessageTable>(&tuple_key(&[KeyPart::String(&name.into())]))
            .unwrap()
            .is_some()
    };
    let note = |name: &str| {
        f.store
            .snapshot()
            .unwrap()
            .get::<EventTable>(&tuple_key(&[KeyPart::String(
                &format!("evt_note_{name}").into(),
            )]))
            .unwrap()
            .is_some()
    };
    let readable = || {
        ["local", "remote", "active"].iter().all(|name| {
            [1, 205, 206]
                .iter()
                .all(|seq| present(&format!("msg_{name}_{seq}")))
        })
    };
    let mut held = Vec::new();
    let first = hourly(&receiver, &mut held).await;
    assert!(!note("local"), "startup must prune settled Sessions");
    assert!(
        note("remote"),
        "a Session with an active remote compaction is not pruned"
    );
    assert!(note("active"), "an executing Session is not pruned");
    assert!(readable(), "compacted messages stay in the history");
    active.lock().unwrap().clear();
    clock.now.store(now + 3_600_000, Ordering::SeqCst);
    first.release.send(()).unwrap();
    let _second = hourly(&receiver, &mut held).await;
    assert!(
        !note("active"),
        "the hourly sweep retries a formerly executing Session"
    );
    assert!(
        note("remote"),
        "a Session with an active remote compaction is not pruned"
    );
    assert!(readable(), "compacted messages stay in the history");
    maintenance.stop().await.unwrap();
    assert!(maintenance.task.lock().unwrap().is_none());
}

#[compio::test]
async fn terminal_after_startup_prunes_without_an_hourly_tick() {
    use ycoding_core::ycoding_store::{
        KeyPart,
        session::{EventTable, NewEvent},
        tuple_key,
    };
    let f = fixture("{}", "{}");
    let now = crate::ids::now_millis();
    let name = "ses_settling";
    f.store
        .submit(move |tx| {
            let mut row = catalog_fixture::record(name);
            row.time_updated = now;
            SessionTable::insert(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    let (sleeps, timers) = async_channel::unbounded();
    let clock = Arc::new(Clock {
        now: AtomicI64::new(now),
        sleeps,
    });
    let maintenance = Maintenance::new(&f.factory);
    maintenance
        .spawn(
            f.sessions(),
            f.locations(),
            f.factory.clone(),
            clock.clone(),
            Arc::new(Vec::new),
        )
        .unwrap();
    let mut held = Vec::new();
    let _hour = hourly(&timers, &mut held).await;
    for (id, kind, fields) in [
        ("evt_start", "session.execution.started.1", ""),
        ("evt_note", "session.synthetic.1", r#", "text":"Finished""#),
        ("evt_end", "session.execution.succeeded.1", ""),
    ] {
        f.sessions()
            .publish(NewEvent {
                id: id.into(),
                aggregate_id: name.into(),
                created: now - 1,
                type_: kind.into(),
                data: parse_json(&format!(r#"{{"sessionID":"{name}"{fields}}}"#)).unwrap(),
            })
            .await
            .unwrap();
    }
    let exists = || {
        f.store
            .snapshot()
            .unwrap()
            .get::<EventTable>(&tuple_key(&[KeyPart::String(&"evt_note".into())]))
            .unwrap()
            .is_some()
    };
    assert!(exists());
    let deadline = ycoding_core::exec::timeout(Duration::from_secs(3), async {
        loop {
            let tick = timers.recv().await.unwrap();
            if tick.milliseconds == 59_999 {
                break tick;
            }
            held.push(tick);
        }
    })
    .await
    .expect("one timer for the settling Session");
    clock.now.store(now + 59_999, Ordering::SeqCst);
    deadline.release.send(()).unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(3), async {
        while exists() {
            ycoding_core::exec::yield_now().await;
        }
    })
    .await
    .expect("pruned before the hourly tick");
    maintenance.stop().await.unwrap();
}

fn expired_worktrees(f: &Fixture) -> (git::Repository, PathBuf, PathBuf) {
    use std::fs::{File, FileTimes};
    use std::process::Command;
    use std::time::Duration;
    use ycoding_core::platform::worktree;

    let repo_dir = f.directory().to_path_buf();
    for args in [
        &["init", "--quiet", "-b", "main"][..],
        &["config", "user.email", "test@ycoding.test"],
        &["config", "user.name", "Test"],
        &["commit", "--allow-empty", "-m", "init"],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(&repo_dir)
                .status()
                .unwrap()
                .success()
        );
    }
    let repo = f.factory.git.discover(&repo_dir).unwrap().unwrap();
    let wt_loaded = worktree::create_managed(&f.factory.git, &repo, &f.roots.data, "wt-loaded")
        .unwrap()
        .worktree;
    let wt_idle = worktree::create_managed(&f.factory.git, &repo, &f.roots.data, "wt-idle")
        .unwrap()
        .worktree;
    let old = std::time::SystemTime::now() - Duration::from_secs(8 * 86_400);

    fn age(path: &std::path::Path, time: std::time::SystemTime) {
        let meta = std::fs::symlink_metadata(path).unwrap();
        if meta.is_symlink() {
            return;
        }
        if meta.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                age(&entry.unwrap().path(), time);
            }
        }
        File::open(path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(time))
            .unwrap();
    }

    for wt in [&wt_loaded, &wt_idle] {
        let discovered = f.factory.git.discover(wt).unwrap().unwrap();
        age(&discovered.git_directory, old);
        age(wt, old);
    }

    (repo, wt_loaded, wt_idle)
}

#[compio::test]
async fn maintenance_cleanups_protects_loaded_worktrees_and_removes_unloaded_expired_worktrees() {
    use ycoding_core::platform::worktree;

    let f = fixture("{}", "{}");
    let (repo, wt_loaded, wt_idle) = expired_worktrees(&f);
    let locations = f.locations();
    let wt_loaded_location =
        worktree::managed_destination(&f.roots.data, &repo, "wt-loaded").unwrap();
    let loaded_str = wt_loaded_location.to_string_lossy().into_owned();
    let held = locations.location(&loaded_str.into(), None).unwrap();

    ycoding_core::exec::timeout(std::time::Duration::from_secs(60), async {
        loop {
            let maintenance = Maintenance::new(&f.factory);
            maintenance
                .cleanups(&f.factory, locations.directory_leases().clone())
                .await
                .unwrap();
            maintenance.stop().await.unwrap();
            assert!(wt_loaded.exists());
            if !wt_idle.exists() {
                break;
            }
        }
    })
    .await
    .expect("a later pass must remove the idle worktree");

    drop(held);
    locations.close().unwrap();
}

#[test]
fn session_move_excludes_cleanup_through_the_claimed_receipt() {
    if isolated_startup("sweep::session_move_excludes_cleanup_through_the_claimed_receipt") {
        move_during_housekeeping(false);
    }
}

#[test]
fn session_move_refuses_a_destination_already_claimed_by_cleanup() {
    if isolated_startup("sweep::session_move_refuses_a_destination_already_claimed_by_cleanup") {
        move_during_housekeeping(true);
    }
}

fn move_during_housekeeping(cleanup_first: bool) {
    use crate::{convert::text, dispatch::Settled};
    use futures_util::future::{Either, select};
    use prost::Message;
    use ycoding_core::session::cleanups::Cleanups;
    use ycoding_protocol::v5;

    let runtime = compio::runtime::Runtime::new().unwrap();
    let f = fixture("{}", "{}");
    let result = owner::ProductionOwner::scope(&runtime, |owner| {
        let mut core = runtime
            .block_on(Core::production(
                &owner,
                f.client(),
                Production {
                    analytics: f.roots.data.join("analytics"),
                    configuration: f.factory.options.clone(),
                    catalog: models_dev::Options {
                        source: "https://models.dev".into(),
                        cache: f.roots.cache.join("models.json"),
                        file: None,
                        bundled: Some(parse_json(MODELS).unwrap()),
                        fetch: false,
                        user_agent: "test".into(),
                    },
                    steer: None,
                    ripgrep: "rg".into(),
                    meeting: false,
                },
            ))
            .unwrap();
        let (repo, target, idle) = expired_worktrees(&f);
        std::fs::write(repo.common_directory.join("ycoding"), "prj_one").unwrap();
        let target = std::fs::canonicalize(target).unwrap();
        let leases = core.locations.directory_leases().clone();
        let cleanup = Cleanups::process(f.client(), &f.roots, core.retention.clone())
            .with_directory_leases(leases.clone())
            .with_pass_time(std::time::Duration::from_secs(60));
        let catalogs = core.catalogs.take().unwrap();
        let (send, resolved) = async_channel::bounded(1);
        core.catalogs = Some(Arc::new(move |info| {
            let mut catalog = catalogs(info)?;
            let destination = catalog
                .session
                .as_mut()
                .unwrap()
                .destination
                .as_mut()
                .unwrap();
            let resolve = destination.resolve.clone();
            let send = send.clone();
            destination.resolve = Arc::new(move |reference| {
                let send = send.clone();
                Box::pin(resolve(reference).inspect(move |result| {
                    send.try_send(result.as_ref().unwrap().project.id.clone())
                        .unwrap();
                }))
            });
            Ok(catalog)
        }));
        let environment = Arc::new(crate::Environment {
            services: crate::Services {
                identity: crate::Identity {
                    version: "test".into(),
                    pid: 1,
                    source_epoch: "move".into(),
                },
                auth: crate::LocalAuth::disabled(),
                cors: vec![],
                budgets: Default::default(),
                core: Some(core.clone()),
            },
            urls: vec![],
            subscriptions: Default::default(),
            uploads: Default::default(),
        });
        let dispatcher = crate::standard().unwrap();
        let request = v5::Request {
            request_id: "req-move".into(),
            operation_id: dispatcher.operation_id("session.move").unwrap(),
            scope: v5::Scope {
                target: Some(v5::scope::Target::Session("ses_one".into())),
            },
            payload: v5::SessionMoveRequest {
                params: v5::SessionMoveRequestParams {
                    session_id: text("ses_one"),
                },
                payload: v5::LocationRef {
                    directory: text(target.to_str().unwrap()),
                    workspace_id: None,
                },
            }
            .encode_to_vec(),
        };
        runtime.block_on(async {
            let id = session::Id::new("ses_one").unwrap();
            let placement = || core.sessions.get(&id).unwrap().unwrap().location.directory;
            let origin = placement();
            let mut moving = Box::pin(dispatcher.invoke(environment, "conn-move".into(), request));
            if cleanup_first {
                let removing = leases.try_remove(&target).unwrap();
                let reply = moving.await;
                drop(removing);
                let Some(Settled::Result(v5::Result {
                    outcome: Some(v5::result::Outcome::Error(error)),
                    ..
                })) = reply
                else {
                    panic!("move published during exclusive cleanup");
                };
                let error = v5::InvalidRequestError::decode(error.payload.as_slice()).unwrap();
                assert_eq!(error.kind, Some(text("unavailable")));
                assert!(resolved.try_recv().is_err());
                assert_eq!(placement(), origin);
                assert_eq!(cleanup.worktrees().await.unwrap(), 2);
                assert!(!target.exists());
            } else {
                let transition = core.execution.transition(&id).await.unwrap();
                let deadline = Duration::from_secs(10);
                let Either::Right((Ok(project), _)) = ycoding_core::exec::timeout(
                    deadline,
                    select(moving.as_mut(), std::pin::pin!(resolved.recv())),
                )
                .await
                .unwrap() else {
                    panic!("move did not reach the transition gate")
                };
                assert_eq!(project.as_lossless().as_str(), Some("prj_one"));
                assert_eq!(placement(), origin);
                let removed = cleanup.worktrees().await.unwrap();
                assert!(!idle.exists(), "cleanup did not reach the idle sibling");
                assert!(target.exists(), "cleanup removed the resolved destination");
                assert_eq!(removed, 1);
                let (committed, receipt) = async_channel::bounded(1);
                let (release, wait) = std::sync::mpsc::channel();
                let wait = Mutex::new(wait);
                let _observation = f.store.observe_projections(move |_, _, events, _| {
                    if !events
                        .iter()
                        .any(|event| event.type_.as_str() == Some("session.moved.1"))
                    {
                        return true;
                    }
                    committed.try_send(()).unwrap();
                    wait.lock().unwrap().recv_timeout(deadline).unwrap();
                    false
                });
                drop(transition);
                assert!(matches!(
                    ycoding_core::exec::timeout(
                        deadline,
                        select(moving.as_mut(), std::pin::pin!(receipt.recv()))
                    )
                    .await
                    .unwrap(),
                    Either::Right((Ok(()), _))
                ));
                drop(moving);
                let protected = leases.try_remove(&target).is_none();
                release.send(()).unwrap();
                f.store.submit(|_| Ok(())).unwrap().await.unwrap();
                assert!(
                    protected,
                    "dropping the RPC released a claimed move before receipt"
                );
                assert_eq!(placement().as_lossless().as_str(), target.to_str());
                assert!(leases.try_remove(&target).is_some());
                assert_eq!(cleanup.worktrees().await.unwrap(), 0);
                assert!(target.exists());
            }
            core.shutdown().await.unwrap();
        });
    });
    result.body.unwrap();
    result.cleanup.result().unwrap();
}
