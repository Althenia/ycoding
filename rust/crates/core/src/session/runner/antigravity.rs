use super::{Local, Resolution, Unresolved, error};
use crate::{
    platform::sandbox,
    resources::{catalog, model},
    session::run_coordinator::Error,
    tools::{
        builtin::antigravity,
        context::{Context, policy::LeafPolicy},
    },
};
use std::{path::PathBuf, sync::Arc};
use ycoding_schema::{model as schema, schema::Int};

pub struct AntigravityHost {
    catalog: antigravity::CatalogSource,
    agent: antigravity::acp::Host,
    sandbox: sandbox::Mode,
}

pub(super) use antigravity::selected;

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

    pub(super) fn antigravity_run(
        &self,
        session: &ycoding_schema::session::Id,
    ) -> Option<antigravity::acp::Run> {
        self.0
            .antigravity
            .as_ref()
            .map(|host| host.agent.run(session))
    }

    pub(super) async fn validate_antigravity(&self, selection: &schema::Ref) -> Result<(), Error> {
        if selection.provider_id.0.as_str() != Some("agy")
            && !self
                .0
                .services
                .models
                .catalog()
                .provider_policy_allows(&selection.provider_id)
        {
            return Err(model_error(antigravity::Error::ModelUnavailable));
        }
        let empty = antigravity::CatalogSource::default();
        let source = self
            .0
            .antigravity
            .as_ref()
            .map_or(&empty, |host| &host.catalog);
        let catalog = source.selection(selection).await.map_err(model_error)?;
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
        if !self
            .0
            .services
            .models
            .catalog()
            .provider_policy_allows(&selection.provider_id)
        {
            return Err(model_error(antigravity::Error::ModelUnavailable));
        }
        let host = self
            .0
            .antigravity
            .as_ref()
            .ok_or_else(|| model_error(antigravity::Error::MissingExecutable))?;
        let catalog = host
            .catalog
            .selection(selection)
            .await
            .map_err(model_error)?;
        let choice = catalog.resolve(selection).map_err(model_error)?;
        host.capacity(selection, choice.slug, context)
            .await
            .map_err(model_error)
    }

    pub(super) async fn resolve_antigravity(
        &self,
        selection: &schema::Ref,
        context: &Context,
    ) -> Result<Resolution, Unresolved> {
        let resolve_error = |cause| Unresolved::other(model_error(cause));
        if selection.provider_id.0.as_str() == Some("agy") {
            return Err(resolve_error(antigravity::Error::ReselectionRequired));
        }
        if !self
            .0
            .services
            .models
            .catalog()
            .provider_policy_allows(&selection.provider_id)
        {
            return Err(resolve_error(antigravity::Error::ModelUnavailable));
        }
        let host = self
            .0
            .antigravity
            .as_ref()
            .ok_or_else(|| resolve_error(antigravity::Error::MissingExecutable))?;
        if self.0.standalone.is_some() || host.sandbox == sandbox::Mode::Required {
            return Err(resolve_error(antigravity::Error::ConfinementUnavailable));
        }
        let catalog = host
            .catalog
            .selection(selection)
            .await
            .map_err(resolve_error)?;
        let choice = catalog.resolve(selection).map_err(resolve_error)?;
        let (model, context_window) = host
            .agent
            .model(selection, choice.slug, context)
            .await
            .map_err(resolve_error)?;
        let mut info = catalog::empty_model(selection.provider_id.clone(), selection.id.clone())
            .map_err(|_| resolve_error(antigravity::Error::InvalidCatalog))?;
        info.name = choice.name.into();
        info.model_id = choice.slug.into();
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
        sandbox: sandbox::Mode,
    ) -> Option<Arc<Self>> {
        let executable = catalog.executable()?.to_owned();
        let runtime = runtime.filter(|path| path.is_absolute() && path.is_file())?;
        Some(Arc::new(Self {
            agent: antigravity::acp::Host::new(executable, runtime, policy),
            catalog,
            sandbox,
        }))
    }

    pub(crate) fn catalog(&self) -> &antigravity::CatalogSource {
        &self.catalog
    }

    pub(crate) async fn capacity(
        &self,
        selection: &schema::Ref,
        slug: &str,
        context: &Context,
    ) -> Result<i64, antigravity::Error> {
        if self.sandbox == sandbox::Mode::Required {
            return Err(antigravity::Error::ConfinementUnavailable);
        }
        self.agent.capacity(selection, slug, context).await
    }
}

pub(crate) fn launch_context(
    session_id: &ycoding_schema::session::Id,
    agent: &ycoding_schema::agent::Id,
    message_id: ycoding_schema::session_message::Id,
) -> Context {
    Context {
        session_id: session_id.clone(),
        agent: agent.clone(),
        call_id: crate::instructions::join(
            &["antigravity".into(), message_id.as_lossless().clone()],
            ":",
        ),
        message_id,
        invocation_id: None,
        invocation_settled: None,
        progress: None,
        cancellation: crate::tools::code_mode::Cancellation::default(),
        attribution: crate::session::usage_attribution::Attribution::Unset,
    }
}

fn model_error(cause: antigravity::Error) -> Error {
    error("model.antigravity", &cause.to_string())
}
