use crate::{
    catalog_convert, convert,
    dispatch::{Dispatcher, Failure, Invocation, RegistrationError},
    services::CatalogServices,
};
use std::collections::HashSet;
use ycoding_core::{
    resources::{auth::grok, generate},
    tools::builtin::antigravity,
    ycoding_schema::{DomainDecode, LosslessString, location, model, provider},
};
use ycoding_protocol::v5;

pub fn register(dispatcher: &mut Dispatcher) -> Result<(), RegistrationError> {
    dispatcher.handle("provider.get", provider_get)?;
    dispatcher.handle("provider.integrations", provider_integrations)?;
    dispatcher.handle("provider.list", provider_list)?;
    dispatcher.handle("provider.refresh", provider_refresh)?;
    dispatcher.handle("model.default", model_default)?;
    dispatcher.handle("model.list", model_list)?;
    dispatcher.handle("model.profileLimits", model_profile_limits)?;
    dispatcher.handle("agent.list", agent_list)?;
    dispatcher.handle("command.list", command_list)?;
    dispatcher.handle("config.diagnostics", diagnostics)?;
    dispatcher.handle("plugin.list", plugin_list)?;
    dispatcher.handle("reference.list", reference_list)?;
    dispatcher.handle("skill.list", skill_list)?;
    dispatcher.handle("generate.text", generate_text)?;
    Ok(())
}

async fn services(
    invocation: &Invocation,
    query: &v5::LocationQuery,
) -> Result<(location::Info, CatalogServices), Failure> {
    let location = invocation
        .location_async(query.location.as_ref())
        .await?
        .info
        .clone();
    let resolver =
        invocation.core()?.catalogs.as_ref().ok_or_else(|| {
            Failure::Unavailable("Location catalog services are not ready".into())
        })?;
    let services = crate::services::off_core(resolver, &location)
        .await
        .map_err(|_| Failure::Unavailable("Location catalog services are unavailable".into()))?;
    let scope = ycoding_core::ycoding_schema::location::Ref {
        directory: location.directory.clone(),
        workspace_id: location.workspace_id.clone(),
    };
    let feed = invocation.core()?.events.clone();
    services
        .models
        .catalog()
        .event_source
        .bind(feed.clone(), Some(scope.clone()))
        .map_err(Failure::Unavailable)?;
    services
        .agents
        .snapshot()
        .event_source
        .bind(feed.clone(), Some(scope.clone()))
        .map_err(Failure::Unavailable)?;
    services
        .commands
        .snapshot()
        .event_source
        .bind(feed.clone(), Some(scope.clone()))
        .map_err(Failure::Unavailable)?;
    services
        .references
        .snapshot()
        .event_source
        .bind(feed, Some(scope))
        .map_err(Failure::Unavailable)?;
    if !std::sync::Arc::ptr_eq(&services.models, &services.generate.models) {
        return Err(Failure::Unavailable(
            "Location catalog and generation model services disagree".into(),
        ));
    }
    Ok((location, services))
}

async fn ready(
    services: &CatalogServices,
    service: &'static str,
    message: &'static str,
) -> Result<(), Failure> {
    ycoding_core::exec::timeout(std::time::Duration::from_secs(5), (services.ready)())
        .await
        .map_err(|_| Failure::ServiceUnavailable {
            service,
            message: message.into(),
        })?
        .map_err(|_| Failure::ServiceUnavailable {
            service,
            message: "Catalog initialization failed".into(),
        })
}

fn antigravity_failure(error: antigravity::Error) -> Failure {
    let service = match error {
        antigravity::Error::MissingExecutable => "antigravity.missing",
        antigravity::Error::EmptyCatalog => "antigravity.empty",
        antigravity::Error::InvalidCatalogLocation => "antigravity.home_directory",
        antigravity::Error::TimedOut => "antigravity.timeout",
        antigravity::Error::OutputLimit => "antigravity.output_limit",
        antigravity::Error::InvalidCatalog => "antigravity.invalid_listing",
        antigravity::Error::ExecutionFailed => "antigravity.process_error",
        antigravity::Error::CatalogUnavailable => "antigravity.cli_failure",
        antigravity::Error::AuthenticationRequired => "antigravity.authentication_required",
        antigravity::Error::SubscriptionRequired => "antigravity.subscription_required",
        _ => "antigravity.unavailable",
    };
    Failure::ServiceUnavailable {
        service,
        message: error.to_string(),
    }
}

