use super::{Production, composition::Composition, meeting::Meetings, unavailable};
use crate::dispatch::Failure;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use ycoding_core::{
    event_feed::Feed,
    platform::{browser, computer, git, repository_cache, ripgrep_binary},
    resources::{auth, catalog, credential, discovery, model},
    session::{execution, store::Service},
    ycoding_schema::location,
    ycoding_store::Client,
};

pub(super) type LivePlanners = Arc<
    Mutex<
        Vec<(
            location::Ref,
            std::sync::Weak<ycoding_core::tools::policy::helper::Models>,
        )>,
    >,
>;

pub(super) struct Globals {
    pub composition: Composition,
    pub clock: Arc<dyn ycoding_core::session::runner::Clock>,
    pub generation: ycoding_core::generation_activity::Service,
    pub usage_dashboard: ycoding_core::usage_dashboard::Service,
    pub usage_views: ycoding_core::usage_view::Service,
    pub coordination: ycoding_core::coordination::Service,
    pub coordination_runtime:
        Arc<std::sync::OnceLock<ycoding_core::coordination::runtime::Runtime>>,
    pub local_mcp: Arc<std::sync::OnceLock<Arc<crate::dots::LocalMcp>>>,
    pub catalog: Arc<catalog::models_dev::Service>,
    pub providers: model::ProviderContext,
    pub preparation: auth::Preparation,
    pub accounts: maitake_sync::Mutex<catalog::AccountCatalog>,
    pub account_discovery: maitake_sync::Mutex<()>,
    #[cfg(test)]
    pub after_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub claude: model::ClaudeHost,
    pub antigravity: ycoding_core::tools::builtin::antigravity::CatalogSource,
    pub wellknown: Arc<auth::integration::WellKnown>,
    pub auth: auth::integration::Draft,
    pub repositories: Arc<repository_cache::Service>,
    pub ripgrep: Arc<ripgrep_binary::Service>,
    pub semantic: Arc<ycoding_core::resources::recall::semantic::Semantic>,
    pub browser: Arc<browser::service::Service>,
    pub interaction: Arc<ycoding_core::platform::interaction::Authority>,
    pub live_planners: LivePlanners,
    pub decision_feedback: Arc<ycoding_core::resources::decision::feedback::Feedback>,
    pub decision_limits: Arc<ycoding_core::resources::decision::Limits>,
    _interaction_observation: ycoding_core::ycoding_store::ProjectionObservation,
    pub isolated_executor: Arc<dyn browser::isolated::Executor>,
    pub admission: Arc<browser::admission::Admission>,
    pub sessions: browser::bridge::SessionCheck,
    pub meetings: Meetings,
    pub watcher: Arc<ycoding_core::platform::filesystem::watcher::Service>,
    pub lsp: Arc<ycoding_core::lsp::service::Service>,
    pub computer: Arc<ycoding_core::platform::computer::service::Coordinator>,
    pub locations: Arc<std::sync::OnceLock<crate::locations::WeakLocations>>,
    computer_client: Arc<ComputerClient>,
    controls: maitake_sync::Mutex<Option<super::controls::Owner>>,
    worker: Mutex<Option<catalog::models_dev::RefreshWorker>>,
}

impl Globals {
    pub(super) async fn semantic(
        client: Client,
        production: &Production,
    ) -> Result<Arc<ycoding_core::resources::recall::semantic::Semantic>, Failure> {
        let data = production.configuration.roots.data.clone();
        ycoding_core::exec::spawn_blocking(move || {
            ycoding_core::tools::builtin::memory::Memory::start_semantic(&client, &data)
        })
        .await
        .map_err(|_| unavailable("local embedding selection"))
    }

    /// Each named Claude Code profile is an isolated `CLAUDE_CONFIG_DIR` below the
    /// runtime's data root; sign-in, status and adapter launches all use that directory.
    pub(super) fn claude_accounts(data: &std::path::Path) -> Result<auth::claude::Store, Failure> {
        Ok(auth::claude::Store::new(
            auth::claude::Source::system(data.join("claude-profiles"))
                .map_err(|_| unavailable("Claude account source"))?,
            auth::Client::provider("anthropic", env!("CARGO_PKG_VERSION"))
                .map_err(|_| unavailable("Claude account store"))?,
        ))
    }

