use crate::{
    Boxed,
    voice_media::{
        VoiceCommand, VoiceContext, VoiceDuplex, VoiceError, VoiceEvent, VoiceHandler,
        VoicePersona, VoiceProvider, VoiceStart, VoiceStatus,
    },
};
use futures_util::FutureExt;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
};
use ycoding_core::{
    exec,
    platform::interaction::{Value, planner::SpeechOutput},
    resources::{
        catalog::Catalog,
        config::{Configuration, VoiceCloudProvider, VoiceRouteSettings, VoiceSettings},
        credential::{Info, Service as Credentials},
        model::account_identity,
    },
    session::{
        prompt_cache::{canonical_json, sha256},
        store::Service,
        voice::{Binding, Error, Focus, Receipt},
    },
    voice_usage,
    ycoding_ai::{
        auth::Credential,
        voice::{
            self as live, VoiceCommand as Command, VoiceEvent as Event, VoiceToolCall,
            VoiceToolOutcome as Outcome, VoiceToolProposal as Proposal,
            VoiceToolRejection as Rejection, VoiceToolResult,
        },
    },
    ycoding_schema::{
        credential, provider, session,
        voice::{Playback, preview_sample},
    },
};
use ycoding_protocol::v5;

#[cfg(test)]
mod tests;

const PREVIEW_INSTRUCTIONS: &str = "Read the user's text aloud exactly once, word for word, in its language. Add nothing, answer nothing and ask nothing.";
const PREVIEW_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
const LIVE_CHECK: std::time::Duration = std::time::Duration::from_millis(100);

fn style(persona: VoicePersona) -> &'static str {
    match persona {
        VoicePersona::Direct => "Speaking style: Direct. Give the next step in one sentence.",
        VoicePersona::Guide => {
            "Speaking style: Guide. Name the control involved and explain its effect."
        }
        VoicePersona::Coach => {
            "Speaking style: Coach. Suggest one small experiment and how to check its result."
        }
    }
}

fn language(locale: &str) -> &'static str {
    match locale {
        "th-TH" => "RESPOND IN THAI. YOU MUST RESPOND UNMISTAKABLY IN THAI.",
        _ => "Respond in English.",
    }
}

fn instructions(persona: VoicePersona, locale: &str) -> String {
    let mut text = String::from(INSTRUCTIONS);
    text.push(' ');
    text.push_str(style(persona));
    text.push_str(" The style never changes facts, uncertainty, warnings, consent, permissions or the work you propose.");
    text.push(' ');
    text.push_str(language(locale));
    text
}

const INSTRUCTIONS: &str = "Discuss the user's request conversationally. Only propose work explicitly requested in the current utterance. A proposal is never approval, consent, a review answer or permission to change settings. Use submit for new work. For an explicit correction to the running chat turn, use steer with work_id 'current', even if the user started it by typing. For a specific earlier voice request use its returned work_id. If steering fails, explain that the target is unavailable. Never turn a failed correction into new work. Casual conversation stays in voice. You can continue talking during work. Check status for that work_id before reporting results. Accepted means admitted, not completed. Cancel only an explicitly named pending item or active voice turn on request. Never infer a cancellation from an interruption. Do not ask for credentials.";

pub(crate) struct Coordinator {
    owners: Arc<Mutex<HashSet<session::Id>>>,
    #[cfg(test)]
    peer: Option<std::net::SocketAddr>,
    #[cfg(test)]
    live_status: Option<std::path::PathBuf>,
}

enum LiveStatus {
    Authority(Arc<ycoding_core::platform::interaction::Authority>),
    #[cfg(test)]
    File(std::path::PathBuf),
}

impl LiveStatus {
    fn read(&self, session: &str) -> Value {
        match self {
            Self::Authority(authority) => authority.status(session),
            #[cfg(test)]
            Self::File(path) => std::fs::read_to_string(path)
                .ok()
                .and_then(|text| text.parse().ok())
                .unwrap_or(Value::Null),
        }
    }
}

struct Lease(Arc<Mutex<HashSet<session::Id>>>, session::Id);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.1);
    }
}

fn permitted(catalog: &Catalog, vendor: &str) -> bool {
    catalog.provider_permitted(&provider::Id(vendor.into())) && !catalog.builtin_disabled(vendor)
}

fn profile_info(credentials: &Credentials, vendor: &str, label: &str) -> Result<Info, VoiceError> {
    let mut matching = credentials
        .list(&vendor.into())
        .map_err(|_| VoiceError::Unavailable)?
        .into_iter()
        .filter(|row| row.label().as_str() == Some(label));
    match (matching.next(), matching.next()) {
        (Some(info), None) => Ok(info),
        _ => Err(VoiceError::ProfileRequired),
    }
}

