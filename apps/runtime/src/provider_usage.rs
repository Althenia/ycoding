use crate::{
    convert,
    dispatch::{Failure, Invocation},
};
use ycoding_core::ycoding_schema::{
    location, provider, provider_usage, schema::NonNegativeInt, usage_forecast,
};
use ycoding_protocol::v5;

type ResolvedQuota = (
    location::Info,
    Option<std::sync::Arc<ycoding_core::resources::model::quota::forecast::Publication>>,
);

async fn loaded_usage_location(
    invocation: &Invocation,
    requested: Option<&v5::LocationQueryLocation>,
) -> Result<Option<std::sync::Arc<crate::locations::LocationServices>>, Failure> {
    let core = invocation.core()?;
    let lookup =
        |directory: &ycoding_core::ycoding_schema::LosslessString,
         workspace: Option<&ycoding_core::ycoding_schema::LosslessString>| {
            match core.locations.loaded_location(directory, workspace) {
                Ok(services) => Ok(Some(services)),
                Err(Failure::Unavailable(message))
                    if message == "Location publication is unavailable" =>
                {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        };
    if !invocation.remote
        && !matches!(
            &invocation.scope.target,
            Some(v5::scope::Target::Machine(_))
        )
    {
        let (directory, workspace) = invocation.local_location_key(requested)?;
        return lookup(&directory, workspace.as_ref());
    }
    if invocation.remote
        && requested.is_some_and(|query| query.directory.is_some() || query.workspace.is_some())
    {
        return Err(Failure::Forbidden(
            "Remote input cannot select a Location".into(),
        ));
    }
    match &invocation.scope.target {
        Some(v5::scope::Target::Session(id)) => {
            let id = invocation.session(&convert::text(id))?;
            let info = crate::remote_derived::target::verify_recorded_async(core, &id).await?;
            match lookup(
                info.location.directory.as_lossless(),
                info.location
                    .workspace_id
                    .as_ref()
                    .map(|id| id.as_lossless()),
            )? {
                Some(_) => crate::remote_derived::target::verify_loaded(core, &id)
                    .await
                    .map(|(_, services)| Some(services)),
                None => Ok(None),
            }
        }
        Some(v5::scope::Target::Form(owner)) => {
            let id = invocation.form_session(&convert::text(owner))?;
            let info = crate::remote_derived::target::verify_recorded_async(core, &id).await?;
            match lookup(
                info.location.directory.as_lossless(),
                info.location
                    .workspace_id
                    .as_ref()
                    .map(|id| id.as_lossless()),
            )? {
                Some(_) => crate::remote_derived::target::verify_loaded(core, &id)
                    .await
                    .map(|(_, services)| Some(services)),
                None => Ok(None),
            }
        }
        Some(v5::scope::Target::Workspace(id)) => {
            match crate::remote_derived::target::workspace_loaded(core, &id.as_str().into()) {
                Ok(services) => Ok(Some(services)),
                Err(Failure::Connector { code: 1, .. }) => Ok(None),
                Err(error) => Err(error),
            }
        }
        Some(v5::scope::Target::Machine(_)) => {
            let (directory, workspace) = if let Some(location) = &core.platform_default_location {
                (
                    location.directory.as_lossless().clone(),
                    location
                        .workspace_id
                        .as_ref()
                        .map(|id| id.as_lossless().clone()),
                )
            } else {
                let directory = std::env::current_dir().map_err(|_| {
                    Failure::Unavailable("Default machine placement unavailable".into())
                })?;
                let directory = directory.to_str().ok_or_else(|| {
                    Failure::Unavailable("Default machine placement unavailable".into())
                })?;
                (directory.into(), None)
            };
            if let Some(requested) = requested {
                let requested_directory = requested
                    .directory
                    .as_ref()
                    .map(convert::domain)
                    .transpose()?;
                let requested_workspace = requested
                    .workspace
                    .as_ref()
                    .map(convert::domain)
                    .transpose()?;
                if requested_directory
                    .as_ref()
                    .is_some_and(|value| value != &directory)
                    || requested_workspace
                        .as_ref()
                        .is_some_and(|value| Some(value) != workspace.as_ref())
                {
                    return Err(Failure::Invalid(
                        "Machine placement and request parameter disagree".into(),
                    ));
                }
            }
            lookup(&directory, workspace.as_ref())
        }
        _ => Err(Failure::Forbidden(
            "Remote placement requires a backend scope".into(),
        )),
    }
}

async fn resolve(
    invocation: &Invocation,
    query: &v5::ProviderUsageQuery,
    dashboard: bool,
) -> Result<Option<ResolvedQuota>, Failure> {
    if invocation
        .cancelled
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(Failure::Unavailable(
            "Provider usage request cancelled".into(),
        ));
    }
    if invocation.remote && query.location.is_some() {
        return Err(Failure::Forbidden(
            "Remote input cannot select a Location".into(),
        ));
    }
    let requested = query
        .location
        .as_ref()
        .map(|location| v5::LocationQueryLocation {
            directory: location.directory.clone(),
            workspace: location.workspace.clone(),
        });
    let refresh = query.refresh.unwrap_or(false);
    let Some(location) = (if dashboard || refresh {
        invocation
            .usage_location(requested.as_ref(), refresh)
            .await?
    } else {
        loaded_usage_location(invocation, requested.as_ref()).await?
    }) else {
        return Ok(None);
    };
    let resolver = invocation
        .core()?
        .provider_usage
        .as_ref()
        .ok_or_else(unavailable)?;
    let usage = resolver(&location.info).map_err(|_| unavailable())?;
    let reference = location::Ref {
        directory: location.info.directory.clone(),
        workspace_id: location.info.workspace_id.clone(),
    };
    // The prepared read checks accounting coherence against a store snapshot
    // and the analytics root, so it leaves the `compio` worker.
    if invocation
        .cancelled
        .load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(Failure::Unavailable(
            "Provider usage request cancelled".into(),
        ));
    }
    let quota = usage.quota.clone();
    let generation = usage.generation;
    let cancelled = invocation.cancelled.clone();
    let published = ycoding_core::exec::spawn_read_blocking(move || {
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Failure::Unavailable(
                "Provider usage request cancelled".into(),
            ));
        }
        if refresh {
            quota
                .request_refresh(&reference, generation)
                .map_err(|_| unavailable())?;
        }
        quota
            .read_prepared(&reference, generation)
            .map_err(|_| unavailable())
    })
    .await
    .map_err(|_| unavailable())??;
    if !invocation.core()?.locations.is_current(&location) {
        return Err(unavailable());
    }
    Ok(Some((location.info.clone(), published)))
}

