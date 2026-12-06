use super::{Local, Resolution, Unresolved, error};
use crate::{
    resources::{catalog, model},
    session::{
        autonomy::{self, ExecutionMode},
        run_coordinator::Error,
    },
    tools::{
        builtin::antigravity,
        context::{Context, policy::LeafPolicy},
        policy::permissions,
        registry::Failure,
    },
};
use std::{path::PathBuf, sync::Arc};
use ycoding_schema::{model as schema, schema::Int};

pub(crate) enum HostError {
    Antigravity(antigravity::Error),
    Cancelled,
    Deferred {
        item_id: ycoding_schema::session_review::Id,
    },
}

pub struct AntigravityHost {
    catalog: antigravity::CatalogSource,
    runtime: PathBuf,
    policy: LeafPolicy,
    autonomy: autonomy::Service,
}

pub(super) use antigravity::Run;

impl Local {
    pub fn with_antigravity(mut self, host: Option<Arc<AntigravityHost>>) -> Self {
        Arc::get_mut(&mut self.0)
            .expect("unshared runner")
            .antigravity = host;
        self
    }

    pub fn antigravity_host(&self) -> Option<Arc<AntigravityHost>> {
        self.0.antigravity.clone()
    }

    pub(super) fn uses_antigravity_cli(&self, selection: &schema::Ref) -> bool {
        self.0
            .services
            .models
            .catalog()
            .uses_antigravity_cli(selection)
    }

    pub(super) async fn validate_antigravity(&self, selection: &schema::Ref) -> Result<(), Error> {
        if selection.provider_id.0.as_str() == Some("agy") {
            return Err(model_error(antigravity::Error::ReselectionRequired));
        }
        let catalog = self.0.services.models.catalog();
        if !catalog.uses_antigravity_cli(selection)
            || !catalog.provider_policy_allows(&selection.provider_id)
        {
            return Err(model_error(antigravity::Error::ModelUnavailable));
        }
        let source = self
            .0
            .antigravity
            .as_ref()
            .ok_or_else(|| model_error(antigravity::Error::MissingExecutable))?;
        source.catalog.executable_path().map_err(model_error)?;
        let catalog = match source.catalog.selection(selection).await {
            Ok(catalog) => catalog,
            Err(antigravity::Error::CatalogUnavailable)
                if antigravity::selected(selection) && selection.profile.is_none() =>
            {
                return Ok(());
            }
            Err(error) => return Err(model_error(error)),
        };
        catalog.resolve(selection).map_err(model_error)?;
        Ok(())
    }

    pub(super) async fn antigravity_switch_budget(
        &self,
        selection: &schema::Ref,
        context: &Context,
    ) -> Result<i64, Error> {
        let budget = self.antigravity_capacity(selection, context).await?
            - self.0.services.compaction.context_safety_margin_tokens;
        if budget <= 0 {
            return Err(error(
                "model.antigravity",
                "The selected Antigravity model has no positive input budget.",
            ));
        }
        Ok(budget)
    }

    pub(super) async fn antigravity_capacity(
        &self,
        selection: &schema::Ref,
        context: &Context,
    ) -> Result<i64, Error> {
        if selection.provider_id.0.as_str() == Some("agy") {
            return Err(model_error(antigravity::Error::ReselectionRequired));
        }
        let catalog = self.0.services.models.catalog();
        let route = catalog.antigravity_route();
        if !catalog.uses_antigravity_cli(selection)
            || !catalog.provider_policy_allows(&selection.provider_id)
        {
            return Err(model_error(antigravity::Error::ModelUnavailable));
        }
        let host = self
            .0
            .antigravity
            .as_ref()
            .ok_or_else(|| model_error(antigravity::Error::MissingExecutable))?;
        let (linked, authorized_executable) = host
            .selection(selection, context)
            .await
            .map_err(host_error)?;
        let choice = linked.resolve(selection).map_err(model_error)?;
        host.capacity_for(
            route,
            &linked,
            Some(authorized_executable.as_path()),
            selection,
            choice.id,
            choice.slug,
            context,
        )
        .await
        .map(|reported| {
            self.0.services.models.catalog().effective_context_window(
                &selection.provider_id,
                &selection.id,
                reported,
            )
        })
        .map_err(host_error)
    }

    fn session_cwd(&self, context: &Context) -> Option<PathBuf> {
        self.0
            .services
            .store
            .get(&context.session_id)
            .ok()
            .flatten()
            .and_then(|session| {
                session
                    .location
                    .directory
                    .as_lossless()
                    .as_str()
                    .map(PathBuf::from)
            })
            .filter(|dir| dir.is_absolute() && dir.is_dir())
    }

