use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};

use super::{
    FRAME_BYTES, VoiceClose, VoiceCommand, VoiceConfig, VoiceError, VoiceEvent, VoiceToolResult,
    VoiceUsage,
    wire::{
        Actions, OutputPcm, Protocol, decode_pcm, parse_tool, tool_definitions, tool_outcome,
        valid_id,
    },
};

const MAX_SESSION_CALLS: usize = 16_384;
const MAX_PENDING_CALLS: usize = 128;

#[derive(Default)]
pub(super) struct State {
    ready: bool,
    muted: bool,
    input_open: bool,
    output: Option<Output>,
    next_output: u64,
    suppress_turn: bool,
    pcm: OutputPcm,
    pending: BTreeMap<String, String>,
    calls: HashSet<String>,
}

struct Output {
    id: String,
    turn_complete: bool,
    interrupted: bool,
}

impl State {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn end_input(&mut self, actions: &mut Actions) {
        if std::mem::take(&mut self.input_open) {
            actions.send(json!({"realtimeInput":{"audioStreamEnd":true}}));
        }
    }

    fn interrupt(&mut self, actions: &mut Actions) {
        if let Some(output) = self.output.as_mut().filter(|output| !output.interrupted) {
            output.interrupted = true;
            actions.emit(VoiceEvent::OutputInterrupted {
                output_id: output.id.clone(),
            });
        }
        self.pcm.clear();
        for (call_id, _) in std::mem::take(&mut self.pending) {
            actions.emit(VoiceEvent::ToolCancelled { call_id });
        }
    }

    fn server_content(&mut self, content: &Value, actions: &mut Actions) -> Result<(), VoiceError> {
        let interrupted = flag(content, "interrupted")?;
        let generation_complete = flag(content, "generationComplete")?;
        let turn_complete = flag(content, "turnComplete")?;
        if interrupted {
            self.suppress_turn = true;
            self.interrupt(actions);
        }
        if !self.suppress_turn {
            if let Some(turn) = content.get("modelTurn") {
                let parts = turn["parts"].as_array().ok_or(VoiceError::Protocol)?;
                for part in parts {
                    if !part.is_object() {
                        return Err(VoiceError::Protocol);
                    }
                    if let Some(blob) = part.get("inlineData") {
                        self.audio(blob, actions)?;
                    }
                }
            }
            if (generation_complete || turn_complete)
                && let Some(output) = self.output.as_ref().filter(|output| !output.turn_complete)
            {
                self.pcm.finish(&output.id, actions)?;
            }
        }
        if turn_complete {
            self.suppress_turn = false;
            if let Some(output) = self.output.as_mut() {
                output.turn_complete = true;
            }
        }
        Ok(())
    }

    fn audio(&mut self, blob: &Value, actions: &mut Actions) -> Result<(), VoiceError> {
        let mime = blob["mimeType"].as_str().ok_or(VoiceError::Protocol)?;
        if !pcm_24k(mime) {
            return Err(VoiceError::Protocol);
        }
        let pcm = decode_pcm(blob["data"].as_str().ok_or(VoiceError::Protocol)?)?;
        if pcm.is_empty() {
            return Ok(());
        }
        if self
            .output
            .as_ref()
            .is_none_or(|output| output.turn_complete)
        {
            self.next_output = self
                .next_output
                .checked_add(1)
                .ok_or(VoiceError::Protocol)?;
            self.output = Some(Output {
                id: format!("gemini-output-{}", self.next_output),
                turn_complete: false,
                interrupted: false,
            });
            self.pcm.clear();
        }
        let output = self.output.as_ref().ok_or(VoiceError::Protocol)?;
        self.pcm.push(&output.id, &pcm, actions)
    }

    fn tool_calls(&mut self, message: &Value, actions: &mut Actions) -> Result<(), VoiceError> {
        let calls = message["functionCalls"]
            .as_array()
            .ok_or(VoiceError::Protocol)?;
        if calls.is_empty()
            || self.calls.len() + calls.len() > MAX_SESSION_CALLS
            || self.pending.len() + calls.len() > MAX_PENDING_CALLS
        {
            return Err(VoiceError::Protocol);
        }
        for call in calls {
            let id = call["id"].as_str().ok_or(VoiceError::Protocol)?;
            let name = call["name"].as_str().ok_or(VoiceError::Protocol)?;
            let proposal = parse_tool(id, name, &call["args"])?;
            if !self.calls.insert(id.into()) {
                return Err(VoiceError::Protocol);
            }
            if !self.suppress_turn {
                self.pending.insert(id.into(), name.into());
                actions.emit(VoiceEvent::ToolCall(proposal));
            }
        }
        Ok(())
    }

    fn cancel_calls(&mut self, message: &Value, actions: &mut Actions) -> Result<(), VoiceError> {
        for id in message["ids"].as_array().ok_or(VoiceError::Protocol)? {
            let id = id
                .as_str()
                .filter(|id| valid_id(id))
                .ok_or(VoiceError::Protocol)?;
            if self.pending.remove(id).is_some() {
                actions.emit(VoiceEvent::ToolCancelled { call_id: id.into() });
            }
        }
        Ok(())
    }