pub(crate) async fn dashboard(
    invocation: &Invocation,
    refresh: bool,
    accounting_ready: bool,
) -> (
    ycoding_core::ycoding_schema::usage_dashboard::Quota,
    Option<std::sync::Arc<ycoding_core::resources::model::quota::forecast::Publication>>,
) {
    use ycoding_core::ycoding_schema::usage_dashboard::Quota;
    match resolve(
        invocation,
        &v5::ProviderUsageQuery {
            location: None,
            refresh: Some(refresh && accounting_ready),
        },
        accounting_ready,
    )
    .await
    {
        Ok(Some((_, Some(value)))) => (
            Quota::Ready {
                providers: value.providers.clone(),
                forecast: value.backend.clone(),
            },
            Some(value),
        ),
        Ok(None | Some((_, None))) => (Quota::Preparing, None),
        Err(_) => (
            Quota::Error {
                message: "Provider quotas are unavailable".into(),
            },
            None,
        ),
    }
}

fn unavailable() -> Failure {
    Failure::ServiceUnavailable {
        service: "provider-usage",
        message: "Location provider usage service is not available".into(),
    }
}

pub async fn get(
    invocation: Invocation,
    request: v5::ProviderUsageGetRequest,
) -> Result<v5::ProviderUsageGetResult, Failure> {
    let provider = provider::Id(convert::domain(&request.params.provider_id)?);
    if provider.0.as_str().is_some_and(provider::is_retired)
        && !(invocation.remote && request.query.location.is_some())
    {
        return Err(Failure::Invalid(provider::RETIRED_DIAGNOSTIC.into()));
    }
    let (location, usage) = resolve(&invocation, &request.query, false)
        .await?
        .ok_or_else(unavailable)?;
    let usage = usage.ok_or_else(unavailable)?;
    let snapshot = usage
        .primary
        .get(&provider)
        .and_then(|index| usage.providers.get(*index))
        .ok_or_else(unavailable)?;
    Ok(v5::ProviderUsageGetResult {
        location: convert::location_info(&location),
        data: wire(snapshot)?,
    })
}

