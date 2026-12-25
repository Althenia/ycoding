use super::{Local, antigravity, compaction::Helper, publish};
use crate::{
    session::{
        cache_diagnostics, compaction_gate, context_pressure,
        helper_generation::{Generate, Generation, Request, units},
        projector, prompt_cache, provider_request, usage,
        usage_attribution::Attribution,
    },
    tools::{code_mode::Cancellation, policy::helper::CompactionScope},
};
use futures_util::FutureExt;
use std::{collections::BTreeMap, sync::Arc};
use ycoding_ai::llm;
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, ObjectEncoder, session, session_message, token_usage,
};

pub(super) struct StreamInput<'a> {
    pub helper: &'a Helper,
    pub session: &'a session::Id,
    pub source: &'static str,
    pub agent: &'a ycoding_schema::agent::Id,
    pub system: &'a str,
    pub prompt: String,
    pub cancellation: Option<&'a Cancellation>,
    pub deadline: Option<std::time::Instant>,
    pub character_limit: Option<usize>,
    pub require_stop: bool,
    pub attribution: Attribution,
}

pub(super) struct Streamed {
    pub text: String,
    pub failed: bool,
    pub settled: bool,
    pub cancelled: bool,
}

impl Local {
    pub(super) async fn stream_helper(&self, input: StreamInput<'_>) -> Option<Streamed> {
        let services = &self.0.services;
        let helper = input.helper;
        let session = input.session;
        let info = services.store.get(session).ok()??;
        let input_id = if input.source == "goal" {
            match services.store.latest(session, "user").ok()? {
                Some(session_message::Info::User(user)) => Some(user.id),
                _ => None,
            }
        } else {
            None
        };
        let mut request = llm::Request::new(helper.model.clone());
        let request_id = provider_request::new_id().ok()?;
        request.id = Some(request_id.as_lossless().clone());
        request.http.headers = session_headers(
            session,
            &info.project_id,
            info.parent_id.as_ref(),
            helper.account_identity.as_deref(),
        );
        request.system = vec![input.system.into()];
        request.messages = vec![llm::Message::user(input.prompt)];
        request.generation.max_tokens = request.model.unset_output_tokens();
        let input_tokens = compaction_gate::estimated_provider_input_tokens(&request);
        if helper.context_window > 0
            && input_tokens
                >= helper.context_window - services.compaction.context_safety_margin_tokens
        {
            return None;
        }
        request.fit_output(input_tokens).ok()?;
        let provider = request.model.provider.0.clone();
        let begin = provider_request::Begin {
            session: session.clone(),
            model: helper.selection.clone(),
            route_id: request.model.route.id.clone(),
            connection_identity_digest: helper.account_identity.clone(),
            prompt_cache_key: prompt_cache::namespace(&prompt_cache::Namespace {
                scope: (input.source == "compaction").then_some(prompt_cache::Scope::Compaction),
                project_id: info.project_id.as_lossless().clone(),
                directory: info.location.directory.as_lossless().clone(),
                workspace_id: info
                    .location
                    .workspace_id
                    .as_ref()
                    .map(|id| id.as_lossless().clone()),
                provider_id: provider.clone(),
                model_id: helper.selection.id.clone(),
                account_identity_digest: helper.account_identity.as_deref(),
            }),
            system_digest: prompt_cache::system_digest(&request.system),
            tool_digest: prompt_cache::tool_digest(&request.tools),
        };
        let cache = prompt_cache::provider_options(&prompt_cache::OptionsInput {
            route_id: &request.model.route.id,
            api_model_id: request.model.id.as_str().unwrap_or_default(),
            session_id: session.as_lossless(),
            project_id: info.project_id.as_lossless(),
            provider_id: &provider,
            baseline_key: &begin.prompt_cache_key,
            endpoint_base_url: None,
            interactive: false,
            settings: &prompt_cache::Settings::read(services.configuration.as_deref()),
        });
        request.provider_options = Some(cache.provider_options);
        if let Some(policy) = cache.cache {
            request.cache = policy;
        }
        if matches!(input.source, "goal" | "prompt") {
            prompt_cache::without_writes(&mut request);
        }
        let pending = services
            .store
            .begin_provider_request_attributed_with_id(
                &begin,
                request_id,
                input.attribution.clone(),
            )
            .await
            .ok()?;
        let mut streamed = Streamed {
            text: String::new(),
            failed: false,
            settled: false,
            cancelled: false,
        };
        let mut length = 0;
        let mut finishes = Vec::new();
        let clock = services.clock.clone();
        let mut meter = services.generation.start(
            session.clone(),
            pending.id.clone(),
            1,
            helper.selection.clone(),
            Arc::new(move || clock.nanos()),
        );
        meter.waiting(services.clock.nanos());
        let reading = async {
            let opened = match input.cancellation {
                Some(cancellation) => futures_util::select_biased! {
                    _ = cancellation.cancelled().fuse() => None,
                    opened = services.executor.stream(&request).fuse() => Some(opened),
                },
                None => Some(services.executor.stream(&request).await),
            };
            match opened {
                None => streamed.cancelled = true,
                Some(Err(_)) => streamed.failed = true,
                Some(Ok(mut stream)) => loop {
                    let next = match input.cancellation {
                        Some(cancellation) => futures_util::select_biased! {
                            _ = cancellation.cancelled().fuse() => {
                                streamed.cancelled = true;
                                break;
                            }
                            next = stream.next().fuse() => next,
                        },
                        None => stream.next().await,
                    };
                    if let Ok(Some(event)) = &next {
                        meter.observe(event, services.clock.nanos());
                    }
                    match next {
                        Ok(Some(llm::Event::TextDelta(delta))) => {
                            let text = delta.text.to_utf8().unwrap_or_default();
                            length += units(&text).len();
                            if input.character_limit.is_some_and(|limit| length > limit) {
                                streamed.failed = true;
                            }
                            if !streamed.failed {
                                streamed.text.push_str(&text);
                            }
                        }
                        Ok(Some(llm::Event::ProviderError { .. })) => streamed.failed = true,
                        Ok(Some(llm::Event::StepFinish {
                            finish: settled, ..
                        })) => finishes.push(settled),
                        Ok(Some(llm::Event::Finish(settled))) => {
                            streamed.settled = true;
                            if input.require_stop && settled.reason != llm::FinishReason::Stop {
                                streamed.failed = true;
                            }
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(_) => {
                            streamed.failed = true;
                            break;
                        }
                    }
                },
            }
        };
        let ended = match input.deadline {
            Some(deadline) => crate::exec::timeout_at(deadline, reading).await.is_ok(),
            None => {
                reading.await;
                true
            }
        };
        if !ended && !streamed.settled {
            streamed.failed = true;
        }
        let outcome = if streamed.cancelled {
            super::super::generation_meter::Outcome::Cancelled
        } else if streamed.failed || !streamed.settled {
            super::super::generation_meter::Outcome::Failed
        } else {
            super::super::generation_meter::Outcome::Completed
        };
        meter.settle(outcome, services.clock.nanos());
        let mut totals = [0.0; 5];
        let mut cost = None;
        let mut cache_read_reported = false;
        let mut cache_write_reported = false;
        for finish in &finishes {
            let reported = finish.usage.as_ref();
            let tokens = usage::tokens(reported);
            let normalized = token_usage::Info::decode(&tokens).ok()?;
            for (total, value) in totals.iter_mut().zip([
                normalized.input.get(),
                normalized.output.get(),
                normalized.reasoning.get(),
                normalized.cache.read.get(),
                normalized.cache.write.get(),
            ]) {
                *total += value;
            }
            if let Some(report) = reported
                && let Some(priced) = usage::estimated_cost_from_llm(
                    &usage::served_costs(
                        &helper.costs,
                        &request,
                        Some(finish),
                        services.clock.now(),
                    ),
                    report,
                    &tokens,
                    &request.model.route.id,
                    None,
                )
            {
                cost = Some(cost.unwrap_or(0.0) + priced);
            }
            let explicit = cache_diagnostics::reported(
                &request.model.route.id,
                request.model.provider.0.as_str().unwrap_or_default(),
                reported,
            );
            cache_read_reported |= explicit.read;
            cache_write_reported |= explicit.write;
        }
        let usage_reported = !finishes.is_empty()
            && finishes
                .iter()
                .all(|finish| usage::reported(finish.usage.as_ref()));
        let cost = cost.filter(|_| usage_reported);
        let tokens = ObjectEncoder::new()
            .field("input", &totals[0])
            .field("output", &totals[1])
            .field("reasoning", &totals[2])
            .field(
                "cache",
                &ObjectEncoder::new()
                    .field("read", &totals[3])
                    .field("write", &totals[4])
                    .finish(),
            )
            .finish();
        if input.source == "goal" && !finishes.is_empty() {
            publish(
                &services.store,
                session,
                None,
                "session.usage.recorded",
                ObjectEncoder::new()
                    .field("source", input.source)
                    .field("cost", &cost.unwrap_or(0.0))
                    .field("tokens", &tokens)
                    .finish(),
                services.clock.now(),
            )
            .await
            .ok()?;
        }
        let invalidation = if finishes.is_empty() {
            "provider-not-reported"
        } else if totals[3] > 0.0 {
            "stable-hit"
        } else {
            pending.default_invalidation
        };
        let fields = provider_request::recorded_fields(
            &begin,
            &pending,
            &provider_request::Completion {
                outcome,
                source: input.source,
                agent: input.agent,
                invalidation,
                continuation: "full",
                attempts: 1,
                cache_read_reported: (!finishes.is_empty()).then_some(cache_read_reported),
                cache_write_reported: (!finishes.is_empty()).then_some(cache_write_reported),
                usage_reported,
                timing: meter.recorded_timing(services.store.telemetry_enabled().ok()?),
                cost,
                tokens: &tokens,
                time: services.clock.now(),
            },
        )
        .ok()?;
        let JsonValue::Object(mut fields) = fields else {
            return None;
        };
        if let Some(input_id) = input_id {
            fields.insert("inputID".into(), input_id.encode());
        }
        publish(
            &services.store,
            session,
            None,
            "session.provider.request.recorded",
            JsonValue::Object(fields),
            services.clock.now(),
        )
        .await
        .ok()?;
        Some(streamed)
    }

    fn role_selection(
        &self,
        session: &session::Info,
        role: crate::tools::policy::helper::Role,
        agent: &ycoding_schema::agent::Info,
    ) -> Option<(
        ycoding_schema::model::Ref,
        Vec<crate::resources::credential::Info>,
        Option<ycoding_schema::session_event::ProfileBinding>,
    )> {
        let services = &self.0.services;
        let saved = services.credentials.all().ok()?;
        let fallback = if role == crate::tools::policy::helper::Role::Goal {
            self.0
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&session.id)
                .and_then(|work| work.fallback_model.clone())
        } else {
            None
        };
        let selected = services
            .helpers
            .select(
                role,
                CompactionScope::Main,
                agent.model.as_ref(),
                fallback.as_ref().or(session.model.as_ref()),
            )
            .cloned()
            .or_else(|| services.models.catalog().default_selection(&saved))?;
        if self.uses_antigravity_cli(&selected) {
            return self
                .0
                .antigravity
                .is_some()
                .then_some((selected, saved, None));
        }
        let binding = services.store.profile_binding(&session.id).ok()?;
        let resolved = self
            .select_model(&selected, &saved, binding.as_ref())
            .ok()?;
        if let Some(connection) = &resolved.connection {
            let value = connection.secret().domain().ok()?;
            if matches!(&value, ycoding_schema::credential::Value::OAuth(value) if value.method_id.as_lossless().as_str() == Some("claude-code"))
                && services.claude.is_none()
            {
                return None;
            }
        }
        Some((selected, saved, binding))
    }

