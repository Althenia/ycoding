use crate::{
    catalog_convert, convert,
    dispatch::{Dispatcher, Failure, Invocation, RegistrationError},
    services::CatalogServices,
};
use ycoding_core::{
    resources::generate,
    tools::builtin::antigravity,
    ycoding_schema::{DomainDecode, location, model, provider},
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
    let services = resolver(&location)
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
    if !catalog.antigravity_route().uses_cli() {
        return None;
    }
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
    let route = catalog.antigravity_route();
    if id.0.as_str() == Some(antigravity::PROVIDER_ID) && route.uses_cli() {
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
            data: catalog_convert::provider(&linked.provider_for(route))?,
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
        items.push(catalog_convert::provider(
            &linked.provider_for(catalog.antigravity_route()),
        )?);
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
    if catalog.antigravity_route().uses_cli()
        && let Some(source) = invocation.core()?.antigravity.as_ref()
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
    let (location, services) = services(&invocation, &request.query).await?;
    let core = invocation.core()?;
    let catalog = services.models.catalog();
    let saved = saved_profiles(&invocation, catalog.clone()).await?;
    let mut models = ycoding_core::resources::picker::standard(catalog.available(&saved));
    if let Some(linked) = discover_antigravity(core.antigravity.as_ref(), &catalog).await
        && let Ok(mut discovered) = linked.models_for(catalog.antigravity_route())
    {
        for model in &mut discovered {
            catalog.cap_model_context_window(model);
        }
        models.extend(discovered);
    }
    Ok(v5::ModelListResult {
        location: convert::location_info(&location),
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
        && catalog.uses_antigravity_cli(selection)
    {
        let mut models = match discover_antigravity(core.antigravity.as_ref(), &catalog).await {
            Some(linked) => linked
                .models_for(catalog.antigravity_route())
                .unwrap_or_default(),
            None => Vec::new(),
        };
        for model in &mut models {
            catalog.cap_model_context_window(model);
        }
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

async fn command_list(
    invocation: Invocation,
    request: v5::CommandListRequest,
) -> Result<v5::CommandListResult, Failure> {
    let (location, services) = services(&invocation, &request.query).await?;
    Ok(v5::CommandListResult {
        location: convert::location_info(&location),
        data: v5::CommandListResultData {
            items: services
                .commands
                .snapshot()
                .list()
                .iter()
                .map(catalog_convert::command)
                .collect::<Result<_, _>>()?,
        },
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
    Ok(v5::PluginListResult {
        location: convert::location_info(&location),
        data: v5::PluginListResultData {
            items: services
                .plugins
                .iter()
                .map(|plugin| v5::PluginInfo {
                    id: convert::wire(&plugin.id),
                })
                .collect(),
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