    pub(super) async fn resolve_antigravity(
        &self,
        selection: &schema::Ref,
        context: &Context,
        run: &mut Run,
    ) -> Result<Resolution, Unresolved> {
        let resolve_error = |cause| Unresolved::other(model_error(cause));
        if selection.provider_id.0.as_str() == Some("agy") {
            return Err(resolve_error(antigravity::Error::ReselectionRequired));
        }
        let catalog = self.0.services.models.catalog();
        let route = catalog.antigravity_route();
        if !catalog.uses_antigravity_cli(selection)
            || !catalog.provider_policy_allows(&selection.provider_id)
        {
            return Err(resolve_error(antigravity::Error::ModelUnavailable));
        }
        let host = self
            .0
            .antigravity
            .as_ref()
            .ok_or_else(|| resolve_error(antigravity::Error::MissingExecutable))?;
        if self.0.standalone.is_some() {
            return Err(resolve_error(antigravity::Error::ConfinementUnavailable));
        }
        let (linked, authorized_executable) = match host.selection(selection, context).await {
            Ok(result) => result,
            Err(error) => {
                run.cancel().await;
                return Err(Unresolved::other(host_error(error)));
            }
        };
        let choice = match linked.resolve(selection) {
            Ok(choice) => choice,
            Err(error) => {
                run.cancel().await;
                return Err(resolve_error(error));
            }
        };
        if linked.executable != authorized_executable
            && let Err(error) = host.authorize_unconfined(&linked.executable, context).await
        {
            run.cancel().await;
            return Err(Unresolved::other(host_error(error)));
        }
        let cwd = self.session_cwd(context);
        let (mut model, reported_context_window) = match route {
            antigravity::Route::Acp => {
                let acp_run = run.acp().await;
                match host
                    .agent(&linked)
                    .model(
                        selection,
                        choice.slug,
                        &linked.link,
                        cwd.as_deref(),
                        context,
                        acp_run,
                    )
                    .await
                {
                    Ok(model) => model,
                    Err(error) => {
                        host.catalog.invalidate(&linked, &error);
                        return Err(resolve_error(error));
                    }
                }
            }
            antigravity::Route::Headless => {
                let reported_capacity = linked
                    .capacity(choice.id)
                    .filter(|&size| size > 0)
                    .unwrap_or(crate::resources::config::DEFAULT_MODEL_CONTEXT_WINDOW_TOKENS);
                let effective_capacity = self.0.services.models.catalog().effective_context_window(
                    &selection.provider_id,
                    &selection.id,
                    reported_capacity,
                );
                let headless_run = run.headless().await;
                match host
                    .headless(&linked, self.0.services.store.clone())
                    .model(
                        selection,
                        choice.slug,
                        effective_capacity,
                        &linked.link,
                        cwd.as_deref(),
                        context,
                        headless_run,
                    )
                    .await
                {
                    Ok(model) => model,
                    Err(error) => {
                        host.catalog.invalidate(&linked, &error);
                        return Err(resolve_error(error));
                    }
                }
            }
            antigravity::Route::OAuth => {
                return Err(resolve_error(antigravity::Error::ModelUnavailable));
            }
        };
        let context_window = self.0.services.models.catalog().effective_context_window(
            &selection.provider_id,
            &selection.id,
            reported_context_window,
        );
        model.defaults.context_limit = Some(context_window as f64);
        let mut info = catalog::empty_model(selection.provider_id.clone(), selection.id.clone())
            .map_err(|_| resolve_error(antigravity::Error::InvalidCatalog))?;
        info.name = choice.name.into();
        info.model_id = choice.slug.into();
        info.cost = catalog.antigravity_cost(&selection.id);
        info.limit.context = Int::new(context_window)
            .ok()
            .filter(|window| window.get() > 0)
            .ok_or_else(|| resolve_error(antigravity::Error::InvalidResponse))?;
        info.capabilities.tools = true;
        info.capabilities.input.push("text".into());
        info.capabilities.output.push("text".into());
        Ok(Resolution {
            resolved: model::Resolved {
                info,
                selection: selection.clone(),
                supports_temperature: false,
            },
            model,
            account_identity: None,
            connection: None,
            binding: None,
        })
    }
}

impl AntigravityHost {
    pub fn new(
        catalog: antigravity::CatalogSource,
        runtime: Option<PathBuf>,
        policy: LeafPolicy,
        autonomy: autonomy::Service,
    ) -> Option<Arc<Self>> {
        let runtime = runtime.filter(|path| path.is_absolute() && path.is_file())?;
        Some(Arc::new(Self {
            catalog,
            runtime,
            policy,
            autonomy,
        }))
    }

    fn execution_mode(&self, session_id: &ycoding_schema::session::Id) -> ExecutionMode {
        self.autonomy
            .effective(session_id)
            .map(|effective| effective.execution)
            .unwrap_or(ExecutionMode::Sandboxed)
    }

