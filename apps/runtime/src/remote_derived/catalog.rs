use super::target;
use crate::{
    convert,
    dispatch::{Failure, Invocation},
    services::CatalogServices,
};
use ycoding_core::ycoding_schema::DomainEncode;
use ycoding_protocol::v5;

fn resolve(
    invocation: &Invocation,
    location: &ycoding_core::ycoding_schema::location::Info,
) -> Result<CatalogServices, Failure> {
    let resolver = invocation
        .core()?
        .catalogs
        .as_ref()
        .ok_or_else(|| target::error(10, "Location catalog services are not composed"))?;
    resolver(location).map_err(|_| target::error(10, "Location catalog unavailable"))
}

pub async fn services(
    invocation: &Invocation,
    location: &ycoding_core::ycoding_schema::location::Info,
) -> Result<CatalogServices, Failure> {
    let services = resolve(invocation, location)?;
    ycoding_core::exec::timeout(std::time::Duration::from_secs(5), (services.ready)())
        .await
        .map_err(|_| target::error(10, "Catalog initialization timed out"))?
        .map_err(|_| target::error(10, "Catalog initialization failed"))?;
    let services = resolve(invocation, location)?;
    if !std::sync::Arc::ptr_eq(&services.models, &services.generate.models) {
        return Err(target::error(10, "Location model services disagree"));
    }
    Ok(services)
}

fn commands(services: &CatalogServices) -> Result<v5::ConnectorCatalogCommands, Failure> {
    let snapshot = services.commands.snapshot();
    let commands = snapshot.list();
    if commands.len() > 200 {
        return Err(target::error(2, "Catalog exceeds the bounded list size"));
    }
    Ok(v5::ConnectorCatalogCommands {
        items: commands
            .iter()
            .map(|command| v5::ConnectorCatalogCommandsItem {
                name: convert::wire(&command.name),
                description: command.description.as_ref().map(convert::wire),
            })
            .collect(),
    })
}

