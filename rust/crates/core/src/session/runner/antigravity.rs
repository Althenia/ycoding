use super::{Local, error, event, publish};
use crate::{
    platform::sandbox,
    session::{
        pending::Promotion,
        provider_state::{Capture, state_key},
        run_coordinator::{Cancellation, Error},
        usage_attribution::Attribution,
    },
    tools::{
        builtin::antigravity,
        context::{Context, policy::LeafPolicy},
        policy::permissions::Permissions,
    },
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use ycoding_schema::{
    DomainDecode, JsonValue, ObjectEncoder, agent, model, session, session_message, session_pending,
};
use ycoding_store::session::Pending;

const CONVERSATION_STATE: &str = "agy-conversation";

pub(super) struct Host {
    executable: PathBuf,
    policy: LeafPolicy,
}

pub(super) fn selected(selection: &model::Ref) -> bool {
    selection.provider_id.0.as_str() == Some(antigravity::AGENT_ID)
}

impl Local {
    pub fn with_antigravity(
        mut self,
        executable: Option<PathBuf>,
        permissions: Permissions,
    ) -> Self {
        let guardrails = self.0.services.guardrails.clone();
        Arc::get_mut(&mut self.0)
            .expect("unshared runner")
            .antigravity = executable.map(|executable| Host {
            executable,
            policy: LeafPolicy {
                permissions,
                guardrails,
            },
        });
        self
    }

    pub(super) fn check_antigravity(&self, selection: &model::Ref) -> Result<(), Error> {
        antigravity::slug(selection).map_err(model_error)?;
        if !self
            .0
            .antigravity
            .as_ref()
            .is_some_and(|host| host.executable.is_absolute() && host.executable.is_file())
        {
            return Err(model_error(antigravity::Error::MissingExecutable));
        }
        if sandbox::Mode::configured(self.0.services.configuration.as_deref())
            == sandbox::Mode::Required
        {
            return Err(error(
                "model.agy",
                "The runtime has no enforceable shell sandbox for the Antigravity CLI.",
            ));
        }
        Ok(())
    }

    pub(super) async fn run_antigravity(
        &self,
        local: &Self,
        session: &session::Info,
        agent: &agent::Id,
        selection: &model::Ref,
        input: &Pending,
        mut cancellation: Cancellation,
    ) -> Result<bool, Error> {
        let services = &local.0.services;
        let id = &session.id;
        let now = || services.clock.now();
        match services
            .store
            .promote_input_with_cues(id, &input.id, now(), Vec::new(), Vec::new(), true)
            .await?
        {
            Promotion::Promoted => (),
            Promotion::Rejected => return Ok(true),
            Promotion::Missing | Promotion::Reconciled => return Ok(false),
        }
        let assistant = self.start_step(local, id, agent, selection).await?;
        let work = self
            .0
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| {
                error(
                    "model.agy",
                    "Antigravity CLI step ownership is unavailable.",
                )
            })?;
        if input.type_.as_str() != Some("user") {
            return Err(error(
                "model.agy",
                "Antigravity CLI accepts user prompts only.",
            ));
        }
        let data = session_pending::UserData::decode(&input.data)
            .map_err(|_| error("model.agy", "Antigravity CLI prompt is invalid."))?;
        local.check_antigravity(selection)?;
        let host = local
            .0
            .antigravity
            .as_ref()
            .ok_or_else(|| model_error(antigravity::Error::MissingExecutable))?;
        if data.files.is_some_and(|files| !files.is_empty())
            || data.agents.is_some_and(|agents| !agents.is_empty())
        {
            return Err(error(
                "model.agy",
                "Send text without YCoding file or agent attachments to Antigravity CLI.",
            ));
        }
        let directory = session
            .location
            .directory
            .as_lossless()
            .as_str()
            .ok_or_else(|| error("model.agy", "The Session Location path is invalid."))?;
        let prompt = data
            .text
            .as_str()
            .ok_or_else(|| model_error(antigravity::Error::InvalidPrompt))?;
        services.store.ensure_compaction_revision(id, now()).await?;
        let last_reply = services
            .store
            .model_history(id)?
            .into_iter()
            .rev()
            .find_map(|entry| match entry.message {
                session_message::Info::Assistant(reply)
                    if reply.model == *selection
                        && reply.error.is_none()
                        && reply.time.completed.is_some() =>
                {
                    Some(reply.id)
                }
                _ => None,
            });
        let conversation = if let Some(reply) = last_reply {
            let key = state_key(reply.as_lossless(), 0, CONVERSATION_STATE);
            let states = services.store.provider_states(
                id,
                &selection.provider_id.0,
                &selection.id,
                &[reply.as_lossless().clone()].into_iter().collect(),
            )?;
            states.get(&key).and_then(|state| {
                let JsonValue::Object(fields) = state else {
                    return None;
                };
                if fields.get(&"sessionID".into())
                    != Some(&JsonValue::String(id.as_lossless().clone()))
                    || fields.get(&"workdir".into()) != Some(&JsonValue::String(directory.into()))
                {
                    return None;
                }
                match fields.get(&"conversationID".into()) {
                    Some(JsonValue::String(value)) => value.as_str().map(str::to_owned),
                    _ => None,
                }
            })
        } else {
            None
        };
        let launch = antigravity::Invocation::new(
            &host.executable,
            Path::new(directory),
            selection,
            prompt,
            conversation.as_deref(),
            sandbox::Mode::configured(services.configuration.as_deref()),
        )
        .map_err(model_error)?;
        let context = Context {
            session_id: id.clone(),
            agent: agent.clone(),
            message_id: assistant.clone(),
            call_id: format!("agy:{}", input.id.as_str().unwrap_or_default()).into(),
            invocation_id: None,
            invocation_settled: None,
            progress: None,
            cancellation: work.cancellation.clone(),
            attribution: Attribution::Unset,
        };
        let JsonValue::Object(metadata) = ObjectEncoder::new()
            .field("workdir", directory)
            .field("model", &selection.id)
            .field("source", "antigravity-cli")
            .field("authority", "Launch the signed-in Antigravity agent with host-user filesystem, process, and network access. Its tools and hooks use Antigravity's configuration.")
            .finish() else { unreachable!() };
        let resources = vec![launch.resource.clone().into()];
        host.policy
            .assert(
                &context,
                "shell",
                resources.clone(),
                resources.clone(),
                Some(metadata.clone()),
            )
            .await
            .map_err(|_| {
                error(
                    "permission.denied",
                    "Antigravity CLI launch was not approved.",
                )
            })?;
        let _reservation = host
            .policy
            .admit(&context, "shell", resources, Some(metadata), false)
            .await
            .map_err(|_| {
                error(
                    "guardrail.denied",
                    "Antigravity CLI launch admission did not complete.",
                )
            })?
            .map_err(|failure| {
                error(
                    "guardrail.denied",
                    &failure
                        .review_message()
                        .or_else(|| failure.capacity_message())
                        .unwrap_or_else(|| {
                            "Session guardrails rejected the Antigravity CLI launch.".into()
                        }),
                )
            })?;
        let reply = tokio::select! {
            biased;
            reason = cancellation.cancelled() => {
                work.cancellation.cancel();
                return Err(Error::Interrupted(reason));
            }
            reply = launch.run() => reply.map_err(model_error)?,
        };
        publish(
            &services.store,
            id,
            Some(&assistant),
            "session.text.started",
            ObjectEncoder::new().field("ordinal", &0.0).finish(),
            now(),
        )
        .await?;
        publish(
            &services.store,
            id,
            Some(&assistant),
            "session.text.ended",
            ObjectEncoder::new()
                .field("ordinal", &0.0)
                .field("text", reply.text.as_str())
                .finish(),
            now(),
        )
        .await?;
        let terminal = event(
            id,
            Some(&assistant),
            "session.step.ended",
            super::AttemptUsage::default()
                .fields(local.snapshot_end(&work, ObjectEncoder::new().field("finish", "stop")))
                .finish(),
            now(),
        )?;
        services
            .store
            .publish_step_end(
                terminal,
                selection.provider_id.0.clone(),
                selection.id.clone(),
                vec![Capture {
                    message: assistant,
                    ordinal: 0,
                    kind: CONVERSATION_STATE,
                    item: ObjectEncoder::new()
                        .field("type", CONVERSATION_STATE)
                        .field("sessionID", id)
                        .field("workdir", directory)
                        .field("conversationID", reply.conversation.as_str())
                        .finish(),
                }],
                None,
            )
            .await?;
        Ok(true)
    }
}

fn model_error(cause: antigravity::Error) -> Error {
    error("model.agy", &cause.to_string())
}
