use super::{
    GEMINI_LIVE_ENDPOINT, OPENAI_LIVE_ENDPOINT, OPENAI_REALTIME_ENDPOINT, TranslationConfig,
    VoiceCommand, VoiceConfig, VoiceError, VoiceEvent, gemini, openai, openai_live,
    transport::{self, Incoming},
    wire::{Actions, Protocol, valid_id},
};
use crate::{Error, auth::Credential, provider_error::Reason};
use async_channel::{Receiver, Sender};
use futures_util::{FutureExt, StreamExt};
use serde_json::{Value, json};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Gemini,
    OpenAi,
}

pub struct Config {
    pub provider: Provider,
    pub model: String,
    pub voice: String,
    pub api_key: String,
    pub instructions: String,
    pub translation: Option<TranslationConfig>,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("provider", &self.provider)
            .finish_non_exhaustive()
    }
}

pub enum Command {
    Audio(Vec<i16>),
    Speak { generation: u64, text: String },
    Cancel,
}

pub enum Event {
    Ready,
    SpeechStarted,
    Interrupted,
    Transcript {
        text: String,
        finalized: bool,
    },
    Translation {
        original: Option<String>,
        text: String,
        target_language: String,
    },
    Audio {
        generation: u64,
        pcm: Vec<i16>,
    },
    TurnEnd {
        generation: u64,
    },
}

pub async fn run(
    config: Config,
    commands: Receiver<Command>,
    events: Sender<Event>,
) -> Result<(), Error> {
    run_at(config, commands, events, None)
        .await
        .map_err(failure)
}

pub async fn run_loopback(
    config: Config,
    commands: Receiver<Command>,
    events: Sender<Event>,
    port: u16,
) -> Result<(), Error> {
    if config.api_key != "synthetic-live" {
        return Err(failure(VoiceError::InvalidConfig));
    }
    run_at(config, commands, events, Some(port))
        .await
        .map_err(failure)
}

fn failure(error: VoiceError) -> Error {
    let reason = match error {
        VoiceError::InvalidAudio | VoiceError::InvalidConfig => Reason::InvalidRequest,
        VoiceError::Authentication => Reason::Authentication,
        VoiceError::Protocol => Reason::InvalidProviderOutput,
        VoiceError::Provider => Reason::ProviderInternal,
        _ => Reason::Transport,
    };
    Error::new(reason, error.to_string())
}