    #[cfg(test)]
    pub fn start(
        client: Client,
        production: &Production,
        credentials: credential::Service,
        events: Feed,
        git: Arc<git::Service>,
        composition: Composition,
        accounts: auth::claude::Store,
    ) -> Result<Arc<Self>, Failure> {
        let semantic = ycoding_core::tools::builtin::memory::Memory::start_semantic(
            &client,
            &production.configuration.roots.data,
        );
        Self::start_with_catalog(
            client,
            production,
            credentials,
            events,
            git,
            composition,
            accounts,
            super::model_catalog(production.catalog.clone(), None)?,
            super::load_global_configuration(&production.configuration)?.as_ref(),
            semantic,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_with_catalog(
        client: Client,
        production: &Production,
        credentials: credential::Service,
        events: Feed,
        git: Arc<git::Service>,
        composition: Composition,
        accounts: auth::claude::Store,
        catalog: Arc<catalog::models_dev::Service>,
        global: &ycoding_core::resources::config::Configuration,
        semantic: Arc<ycoding_core::resources::recall::semantic::Semantic>,
    ) -> Result<Arc<Self>, Failure> {
        catalog
            .event_source
            .bind(events.clone(), None)
            .map_err(|_| unavailable("model catalog events"))?;
        let providers = model::ProviderContext::new(
            production.configuration.env.clone(),
            env!("CARGO_PKG_VERSION"),
        )
        .map_err(|_| unavailable("provider context"))?;
        let preparation = auth::Preparation {
            antigravity: auth::antigravity::client(&production.configuration.env)
                .map_err(|_| unavailable("Antigravity identity"))?,
            providers: Some(providers.clone()),
            ..Default::default()
        };
        let antigravity = ycoding_core::tools::builtin::antigravity::CatalogSource::local(
            production
                .configuration
                .env
                .get("PATH")
                .map(Into::into)
                .unwrap_or_default(),
            Some(production.configuration.roots.home.clone()),
        );
        let quota =
            model::quota::Service::new(credentials.clone(), model::quota::Endpoints::provider())
                .map_err(|_| unavailable("provider usage"))?
                .with_configuration(global)
                .map_err(|_| unavailable("provider usage configuration"))?
                .with_version(env!("CARGO_PKG_VERSION"))
                .with_auth(preparation.clone(), Some(accounts.clone()))
                .with_events(events.clone())
                .with_store(client.clone())
                .with_antigravity(antigravity.clone());
        let claude = model::ClaudeHost {
            accounts: accounts.clone(),
            credentials: credentials.clone(),
            sessions: Service::new(client.clone()),
            quota,
            settings: Default::default(),
            policy: None,
        };
        let mut auth = auth::integration::Draft::default();
        preparation
            .register(&mut auth, &production.configuration.env, Some(&accounts))
            .map_err(|_| unavailable("native account methods"))?;
        let mut account_catalog =
            catalog::AccountCatalog::new(preparation.clone(), production.configuration.env.clone())
                .map_err(|_| unavailable("account catalog"))?;
        account_catalog.claude = Some(accounts);
        let wellknown = Arc::new(auth::integration::WellKnown::new(
            discovery::wellknown::Service::new(
                client.clone(),
                production.configuration.env.clone(),
            )
            .map_err(|_| unavailable("wellknown source"))?,
        ));
        let roots = &production.configuration.roots;
        let live_planners = LivePlanners::default();
        let decision_feedback =
            ycoding_core::resources::decision::feedback::Feedback::open(&roots.data)
                .unwrap_or_else(|error| {
                    tracing::warn!(error = %error, "decision feedback starts empty");
                    Default::default()
                });
        let (interaction, interaction_observation) = interaction(
            &client,
            &events,
            global.live_control(),
            live_planners.clone(),
            production
                .configuration
                .env
                .get(crate::launch::FRONTEND_EXECUTABLE_KEY)
                .map(String::as_str),
            roots,
            &composition,
        )?;
        let admission = Arc::new(browser::admission::Admission::default());
        let store = Service::new(client.clone());
        let sessions: browser::bridge::SessionCheck = Arc::new(move |id| {
            ycoding_core::ycoding_schema::session::Id::new(id.as_lossless().clone())
                .ok()
                .and_then(|id| store.get(&id).ok().flatten())
                .is_some_and(|session| session.time.archived.is_none())
        });
        let browser = browser::service::Service::new(
            credentials,
            admission.clone(),
            sessions.clone(),
            Default::default(),
        );
        #[cfg(unix)]
        let isolated_executor: Arc<dyn browser::isolated::Executor> =
            Arc::new(browser::chrome_executor::IsolatedChrome::installed());
        #[cfg(not(unix))]
        let isolated_executor: Arc<dyn browser::isolated::Executor> = Arc::new(UnsupportedIsolated);
        let platform = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            other => other,
        };
        let computer_client = Arc::new(ComputerClient::new(
            platform,
            production
                .configuration
                .env
                .get(crate::launch::FRONTEND_EXECUTABLE_KEY)
                .map(String::as_str),
            Arc::new(computer::macos::LaunchServices),
        )?);
        let computer = ycoding_core::platform::computer::service::Coordinator::new(
            computer_client.clone(),
            platform,
        );
        computer.set_history_directory(
            roots
                .data
                .join(ycoding_core::platform::computer::history::DIRECTORY_NAME),
        );
        let repositories = Arc::new(repository_cache::Service::new(
            roots.repos.clone(),
            roots.state.clone(),
            git,
        ));
        let ripgrep = Arc::new(
            ripgrep_binary::Service::new(roots.bin.clone())
                .map_err(|_| unavailable("ripgrep acquisition"))?,
        );
        let clock: Arc<dyn ycoding_core::session::runner::Clock> =
            Arc::new(ycoding_core::session::runner::WallClock);
        let generation =
            ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos());
        let locations: Arc<std::sync::OnceLock<crate::locations::WeakLocations>> = Arc::default();
        let pricing_locations = locations.clone();
        let coordination = ycoding_core::coordination::Service::new(client.clone(), events.clone());
        let views = ycoding_core::usage_view::Service::new(
            Service::new(client.clone()),
            Some(Arc::new(move |reference| {
                pricing_locations
                    .get()
                    .and_then(|locations| locations.upgrade())
                    .ok_or(ycoding_core::ycoding_store::Error::Incompatible(
                        "Location pricing unavailable",
                    ))?
                    .pricing(reference)
            })),
        );
        let meter_clock = clock.clone();
        let usage_dashboard = ycoding_core::usage_dashboard::Service::new(
            views.clone(),
            generation.clone(),
            Arc::new(move || (meter_clock.now(), meter_clock.nanos())),
        );
        let watcher = Arc::new(ycoding_core::platform::filesystem::watcher::Service::new(
            true,
        ));
        let globals = Arc::new(Self {
            decision_feedback: Arc::new(decision_feedback),
            decision_limits: Arc::default(),
            composition,
            clock,
            generation,
            usage_dashboard,
            usage_views: views,
            coordination,
            coordination_runtime: Arc::default(),
            local_mcp: Arc::default(),
            catalog,
            providers,
            preparation,
            accounts: maitake_sync::Mutex::new(account_catalog),
            account_discovery: maitake_sync::Mutex::new(()),
            #[cfg(test)]
            after_read: Mutex::new(None),
            claude,
            antigravity,
            wellknown,
            auth,
            repositories,
            ripgrep,
            semantic,
            browser,
            interaction,
            live_planners,
            _interaction_observation: interaction_observation,
            isolated_executor,
            admission,
            sessions,
            meetings: Meetings::new(production.meeting),
            lsp: ycoding_core::lsp::service::Service::new(ycoding_core::lsp::service::Options {
                max_servers: 8,
                watcher: Some(watcher.clone()),
            }),
            watcher,
            computer,
            locations,
            computer_client,
            controls: maitake_sync::Mutex::new(None),
            worker: Mutex::new(None),
        });
        globals.composition.bind_reports(
            &client,
            globals.usage_views.clone(),
            globals.claude.quota.clone(),
            globals.locations.clone(),
        );
        globals.composition.run(async {
            *globals.controls.lock().await = Some(globals.control_owner(&client, events)?);
            Ok(())
        })?;
        Ok(globals)
    }

