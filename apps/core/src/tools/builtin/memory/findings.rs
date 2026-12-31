use super::{Memory, Scope, object, path};
use crate::{
    exec,
    observability::retrieval::Work,
    resources::memory::{self, State, boundary::Evidence},
    tools::{context::Context, policy::Effect, registry::Entry},
};
use std::{any::Any, path::Path, sync::Arc, time::Duration};
use ycoding_ai::llm::ToolOutput;
use ycoding_schema::JsonValue;

fn key(context: &Context) -> Option<String> {
    context.assistant()?;
    let anchor = context.attribution.anchor()?;
    if context.session_id != anchor.session_id {
        return None;
    }
    Some(memory::format::sha256(format!(
        "{}\0{}\0{}",
        context.session_id.as_lossless().as_str()?,
        context.agent.as_str()?,
        anchor.input_id.as_lossless().as_str()?
    )))
}

pub(crate) enum Signal {
    Constraint(Context, Evidence),
    Reference(Context, String, String),
}

fn text<'a>(fields: &'a ycoding_schema::JsonObject, name: &str) -> Option<&'a str> {
    match fields.get(&name.into()) {
        Some(JsonValue::String(value)) => value.as_str(),
        _ => None,
    }
}

impl Signal {
    pub(crate) fn capture(
        name: &str,
        entry: &Entry,
        context: &Context,
        input: &JsonValue,
        output: &ToolOutput,
    ) -> Option<Self> {
        if !matches!(name, "read" | "memory") || context.cancellation.is_cancelled() {
            return None;
        }
        let tool = entry.tool.as_ref() as &dyn Any;
        let fields = object(&output.structured).ok()?;
        match name {
            "read" if tool.is::<crate::tools::builtin::read::Read>() => {
                if text(fields, "encoding")? != "utf8" {
                    return None;
                }
                let uri = text(fields, "uri")?;
                let content = text(fields, "content")?;
                if content.len() > 65536
                    || !uri.ends_with(".md")
                    || !content.contains("## Constraint: ")
                {
                    return None;
                }
                let source = url::Url::parse(uri).ok()?.to_file_path().ok()?;
                Some(Self::Constraint(
                    context.clone(),
                    Evidence {
                        source,
                        digest: memory::format::sha256(content),
                    },
                ))
            }
            "memory" if tool.is::<Memory>() => {
                let input = object(input).ok()?;
                if text(input, "action")? != "read"
                    || text(input, "scope").is_some_and(|scope| scope != "repository")
                {
                    return None;
                }
                let id = text(fields, "id")?;
                if text(input, "id")? != id {
                    return None;
                }
                Some(Self::Reference(
                    context.clone(),
                    id.to_owned(),
                    text(fields, "digest")?.to_owned(),
                ))
            }
            _ => None,
        }
    }

    pub(crate) async fn observe(
        self,
        memory: Option<&Entry>,
        engine: Option<&crate::resources::decision::engine::DecisionEngine>,
    ) {
        let Some(memory) =
            memory.and_then(|entry| (entry.tool.as_ref() as &dyn Any).downcast_ref::<Memory>())
        else {
            return;
        };
        let context = match &self {
            Self::Constraint(context, _) | Self::Reference(context, ..) => context,
        };
        if !super::active(context).await {
            return;
        }
        let Some(task) = key(context) else { return };
        let policy = memory.authority(context);
        let service = memory.service.clone();
        match self {
            Self::Constraint(_, evidence) => {
                service.prepare_finding(task, evidence, move |state, source| {
                    policy.allows(state, source, true)
                })
            }
            Self::Reference(context, id, digest) => {
                let Some(engine) = engine else { return };
                let Some(anchor) = context.attribution.anchor() else {
                    return;
                };
                let Ok(job) = exec::try_spawn_blocking(move || {
                    let state = service.status(Scope::Repository).ok()?;
                    if !state.enabled || !policy.can_read(&state) {
                        return None;
                    }
                    let item = crate::session::recall::checked_reference(&service, &state, &id)?;
                    if item != format!("{id}@{digest}") || !policy.can_read(&state) {
                        return None;
                    }
                    let scope = crate::session::recall::feedback_scope(&state, &policy.agent)?;
                    Some((scope, item))
                }) else {
                    Work::Skipped.record(1);
                    return;
                };
                if let Ok(Some((scope, item))) = job.await
                    && super::active(&context).await
                {
                    engine.observe_recall(
                        &context.session_id,
                        &anchor.input_id,
                        crate::resources::decision::feedback::Observation::Read {
                            scope: &scope,
                            item: &item,
                        },
                    );
                }
            }
        }
    }
}

