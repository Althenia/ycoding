use super::super::{
    BUNDLED_MODELS, PoolGuard, StopReason, Storage, select_storage, shutdown_signals,
    validate_target,
};
use crate::{
    ids,
    production::{Refinement, compose_refinement},
};
use futures_util::FutureExt;
use std::{
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use ycoding_core::{
    exec,
    resources::config::{Configuration, LoadOptions},
    session::{
        harness_config::{self, Trial},
        index::{SessionIndex, SessionIndexSnapshot},
        refinement::{self, Limits, Prior, Report, Runtime, Stop, Task},
    },
    tools::code_mode::Cancellation,
    ycoding_schema::{ObjectEncoder, session},
    ycoding_store::{Client, Options, Store, native, session::NewEvent},
};

fn file(path: &Path) -> Result<(), Stop> {
    let metadata = path.symlink_metadata().map_err(|_| Stop::Storage)?;
    if !metadata.is_file() {
        return Err(Stop::Storage);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() }
            || metadata.nlink() != 1
            || metadata.mode() & 0o022 != 0
        {
            return Err(Stop::Storage);
        }
    }
    Ok(())
}

fn open(options: &LoadOptions) -> Result<(fs::File, Store), Stop> {
    let channel = options
        .env
        .get("YCODING_CHANNEL")
        .map(String::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or("local");
    let database = options
        .env
        .get("YCODING_DB")
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    if database == Some(":memory:") || options.env.contains_key("YCODING_REPAIR_SETTINGS") {
        return Err(Stop::Scope);
    }
    let Storage::File(storage) = select_storage(
        channel,
        &options.roots,
        database,
        options
            .env
            .get("YCODING_DISABLE_CHANNEL_DB")
            .is_some_and(|value| value == "1" || value == "true"),
    )
    .map_err(|_| Stop::Storage)?
    else {
        return Err(Stop::Scope);
    };
    file(&storage.file)?;
    file(&storage.lease)?;
    if !storage.slot {
        validate_target(&storage, &options.roots.data).map_err(|_| Stop::Storage)?;
    }
    let root = options
        .directory
        .canonicalize()
        .map_err(|_| Stop::NotRepository)?;
    for target in [&options.roots.data, &storage.file, &storage.lease] {
        if target
            .canonicalize()
            .map_err(|_| Stop::Storage)?
            .starts_with(&root)
        {
            return Err(Stop::UnsafeInput);
        }
    }
    let mut lease = fs::OpenOptions::new();
    lease.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        lease.custom_flags(libc::O_NOFOLLOW);
    }
    let lease = lease.open(storage.lease).map_err(|_| Stop::Storage)?;
    lease.try_lock().map_err(|error| match error {
        fs::TryLockError::WouldBlock => Stop::Busy,
        fs::TryLockError::Error(_) => Stop::Storage,
    })?;
    let store = Store::open(
        storage.file,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
    )
    .map_err(|_| Stop::Storage)?;
    Ok((lease, store))
}

fn idle(index: &SessionIndex) -> Result<Arc<SessionIndexSnapshot>, Stop> {
    let snapshot = index.snapshot().map_err(|_| Stop::Storage)?;
    if !snapshot.activity.running.is_empty()
        || !snapshot.status.pending_sessions.is_empty()
        || !snapshot.status.active_tasks.is_empty()
        || !snapshot.status.active_goal_sessions.is_empty()
        || !snapshot.status.durable_waiting.is_empty()
    {
        return Err(Stop::Busy);
    }
    Ok(snapshot)
}

pub(super) fn discover(
    options: &LoadOptions,
    task: &Task,
    trial: Trial,
    sources: [&str; 3],
) -> Result<String, Stop> {
    Task::check_pressure(None, Duration::ZERO)?;
    let (_lease, store) = open(options)?;
    let result = idle(&SessionIndex::for_client(&store.client())).and_then(|_| {
        refinement::discover(
            task,
            &options.roots.data,
            sources,
            trial.limits,
            &Cancellation::default(),
        )
    });
    let closed = store.shutdown();
    crate::liveness::Deadline::process().disarm();
    closed.map_err(|_| Stop::Storage)?;
    Ok(result?.json())
}