    async fn role_helper(
        &self,
        session: &session::Info,
        role: crate::tools::policy::helper::Role,
        agent: &ycoding_schema::agent::Info,
        cancellation: &Cancellation,
        run: &mut antigravity::Run,
    ) -> Option<Helper> {
        let (selected, saved, binding) = self.role_selection(session, role, agent)?;
        let resolution = if self.uses_antigravity_cli(&selected) {
            let agents = self.0.services.agents.snapshot();
            let owner = agents.resolve(session.agent.as_ref())?;
            let mut context = antigravity::launch_context(
                &session.id,
                &owner.id,
                session_message::Id::from_event(&projector::random_event_id().ok()?),
            );
            context.cancellation = cancellation.clone();
            self.resolve_antigravity(&selected, &context, run)
                .await
                .ok()?
        } else {
            self.resolve_model(&selected, &saved, binding.as_ref())
                .await
                .ok()?
        };
        Some(Helper {
            model: resolution.model,
            selection: selected,
            costs: resolution.resolved.info.cost.clone(),
            account_identity: resolution.account_identity,
            context_window: context_pressure::effective_input_window(
                &resolution.resolved.info,
                self.0.services.compaction.output_reserve_tokens(None),
            ),
            binding: resolution.binding,
        })
    }
}

impl Generate for Local {
    fn resolves(
        &self,
        session: &session::Info,
        role: crate::tools::policy::helper::Role,
        agent: &ycoding_schema::agent::Info,
    ) -> bool {
        self.role_selection(session, role, agent).is_some()
    }

