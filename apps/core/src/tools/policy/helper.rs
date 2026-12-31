use crate::{
    regexp::{Budget, RegExp},
    resources::config::Configuration,
};
use futures_util::FutureExt;
use std::collections::BTreeMap;
use ycoding_schema::{DecodeError, DomainDecode, JsonValue, LosslessString, ObjectEncoder, model};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Role {
    Title,
    Goal,
    Decision,
    Compaction,
    Prediction,
    Prompt,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum CompactionScope {
    Main,
    Subagent,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleMode {
    Local,
    Model,
    Off,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PredictionMode {
    Auto,
    Manual,
    Off,
}
#[derive(Clone, Debug, PartialEq)]
pub enum ModelSelection {
    Session,
    Model(model::Ref),
}
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub title_mode: TitleMode,
    pub prediction_mode: PredictionMode,
    pub models: BTreeMap<Role, ModelSelection>,
    pub compaction_scopes: BTreeMap<CompactionScope, ModelSelection>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            title_mode: TitleMode::Local,
            prediction_mode: PredictionMode::Auto,
            models: BTreeMap::new(),
            compaction_scopes: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn from_configuration(config: &Configuration) -> Result<Self, DecodeError> {
        let Some(JsonValue::Object(efficiency)) = config.latest("efficiency") else {
            return Ok(Self::default());
        };
        let title_mode = match efficiency.get(&"title".into()) {
            Some(JsonValue::String(value)) if value.as_str() == Some("model") => TitleMode::Model,
            Some(JsonValue::String(value)) if value.as_str() == Some("off") => TitleMode::Off,
            _ => TitleMode::Local,
        };
        let prediction_mode = match efficiency.get(&"prediction".into()) {
            Some(JsonValue::String(value)) if value.as_str() == Some("manual") => {
                PredictionMode::Manual
            }
            Some(JsonValue::String(value)) if value.as_str() == Some("off") => PredictionMode::Off,
            _ => PredictionMode::Auto,
        };
        let Some(JsonValue::Object(helpers)) = efficiency.get(&"helper_models".into()) else {
            return Ok(Self {
                title_mode,
                prediction_mode,
                ..Self::default()
            });
        };
        let models = [
            (Role::Title, "title"),
            (Role::Goal, "goal"),
            (Role::Decision, "decision"),
            (Role::Prediction, "prediction"),
            (Role::Prompt, "prompt"),
        ]
        .into_iter()
        .filter_map(|(role, key)| {
            helpers
                .get(&key.into())
                .map(|value| selection(value).map(|selection| (role, selection)))
        })
        .collect::<Result<_, _>>()?;
        let compaction_scopes =
            if let Some(JsonValue::Object(scopes)) = helpers.get(&"compaction".into()) {
                [
                    (CompactionScope::Main, "main"),
                    (CompactionScope::Subagent, "subagent"),
                ]
                .into_iter()
                .filter_map(|(scope, key)| {
                    scopes
                        .get(&key.into())
                        .map(|value| selection(value).map(|selection| (scope, selection)))
                })
                .collect::<Result<_, _>>()?
            } else {
                BTreeMap::new()
            };
        Ok(Self {
            title_mode,
            prediction_mode,
            models,
            compaction_scopes,
        })
    }
    pub fn select<'a>(
        &'a self,
        role: Role,
        scope: CompactionScope,
        agent: Option<&'a model::Ref>,
        session: Option<&'a model::Ref>,
    ) -> Option<&'a model::Ref> {
        if role == Role::Compaction {
            match self.compaction_scopes.get(&scope) {
                Some(ModelSelection::Model(selected)) => return Some(selected),
                Some(ModelSelection::Session) => return session,
                None => {}
            }
            return agent.or(session);
        }
        select_helper_model(agent, self.models.get(&role), session)
    }
    pub fn resolve<T, E>(
        &self,
        role: Role,
        scope: CompactionScope,
        agent: Option<&model::Ref>,
        session: Option<&model::Ref>,
        resolve: impl FnOnce(Option<&model::Ref>) -> Result<T, E>,
    ) -> Option<T> {
        resolve(self.select(role, scope, agent, session)).ok()
    }
}

pub(crate) fn selection(value: &JsonValue) -> Result<ModelSelection, DecodeError> {
    if value == &JsonValue::String("session".into()) {
        return Ok(ModelSelection::Session);
    }
    let path = ycoding_schema::JsonPath::default();
    let object = ycoding_schema::ObjectDecoder::new(value, &path)?;
    let reference = ObjectEncoder::new()
        .field("providerID", &object.field::<LosslessString>("providerID")?)
        .field("id", &object.field::<LosslessString>("model")?)
        .optional("variant", &object.optional::<LosslessString>("variant")?)
        .optional("profile", &object.optional::<LosslessString>("profile")?)
        .finish();
    model::Ref::decode(&reference).map(ModelSelection::Model)
}

pub fn select_helper_model<'a>(
    agent: Option<&'a model::Ref>,
    role: Option<&'a ModelSelection>,
    session: Option<&'a model::Ref>,
) -> Option<&'a model::Ref> {
    agent
        .or(match role {
            Some(ModelSelection::Model(reference)) => Some(reference),
            _ => session,
        })
        .or(session)
}