    fn tool_result(
        &mut self,
        result: VoiceToolResult,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        let response = tool_outcome(&result.outcome)?;
        let name = self
            .pending
            .remove(&result.call_id)
            .ok_or(VoiceError::InvalidToolResult)?;
        actions.send(json!({"toolResponse":{"functionResponses":[{
            "id":result.call_id, "name":name, "response":response
        }]}}));
        Ok(())
    }
}

impl Protocol for State {
    fn begin(&mut self, config: &VoiceConfig, actions: &mut Actions) -> Result<(), VoiceError> {
        let model = config
            .model
            .strip_prefix("models/")
            .unwrap_or(&config.model);
        let translate = model == "gemini-4-live-translate" || config.translation.is_some();
        if translate && (config.gemini_async_tools || config.sample.is_some()) {
            return Err(VoiceError::InvalidConfig);
        }
        let behavior = match (model, config.gemini_async_tools) {
            ("gemini-4-live" | "gemini-3.8-live", false) => Some("BLOCKING"),
            ("gemini-3.8-live-extended-thinking", false) => return Err(VoiceError::InvalidConfig),
            (
                "gemini-4-live"
                | "gemini-3.8-live"
                | "gemini-3.8-live-extended-thinking"
                | "gemini-2.5-flash-native-audio-preview-12-2025",
                true,
            ) => Some("NON_BLOCKING"),
            (_, true) => return Err(VoiceError::InvalidConfig),
            (_, false) => None,
        };
        let mut setup = json!({
            "model":format!("models/{model}"),
            "generationConfig":{"responseModalities":["AUDIO"]},
        });
        if translate {
            let target = config
                .translation
                .as_ref()
                .map_or("en", |t| t.target_language_code.as_str());
            let echo = config
                .translation
                .as_ref()
                .is_some_and(|t| t.echo_target_language);
            setup["generationConfig"]["translationConfig"] = json!({
                "targetLanguageCode": target,
                "echoTargetLanguage": echo,
            });
            setup["inputAudioTranscription"] = json!({});
            setup["outputAudioTranscription"] = json!({});
        } else if config.sample.is_none() {
            let declarations = tool_definitions().into_iter().map(|tool| {
                let mut declaration = json!({
                    "name":tool["name"], "description":tool["description"], "parametersJsonSchema":tool["parameters"],
                });
                if let Some(behavior) = behavior {
                    declaration["behavior"] = json!(behavior);
                }
                declaration
            }).collect::<Vec<_>>();
            setup["realtimeInputConfig"] = json!({
                "automaticActivityDetection":{"disabled":false},
                "activityHandling":"START_OF_ACTIVITY_INTERRUPTS"
            });
            setup["tools"] = json!([{"functionDeclarations":declarations}]);
        }
        if let Some(instructions) = &config.instructions {
            setup["systemInstruction"] = json!({"parts":[{"text":instructions}]});
        }
        if let Some(voice) = &config.voice {
            setup["generationConfig"]["speechConfig"]["voiceConfig"] =
                json!({"prebuiltVoiceConfig":{"voiceName":voice}});
        }
        if !translate && let Some(language) = &config.language {
            setup["generationConfig"]["speechConfig"]["languageCode"] = json!(language);
        }
        actions.send(json!({"setup":setup}));
        Ok(())
    }

    fn ready(&self) -> bool {
        self.ready
    }

    fn receive(
        &mut self,
        config: &VoiceConfig,
        message: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        if !message.is_object() {
            return Err(VoiceError::Protocol);
        }
        if message.get("error").is_some() {
            return Err(VoiceError::Provider);
        }
        let mut kind = None;
        for key in [
            "setupComplete",
            "serverContent",
            "toolCall",
            "toolCallCancellation",
            "goAway",
            "sessionResumptionUpdate",
        ] {
            if let Some(value) = message.get(key)
                && (!value.is_object() || kind.replace((key, value)).is_some())
            {
                return Err(VoiceError::Protocol);
            }
        }
        if !self.ready {
            if !matches!(kind, Some(("setupComplete", _))) {
                return Err(VoiceError::Protocol);
            }
            self.ready = true;
            if let Some(sample) = &config.sample {
                actions.send(json!({"clientContent":{
                    "turns":[{"role":"user","parts":[{"text":sample}]}],"turnComplete":true
                }}));
            }
            return Ok(());
        }
        if let Some(activity) = message.get("voiceActivity") {
            match activity["type"].as_str().ok_or(VoiceError::Protocol)? {
                "ACTIVITY_START" => actions.emit(VoiceEvent::SpeechStarted),
                "ACTIVITY_END" => actions.emit(VoiceEvent::SpeechEnded),
                _ => {}
            }
        }
        match kind {
            Some(("setupComplete", _)) => return Err(VoiceError::Protocol),
            Some(("serverContent", value)) => {
                self.server_content(value, actions)?;
                if config.sample.is_some() && flag(value, "turnComplete")? {
                    actions.emit(VoiceEvent::SampleDone);
                }
            }
            Some(("toolCall", value)) => self.tool_calls(value, actions)?,
            Some(("toolCallCancellation", value)) => self.cancel_calls(value, actions)?,
            Some(("goAway", _)) => {
                self.pending.clear();
                self.pcm.clear();
                actions.close(VoiceClose::ProviderGoingAway);
            }
            _ => {}
        }
        if let Some(metadata) = message.get("usageMetadata") {
            let usage = usage(metadata)?;
            if usage != VoiceUsage::default() {
                actions.emit(VoiceEvent::Usage(usage));
            }
        }
        Ok(())
    }