fn voice_key(info: &Info) -> Result<String, VoiceError> {
    match info
        .secret()
        .domain()
        .map_err(|_| VoiceError::Unavailable)?
    {
        credential::Value::Key(value) => value
            .key
            .as_str()
            .filter(|key| !key.trim().is_empty())
            .map(str::to_owned)
            .ok_or(VoiceError::ProfileRequired),
        credential::Value::OAuth(_) => Err(VoiceError::ProfileRequired),
    }
}

fn configured_route(settings: &VoiceSettings, provider: VoiceCloudProvider) -> &VoiceRouteSettings {
    match provider {
        VoiceCloudProvider::OpenAi => &settings.openai,
        VoiceCloudProvider::Google => &settings.google,
    }
}

fn safe_display(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 128
        && !value.contains("sk-")
        && !value.contains("AIza")
        && !value.starts_with("credential_")
        && !value.starts_with("cred_")
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
}

struct RouteChoice {
    choice: v5::VoiceRouteChoice,
    key: Credential,
}

fn configured_choices(
    global: &Configuration,
    location: &Configuration,
    catalog: &Catalog,
    credentials: &Credentials,
    requested: Option<&str>,
) -> Result<Vec<RouteChoice>, VoiceError> {
    let current = global.snapshot().map_err(|_| VoiceError::Denied)?;
    if [&current, location].iter().any(|config| {
        config.diagnostics.iter().any(|diagnostic| {
            diagnostic.reason.0.as_str() == Some("invalid-json")
                || diagnostic
                    .json_path
                    .as_ref()
                    .and_then(|path| path.as_str())
                    .is_some_and(|path| {
                        path == "$.voice"
                            || path.starts_with("$.voice.")
                            || path.starts_with("$.experimental.policies")
                    })
        })
    }) {
        return Err(VoiceError::Denied);
    }
    if current
        .live_control_checked()
        .is_none_or(|settings| settings.local_only)
    {
        return Err(VoiceError::Denied);
    }
    let settings = current.voice();
    let local = location.voice();
    if !settings.enable || !local.enable {
        return Err(VoiceError::Disabled);
    }
    let global_policy =
        Catalog::from_config(Vec::new(), &current).map_err(|_| VoiceError::Denied)?;
    let local_policy =
        Catalog::from_config(Vec::new(), location).map_err(|_| VoiceError::Denied)?;
    let revision = sha256(&canonical_json(&settings.encode()));
    let mut choices = Vec::new();
    for provider in [VoiceCloudProvider::Google, VoiceCloudProvider::OpenAi] {
        let vendor = provider.as_str();
        if requested.is_some_and(|requested| requested != vendor) {
            continue;
        }
        let route = configured_route(&settings, provider);
        let Some(label) = route
            .profile
            .as_deref()
            .map(str::trim)
            .filter(|label| safe_display(label))
        else {
            continue;
        };
        let model = match provider {
            VoiceCloudProvider::Google => {
                route.model.strip_prefix("models/").unwrap_or(&route.model)
            }
            VoiceCloudProvider::OpenAi => &route.model,
        };
        if !safe_display(model)
            || model == "gemini-4-live-translate"
            || !model.is_ascii()
            || model.contains(' ')
            || configured_route(&local, provider) != route
            || !permitted(&global_policy, vendor)
            || !permitted(&local_policy, vendor)
            || !permitted(catalog, vendor)
        {
            continue;
        }
        let Ok(info) = profile_info(credentials, vendor, label) else {
            continue;
        };
        let Ok(key) = voice_key(&info) else { continue };
        if key.chars().any(char::is_control)
            || [label, model].iter().any(|text| {
                text.contains(key.as_str())
                    || info.id().as_str().is_some_and(|id| text.contains(id))
            })
        {
            continue;
        }
        let account = account_identity(&info);
        let token = sha256(&format!(
            "voice/v1:{vendor}:{revision}:{}:{}:{}",
            account.as_str().ok_or(VoiceError::Unavailable)?,
            info.generation(),
            info.account_generation()
        ));
        choices.push(RouteChoice {
            choice: v5::VoiceRouteChoice {
                provider: vendor.into(),
                label: label.into(),
                model: model.into(),
                token,
                selected: provider == local.provider,
            },
            key: Credential::value(key),
        });
    }
    Ok(choices)
}