pub fn local_title(input: &LosslessString) -> LosslessString {
    let mut units = input.code_units().collect::<Vec<_>>();
    for (pattern, replacement) in [
        (r"\u001b\][^\u0007\u001b]*(?:\u0007|\u001b\\)", ""),
        (r"(?:\u001b\[|\u009b)[0-?]*[ -/]*[@-~]", ""),
        (
            r"[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]",
            " ",
        ),
    ] {
        units = RegExp::new(&pattern.encode_utf16().collect::<Vec<_>>(), "g")
            .expect("static helper pattern")
            .replace(
                &units,
                &replacement.encode_utf16().collect::<Vec<_>>(),
                &mut Budget::unlimited(),
            )
            .expect("unlimited static helper pattern");
    }
    let collapse = |input: &[u16]| {
        let mut output = vec![];
        for unit in input {
            if crate::process::guardrails::is_whitespace(*unit) {
                if !output.is_empty() && output.last() != Some(&32) {
                    output.push(32);
                }
                continue;
            }
            output.push(*unit);
        }
        if output.last() == Some(&32) {
            output.pop();
        }
        output
    };
    let first = units
        .split(|unit| *unit == 10)
        .map(collapse)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let normalized = RegExp::new(
        &r"^(?:(?:#{1,6}|>|[-*+])\s+|\d+[.)]\s+)"
            .encode_utf16()
            .collect::<Vec<_>>(),
        "",
    )
    .expect("static helper pattern")
    .replace(&first, &[], &mut Budget::unlimited())
    .expect("unlimited static helper pattern");
    let normalized = collapse(&normalized);
    if normalized.is_empty() {
        return "New session".into();
    }
    let mut characters = vec![];
    let mut index = 0;
    while index < normalized.len() {
        let length = if (0xd800..=0xdbff).contains(&normalized[index])
            && normalized
                .get(index + 1)
                .is_some_and(|unit| (0xdc00..=0xdfff).contains(unit))
        {
            2
        } else {
            1
        };
        characters.push(&normalized[index..index + length]);
        index += length;
    }
    if characters.len() <= 50 {
        return LosslessString::from_utf16(normalized);
    }
    LosslessString::from_utf16(
        characters[..47]
            .iter()
            .flat_map(|part| part.iter().copied())
            .chain([46, 46, 46])
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::{CompactionScope, ModelSelection, Role, Settings};
    use std::collections::BTreeMap;
    use ycoding_schema::{model, provider};

    fn selected(provider_id: &str, id: &str) -> model::Ref {
        model::Ref {
            provider_id: provider::Id(provider_id.into()),
            id: id.into(),
            variant: None,
            profile: None,
        }
    }

    #[test]
    fn compaction_session_selection_overrides_the_agent_helper_model() {
        let session = selected("antigravity", "gemini-4-neon");
        let agent = selected("openai", "gpt-6-luna");
        let settings = Settings {
            compaction_scopes: BTreeMap::from([(CompactionScope::Main, ModelSelection::Session)]),
            ..Settings::default()
        };

        assert_eq!(
            settings.select(
                Role::Compaction,
                CompactionScope::Main,
                Some(&agent),
                Some(&session),
            ),
            Some(&session)
        );
    }
}

#[derive(Clone)]
pub struct Resolved {
    pub model: ycoding_ai::llm::Model,
    pub selection: model::Ref,
    pub info: model::Info,
    pub account_identity: Option<String>,
}

struct Located {
    resolved: crate::resources::model::Resolved,
    connection: Option<crate::resources::credential::Info>,
    account_identity: Option<String>,
}

pub struct Models {
    pub standalone: Option<std::sync::Arc<crate::session::standalone::State>>,
    pub models: std::sync::Arc<crate::resources::model::Resolver>,
    pub credentials: crate::resources::credential::Service,
    pub auth: crate::resources::auth::Preparation,
    pub claude: Option<crate::resources::model::ClaudeHost>,
    pub store: crate::session::store::Service,
    pub settings: Settings,
}

impl Models {
    pub async fn role(
        &self,
        session: &ycoding_schema::session::Info,
        role: Role,
        agent: &ycoding_schema::agent::Info,
    ) -> Result<Resolved, String> {
        let saved = self.credentials.all().map_err(|error| error.to_string())?;
        let selected = self
            .settings
            .select(
                role,
                if session.parent_id.is_some() {
                    CompactionScope::Subagent
                } else {
                    CompactionScope::Main
                },
                agent.model.as_ref(),
                session.model.as_ref(),
            )
            .cloned()
            .map(|selected| {
                if role == Role::Compaction || agent.model.as_ref() == Some(&selected) {
                    selected
                } else {
                    crate::session::persistent::automatic(selected)
                }
            })
            .or_else(|| self.models.catalog().default_selection(&saved))
            .ok_or_else(|| "No helper model is available".to_owned())?;
        self.resolve(session, &selected).await
    }
    pub async fn resolve(
        &self,
        session: &ycoding_schema::session::Info,
        selected: &model::Ref,
    ) -> Result<Resolved, String> {
        self.resolve_optional(Some(session), selected).await
    }
    pub fn identity(
        &self,
        session: Option<&ycoding_schema::session::Info>,
        selected: &model::Ref,
    ) -> Result<Option<String>, String> {
        self.locate(session, selected)
            .map(|located| located.account_identity)
    }
    fn locate(
        &self,
        session: Option<&ycoding_schema::session::Info>,
        selected: &model::Ref,
    ) -> Result<Located, String> {
        if selected.provider_id.is_retired() {
            return Err(ycoding_schema::provider::RETIRED_DIAGNOSTIC.into());
        }
        if let Some(state) = &self.standalone {
            let session =
                session.ok_or_else(|| "Standalone helper requires a Session".to_owned())?;
            state
                .session(&session.id)
                .map_err(|error| format!("{error:?}"))?;
            let binding = self
                .store
                .profile_binding(&session.id)
                .map_err(|error| format!("{error:?}"))?;
            let selected = state
                .select(selected, binding.as_ref())
                .map_err(|error| format!("{error:?}"))?;
            return Ok(Located {
                account_identity: Some(
                    crate::resources::model::account_identity(&selected.connection)
                        .to_utf8()
                        .map_err(|_| "Invalid profile identity".to_owned())?,
                ),
                resolved: selected.resolved,
                connection: Some(selected.connection),
            });
        }
        let saved = self.credentials.all().map_err(|error| error.to_string())?;
        let catalog = self.models.catalog();
        let provider = catalog
            .provider(&selected.provider_id)
            .ok_or_else(|| "Selected provider is unavailable".to_owned())?;
        let integration = provider
            .integration_id
            .as_ref()
            .map(|id| id.as_lossless())
            .unwrap_or(&provider.id.0);
        let saved_binding = session
            .map(|session| self.store.profile_binding(&session.id))
            .transpose()
            .map_err(|error| error.to_string())?
            .flatten();
        let binding = selected
            .profile
            .as_ref()
            .map(|profile| {
                if let Some(binding) = saved_binding.as_ref().filter(|binding| {
                    binding.provider_id == selected.provider_id && binding.profile == *profile
                }) {
                    return Ok(crate::resources::credential::Binding::from_domain(
                        binding.clone(),
                    ));
                }
                self.credentials.bind(
                    selected.provider_id.0.clone(),
                    integration.clone(),
                    profile.0.clone(),
                )
            })
            .transpose()
            .map_err(|_| "Selected profile is unavailable; select the profile again".to_owned())?;
        let connection = match (&binding, &selected.profile) {
            (Some(binding), Some(profile)) => Some(
                self.credentials
                    .resolve_selection(&selected.provider_id.0, integration, &profile.0, binding)
                    .map_err(|_| {
                        "Selected profile is unavailable; select the profile again".to_owned()
                    })?,
            ),
            _ => self
                .credentials
                .active(integration)
                .map_err(|error| error.to_string())?,
        };
        let resolved = self
            .models
            .resolve(selected, &saved, connection.as_ref())
            .map_err(|error| error.to_string())?;
        let account_identity = if let Some(connection) = &connection {
            Some(
                crate::resources::model::account_identity(connection)
                    .to_utf8()
                    .unwrap_or_default(),
            )
        } else {
            resolved.info.settings.as_ref().and_then(|settings| {
                settings
                    .0
                    .get(&"apiKey".into())
                    .filter(|value| matches!(value, JsonValue::String(value) if !value.is_empty()))
                    .map(|key| {
                        crate::session::prompt_cache::sha256(&ycoding_schema::stringify_json(
                            &ObjectEncoder::new()
                                .field("namespace", "captured-auth/v1")
                                .field("providerID", &resolved.info.provider_id)
                                .field("integrationID", integration)
                                .field(
                                    "material",
                                    &ObjectEncoder::new()
                                        .field("type", "key")
                                        .field("value", key)
                                        .finish(),
                                )
                                .optional(
                                    "organization",
                                    &settings.0.get(&"organization".into()).cloned(),
                                )
                                .optional("project", &settings.0.get(&"project".into()).cloned())
                                .finish(),
                        ))
                    })
            })
        };
        Ok(Located {
            resolved,
            connection,
            account_identity,
        })
    }
    pub async fn resolve_optional(
        &self,
        session: Option<&ycoding_schema::session::Info>,
        selected: &model::Ref,
    ) -> Result<Resolved, String> {
        if let Some(state) = &self.standalone {
            let session =
                session.ok_or_else(|| "Standalone helper requires a Session".to_owned())?;
            state
                .session(&session.id)
                .map_err(|error| format!("{error:?}"))?;
            let binding = self
                .store
                .profile_binding(&session.id)
                .map_err(|error| format!("{error:?}"))?;
            let resolved = state
                .select(selected, binding.as_ref())
                .map_err(|error| format!("{error:?}"))?;
            let model = state
                .model(&resolved)
                .map_err(|error| format!("{error:?}"))?;
            return Ok(Resolved {
                model,
                info: resolved.resolved.info,
                selection: selected.clone(),
                account_identity: Some(
                    crate::resources::model::account_identity(&resolved.connection)
                        .to_utf8()
                        .map_err(|_| "Invalid profile identity".to_owned())?,
                ),
            });
        }
        let Located {
            resolved,
            connection,
            account_identity,
        } = self.locate(session, selected)?;
        if let Some(providers) = &self.auth.providers
            && let Some(model) = providers
                .language_model(&resolved.info)
                .await
                .map_err(|error| error.to_string())?
        {
            return Ok(Resolved {
                model,
                info: resolved.info,
                selection: selected.clone(),
                account_identity,
            });
        }
        let secret = match &connection {
            Some(connection) => Some(
                self.auth
                    .prepare_value(
                        &self.credentials,
                        connection.clone(),
                        chrono::Utc::now().timestamp_millis(),
                        self.claude.as_ref().map(|host| &host.accounts),
                    )
                    .await
                    .map_err(|error| format!("{error:?}"))?
                    .domain()
                    .map_err(|error| error.to_string())?,
            ),
            None => None,
        };
        let model = if let Some(providers) = &self.auth.providers {
            providers
                .selected_model(
                    &resolved.info,
                    secret.as_ref(),
                    connection.as_ref(),
                    self.claude.as_ref(),
                )
                .await
        } else {
            crate::resources::model::from_catalog_model_with_claude(
                &resolved.info,
                secret.as_ref(),
                connection.as_ref(),
                self.claude.as_ref(),
            )
        }
        .map_err(|error| error.to_string())?;
        Ok(Resolved {
            model,
            info: resolved.info,
            selection: selected.clone(),
            account_identity,
        })
    }
}

pub fn request(
    session: &ycoding_schema::session::Info,
    resolved: &Resolved,
    system: Vec<ycoding_ai::llm::TextPart>,
    messages: Vec<ycoding_ai::llm::Message>,
) -> ycoding_ai::llm::Request {
    let mut request = ycoding_ai::llm::Request::new(resolved.model.clone());
    request.system = system;
    request.messages = messages;
    let affinity = resolved.account_identity.as_ref().map_or_else(
        || session.id.as_lossless().to_utf8().unwrap_or_default(),
        |identity| {
            crate::session::prompt_cache::sha256(&ycoding_schema::stringify_json(
                &JsonValue::Array(vec![
                    ycoding_schema::DomainEncode::encode(&session.id),
                    JsonValue::String(identity.as_str().into()),
                ]),
            ))
        },
    );
    request.http.headers = std::collections::BTreeMap::from([
        ("x-session-affinity".into(), affinity.clone()),
        ("X-Session-Id".into(), affinity),
        (
            "x-ycoding-project".into(),
            session
                .project_id
                .as_lossless()
                .to_utf8()
                .unwrap_or_default(),
        ),
        (
            "x-ycoding-session".into(),
            session.id.as_lossless().to_utf8().unwrap_or_default(),
        ),
        ("x-ycoding-client".into(), "cli".into()),
    ]);
    let namespace =
        crate::session::prompt_cache::namespace(&crate::session::prompt_cache::Namespace {
            scope: None,
            project_id: session.project_id.as_lossless().clone(),
            directory: session.location.directory.as_lossless().clone(),
            workspace_id: session
                .location
                .workspace_id
                .as_ref()
                .map(|id| id.as_lossless().clone()),
            provider_id: resolved.selection.provider_id.0.clone(),
            model_id: resolved.selection.id.clone(),
            account_identity_digest: resolved.account_identity.as_deref(),
        });
    let cache = crate::session::prompt_cache::provider_options(
        &crate::session::prompt_cache::OptionsInput {
            route_id: &request.model.route.id,
            api_model_id: request.model.id.as_str().unwrap_or_default(),
            session_id: session.id.as_lossless(),
            project_id: session.project_id.as_lossless(),
            provider_id: &resolved.selection.provider_id.0,
            baseline_key: &namespace,
            endpoint_base_url: None,
            interactive: false,
            settings: &crate::session::prompt_cache::Settings::default(),
        },
    );
    request.provider_options = Some(cache.provider_options);
    if let Some(cache) = cache.cache {
        request.cache = cache;
    }
    request
}

pub struct StreamInput<'a> {
    pub generation: &'a crate::generation_activity::Service,
    pub clock: &'a std::sync::Arc<dyn crate::session::runner::Clock>,
    pub session: &'a ycoding_schema::session::Info,
    pub resolved: &'a Resolved,
    pub agent: &'a ycoding_schema::agent::Info,
    pub source: &'a str,
    pub input_id: Option<&'a ycoding_schema::session_message::Id>,
    pub request: ycoding_ai::llm::Request,
    pub cancellation: &'a crate::tools::code_mode::Cancellation,
    pub byte_limit: Option<usize>,
    pub require_stop: bool,
    pub attribution: crate::session::usage_attribution::Attribution,
}
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ReportedUsage {
    amounts: [Option<f64>; 5],
    incomplete: bool,
}

