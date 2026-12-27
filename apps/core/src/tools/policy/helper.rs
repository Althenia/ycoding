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
    stream_inner(store, executor, input, false).await
}
pub async fn stream_with_tools(
    store: &crate::session::store::Service,
    executor: &ycoding_ai::route::Executor,
    input: StreamInput<'_>,
) -> Result<Streamed, String> {
    stream_inner(store, executor, input, true).await
}
async fn stream_inner(
    store: &crate::session::store::Service,
    executor: &ycoding_ai::route::Executor,
    mut input: StreamInput<'_>,
    allow_tool_calls: bool,
) -> Result<Streamed, String> {
    use crate::session::{compaction_gate, prompt_cache, provider_request};
    let input_tokens = compaction_gate::estimated_provider_input_tokens(&input.request);
    input
        .request
        .fit_output(input_tokens)
        .map_err(|error| error.to_string())?;
    let request_id = provider_request::new_id().map_err(|error| error.to_string())?;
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
    consume_inner(
        store,
        &input,
        begin,
        pending,
        executor.stream(&input.request),
        allow_tool_calls,
    )
    .await
}

trait Events {
    fn next(
        &mut self,
    ) -> impl std::future::Future<Output = Result<Option<ycoding_ai::llm::Event>, ycoding_ai::Error>>
    + Send;
}

impl Events for ycoding_ai::route::EventStream {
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
    consume_inner(store, input, begin, pending, open, false).await
}