pub(crate) fn routes(
    core: &crate::Core,
    location: &Configuration,
    catalog: &Catalog,
) -> v5::VoiceRoutes {
    let Some(global) = core.global_configuration.as_deref() else {
        return v5::VoiceRoutes::default();
    };
    let choices = configured_choices(global, location, catalog, &core.credentials, None)
        .unwrap_or_default()
        .into_iter()
        .map(|route| route.choice)
        .collect::<Vec<_>>();
    let tokens = choices
        .iter()
        .map(|choice| choice.token.as_str())
        .collect::<String>();
    let revision = sha256(&format!("{}:{tokens}", location.voice().provider.as_str()));
    v5::VoiceRoutes {
        choices,
        revision: Some(revision),
    }
}

impl Coordinator {
    pub(crate) fn new(env: &BTreeMap<String, String>) -> Self {
        let _ = env;
        Self {
            owners: Default::default(),
            #[cfg(test)]
            peer: env
                .get("YCODING_VOICE_TEST_PEER")
                .map(|s| s.parse().unwrap()),
            #[cfg(test)]
            live_status: env
                .get("YCODING_VOICE_TEST_LIVE_STATUS")
                .map(std::path::PathBuf::from),
        }
    }

    fn validate(context: &VoiceContext, start: &VoiceStart) -> Result<(), VoiceError> {
        let valid_session = match context.session.as_ref() {
            Some(session) => session.id.as_lossless().as_str() == Some(&start.session_id),
            None => {
                start.options.preview
                    && !start.options.live()
                    && !start.options.check
                    && start.session_id == crate::voice_media::SESSIONLESS_PREVIEW_ID
            }
        };
        if !valid_session || start.client_epoch.is_empty() || context.conversation_id.is_empty() {
            return Err(VoiceError::Invalid);
        }
        start.options.check(start.provider)
    }

    fn build_config(
        &self,
        start: &VoiceStart,
        settings: &VoiceSettings,
    ) -> Result<(live::VoiceConfig, String, &'static str), VoiceError> {
        if !settings.enable {
            return Err(VoiceError::Disabled);
        }
        let requested = match start.provider {
            VoiceProvider::OpenAIRealtime => VoiceCloudProvider::OpenAi,
            VoiceProvider::GeminiLive => VoiceCloudProvider::Google,
        };
        if settings.provider != requested && start.options.route_token.is_none() {
            return Err(VoiceError::Unsupported);
        }
        let selected = configured_route(settings, requested);
        let Some(profile) = selected
            .profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            return Err(VoiceError::ProfileRequired);
        };
        let (provider, endpoint, vendor) = match requested {
            VoiceCloudProvider::Google => (
                live::Provider::GeminiLive,
                live::GEMINI_LIVE_ENDPOINT,
                "google",
            ),
            VoiceCloudProvider::OpenAi => {
                if selected.model.starts_with("gpt-realtime") {
                    (
                        live::Provider::OpenAIRealtime,
                        live::OPENAI_REALTIME_ENDPOINT,
                        "openai",
                    )
                } else {
                    (
                        live::Provider::OpenAILive,
                        live::OPENAI_LIVE_ENDPOINT,
                        "openai",
                    )
                }
            }
        };
        let options = &start.options;
        let persona = options.persona.unwrap_or(selected.persona);
        let locale = options
            .locale
            .as_deref()
            .unwrap_or(selected.locale.as_str());
        let mut config = live::VoiceConfig::new(provider, endpoint, selected.model.clone());
        config.voice = Some(
            options
                .voice
                .as_deref()
                .map(str::to_owned)
                .unwrap_or_else(|| selected.voice.clone()),
        );
        config.language = (provider == live::Provider::GeminiLive).then(|| locale.to_owned());
        config.speed_percent = options
            .speed_percent
            .filter(|speed| *speed != 100 && provider == live::Provider::OpenAIRealtime);
        if options.preview || options.live() {
            let mut text = String::from(PREVIEW_INSTRUCTIONS);
            text.push(' ');
            text.push_str(language(locale));
            config.instructions = Some(text);
            config.sample = options
                .preview
                .then(|| preview_sample(Some(persona), Some(locale)).into());
        } else {
            let mut text = instructions(persona, locale);
            if provider == live::Provider::OpenAILive {
                text.push_str(" Delegate explicit requests beginning with 'Steer current turn' or 'ปรับงานนี้' to the client for the running chat turn. Only the client routes work. Never claim a change without a matching result.");
            }
            config.instructions = Some(text);
            config.gemini_async_tools = provider == live::Provider::GeminiLive;
        }
        #[cfg(test)]
        if let Some(peer) = self.peer {
            assert!(peer.ip().is_loopback());
            config.endpoint = format!("ws://{peer}{}", url::Url::parse(endpoint).unwrap().path());
        }
        Ok((config, profile, vendor))
    }
}