impl ReportedUsage {
    fn observe(&mut self, usage: Option<&ycoding_ai::llm::Usage>) {
        let Some(usage) = usage else {
            self.incomplete = true;
            return;
        };
        let reasoning = usage.reasoning_tokens.or_else(|| {
            (usage.output_tokens.is_some()
                && usage.output_may_include_unreported_reasoning != Some(true))
            .then_some(0.0)
        });
        self.add(Self {
            amounts: [
                usage.non_cached_input_tokens,
                usage.output_tokens.map(|_| usage.visible_output_tokens()),
                reasoning,
                usage.cache_read_input_tokens,
                usage.cache_write_input_tokens,
            ],
            incomplete: false,
        });
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.incomplete |= other.incomplete;
        for (amount, value) in self.amounts.iter_mut().zip(other.amounts) {
            if let Some(value) = value.filter(|n| {
                n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= 9_007_199_254_740_991.0
            }) {
                let sum = amount.unwrap_or_default() + value;
                if sum <= 9_007_199_254_740_991.0 {
                    *amount = Some(sum);
                    continue;
                }
            }
            self.incomplete = true;
        }
    }

    pub(crate) fn result(self) -> (Option<JsonValue>, bool) {
        let [input, output, reasoning, read, write] = self.amounts;
        let known = self.amounts.iter().any(Option::is_some).then(|| {
            ObjectEncoder::new()
                .optional("input", &input)
                .optional("output", &output)
                .optional("reasoning", &reasoning)
                .field(
                    "cache",
                    &ObjectEncoder::new()
                        .optional("read", &read)
                        .optional("write", &write)
                        .finish(),
                )
                .finish()
        });
        (
            known,
            !self.incomplete && self.amounts.iter().all(Option::is_some),
        )
    }
}

