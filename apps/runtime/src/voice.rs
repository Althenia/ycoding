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
    resources::config::VoiceRouteProvider,
    session::{
        store::Service,
        voice::{Binding, Error, Receipt},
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
        voice::{Playback, preview_sample, route},
    },
};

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

fn instructions(start: &VoiceStart) -> String {
    let options = &start.options;
    let mut text = String::from(INSTRUCTIONS);
    if let Some(persona) = options.persona {
        text.push(' ');
        text.push_str(style(persona));
        text.push_str(" The style never changes facts, uncertainty, warnings, consent, permissions or the work you propose.");
    }
    if let Some(locale) = &options.locale {
        text.push(' ');
        text.push_str(language(locale));
    }
    text
}

const INSTRUCTIONS: &str = "Discuss the user's request conversationally. Only propose work explicitly requested in the current utterance. A proposal is never approval, consent, a review answer or permission to change settings. Submit one complete request, or steer existing work using its returned work_id. You can continue talking during work. Check status for that work_id before reporting results. Accepted means admitted, not completed. Cancel only an explicitly named pending item or active voice turn on request. Never infer a cancellation from an interruption. Do not ask for credentials.";

pub(crate) struct Coordinator {
    gemini: Option<Credential>,
    openai: Option<Credential>,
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
type Prepared = (
    Option<Lease>,
    live::VoiceConfig,
    Option<Credential>,
    Option<String>,
    &'static str,
);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.1);
    }
}