async fn consume_inner<S: Events>(
    store: &crate::session::store::Service,
    input: &StreamInput<'_>,
    begin: crate::session::provider_request::Begin,
    pending: crate::session::provider_request::Pending,
    open: impl std::future::Future<Output = Result<S, ycoding_ai::Error>>,
    allow_tool_calls: bool,
) -> Result<Streamed, String> {
    use crate::session::{cache_diagnostics, usage};
    use ycoding_ai::llm;
    let clock = std::sync::Arc::clone(input.clock);
    let mut meter = input.generation.start(
        input.session.id.clone(),
        pending.id.clone(),
        1,
        input.resolved.selection.clone(),
        std::sync::Arc::new(move || clock.nanos()),
    );
    meter.waiting(input.clock.nanos());
    let mut settlement = Settlement {
        store,
        input,
        begin,
        pending: Some(pending),
        tokens: None,
        totals: [0.0; 5],
        cost: None,
        meter,
        outcome: crate::session::generation_meter::Outcome::Cancelled,
        cache_read_reported: false,
        cache_write_reported: false,
        usage_reported: None,
    };
    let mut result = Streamed {
        text: "".into(),
        tokens: None,
        reported_usage: ReportedUsage::default(),
        failed: false,
        finished: false,
        cancelled: false,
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
    let opened = futures_util::select_biased! { _ = input.cancellation.cancelled().fuse() => { result.cancelled = true; None }, opened = open.fuse() => Some(opened) };
    match opened {
        None => {}
        Some(Err(error)) => {
            result.failed = true;
            result.error = Some(error);
        }
        Some(Ok(mut response)) => loop {
            let next = futures_util::select_biased! { _ = input.cancellation.cancelled().fuse() => { result.cancelled = true; break; }, next = response.next().fuse() => next };
            if let Ok(Some(event)) = &next {
                settlement.meter.observe(event, input.clock.nanos());
            }
            match next {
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
                    result.reported_usage.observe(finish.usage.as_ref());
                    let reported = usage::reported(finish.usage.as_ref());
                    settlement.usage_reported =
                        Some(settlement.usage_reported.unwrap_or(true) && reported);
                    if finish.usage.is_some() || input.source == "title" {
                        let reported = finish.usage.as_ref();
                        let normalized = usage::tokens(reported);
                        let decoded = ycoding_schema::token_usage::Info::decode(&normalized)
                            .map_err(|error| {
                                settlement.outcome =
                                    crate::session::generation_meter::Outcome::Failed;
                                error.to_string()
                            })?;
                        for (total, value) in settlement.totals.iter_mut().zip([
                            decoded.input.get(),
                            decoded.output.get(),
                            decoded.reasoning.get(),
                            decoded.cache.read.get(),
                            decoded.cache.write.get(),
                        ]) {
                            *total += value;
                        }
                        settlement.tokens = Some(
                            ObjectEncoder::new()
                                .field("input", &settlement.totals[0])
                                .field("output", &settlement.totals[1])
                                .field("reasoning", &settlement.totals[2])
                                .field(
                                    "cache",
                                    &ObjectEncoder::new()
                                        .field("read", &settlement.totals[3])
                                        .field("write", &settlement.totals[4])
                                        .finish(),
                                )
                                .finish(),
                        );
                        if let Some(report) = reported
                            && let Some(priced) = usage::estimated_cost_from_llm(
                                &usage::served_costs(
                                    &input.resolved.info.cost,
                                    &input.request,
                                    Some(&finish),
                                    chrono::Utc::now().timestamp_millis(),
                                ),
                                report,
                                &normalized,
                                &input.request.model.route.id,
                                None,
                            )
                        {
                            settlement.cost = Some(settlement.cost.unwrap_or(0.0) + priced);
                        }
                        let explicit = cache_diagnostics::reported(
                            &input.request.model.route.id,
                            input
                                .resolved
                                .selection
                                .provider_id
                                .0
                                .as_str()
                                .unwrap_or_default(),
                            reported,
                        );
                        settlement.cache_read_reported |= explicit.read;
                        settlement.cache_write_reported |= explicit.write;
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
        },
    }
    result.text = LosslessString::from_utf16(units);
    result.tokens = settlement.tokens.clone();
    settlement.outcome = if result.cancelled {
        crate::session::generation_meter::Outcome::Cancelled
    } else if result.failed || !result.finished || result.too_large {
        crate::session::generation_meter::Outcome::Failed
    } else {
        crate::session::generation_meter::Outcome::Completed
    };
    settlement
        .submit()?
        .await
        .map_err(|error| error.to_string())?;
    Ok(result)
}

struct Settlement<'a> {
    store: &'a crate::session::store::Service,
    input: &'a StreamInput<'a>,
    begin: crate::session::provider_request::Begin,
    pending: Option<crate::session::provider_request::Pending>,
    tokens: Option<JsonValue>,
    totals: [f64; 5],
    cost: Option<f64>,
    meter: crate::session::generation_meter::Meter,
    outcome: crate::session::generation_meter::Outcome,
    cache_read_reported: bool,
    cache_write_reported: bool,
    usage_reported: Option<bool>,
}

impl Settlement<'_> {
    fn submit(&mut self) -> Result<ycoding_store::Receipt<()>, String> {
        use crate::session::{projector, provider_request, usage};
        self.meter.settle(self.outcome, self.input.clock.nanos());
        let pending = self
            .pending
            .take()
            .expect("helper settlement is submitted once");
        let request_id = pending.id.as_lossless().to_utf8().unwrap_or_default();
        let usage_reported = self.usage_reported.unwrap_or(false);
        let cost = self.cost.filter(|_| usage_reported);
        let events = (|| {
            let now = chrono::Utc::now().timestamp_millis();
            let mut events = Vec::with_capacity(2);
            if let Some(tokens) = &self.tokens {
                events.push(ycoding_store::session::NewEvent {
                    id: projector::random_event_id()?.as_lossless().clone(),
                    aggregate_id: self.input.session.id.as_lossless().clone(),
                    type_: "session.usage.recorded.1".into(),
                    created: now,
                    data: ObjectEncoder::new()
                        .field("sessionID", &self.input.session.id)
                        .field("source", self.input.source)
                        .field("cost", &cost.unwrap_or(0.0))
                        .field("tokens", tokens)
                        .finish(),
                });
            }
            let tokens = self.tokens.clone().unwrap_or_else(|| usage::tokens(None));
            let fields = provider_request::recorded_fields(
                &self.begin,
                &pending,
                &provider_request::Completion {
                    outcome: self.outcome,
                    source: self.input.source,
                    agent: &self.input.agent.id,
                    invalidation: if self.totals[3] > 0.0 {
                        "stable-hit"
                    } else {
                        pending.default_invalidation
                    },
                    continuation: "full",
                    attempts: 1,
                    cache_read_reported: (self.input.source != "title")
                        .then_some(self.cache_read_reported),
                    cache_write_reported: (self.input.source != "title")
                        .then_some(self.cache_write_reported),
                    timing: self
                        .meter
                        .recorded_timing(self.store.telemetry_enabled()?),
                    usage_reported,
                    cost,
                    tokens: &tokens,
                    time: now,
                },
            )?;
            let JsonValue::Object(mut fields) = fields else {
                unreachable!()
            };
            fields.insert(
                "sessionID".into(),
                ycoding_schema::DomainEncode::encode(&self.input.session.id),
            );
            if let Some(id) = self.input.input_id {
                fields.insert("inputID".into(), ycoding_schema::DomainEncode::encode(id));
            }
            events.push(ycoding_store::session::NewEvent {
                id: projector::random_event_id()?.as_lossless().clone(),
                aggregate_id: self.input.session.id.as_lossless().clone(),
                type_: "session.provider.request.recorded.2".into(),
                created: now,
                data: JsonValue::Object(fields),
            });
            Ok::<_, ycoding_store::Error>(events)
        })()
        .map_err(|error| {
            tracing::error!(request_id = %request_id, category = "encoding", "Helper settlement failed");
            error.to_string()
        })?;
        let observed_id = request_id.clone();
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        self.store
            .client
            .submit_owned(
                move |tx| {
                    for event in events {
                        projector::append(tx, &event)?;
                    }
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
            )
            .map_err(|error| {
                tracing::error!(request_id = %request_id, category = settlement_error(&error), "Helper settlement admission failed");
                error.to_string()
            })
    }
}

impl Drop for Settlement<'_> {
    fn drop(&mut self) {
        if self.pending.is_some() {
            drop(self.submit());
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