pub struct Streamed {
    pub text: LosslessString,
    pub tokens: Option<JsonValue>,
    pub(crate) reported_usage: ReportedUsage,
    pub failed: bool,
    pub finished: bool,
    pub cancelled: bool,
    pub(crate) timed_out: bool,
    pub too_large: bool,
    pub error: Option<ycoding_ai::Error>,
    pub finish_reason: Option<ycoding_ai::llm::FinishReason>,
    pub step_reason: Option<ycoding_ai::llm::FinishReason>,
    pub saw_tool_call: bool,
    pub tool_calls: Vec<ycoding_ai::llm::ToolCall>,
    pub saw_provider_error: bool,
}
pub async fn stream(
    store: &crate::session::store::Service,
    executor: &ycoding_ai::route::Executor,
    input: StreamInput<'_>,
) -> Result<Streamed, String> {
    stream_observed(
        store,
        executor,
        input,
        false,
        ycoding_ai::route::Handoff::new(false, None),
        None,
    )
    .await
}
pub async fn stream_with_tools(
    store: &crate::session::store::Service,
    executor: &ycoding_ai::route::Executor,
    input: StreamInput<'_>,
) -> Result<Streamed, String> {
    stream_observed(
        store,
        executor,
        input,
        true,
        ycoding_ai::route::Handoff::new(false, None),
        None,
    )
    .await
}
pub(crate) async fn stream_observed(
    store: &crate::session::store::Service,
    executor: &ycoding_ai::route::Executor,
    input: StreamInput<'_>,
    allow_tool_calls: bool,
    handoff: ycoding_ai::route::Handoff,
    deadline: Option<std::time::Instant>,
) -> Result<Streamed, String> {
    let request_id =
        crate::session::provider_request::new_id().map_err(|error| error.to_string())?;
    stream_observed_with_id(
        store,
        executor,
        input,
        allow_tool_calls,
        handoff,
        deadline,
        request_id,
    )
    .await
}

pub(crate) async fn stream_observed_with_id(
    store: &crate::session::store::Service,
    executor: &ycoding_ai::route::Executor,
    mut input: StreamInput<'_>,
    allow_tool_calls: bool,
    handoff: ycoding_ai::route::Handoff,
    deadline: Option<std::time::Instant>,
    request_id: ycoding_schema::provider_request::Id,
) -> Result<Streamed, String> {
    use crate::session::{compaction_gate, prompt_cache, provider_request};
    let input_tokens = compaction_gate::estimated_provider_input_tokens(&input.request);
    input
        .request
        .fit_output(input_tokens)
        .map_err(|error| error.to_string())?;
    input.request.id = Some(request_id.as_lossless().clone());
    let begin = provider_request::Begin {
        session: input.session.id.clone(),
        model: input.resolved.selection.clone(),
        route_id: input.request.model.route.id.clone(),
        connection_identity_digest: input.resolved.account_identity.clone(),
        prompt_cache_key: prompt_cache::namespace(&prompt_cache::Namespace {
            scope: None,
            project_id: input.session.project_id.as_lossless().clone(),
            directory: input.session.location.directory.as_lossless().clone(),
            workspace_id: input
                .session
                .location
                .workspace_id
                .as_ref()
                .map(|id| id.as_lossless().clone()),
            provider_id: input.resolved.selection.provider_id.0.clone(),
            model_id: input.resolved.selection.id.clone(),
            account_identity_digest: input.resolved.account_identity.as_deref(),
        }),
        system_digest: prompt_cache::system_digest(&input.request.system),
        tool_digest: prompt_cache::tool_digest(&input.request.tools),
    };
    let pending = store
        .begin_provider_request_attributed_with_id(&begin, request_id, input.attribution.clone())
        .await
        .map_err(|error| error.to_string())?;
    let settlement = input
        .metering(store)
        .start(begin, pending, Some(handoff.clone()));
    consume_inner(
        &input,
        settlement,
        executor.stream_observed(&input.request, handoff),
        allow_tool_calls,
        deadline,
    )
    .await
}

