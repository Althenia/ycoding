use super::{Factory, unavailable};
use crate::{dispatch::Failure, locations::ServiceSet};
use see::sync as watch;
use std::{path::Path, sync::Arc};
use ycoding_core::{
    event_feed::Data,
    platform::{filesystem::watcher::LocationWatcher, git},
    ycoding_schema::{JsonValue, location, vcs_event},
};

pub(super) struct Owner {
    stop: watch::Sender<bool>,
    task: Option<ycoding_core::exec::TaskHandle<Result<(), Failure>>>,
    _lifecycle: ycoding_core::exec::lifecycle::ResourceGuard,
}

impl Owner {
    pub async fn start(
        factory: &Factory,
        services: &ServiceSet,
        configuration: &ycoding_core::resources::config::Configuration,
        directory: &Path,
    ) -> Result<Option<Self>, Failure> {
        let ignored = configuration
            .latest("watcher")
            .and_then(|value| match value {
                JsonValue::Object(value) => value.get(&"ignore".into()),
                _ => None,
            })
            .and_then(|value| match value {
                JsonValue::Array(values) => Some(
                    values
                        .iter()
                        .filter_map(|value| match value {
                            JsonValue::String(value) => value.as_str().map(str::to_owned),
                            _ => None,
                        })
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .unwrap_or_default();
        let service = factory.globals.watcher.clone();
        let home = factory.options.roots.home.clone();
        let git = factory.git.clone();
        let directory = directory.to_path_buf();
        let Some((mut watcher, mut branch, git, directory)) =
            ycoding_core::exec::spawn_blocking(move || {
                if directory == home
                    && git
                        .discover(&directory)
                        .map_err(|_| unavailable("Location repository observation"))?
                        .is_none()
                {
                    return Ok::<_, Failure>(None);
                }
                let watcher = LocationWatcher::start(
                    &service,
                    &git,
                    &directory,
                    &home,
                    std::env::consts::OS,
                    true,
                    &ignored,
                )
                .map_err(|_| unavailable("Location filesystem observer"))?;
                let branch = git::vcs::branch(&git, &directory).current;
                Ok(Some((watcher, branch, git, directory)))
            })
            .await
            .map_err(|_| unavailable("Location observer startup worker"))??
        else {
            return Ok(None);
        };
        let reference = location::Ref {
            directory: services.info.directory.clone(),
            workspace_id: services.info.workspace_id.clone(),
        };
        watcher
            .event_source
            .bind(factory.events.clone(), Some(reference.clone()))
            .map_err(|_| unavailable("Location observer events"))?;
        let feed = factory.events.clone();
        let (stop, stopped) = watch::channel(false);
        let task = ycoding_core::exec::spawn_on_pool(async move {
            loop {
                let update = match futures_util::future::select(
                    std::pin::pin!(stopped.changed()),
                    std::pin::pin!(watcher.recv()),
                )
                .await
                {
                    futures_util::future::Either::Left(_) => return Ok(()),
                    futures_util::future::Either::Right((update, _)) => update,
                };
                let update = update.map_err(|_| unavailable("Location filesystem observation"))?;
                if Path::new(update.file.as_str().unwrap_or(""))
                    .file_name()
                    .is_none_or(|name| name != "HEAD")
                {
                    continue;
                }
                let git = Arc::clone(&git);
                let directory = directory.clone();
                let current = ycoding_core::exec::spawn_blocking(move || {
                    git::vcs::branch(&git, &directory).current
                })
                .await
                .map_err(|_| unavailable("Location HEAD observation"))?;
                if current == branch {
                    continue;
                }
                branch = current;
                feed.emit(
                    Data::VcsBranchUpdated(Box::new(vcs_event::BranchUpdatedData {
                        branch: branch.as_deref().map(Into::into),
                    })),
                    Some(reference.clone()),
                )
                .map_err(|_| unavailable("Location branch publication"))?;
            }
        });
        Ok(Some(Self {
            stop,
            task: Some(task),
            _lifecycle: ycoding_core::exec::lifecycle::ResourceGuard::new(
                ycoding_core::exec::lifecycle::ResourceClass::LocationActor,
                0,
            ),
        }))
    }

    pub async fn close(mut self) -> Result<(), Failure> {
        let _ = self.stop.send_replace(true);
        let Some(task) = self.task.take() else {
            return Ok(());
        };
        task.await
            .map_err(|_| unavailable("Location observer worker"))?
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.stop.send_replace(true);
        if let Some(mut task) = self.task.take() {
            task.abort();
        }
    }
}