impl Coordinator {
    pub(crate) fn new(env: &BTreeMap<String, String>) -> Self {
        let key = |name: &str| {
            env.get(name)
                .filter(|s| !s.trim().is_empty())
                .map(|s| Credential::value(s.as_str()))
        };
        Self {
            gemini: key("GOOGLE_GENERATIVE_AI_API_KEY"),
            openai: key("OPENAI_API_KEY"),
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

    fn prepare(&self, context: &VoiceContext, start: &VoiceStart) -> Result<Prepared, VoiceError> {
        let id = &context.session.id;
        if id.as_lossless().as_str() != Some(&start.session_id)
            || start.client_epoch.is_empty()
            || context.conversation_id.is_empty()
        {
            return Err(VoiceError::Invalid);
        }
        let configured = context
            .services
            .production
            .as_ref()
            .map(|services| services.configuration.voice().assistant)
            .unwrap_or_default();
        start.options.check(start.provider)?;
        let options = &start.options;
        let route = route(start.provider);
        let (provider, endpoint, key, vendor, model, default_voice, profile) = match start.provider
        {
            VoiceProvider::GeminiLive => {
                let matched = configured.provider == VoiceRouteProvider::GeminiLive;
                (
                    live::Provider::GeminiLive,
                    live::GEMINI_LIVE_ENDPOINT,
                    &self.gemini,
                    "google",
                    if matched {
                        configured.model
                    } else {
                        route.model.into()
                    },
                    if matched {
                        configured.voice
                    } else {
                        route.default_voice.into()
                    },
                    options
                        .profile
                        .clone()
                        .or_else(|| matched.then_some(configured.profile).flatten()),
                )
            }
            VoiceProvider::OpenAIRealtime => match configured.provider {
                VoiceRouteProvider::OpenAiRealtime => (
                    live::Provider::OpenAIRealtime,
                    live::OPENAI_REALTIME_ENDPOINT,
                    &self.openai,
                    "openai",
                    configured.model,
                    configured.voice,
                    options.profile.clone().or(configured.profile),
                ),
                VoiceRouteProvider::OpenAiLive => (
                    live::Provider::OpenAILive,
                    live::OPENAI_LIVE_ENDPOINT,
                    &self.openai,
                    "openai",
                    configured.model,
                    configured.voice,
                    options.profile.clone().or(configured.profile),
                ),
                VoiceRouteProvider::GeminiLive => (
                    live::Provider::OpenAILive,
                    live::OPENAI_LIVE_ENDPOINT,
                    &self.openai,
                    "openai",
                    route.model.into(),
                    route.default_voice.into(),
                    options.profile.clone(),
                ),
            },
        };
        let mut config = live::VoiceConfig::new(provider, endpoint, model);
        config.voice = Some(
            options
                .voice
                .as_deref()
                .map(str::to_owned)
                .unwrap_or(default_voice),
        );
        config.language = options
            .locale
            .clone()
            .filter(|_| provider == live::Provider::GeminiLive);
        config.speed_percent = options
            .speed_percent
            .filter(|speed| *speed != 100 && provider == live::Provider::OpenAIRealtime);
        if options.preview || options.live() {
            let mut text = String::from(PREVIEW_INSTRUCTIONS);
            if let Some(locale) = &options.locale {
                text.push(' ');
                text.push_str(language(locale));
            }
            config.instructions = Some(text);
            config.sample = options
                .preview
                .then(|| preview_sample(options.persona, options.locale.as_deref()).into());
        } else {
            config.instructions = Some(instructions(start));
            config.gemini_async_tools = provider == live::Provider::GeminiLive;
        }
        #[cfg(test)]
        if let Some(peer) = self.peer {
            assert!(peer.ip().is_loopback());
            config.endpoint = format!("ws://{peer}{}", url::Url::parse(endpoint).unwrap().path());
        }
        let lease = if options.preview || options.live() {
            None
        } else if self
            .owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone())
        {
            Some(Lease(self.owners.clone(), id.clone()))
        } else {
            return Err(VoiceError::Denied);
        };
        Ok((lease, config, key.clone(), profile, vendor))
    }
}

impl VoiceHandler for Coordinator {
    fn run(
        &self,
        context: VoiceContext,
        start: VoiceStart,
        stream: VoiceDuplex,
    ) -> Boxed<Result<(), VoiceError>> {
        let route = self.prepare(&context, &start);
        #[cfg(test)]
        let file = self.live_status.clone();
        Box::pin(async move {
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
            let (_lease, mut config, env, profile, vendor) = route?;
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
            let session = &context.session.id;
            let binding = if options.preview || options.live() {
                None
            } else {
                Some(
                    context
                        .core
                        .sessions
                        .voice_authorize(session, &context.core.coordination)
                        .await
                        .map_err(|_| VoiceError::Denied)?,
                )
            };
            let services = context
                .services
                .production
                .as_ref()
                .ok_or(VoiceError::Denied)?;
            let catalog = services.models.catalog();
            if !catalog.provider_permitted(&provider::Id(vendor.into()))
                || catalog.builtin_disabled(vendor)
            {
                return Err(VoiceError::Denied);
            }
            let credentials = context.core.credentials.clone();
            let key = exec::spawn_blocking(move || {
                let selected = match &profile {
                    Some(name) => {
                        let mut matching = credentials
                            .list(&vendor.into())
                            .map_err(|_| VoiceError::Unavailable)?
                            .into_iter()
                            .filter(|row| row.label().as_str() == Some(name.as_str()));
                        match (matching.next(), matching.next()) {
                            (Some(info), None) => Some(info),
                            _ => return Err(VoiceError::Unavailable),
                        }
                    }
                    None => credentials
                        .active(&vendor.into())
                        .map_err(|_| VoiceError::Unavailable)?,
                };
                match selected {
                    Some(info) => match info
                        .secret()
                        .domain()
                        .map_err(|_| VoiceError::Unavailable)?
                    {
                        credential::Value::Key(value) => value
                            .key
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .map(Credential::value)
                            .ok_or(VoiceError::Unavailable),
                        credential::Value::OAuth(_) => Err(VoiceError::Unavailable),
                    },
                    None => env.ok_or(VoiceError::Unavailable),
                }
            })
            .await
            .map_err(|_| VoiceError::Unavailable)??;
            if !current() {
                return Err(VoiceError::Denied);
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
    fn started(&mut self) {
        if self.audio && !self.speaking {
            self.audio = false;
            self.speaking = true;
            self.completed = None;
        }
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
    calls: HashMap<String, Option<u64>>,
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
            session: &context.session.id,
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
    ) -> Result<VoiceToolResult, VoiceError> {
        if self.calls.len() >= 256 {
            return Err(VoiceError::Overloaded);
        }
        let VoiceToolCall { call_id, proposal } = call;
        let original = *self.calls.entry(call_id.clone()).or_insert(turn);
        let outcome = self.apply(proposal, original).await.unwrap_or_else(failed);
        Ok(VoiceToolResult { call_id, outcome })
    }
    async fn apply(&mut self, proposal: Proposal, turn: Option<u64>) -> Result<Outcome, Error> {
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
        let target = match &proposal {
            Proposal::Submit { .. } => None,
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
                let receipt = self
                    .sessions
                    .voice_submit(
                        &self.binding,
                        &logical,
                        &prompt,
                        target.map(|(_, receipt)| receipt),
                    )
                    .await?;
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
    Tool(VoiceToolCall, Option<u64>),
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
                voice_usage::record(
                    &context.core.sessions,
                    &context.session.id,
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
    let revoked = Mutex::new(HashSet::<String>::new());
    let actions = async {
        let mut response = 0u64;
        while let Ok(action) = receive.recv().await {
            match action {
                Action::Tool(call, turn) => {
                    if receive.is_closed()
                        || revoked
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .remove(&call.call_id)
                    {
                        continue;
                    }
                    let result = work.propose(call, turn).await?;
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
                        turns.started();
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
                    Some(Event::ToolCall(call)) => enqueue(Action::Tool(call, turns.completed))?,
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
