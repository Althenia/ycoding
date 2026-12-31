use super::{helper_models, local_catalog, provider_executor, session_generator, tools};
use crate::ids;
use std::sync::Arc;
use ycoding_core::{
    event_feed::Feed,
    generation_activity,
    platform::{git, project_identity},
    process::guardrails::{Guardrails, Settings},
    resources::{
        agent, attachment_store, auth,
        catalog::{self, models_dev},
        config, credential, decision,
        domain_state::DomainState,
        image, model, tool_output_store,
    },
    session::{
        compaction_policy, generate, harness_config, refinement::Stop, runner, store::Service,
    },
    tools::{policy, registry::Registry},
    ycoding_schema::{
        self, JsonValue, location, permission, project_id::ProjectId, provider_usage,
        schema::AbsolutePath, session_event::ProfileBinding,
    },
    ycoding_store::{Client, project::Project},
};

pub(crate) struct Refinement {
    pub runner: runner::Local,
    pub session_generate: Arc<generate::Service>,
    pub generation: generation_activity::Service,
    pub decisions: decision::engine::DecisionEngine,
    pub configuration: Arc<config::Configuration>,
    pub quota: Option<provider_usage::Snapshot>,
    pub model: ycoding_schema::model::Ref,
    pub agent: ycoding_schema::agent::Info,
    pub binding: ProfileBinding,
    pub project: Project,
    guardrails: Guardrails,
}

impl Refinement {
    pub(crate) async fn shutdown(&self) -> Result<(), Stop> {
        self.guardrails.shutdown();
        self.runner.shutdown().await;
        let models = &self.session_generate.models;
        if let Some(providers) = models.auth.providers.as_ref() {
            providers.shutdown().await;
        }
        models
            .credentials
            .shutdown()
            .await
            .map_err(|_| Stop::Storage)
    }
}

fn trusted_model(configuration: &config::Configuration) -> bool {
    const KEYS: [&str; 4] = [
        "model",
        "model_context_window_tokens",
        "providers",
        "model_fallbacks",
    ];
    configuration.latest("model").is_some()
        && !configuration.diagnostics.iter().any(|item| {
            item.json_path
                .as_ref()
                .and_then(|path| path.as_str())
                .and_then(|path| path.strip_prefix("$."))
                .is_some_and(|path| {
                    KEYS.contains(&path.split(['.', '[']).next().unwrap_or_default())
                        || path.starts_with("experimental.policies")
                })
        })
        && harness_config::trial_documents(configuration).all(|(doc, trusted)| {
            let affects_model = KEYS.iter().any(|key| doc.get(&(*key).into()).is_some())
                || matches!(doc.get(&"experimental".into()), Some(JsonValue::Object(settings))
                    if settings.get(&"policies".into()).is_some());
            !affects_model || trusted
        })
}