impl VoiceHandler for Coordinator {
    fn run(
        &self,
        context: VoiceContext,
        start: VoiceStart,
        stream: VoiceDuplex,
    ) -> Boxed<Result<(), VoiceError>> {
        let validation = Self::validate(&context, &start);
        let owners = self.owners.clone();
        #[cfg(test)]
        let peer = self.peer;
        #[cfg(test)]
        let file = self.live_status.clone();
        Box::pin(async move {
            validation?;
            let options = &start.options;
            if options.live() && context.remote {
                return Err(VoiceError::Denied);
            }
            if options.preview || options.live() {
                let configuration = context
                    .core
                    .global_configuration
                    .clone()
                    .ok_or(VoiceError::Denied)?;
                let settings = exec::spawn_blocking(move || configuration.live_control_checked())
                    .await
                    .map_err(|_| VoiceError::Denied)?;
                if settings.is_none_or(|settings| {
                    settings.local_only
                        || (options.live() && settings.speech.output == SpeechOutput::Silent)
                }) {
                    return Err(VoiceError::Denied);
                }
            }
            let configuration = match context.services.as_ref() {
                Some(services) => services
                    .production
                    .as_ref()
                    .ok_or(VoiceError::Denied)?
                    .configuration
                    .clone(),
                None => context
                    .core
                    .global_configuration
                    .clone()
                    .ok_or(VoiceError::Denied)?,
            };
            let fallback = configuration.clone();
            let snapshot = exec::spawn_blocking(move || configuration.snapshot())
                .await
                .ok()
                .and_then(Result::ok);
            if options.route_token.is_some() && snapshot.is_none() {
                return Err(VoiceError::Denied);
            }
            let active_config = snapshot.as_ref().unwrap_or(&fallback);
            let voice_settings = active_config.voice();
            let coordinator = Coordinator {
                owners: owners.clone(),
                #[cfg(test)]
                peer,
                #[cfg(test)]
                live_status: file.clone(),
            };
            let (mut config, profile, vendor) =
                coordinator.build_config(&start, &voice_settings)?;
            if context.session.is_none()
                && options
                    .profile
                    .as_deref()
                    .is_some_and(|expected| expected != profile)
            {
                return Err(VoiceError::Denied);
            }
            let session = context.session.as_ref().map(|info| &info.id);
            let _lease = if options.preview || options.live() {
                None
            } else {
                let session = session.ok_or(VoiceError::Invalid)?;
                if owners
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(session.clone())
                {
                    Some(Lease(owners, session.clone()))
                } else {
                    return Err(VoiceError::Denied);
                }
            };
            let source = context.core.interaction.clone().map(LiveStatus::Authority);
            #[cfg(test)]
            let source = file.map(LiveStatus::File).or(source);
            let live_task = match (&options.live_generation, options.live_intent) {
                (Some(generation), Some(intent)) => {
                    let source = source.ok_or(VoiceError::Denied)?;
                    let status = source.read(&start.session_id);
                    config.sample = Some(live_summary(&status, generation, intent)?);
                    Some((source, status))
                }
                _ => None,
            };
            let current = || {
                live_task.as_ref().is_none_or(|(source, initial)| {
                    same_task(&source.read(&start.session_id), initial)
                })
            };
            let binding = if options.preview || options.live() {
                None
            } else {
                let session = session.ok_or(VoiceError::Invalid)?;
                Some(
                    context
                        .core
                        .sessions
                        .voice_authorize(session, &context.core.coordination)
                        .await
                        .map_err(|_| VoiceError::Denied)?,
                )
            };
            let catalog = match context.services.as_ref() {
                Some(services) => services
                    .production
                    .as_ref()
                    .ok_or(VoiceError::Denied)?
                    .models
                    .catalog(),
                None => Arc::new(
                    ycoding_core::resources::catalog::Catalog::from_config(
                        Vec::new(),
                        active_config,
                    )
                    .map_err(|_| VoiceError::Denied)?,
                ),
            };
            if !permitted(&catalog, vendor) {
                return Err(VoiceError::Denied);
            }
            let credentials = context.core.credentials.clone();
            let route_token = options.route_token.clone();
            let global = context.core.global_configuration.clone();
            let key = exec::spawn_blocking(move || {
                if let Some(token) = route_token {
                    let global = global.ok_or(VoiceError::Denied)?;
                    return configured_choices(
                        &global,
                        snapshot.as_ref().ok_or(VoiceError::Denied)?,
                        &catalog,
                        &credentials,
                        Some(vendor),
                    )?
                    .into_iter()
                    .find(|route| route.choice.token == token)
                    .map(|route| route.key)
                    .ok_or(VoiceError::Denied);
                }
                let info = profile_info(&credentials, vendor, &profile)?;
                voice_key(&info).map(Credential::value)
            })
            .await
            .map_err(|_| VoiceError::Unavailable)??;
            if !current() {
                return Err(VoiceError::Denied);
            }
            if options.check {
                return Ok(());
            }
            let model = config.model.clone();
            let connecting = live::connect(config, key).fuse();
            futures_util::pin_mut!(connecting);
            let mut muted = false;
            let provider = loop {
                futures_util::select! {
                    result=connecting => break result.map_err(|_|VoiceError::Provider)?,
                    _=exec::sleep(LIVE_CHECK).fuse()=>if !current() {
                        return Ok(());
                    },
                    input=stream.commands.recv().fuse()=>match input {
                        Ok(VoiceCommand::Mute(value))=> muted=value,
                        Ok(VoiceCommand::Audio(_)|VoiceCommand::Interrupt{..})=>(),
                        Ok(VoiceCommand::Stop)|Err(_)=>return Ok(()),
                    }
                }
            };
            if muted {
                provider
                    .send(Command::Mute(true))
                    .await
                    .map_err(|_| VoiceError::Provider)?;
            }
            let result = match binding {
                None => exec::timeout(
                    PREVIEW_LIMIT,
                    audition(&stream, &provider, &context, vendor, &model, &current),
                )
                .await
                .unwrap_or(Err(VoiceError::Unavailable)),
                Some(binding) => {
                    let mut work = Work::new(&context, &start, binding);
                    conversation(&stream, &provider, &mut work, vendor, &model).await
                }
            };
            let _ = provider.send(Command::Close).await;
            result
        })
    }
}