pub async fn list(
    invocation: Invocation,
    request: v5::ProviderUsageListRequest,
) -> Result<v5::ProviderUsageListResult, Failure> {
    let (location, usage) = resolve(&invocation, &request.query, false)
        .await?
        .ok_or_else(unavailable)?;
    let usage = usage.ok_or_else(unavailable)?;
    Ok(v5::ProviderUsageListResult {
        location: convert::location_info(&location),
        data: v5::ProviderUsageListResultData {
            items: usage.providers.iter().map(wire).collect::<Result<_, _>>()?,
        },
    })
}

fn refresh_interval_info(
    value: ycoding_core::resources::config::ProviderUsageRefresh,
) -> v5::ProviderUsageRefreshIntervalInfo {
    v5::ProviderUsageRefreshIntervalInfo {
        refresh_interval_seconds: value.refresh_interval_seconds,
        configured: value.configured,
    }
}

fn require_local_refresh_authority(invocation: &Invocation) -> Result<(), Failure> {
    if invocation.remote {
        return Err(Failure::Unauthorized(
            "Quota refresh interval settings require a local client".into(),
        ));
    }
    Ok(())
}

fn validate_refresh_interval_seconds(seconds: u32) -> Result<u32, Failure> {
    let range = ycoding_core::resources::config::MIN_REFRESH_INTERVAL_SECONDS
        ..=ycoding_core::resources::config::MAX_REFRESH_INTERVAL_SECONDS;
    if !range.contains(&seconds) {
        return Err(Failure::InvalidField {
            message: "Refresh interval must be between 1 and 86400 seconds".into(),
            field: "refresh_interval_seconds",
        });
    }
    Ok(seconds)
}

pub async fn refresh_interval_get(
    invocation: Invocation,
    _: v5::ProviderUsageRefreshIntervalGetRequest,
) -> Result<v5::ProviderUsageRefreshIntervalGetResult, Failure> {
    require_local_refresh_authority(&invocation)?;
    let configuration = invocation
        .core()?
        .global_configuration
        .clone()
        .ok_or_else(|| Failure::Unavailable("Global configuration is unavailable".into()))?;
    let value = ycoding_core::exec::spawn_blocking(move || configuration.provider_usage_refresh())
        .await
        .map_err(|_| Failure::Unavailable("Global configuration is unavailable".into()))?
        .map_err(|_| Failure::Unavailable("Global configuration is unavailable".into()))?;
    Ok(v5::ProviderUsageRefreshIntervalGetResult {
        data: refresh_interval_info(value),
    })
}

pub async fn refresh_interval_set(
    invocation: Invocation,
    request: v5::ProviderUsageRefreshIntervalSetRequest,
) -> Result<v5::ProviderUsageRefreshIntervalSetResult, Failure> {
    require_local_refresh_authority(&invocation)?;
    let seconds = validate_refresh_interval_seconds(request.payload.refresh_interval_seconds)?;
    let core = invocation.core()?;
    let configuration = core
        .global_configuration
        .clone()
        .ok_or_else(|| Failure::Unavailable("Global configuration is unavailable".into()))?;
    let reload = core
        .refresh_quota_schedule
        .clone()
        .ok_or_else(|| Failure::Unavailable("Quota scheduler is unavailable".into()))?;
    let value = ycoding_core::exec::spawn_blocking(move || {
        let mut current = (*configuration).clone();
        current
            .write_provider_usage_refresh_interval(seconds)
            .map_err(|_| Failure::Unavailable("Could not save the quota interval".into()))?;
        current
            .reload()
            .map_err(|_| Failure::Unavailable("Quota interval written but reload failed".into()))?;
        let saved = current
            .provider_usage_refresh()
            .map_err(|_| Failure::Unavailable("Could not verify the quota interval".into()))?;
        reload(&current);
        if !saved.configured || saved.refresh_interval_seconds != seconds {
            return Err(Failure::Unavailable(
                "The active configuration overrides this interval".into(),
            ));
        }
        Ok(saved)
    })
    .await
    .map_err(|_| Failure::Unavailable("Configuration writer failed".into()))??;
    Ok(v5::ProviderUsageRefreshIntervalSetResult {
        data: refresh_interval_info(value),
    })
}