pub(super) fn run(
    options: LoadOptions,
    task: Task,
    trial: Trial,
    configuration: Configuration,
) -> Result<Report, Stop> {
    Task::check_pressure(None, Duration::ZERO)?;
    let (_lease, store) = open(&options)?;
    let result = execute(store.client(), options, task, trial, configuration);
    let closed = store.shutdown();
    crate::liveness::Deadline::process().disarm();
    closed.map_err(|_| Stop::Storage)?;
    result
}

fn execute(
    client: Client,
    options: LoadOptions,
    task: Task,
    trial: Trial,
    configuration: Configuration,
) -> Result<Report, Stop> {
    let index = SessionIndex::for_client(&client);
    let runtime = exec::build_runtime().map_err(|_| Stop::Storage)?;
    runtime.block_on(refinement::recover(&options.roots.data, &client))?;
    let id = ids::session_id().map_err(|_| Stop::Storage)?;
    if idle(&index)?.get(id.as_lossless()).is_some() {
        return Err(Stop::RepeatedOwner);
    }
    let composed = Arc::new(compose_refinement(
        client.clone(),
        options,
        configuration,
        BUNDLED_MODELS,
    )?);
    let current = harness_config::trial(&composed.configuration)?;
    if task.limits(current.limits)? != trial.limits || current.review_only != trial.review_only {
        return Err(Stop::Stale);
    }
    let data = &composed.configuration.roots().data;
    let prior = if trial.limits.recall_limit == 0 {
        None
    } else {
        refinement::load_prior(data, &task, trial.limits)?
    };
    let pool = PoolGuard::install().map_err(|_| Stop::Storage)?;
    let core = pool
        .0
        .core_for_session(id.as_lossless().as_str().ok_or(Stop::Storage)?);
    let owner = id;
    let cancellation = Cancellation::default();
    let token = cancellation.clone();
    runtime.block_on(async {
        let mut signals = shutdown_signals(StopReason::new()).map_err(|_| Stop::Storage)?;
        let job = composed.clone();
        let queued = Instant::now();
        let work = pool
            .0
            .try_spawn_on_core_local(core, move || async move {
                if token.is_cancelled() {
                    return Err(Stop::Cancelled);
                }
                Task::check_pressure(Some(&job.session_generate.store), queued.elapsed())?;
                dispatch(&job, &owner, task, trial.limits, prior, &token).await
            })
            .map_err(|_| Stop::Busy)?;
        let mut work = work.fuse();
        let result = futures_util::select_biased! {
            _ = (&mut signals.triggered).fuse() => {
                cancellation.cancel();
                work.await
            },
            result = work => result,
        };
        cancellation.cancel();
        let shutdown = composed.shutdown().await;
        let recovered = refinement::recover(data, &client).await?;
        shutdown?;
        let report = result.map_err(|_| Stop::Interrupted)??;
        if !recovered {
            return Err(Stop::Storage);
        }
        Ok(report)
    })
}

async fn dispatch(
    composed: &Refinement,
    id: &session::Id,
    task: Task,
    limits: Limits,
    prior: Option<Prior>,
    cancellation: &Cancellation,
) -> Result<Report, Stop> {
    let guard = create_owner(composed, id, &task, cancellation).await?;
    let generated = &composed.session_generate;
    refinement::run(
        task,
        limits,
        prior,
        Runtime {
            owner: &guard,
            runner: &composed.runner,
            store: &generated.store,
            session: id,
            models: &generated.models,
            executor: &generated.executor,
            generation: &composed.generation,
            decisions: Some(&composed.decisions),
            configuration: &composed.configuration,
            quota: composed.quota.as_ref(),
            data: &composed.configuration.roots().data,
        },
        cancellation,
    )
    .await
}