    async fn authorize_unconfined(
        &self,
        executable: &std::path::Path,
        context: &Context,
    ) -> Result<(), HostError> {
        if self.execution_mode(&context.session_id) != ExecutionMode::Sandboxed {
            return Ok(());
        }
        let resources = vec![executable.display().to_string().into()];
        match self
            .policy
            .assert_with(
                context,
                "sandbox_escalation",
                resources.clone(),
                resources,
                None,
            )
            .await
        {
            Ok(Ok(())) => Ok(()),
            Err(Failure::Cancelled) => Err(HostError::Cancelled),
            Ok(Err(permissions::Error::Deferred { item_id })) => {
                Err(HostError::Deferred { item_id })
            }
            Ok(Err(permissions::Error::DeferredReview(review))) => match review.outcome {
                crate::session::review::DeferOutcome::Open { item_id, .. } => {
                    Err(HostError::Deferred { item_id })
                }
                _ => Err(HostError::Antigravity(
                    antigravity::Error::EscalationRejected,
                )),
            },
            _ => Err(HostError::Antigravity(
                antigravity::Error::EscalationRejected,
            )),
        }
    }

    pub(crate) async fn selection(
        &self,
        selection: &schema::Ref,
        context: &Context,
    ) -> Result<(Arc<antigravity::LinkedCatalog>, PathBuf), HostError> {
        let executable = self
            .catalog
            .executable_path()
            .map_err(HostError::Antigravity)?;
        self.authorize_unconfined(&executable, context).await?;
        let linked = self
            .catalog
            .selection_authorized(selection, &executable)
            .await
            .map_err(HostError::Antigravity)?;
        Ok((linked, executable))
    }

    pub(crate) fn catalog(&self) -> &antigravity::CatalogSource {
        &self.catalog
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn capacity_for(
        &self,
        route: antigravity::Route,
        catalog: &antigravity::LinkedCatalog,
        authorized_executable: Option<&std::path::Path>,
        selection: &schema::Ref,
        choice_id: &str,
        slug: &str,
        context: &Context,
    ) -> Result<i64, HostError> {
        if route == antigravity::Route::Headless
            && let Some(size) = catalog.capacity(choice_id).filter(|&size| size > 0)
        {
            return Ok(size);
        }
        if authorized_executable != Some(catalog.executable.as_path()) {
            self.authorize_unconfined(&catalog.executable, context)
                .await?;
        }
        self.agent(catalog)
            .capacity(selection, slug, None, context)
            .await
            .inspect_err(|error| self.catalog.invalidate(catalog, error))
            .map_err(HostError::Antigravity)
    }

    fn agent(&self, catalog: &antigravity::LinkedCatalog) -> antigravity::acp::Host {
        antigravity::acp::Host::new(
            catalog.executable.clone(),
            self.runtime.clone(),
            self.policy.clone(),
        )
    }

    fn headless(
        &self,
        catalog: &antigravity::LinkedCatalog,
        store: crate::session::store::Service,
    ) -> antigravity::headless::Host {
        antigravity::headless::Host::new(
            catalog.executable.clone(),
            self.runtime.clone(),
            self.policy.clone(),
            store,
        )
    }
}

pub(crate) fn launch_context(
    session_id: &ycoding_schema::session::Id,
    agent: &ycoding_schema::agent::Id,
    message_id: ycoding_schema::session_message::Id,
) -> Context {
    let call_id = crate::instructions::join(
        &["antigravity".into(), message_id.as_lossless().clone()],
        ":",
    );
    Context {
        session_id: session_id.clone(),
        agent: agent.clone(),
        source: ycoding_schema::tool_invocation::Source::Assistant(
            ycoding_schema::tool_invocation::AssistantSource {
                message_id,
                call_id: call_id.clone(),
            },
        ),
        invocation_id: call_id,
        current: None,
        invocation_settled: None,
        progress: None,
        cancellation: crate::tools::code_mode::Cancellation::default(),
        attribution: crate::session::usage_attribution::Attribution::Unset,
    }
}

fn model_error(cause: antigravity::Error) -> Error {
    error("model.antigravity", &cause.to_string())
}

fn host_error(cause: HostError) -> Error {
    match cause {
        HostError::Antigravity(cause) => model_error(cause),
        HostError::Cancelled => {
            Error::Interrupted(crate::session::run_coordinator::InterruptReason::User)
        }
        HostError::Deferred { item_id } => error(
            "permission.deferred",
            &format!(
                "Antigravity sandbox escalation was deferred for review ({}).",
                item_id.as_lossless().to_utf8().unwrap_or_default()
            ),
        ),
    }
}