pub(super) struct Authority {
    policy: Arc<crate::tools::context::policy::LeafPolicy>,
    owner: ycoding_schema::session::Id,
    agent: ycoding_schema::agent::Id,
    sessions: Option<crate::session::store::Service>,
}

impl Authority {
    fn permitted(&self, action: &str, target: &Path) -> bool {
        matches!(
            self.policy.permissions.evaluate_effective(
                &self.owner,
                Some(&self.agent),
                &action.into(),
                &path(target)
            ),
            Ok(Effect::Allow)
        )
    }
    fn can_read(&self, state: &State) -> bool {
        if let Some(store) = &self.sessions
            && !store.get(&self.owner).is_ok_and(|session| {
                session.is_some_and(|session| {
                    session
                        .agent
                        .as_ref()
                        .is_none_or(|agent| agent == &self.agent)
                        && session.time.removed.is_none()
                        && session.time.archived.is_none()
                        && session
                            .location
                            .directory
                            .as_lossless()
                            .as_str()
                            .is_some_and(|dir| {
                                std::fs::canonicalize(dir)
                                    .is_ok_and(|current| current == state.directory)
                            })
                })
            })
        {
            return false;
        }
        self.permitted("memory", &state.root) && self.permitted("memory_read", &state.root)
    }
    pub(super) fn allows(&self, state: &State, source: &Path, preview: bool) -> bool {
        if !self.can_read(state)
            || !self.permitted("memory_write", &state.root)
            || !source
                .strip_prefix(&state.directory)
                .is_ok_and(|relative| self.permitted("read", relative))
            || !self.permitted("read", source)
        {
            return false;
        }
        let evaluation = self
            .policy
            .guardrails
            .evaluate(&crate::process::guardrails::Input {
                session_id: self.owner.clone(),
                action: "file_mutation".into(),
                resources: vec![path(&state.root)],
                metadata: None,
                skip_review: false,
                holder: None,
                source: None,
            });
        evaluation.is_ok_and(|rule| {
            rule.effect == Effect::Allow
                || !preview
                    && rule.effect == Effect::Ask
                    && !rule.rule_ids.iter().any(|id| {
                        id.as_str() == Some(crate::process::guardrails::INVALID_CONFIGURATION)
                    })
        })
    }
}

impl Memory {
    pub(super) fn authority(&self, context: &Context) -> Authority {
        Authority {
            policy: self.policy.clone(),
            owner: context.session_id.clone(),
            agent: context.agent.clone(),
            sessions: self.sessions.clone(),
        }
    }
    pub(super) async fn prepared(&self, context: &Context, state: &State) -> Option<String> {
        if state.scope != Scope::Repository || !super::active(context).await {
            return None;
        }
        let key = key(context)?;
        let service = self.service.clone();
        let authority = self.authority(context);
        let approved = state.clone();
        let lookup = async {
            let evidence = service.finding(&key).await?;
            let job = exec::try_spawn_blocking(move || {
                if !authority.allows(&approved, &evidence.source, true) {
                    Work::ValidationDenied.record(1);
                    return None;
                }
                let result = service
                    .constraint_template(&approved, &evidence)
                    .inspect_err(memory::boundary::validation_error)
                    .ok()?;
                authority
                    .allows(&approved, &evidence.source, true)
                    .then_some(result)
            })
            .ok()?;
            job.await.ok().flatten()
        };
        let markdown = exec::timeout(Duration::from_secs(2), lookup)
            .await
            .ok()
            .flatten()?;
        if !super::active(context).await {
            Work::Cancelled.record(1);
            return None;
        }
        Some(markdown)
    }
}