#[derive(Default)]
struct Turns {
    audio: bool,
    speaking: bool,
    number: u64,
    completed: Option<u64>,
}
impl Turns {
    fn started(&mut self) -> bool {
        if !self.audio {
            return false;
        }
        self.audio = false;
        self.speaking = true;
        self.completed = None;
        true
    }
    fn ended(&mut self) {
        if self.speaking {
            self.speaking = false;
            self.audio = false;
            self.number += 1;
            self.completed = Some(self.number);
        }
    }
}

struct Work<'a> {
    binding: Binding,
    sessions: &'a Service,
    session: &'a session::Id,
    conversation: &'a str,
    scope: String,
    admitted: HashMap<String, (String, Receipt)>,
    mutations: HashMap<u64, Proposal>,
    calls: HashMap<String, (Option<u64>, Option<Focus>)>,
}

fn rejected(reason: Rejection) -> Outcome {
    Outcome::Rejected { reason }
}
fn failed(error: Error) -> Outcome {
    rejected(match error {
        Error::Refused => Rejection::Denied,
        Error::Invalid => Rejection::Invalid,
        Error::Unavailable => Rejection::Unavailable,
    })
}

impl<'a> Work<'a> {
    fn new(context: &'a VoiceContext, start: &VoiceStart, binding: Binding) -> Self {
        Self {
            binding,
            sessions: &context.core.sessions,
            session: &context
                .session
                .as_ref()
                .expect("conversation requires a session")
                .id,
            conversation: &context.conversation_id,
            scope: format!(
                "{}:{}:{}:{}",
                start.session_id.len(),
                start.session_id,
                context.conversation_id,
                start.client_epoch
            ),
            admitted: HashMap::new(),
            mutations: HashMap::new(),
            calls: HashMap::new(),
        }
    }
    async fn propose(
        &mut self,
        call: VoiceToolCall,
        turn: Option<u64>,
        focus: Option<Focus>,
    ) -> Result<VoiceToolResult, VoiceError> {
        if self.calls.len() >= 256 {
            return Err(VoiceError::Overloaded);
        }
        let VoiceToolCall { call_id, proposal } = call;
        let (original, focus) = self
            .calls
            .entry(call_id.clone())
            .or_insert((turn, focus))
            .clone();
        let outcome = self
            .apply(proposal, original, focus.as_ref())
            .await
            .unwrap_or_else(failed);
        Ok(VoiceToolResult { call_id, outcome })
    }
    async fn apply(
        &mut self,
        proposal: Proposal,
        turn: Option<u64>,
        focus: Option<&Focus>,
    ) -> Result<Outcome, Error> {
        if !matches!(proposal, Proposal::Status { .. }) {
            let Some(turn) = turn else {
                return Err(Error::Refused);
            };
            let original = self
                .mutations
                .entry(turn)
                .or_insert_with(|| proposal.clone());
            if *original != proposal {
                return Err(Error::Refused);
            }
        }
        let current = matches!(&proposal, Proposal::Steer { work_id, .. } if work_id == "current");
        let target = match &proposal {
            Proposal::Submit { .. } => None,
            Proposal::Steer { .. } if current => None,
            Proposal::Steer { work_id, .. }
            | Proposal::Status { work_id }
            | Proposal::CancelSpecific { work_id } => {
                let Some(admitted) = self.admitted.get(work_id) else {
                    return Ok(rejected(Rejection::NotFound));
                };
                if admitted.1.input_id.as_lossless().as_str() != Some(work_id.as_str()) {
                    return Err(Error::Refused);
                }
                Some(admitted)
            }
        };
        let cancel = matches!(proposal, Proposal::CancelSpecific { .. });
        match proposal {
            Proposal::Status { work_id } | Proposal::CancelSpecific { work_id } => {
                let (logical, expected) = target.ok_or(Error::Invalid)?;
                if cancel && !self.sessions.voice_cancel(&self.binding, expected).await? {
                    return Err(Error::Refused);
                }
                let receipt = self
                    .sessions
                    .voice_status(self.session, logical)
                    .await?
                    .filter(|row| {
                        row.input_id == expected.input_id
                            && row.admitted_seq == expected.admitted_seq
                    })
                    .ok_or(Error::Unavailable)?;
                Ok(Outcome::Status {
                    work_id,
                    status: if receipt.wake_failed {
                        "admitted_wake_failed"
                    } else {
                        receipt.state.as_str()
                    }
                    .into(),
                })
            }
            Proposal::Submit { prompt } | Proposal::Steer { prompt, .. } => {
                let logical = format!("{}:{}", self.scope, turn.ok_or(Error::Refused)?);
                let receipt = if current {
                    let focus = focus.ok_or(Error::Refused)?;
                    if let Some(input) = focus.voice_work()
                        && !input
                            .as_str()
                            .is_some_and(|id| self.admitted.contains_key(id))
                    {
                        return Err(Error::Refused);
                    }
                    self.sessions
                        .voice_steer(&self.binding, &logical, &prompt, focus)
                        .await?
                } else {
                    self.sessions
                        .voice_submit(
                            &self.binding,
                            &logical,
                            &prompt,
                            target.map(|(_, receipt)| receipt),
                        )
                        .await?
                };
                let work_id = receipt
                    .input_id
                    .as_lossless()
                    .to_utf8()
                    .map_err(|_| Error::Invalid)?;
                self.admitted
                    .insert(work_id.clone(), (logical, receipt.clone()));
                Ok(if receipt.wake_failed {
                    Outcome::Status {
                        work_id,
                        status: "admitted_wake_failed".into(),
                    }
                } else {
                    Outcome::Accepted { work_id }
                })
            }
        }
    }
}

