use super::unavailable;
use crate::dispatch::Failure;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use ycoding_core::{
    exec,
    meeting::{
        config::MeetingConfig,
        discovery,
        intelligence::ServiceMcp,
        owner::{Catalog, CatalogModel},
        participant::Coordinator,
        runtime::SessionFactory,
        service::{MeetingService, ServiceOptions, saved_config},
        store::{CaptureMeeting, MeetingDatabase},
        transcription::create_live_provider,
        yecho::{Error as YechoError, PrivateMediaSlot, default_private_audio_sink},
    },
    platform::{git, project_identity},
    resources::{
        config::{Configuration, MeetingSettings, Roots},
        credential, mcp, model,
    },
    session::{
        analysis::{Analysis, Generator},
        execution::Execution,
        store::Service,
    },
    ycoding_schema::{LosslessString, location, project},
    ycoding_store::Client,
};

type Key = (LosslessString, Option<LosslessString>);

pub(super) struct Meetings {
    inner: Arc<MeetingsInner>,
}

struct MeetingsInner {
    enabled: bool,
    entries: maitake_sync::Mutex<Option<BTreeMap<Key, Entry>>>,
}

enum Entry {
    Pending(PendingMeeting),
    Started(Meeting),
}

struct PendingMeeting {
    handle: Arc<LocationMeeting>,
    client: Client,
    meeting_dir: PathBuf,
    reference: location::Ref,
    project: project::Id,
    project_directory: PathBuf,
    vcs: Option<LosslessString>,
    mcp: Arc<mcp::Service>,
    models: Arc<model::Resolver>,
    configuration: Arc<Configuration>,
    meeting: MeetingSettings,
    analysis: Arc<Analysis>,
}

struct Meeting {
    handle: Arc<LocationMeeting>,
    service: MeetingService,
    participant: Arc<Coordinator>,
    analysis: Arc<Analysis>,
    mcp: Arc<ServiceMcp>,
    models: Arc<Mutex<Arc<model::Resolver>>>,
}

#[derive(Clone)]
struct StartedHandles {
    participant: Arc<Coordinator>,
    database: MeetingDatabase,
    runtime: Arc<ycoding_core::meeting::runtime::MeetingRuntime>,
    view_url: String,
}

pub(crate) struct LocationMeeting {
    key: Key,
    inner: Arc<MeetingsInner>,
    meeting_dir: PathBuf,
    configuration: Arc<Configuration>,
    meeting: Mutex<MeetingSettings>,
    started: Mutex<Option<StartedHandles>>,
    private_media: PrivateMediaSlot,
    history: Arc<async_lock::Mutex<()>>,
}

pub(super) struct Attached {
    pub participant: Option<Arc<Coordinator>>,
    pub analysis: Arc<Analysis>,
    pub database: Option<MeetingDatabase>,
    pub handle: Arc<LocationMeeting>,
}

pub(super) struct Target<'a> {
    pub reference: location::Ref,
    pub project: project::Id,
    pub project_directory: &'a Path,
    pub git: &'a git::Service,
    pub directory: &'a Path,
    pub mcp: Arc<mcp::Service>,
    pub models: Arc<model::Resolver>,
    pub configuration: Arc<Configuration>,
    pub meeting: MeetingSettings,
}

impl Meetings {
    pub fn new(enabled: bool) -> Self {
        Self {
            inner: Arc::new(MeetingsInner {
                enabled,
                entries: maitake_sync::Mutex::new(Some(BTreeMap::new())),
            }),
        }
    }