pub(crate) fn compose_refinement(
    client: Client,
    options: config::LoadOptions,
    configuration: config::Configuration,
    bundled: &'static str,
) -> Result<Refinement, Stop> {
    if !trusted_model(&configuration) {
        return Err(Stop::ModelUnavailable);
    }
    let current = configuration.snapshot().map_err(|_| Stop::Disabled)?;
    harness_config::trial(&current)?;
    if current.entries != configuration.entries || !trusted_model(&current) {
        return Err(Stop::Stale);
    }
    let configuration = Arc::new(current);
    let model_error = || Stop::ModelUnavailable;
    let credentials = credential::Service::new(client.clone());
    let source = models_dev::Service::new(models_dev::Options {
        source: String::new(),
        cache: options.roots.cache.join("models.json"),
        file: options
            .env
            .get("YCODING_MODELS_PATH")
            .filter(|value| !value.is_empty())
            .map(Into::into),
        bundled: None,
        fetch: false,
        user_agent: format!("ycoding/{}", env!("CARGO_PKG_VERSION")),
    })
    .map_err(|_| model_error())?
    .with_bundled_raw(bundled);
    let providers = model::ProviderContext::new(options.env.clone(), env!("CARGO_PKG_VERSION"))
        .map_err(|_| model_error())?
        .at(&options.directory);
    let preparation = auth::Preparation {
        providers: Some(providers),
        ..Default::default()
    };
    let accounts = catalog::AccountCatalog::new(preparation.clone(), options.env)
        .map_err(|_| model_error())?;
    let catalog = local_catalog(&source, &accounts, &credentials, &configuration)
        .map_err(|_| model_error())?;
    let selected = catalog
        .configured_default()
        .cloned()
        .ok_or_else(model_error)?;
    let profile = selected.profile.as_ref().ok_or_else(model_error)?;
    let provider = catalog
        .provider(&selected.provider_id)
        .ok_or_else(model_error)?;
    if catalog.uses_antigravity_cli(&selected)
        || catalog.uses_antigravity_acp(&selected)
        || (selected.provider_id.0.as_str() == Some("anthropic") && catalog.uses_anthropic_acp())
    {
        return Err(Stop::UnsupportedRoute);
    }
    let integration = provider
        .integration_id
        .as_ref()
        .map(|id| id.as_lossless())
        .unwrap_or(&provider.id.0);
    let binding = credentials
        .bind(
            selected.provider_id.0.clone(),
            integration.clone(),
            profile.0.clone(),
        )
        .map_err(|_| model_error())?;
    let account = credentials
        .resolve_selection(&selected.provider_id.0, integration, &profile.0, &binding)
        .map_err(|_| model_error())?;
    let latest_dispatch = ids::now_millis().saturating_add(300_000);
    if account
        .needs_refresh(latest_dispatch)
        .map_err(|_| model_error())?
    {
        return Err(Stop::ModelUnavailable);
    }
    let binding = binding.domain().map_err(|_| model_error())?;
    let models = Arc::new(model::Resolver::new(catalog));
    let saved = credentials.all().map_err(|_| Stop::Storage)?;
    let resolved = models
        .resolve(&selected, &saved, Some(&account))
        .map_err(|_| model_error())?;
    if resolved.selection != selected
        || resolved.info.provider_id != selected.provider_id
        || resolved.info.id != selected.id
    {
        return Err(Stop::ModelUnavailable);
    }
    let identity = project_identity::resolve(&git::Service::new(1024 * 1024), &options.directory)
        .map_err(|_| Stop::NotRepository)?;
    let directory = crate::locations::physical_path(&options.directory).map_err(|_| Stop::Scope)?;
    if crate::locations::physical_path(&identity.directory).map_err(|_| Stop::Scope)? != directory
        || !matches!(
            identity.vcs.as_ref().map(|vcs| vcs.kind),
            Some(project_identity::VcsKind::Git)
        )
    {
        return Err(Stop::NotRepository);
    }
    let now = ids::now_millis();
    let project = Project {
        id: ProjectId::new(identity.id)
            .map_err(|_| Stop::Scope)?
            .as_lossless()
            .clone(),
        worktree: directory.clone(),
        vcs: identity.vcs.map(|vcs| vcs.kind.as_str().into()),
        name: None,
        icon_url: None,
        icon_url_override: None,
        icon_color: None,
        time_created: now,
        time_updated: now,
        time_initialized: None,
        sandboxes: Vec::new(),
        commands: None,
    };
    let location = location::Ref {
        directory: AbsolutePath::new(directory.clone()).map_err(|_| Stop::Scope)?,
        workspace_id: None,
    };
    let quota = model::quota::stored(&client, &location, &selected.provider_id, &account)
        .map_err(|_| Stop::Storage)?;
    let mut agent = agent::empty(agent::DEFAULT_ID.into());
    agent.model = Some(selected.clone());
    agent.permissions = vec![permission::Rule {
        action: "*".into(),
        resource: "*".into(),
        effect: permission::Effect("deny".into()),
    }];
    let agents = DomainState::new(agent::Service::new(vec![agent.clone()]));
    let authority = policy::Authority {
        store: client.clone(),
        agents: Arc::new({
            let agents = agents.clone();
            move |id| {
                agents
                    .snapshot()
                    .resolve(id)
                    .map(|agent| (agent.id.clone(), agent.permissions.clone()))
            }
        }),
    };
    let events = Feed::attach(&client);
    let guardrails = Guardrails::new(
        authority,
        Settings {
            workdir: directory,
            custom: tools::guardrails(&configuration),
            enabled: true,
            limits: Default::default(),
        },
        Arc::new({
            let events = events.clone();
            move |event| {
                events.publish(crate::services::ephemeral(&event)?);
                Ok(())
            }
        }),
    );
    let tools = Arc::new(Registry::new(
        Arc::new(tool_output_store::Store::new(&options.roots)),
        Some(configuration.clone()),
        image::Limits::from_configuration(&configuration),
        Arc::new(ycoding_core::platform::filesystem::collation::compare),
    ));
    let attachments =
        Arc::new(attachment_store::Store::new(options.roots.data).map_err(|_| Stop::Storage)?);
    let helpers = policy::helper::Settings::from_configuration(&configuration)
        .map_err(|_| Stop::InvalidLimits)?;
    let store = Service::for_refinement(client);
    let helper_models = helper_models(
        store.clone(),
        models.clone(),
        credentials.clone(),
        preparation.clone(),
        None,
        helpers.clone(),
    );
    let clock: Arc<dyn runner::Clock> = Arc::new(runner::WallClock);
    let generation = generation_activity::Service::new(clock.now(), clock.nanos());
    let executor = provider_executor();
    let decisions = decision::engine::DecisionEngine::new(Arc::new(decision::Service {
        generation: generation.clone(),
        clock: clock.clone(),
        store: store.clone(),
        agents: agents.clone(),
        models: helper_models.clone(),
        executor: executor.clone(),
        flights: Default::default(),
        feedback: Default::default(),
    }));
    let services = runner::Services {
        store,
        events,
        location,
        models,
        agents,
        credentials,
        tools,
        attachments,
        instructions: Vec::new(),
        analysis: None,
        clock,
        generation: generation.clone(),
        executor,
        compaction: compaction_policy::resolve(&[]),
        guardrails: guardrails.clone(),
        helpers,
        claude: None,
        auth: Some(preparation),
        skill_resolver: None,
        snapshots: None,
        configuration: Some(configuration.clone()),
        image_analyzer: None,
        extensions: Vec::new(),
        session_tools: None,
    };
    Ok(Refinement {
        session_generate: session_generator(&services, helper_models, None, None),
        runner: runner::Local::new(services),
        generation,
        decisions,
        configuration,
        quota,
        model: selected,
        agent,
        binding,
        project,
        guardrails,
    })
}