    pub fn start_catalog_refresh(&self) -> Result<(), Failure> {
        let mut guard = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.is_some() {
            return Ok(());
        }
        let catalog = self.catalog.clone();
        *guard = self.composition.run(async move { Ok(catalog.start()) })?;
        Ok(())
    }

    pub fn usage_changed(&self, location: Option<&location::Ref>) {
        if let Some(location) = location
            && self
                .locations
                .get()
                .and_then(|locations| locations.upgrade())
                .and_then(|locations| {
                    locations
                        .loaded_location(
                            location.directory.as_lossless(),
                            location.workspace_id.as_ref().map(|id| id.as_lossless()),
                        )
                        .ok()
                })
                .is_none()
        {
            return;
        }
        match location {
            Some(location) => self.usage_views.location_changed(location),
            None => self.usage_views.invalidate(),
        }
        self.composition.wake().notify();
    }

    pub fn replace_models(
        &self,
        location: &location::Ref,
        models: &model::Resolver,
        catalog: catalog::Catalog,
    ) -> Result<(), model::Error> {
        let loaded = self
            .locations
            .get()
            .and_then(|locations| locations.upgrade())
            .and_then(|locations| {
                locations
                    .loaded_location(
                        location.directory.as_lossless(),
                        location.workspace_id.as_ref().map(|id| id.as_lossless()),
                    )
                    .ok()
            });
        let result = if loaded.is_some() {
            self.usage_views
                .catalog_changed(Some(location), || models.replace(catalog))
        } else {
            models.replace(catalog)
        };
        self.composition.wake().notify();
        result
    }

    fn control_owner(
        &self,
        client: &Client,
        events: Feed,
    ) -> Result<super::controls::Owner, Failure> {
        let paired = self.browser.clone();
        let native = self.computer.clone();
        let locations = self.locations.clone();
        let usage_views = self.usage_views.clone();
        let wake = self.composition.wake();
        let usage_locations = self.locations.clone();
        super::controls::Owner::start(
            client,
            events,
            Arc::new(move |location| {
                if let Some(location) = location
                    && usage_locations
                        .get()
                        .and_then(|locations| locations.upgrade())
                        .and_then(|locations| {
                            locations
                                .loaded_location(
                                    location.directory.as_lossless(),
                                    location.workspace_id.as_ref().map(|id| id.as_lossless()),
                                )
                                .ok()
                        })
                        .is_none()
                {
                    return;
                }
                usage_views.catalog_changed(location, || {});
                wake.notify();
            }),
            Arc::new(move |session, lifecycle| {
                let paired = paired.clone();
                let native = native.clone();
                let locations = locations.get().and_then(|locations| locations.upgrade());
                Box::pin(async move {
                    let interrupt = !matches!(lifecycle, browser::service::Lifecycle::Archived);
                    let deleted = matches!(lifecycle, browser::service::Lifecycle::Deleted);
                    if interrupt && let Some(execution) = execution::Execution::global() {
                        if deleted {
                            execution.revoke_removed(&session);
                        } else {
                            let _ = execution.request_interrupt(&session);
                        }
                    }
                    let local = match locations.as_ref().filter(|_| interrupt) {
                        Some(locations) => locations.release_controls(&session).await,
                        None => Ok(()),
                    };
                    let browser = paired
                        .lifecycle(&session, lifecycle)
                        .await
                        .map_err(|_| unavailable("paired browser Session release"));
                    let computer = native
                        .release_session(
                            &session
                                .as_lossless()
                                .to_utf8()
                                .map_err(|_| unavailable("Session identity"))?,
                        )
                        .await
                        .map_err(|_| unavailable("computer Session release"));
                    if interrupt && let Some(execution) = execution::Execution::global() {
                        execution.await_idle(&session).await;
                    }
                    let processes = if deleted && let Some(locations) = locations {
                        let result = locations.retire_processes(&session).await;
                        locations.retire_session(&session).await;
                        result
                    } else {
                        Ok(())
                    };
                    local.and(browser).and(computer).and(processes)
                })
            }),
        )
    }

    pub async fn release_session(
        &self,
        session: ycoding_core::ycoding_schema::session::Id,
    ) -> Result<(), Failure> {
        match self.controls.lock().await.as_ref() {
            Some(owner) => {
                owner
                    .release(session, browser::service::Lifecycle::Moved)
                    .await
            }
            None => Err(unavailable("control lifecycle owner")),
        }
    }

    pub async fn flush_controls(&self) -> Result<(), Failure> {
        match self.controls.lock().await.as_ref() {
            Some(owner) => owner.flush().await,
            None => Ok(()),
        }
    }

    pub async fn stop_controls(&self) -> Result<(), Failure> {
        match self.controls.lock().await.take() {
            Some(owner) => owner.close().await,
            None => Ok(()),
        }
    }

