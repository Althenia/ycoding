use super::{Context, Effect, Permissions, Scope, memory};
use crate::{
    resources::{
        config::Configuration,
        recall::event::{Assignment, Event, Lesson, LessonScope, Lessons},
    },
    session::{analysis, harness_config, store::Service},
};
use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use ycoding_schema::{LosslessString, session};

#[derive(Clone)]
pub(crate) struct Access {
    store: Service,
    memory: Arc<memory::Service>,
    permissions: Permissions,
    configuration: Arc<Configuration>,
    owner: session::Info,
    agent: LosslessString,
    family: session::Id,
    repository: String,
    root: PathBuf,
    directory: PathBuf,
    inspection: Option<(Arc<analysis::Analysis>, analysis::Inspection)>,
}

impl Access {
    pub(crate) async fn open(
        store: &Service,
        memory: &Arc<memory::Service>,
        permissions: &Permissions,
        configuration: &Arc<Configuration>,
        owner: &session::Info,
        agent: &LosslessString,
    ) -> Option<Self> {
        if owner.scope != session::Scope::Bound || agent.is_empty() || !enabled(configuration) {
            return None;
        }
        let family = session::Id::new(store.root_id_of(owner.id.as_lossless()).ok()??).ok()?;
        let state = super::repository_state(memory.clone(), owner).await?;
        let repository = state.repository?;
        let access = Self {
            store: store.clone(),
            memory: memory.clone(),
            permissions: permissions.clone(),
            configuration: configuration.clone(),
            owner: owner.clone(),
            agent: agent.clone(),
            family,
            repository: repository.id,
            root: repository.directory,
            directory: state.directory,
            inspection: None,
        };
        access.current().await.then_some(access)
    }

    pub(crate) fn scope(&self) -> LessonScope<'_> {
        LessonScope {
            repository: &self.repository,
            family: &self.family,
            session: &self.owner.id,
        }
    }

    pub(crate) fn matches(
        &self,
        recall: &Context,
        id: &session::Id,
        agent: &LosslessString,
    ) -> bool {
        Arc::ptr_eq(&self.memory, &recall.memory)
            && match &self.inspection {
                Some((_, input)) => input.session == *id && agent.as_str() == Some(analysis::AGENT),
                None => self.owner.id == *id && self.agent == *agent,
            }
    }

    pub(crate) fn inspected(&self) -> bool {
        self.inspection.is_some()
    }

    pub(crate) async fn current(&self) -> bool {
        let access = self.clone();
        crate::exec::spawn_blocking(move || access.authorized())
            .await
            .unwrap_or(false)
    }

    pub(crate) async fn relative_path(&self, path: String) -> Option<String> {
        let root = self.root.clone();
        let directory = self.directory.clone();
        crate::exec::spawn_blocking(move || relative(&root, &directory, &path))
            .await
            .ok()?
    }

    pub(super) async fn events(&self, events: &[Event]) -> Vec<Event> {
        let access = self.clone();
        let events = match &self.inspection {
            Some((_, input)) => {
                let [event] = events else { return Vec::new() };
                if event.session != input.session
                    || event.agent != analysis::AGENT
                    || event.kind != crate::resources::recall::event::Kind::FileRead
                    || event.tool != "read"
                    || event.failure.is_some()
                    || input.input.as_lossless().as_str() != Some(event.call.as_str())
                    || event.paths != input.paths
                {
                    return Vec::new();
                }
                vec![Event {
                    session: self.owner.id.clone(),
                    agent: self.agent.to_utf8().unwrap_or_default(),
                    ..event.clone()
                }]
            }
            None => events
                .iter()
                .filter(|event| {
                    event.session == self.owner.id && self.agent.as_str() == Some(&event.agent)
                })
                .take(256)
                .cloned()
                .collect::<Vec<_>>(),
        };
        crate::exec::spawn_blocking(move || {
            if !access.authorized() {
                return Vec::new();
            }
            events
                .into_iter()
                .filter_map(|mut event| {
                    if !event.paths.is_empty() {
                        event.paths = event
                            .paths
                            .iter()
                            .take(64)
                            .filter_map(|path| relative(&access.root, &access.directory, path))
                            .collect();
                        if event.paths.is_empty() {
                            return None;
                        }
                    }
                    Some(event)
                })
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    fn authorized(&self) -> bool {
        let Ok(configuration) = self.configuration.snapshot() else {
            return false;
        };
        let limits = memory::Limits::from_configuration(&configuration);
        if !enabled(&configuration) || !limits.enabled {
            return false;
        }
        let Ok(state) = self.memory.status(Scope::Repository) else {
            return false;
        };
        let Some(repository) = state.repository.as_ref() else {
            return false;
        };
        let Some(directory) = self.owner.location.directory.as_lossless().as_str() else {
            return false;
        };
        if !state.enabled
            || repository.id != self.repository
            || repository.directory != self.root
            || state.directory != self.directory
            || !state.directory.starts_with(&repository.directory)
            || std::fs::canonicalize(directory).ok().as_ref() != Some(&state.directory)
            || limits != state.limits
        {
            return false;
        }
        let Ok(index) = self.store.index_snapshot() else {
            return false;
        };
        let live = |id: &session::Id| {
            index.get(id.as_lossless()).is_some_and(|entry| {
                entry.info.scope == session::Scope::Bound
                    && entry.info.time.archived.is_none()
                    && entry.info.time.removed.is_none()
                    && entry.info.location == self.owner.location
                    && entry.info.project_id == self.owner.project_id
            })
        };
        if !live(&self.owner.id)
            || !live(&self.family)
            || index.root_id_of(self.owner.id.as_lossless()) != Some(self.family.as_lossless())
            || !index.get(self.owner.id.as_lossless()).is_some_and(|entry| {
                entry.info.parent_id == self.owner.parent_id
                    && entry.info.agent == self.owner.agent
                    && entry
                        .info
                        .agent
                        .as_ref()
                        .is_none_or(|agent| agent == &self.agent)
            })
        {
            return false;
        }
        if let Some((analysis, input)) = &self.inspection
            && (!analysis.contains(&input.session)
                || analysis.inspected(&input.input).as_ref() != Some(input)
                || !live(&input.session)
                || !index.get(input.session.as_lossless()).is_some_and(|e| {
                    e.info.agent.as_ref().and_then(|id| id.as_str()) == Some(analysis::AGENT)
                })
                || !index.get(self.owner.id.as_lossless()).is_some_and(|entry| {
                    entry.info.revert.is_none()
                        && entry.info.parent_id.is_none()
                        && entry.info.permission_ceiling == self.owner.permission_ceiling
                }))
        {
            return false;
        }
        let Some(root) = state.root.to_str() else {
            return false;
        };
        let resource = LosslessString::from(root);
        ["memory", "memory_read"].into_iter().all(|action| {
            matches!(
                self.permissions.evaluate_effective(
                    &self.owner.id,
                    Some(&self.agent),
                    &action.into(),
                    &resource
                ),
                Ok(Effect::Allow)
            )
        })
    }
}

pub(crate) fn relative(root: &Path, directory: &Path, input: &str) -> Option<String> {
    if input.is_empty() || input.len() > 4096 {
        return None;
    }
    let path = directory.join(input);
    if !path.starts_with(root)
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return None;
    }
    let resolved = match std::fs::canonicalize(&path) {
        Ok(path) => path,
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && std::fs::symlink_metadata(&path)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            std::fs::canonicalize(path.parent()?)
                .ok()?
                .join(path.file_name()?)
        }
        Err(_) => return None,
    };
    let path = resolved.strip_prefix(root).ok()?.to_str()?;
    (!path.is_empty()).then(|| path.replace(std::path::MAIN_SEPARATOR, "/"))
}