impl StreamInput<'_> {
    fn metering<'a>(&'a self, store: &'a crate::session::store::Service) -> Metering<'a> {
        Metering {
            store,
            generation: self.generation,
            clock: self.clock,
            source: self.source,
            agent: &self.agent.id,
            input_id: self.input_id,
            request: &self.request,
            costs: &self.resolved.info.cost,
        }
    }
}

pub(crate) trait Events {
    fn reported_usage(&self) -> Option<ycoding_ai::llm::Usage> {
        None
    }
    fn next(
        &mut self,
    ) -> impl std::future::Future<Output = Result<Option<ycoding_ai::llm::Event>, ycoding_ai::Error>>
    + Send;
}

impl Events for ycoding_ai::route::EventStream {
    fn reported_usage(&self) -> Option<ycoding_ai::llm::Usage> {
        ycoding_ai::route::EventStream::reported_usage(self)
    }
    async fn next(&mut self) -> Result<Option<ycoding_ai::llm::Event>, ycoding_ai::Error> {
        ycoding_ai::route::EventStream::next(self).await
    }
}

#[cfg(test)]
async fn consume<S: Events>(
    store: &crate::session::store::Service,
    input: &StreamInput<'_>,
    begin: crate::session::provider_request::Begin,
    pending: crate::session::provider_request::Pending,
    open: impl std::future::Future<Output = Result<S, ycoding_ai::Error>>,
) -> Result<Streamed, String> {
    let settlement = input.metering(store).start(begin, pending, None);
    consume_inner(input, settlement, open, false, None).await
}

async fn consume_inner<S: Events>(
    input: &StreamInput<'_>,
    mut settlement: Settlement<'_, S>,
    open: impl std::future::Future<Output = Result<S, ycoding_ai::Error>>,
    allow_tool_calls: bool,
    deadline: Option<std::time::Instant>,
) -> Result<Streamed, String> {
    use crate::session::generation_meter::Outcome;
    use ycoding_ai::llm;
    let mut result = Streamed {
        text: "".into(),
        tokens: None,
        reported_usage: ReportedUsage::default(),
        failed: false,
        finished: false,
        cancelled: false,
        timed_out: false,
        too_large: false,
        error: None,
        finish_reason: None,
        step_reason: None,
        saw_tool_call: false,
        tool_calls: Vec::new(),
        saw_provider_error: false,
    };
    let mut units = Vec::new();
    let mut bytes = 0;
    let reading = async {
        match open.await {
            Ok(stream) => settlement.opened(stream),
            Err(error) => {
                result.failed = true;
                result.error = Some(error);
                return;
            }
        }
        loop {
            match settlement.next().await {
                Ok(Some(llm::Event::TextDelta(delta))) => {
                    bytes += delta.text.to_utf8().unwrap_or_default().len();
                    if input.byte_limit.is_some_and(|limit| bytes > limit) {
                        result.too_large = true;
                        break;
                    }
                    units.extend(delta.text.code_units());
                }
                Ok(Some(llm::Event::ProviderError { .. })) => {
                    result.failed = true;
                    result.saw_provider_error = true;
                }
                Ok(Some(llm::Event::ToolCall(call))) => {
                    if allow_tool_calls {
                        result.tool_calls.push(call);
                    } else {
                        result.failed = true;
                        result.saw_tool_call = true;
                    }
                }
                Ok(Some(llm::Event::Finish(finish))) => {
                    result.finished = true;
                    result.finish_reason = Some(finish.reason);
                    let acceptable = finish.reason == llm::FinishReason::Stop
                        || (allow_tool_calls && finish.reason == llm::FinishReason::ToolCalls);
                    if (input.require_stop && !acceptable)
                        || (input.source == "title"
                            && finish.reason == llm::FinishReason::ContentFilter)
                    {
                        result.failed = true;
                    }
                }
                Ok(Some(llm::Event::StepFinish { finish, .. })) => {
                    result.step_reason = Some(finish.reason);
                    if input.source == "title" && finish.reason == llm::FinishReason::ContentFilter
                    {
                        result.failed = true;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(error) => {
                    result.failed = true;
                    result.error = Some(error);
                    break;
                }
            }
        }
    };
    let expired = async {
        match deadline {
            Some(at) if at <= std::time::Instant::now() => (),
            Some(at) => crate::exec::sleep_until(at).await,
            None => std::future::pending().await,
        }
    };
    futures_util::select_biased! {
        _ = input.cancellation.cancelled().fuse() => result.cancelled = true,
        _ = expired.fuse() => result.timed_out = true,
        _ = reading.fuse() => {},
    }
    result.text = LosslessString::from_utf16(units);
    let outcome = if result.cancelled {
        Outcome::Cancelled
    } else if result.timed_out || result.failed || !result.finished || result.too_large {
        Outcome::Failed
    } else {
        Outcome::Completed
    };
    (result.tokens, result.reported_usage) = settlement.finish(outcome).await?;
    Ok(result)
}

pub(crate) struct Metering<'a> {
    pub store: &'a crate::session::store::Service,
    pub generation: &'a crate::generation_activity::Service,
    pub clock: &'a std::sync::Arc<dyn crate::session::runner::Clock>,
    pub source: &'a str,
    pub agent: &'a ycoding_schema::agent::Id,
    pub input_id: Option<&'a ycoding_schema::session_message::Id>,
    pub request: &'a ycoding_ai::llm::Request,
    pub costs: &'a [model::Cost],
}

pub(crate) struct Settlement<'a, S: Events> {
    input: Metering<'a>,
    begin: crate::session::provider_request::Begin,
    active: Option<(
        crate::session::provider_request::Pending,
        crate::session::generation_meter::Meter,
    )>,
    handoff: Option<ycoding_ai::route::Handoff>,
    response: Option<S>,
    totals: crate::session::usage::AttemptUsage,
    reported_usage: ReportedUsage,
    has_finish: bool,
    has_usage: bool,
}

impl<'a> Metering<'a> {
    pub(crate) fn start<S: Events>(
        self,
        begin: crate::session::provider_request::Begin,
        pending: crate::session::provider_request::Pending,
        handoff: Option<ycoding_ai::route::Handoff>,
    ) -> Settlement<'a, S> {
        let clock = self.clock.clone();
        let mut meter = self.generation.start(
            begin.session.clone(),
            pending.id.clone(),
            1,
            begin.model.clone(),
            std::sync::Arc::new(move || clock.nanos()),
        );
        meter.waiting(self.clock.nanos());
        Settlement {
            input: self,
            begin,
            active: Some((pending, meter)),
            handoff,
            response: None,
            totals: Default::default(),
            reported_usage: Default::default(),
            has_finish: false,
            has_usage: false,
        }
    }
}