    fn generate<'a>(&'a self, request: Request<'a>) -> Generation<'a> {
        Box::pin(async move {
            let mut run = antigravity::Run::default();
            let text = self.generate_with(request, &mut run).await;
            run.cancel().await;
            text
        })
    }
}

impl Local {
    async fn generate_with(
        &self,
        request: Request<'_>,
        run: &mut antigravity::Run,
    ) -> Option<String> {
        if request.cancellation.is_cancelled() {
            return None;
        }
        let helper = self
            .role_helper(
                request.session,
                request.role,
                request.agent,
                request.cancellation,
                run,
            )
            .await?;
        if request.cancellation.is_cancelled() {
            return None;
        }
        let streamed = self
            .stream_helper(StreamInput {
                helper: &helper,
                session: &request.session.id,
                source: request.source,
                agent: &request.agent.id,
                system: &request
                    .agent
                    .system
                    .as_ref()
                    .map(|system| system.to_utf8().unwrap_or_default())
                    .unwrap_or_default(),
                prompt: request.user,
                cancellation: Some(request.cancellation),
                deadline: None,
                character_limit: Some(request.character_limit),
                require_stop: request.role != crate::tools::policy::helper::Role::Goal,
                attribution: request.attribution,
            })
            .await?;
        (!streamed.failed
            && streamed.settled
            && !streamed.cancelled
            && !request.cancellation.is_cancelled())
        .then_some(streamed.text)
    }
}