pub async fn forecast(
    invocation: Invocation,
    request: v5::ProviderUsageForecastRequest,
) -> Result<v5::ProviderUsageForecastResult, Failure> {
    if invocation.remote
        && !matches!(
            (&invocation.scope.target, request.query.local_scope),
            (Some(v5::scope::Target::Machine(_)), 1) | (Some(v5::scope::Target::Session(_)), 2)
        )
    {
        return Err(Failure::Invalid(
            "forecast scope and remote request scope disagree".into(),
        ));
    }
    let (location, usage) = resolve(
        &invocation,
        &v5::ProviderUsageQuery {
            location: request
                .query
                .location
                .map(|location| v5::ProviderUsageQueryLocation {
                    directory: location.directory,
                    workspace: location.workspace,
                }),
            refresh: None,
        },
        false,
    )
    .await?
    .ok_or_else(unavailable)?;
    let usage = usage.ok_or_else(unavailable)?;
    let data = match request.query.local_scope {
        1 => &usage.backend,
        2 => &usage.location,
        _ => return Err(Failure::Invalid("invalid forecast scope".into())),
    };
    Ok(v5::ProviderUsageForecastResult {
        location: convert::location_info(&location),
        data: wire_forecast(data)?,
    })
}

fn wire_forecast(data: &usage_forecast::Info) -> Result<v5::UsageForecastInfo, Failure> {
    let count = |value: NonNegativeInt| value.get() as u64;
    Ok(v5::UsageForecastInfo {
        as_of: count(data.as_of),
        local_scope: tag(&data.local_scope.0, &["backend", "location"])?,
        local_rates: data
            .local_rates
            .as_ref()
            .map(|rates| v5::UsageForecastInfoLocalRates {
                items: rates
                    .iter()
                    .map(|rate| v5::UsageForecastLocalRate {
                        provider_id: convert::wire(&rate.provider_id.0),
                        profile: rate.profile.as_ref().map(|value| convert::wire(&value.0)),
                        model_id: rate.model_id.as_ref().map(convert::wire),
                        observed_from: count(rate.observed_from),
                        observed_to: count(rate.observed_to),
                        tokens_per_minute: rate.tokens_per_minute,
                        tokens_per_minute5: rate.tokens_per_minute5,
                        tokens_per_minute60: rate.tokens_per_minute60,
                        estimated_usd_per_hour: rate
                            .estimated_usd_per_hour
                            .map(|value| value.get()),
                        coverage: crate::convert::wire_coverage(&rate.coverage),
                    })
                    .collect(),
            }),
        quotas: data
            .quotas
            .as_ref()
            .map(|quotas| -> Result<_, Failure> {
                Ok(v5::UsageForecastInfoQuotas {
                    items: quotas
                        .iter()
                        .map(|quota| -> Result<_, Failure> {
                            Ok(v5::UsageForecastQuota {
                                provider_id: convert::wire(&quota.provider_id.0),
                                profile: quota
                                    .profile
                                    .as_ref()
                                    .map(|value| convert::wire(&value.0)),
                                window_id: convert::wire(&quota.window_id),
                                unit: tag(
                                    &quota.unit.0,
                                    &["percent", "usd", "requests", "tokens", "count"],
                                )?,
                                source: tag(
                                    &quota.source.0,
                                    &[
                                        "provider_api",
                                        "local_client_rpc",
                                        "response_headers",
                                        "provider_internal_api",
                                        "local_session",
                                        "response_stream",
                                    ],
                                )?,
                                stability: tag(
                                    &quota.stability.0,
                                    &["stable", "client_contract", "observed", "best_effort"],
                                )?,
                                updated_at: count(quota.updated_at),
                                state: tag(
                                    &quota.state.0,
                                    &["estimated", "insufficient", "exhausted", "unlimited"],
                                )?,
                                method: quota
                                    .method
                                    .as_ref()
                                    .map(|value| tag(&value.0, &["quota-delta-ema", "window-mean"]))
                                    .transpose()?,
                                evidence: tag(
                                    &quota.evidence.0,
                                    &["low", "medium", "insufficient"],
                                )?,
                                reason: quota.reason.as_ref().map(convert::wire),
                                observed_from: quota.observed_from.map(count),
                                observed_to: quota.observed_to.map(count),
                                rate_per_hour: quota.rate_per_hour,
                                exhaustion_at: quota.exhaustion_at.map(count),
                                projected_used_at_reset: quota.projected_used_at_reset,
                                pace: quota
                                    .pace
                                    .as_ref()
                                    .map(|pace| -> Result<_, Failure> {
                                        Ok(v5::UsageForecastPace {
                                            verdict: tag(
                                                &pace.verdict.0,
                                                &["ahead", "cutting-it-close", "will-run-out"],
                                            )?,
                                            projected_used_at_reset: pace.projected_used_at_reset,
                                            exhaustion_at: pace.exhaustion_at.map(count),
                                        })
                                    })
                                    .transpose()?,
                            })
                        })
                        .collect::<Result<_, _>>()?,
                })
            })
            .transpose()?,
    })
}