impl<S: Events> Settlement<'_, S> {
    pub(crate) fn opened(&mut self, response: S) {
        self.response = Some(response);
    }

    pub(crate) async fn next(
        &mut self,
    ) -> Result<Option<ycoding_ai::llm::Event>, ycoding_ai::Error> {
        use ycoding_ai::llm::Event;
        let response = self.response.as_mut().expect("helper stream is open");
        let next = response.next().await?;
        if let Some(event) = &next {
            let (_, meter) = self
                .active
                .as_mut()
                .expect("helper is active while reading");
            meter.observe(event, self.input.clock.nanos());
            let finish = match event {
                Event::StepFinish { finish, .. } => Some(finish),
                Event::Finish(finish) if !self.has_finish => Some(finish),
                _ => None,
            };
            if let Some(finish) = finish {
                self.has_finish = true;
                self.has_usage |= finish.usage.is_some();
                self.reported_usage.observe(finish.usage.as_ref());
                self.totals.observe(
                    finish,
                    self.input.costs,
                    self.input.request,
                    self.input.clock.now(),
                );
            }
        }
        Ok(next)
    }

    pub(crate) async fn finish(
        mut self,
        outcome: crate::session::generation_meter::Outcome,
    ) -> Result<(Option<JsonValue>, ReportedUsage), String> {
        self.submit(outcome)?
            .await
            .map_err(|error| error.to_string())?;
        Ok((
            self.has_usage.then(|| self.totals.tokens()),
            self.reported_usage,
        ))
    }

    fn submit(
        &mut self,
        outcome: crate::session::generation_meter::Outcome,
    ) -> Result<ycoding_store::Receipt<()>, String> {
        use crate::session::{projector, provider_request, usage::AttemptUsage};
        use ycoding_schema::DomainEncode;
        use ycoding_store::{KeyPart, resources::ConsentTable, session::NewEvent, tuple_key};
        let (pending, mut meter) = self
            .active
            .take()
            .expect("helper settlement is submitted once");
        meter.settle(outcome, self.input.clock.nanos());
        let attempts = self.handoff.as_ref().map_or(1, |trace| trace.state().sends);
        if let Some(stream) = self.response.take()
            && !self.has_finish
            && let Some(report) = stream.reported_usage()
        {
            self.has_usage = true;
            self.reported_usage.observe(Some(&report));
            self.totals =
                AttemptUsage::reported(&report, self.input.costs, &self.begin.route_id, None);
        }
        if !self.has_usage || attempts > 1 {
            self.totals = self.totals.add(AttemptUsage::missing());
            self.reported_usage.observe(None);
        }
        let (pending, kind) = match &self.handoff {
            Some(_) => (
                pending.with_usage(self.totals),
                "session.provider.request.recorded.3",
            ),
            None => (pending, "session.provider.request.recorded.2"),
        };
        let request_id = pending.id.as_lossless().to_utf8().unwrap_or_default();
        let source = self.input.source;
        let now = self.input.clock.now();
        let tokens = self.totals.tokens();
        let session = &self.begin.session;
        let events = (|| {
            let mut events = Vec::with_capacity(2);
            if (self.has_usage && matches!(source, "decision" | "title" | "goal"))
                || (self.has_finish && matches!(source, "title" | "goal"))
            {
                events.push(NewEvent {
                    id: projector::random_event_id()?.into_lossless(),
                    aggregate_id: session.as_lossless().clone(),
                    type_: "session.usage.recorded.1".into(),
                    created: now,
                    data: ObjectEncoder::new()
                        .field("sessionID", session)
                        .field("source", source)
                        .field("cost", &self.totals.known_cost.unwrap_or_default())
                        .field("tokens", &tokens)
                        .finish(),
                });
            }
            let cache = source != "title" && (source == "decision" || self.has_finish || self.has_usage);
            let fields = provider_request::recorded_fields(
                &self.begin,
                &pending,
                &provider_request::Completion {
                    outcome,
                    source,
                    agent: self.input.agent,
                    invalidation: if !self.totals.read_reported {
                        "provider-not-reported"
                    } else if self.totals.counts[3] > 0.0 {
                        "stable-hit"
                    } else {
                        pending.default_invalidation
                    },
                    continuation: "full",
                    attempts,
                    cache_read_reported: cache.then_some(self.totals.read_reported),
                    cache_write_reported: cache.then_some(self.totals.write_reported),
                    timing: None,
                    usage_reported: self.totals.usage_reported,
                    cost: self.totals.cost,
                    tokens: &tokens,
                    time: now,
                },
            )?;
            let JsonValue::Object(mut fields) = fields else { unreachable!() };
            fields.insert("sessionID".into(), session.encode());
            if let Some(id) = self.input.input_id {
                fields.insert("inputID".into(), id.encode());
            }
            let request = NewEvent {
                id: projector::random_event_id()?.into_lossless(),
                aggregate_id: session.as_lossless().clone(),
                type_: kind.into(),
                created: now,
                data: JsonValue::Object(fields),
            };
            Ok::<_, ycoding_store::Error>((events, request))
        })()
        .map_err(|error| {
            tracing::error!(request_id = %request_id, category = "encoding", "Helper settlement failed");
            error.to_string()
        })?;
        let observed_id = request_id.clone();
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        self.input.store.client.submit_owned(
            move |tx| {
                let (usage, mut request) = events;
                let consent = tx.get::<ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))?.is_some_and(|row| row.enabled == 1);
                if let Some(timing) = meter.recorded_timing(consent)
                    && let JsonValue::Object(fields) = &mut request.data
                {
                    fields.insert("timing".into(), timing);
                }
                for event in usage {
                    projector::append(tx, &event)?;
                }
                projector::append(tx, &request)?;
                Ok(())
            },
            move |result| {
                if let Err(error) = result {
                    tracing::dispatcher::with_default(&dispatch, || {
                        tracing::error!(request_id = %observed_id, category = settlement_error(error), "Helper settlement failed");
                    });
                }
                drop(pending);
            },
        ).map_err(|error| {
            tracing::error!(request_id = %request_id, category = settlement_error(&error), "Helper settlement admission failed");
            error.to_string()
        })
    }
}