    fn command(&mut self, command: VoiceCommand, actions: &mut Actions) -> Result<(), VoiceError> {
        match command {
            VoiceCommand::Audio(frame) => {
                if frame.len() != FRAME_BYTES {
                    return Err(VoiceError::InvalidAudio);
                }
                if !self.muted {
                    actions.send(json!({"realtimeInput":{"audio":{
                        "mimeType":"audio/pcm;rate=16000", "data":crate::media::encode(&resample(&frame)),
                    }}}));
                    self.input_open = true;
                }
            }
            VoiceCommand::EndInput => self.end_input(actions),
            VoiceCommand::Mute(muted) => {
                self.muted = muted;
                if muted {
                    self.end_input(actions);
                }
            }
            VoiceCommand::Interrupt {
                output_id,
                played_samples,
            } => {
                if let Some(output) = self
                    .output
                    .as_ref()
                    .filter(|output| output.id == output_id && !output.interrupted)
                {
                    if played_samples > self.pcm.sent_samples() {
                        return Err(VoiceError::InvalidAudio);
                    }
                    self.suppress_turn = !output.turn_complete;
                    self.interrupt(actions);
                }
            }
            VoiceCommand::ToolResult(result) => self.tool_result(result, actions)?,
            VoiceCommand::Close => actions.close(VoiceClose::Client),
        }
        Ok(())
    }
}

fn resample(frame: &[u8]) -> Vec<u8> {
    let mut pcm = Vec::with_capacity(FRAME_BYTES * 2 / 3);
    for triple in frame.as_chunks::<6>().0 {
        let a = i32::from(i16::from_le_bytes([triple[0], triple[1]]));
        let b = i32::from(i16::from_le_bytes([triple[2], triple[3]]));
        let c = i32::from(i16::from_le_bytes([triple[4], triple[5]]));
        pcm.extend_from_slice(&(((2 * a + b) / 3) as i16).to_le_bytes());
        pcm.extend_from_slice(&(((b + 2 * c) / 3) as i16).to_le_bytes());
    }
    pcm
}

fn pcm_24k(mime: &str) -> bool {
    let mut parts = mime.split(';').map(str::trim);
    if !parts
        .next()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("audio/pcm"))
    {
        return false;
    }
    let mut rate = false;
    let mut channels = false;
    for param in parts {
        match param
            .split_once('=')
            .map(|(key, value)| (key.trim(), value.trim()))
        {
            Some(("rate", "24000")) if !rate => rate = true,
            Some(("channels", "1")) if !channels => channels = true,
            _ => return false,
        }
    }
    true
}

fn flag(message: &Value, name: &str) -> Result<bool, VoiceError> {
    message.get(name).map_or(Ok(false), |value| {
        value.as_bool().ok_or(VoiceError::Protocol)
    })
}

fn usage(metadata: &Value) -> Result<VoiceUsage, VoiceError> {
    if !metadata.is_object() {
        return Err(VoiceError::Protocol);
    }
    let count = |name| {
        metadata
            .get(name)
            .map(|n| n.as_u64().ok_or(VoiceError::Protocol))
            .transpose()
    };
    let audio_count = |name| -> Result<Option<u64>, VoiceError> {
        let Some(details) = metadata.get(name) else {
            return Ok(None);
        };
        let mut count: Option<u64> = None;
        for detail in details.as_array().ok_or(VoiceError::Protocol)? {
            if detail["modality"] == "AUDIO" {
                let audio = detail["tokenCount"].as_u64().ok_or(VoiceError::Protocol)?;
                count = Some(
                    count
                        .unwrap_or(0)
                        .checked_add(audio)
                        .ok_or(VoiceError::Protocol)?,
                );
            }
        }
        Ok(count)
    };
    Ok(VoiceUsage {
        input_tokens: count("promptTokenCount")?,
        output_tokens: count("responseTokenCount")?,
        total_tokens: count("totalTokenCount")?,
        cached_input_tokens: count("cachedContentTokenCount")?,
        input_audio_tokens: audio_count("promptTokensDetails")?,
        output_audio_tokens: audio_count("responseTokensDetails")?,
    })
}