pub(super) fn session_headers(
    session: &session::Id,
    project: &ycoding_schema::project::Id,
    parent: Option<&session::Id>,
    account_identity: Option<&str>,
) -> BTreeMap<String, String> {
    let affinity = account_identity.map_or_else(
        || session.as_lossless().to_utf8().unwrap_or_default(),
        |account| {
            prompt_cache::sha256(&prompt_cache::canonical_json(&JsonValue::Array(vec![
                session.encode(),
                JsonValue::String(account.into()),
            ])))
        },
    );
    let mut headers = BTreeMap::from([
        ("x-session-affinity".into(), affinity.clone()),
        ("x-session-id".into(), affinity),
        ("x-ycoding-client".into(), "cli".into()),
        (
            "x-ycoding-project".into(),
            project.as_lossless().to_utf8().unwrap_or_default(),
        ),
        (
            "x-ycoding-session".into(),
            session.as_lossless().to_utf8().unwrap_or_default(),
        ),
    ]);
    if let Some(parent) = parent {
        headers.insert(
            "x-parent-session-id".into(),
            parent.as_lossless().to_utf8().unwrap_or_default(),
        );
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::session_headers;
    use crate::session::prompt_cache;

    #[test]
    fn helper_session_headers_match_the_typescript_helper_contract() {
        let session = ycoding_schema::session::Id::new("ses_helper").unwrap();
        let parent = ycoding_schema::session::Id::new("ses_parent").unwrap();
        let project = ycoding_schema::project::Id::new("prj_project").unwrap();
        let affinity = prompt_cache::sha256("[\"ses_helper\",\"account-digest\"]");

        assert_eq!(
            session_headers(&session, &project, None, Some("account-digest")),
            std::collections::BTreeMap::from([
                ("x-session-affinity".into(), affinity.clone()),
                ("x-session-id".into(), affinity),
                ("x-ycoding-client".into(), "cli".into()),
                (
                    "x-ycoding-project".into(),
                    project.as_lossless().to_utf8().unwrap()
                ),
                (
                    "x-ycoding-session".into(),
                    session.as_lossless().to_utf8().unwrap()
                ),
            ])
        );
        assert_eq!(
            session_headers(&session, &project, Some(&parent), None)["x-session-affinity"],
            "ses_helper"
        );
        assert_eq!(
            session_headers(&session, &project, Some(&parent), None)["x-parent-session-id"],
            "ses_parent"
        );
    }

    #[test]
    fn helper_cost_stays_unreported_when_billable_tokens_are_missing() {
        use crate::session::usage;
        use ycoding_ai::llm;
        use ycoding_schema::{DomainDecode, model, parse_json};

        let costs = vec![
            model::Cost::decode(
                &parse_json(r#"{"input":2,"output":6,"cache":{"read":0.5,"write":2.5}}"#).unwrap(),
            )
            .unwrap(),
        ];
        let missing_output = llm::Usage {
            non_cached_input_tokens: Some(100.0),
            output_tokens: None,
            ..Default::default()
        };
        let tokens = usage::tokens(Some(&missing_output));
        assert_eq!(
            usage::estimated_cost_from_llm(
                &costs,
                &missing_output,
                &tokens,
                "openai-responses",
                None
            ),
            None
        );
    }
}