impl<S: Events> Drop for Settlement<'_, S> {
    fn drop(&mut self) {
        if self.active.is_some() {
            drop(self.submit(crate::session::generation_meter::Outcome::Cancelled));
        }
    }
}

fn settlement_error(error: &ycoding_store::Error) -> &'static str {
    use ycoding_store::Error;
    match error {
        Error::QueueFull => "queue_full",
        Error::Closed => "closed",
        Error::WriterFenced => "writer_fenced",
        Error::WriterPanicked => "writer_panicked",
        Error::CommitUncertain(_) => "commit_uncertain",
        Error::RollbackFailed(_) => "rollback_failed",
        Error::Io(_) | Error::Storage(_) => "storage",
        Error::Reentrant => "reentrant",
        Error::SnapshotLimit => "snapshot_limit",
        Error::StorageBudgetExceeded => "storage_budget_exceeded",
        Error::DiskFull => "disk_full",
        Error::InvalidConfiguration(_)
        | Error::Incompatible(_)
        | Error::UnregisteredTable(_)
        | Error::UnregisteredIndex
        | Error::UniqueViolation { .. }
        | Error::TransactionAborted
        | Error::Rejected(_)
        | Error::Domain { .. }
        | Error::Record(_) => "transaction_rejected",
    }
}

#[cfg(test)]
#[path = "helper_deadline_test.rs"]
mod deadline_tests;

#[cfg(test)]
pub(crate) mod telemetry_helpers {
    use super::*;
    use crate::{
        resources::{agent, catalog::Catalog, credential, decision, domain_state::DomainState},
        session::{
            pending, projector, provider_request,
            recall::replay::telemetry_exposure::Workspace,
            runner::{Clock, WallClock},
            usage_activity,
            usage_attribution::Attribution,
        },
        tools::code_mode::Cancellation,
    };
    use std::{ops::Bound, sync::Arc};
    use ycoding_ai::{llm, route::Executor};
    use ycoding_schema::{
        parse_json, session_delivery::Delivery, session_message, session_pending,
    };
    use ycoding_store::{IndexOrder, resources, session::EventTable};

    pub(crate) fn models(workspace: &Workspace) -> Models {
        let mut catalog = Catalog::new(Vec::new());
        catalog
            .configure(&[parse_json(
                r#"{"model":{"providerID":"openai","model":"gpt-6.3-astra"},"providers":{"openai":{"package":"@ycoding-ai/ai/providers/openai","settings":{"baseURL":"http://127.0.0.1:0","apiKey":""},"models":{"gpt-6.3-astra":{}}}}}"#,
            )
            .unwrap()])
            .unwrap();
        Models {
            standalone: None,
            models: Arc::new(crate::resources::model::Resolver::new(catalog)),
            credentials: credential::Service::new(workspace.store.client.clone()),
            auth: crate::resources::auth::Preparation {
                providers: Some(
                    crate::resources::model::ProviderContext::new(
                        Default::default(),
                        env!("CARGO_PKG_VERSION"),
                    )
                    .unwrap(),
                ),
                ..Default::default()
            },
            claude: None,
            store: workspace.store.clone(),
            settings: Settings::default(),
        }
    }

    pub(crate) fn agents(workspace: &Workspace) -> DomainState<agent::Service> {
        DomainState::new(agent::Service::new(
            agent::builtin::catalog(workspace.configuration.roots(), workspace.session.scope)
                .unwrap(),
        ))
    }

    pub(crate) async fn resolved(workspace: &Workspace, models: &Models) -> Resolved {
        let selection = models.models.catalog().default_selection(&[]).unwrap();
        let resolved = models
            .resolve(&workspace.session, &selection)
            .await
            .unwrap();
        assert_eq!(resolved.model.route.endpoint.base_url, "http://127.0.0.1:0");
        resolved
    }