async fn run_at(
    config: Config,
    commands: Receiver<Command>,
    events: Sender<Event>,
    port: Option<u16>,
) -> Result<(), VoiceError> {
    if commands.capacity().is_none()
        || events.capacity().is_none()
        || config.api_key.is_empty()
        || config.api_key.len() > 4096
        || !config.api_key.bytes().all(|b| b.is_ascii_graphic())
        || !valid_id(&config.model)
        || !valid_id(&config.voice)
    {
        return Err(VoiceError::InvalidConfig);
    }
    let openai_live = config.provider == Provider::OpenAi && config.model.starts_with("gpt-live");
    let gemini_translate = config.provider == Provider::Gemini
        && (config.model == "gemini-4-live-translate" || config.translation.is_some());
    let (provider, url, protocol): (super::Provider, _, Box<dyn Protocol + Send>) =
        match (config.provider, openai_live) {
            (Provider::Gemini, _) => (
                super::Provider::GeminiLive,
                GEMINI_LIVE_ENDPOINT,
                Box::new(gemini::State::new()),
            ),
            (Provider::OpenAi, true) => (
                super::Provider::OpenAILive,
                OPENAI_LIVE_ENDPOINT,
                Box::new(openai_live::State::new()),
            ),
            (Provider::OpenAi, false) => (
                super::Provider::OpenAIRealtime,
                OPENAI_REALTIME_ENDPOINT,
                Box::new(openai::State::new()),
            ),
        };
    let endpoint = match port {
        None => url.to_owned(),
        Some(port) => format!(
            "ws://127.0.0.1:{port}{}",
            url::Url::parse(url)
                .map_err(|_| VoiceError::InvalidConfig)?
                .path()
        ),
    };
    let mut settings = VoiceConfig::new(provider, endpoint, config.model);
    settings.instructions = Some(config.instructions);
    settings.voice = Some(config.voice);
    settings.translation = config.translation;
    let disconnected = events.closed().fuse();
    futures_util::pin_mut!(disconnected);
    let mut session = Session {
        protocol,
        provider: config.provider,
        openai_live,
        gemini_translate,
        events: events.clone(),
        turn: Turn::default(),
        input: Resampler::default(),
        responding: None,
        requested: false,
        played: None,
        received_input: false,
    };
    let mut socket =
        transport::open(&settings, Credential::value(config.api_key), &mut session).await?;
    session.emit(Event::Ready)?;
    loop {
        let mut actions = Actions::default();
        futures_util::select! {
            _=disconnected=>return Ok(()),
            command=commands.recv().fuse()=>match command {
                Ok(Command::Audio(pcm))=>session.input(&pcm,&mut actions)?,
                Ok(Command::Speak{generation,text})=>session.speak(generation,&text,&mut actions)?,
                Ok(Command::Cancel)|Err(_)=>return transport::close(&mut socket).await,
            },
            frame=socket.next().fuse()=>match transport::handle_frame(&mut socket,provider,frame).await? {
                Incoming::Json(value)=>session.receive(&settings,&value,&mut actions)?,
                Incoming::Closed(_)=>return Err(VoiceError::Closed),
                Incoming::Ignore=>continue,
            }
        }
        if actions.ending.is_some() {
            return Err(VoiceError::Closed);
        }
        transport::send_messages(&mut socket, actions.outgoing).await?;
    }
}

#[derive(Default)]
struct Resampler {
    previous: Option<i32>,
    first: Option<i32>,
}

impl Resampler {
    fn upsample(&mut self, pcm: &[i16]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(pcm.len() * 3);
        for sample in pcm.iter().copied().map(i32::from) {
            if let Some(a) = self.first.take() {
                let previous = self.previous.unwrap_or(a);
                for x in [(previous + 2 * a) / 3, (2 * a + sample) / 3, sample] {
                    bytes.extend_from_slice(&(x as i16).to_le_bytes());
                }
                self.previous = Some(sample);
            } else {
                self.first = Some(sample);
            }
        }
        bytes
    }
}

#[derive(Default)]
struct Turn {
    generation: u64,
    input_id: Option<String>,
    transcript: String,
    translated: String,
    input_finished: bool,
    output_finished: bool,
    finalized: bool,
    started: bool,
    committed: Option<Value>,
}

struct Session {
    protocol: Box<dyn Protocol + Send>,
    provider: Provider,
    openai_live: bool,
    gemini_translate: bool,
    events: Sender<Event>,
    input: Resampler,
    turn: Turn,
    requested: bool,
    responding: Option<String>,
    played: Option<String>,
    received_input: bool,
}

impl Session {
    fn emit(&self, event: Event) -> Result<(), VoiceError> {
        self.events
            .try_send(event)
            .map_err(|_| VoiceError::Backpressure)
    }

    fn input(&mut self, pcm: &[i16], actions: &mut Actions) -> Result<(), VoiceError> {
        if pcm.is_empty() || pcm.len() > 16_000 {
            return Err(VoiceError::InvalidAudio);
        }
        self.received_input = true;
        match (self.provider, self.openai_live) {
            (Provider::Gemini, _) => {
                let bytes: Vec<_> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
                actions.send(json!({"realtimeInput":{"audio":{"mimeType":"audio/pcm;rate=16000","data":crate::media::encode(&bytes)}}}));
            }
            (Provider::OpenAi, true) => {
                let bytes = self.input.upsample(pcm);
                if !bytes.is_empty() {
                    actions.send(json!({
                        "type": "session.input_audio.append",
                        "audio": crate::media::encode(&bytes),
                    }));
                }
            }
            (Provider::OpenAi, false) => {
                let bytes = self.input.upsample(pcm);
                self.command(VoiceCommand::Audio(bytes), actions)?;
            }
        }
        Ok(())
    }