enum Action {
    Tool(VoiceToolCall, Option<u64>, Option<Focus>),
    Usage(live::VoiceUsage),
}

#[derive(Default)]
struct ProviderPlayback {
    output: Option<String>,
    playback: Playback,
}

impl ProviderPlayback {
    fn audio(
        &mut self,
        output_id: String,
        pcm: Vec<u8>,
        emit: &impl Fn(VoiceEvent) -> Result<(), VoiceError>,
    ) -> Result<(), VoiceError> {
        let event = VoiceEvent::Audio { output_id, pcm };
        if !self.playback.accept(&event)? {
            return Ok(());
        }
        if let VoiceEvent::Audio { output_id, .. } = &event
            && self.output.as_ref() != Some(output_id)
        {
            self.output = Some(output_id.clone());
            emit(VoiceEvent::Status(VoiceStatus::Speaking))?;
        }
        emit(event)
    }

    fn cursor(&mut self, output_id: &str, played_samples: u64) -> bool {
        if !self.playback.interrupt(output_id, played_samples) {
            return false;
        }
        self.output = None;
        true
    }

    fn signal(&mut self, target: Option<&str>) -> Result<Option<VoiceStatus>, VoiceError> {
        if target.is_some() && target != self.output.as_deref() {
            return Ok(None);
        }
        if self.output.is_none() {
            return Ok(Some(VoiceStatus::Listening));
        }
        let status = VoiceStatus::Interrupted;
        Ok(self
            .playback
            .accept(&VoiceEvent::Status(status))?
            .then_some(status))
    }
}