pub(crate) async fn discover_antigravity(
    source: Option<&antigravity::CatalogSource>,
    catalog: &ycoding_core::resources::catalog::Catalog,
) -> Option<std::sync::Arc<antigravity::LinkedCatalog>> {
    let source = source?;
    if !source.permitted(catalog) {
        return None;
    }
    source.discover().await
}

fn antigravity_model_matches(info: &model::Info, selection: &model::Ref) -> bool {
    if info.id != selection.id || selection.profile.is_some() {
        return false;
    }
    match &selection.variant {
        Some(variant) => info.variants.iter().any(|item| &item.id == variant),
        None => info.enabled,
    }
}

async fn provider_get(
    invocation: Invocation,
    request: v5::ProviderGetRequest,
) -> Result<v5::ProviderGetResult, Failure> {
    let (location, services) = services(&invocation, &request.query).await?;
    let id: provider::Id = convert::identifier(&request.params.provider_id)?;
    let catalog = services.models.catalog();
    if id.0.as_str() == Some(antigravity::PROVIDER_ID) {
        if !catalog.provider_permitted(&id) {
            return Err(Failure::ProviderNotFound(id.0.clone()));
        }
        let source = invocation
            .core()?
            .antigravity
            .as_ref()
            .ok_or_else(|| antigravity_failure(antigravity::Error::MissingExecutable))?;
        let linked = source.connect().await.map_err(antigravity_failure)?;
        return Ok(v5::ProviderGetResult {
            location: convert::location_info(&location),
            data: catalog_convert::provider(&linked.provider())?,
        });
    }
    let provider = catalog
        .provider(&id)
        .ok_or_else(|| Failure::ProviderNotFound(id.0.clone()))?;
    Ok(v5::ProviderGetResult {
        location: convert::location_info(&location),
        data: catalog_convert::provider(provider)?,
    })
}

async fn provider_integrations(
    invocation: Invocation,
    request: v5::ProviderIntegrationsRequest,
) -> Result<v5::ProviderIntegrationsResult, Failure> {
    let (location, catalogs) = services(&invocation, &request.query).await?;
    ready(
        &catalogs,
        "provider.integrations",
        "Provider integrations initialization timed out",
    )
    .await?;
    let (_, services) = services(&invocation, &request.query).await?;
    Ok(v5::ProviderIntegrationsResult {
        location: convert::location_info(&location),
        data: v5::ProviderIntegrationsResultData {
            items: services
                .models
                .catalog()
                .integrations()
                .iter()
                .map(|item| v5::ProviderIntegrationRef {
                    provider_id: convert::wire(&item.provider_id.0),
                    integration_id: convert::wire(item.integration_id.as_lossless()),
                })
                .collect(),
        },
    })
}