    pub async fn attach(
        &self,
        client: &Client,
        roots: &Roots,
        data_home: Option<&Path>,
        beta: bool,
        target: Target<'_>,
    ) -> Option<Attached> {
        let mut entries = self.inner.entries.lock().await;
        let entries = entries.as_mut()?;
        let key = (
            target.reference.directory.as_lossless().clone(),
            target
                .reference
                .workspace_id
                .as_ref()
                .map(|id| id.as_lossless().clone()),
        );
        match entries.get_mut(&key) {
            Some(Entry::Started(meeting)) => {
                meeting.mcp.replace(target.mcp);
                *meeting
                    .models
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = target.models;
                return Some(meeting.attached());
            }
            Some(Entry::Pending(pending)) if !self.inner.enabled => {
                pending.mcp = target.mcp;
                pending.models = target.models;
                pending.configuration = target.configuration;
                pending.meeting = target.meeting.clone();
                *pending
                    .handle
                    .meeting
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = target.meeting;
                return Some(Attached {
                    participant: None,
                    analysis: pending.analysis.clone(),
                    database: None,
                    handle: pending.handle.clone(),
                });
            }
            Some(Entry::Pending(_)) | None => {}
        }
        let meeting_dir = match meeting_directory(
            target.directory,
            key.1.as_ref(),
            roots,
            data_home,
            beta,
        ) {
            Ok(dir) => dir,
            Err(error) => {
                tracing::error!(%error, "Meeting directory resolution failed for this Location");
                return None;
            }
        };
        let analysis = match entries.get(&key) {
            Some(Entry::Pending(pending)) => pending.analysis.clone(),
            _ => match MeetingConfig::defaults_with_meeting(&target.meeting) {
                Ok(config) => Analysis::new(config.analysis.max_characters as usize),
                Err(error) => {
                    tracing::error!(%error, "Meeting configuration failed for this Location");
                    return None;
                }
            },
        };
        let handle = match entries.get(&key) {
            Some(Entry::Pending(pending)) => pending.handle.clone(),
            _ => Arc::new(LocationMeeting {
                key: key.clone(),
                inner: self.inner.clone(),
                meeting_dir: meeting_dir.clone(),
                configuration: target.configuration.clone(),
                meeting: Mutex::new(target.meeting.clone()),
                started: Mutex::new(None),
                private_media: PrivateMediaSlot::new(),
                history: Arc::default(),
            }),
        };
        if !self.inner.enabled {
            let vcs = resolve_vcs(target.git, target.directory, &target.project)
                .map_err(|error| {
                    tracing::error!(%error, "Meeting project identity failed for this Location");
                })
                .ok()?;
            let pending = PendingMeeting {
                handle: handle.clone(),
                client: client.clone(),
                meeting_dir,
                reference: target.reference,
                project: target.project,
                project_directory: target.project_directory.to_path_buf(),
                vcs,
                mcp: target.mcp,
                models: target.models,
                configuration: target.configuration,
                meeting: target.meeting,
                analysis: analysis.clone(),
            };
            entries.insert(key, Entry::Pending(pending));
            return Some(Attached {
                participant: None,
                analysis,
                database: None,
                handle,
            });
        }
        let vcs = match resolve_vcs(target.git, target.directory, &target.project) {
            Ok(vcs) => vcs,
            Err(error) => {
                tracing::error!(%error, "Meeting project identity failed for this Location");
                return None;
            }
        };
        match start_with_analysis(
            client,
            meeting_dir,
            StartInput {
                reference: target.reference,
                project: target.project,
                project_directory: target.project_directory,
                vcs,
                mcp: target.mcp,
                models: target.models,
                meeting: target.meeting,
            },
            analysis,
            handle,
        )
        .await
        {
            Ok(meeting) => {
                let attached = meeting.attached();
                entries.insert(key, Entry::Started(meeting));
                Some(attached)
            }
            Err(error) => {
                tracing::error!(%error, "Meeting runtime failed to start for this Location");
                None
            }
        }
    }