fn enabled(configuration: &Configuration) -> bool {
    !configuration.left_out()
        && harness_config::resolve(configuration.values("harness"))
            .is_ok_and(|value| value.is_some_and(|settings| settings.active()))
}

#[derive(Clone)]
pub(crate) struct Source {
    pub(crate) lessons: Arc<dyn Lessons>,
    pub(crate) access: Access,
}

impl Source {
    pub(crate) async fn open(
        recall: &Context,
        store: &Service,
        configuration: Option<&Arc<Configuration>>,
        owner: &session::Info,
        agent: &LosslessString,
        lessons: Arc<dyn Lessons>,
    ) -> Option<Self> {
        let access = Access::open(
            store,
            &recall.memory,
            &recall.permissions,
            configuration?,
            owner,
            agent,
        )
        .await?;
        Some(Self { lessons, access })
    }

    pub(in crate::session) async fn inspected(
        recall: &Context,
        services: &crate::session::runner::Services,
        owner: &session::Info,
        inspection: analysis::Inspection,
        lessons: Arc<dyn Lessons>,
    ) -> Option<Self> {
        let analysis = services.analysis.as_ref()?;
        let reviewer = services
            .store
            .get_async(&inspection.reviewer)
            .await
            .ok()??;
        if owner.id != inspection.session
            || owner.location != services.location
            || owner.location != reviewer.location
            || owner.project_id != reviewer.project_id
            || reviewer.parent_id.is_some()
            || reviewer.revert.is_some()
        {
            return None;
        }
        let agent = services
            .agents
            .snapshot()
            .resolve(reviewer.agent.as_ref())?
            .id
            .clone();
        if agent.as_str() == Some(analysis::AGENT) {
            return None;
        }
        let mut source = Self::open(
            recall,
            &services.store,
            services.configuration.as_ref(),
            &reviewer,
            &agent,
            lessons,
        )
        .await?;
        source.access.inspection = Some((analysis.clone(), inspection));
        source.access.current().await.then_some(source)
    }

    pub(crate) async fn restore(
        &self,
        id: &str,
        revision: &str,
        withheld: bool,
    ) -> Option<(Lesson, Assignment)> {
        let (lesson, assignment) = self
            .lessons
            .restore(self.access.scope(), id, revision)
            .await?;
        (lesson.id == id
            && lesson.revision == revision
            && lesson.withheld == withheld
            && assignment.id == id
            && assignment.revision == revision
            && assignment.withheld == withheld
            && !assignment.trial.is_empty())
        .then_some((lesson, assignment))
    }
}