    fn speak(
        &mut self,
        generation: u64,
        text: &str,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        if self.received_input
            || self.turn.generation != 0
            || generation == 0
            || text.trim().is_empty()
            || text.encode_utf16().count() > 2000
        {
            return Err(VoiceError::InvalidConfig);
        }
        self.turn.generation = generation;
        let text = format!(
            "Speak exactly the following reviewed statement, without additions: {}",
            json!(text)
        );
        match (self.provider, self.openai_live) {
            (Provider::Gemini, _) => actions.send(json!({"realtimeInput":{"text":text}})),
            (Provider::OpenAi, true) => {
                actions.send(json!({
                    "type": "session.commentary.append",
                    "delegation_id": Value::Null,
                    "content": text,
                }));
            }
            (Provider::OpenAi, false) => {
                self.requested = true;
                actions.send(json!({"type":"response.create","response":{"conversation":"none","input":[{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}]}}));
            }
        }
        Ok(())
    }

    fn start(&mut self, item: Option<String>) -> Result<(), VoiceError> {
        if !self.received_input {
            return Err(VoiceError::Protocol);
        }
        self.turn = Turn {
            started: true,
            input_id: item,
            ..Turn::default()
        };
        self.emit(Event::SpeechStarted)
    }

    fn transcript(&mut self, delta: &str, finalized: bool) -> Result<(), VoiceError> {
        if self.turn.finalized {
            return Ok(());
        }
        if !self.turn.started {
            self.start(None)?;
        }
        if self.turn.transcript.len() + delta.len() > 65536 {
            return Err(VoiceError::Protocol);
        }
        self.turn.transcript.push_str(delta);
        if self.turn.transcript.encode_utf16().count() > 16384 {
            return Err(VoiceError::Protocol);
        }
        self.turn.finalized = finalized;
        self.emit(Event::Transcript {
            text: self.turn.transcript.clone(),
            finalized,
        })
    }

    fn end(&mut self) -> Result<(), VoiceError> {
        let turn = std::mem::take(&mut self.turn);
        self.played = None;
        self.received_input = false;
        self.emit(Event::TurnEnd {
            generation: turn.generation,
        })
    }

    fn openai(
        &mut self,
        config: &VoiceConfig,
        message: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        let kind = message["type"].as_str().ok_or(VoiceError::Protocol)?;
        let item = message["item_id"].as_str();
        match kind {
            "input_audio_buffer.speech_started" => {
                if self.requested {
                    return Err(VoiceError::Closed);
                }
                if let Some(output_id) = self.played.take() {
                    self.command(
                        VoiceCommand::Interrupt {
                            output_id,
                            played_samples: 0,
                        },
                        actions,
                    )?;
                }
            }
            "input_audio_buffer.committed" => {
                if item.is_none() || item != self.turn.input_id.as_deref() {
                    return Ok(());
                }
                if !self.turn.finalized {
                    self.turn.committed = Some(message.clone());
                    return Ok(());
                }
                if self.turn.transcript.trim().is_empty() {
                    return Ok(());
                }
            }
            "conversation.item.input_audio_transcription.failed" => {
                return Err(VoiceError::Provider);
            }
            "conversation.item.input_audio_transcription.delta"
            | "conversation.item.input_audio_transcription.completed" => {
                if item.is_none() || item != self.turn.input_id.as_deref() || self.turn.finalized {
                    return Ok(());
                }
                let done = kind.ends_with(".completed");
                if done {
                    self.turn.transcript.clear();
                }
                let text = message[if done { "transcript" } else { "delta" }]
                    .as_str()
                    .ok_or(VoiceError::Protocol)?;
                self.transcript(text, done)?;
                if !done {
                    return Ok(());
                }
                if text.trim().is_empty() {
                    return self.end();
                }
                if let Some(commit) = self.turn.committed.take() {
                    self.protocol.receive(config, &commit, actions)?;
                }
                return Ok(());
            }
            "response.created" => {
                if !std::mem::take(&mut self.requested) || self.responding.is_some() {
                    return Err(VoiceError::Protocol);
                }
                self.responding = Some(
                    message["response"]["id"]
                        .as_str()
                        .ok_or(VoiceError::Protocol)?
                        .into(),
                );
            }
            "response.output_item.added" | "response.output_item.done"
                if message["item"]["type"] == "function_call" =>
            {
                return Err(VoiceError::Protocol);
            }
            _ => (),
        }
        self.protocol.receive(config, message, actions)
    }