pub async fn get(
    invocation: Invocation,
    request: v5::CatalogGetRequest,
) -> Result<v5::CatalogGetResult, Failure> {
    let location = target::scoped_async(&invocation).await?;
    if request.commands_only == Some(true) {
        let services = resolve(&invocation, &location.info)?;
        return Ok(v5::CatalogGetResult {
            data: v5::ConnectorCatalog {
                commands: commands(&services)?,
                ..Default::default()
            },
        });
    }
    let services = services(&invocation, &location.info).await?;
    let agent_snapshot = services.agents.snapshot();
    let commands = commands(&services)?;
    let reference_snapshot = services.references.snapshot();
    let skills = services
        .skills
        .lock()
        .await
        .snapshot()
        .await
        .map_err(|_| target::error(10, "Skill catalog unavailable"))?;
    let resolver = invocation
        .core()?
        .mcp
        .as_ref()
        .ok_or_else(|| target::error(10, "Location MCP services are not composed"))?;
    let mcp = crate::services::off_core(resolver, &location.info)
        .await
        .map_err(|_| target::error(10, "MCP catalog unavailable"))?;
    let resources = mcp
        .resource_catalog_typed()
        .await
        .map_err(|_| target::error(10, "MCP catalog unavailable"))?
        .resources;
    let agents = agent_snapshot.list();
    let references = reference_snapshot.list();
    let raw_plugins = services.plugin_list().await;
    let plugins = crate::catalog_convert::sanitize_plugins(&raw_plugins)
        .map_err(|message| target::error(2, message))?;
    if [
        (agents.len(), 100),
        (skills.len(), 200),
        (references.len(), 200),
        (resources.len(), 200),
    ]
    .iter()
    .any(|(count, limit)| count > limit)
    {
        return Err(target::error(2, "Catalog exceeds the bounded list size"));
    }
    let project = location
        .info
        .project
        .directory
        .as_lossless()
        .as_str()
        .map(std::path::Path::new);
    let core = invocation.core()?;
    let catalog = services.models.catalog();
    let saved = crate::catalog_ops::saved_profiles(&invocation, catalog.clone())
        .await
        .map_err(|_| target::error(10, "Catalog credentials unavailable"))?;
    let linked =
        crate::catalog_ops::discover_antigravity(core.antigravity.as_ref(), &catalog).await;
    let ag_provider = linked
        .as_ref()
        .map(|linked| linked.provider_for(catalog.antigravity_route()))
        .filter(|provider| provider.disabled != Some(true));
    let mut providers = catalog
        .available_providers(&saved)
        .into_iter()
        .filter(|provider| provider.disabled != Some(true))
        .collect::<Vec<_>>();
    if let Some(provider) = ag_provider.as_ref()
        && !providers.iter().any(|existing| existing.id == provider.id)
    {
        providers.push(provider);
    }
    let mut available_models = catalog.available(&saved);
    if let Some(linked) = linked.as_ref()
        && let Ok(discovered) = linked.models_for_catalog(&catalog)
    {
        available_models.extend(discovered);
    }
    let models = connector_models(available_models, &providers);
    let agents = agents
        .iter()
        .map(|agent| {
            Ok(v5::ConnectorCatalogAgentsItem {
                id: convert::wire(&agent.id),
                name: convert::wire(&agent.name),
                description: agent.description.as_ref().map(convert::wire),
                mode: match agent.mode.as_str() {
                    Some("primary") => 1,
                    Some("subagent") => 2,
                    Some("all") => 3,
                    _ => return Err(target::error(10, "Agent mode is unrepresentable")),
                },
                hidden: agent.hidden,
                model: agent
                    .model
                    .as_ref()
                    .map(|model| {
                        convert::model_ref(&model.encode())
                            .map_err(|_| target::error(10, "Agent selection is unrepresentable"))
                    })
                    .transpose()?,
            })
        })
        .collect::<Result<_, Failure>>()?;
    let references = references
        .iter()
        .filter(|reference| reference.hidden != Some(true))
        .map(|reference| {
            Ok(v5::ConnectorCatalogReferencesItem {
                name: convert::wire(&reference.name),
                uri: convert::text(
                    url::Url::from_file_path(convert::readable(reference.path.as_lossless()))
                        .map_err(|_| target::error(10, "Reference path is unrepresentable"))?
                        .as_str(),
                ),
                description: reference.description.as_ref().map(convert::wire),
            })
        })
        .collect::<Result<_, Failure>>()?;
    Ok(v5::CatalogGetResult {
        data: v5::ConnectorCatalog {
            agents: v5::ConnectorCatalogAgents { items: agents },
            models,
            default_model: services
                .models
                .catalog()
                .default_selection(&saved)
                .map(|selection| {
                    convert::model_ref(&selection.encode())
                        .map_err(|_| target::error(10, "Default selection is unrepresentable"))
                })
                .transpose()?,
            commands,
            skills: v5::ConnectorCatalogSkills {
                items: skills
                    .iter()
                    .map(|skill| v5::ConnectorCatalogSkillsItem {
                        id: convert::wire(&skill.id),
                        name: convert::wire(&skill.name),
                        description: skill.description.as_ref().map(convert::wire),
                        slash: skill.slash.unwrap_or(false),
                        source: ycoding_core::resources::skill::source(
                            skill,
                            project,
                            &services.roots,
                        )
                        .map(crate::catalog_convert::skill_source),
                        scope: ycoding_core::resources::skill::scope(
                            skill,
                            project,
                            &services.roots,
                        )
                        .map(crate::catalog_convert::skill_scope),
                        autoinvoke: skill.autoinvoke,
                    })
                    .collect(),
            },
            references: v5::ConnectorCatalogReferences { items: references },
            resources: v5::ConnectorCatalogResources {
                items: resources
                    .iter()
                    .map(|resource| v5::ConnectorCatalogResourcesItem {
                        name: convert::wire(&resource.name),
                        uri: convert::wire(&resource.uri),
                        description: resource.description.as_ref().map(convert::wire),
                    })
                    .collect(),
            },
            plugins: Some(v5::ConnectorCatalogPlugins {
                items: plugins
                    .into_iter()
                    .map(|plugin| v5::ConnectorCatalogPluginsItem {
                        id: convert::text(&plugin.id),
                        kind: plugin.kind.map(|kind| kind as i32),
                        tools: plugin
                            .tools
                            .map(|tools| v5::ConnectorCatalogPluginsItemTools {
                                items: tools.iter().map(|tool| convert::text(tool)).collect(),
                            }),
                    })
                    .collect(),
            }),
        },
    })
}