async fn create_owner(
    composed: &Refinement,
    id: &session::Id,
    task: &Task,
    cancellation: &Cancellation,
) -> Result<refinement::Owner, Stop> {
    if cancellation.is_cancelled() {
        return Err(Stop::Cancelled);
    }
    let generated = &composed.session_generate;
    generated
        .store
        .record_project(composed.project.clone(), None)
        .await
        .map_err(|_| Stop::Storage)?;
    if cancellation.is_cancelled() {
        return Err(Stop::Cancelled);
    }
    Task::check_pressure(Some(&generated.store), Duration::ZERO)?;
    let now = ids::now_millis();
    let event = NewEvent {
        id: ids::event_id()
            .map_err(|_| Stop::Storage)?
            .as_lossless()
            .clone(),
        aggregate_id: id.as_lossless().clone(),
        created: now,
        type_: "session.created.2".into(),
        data: ObjectEncoder::new()
            .field("sessionID", id)
            .field("projectID", &composed.project.id)
            .field("scope", &session::Scope::Bound)
            .field("location", &generated.location)
            .field("agent", &composed.agent.id)
            .field("model", &composed.model)
            .field("permissionCeiling", &composed.agent.permissions)
            .field("title", "Harness² local refinement")
            .field("created", &(now as f64))
            .finish(),
    };
    let data = &composed.configuration.roots().data;
    let guard = refinement::begin_owner(data, &generated.store, task, &event).await?;
    if cancellation.is_cancelled() {
        return Err(Stop::Cancelled);
    }
    Task::check_pressure(Some(&generated.store), Duration::ZERO)?;
    let created = composed
        .runner
        .create(event, Some(&composed.binding))
        .await
        .map_err(|_| Stop::ModelUnavailable)?;
    if created.id != *id
        || created.location != generated.location
        || created.project_id.as_lossless() != &composed.project.id
        || created.scope != session::Scope::Bound
        || created.parent_id.is_some()
        || created.model.as_ref() != Some(&composed.model)
        || created.agent.as_ref() != Some(&composed.agent.id)
        || created.permission_ceiling.as_ref() != Some(&composed.agent.permissions)
    {
        return Err(Stop::Scope);
    }
    let store = generated.store.clone();
    let session = id.clone();
    let binding = exec::spawn_read_blocking(move || store.profile_binding(&session))
        .await
        .map_err(|_| Stop::Storage)?
        .map_err(|_| Stop::Storage)?;
    if binding.as_ref() != Some(&composed.binding) {
        return Err(Stop::Stale);
    }
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::{
        BUNDLED_MODELS, Cancellation, LoadOptions, Options, Stop, Store, compose_refinement,
        create_owner, exec, fs, ids, native, open, refinement,
    };
    use crate::launch::{
        Scratch, metadata, random_password, slot_storage, source_epoch, trials::prepare,
    };
    use std::{ops::Bound::Unbounded, path::Path};
    use ycoding_core::{
        resources::{config::Roots, credential},
        session::store::Service,
        ycoding_schema::{DomainEncode, credential::Key},
        ycoding_store::resources::{RequestTable, Secret},
    };

    async fn save_profile(credentials: &credential::Service) {
        let key = Key {
            key: random_password().unwrap().into(),
            metadata: None,
        };
        credentials
            .create(
                ids::prefixed("cred_").unwrap(),
                "openai".into(),
                Some("local".into()),
                Secret::new(key.encode()).unwrap(),
                ids::now_millis(),
            )
            .await
            .unwrap();
    }

    fn reopen_bound_owner(rebind: bool) {
        let home = std::env::temp_dir().join(source_epoch().unwrap());
        fs::create_dir(&home).unwrap();
        let _scratch = Scratch(Some(home.clone()));
        let roots = Roots::runtime(&home, &home, &Default::default()).unwrap();
        roots.initialize().unwrap();
        fs::write(
            roots.config.join("ycoding.jsonc"),
            r#"{"harness":{"enabled":true,"trials":true,"mode":"sequential"},"model":{"providerID":"openai","model":"gpt-6-astra","profile":"local"}}"#,
        ).unwrap();
        let options = LoadOptions {
            directory: Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .unwrap()
                .to_path_buf(),
            roots,
            project: false,
            file: None,
            content: None,
            env: Default::default(),
        };
        let (task, _, configuration) = prepare(&options, "apps/core/Cargo.toml").unwrap();
        let runtime = exec::build_runtime().unwrap();
        let id = ids::session_id().unwrap();
        let (before, binding) = {
            let storage = slot_storage("local", &options.roots, false);
            let lease = fs::File::create_new(storage.lease).unwrap();
            lease.try_lock().unwrap();
            let db = Store::initialize(
                storage.file,
                Options::core(),
                native::catalog(native::DatabaseKind::Core),
                metadata().unwrap(),
            )
            .unwrap();
            let credentials = credential::Service::new(db.client());
            runtime.block_on(save_profile(&credentials));
            let composed =
                compose_refinement(db.client(), options.clone(), configuration, BUNDLED_MODELS)
                    .unwrap();
            let guard = runtime
                .block_on(create_owner(
                    &composed,
                    &id,
                    &task,
                    &Cancellation::default(),
                ))
                .unwrap();
            let sessions = &composed.session_generate.store;
            let initial = sessions.log(&id, None, 4).unwrap();
            let [created, bound] = initial.events.as_slice() else {
                panic!("expected only creation and the initial profile binding");
            };
            assert_eq!(created.event.0.event_type.as_str(), Some("session.created"));
            assert_eq!(
                bound.event.0.event_type.as_str(),
                Some("session.profile.bound")
            );
            assert_eq!(bound.seq, created.seq + 1);
            assert!(created.event.0.created == bound.event.0.created);
            assert!(sessions.profile_binding(&id).unwrap().as_ref() == Some(&composed.binding));
            if rebind {
                runtime.block_on(save_profile(&credentials));
                let (_, next) = credentials
                    .resolve_session(
                        id.as_lossless(),
                        composed.binding.integration_id.as_lossless(),
                        true,
                    )
                    .unwrap()
                    .unwrap();
                assert!(
                    next.domain().unwrap().account_generation
                        != composed.binding.account_generation
                );
                runtime
                    .block_on(credentials.publish_binding(
                        id.as_lossless().clone(),
                        ids::event_id().unwrap().into_lossless(),
                        Some(next),
                        ids::now_millis(),
                    ))
                    .unwrap();
            }
            let before = sessions.log(&id, None, 4).unwrap();
            let binding = sessions.profile_binding(&id).unwrap().unwrap();
            assert_eq!(before.events.len(), 2 + usize::from(rebind));
            assert_eq!(binding != composed.binding, rebind);
            drop(guard);
            runtime.block_on(composed.shutdown()).unwrap();
            runtime.block_on(credentials.shutdown()).unwrap();
            drop(composed);
            db.shutdown().unwrap();
            (before, binding)
        };

        let mut previous = None;
        for pass in 0..2 {
            let (_lease, db) = open(&options).unwrap();
            let sessions = Service::for_refinement(db.client());
            let recovered = runtime.block_on(refinement::recover(&options.roots.data, &db));
            let owner = sessions.get_cached(&id).unwrap().unwrap();
            let log = sessions.log(&id, None, 4).unwrap();
            if rebind {
                assert_eq!(recovered, Err(Stop::Scope));
                assert!(!owner.archived && owner.removed.is_none());
                assert!(log == before);
            } else {
                assert_eq!(recovered, Ok(pass == 0));
                assert!(owner.archived && owner.removed.is_some());
                assert!(log.events.starts_with(&before.events));
                assert_eq!(log.events.len(), 3);
                assert_eq!(
                    log.events[2].event.0.event_type.as_str(),
                    Some("session.archived")
                );
            }
            assert!(sessions.profile_binding(&id).unwrap().as_ref() == Some(&binding));
            assert!(previous.as_ref().is_none_or(|first| first == &log));
            previous = Some(log);
            assert!(
                db.snapshot()
                    .unwrap()
                    .scan::<RequestTable>(Unbounded, Unbounded, 1)
                    .unwrap()
                    .is_empty()
            );
            assert!(
                refinement::results(&options.roots.data, task.repository())
                    .unwrap()
                    .is_empty()
            );
            db.shutdown().unwrap();
        }
    }

    #[test]
    fn bound_trial_recovers_once_after_runner_creation() {
        reopen_bound_owner(false);
    }

    #[test]
    fn later_profile_rebinding_prevents_trial_retirement() {
        reopen_bound_owner(true);
    }
}