fn live_summary(status: &Value, generation: &str, intent: u64) -> Result<String, VoiceError> {
    let task = &status["task"];
    let speakable = status["state"] == "active"
        && status["generation"] == generation
        && task["intent"].as_u64() == Some(intent)
        && task["pendingDecisions"].as_u64() == Some(0)
        && !matches!(task["outcome"].as_str(), Some("offered" | "dispatched"))
        && (task.get("voice").is_none() || task["voice"] == "requested");
    task["summary"]
        .as_str()
        .map(str::trim)
        .filter(|summary| speakable && !summary.is_empty())
        .map(str::to_owned)
        .ok_or(VoiceError::Denied)
}

fn same_task(now: &Value, initial: &Value) -> bool {
    let (Some(generation), Some(intent)) = (
        initial["generation"].as_str(),
        initial["task"]["intent"].as_u64(),
    ) else {
        return false;
    };
    now["control"] == initial["control"]
        && live_summary(now, generation, intent).ok()
            == live_summary(initial, generation, intent).ok()
        && live_summary(now, generation, intent).is_ok()
}

async fn audition(
    stream: &VoiceDuplex,
    provider: &live::VoiceConnection,
    context: &VoiceContext,
    vendor: &str,
    model: &str,
    current: &impl Fn() -> bool,
) -> Result<(), VoiceError> {
    let mut output = None::<String>;
    loop {
        enum Next {
            Input(Result<VoiceCommand, async_channel::RecvError>),
            Output(Option<Event>),
            Check,
        }
        let next = futures_util::select! {
            command=stream.commands.recv().fuse()=>Next::Input(command),
            event=provider.recv().fuse()=>Next::Output(event),
            _=exec::sleep(LIVE_CHECK).fuse()=>Next::Check,
        };
        if !current() {
            if output.is_some() {
                stream
                    .events
                    .send(VoiceEvent::Status(VoiceStatus::Interrupted))
                    .await
                    .map_err(|_| VoiceError::Unavailable)?;
            }
            return Ok(());
        }
        let event = match next {
            Next::Check => continue,
            Next::Input(Err(_) | Ok(VoiceCommand::Stop)) => return Ok(()),
            Next::Input(Ok(VoiceCommand::Mute(_))) => continue,
            Next::Input(Ok(VoiceCommand::Audio(_) | VoiceCommand::Interrupt { .. })) => {
                return Err(VoiceError::Invalid);
            }
            Next::Output(Some(Event::Audio { output_id, pcm })) => {
                if output.as_ref() != Some(&output_id) {
                    output = Some(output_id.clone());
                    stream
                        .events
                        .send(VoiceEvent::Status(VoiceStatus::Speaking))
                        .await
                        .map_err(|_| VoiceError::Unavailable)?;
                }
                VoiceEvent::Audio { output_id, pcm }
            }
            Next::Output(Some(Event::Usage(usage))) => {
                if let Some(session) = &context.session {
                    voice_usage::record(
                        &context.core.sessions,
                        &session.id,
                        voice_usage::Response {
                            conversation_id: &context.conversation_id,
                            response_id: "preview",
                            provider: vendor,
                            model,
                            input_tokens: usage.input_tokens,
                            output_tokens: usage.output_tokens,
                            cached_input_tokens: usage.cached_input_tokens,
                        },
                    )
                    .await
                    .map_err(|_| VoiceError::Unavailable)?;
                }
                continue;
            }
            Next::Output(Some(Event::SampleDone)) => return Ok(()),
            Next::Output(Some(Event::Closed(_) | Event::Error(_)) | None) => {
                return Err(VoiceError::Provider);
            }
            Next::Output(Some(_)) => continue,
        };
        stream
            .events
            .send(event)
            .await
            .map_err(|_| VoiceError::Unavailable)?;
    }
}