pub(crate) async fn saved_profiles(
    invocation: &Invocation,
    catalog: std::sync::Arc<ycoding_core::resources::catalog::Catalog>,
) -> Result<Vec<ycoding_core::resources::credential::Info>, Failure> {
    let credentials = invocation.core()?.credentials.clone();
    let unavailable = || Failure::Unavailable("Catalog credentials unavailable".into());
    ycoding_core::exec::spawn_read_blocking(move || {
        let integrations = catalog
            .providers
            .iter()
            .map(|record| {
                let provider = &record.provider;
                provider
                    .integration_id
                    .as_ref()
                    .map(|id| id.as_lossless())
                    .unwrap_or(&provider.id.0)
            })
            .collect::<std::collections::BTreeSet<_>>();
        credentials.for_integrations(integrations)
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())
}

async fn provider_list(
    invocation: Invocation,
    request: v5::ProviderListRequest,
) -> Result<v5::ProviderListResult, Failure> {
    let (location, services) = services(&invocation, &request.query).await?;
    let core = invocation.core()?;
    let catalog = services.models.catalog();
    let saved = saved_profiles(&invocation, catalog.clone()).await?;
    let mut items = catalog
        .available_providers(&saved)
        .into_iter()
        .map(catalog_convert::provider)
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(linked) = discover_antigravity(core.antigravity.as_ref(), &catalog).await {
        items.push(catalog_convert::provider(&linked.provider())?);
    }
    Ok(v5::ProviderListResult {
        location: convert::location_info(&location),
        data: v5::ProviderListResultData { items },
    })
}

async fn provider_refresh(
    invocation: Invocation,
    request: v5::ProviderRefreshRequest,
) -> Result<v5::ProviderRefreshResult, Failure> {
    let (_, services) = services(&invocation, &request.query).await?;
    (services.refresh)()
        .await
        .map_err(|_| Failure::ServiceUnavailable {
            service: "provider.refresh",
            message: "Catalog refresh failed".into(),
        })?;
    let catalog = services.models.catalog();
    if let Some(source) = invocation.core()?.antigravity.as_ref()
        && source.permitted(&catalog)
    {
        let _ = source.connect().await;
    }
    Ok(v5::ProviderRefreshResult { data: v5::Empty {} })
}

async fn model_list(
    invocation: Invocation,
    request: v5::ModelListRequest,
) -> Result<v5::ModelListResult, Failure> {
    let (mut location, current) = services(&invocation, &request.query).await?;
    let core = invocation.core()?;
    let mut catalog = current.models.catalog();
    let saved = saved_profiles(&invocation, catalog.clone()).await?;
    let mut available = catalog.available(&saved);
    if saved
        .iter()
        .any(|profile| profile.integration_id().as_str() == Some(grok::INTEGRATION))
        && catalog.provider_runnable(&provider::Id(grok::INTEGRATION.into()))
        && !available
            .iter()
            .any(|model| model.provider_id.0.as_str() == Some(grok::INTEGRATION))
    {
        let active = invocation
            .location_async(request.query.location.as_ref())
            .await?;
        if let Some(composed) = active.production.as_ref() {
            if let Some(initial) = &composed.catalog_start {
                initial.wait(std::time::Duration::from_secs(5)).await;
            }
            if composed.catalog_start.is_some()
                || !std::sync::Arc::ptr_eq(&current.models, &composed.models)
            {
                let (updated, refreshed) = services(&invocation, &request.query).await?;
                location = updated;
                catalog = refreshed.models.catalog();
                available = catalog.available(&saved_profiles(&invocation, catalog.clone()).await?);
            }
        }
    }
    let mut models = ycoding_core::resources::picker::standard(available);
    if let Some(linked) = discover_antigravity(core.antigravity.as_ref(), &catalog).await
        && let Ok(discovered) = linked.models_for_catalog(&catalog)
    {
        models.extend(discovered);
    }
    Ok(v5::ModelListResult {
        location: convert::location_info(&location),
        configured: catalog
            .configured_models()
            .filter(|_| invocation.additions(request.additions))
            .map(|(provider, id)| v5::ModelConfigured {
                provider_id: convert::wire(&provider.0),
                id: convert::wire(id),
            })
            .collect(),
        data: v5::ModelListResultData {
            items: models
                .iter()
                .map(catalog_convert::model)
                .collect::<Result<_, Failure>>()?,
        },
    })
}

async fn model_profile_limits(
    invocation: Invocation,
    request: v5::ModelProfileLimitsRequest,
) -> Result<v5::ModelProfileLimitsResult, Failure> {
    let (location, services) = services(&invocation, &request.query).await?;
    let catalog = services.models.catalog();
    let saved = saved_profiles(&invocation, catalog.clone()).await?;
    let mut items = Vec::new();
    for entry in catalog.available(&saved) {
        for profile in entry.profiles.as_deref().unwrap_or_default() {
            let selected = catalog
                .get(&entry.provider_id, &entry.id, Some(&profile.name), &saved)
                .ok_or_else(|| Failure::Unavailable("Model profile is unavailable".into()))?;
            items.push(v5::ModelProfileLimit {
                provider_id: convert::wire(&entry.provider_id.0),
                model_id: convert::wire(&entry.id),
                profile: convert::wire(&profile.name.0),
                context: (selected.limit.context.get() > 0).then_some(selected.limit.context.get()),
            });
        }
    }
    Ok(v5::ModelProfileLimitsResult {
        location: convert::location_info(&location),
        data: v5::ModelProfileLimitsResultData { items },
    })
}

async fn model_default(
    invocation: Invocation,
    request: v5::ModelDefaultRequest,
) -> Result<v5::ModelDefaultResult, Failure> {
    let (location, catalogs) = services(&invocation, &request.query).await?;
    ready(
        &catalogs,
        "model.catalog",
        "Model catalog initialization timed out",
    )
    .await?;
    let (_, catalogs) = services(&invocation, &request.query).await?;
    let core = invocation.core()?;
    let catalog = catalogs.models.catalog();
    let saved = saved_profiles(&invocation, catalog.clone()).await?;
    let selected = if let Some(selection) = catalog.configured_default()
        && catalog.uses_antigravity_acp(selection)
    {
        let models = match discover_antigravity(core.antigravity.as_ref(), &catalog).await {
            Some(linked) => linked.models_for_catalog(&catalog).unwrap_or_default(),
            None => Vec::new(),
        };
        models
            .into_iter()
            .find(|info| antigravity_model_matches(info, selection))
            .map(|info| catalog_convert::model_default(&info, selection))
            .transpose()?
    } else {
        catalog
            .default_model(&saved)
            .map(|info| {
                let selection = catalog.default_selection(&saved).unwrap_or(model::Ref {
                    id: info.id.clone(),
                    provider_id: info.provider_id.clone(),
                    profile: None,
                    variant: None,
                });
                catalog_convert::model_default(&info, &selection)
            })
            .transpose()?
    };
    Ok(v5::ModelDefaultResult {
        location: convert::location_info(&location),
        data: v5::ModelDefaultResultData {
            kind: Some(selected.map_or(
                v5::model_default_result_data::Kind::None(v5::Empty {}),
                v5::model_default_result_data::Kind::Value1,
            )),
        },
    })
}

async fn agent_list(
    invocation: Invocation,
    request: v5::AgentListRequest,
) -> Result<v5::AgentListResult, Failure> {
    let (location, services) = services(&invocation, &request.query).await?;
    Ok(v5::AgentListResult {
        location: convert::location_info(&location),
        data: v5::AgentListResultData {
            items: services
                .agents
                .snapshot()
                .list()
                .into_iter()
                .map(catalog_convert::agent)
                .collect::<Result<_, _>>()?,
        },
    })
}

fn sanitize_mcp_part(name: &str) -> String {
    name.encode_utf16()
        .map(|unit| {
            if unit <= 127 && ((unit as u8).is_ascii_alphanumeric() || unit == 95 || unit == 45) {
                unit as u8 as char
            } else {
                '_'
            }
        })
        .collect()
}

fn mcp_command_name(server: &str, prompt: &str) -> String {
    format!(
        "{}:{}",
        sanitize_mcp_part(server),
        sanitize_mcp_part(prompt)
    )
}

async fn command_list(
    invocation: Invocation,
    request: v5::CommandListRequest,
) -> Result<v5::CommandListResult, Failure> {
    let (location, services) = services(&invocation, &request.query).await?;
    let mut items = Vec::new();
    let mut seen = HashSet::<LosslessString>::new();
    for info in services.commands.snapshot().list() {
        seen.insert(info.name.clone());
        items.push(catalog_convert::command(info)?);
    }
    if let Some(resolver) = invocation.core()?.mcp.as_ref()
        && let Ok(mcp) = crate::services::off_core(resolver, &location).await
    {
        let scope = location::Ref {
            directory: location.directory.clone(),
            workspace_id: location.workspace_id.clone(),
        };
        let _ = mcp.bind_events(invocation.core()?.events.clone(), Some(scope));
        for prompt in mcp.prompts() {
            let Some((server, name)) = prompt["server"].as_str().zip(prompt["name"].as_str())
            else {
                continue;
            };
            let full = LosslessString::from(mcp_command_name(server, name));
            if !seen.insert(full.clone()) {
                continue;
            }
            let description = prompt["description"]
                .as_str()
                .filter(|text| !text.is_empty())
                .map(|text| convert::wire(&LosslessString::from(text)));
            items.push(v5::CommandInfo {
                name: convert::wire(&full),
                template: convert::wire(&LosslessString::from("")),
                description,
                agent: None,
                model: None,
                subtask: None,
                locations: None,
            });
        }
    }
    Ok(v5::CommandListResult {
        location: convert::location_info(&location),
        data: v5::CommandListResultData { items },
    })
}

async fn diagnostics(
    invocation: Invocation,
    request: v5::ConfigDiagnosticsRequest,
) -> Result<v5::ConfigDiagnosticsResult, Failure> {
    let location = invocation
        .location_info_async(request.query.location.as_ref())
        .await?;
    let resolve = invocation.core()?.configuration.clone().ok_or_else(|| {
        Failure::Unavailable("Location configuration resolver is not composed".into())
    })?;
    let target = location.clone();
    let configuration = ycoding_core::exec::spawn_blocking(move || resolve(&target))
        .await
        .map_err(|_| Failure::Unavailable("Configuration worker unavailable".into()))?
        .map_err(Failure::Unavailable)?;
    Ok(v5::ConfigDiagnosticsResult {
        location: convert::location_info(&location),
        data: v5::ConfigDiagnosticsResultData {
            items: configuration
                .diagnostics
                .iter()
                .map(catalog_convert::diagnostic)
                .collect::<Result<_, _>>()?,
        },
    })
}

async fn plugin_list(
    invocation: Invocation,
    request: v5::PluginListRequest,
) -> Result<v5::PluginListResult, Failure> {
    let (location, services) = services(&invocation, &request.query).await?;
    let plugins = services.plugin_list().await;
    Ok(v5::PluginListResult {
        location: convert::location_info(&location),
        data: v5::PluginListResultData {
            items: catalog_convert::plugins_local(&plugins)?,
        },
    })
}

async fn reference_list(
    invocation: Invocation,
    request: v5::ReferenceListRequest,
) -> Result<v5::ReferenceListResult, Failure> {
    let (location, services) = services(&invocation, &request.query).await?;
    Ok(v5::ReferenceListResult {
        location: convert::location_info(&location),
        data: v5::ReferenceListResultData {
            items: services
                .references
                .snapshot()
                .list()
                .iter()
                .map(catalog_convert::reference)
                .collect::<Result<_, _>>()?,
        },
    })
}

async fn skill_list(
    invocation: Invocation,
    request: v5::SkillListRequest,
) -> Result<v5::SkillListResult, Failure> {
    let (location, services) = services(&invocation, &request.query).await?;
    let mut service = services.skills.lock().await;
    service
        .event_source
        .bind(
            invocation.core()?.events.clone(),
            Some(location::Ref {
                directory: location.directory.clone(),
                workspace_id: location.workspace_id.clone(),
            }),
        )
        .map_err(Failure::Unavailable)?;
    let skills = service
        .snapshot()
        .await
        .map_err(|_| Failure::Unavailable("Skill catalog unavailable".into()))?;
    drop(service);
    let project = location
        .project
        .directory
        .as_lossless()
        .as_str()
        .map(std::path::Path::new);
    Ok(v5::SkillListResult {
        location: convert::location_info(&location),
        data: v5::SkillListResultData {
            items: skills
                .iter()
                .map(|skill| {
                    catalog_convert::skill(
                        skill,
                        ycoding_core::resources::skill::scope(skill, project, &services.roots),
                        ycoding_core::resources::skill::source(skill, project, &services.roots),
                    )
                })
                .collect::<Result<_, _>>()?,
        },
    })
}

async fn generate_text(
    invocation: Invocation,
    request: v5::GenerateTextRequest,
) -> Result<v5::GenerateTextResult, Failure> {
    let (_, services) = services(&invocation, &request.query).await?;
    let model = request
        .payload
        .model
        .as_ref()
        .map(|reference| {
            model::Ref::decode(
                &ycoding_core::ycoding_schema::ObjectEncoder::new()
                    .field("providerID", &convert::domain(&reference.provider_id)?)
                    .field("id", &convert::domain(&reference.id)?)
                    .optional(
                        "profile",
                        &reference
                            .profile
                            .as_ref()
                            .map(convert::domain)
                            .transpose()?,
                    )
                    .optional(
                        "variant",
                        &reference
                            .variant
                            .as_ref()
                            .map(convert::domain)
                            .transpose()?,
                    )
                    .finish(),
            )
            .map_err(|_| Failure::Invalid("Invalid model reference".into()))
        })
        .transpose()?;
    let text = services
        .generate
        .text(generate::Input {
            prompt: convert::domain(&request.payload.prompt)?,
            model,
        })
        .await
        .map_err(|error| match error {
            generate::Error::Selection(message) => Failure::Invalid(message),
            generate::Error::Unavailable { message, service } => {
                Failure::GenerationUnavailable { message, service }
            }
        })?;
    Ok(v5::GenerateTextResult {
        data: v5::GenerateTextResponse {
            data: v5::GenerateTextResponseData {
                text: convert::wire(&text),
            },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{Arc, atomic::AtomicBool};
    use ycoding_core::{
        process::guardrails::{Limits, Settings},
        resources::{
            agent,
            auth::integration,
            catalog::Catalog,
            command,
            config::{Entry, Roots},
            domain_state::DomainState,
            mcp::{Service as McpService, client::Hooks},
            model, reference, skill,
        },
        session::{execution, run_coordinator, store::Service as SessionStore},
        ycoding_schema::{JsonValue, parse_json, schema::AbsolutePath, session},
        ycoding_store::{Metadata, Options, Store, native},
    };

    struct NoLocations;

    impl execution::Locations for NoLocations {
        fn get(
            &self,
            _: &session::Info,
        ) -> Result<Arc<dyn execution::Runner>, run_coordinator::Error> {
            Err(run_coordinator::Error::Closed)
        }
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("ycoding-catalog-ops-test-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[compio::test]
    async fn command_list_includes_connected_mcp_prompts_and_emits_command_updated() {
        let directory = TempDir::new();
        let dir_str = directory.0.to_str().unwrap().to_owned();
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([84; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let execution = execution::Execution::global().unwrap_or_else(|| {
            execution::Execution::install(
                SessionStore::new(client.clone()),
                Arc::new(NoLocations),
                ycoding_core::job::Jobs::new(),
                None,
            )
            .unwrap_or_else(|_| execution::Execution::global().unwrap())
        });
        let configuration = crate::Configuration {
            agents: Arc::new(agent::Service::new(vec![])),
            publisher: Arc::new(|_| Ok(())),
            helpers: None,
            guardrails: Settings {
                workdir: dir_str.clone().into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
            },
            snapshots: crate::SnapshotSettings {
                git: Arc::new(ycoding_core::platform::git::Service::new(1024)),
                data: PathBuf::from(&dir_str),
                enabled: false,
            },
        };
        let mut core = crate::Core::new(
            client,
            execution,
            configuration,
            ycoding_core::generation_activity::Service::new(0, 0),
            PathBuf::from(&dir_str),
        );
        let reference = location::Ref {
            directory: AbsolutePath::new(dir_str.as_str()).unwrap(),
            workspace_id: None,
        };
        core.platform_default_location = Some(reference.clone());

        let (subscription, _) = core
            .events
            .subscribe_with_watermark_lossy(ycoding_core::event_feed::Scope::Global, None, || {})
            .unwrap();
        let script = "import sys,json\nfor line in sys.stdin:\n q=json.loads(line)\n if 'id' not in q: continue\n m=q['method']\n r={'protocolVersion':'2025-11-25','capabilities':{'tools':{},'prompts':{},'resources':{}},'serverInfo':{'name':'fixture','version':'1'}} if m=='initialize' else {'tools':[]} if m=='tools/list' else {'prompts':[{'name':'hello world!','description':'Greet'},{'name':'collide','description':'MCP collide'}]} if m=='prompts/list' else {'resources':[]} if m=='resources/list' else {}\n print(json.dumps({'jsonrpc':'2.0','id':q['id'],'result':r}),flush=True)\n";
        let mcp_entries = [Entry::Document {
            path: None,
            info: parse_json(&format!(
                r#"{{"mcp":{{"servers":{{"mcp.server":{{"type":"local","command":["/usr/bin/python3","-u","-c",{}]}}}}}}}}"#,
                ycoding_core::ycoding_schema::stringify_json(&JsonValue::String(script.into()))
            ))
            .unwrap(),
        }];
        let mcp = Arc::new(
            McpService::new(
                &mcp_entries,
                directory.0.clone(),
                "test".into(),
                BTreeMap::new(),
                Hooks::default(),
            )
            .unwrap(),
        );
        mcp.bind_events(core.events.clone(), Some(reference.clone()))
            .unwrap();
        let _ = mcp.tools().await.unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while mcp.prompts().is_empty() && std::time::Instant::now() < deadline {
            ycoding_core::exec::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(!mcp.prompts().is_empty(), "MCP prompts should load");

        let mut saw_command_updated = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            while let Ok(Some(item)) = subscription.next() {
                if let ycoding_core::event_feed::Payload::Ephemeral(event) = &item.payload
                    && matches!(
                        event.data,
                        ycoding_core::event_feed::Data::CommandUpdated(_)
                    )
                {
                    saw_command_updated = true;
                    break;
                }
            }
            if saw_command_updated {
                break;
            }
            ycoding_core::exec::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            saw_command_updated,
            "expected CommandUpdated on MCP prompt load"
        );

        let roots = Roots::development(&directory.0).unwrap();
        let entries = [Entry::Document {
            path: None,
            info: parse_json(
                r#"{"commands":{"review":{"template":"Review diff"},"mcp_server:collide":{"template":"Local override","description":"Local wins"}}}"#,
            )
            .unwrap(),
        }];
        let commands =
            DomainState::new(command::Service::from_entries(&entries, &mut vec![]).unwrap());
        let models = Arc::new(model::Resolver::new(Catalog::default()));
        let credentials = core.credentials.clone();
        let catalog_services = CatalogServices {
            session: None,
            models: models.clone(),
            agents: DomainState::new(agent::Service::new(vec![])),
            commands,
            references: DomainState::new(reference::Service::from_infos(Vec::new())),
            skills: Arc::new(maitake_sync::Mutex::new(skill::Service::new(&directory.0))),
            roots,
            diagnostics: Vec::new(),
            plugins: Vec::new(),
            activation: None,
            ready: Arc::new(|| Box::pin(async { Ok(()) })),
            refresh: Arc::new(|| Box::pin(async { Ok(()) })),
            generate: Arc::new(generate::Service {
                models,
                credentials: credentials.clone(),
                integrations: integration::Registry::new(credentials, Default::default()),
                executor: Arc::new(generate::Executor::new(
                    generate::Executor::http_client().unwrap(),
                )),
            }),
        };
        core.catalogs = Some(Arc::new(move |_| Ok(catalog_services.clone())));
        core.mcp = Some(Arc::new({
            let mcp = mcp.clone();
            move |_| Ok(mcp.clone())
        }));

        let environment = Arc::new(crate::Environment {
            services: crate::Services {
                identity: crate::Identity {
                    version: "test".into(),
                    pid: 1,
                    source_epoch: "test".into(),
                },
                auth: crate::LocalAuth::disabled(),
                cors: vec![],
                budgets: Default::default(),
                core: Some(core),
            },
            urls: vec![],
            subscriptions: Default::default(),
            uploads: Default::default(),
        });
        let invocation = Invocation {
            environment,
            scope: v5::Scope {
                target: Some(v5::scope::Target::Location(convert::text(&dir_str))),
            },
            connection_id: "test".into(),
            request_id: "cmd-list".into(),
            remote: false,
            mcp: None,
            external: None,
            cancelled: Arc::new(AtomicBool::new(false)),
            older_peer: false,
        };
        let result = command_list(
            invocation,
            v5::CommandListRequest {
                query: v5::LocationQuery { location: None },
            },
        )
        .await
        .unwrap();
        let names: Vec<_> = result
            .data
            .items
            .iter()
            .map(|item| convert::domain(&item.name).unwrap().to_utf8().unwrap())
            .collect();
        assert!(names.contains(&"review".to_owned()), "{names:?}");
        assert!(
            names.contains(&"mcp_server:hello_world_".to_owned()),
            "{names:?}"
        );
        let collide = result
            .data
            .items
            .iter()
            .find(|item| {
                convert::domain(&item.name).unwrap().as_str() == Some("mcp_server:collide")
            })
            .unwrap();
        assert_eq!(
            convert::domain(&collide.template).unwrap().as_str(),
            Some("Local override")
        );
        assert_eq!(
            names
                .iter()
                .filter(|name| name.as_str() == "mcp_server:collide")
                .count(),
            1
        );
        mcp.shutdown().await.unwrap();
    }
}