    pub async fn shutdown(&self) -> Result<(), Failure> {
        let entries = self.inner.entries.lock().await.take().unwrap_or_default();
        let mut failure = None;
        for entry in entries.into_values() {
            match entry {
                Entry::Pending(pending) => {
                    pending.handle.clear_started();
                }
                Entry::Started(meeting) => {
                    meeting.handle.clear_started();
                    if meeting.participant.shutdown().await.is_err() {
                        failure.get_or_insert_with(|| unavailable("Meeting participant shutdown"));
                    }
                    if let Err(error) = meeting.service.shutdown().await {
                        tracing::error!(%error, "Meeting runtime shutdown failed");
                        failure.get_or_insert_with(|| unavailable("Meeting runtime shutdown"));
                    }
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

impl Meeting {
    fn attached(&self) -> Attached {
        Attached {
            participant: Some(self.participant.clone()),
            analysis: self.analysis.clone(),
            database: Some(self.service.runtime().database().clone()),
            handle: self.handle.clone(),
        }
    }
}

pub(crate) fn local_media_owner(connection_id: &str) -> Option<String> {
    let trimmed = connection_id.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let candidate = format!("local:{trimmed}");
    if candidate.len() <= 128 {
        Some(candidate)
    } else {
        let digest = ycoding_core::session::prompt_cache::sha256(trimmed);
        Some(format!("local-sha:{}", &digest[..32]))
    }
}

impl LocationMeeting {
    pub(crate) fn activate_private_media(&self, owner: &str) -> Result<Option<u64>, YechoError> {
        let Some(sink) = default_private_audio_sink() else {
            return Ok(None);
        };
        let host = self
            .started
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .and_then(|started| started.runtime.yecho().cloned())
            .ok_or_else(|| {
                YechoError::new(
                    "shutdown",
                    "Meeting voice service is not active for private media binding.",
                )
            })?;
        let token =
            self.private_media
                .activate_if_current(&host, owner, Some(sink), None, || {
                    self.started
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .as_ref()
                        .and_then(|started| started.runtime.yecho())
                        .is_some_and(|current| Arc::ptr_eq(current, &host))
                })?;
        Ok(Some(token))
    }

    pub(crate) fn release_private_media(&self, owner: &str, token: u64) -> bool {
        self.private_media.disconnect(owner, token)
    }

    pub(crate) fn release_private_media_owner(&self, owner: &str) -> bool {
        self.private_media.disconnect_owner(owner)
    }

    fn clear_started(&self) {
        self.private_media.release_with(|| {
            let _ = self
                .started
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take();
        });
    }

    pub fn coordinator(&self) -> Option<Arc<Coordinator>> {
        self.started
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map(|started| started.participant.clone())
    }

    pub(crate) async fn present_capture_page(&self, key: String) -> bool {
        let Some(url) = self
            .started
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .and_then(|started| {
                started
                    .view_url
                    .split_once('#')
                    .map(|(base, _)| format!("{base}#key={key}"))
            })
        else {
            return false;
        };
        exec::spawn_blocking(move || {
            use std::process::{Command, Stdio};
            let program = if cfg!(target_os = "macos") {
                "/usr/bin/open"
            } else if cfg!(target_os = "linux")
                && (std::env::var_os("DISPLAY").is_some()
                    || std::env::var_os("WAYLAND_DISPLAY").is_some())
            {
                "xdg-open"
            } else {
                return false;
            };
            Command::new(program)
                .arg(url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
        .await
        .unwrap_or(false)
    }

    pub async fn settings(&self) -> MeetingSettings {
        let configuration = self.configuration.clone();
        if let Ok(Ok(snapshot)) = exec::spawn_blocking(move || configuration.snapshot()).await {
            let meeting = snapshot.meeting();
            *self
                .meeting
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = meeting.clone();
            return meeting;
        }
        self.meeting
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub async fn history_guard(&self) -> async_lock::MutexGuardArc<()> {
        self.history.lock_arc().await
    }

    pub fn history_database(&self) -> Result<Option<MeetingDatabase>, String> {
        if let Some(started) = self
            .started
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
        {
            return Ok(Some(started.database.clone()));
        }
        let path = self.meeting_dir.join("meetings.redb");
        if !path.is_file() {
            return Ok(None);
        }
        MeetingDatabase::open(&path)
            .map(Some)
            .map_err(|error| error.to_string())
    }

    pub async fn capture_meeting(
        &self,
        id: Option<String>,
    ) -> Result<Option<CaptureMeeting>, String> {
        let _history = self.history_guard().await;
        let _entries = self.inner.entries.lock().await;
        let started = self
            .started
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map(|started| started.runtime.clone());
        let path = self.meeting_dir.join("meetings.redb");
        let (database, found) = exec::spawn_blocking(move || {
            if let Some(runtime) = started {
                let found = runtime
                    .capture_meeting(id.as_deref())
                    .map_err(|error| error.0);
                return (None, found);
            }
            if !path.is_file() {
                return (None, Ok(None));
            }
            let database = match MeetingDatabase::open(&path) {
                Ok(database) => database,
                Err(error) => return (None, Err(error.0)),
            };
            let found = match &id {
                Some(id) => database.capture_meeting(id, false, None),
                None => database.running_capture(false, None),
            }
            .map_err(|error| error.0);
            (Some(database), found)
        })
        .await
        .map_err(|_| "Meeting history task failed".to_owned())?;
        if let Some(database) = database {
            database.close().await.map_err(|error| error.0)?;
        }
        found
    }

    pub async fn start(&self) -> Result<Arc<Coordinator>, String> {
        let settings = self.settings().await;
        if let Some(issue) = settings.setup_issue() {
            return Err(issue);
        }
        if let Some(coordinator) = self.coordinator() {
            return Ok(coordinator);
        }
        let _history = self.history_guard().await;
        let mut entries = self.inner.entries.lock().await;
        let entries = entries
            .as_mut()
            .ok_or_else(|| "Meeting service is stopping".to_owned())?;
        let pending = match entries.get(&self.key) {
            Some(Entry::Started(meeting)) => return Ok(meeting.participant.clone()),
            Some(Entry::Pending(pending)) => pending,
            None => return Err("Meeting Location is not attached".to_owned()),
        };
        let meeting = start_with_analysis(
            &pending.client,
            pending.meeting_dir.clone(),
            StartInput {
                reference: pending.reference.clone(),
                project: pending.project.clone(),
                project_directory: &pending.project_directory,
                vcs: pending.vcs.clone(),
                mcp: pending.mcp.clone(),
                models: pending.models.clone(),
                meeting: settings,
            },
            pending.analysis.clone(),
            pending.handle.clone(),
        )
        .await?;
        let participant = meeting.participant.clone();
        entries.insert(self.key.clone(), Entry::Started(meeting));
        Ok(participant)
    }

    pub async fn start_tool(&self) -> Result<ycoding_core::meeting::tool::StartedMeeting, String> {
        let _ = self.start().await?;
        let started = self
            .started
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
            .ok_or_else(|| "Meeting service is not started".to_owned())?;
        Ok(ycoding_core::meeting::tool::StartedMeeting {
            runtime: started.runtime,
            view_url: started.view_url,
        })
    }
}

fn meeting_directory(
    directory: &Path,
    workspace: Option<&LosslessString>,
    roots: &Roots,
    data_home: Option<&Path>,
    beta: bool,
) -> Result<PathBuf, String> {
    let stable: PathBuf = discovery::directory(directory, data_home, &roots.os_home)
        .map_err(|error| error.to_string())?;
    let name = stable
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Meeting Location key is missing")?;
    let base = if beta {
        roots.data.join("meeting").join(name)
    } else {
        stable.clone()
    };
    let Some(workspace) = workspace else {
        return Ok(base);
    };
    let workspace = ycoding_core::ycoding_schema::stringify_json(
        &ycoding_core::ycoding_schema::JsonValue::String(workspace.clone()),
    );
    let digest = ycoding_core::session::prompt_cache::sha256(&format!(
        "meeting-workspace:{name}:{workspace}"
    ));
    Ok(base.with_file_name(&digest[..32]))
}

fn resolve_vcs(
    git: &git::Service,
    directory: &Path,
    project: &project::Id,
) -> Result<Option<LosslessString>, String> {
    let resolved = project_identity::resolve(git, directory).map_err(|error| error.to_string())?;
    Ok(resolved
        .vcs
        .filter(|_| project.as_lossless().as_str() == Some(&resolved.id))
        .map(|vcs| vcs.kind.as_str().into()))
}

struct StartInput<'a> {
    reference: location::Ref,
    project: project::Id,
    project_directory: &'a Path,
    vcs: Option<LosslessString>,
    mcp: Arc<mcp::Service>,
    models: Arc<model::Resolver>,
    meeting: MeetingSettings,
}

async fn start_with_analysis(
    client: &Client,
    directory: PathBuf,
    target: StartInput<'_>,
    analysis: Arc<Analysis>,
    handle: Arc<LocationMeeting>,
) -> Result<Meeting, String> {
    let execution = Execution::global().ok_or("Session execution is not installed")?;
    let config = saved_config(
        &directory,
        MeetingConfig::defaults_with_meeting(&target.meeting).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let now = crate::ids::now_millis();
    let project = ycoding_core::ycoding_store::project::Project {
        id: target.project.as_lossless().clone(),
        worktree: target
            .project_directory
            .to_str()
            .ok_or("Meeting Project directory is not UTF-8")?
            .into(),
        vcs: target.vcs,
        name: None,
        icon_url: None,
        icon_url_override: None,
        icon_color: None,
        time_created: now,
        time_updated: now,
        time_initialized: None,
        sandboxes: vec![],
        commands: None,
    };
    let store = Service::new(client.clone());
    let coordinator = execution.coordinator().clone();
    let generator = Arc::new(Generator::new(
        store.clone(),
        coordinator.clone(),
        analysis.clone(),
        target.reference.clone(),
        target.project.clone(),
        None,
    ));
    let sessions = analysis.clone();
    let (reference, project_id) = (target.reference, target.project);
    let create_session: SessionFactory = Arc::new(move |parent, selection| {
        let store = store.clone();
        let project = project.clone();
        let generator = selection.reference().map(|model| {
            Generator::new(
                store.clone(),
                coordinator.clone(),
                sessions.clone(),
                reference.clone(),
                project_id.clone(),
                model,
            )
        });
        Box::pin(async move {
            let generator = generator.map_err(|error| error.to_string())?;
            store
                .record_project(project, None)
                .await
                .map_err(|error| error.to_string())?;
            generator.create_session(parent.as_deref()).await
        })
    });
    let mcp = Arc::new(ServiceMcp::shared(target.mcp));
    let models = Arc::new(Mutex::new(target.models));
    let credentials = credential::Service::new(client.clone());
    let source = models.clone();
    let catalog: Catalog = Arc::new(move || {
        let resolver = source
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let listed = credentials
            .all()
            .map(|saved| catalog_models(&resolver.catalog().available(&saved)))
            .map_err(|error| error.to_string());
        Box::pin(async move { listed })
    });
    let live_credentials = credential::Service::new(client.clone());
    let mut options = ServiceOptions::new(directory.clone(), config, create_session);
    options.provider_factory = Some(Arc::new(move |transcription| {
        create_live_provider(transcription, live_credentials.clone())
    }));
    options.generator = Some(generator);
    options.analysis = Some(analysis.clone());
    options.mcp = Some(mcp.clone());
    options.catalog = Some(catalog);
    options.yecho_credentials = Some(credential::Service::new(client.clone()));
    let service = MeetingService::start(options)
        .await
        .map_err(|error| error.to_string())?;
    let participant = Coordinator::new_with_meeting(
        service.runtime().clone(),
        directory,
        credential::Service::new(client.clone()),
        Some(handle.configuration.clone()),
    )
    .await;
    *handle
        .started
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(StartedHandles {
        participant: participant.clone(),
        database: service.runtime().database().clone(),
        runtime: service.runtime().clone(),
        view_url: service.view_url(),
    });
    Ok(Meeting {
        handle,
        participant,
        service,
        analysis,
        mcp,
        models,
    })
}

fn catalog_models(models: &[ycoding_core::ycoding_schema::model::Info]) -> Vec<CatalogModel> {
    models
        .iter()
        .filter_map(|info| {
            let text = |value: &LosslessString| value.to_utf8().ok();
            let id = text(&info.id)?;
            Some(CatalogModel {
                provider_id: text(&info.provider_id.0)?,
                name: text(&info.name)
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| id.clone()),
                id,
                enabled: Some(info.enabled),
                status: text(&info.status),
                variants: info
                    .variants
                    .iter()
                    .filter_map(|variant| text(&variant.id))
                    .collect(),
                profiles: info
                    .profiles
                    .iter()
                    .flatten()
                    .filter_map(|profile| text(&profile.name.0))
                    .collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn meeting_history_is_not_shared_by_workspaces_at_the_same_real_directory() {
        let fixture = super::super::tests::fixture("{}", "{}");
        let locations = fixture.locations();
        let first = fixture.services(&locations);
        let directory = first.info.directory.as_lossless();
        let history = |services: &crate::LocationServices| {
            services
                .production
                .as_ref()
                .unwrap()
                .meeting
                .as_ref()
                .unwrap()
                .meeting_dir
                .clone()
        };
        let legacy = history(&first);
        assert_eq!(legacy.file_name().unwrap().len(), 32);
        let alternate = locations
            .location(directory, Some(&"wrk_other".into()))
            .unwrap();
        let another = locations
            .location(directory, Some(&"wrk_second".into()))
            .unwrap();
        let other = history(&alternate);
        assert_ne!(
            legacy, other,
            "a workspace must not open the unscoped history"
        );
        assert_ne!(other, history(&another));
        assert_eq!(
            other,
            history(
                &locations
                    .location(directory, Some(&"wrk_other".into()))
                    .unwrap()
            )
        );
        assert_eq!(
            legacy,
            history(&locations.location(directory, None).unwrap())
        );
        assert!(!other.join("meetings.redb").exists());
        assert!(
            alternate
                .production
                .as_ref()
                .unwrap()
                .meeting
                .as_ref()
                .unwrap()
                .history_database()
                .unwrap()
                .is_none()
        );
        locations.close().unwrap();
    }
}