async fn conversation(
    stream: &VoiceDuplex,
    provider: &live::VoiceConnection,
    work: &mut Work<'_>,
    vendor: &str,
    model: &str,
) -> Result<(), VoiceError> {
    let (send, receive) = async_channel::bounded(16);
    let sessions = work.sessions;
    let session = work.session;
    let revoked = Mutex::new(HashSet::<String>::new());
    let actions = async {
        let mut response = 0u64;
        while let Ok(action) = receive.recv().await {
            match action {
                Action::Tool(call, turn, focus) => {
                    if receive.is_closed()
                        || revoked
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .remove(&call.call_id)
                    {
                        continue;
                    }
                    let result = work.propose(call, turn, focus).await?;
                    if receive.is_closed()
                        || revoked
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .remove(&result.call_id)
                    {
                        continue;
                    }
                    match provider.send(Command::ToolResult(result)).await {
                        Ok(()) | Err(live::VoiceError::InvalidToolResult) => (),
                        Err(_) => return Err(VoiceError::Provider),
                    }
                }
                Action::Usage(usage) => {
                    response += 1;
                    voice_usage::record(
                        work.sessions,
                        work.session,
                        voice_usage::Response {
                            conversation_id: work.conversation,
                            response_id: &response.to_string(),
                            provider: vendor,
                            model,
                            input_tokens: usage.input_tokens,
                            output_tokens: usage.output_tokens,
                            cached_input_tokens: usage.cached_input_tokens,
                        },
                    )
                    .await
                    .map_err(|_| VoiceError::Unavailable)?;
                }
            }
        }
        Ok(())
    };
    let media = async {
        let emit = |event| {
            stream
                .events
                .try_send(event)
                .map_err(|_| VoiceError::Overloaded)
        };
        let enqueue = |action| send.try_send(action).map_err(|_| VoiceError::Overloaded);
        let mut turns = Turns::default();
        let mut focus = None;
        let mut muted = false;
        let mut playback = ProviderPlayback::default();
        let mut frame = Vec::with_capacity(live::FRAME_BYTES);
        emit(VoiceEvent::Status(VoiceStatus::Listening))?;
        loop {
            enum Next {
                Input(Result<VoiceCommand, async_channel::RecvError>),
                Output(Option<Event>),
            }
            let next = futures_util::select! {
                command=stream.commands.recv().fuse()=>Next::Input(command),
                event=provider.recv().fuse()=>Next::Output(event),
            };
            match next {
                Next::Input(command) => {
                    let command = match command {
                        Err(_) | Ok(VoiceCommand::Stop) => return Ok(()),
                        Ok(VoiceCommand::Mute(value)) => {
                            muted = value;
                            frame.clear();
                            Command::Mute(value)
                        }
                        Ok(VoiceCommand::Audio(pcm)) => {
                            if muted {
                                continue;
                            }
                            if pcm.is_empty()
                                || pcm.len() > live::FRAME_BYTES
                                || !pcm.len().is_multiple_of(2)
                            {
                                return Err(VoiceError::Invalid);
                            }
                            frame.extend(pcm);
                            if frame.len() < live::FRAME_BYTES {
                                continue;
                            }
                            turns.audio = true;
                            let rest = frame.split_off(live::FRAME_BYTES);
                            Command::Audio(std::mem::replace(&mut frame, rest))
                        }
                        Ok(VoiceCommand::Interrupt {
                            output_id,
                            played_samples,
                        }) => {
                            if !playback.cursor(&output_id, played_samples) {
                                continue;
                            }
                            Command::Interrupt {
                                output_id,
                                played_samples,
                            }
                        }
                    };
                    provider
                        .send(command)
                        .await
                        .map_err(|_| VoiceError::Provider)?;
                }
                Next::Output(event) => match event {
                    Some(Event::Audio { output_id, pcm }) => {
                        playback.audio(output_id, pcm, &emit)?;
                    }
                    Some(Event::SpeechStarted) => {
                        if turns.started() {
                            focus = sessions.voice_focus(session);
                        }
                        if let Some(status) = playback.signal(None)? {
                            emit(VoiceEvent::Status(status))?;
                        }
                    }
                    Some(Event::SpeechEnded) => {
                        turns.ended();
                        emit(VoiceEvent::Status(VoiceStatus::Thinking))?;
                    }
                    Some(Event::OutputInterrupted { output_id }) => {
                        if let Some(status) = playback.signal(Some(&output_id))? {
                            emit(VoiceEvent::Status(status))?;
                        }
                    }
                    Some(Event::ToolCall(call)) => {
                        enqueue(Action::Tool(call, turns.completed, focus.clone()))?;
                    }
                    Some(Event::ToolCancelled { call_id }) => {
                        let mut cancelled = revoked.lock().unwrap_or_else(PoisonError::into_inner);
                        if cancelled.len() >= 256 {
                            return Err(VoiceError::Overloaded);
                        }
                        cancelled.insert(call_id);
                    }
                    Some(Event::Usage(usage)) => enqueue(Action::Usage(usage))?,
                    Some(Event::Closed(live::VoiceClose::Client)) => return Ok(()),
                    Some(Event::Closed(_) | Event::Error(_) | Event::SampleDone) | None => {
                        return Err(VoiceError::Provider);
                    }
                },
            }
        }
    };
    let actions = actions.fuse();
    futures_util::pin_mut!(actions);
    let result =
        futures_util::select! { result=actions=>return result, result=media.fuse()=>result };
    send.close();
    actions.await.and(result)
}