    pub(crate) fn assert_receipts(workspace: &Workspace, expected: &[(&str, &str, i64)]) {
        let snapshot = workspace.store.client.snapshot().unwrap();
        let session = &workspace.session.id;
        let rows = resources::requests(
            &snapshot,
            session.as_lossless(),
            IndexOrder::Ascending,
            None,
            expected.len() + 1,
        )
        .unwrap();
        assert_eq!(rows.len(), expected.len());
        let summary = provider_request::summary_in(&snapshot, session).unwrap();
        assert_eq!(summary.logical.get(), expected.len() as i64);
        assert_eq!(summary.helpers, summary.logical);
        assert_eq!(
            summary.physical.get(),
            expected.iter().map(|row| row.2).sum::<i64>()
        );
        assert!(summary.cost.is_none());
        let events = snapshot
            .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, 64)
            .unwrap();
        assert!(
            !events
                .iter()
                .any(|event| event.type_.as_str() == Some("session.usage.recorded.1"))
        );
        let mut receipts = events
            .iter()
            .filter(|event| {
                event
                    .type_
                    .as_str()
                    .unwrap()
                    .starts_with("session.provider.request.recorded.")
            })
            .collect::<Vec<_>>();
        assert_eq!(receipts.len(), rows.len());
        receipts.sort_by_key(|event| event.seq);
        for ((entry, event), &(source, outcome, attempts)) in
            rows.iter().zip(receipts).zip(expected)
        {
            let row = &entry.record;
            assert_eq!(row.source.as_str(), Some(source));
            assert_eq!(
                row.outcome.as_ref().and_then(LosslessString::as_str),
                Some(outcome)
            );
            assert_eq!(
                (row.attempts, row.usage_reported, row.cost),
                (attempts, Some(0), None)
            );
            assert!(row.assistant_message_id.is_none());
            let analytics = snapshot
                .get::<resources::UsageAnalyticsRequestTable>(&crate::session::key(&row.id))
                .unwrap()
                .unwrap();
            assert_eq!(
                (analytics.attempts, analytics.usage_reported, analytics.cost),
                (attempts, Some(0), None)
            );
            assert_eq!(analytics.source, row.source);
            assert_eq!(analytics.outcome, row.outcome);
            assert_eq!(
                event.type_.as_str(),
                Some("session.provider.request.recorded.3")
            );
            let fields = projector::decode(event).unwrap().0.data.0;
            assert_eq!(
                fields.get(&"id".into()),
                Some(&JsonValue::String(row.id.clone()))
            );
            assert_eq!(
                fields.get(&"measurementVersion".into()),
                Some(&JsonValue::Number(2.0))
            );
            for field in ["reportedAttempts", "pricedAttempts"] {
                assert_eq!(fields.get(&field.into()), Some(&JsonValue::Number(0.0)));
            }
            assert_eq!(
                fields.get(&"exposures".into()),
                Some(&JsonValue::Array(vec![]))
            );
            for field in ["knownCost", "cost", "timing"] {
                assert!(fields.get(&field.into()).is_none());
            }
        }
        assert!(
            usage_activity::snapshot(&workspace.store.client)
                .requests
                .is_empty()
        );
    }

    #[compio::test]
    async fn rejected_and_cancelled_before_transport_are_not_physical_attempts() {
        let workspace = Workspace::new().await;
        let resolved = resolved(&workspace, &models(&workspace)).await;
        let agents = agents(&workspace).snapshot();
        let agent = agents.get(&"decision".into()).unwrap();
        let clock: Arc<dyn Clock> = Arc::new(WallClock);
        let generation = crate::generation_activity::Service::new(clock.now(), clock.nanos());
        let executor = Executor::default_http();
        for cancel in [false, true] {
            let cancellation = Cancellation::default();
            let mut request = request(
                &workspace.session,
                &resolved,
                agent.system.iter().cloned().map(Into::into).collect(),
                vec![llm::Message::user(workspace.session.title.clone())],
            );
            if cancel {
                cancellation.cancel();
            } else {
                request.http.body = Some(parse_json(r#"{"input":[]}"#).unwrap());
            }
            let result = stream(
                &workspace.store,
                &executor,
                StreamInput {
                    generation: &generation,
                    clock: &clock,
                    session: &workspace.session,
                    resolved: &resolved,
                    agent,
                    source: "decision",
                    input_id: None,
                    request,
                    cancellation: &cancellation,
                    byte_limit: Some(decision::judgment::BYTE_LIMIT),
                    require_stop: true,
                    attribution: Attribution::Unset,
                },
            )
            .await
            .unwrap();
            assert_eq!(result.cancelled, cancel);
            assert_eq!(result.failed, !cancel);
            if !cancel {
                assert!(result.error.unwrap().message.contains("protocol-owned"));
            }
            assert_eq!(result.reported_usage.result(), (None, false));
            assert!(result.tokens.is_none());
            assert_eq!(generation.active(), 0);
        }
        assert_receipts(
            &workspace,
            &[("decision", "failed", 0), ("decision", "cancelled", 0)],
        );
    }

    #[compio::test]
    async fn decision_transport_failure_and_retry_keep_one_owner_and_two_receipts() {
        let workspace = Workspace::new().await;
        let models = models(&workspace);
        let resolved = resolved(&workspace, &models).await;
        let clock = Arc::new(WallClock);
        let service = decision::Service {
            generation: crate::generation_activity::Service::new(clock.now(), clock.nanos()),
            clock,
            store: workspace.store.clone(),
            agents: agents(&workspace),
            models: Arc::new(models),
            executor: Arc::new(Executor::default_http()),
            flights: Default::default(),
            feedback: Default::default(),
        };
        let session = &workspace.session.id;
        let event_id = projector::random_event_id().unwrap();
        let input_id = session_message::Id::from_event(&event_id);
        service
            .store
            .admit(pending::Request {
                id: input_id.clone(),
                session_id: session.clone(),
                input: session_pending::Message::User(session_pending::UserMessage {
                    data: session_pending::UserData {
                        text: workspace.session.title.clone(),
                        files: None,
                        agents: None,
                        metadata: None,
                    },
                    delivery: Delivery::Steer,
                }),
                event_id,
                created: service.clock.now(),
            })
            .await
            .unwrap();
        assert_eq!(
            service
                .store
                .promote_input(session, input_id.as_lossless(), service.clock.now())
                .await
                .unwrap(),
            pending::Promotion::Promoted
        );
        let input = parse_json(r#"{"provider":"agent","request":{"state":{},"questions":[{"name":"package","type":"predicate","instructions":"Does the first manifest line declare a package?"}]}}"#).unwrap();
        let result = service
            .evaluate(
                &input,
                decision::Invocation {
                    session_id: session,
                    input_id: Some(&input_id),
                    cancellation: &Cancellation::default(),
                    attribution: Attribution::Unset,
                    invocation_key: None,
                },
            )
            .await;
        assert!(matches!(result, Err(decision::Error::ProviderFailed)));
        assert_eq!(service.generation.active(), 0);
        let snapshot = workspace.store.client.snapshot().unwrap();
        let rows = resources::requests(
            &snapshot,
            session.as_lossless(),
            IndexOrder::Ascending,
            None,
            3,
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        let first = &rows[0].record;
        let retry = &rows[1].record;
        assert_ne!(retry.id, first.id);
        assert!(retry.request > first.request);
        assert_eq!(retry.prompt_cache_key, first.prompt_cache_key);
        assert_eq!(retry.system_digest, first.system_digest);
        assert_eq!(retry.tool_digest, first.tool_digest);
        for row in [first, retry] {
            assert_eq!(row.model.domain().unwrap(), resolved.selection);
            assert_eq!(row.agent.as_str(), Some("decision"));
            assert_eq!(row.input_id.as_ref(), Some(input_id.as_lossless()));
            let anchor = row.usage_anchor.as_ref().unwrap().domain().unwrap();
            assert_eq!(&anchor.session_id, session);
            assert_eq!(anchor.input_id, input_id);
        }
        drop(snapshot);
        assert_receipts(
            &workspace,
            &[("decision", "failed", 1), ("decision", "failed", 1)],
        );
    }

    #[test]
    fn absent_reports_cannot_make_an_unpriced_retry_complete() {
        let mut usage = ReportedUsage::default();
        usage.observe(None);
        usage.add(ReportedUsage::default());
        assert_eq!(usage.result(), (None, false));
        let missing = crate::session::usage::AttemptUsage::missing();
        let totals = missing.add(missing);
        assert!(!totals.usage_reported && !totals.read_reported && !totals.write_reported);
        assert_eq!((totals.reported_attempts, totals.priced_attempts), (0, 0));
        assert_eq!((totals.cost, totals.known_cost), (None, None));
    }
}

pub async fn publish(
    store: &crate::session::store::Service,
    session: &ycoding_schema::session::Id,
    name: &str,
    data: JsonValue,
    now: i64,
) -> Result<(), String> {
    store
        .publish(ycoding_store::session::NewEvent {
            id: crate::session::projector::random_event_id()
                .map_err(|error| error.to_string())?
                .as_lossless()
                .clone(),
            aggregate_id: session.as_lossless().clone(),
            created: now,
            type_: name.into(),
            data,
        })
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}