fn tag(
    value: &ycoding_core::ycoding_schema::LosslessString,
    names: &[&str],
) -> Result<i32, Failure> {
    names
        .iter()
        .position(|name| value.as_str() == Some(*name))
        .map(|index| index as i32 + 1)
        .ok_or_else(unavailable)
}

fn wire(snapshot: &provider_usage::Snapshot) -> Result<v5::ProviderUsageSnapshot, Failure> {
    Ok(v5::ProviderUsageSnapshot {
        provider_id: convert::wire(&snapshot.provider_id.0),
        label: convert::wire(&snapshot.label),
        profile: snapshot.profile.as_ref().map(convert::wire),
        status: tag(
            &snapshot.status,
            &["available", "stale", "unsupported", "unauthorized", "error"],
        )?,
        source: tag(
            &snapshot.source,
            &[
                "provider_api",
                "local_client_rpc",
                "response_headers",
                "provider_internal_api",
                "local_session",
                "response_stream",
            ],
        )?,
        stability: tag(
            &snapshot.stability,
            &["stable", "client_contract", "observed", "best_effort"],
        )?,
        updated_at: snapshot.updated_at.get() as u64,
        windows: v5::ProviderUsageSnapshotWindows {
            items: snapshot
                .windows
                .iter()
                .map(|window| {
                    Ok(v5::ProviderUsageWindow {
                        group: window.group.as_ref().map(convert::wire),
                        id: convert::wire(&window.id),
                        label: convert::wire(&window.label),
                        unit: tag(
                            &window.unit,
                            &["percent", "usd", "requests", "tokens", "count"],
                        )?,
                        used: window.used,
                        limit: window.limit,
                        remaining: window.remaining,
                        unlimited: window.unlimited,
                        reset_at: window.reset_at.map(|value| value.get() as u64),
                        period_seconds: window.period_seconds.map(|value| value.get() as u64),
                    })
                })
                .collect::<Result<_, Failure>>()?,
        },
        message: snapshot.message.as_ref().map(convert::wire),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use ycoding_core::{
        process::guardrails::{Limits, Settings},
        resources::{
            agent, credential,
            model::quota::{Endpoints, Service as QuotaService},
        },
        session::{execution, run_coordinator, store::Service as SessionStore},
        ycoding_schema::{location, schema::AbsolutePath, session},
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

    fn test_core() -> (crate::Core, Store) {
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
                workdir: "/synthetic".into(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Limits::default(),
            },
            snapshots: crate::SnapshotSettings {
                git: Arc::new(ycoding_core::platform::git::Service::new(1024)),
                data: PathBuf::from("/synthetic"),
                enabled: false,
            },
        };
        let core = crate::Core::new(
            client,
            execution,
            configuration,
            ycoding_core::generation_activity::Service::new(0, 0),
            PathBuf::from("/synthetic"),
        );
        (core, store)
    }

    #[compio::test]
    async fn cancelled_manual_refresh_does_not_enqueue_quota_refresh_or_cold_location() {
        let (mut core, store) = test_core();
        let directory = crate::filesystem_fixture::Fixture::new();
        let locations = core.locations.clone();
        let reference = location::Ref {
            directory: AbsolutePath::new(directory.0.to_str().unwrap()).unwrap(),
            workspace_id: None,
        };
        core.platform_default_location = Some(reference.clone());
        let quota = Arc::new(
            QuotaService::new(
                credential::Service::new(store.client()),
                Endpoints::default(),
            )
            .unwrap(),
        );
        let wakes = Arc::new(AtomicUsize::new(0));
        let observed = wakes.clone();
        let _obs = quota.observe_changes(move || {
            observed.fetch_add(1, Ordering::SeqCst);
            true
        });
        core.provider_usage = Some(Arc::new({
            let quota = quota.clone();
            move |_| {
                Ok(crate::ProviderUsageServices {
                    quota: quota.clone(),
                    generation: 3,
                })
            }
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
        let cancelled_invocation = || crate::Invocation {
            environment: environment.clone(),
            scope: v5::Scope {
                target: Some(v5::scope::Target::Machine(v5::Empty {})),
            },
            connection_id: "cancelled".into(),
            request_id: "cancelled-refresh".into(),
            remote: false,
            mcp: None,
            external: None,
            cancelled: Arc::new(AtomicBool::new(true)),
            older_peer: false,
        };

        let cold = resolve(
            &cancelled_invocation(),
            &v5::ProviderUsageQuery {
                location: None,
                refresh: Some(true),
            },
            true,
        )
        .await;
        assert!(cold.is_err());
        let queued = ycoding_core::exec::spawn_blocking({
            let locations = locations.clone();
            move || locations.prepare_usage_locations()
        })
        .await
        .unwrap();
        assert!(
            queued.is_empty(),
            "cancelled refresh must not queue cold Location preparation"
        );

        let _loaded = locations
            .location(reference.directory.as_lossless(), None)
            .unwrap();
        let mut remote = cancelled_invocation();
        remote.remote = true;
        assert!(matches!(
            require_local_refresh_authority(&remote),
            Err(Failure::Unauthorized(_))
        ));
        assert!(require_local_refresh_authority(&cancelled_invocation()).is_ok());
        let loaded = resolve(
            &cancelled_invocation(),
            &v5::ProviderUsageQuery {
                location: None,
                refresh: Some(true),
            },
            false,
        )
        .await;
        assert!(loaded.is_err());
        assert_eq!(
            wakes.load(Ordering::SeqCst),
            0,
            "cancelled refresh must not enqueue quota refresh"
        );
        assert!(!quota.requested(&reference, 3));

        quota.shutdown().await.unwrap();
        store.shutdown().unwrap();
    }

    #[test]
    fn refresh_interval_rejects_out_of_range_values() {
        assert!(matches!(
            validate_refresh_interval_seconds(0),
            Err(Failure::InvalidField {
                field: "refresh_interval_seconds",
                ..
            })
        ));
        assert!(matches!(
            validate_refresh_interval_seconds(86_401),
            Err(Failure::InvalidField {
                field: "refresh_interval_seconds",
                ..
            })
        ));
        assert_eq!(validate_refresh_interval_seconds(1).unwrap(), 1);
        assert_eq!(validate_refresh_interval_seconds(300).unwrap(), 300);
        assert_eq!(validate_refresh_interval_seconds(86_400).unwrap(), 86_400);
    }
}