    #[cfg(test)]
    pub async fn replace_computer(
        &mut self,
        client: &Client,
        computer: Arc<computer::service::Coordinator>,
        events: Feed,
    ) -> Result<(), Failure> {
        self.stop_controls().await?;
        self.computer = computer;
        *self.controls.lock().await = Some(self.control_owner(client, events)?);
        Ok(())
    }

    pub async fn close(&self) -> Result<(), Failure> {
        self.interaction.admit_captures(None);
        self.lsp.shutdown().await;
        let interaction = self
            .interaction
            .shutdown()
            .await
            .map_err(|_| unavailable("interaction platforms"));
        let dashboard = self
            .usage_dashboard
            .shutdown()
            .await
            .map_err(|_| unavailable("Usage dashboard worker"));
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let worker = match worker {
            Some(worker) => worker
                .shutdown()
                .await
                .map_err(|_| unavailable("model catalog worker")),
            None => Ok(()),
        };
        let controls = self.stop_controls().await;
        self.browser.shutdown();
        let computer = self
            .computer
            .shutdown()
            .await
            .map_err(|_| unavailable("computer coordinator"));
        let helper = self
            .computer_client
            .shutdown()
            .await
            .map_err(|_| unavailable("computer helper"));
        let quota = self
            .claude
            .quota
            .shutdown()
            .await
            .map_err(|_| unavailable("provider usage"));
        self.providers.shutdown().await;
        let claude = self
            .claude
            .accounts
            .shutdown()
            .await
            .map_err(|_| unavailable("Claude accounts"));
        worker
            .and(interaction)
            .and(dashboard)
            .and(controls)
            .and(computer)
            .and(helper)
            .and(quota)
            .and(claude)
    }
}

#[cfg(not(unix))]
struct UnsupportedIsolated;
#[cfg(not(unix))]
impl browser::isolated::Executor for UnsupportedIsolated {
    fn launch(
        &self,
        _: browser::isolated::Launch,
        _: see::sync::Receiver<bool>,
    ) -> ycoding_core::platform::computer::Future<
        '_,
        Result<Arc<dyn browser::isolated::Runtime>, browser::isolated::ExecutorError>,
    > {
        Box::pin(async {
            Err(browser::isolated::ExecutorError {
                message: "Isolated browser requires macOS arm64".into(),
                phase: browser::isolated::Phase::Predispatch,
            })
        })
    }
}

fn helper_application(
    frontend: Option<&str>,
) -> Result<std::path::PathBuf, computer::types::NativeError> {
    frontend.and_then(|executable| std::path::Path::new(executable).parent()).map(|directory| directory.join(ycoding_core::platform::interaction::macos::APPLICATION)).ok_or_else(|| computer::types::NativeError::new(
        computer::types::Code::HelperUnavailable,
        "Computer use requires --frontend-executable with the installed YCoding frontend path",
        computer::types::Outcome::NotStarted,
    ))
}
fn interaction_application(
    platform: &str,
    frontend: Option<&str>,
) -> Result<Option<PathBuf>, Failure> {
    use ycoding_core::platform::interaction::macos;
    let Some(frontend) = frontend
        .map(std::path::Path::new)
        .filter(|p| platform == "darwin" && p.is_absolute())
    else {
        return Ok(None);
    };
    let application = if frontend.ends_with("Contents/MacOS/ycoding-desktop")
        && let Some(contents) = frontend.ancestors().nth(2)
        && contents
            .parent()
            .and_then(std::path::Path::extension)
            .is_some_and(|extension| extension == "app")
    {
        contents.join("Helpers").join(macos::APPLICATION)
    } else if frontend
        .file_name()
        .is_some_and(|n| n == "ycoding" || n == "ycoding-node")
        && let Some(directory) = frontend.parent()
    {
        directory.join(macos::APPLICATION)
    } else {
        return Ok(None);
    };
    let executable = application.join("Contents/MacOS").join(macos::EXECUTABLE);
    let metadata = match std::fs::metadata(executable) {
        Ok(metadata) => metadata,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::NotADirectory
                    | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            return Ok(None);
        }
        Err(_) => return Err(unavailable("Interaction helper discovery")),
    };
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let executable = false;
    Ok((metadata.is_file() && executable).then_some(application))
}
fn interaction(
    client: &Client,
    events: &Feed,
    live_control: ycoding_core::platform::interaction::planner::Settings,
    planners: LivePlanners,
    frontend: Option<&str>,
    roots: &ycoding_core::resources::config::Roots,
    composition: &Composition,
) -> Result<
    (
        Arc<ycoding_core::platform::interaction::Authority>,
        ycoding_core::ycoding_store::ProjectionObservation,
    ),
    Failure,