fn connector_models(
    models: Vec<ycoding_core::ycoding_schema::model::Info>,
    providers: &[&ycoding_core::ycoding_schema::provider::Info],
) -> v5::ConnectorCatalogModels {
    v5::ConnectorCatalogModels {
        items: ycoding_core::resources::picker::standard(models)
            .into_iter()
            .filter_map(|model| {
                let provider = providers
                    .iter()
                    .find(|provider| provider.id == model.provider_id)?;
                let variant_only = !model.variants.is_empty()
                    && provider.package.as_str() == Some("antigravity-acp");
                if !model.enabled
                    && !variant_only
                    && model
                        .profiles
                        .as_ref()
                        .is_none_or(|profiles| profiles.is_empty())
                {
                    return None;
                }
                Some(v5::ConnectorCatalogModelsItem {
                    provider_id: convert::wire(&model.provider_id.0),
                    provider_name: Some(convert::wire(&provider.name)),
                    id: convert::wire(&model.id),
                    name: convert::wire(&model.name),
                    variants: v5::ConnectorCatalogModelsItemVariants {
                        items: model
                            .variants
                            .iter()
                            .map(|variant| convert::wire(&variant.id))
                            .collect(),
                    },
                    enabled: (!model.enabled).then_some(false),
                    speed: crate::catalog_convert::speed(&model),
                    profiles: model.profiles.as_ref().map(|profiles| {
                        v5::ConnectorCatalogModelsItemProfiles {
                            items: profiles
                                .iter()
                                .map(|profile| v5::ConnectorCatalogModelsItemProfilesItem {
                                    name: convert::wire(&profile.name.0),
                                    active: profile.active,
                                    variants: profile.variants.as_ref().map(|variants| {
                                        v5::ConnectorCatalogModelsItemProfilesItemVariants {
                                            items: variants.iter().map(convert::wire).collect(),
                                        }
                                    }),
                                })
                                .collect(),
                        }
                    }),
                })
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::connector_models;
    use ycoding_core::ycoding_schema::{DomainDecode, model, parse_json, provider};
    use ycoding_protocol::v5;

    fn info(id: &str, base: &str, provider: &str, family: &str, body: &str) -> model::Info {
        model::Info::decode(&parse_json(&format!(r#"{{"id":"{id}","modelID":"{base}","providerID":"{provider}","family":"{family}","name":"{id}","package":"@ycoding-ai/ai/providers/openai","body":{body},"capabilities":{{"tools":true,"input":["text"],"output":["text"]}},"variants":[{{"id":"high"}}],"time":{{"released":1}},"cost":[],"status":"active","enabled":true,"limit":{{"context":4096,"output":96}}}}"#)).unwrap()).unwrap()
    }

    fn provider(id: &str) -> provider::Info {
        provider::Info::decode(
            &parse_json(&format!(
                r#"{{"id":"{id}","name":"{id}","package":"@ycoding-ai/ai/providers/openai"}}"#
            ))
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn remote_catalog_carries_typed_base_and_tier_and_omits_specialty_entries() {
        let models = vec![
            info("sol", "sol", "openai", "gpt-sol", "{}"),
            info(
                "sol-x",
                "sol",
                "openai",
                "gpt-sol",
                r#"{"service_tier":"priority"}"#,
            ),
            info(
                "sol-y",
                "sol",
                "openai",
                "gpt-sol",
                r#"{"service_tier":"ultrafast"}"#,
            ),
            info(
                "sol-z",
                "sol",
                "openai",
                "gpt-sol",
                r#"{"service_tier":"flex"}"#,
            ),
            info(
                "gpt-6.2-sol-healthcare",
                "gpt-6.2-sol-healthcare",
                "openai",
                "gpt-sol",
                "{}",
            ),
            info("clinic", "clinic", "openai", "gpt-sol", "{}"),
            info("elder", "elder", "openai", "gpt-pro", "{}"),
            info("claude", "claude", "anthropic", "claude", "{}"),
            info(
                "claude-x",
                "claude",
                "anthropic",
                "claude",
                r#"{"speed":"fast"}"#,
            ),
        ];
        let owned = [provider("openai"), provider("anthropic")];
        let providers = owned.iter().collect::<Vec<_>>();
        let items = connector_models(models, &providers).items;
        let text = |value: &v5::LosslessString| {
            crate::convert::domain(value)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        };
        let seen = items
            .iter()
            .map(|item| {
                (
                    text(&item.id),
                    item.speed
                        .as_ref()
                        .map(|speed| (text(&speed.base), speed.tier)),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            seen,
            [
                ("sol".to_owned(), None),
                ("sol-x".to_owned(), Some(("sol".to_owned(), 1))),
                ("sol-y".to_owned(), Some(("sol".to_owned(), 2))),
                ("clinic".to_owned(), None),
                ("claude".to_owned(), None),
                ("claude-x".to_owned(), Some(("claude".to_owned(), 1))),
            ]
        );
    }

    #[test]
    fn remote_catalog_keeps_antigravity_acp_variant_only_and_solo_models() {
        let solo = model::Info::decode(&parse_json(r#"{"id":"solo","modelID":"solo","providerID":"antigravity","name":"Solo","package":"antigravity-acp","capabilities":{"tools":true,"input":["text"],"output":["text"]},"variants":[],"time":{"released":1},"cost":[],"status":"active","enabled":true,"limit":{"context":4096,"output":96}}"#).unwrap()).unwrap();
        let family = model::Info::decode(&parse_json(r#"{"id":"gemini-4-neon","modelID":"gemini-4-neon","providerID":"antigravity","name":"Gemini 4 Neon","package":"antigravity-acp","capabilities":{"tools":true,"input":["text"],"output":["text"]},"variants":[{"id":"low"},{"id":"high"}],"time":{"released":1},"cost":[],"status":"active","enabled":false,"limit":{"context":4096,"output":96}}"#).unwrap()).unwrap();
        let ag_provider = provider::Info::decode(
            &parse_json(r#"{"id":"antigravity","name":"Antigravity","package":"antigravity-acp"}"#)
                .unwrap(),
        )
        .unwrap();
        let providers = [&ag_provider];
        let items = connector_models(vec![solo, family], &providers).items;
        let ids = items
            .iter()
            .map(|item| {
                crate::convert::domain(&item.id)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(ids, ["solo", "gemini-4-neon"]);
        assert_eq!(items[1].enabled, Some(false));
        assert_eq!(items[1].variants.items.len(), 2);
    }
}