    fn openai_live_msg(
        &mut self,
        config: &VoiceConfig,
        message: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        let kind = message["type"].as_str().ok_or(VoiceError::Protocol)?;
        match kind {
            "session.input_transcript.delta" => {
                let delta = message["delta"].as_str().ok_or(VoiceError::Protocol)?;
                if !delta.is_empty() {
                    self.transcript(delta, false)?;
                }
                return Ok(());
            }
            "session.delegation.created" => return Err(VoiceError::Protocol),
            _ => {}
        }
        self.protocol.receive(config, message, actions)
    }

    fn gemini(
        &mut self,
        config: &VoiceConfig,
        message: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        if message.get("toolCall").is_some() {
            return Err(VoiceError::Protocol);
        }
        let content = &message["serverContent"];
        if content["interrupted"] == true {
            self.turn = Turn::default();
            self.emit(Event::Interrupted)?;
        }
        if let Some(input) = content.get("inputTranscription")
            && !self.turn.input_finished
        {
            let text = input
                .get("text")
                .map_or(Ok(""), |v| v.as_str().ok_or(VoiceError::Protocol))?;
            let finished = input
                .get("finished")
                .map_or(Ok(false), |v| v.as_bool().ok_or(VoiceError::Protocol))?;
            self.transcript(text, finished && !self.gemini_translate)?;
            self.turn.input_finished = finished;
        }
        if self.gemini_translate
            && self.received_input
            && self.turn.generation == 0
            && !self.turn.output_finished
            && let Some(output) = content.get("outputTranscription")
        {
            let text = output
                .get("text")
                .map_or(Ok(""), |v| v.as_str().ok_or(VoiceError::Protocol))?;
            let finished = output
                .get("finished")
                .map_or(Ok(false), |v| v.as_bool().ok_or(VoiceError::Protocol))?;
            if !self.turn.started {
                self.start(None)?;
            }
            if self.turn.translated.len() + text.len() > 65536 {
                return Err(VoiceError::Protocol);
            }
            self.turn.translated.push_str(text);
            if self.turn.translated.encode_utf16().count() > 16384 {
                return Err(VoiceError::Protocol);
            }
            self.turn.output_finished = finished;
        }
        if self.gemini_translate
            && !self.turn.finalized
            && (content["turnComplete"] == true
                || (self.turn.input_finished && self.turn.output_finished))
        {
            let original = self.turn.transcript.trim();
            let translated = self.turn.translated.trim();
            if !translated.is_empty() {
                self.turn.finalized = true;
                self.emit(Event::Translation {
                    original: (!original.is_empty()).then(|| original.to_owned()),
                    text: translated.to_owned(),
                    target_language: config
                        .translation
                        .as_ref()
                        .map_or("en", |c| c.target_language_code.as_str())
                        .to_owned(),
                })?;
            } else if !original.is_empty() {
                self.turn.finalized = true;
                self.emit(Event::Transcript {
                    text: original.to_owned(),
                    finalized: true,
                })?;
            }
        }
        self.protocol.receive(config, message, actions)
    }
}