> {
    use ycoding_core::{
        platform::interaction::{self, Authority, Error, Options},
        ycoding_schema::session,
    };
    let usable = Service::new(client.clone());
    let label = usable.clone();
    let changed = usable.clone();
    let facts = usable.clone();
    let sessions = usable.clone();
    let feed = events.clone();
    let pointer_speed = live_control.pointer_speed.as_str();
    let login_agent = live_control.login_agent;
    let active = Arc::new(std::sync::OnceLock::<std::sync::Weak<Authority>>::new());
    let emit = Arc::new(move |raw: &str, generation: &str, action: Option<&str>| {
        let Ok(id) = session::Id::new(raw) else {
            return;
        };
        let Ok(Some(info)) = changed.get(&id) else {
            return;
        };
        if feed
            .emit(
                ycoding_core::event_feed::Data::InteractionChanged(Box::new(
                    ycoding_core::event_feed::ephemeral::InteractionChanged {
                        session_id: id,
                        pill_action: action.map(Into::into),
                        generation: ycoding_core::ycoding_schema::interaction::Generation(
                            generation.into(),
                        ),
                    },
                )),
                Some(info.location),
            )
            .is_err()
        {
            tracing::warn!("Interaction state event could not be published");
        }
    });
    let pill_action = emit.clone();
    let panel = active.clone();
    let authority = Authority::new(Options {
        usable: Arc::new(move |raw| {
            session::Id::new(raw)
                .ok()
                .and_then(|id| usable.get(&id).ok().flatten())
                .is_some_and(|info| {
                    info.scope == session::Scope::Bound && info.time.archived.is_none()
                })
        }),
        label: Arc::new(move |raw| {
            label
                .get(&session::Id::new(raw).map_err(|_| Error("unavailable"))?)
                .map_err(|_| Error("unavailable"))?
                .ok_or(Error("unavailable"))?
                .title
                .to_utf8()
                .map_err(|_| Error("unavailable"))
        }),
        changed: Arc::new(move |raw, generation| {
            if let Some(authority) = panel.get().and_then(std::sync::Weak::upgrade) {
                authority.update_pill(raw, generation);
            }
            emit(raw, generation, None);
        }),
        speech: live_control.speech.clone(),
        pointer_speed: Arc::new(move |_| pointer_speed.into()),
        planner: Arc::new(move |raw| {
            let sessions = sessions.clone();
            let planners = planners.clone();
            let settings = live_control.clone();
            let id = session::Id::new(raw).ok();
            Box::pin(async move {
                let id = id?;
                let info = ycoding_core::exec::spawn_blocking(move || sessions.get(&id))
                    .await
                    .ok()?
                    .ok()??;
                let models = planners
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .find(|(location, _)| *location == info.location)
                    .and_then(|(_, models)| models.upgrade())?;
                interaction::planner::resolve(&models, Some(&info), info.model.as_ref(), &settings)
                    .await
                    .map(Arc::new)
            })
        }),
        record: Arc::new(move |raw, fact| {
            let facts = facts.clone();
            let raw = raw.to_owned();
            ycoding_core::exec::spawn(async move {
                if let Err(error) = live_control_fact(&facts, &raw, &fact).await {
                    tracing::warn!(reason = error.0, "Live-control fact could not be recorded");
                }
            })
            .detach();
        }),
        ..Options::default()
    });
    let _ = active.set(Arc::downgrade(&authority));
    let macos = interaction_application(
        if cfg!(target_os = "macos") {
            "darwin"
        } else {
            std::env::consts::OS
        },
        frontend,
    )?
    .map(|application| {
        if login_agent {
            let agent = application.clone();
            ycoding_core::exec::spawn_blocking(move || {
                if interaction::macos::login_agent(&agent, true).is_err() {
                    tracing::warn!("Interaction shortcut login agent could not be registered");
                }
            })
            .detach();
        }
        interaction::macos::Adapter::installed(application, interaction::macos::SIGNING_SHA1)
            .inspect(|adapter| {
                adapter.on_pill_action(Arc::new(move |session, generation, action| {
                    pill_action(session, generation, Some(action))
                }));
            })
    })
    .transpose()
    .map_err(|_| unavailable("Interaction helper"))?;
    let attachments = Arc::new(
        ycoding_core::resources::attachment_store::Store::new(roots.data.clone())
            .map_err(|_| unavailable("Interaction attachments"))?,
    );
    authority.admit_captures(Some(Arc::new(move |session, _generation, capture| {
        let attachments = attachments.clone();
        Box::pin(async move {
            let request = capture_request(&attachments, &session, capture)?;
            execution::Execution::global()
                .ok_or(Error("unavailable"))?
                .prompt(request, None)
                .await
                .map_err(|_| Error("unavailable"))?;
            Ok(())
        })
    })));
    composition.run(async {
        authority
            .mount_platforms(macos, roots.state.join("interaction-chrome-profiles.json"))
            .await
            .map_err(|_| unavailable("Interaction platforms"))
    })?;
    let weak = Arc::downgrade(&authority);
    let observation = client.observe_projections(move |_, _, events, _| {
        let Some(authority) = weak.upgrade() else {
            return false;
        };
        if events.is_empty() {
            return true;
        }
        for event in events {
            if matches!(
                event.type_.as_str(),
                Some("session.moved.1" | "session.archived.2" | "session.deleted.2")
            ) && let Some(id) = event.aggregate_id.as_str()
            {
                authority.revoke(id);
            }
        }
        true
    });
    Ok((authority, observation))
}
async fn live_control_fact(
    sessions: &Service,
    session: &str,
    fact: &ycoding_core::platform::interaction::Value,
) -> Result<(), ycoding_core::platform::interaction::Error> {
    use ycoding_core::{
        platform::interaction::Error,
        ycoding_schema::{ObjectEncoder, parse_json},
        ycoding_store::session::NewEvent,
    };
    let id =
        ycoding_core::ycoding_schema::session::Id::new(session).map_err(|_| Error("invalid"))?;
    let line = format!(
        "Live control: {}",
        fact["summary"].as_str().unwrap_or_default()
    );
    let metadata = ObjectEncoder::new()
        .field(
            "liveControl",
            &parse_json(&fact.to_string()).map_err(|_| Error("invalid"))?,
        )
        .finish();
    sessions
        .publish(NewEvent {
            id: crate::ids::event_id()
                .map_err(|_| Error("unavailable"))?
                .as_lossless()
                .clone(),
            aggregate_id: id.as_lossless().clone(),
            created: crate::ids::now_millis(),
            type_: "session.synthetic.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", id.as_lossless())
                .field("text", line.as_str())
                .field("description", "Live control")
                .field("metadata", &metadata)
                .finish(),
        })
        .await
        .map_err(|_| Error("unavailable"))?;
    Ok(())
}
fn capture_request(
    attachments: &ycoding_core::resources::attachment_store::Store,
    session: &str,
    capture: ycoding_core::platform::interaction::Value,
) -> Result<ycoding_core::session::pending::Request, ycoding_core::platform::interaction::Error> {
    use ycoding_core::{
        platform::interaction::{Error, Value},
        ycoding_schema::{prompt, session_delivery, session_message, session_pending},
    };
    fn text<'a>(value: &'a Value, key: &str) -> &'a str {
        value[key].as_str().unwrap_or_default()
    }
    let bytes = ycoding_core::meeting::pcm::decode_base64(text(&capture["frame"], "base64"))
        .ok_or(Error("invalid"))?;
    let content = attachments
        .import(&bytes)
        .map_err(|_| Error("unavailable"))?;
    let title = text(&capture, "title");
    let url = text(&capture, "url");
    let page = [
        title.to_owned(),
        if url.is_empty() {
            String::new()
        } else {
            format!("<{url}>")
        },
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    let caption = format!(
        "Interaction capture from {}{}",
        text(&capture, "label"),
        if page.is_empty() {
            String::new()
        } else {
            format!(": {page}")
        }
    );
    let event_id = crate::ids::event_id().map_err(|_| Error("unavailable"))?;
    Ok(ycoding_core::session::pending::Request {
        id: session_message::Id::from_event(&event_id),
        session_id: ycoding_core::ycoding_schema::session::Id::new(session)
            .map_err(|_| Error("invalid"))?,
        input: session_pending::Message::User(session_pending::UserMessage {
            data: session_pending::UserData {
                text: caption.into(),
                files: Some(vec![prompt::FileAttachment {
                    content,
                    mime: text(&capture["frame"], "mimeType").into(),
                    name: Some(
                        if capture["frame"]["mimeType"] == "image/png" {
                            "interaction-capture.png"
                        } else {
                            "interaction-capture.jpg"
                        }
                        .into(),
                    ),
                    description: None,
                    mention: None,
                }]),
                agents: None,
                metadata: None,
            },
            delivery: session_delivery::Delivery::Steer,
        }),
        event_id,
        created: crate::ids::now_millis(),
    })
}