impl Protocol for Session {
    fn begin(&mut self, config: &VoiceConfig, actions: &mut Actions) -> Result<(), VoiceError> {
        self.protocol.begin(config, actions)?;
        if self.provider == Provider::Gemini {
            let setup = actions
                .outgoing
                .first_mut()
                .and_then(|m| m["setup"].as_object_mut())
                .ok_or(VoiceError::Protocol)?;
            setup.remove("tools");
            setup
                .entry("inputAudioTranscription".to_owned())
                .or_insert_with(|| json!({}));
        } else if self.openai_live
            && let Some(session) = actions
                .outgoing
                .first_mut()
                .and_then(|m| m["session"].as_object_mut())
        {
            session.remove("delegation");
        }
        Ok(())
    }
    fn ready(&self) -> bool {
        self.protocol.ready()
    }
    fn command(&mut self, command: VoiceCommand, actions: &mut Actions) -> Result<(), VoiceError> {
        self.protocol.command(command, actions)
    }
    fn receive(
        &mut self,
        config: &VoiceConfig,
        message: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        if !self.ready() {
            self.protocol.receive(config, message, actions)?;
            if !self.openai_live {
                for outgoing in &mut actions.outgoing {
                    if outgoing["type"] != "session.update" {
                        return Err(VoiceError::Protocol);
                    }
                    let update = &mut outgoing["session"];
                    update["tools"] = json!([]);
                    update["tool_choice"] = json!("none");
                    update["audio"]["input"]["transcription"] =
                        json!({"model":"gpt-4o-mini-transcribe"});
                }
            }
            return Ok(());
        }
        match (self.provider, self.openai_live) {
            (Provider::OpenAi, true) => self.openai_live_msg(config, message, actions)?,
            (Provider::OpenAi, false) => self.openai(config, message, actions)?,
            (Provider::Gemini, _) => self.gemini(config, message, actions)?,
        }
        if actions
            .outgoing
            .iter()
            .any(|v| v["type"] == "response.create")
        {
            self.requested = true;
        }
        let mut samples = Vec::new();
        for event in actions.events.drain(..) {
            match event {
                VoiceEvent::SpeechStarted => {
                    self.start(message["item_id"].as_str().map(str::to_owned))?
                }
                VoiceEvent::Audio { output_id, pcm } => {
                    self.played = Some(output_id);
                    if samples.len() + pcm.len() / 2 > 48_000 {
                        return Err(VoiceError::Backpressure);
                    }
                    samples.extend(
                        pcm.as_chunks::<2>()
                            .0
                            .iter()
                            .copied()
                            .map(i16::from_le_bytes),
                    );
                }
                VoiceEvent::ToolCall(_)
                | VoiceEvent::ToolCancelled { .. }
                | VoiceEvent::SampleDone => {
                    return Err(VoiceError::Protocol);
                }
                VoiceEvent::Closed(_) | VoiceEvent::Error(_) => return Err(VoiceError::Closed),
                VoiceEvent::OutputInterrupted { .. }
                | VoiceEvent::SpeechEnded
                | VoiceEvent::Usage(_) => (),
            }
        }
        if !samples.is_empty() {
            self.emit(Event::Audio {
                generation: self.turn.generation,
                pcm: samples,
            })?;
        }
        if self.provider == Provider::Gemini && message["serverContent"]["turnComplete"] == true {
            self.end()?;
        }
        if self.openai_live
            && matches!(
                message["type"].as_str(),
                Some("session.output_audio.done" | "session.output_transcript.done")
            )
        {
            if !self.turn.finalized && !self.turn.transcript.trim().is_empty() {
                self.turn.finalized = true;
                self.emit(Event::Transcript {
                    text: self.turn.transcript.clone(),
                    finalized: true,
                })?;
            }
            self.end()?;
        }
        if self.provider == Provider::OpenAi
            && !self.openai_live
            && message["type"] == "response.done"
            && self.responding.as_deref() == message["response"]["id"].as_str()
        {
            self.responding = None;
            if !self.requested && (!self.turn.started || self.turn.finalized) {
                self.end()?;
            }
        }
        Ok(())
    }
}