enum ComputerClient {
    Ready(Arc<computer::bridged::Client>),
    Unavailable(computer::types::NativeError),
}
impl computer::service::Invoke for ComputerClient {
    fn invoke<'a>(
        &'a self,
        request: computer::types::Request,
        signal: see::sync::Receiver<bool>,
    ) -> computer::Future<'a, Result<computer::types::Success, computer::types::NativeError>> {
        match self {
            Self::Ready(client) => client.invoke(request, signal),
            Self::Unavailable(error) => Box::pin(async { Err(error.clone()) }),
        }
    }
}
impl ComputerClient {
    fn new(
        platform: &str,
        frontend: Option<&str>,
        launcher: Arc<dyn computer::macos::Launcher>,
    ) -> Result<Self, Failure> {
        let application = match helper_application(frontend) {
            Ok(application) => application,
            Err(error) => return Ok(Self::Unavailable(error)),
        };
        Ok(Self::Ready(Arc::new(computer::bridged::Client {
            native: Arc::new(computer::macos::NativeClient::new(
                platform,
                application,
                launcher,
                std::time::Duration::from_secs(30),
            )),
            electron: Arc::new(
                computer::electron::Bridge::new(Arc::new(computer::electron::NativeRuntime))
                    .map_err(|_| unavailable("computer Electron bridge"))?,
            ),
            platform: platform.into(),
        })))
    }

    async fn shutdown(&self) -> Result<(), computer::types::NativeError> {
        match self {
            Self::Ready(client) => client.shutdown().await,
            Self::Unavailable(_) => Ok(()),
        }
    }
}
#[cfg(all(test, unix))]
mod interaction_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use ycoding_core::platform::interaction::{from_domain, macos};
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "interaction-layout-{}",
                ycoding_core::meeting::store::uuid().unwrap()
            ));
            std::fs::create_dir(&root).unwrap();
            Self(root)
        }
        fn frontend(&self) -> PathBuf {
            self.0.join("ycoding")
        }
        fn install(&self, mode: u32) -> PathBuf {
            let application = self.0.join(macos::APPLICATION);
            let directory = application.join("Contents/MacOS");
            std::fs::create_dir_all(&directory).unwrap();
            let path = directory.join(macos::EXECUTABLE);
            std::fs::write(&path, "synthetic fixture").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
            application
        }
        fn resolve(&self) -> Option<PathBuf> {
            interaction_application("darwin", self.frontend().to_str()).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    #[test]
    fn installed_interaction_helper_is_resolved_beside_the_frontend() {
        let f = Fixture::new();
        let application = f.install(0o700);
        assert_eq!(f.resolve(), Some(application));
    }
    #[test]
    fn private_desktop_discovers_its_own_embedded_interaction_helper() {
        let f = Fixture::new();
        let frontend =
            f.0.join("YCoding Desktop.app/Contents/MacOS/ycoding-desktop");
        let directory = frontend.parent().unwrap().parent().unwrap().join("Helpers");
        let app = directory.join(macos::APPLICATION);
        let helper = app.join("Contents/MacOS").join(macos::EXECUTABLE);
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        std::fs::write(&helper, "synthetic fixture").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            interaction_application("darwin", frontend.to_str()).unwrap(),
            Some(app)
        );
        assert_eq!(
            interaction_application("darwin", f.0.join("ycoding-desktop").to_str()).unwrap(),
            None
        );
    }
    #[test]
    fn missing_interaction_helper_disables_the_native_adapter() {
        let f = Fixture::new();
        assert_eq!(f.resolve(), None);
    }
    #[test]
    fn non_executable_interaction_helper_disables_the_native_adapter() {
        let f = Fixture::new();
        f.install(0o600);
        assert_eq!(f.resolve(), None);
    }
    #[test]
    fn interaction_helper_requires_the_frontend_flag_on_macos() {
        let f = Fixture::new();
        f.install(0o700);
        assert_eq!(interaction_application("darwin", None).unwrap(), None);
        assert_eq!(
            interaction_application("darwin", Some("relative/ycoding")).unwrap(),
            None
        );
        assert_eq!(
            interaction_application("linux", f.frontend().to_str()).unwrap(),
            None
        );
    }
    #[test]
    fn capture_becomes_a_steer_prompt_with_a_managed_image() {
        use ycoding_core::{
            resources::attachment_store,
            ycoding_schema::{parse_json, session_delivery, session_pending},
        };
        let f = Fixture::new();
        let attachments = attachment_store::Store::new(f.0.clone()).unwrap();
        let capture=from_domain(&parse_json(r#"{"label":"Selected Chrome tab","title":"Example","url":"https://example.test/page","frame":{"mimeType":"image/png","base64":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jS1sAAAAASUVORK5CYII=","width":1,"height":1}}"#).unwrap()).unwrap();
        let request = capture_request(&attachments, "ses_capture", capture).unwrap();
        assert_eq!(
            request.session_id.as_lossless().as_str(),
            Some("ses_capture")
        );
        let session_pending::Message::User(input) = request.input else {
            panic!("user prompt expected");
        };
        assert_eq!(input.delivery, session_delivery::Delivery::Steer);
        assert_eq!(
            input.data.text.as_str(),
            Some(
                "Interaction capture from Selected Chrome tab: Example <https://example.test/page>"
            )
        );
        let files = input.data.files.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].name.as_ref().unwrap().as_str(),
            Some("interaction-capture.png")
        );
        assert_eq!(files[0].mime.as_str(), Some("image/png"));
        let uri = attachment_store::managed_uri(&files[0].content);
        assert!(uri.starts_with("ycoding-attachment://sha256/"));
        assert_eq!(attachments.resolve_uri(&uri).unwrap(), files[0].content);
        assert!(
            attachments
                .read(&files[0].content)
                .unwrap()
                .starts_with(b"\x89PNG\r\n\x1a\n")
        );
    }
}

#[cfg(test)]
mod frontend_helper_tests {
    use super::{ComputerClient, helper_application};
    use std::path::Path;
    use ycoding_core::platform::computer::{
        service::Invoke,
        types::{Code, Outcome, Owner, Request},
    };

    #[cfg(unix)]
    mod packaged {
        use super::super::ComputerClient;
        use compio::io::{AsyncReadExt, AsyncWriteExt};
        use std::{
            path::{Path, PathBuf},
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
        };
        use ycoding_core::platform::computer::{Future, boundary, macos, service, types::*};
        use ycoding_core::platform::interaction::Value;

        struct Policy;
        impl boundary::Reservation for Policy {
            fn release(&self) {}
        }
        impl boundary::Policy for Policy {
            fn permission<'a>(
                &'a self,
                _: &'a boundary::Context,
                request: boundary::Permission,
            ) -> Future<'a, Result<(), boundary::PermissionFailure>> {
                assert_eq!(request.resources, ["macos.desktop/list"]);
                Box::pin(async { Ok(()) })
            }
            fn review<'a>(
                &'a self,
                _: &'a boundary::Context,
                request: boundary::Review,
            ) -> Future<'a, Result<Box<dyn boundary::Reservation>, String>> {
                assert_eq!(request.metadata["operation"], "desktop.list");
                Box::pin(async { Ok(Box::new(Policy) as Box<dyn boundary::Reservation>) })
            }
            fn resolve<'a>(
                &'a self,
                _: &'a str,
                _: bool,
            ) -> Future<'a, Result<boundary::Resolved, String>> {
                panic!("desktop.list must not resolve a file")
            }
        }

        struct Launcher {
            application: PathBuf,
            reply: Option<&'static str>,
            launches: AtomicUsize,
            task: std::sync::Mutex<Option<ycoding_core::exec::TaskHandle<()>>>,
        }
        impl macos::Launcher for Launcher {
            fn launch<'a>(
                &'a self,
                application: &'a Path,
                request: &'a Path,
                response: Option<&'a Path>,
            ) -> Future<'a, Result<(), NativeError>> {
                Box::pin(async move {
                    self.launches.fetch_add(1, Ordering::Relaxed);
                    if application != self.application
                        || !application
                            .join("Contents/MacOS/ycoding-interaction")
                            .is_file()
                    {
                        return Err(NativeError::new(
                            Code::HelperUnavailable,
                            "The installed YCoding Interaction helper is missing",
                            Outcome::NotStarted,
                        ));
                    }
                    let reply = self.reply.ok_or_else(|| {
                        NativeError::new(
                            Code::NativeFailure,
                            "Native computer helper launch failed",
                            Outcome::NotStarted,
                        )
                    })?;
                    assert!(response.is_none());
                    let directory = request.parent().unwrap();
                    let launch: Value = ycoding_core::exec::fs::read_to_string(request)
                        .await
                        .unwrap()
                        .parse()
                        .unwrap();
                    assert_eq!(launch["action"], "service");
                    assert_eq!(launch["controlDirectory"], directory.to_str().unwrap());
                    assert_eq!(launch["ownerPID"], std::process::id());
                    let socket_path = directory.join("computer-use.sock");
                    let (ready_tx, ready_rx) = futures_channel::oneshot::channel();
                    *self.task.lock().unwrap() = Some(ycoding_core::exec::spawn_local(
                        async move {
                            let listener =
                                compio::net::UnixListener::bind(socket_path).await.unwrap();
                            let _ = ready_tx.send(());
                            let (mut socket, _) = listener.accept().await.unwrap();
                            for method in ["ping", "request", "shutdown"] {
                                let compio::BufResult(res, len_bytes) =
                                    socket.read_exact([0u8; 4]).await;
                                res.unwrap();
                                let len = u32::from_le_bytes(len_bytes) as usize;
                                let compio::BufResult(res, frame) =
                                    socket.read_exact(vec![0u8; len]).await;
                                res.unwrap();
                                let message: Value =
                                    std::str::from_utf8(&frame).unwrap().parse().unwrap();
                                assert_eq!(message["method"], method);
                                let result = match method {
                                    "ping" => {
                                        assert_eq!(message["params"]["clientApiVersion"], 1);
                                        r#"{"serverApiVersion":1}"#
                                    }
                                    "request" => {
                                        let expected: Value = r#"{"action":"desktop.list","owner":{"sessionID":"ses_fixture","callID":"call_fixture"}}"#.parse().unwrap();
                                        assert_eq!(message["params"]["request"], expected);
                                        reply
                                    }
                                    _ => r#""ok""#,
                                };
                                let reply = format!(
                                    r#"{{"jsonrpc":"2.0","id":{},"result":{result}}}"#,
                                    message["id"]
                                );
                                socket
                                    .write_all((reply.len() as u32).to_le_bytes())
                                    .await
                                    .0
                                    .unwrap();
                                socket.write_all(reply.into_bytes()).await.0.unwrap();
                            }
                        },
                    ));
                    ready_rx.await.unwrap();
                    Ok(())
                })
            }
        }

        #[compio::test]
        async fn desktop_list_uses_the_shipped_interaction_bundle() {
            let result = desktop_list(true, Some(r#"{"status":"ok","action":"desktop.list","revision":"fixture-revision","apps":[]}"#)).await;
            let output = result.unwrap();
            assert_eq!(output["action"], "desktop.list");
            assert_eq!(output["revision"], "fixture-revision");
            assert!(output["apps"].as_array().unwrap().is_empty());
        }

        #[compio::test]
        async fn desktop_list_distinguishes_missing_helper_launch_failure_and_invalid_response() {
            for (installed, reply, error) in [
                (
                    false,
                    None,
                    "helper_unavailable: The installed YCoding Interaction helper is missing",
                ),
                (
                    true,
                    None,
                    "native_failure: Native computer helper launch failed",
                ),
                (
                    true,
                    Some(
                        r#"{"status":"ok","action":"desktop.list","revision":"fixture-revision","apps":false}"#,
                    ),
                    "invalid_response: Native computer helper returned invalid output",
                ),
            ] {
                assert_eq!(desktop_list(installed, reply).await.unwrap_err(), error);
            }
        }

        async fn desktop_list(
            installed: bool,
            reply: Option<&'static str>,
        ) -> Result<Value, String> {
            use std::os::unix::fs::PermissionsExt;
            let root = std::env::temp_dir().join(format!(
                "ycoding-desktop-list-{}",
                ycoding_core::meeting::store::uuid().unwrap()
            ));
            let frontend = root.join("ycoding");
            let application = root.join("YCoding Interaction.app");
            let executable = application.join("Contents/MacOS/ycoding-interaction");
            std::fs::create_dir(&root).unwrap();
            std::fs::write(&frontend, []).unwrap();
            if installed {
                std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
                std::fs::write(&executable, []).unwrap();
                std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
            }
            let launcher = Arc::new(Launcher {
                application,
                reply,
                launches: AtomicUsize::new(0),
                task: Default::default(),
            });
            let client = Arc::new(
                ComputerClient::new("darwin", frontend.to_str(), launcher.clone()).unwrap(),
            );
            let coordinator = service::Coordinator::new(client.clone(), "darwin");
            let result = boundary::execute(
                &coordinator.service(),
                &Policy,
                &boundary::Context {
                    owner: Owner {
                        session_id: "ses_fixture".into(),
                        call_id: "call_fixture".into(),
                    },
                    message_id: "msg_fixture".into(),
                    agent: "fixture".into(),
                },
                boundary::decode_input(
                    &r#"{"platform":"macos","action":"desktop.list"}"#.parse().unwrap(),
                )
                .unwrap(),
            )
            .await;
            client.shutdown().await.unwrap();
            let task = launcher.task.lock().unwrap().take();
            if let Some(task) = task {
                task.await.unwrap();
            }
            std::fs::remove_dir_all(root).unwrap();
            assert_eq!(launcher.launches.load(Ordering::Relaxed), 1);
            result
        }
    }

    #[test]
    fn frontend_helper_uses_installed_directory_not_runtime_extraction_directory() {
        let root = std::env::temp_dir().join("ycoding-helper-path");
        let frontend = root.join("installed").join("ycoding");
        let runtime = root.join("cache/bin/runtime/version/digest/ycoding-runtime");
        let application = helper_application(Some(frontend.to_str().unwrap())).unwrap();
        assert_eq!(
            application,
            frontend.parent().unwrap().join("YCoding Interaction.app")
        );
        assert_ne!(
            application,
            runtime.parent().unwrap().join("YCoding Interaction.app")
        );
        assert!(application.starts_with(Path::new(&root.join("installed"))));
    }

    #[compio::test]
    async fn missing_frontend_flag_reports_helper_unavailable_without_a_launch() {
        let error = helper_application(None).unwrap_err();
        let client = ComputerClient::Unavailable(error);
        let (_, signal) = see::sync::channel(false);
        let result = client
            .invoke(
                Request::list(Owner {
                    session_id: "ses_fixture".into(),
                    call_id: "call_fixture".into(),
                }),
                signal,
            )
            .await
            .unwrap_err();
        assert_eq!(result.code, Code::HelperUnavailable);
        assert_eq!(result.outcome, Some(Outcome::NotStarted));
        assert!(result.message.contains("--frontend-executable"));
        client.shutdown().await.unwrap();
    }
}
