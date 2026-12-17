use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde_json::{Value, json};

use super::wire::{
    Actions, OutputPcm, Protocol, decode_pcm, parse_tool, tool_definitions, tool_outcome, valid_id,
};
use super::{
    PCM_RATE, VoiceClose, VoiceCommand, VoiceConfig, VoiceError, VoiceEvent, VoiceToolCall,
    VoiceToolOutcome, VoiceToolRejection, VoiceToolResult, VoiceUsage,
};

const MAX_SESSION_IDS: usize = 16_384;
const MAX_OUTPUT_ITEMS: u64 = 64;
const MAX_ARGUMENTS_BYTES: usize = 32 * 1024;

#[derive(Default)]
pub(super) struct State {
    setup: Setup,
    muted: bool,
    buffered_input: bool,
    committing: bool,
    speech: Option<Speech>,
    response_needed: bool,
    response_requested: bool,
    active: Option<Response>,
    playback: Option<Playback>,
    staged_playback: Option<Playback>,
    responses: HashSet<String>,
    cancelled_responses: HashSet<String>,
    input_items: HashSet<String>,
    calls: HashSet<String>,
    pending_response: Option<String>,
    pending_calls: BTreeSet<String>,
}

#[derive(Default)]
enum Setup {
    #[default]
    AwaitCreated,
    AwaitUpdated(String),
    Ready,
}

struct Speech {
    item: String,
    active: bool,
}

struct Response {
    id: String,
    speech_barged_in: bool,
    interrupted: bool,
    truncated: bool,
    invalid_function_item: bool,
    function_items: BTreeMap<u64, Option<FunctionItem>>,
}

struct Playback {
    response: String,
    item: String,
    output_index: u64,
    done: bool,
    pcm: OutputPcm,
}

#[derive(PartialEq, Eq)]
struct FunctionItem {
    id: String,
    call_id: String,
    name: String,
    arguments: String,
}

impl FunctionItem {
    fn completed(item: &Value) -> Result<Self, VoiceError> {
        if item["type"] != "function_call" || item["status"] != "completed" {
            return Err(VoiceError::Protocol);
        }
        let name = id(item, "name")?;
        let arguments = string(item, "arguments")?;
        if arguments.len() > MAX_ARGUMENTS_BYTES {
            return Err(VoiceError::Protocol);
        }
        Ok(Self {
            id: id(item, "id")?.into(),
            call_id: id(item, "call_id")?.into(),
            name: name.into(),
            arguments: arguments.into(),
        })
    }

    fn proposal(&self) -> Result<VoiceToolCall, VoiceError> {
        let args = serde_json::from_str(&self.arguments).map_err(|_| VoiceError::Protocol)?;
        parse_tool(&self.call_id, &self.name, &args)
    }
}

impl State {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn configure(
        &mut self,
        config: &VoiceConfig,
        message: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        let session = &message["session"];
        match (&self.setup, message["type"].as_str()) {
            (Setup::AwaitCreated, Some("session.created")) => {
                let session_id = id(session, "id")?;
                if session["type"] != "realtime" {
                    return Err(VoiceError::Protocol);
                }
                let format = json!({"type":"audio/pcm", "rate":PCM_RATE});
                let mut update = json!({
                    "type":"realtime",
                    "output_modalities":["audio"],
                    "audio":{
                        "input":{"format":format,"turn_detection":{
                            "type":"server_vad","create_response":false,"interrupt_response":false
                        }},
                        "output":{"format":format}
                    },
                    "tools":tool_definitions(),
                    "tool_choice":"auto"
                });
                if config.sample.is_some() {
                    let session = update.as_object_mut().ok_or(VoiceError::Protocol)?;
                    session.remove("tools");
                    session.remove("tool_choice");
                    update["audio"]["input"]["turn_detection"] = Value::Null;
                }
                if let Some(speed) = config.speed_percent {
                    update["audio"]["output"]["speed"] = json!(f64::from(speed) / 100.0);
                }
                if let Some(instructions) = &config.instructions {
                    update["instructions"] = json!(instructions);
                }
                if let Some(voice) = &config.voice {
                    update["audio"]["output"]["voice"] = json!(voice);
                }
                actions.send(json!({"type":"session.update","session":update}));
                self.setup = Setup::AwaitUpdated(session_id.into());
            }
            (Setup::AwaitUpdated(expected), Some("session.updated")) => {
                if id(session, "id")? != expected || session["type"] != "realtime" {
                    return Err(VoiceError::Protocol);
                }
                self.setup = Setup::Ready;
                if let Some(sample) = &config.sample {
                    actions.send(json!({"type":"conversation.item.create","item":{
                        "type":"message","role":"user","content":[{"type":"input_text","text":sample}]
                    }}));
                    self.response_requested = true;
                    actions.send(json!({"type":"response.create"}));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn request_response(&mut self, actions: &mut Actions) {
        if self.response_needed
            && !self.response_requested
            && self.active.is_none()
            && self.pending_calls.is_empty()
            && !self.speech.as_ref().is_some_and(|speech| speech.active)
        {
            self.response_needed = false;
            self.response_requested = true;
            actions.send(json!({"type":"response.create"}));
        }
    }

    fn speech_started(&mut self, message: &Value, actions: &mut Actions) -> Result<(), VoiceError> {
        let item = id(message, "item_id")?;
        if self.input_items.contains(item)
            || self
                .speech
                .as_ref()
                .is_some_and(|speech| speech.item == item)
        {
            return Ok(());
        }
        self.speech = Some(Speech {
            item: item.into(),
            active: true,
        });
        actions.emit(VoiceEvent::SpeechStarted);
        self.revoke_pending(actions)?;
        if let Some(active) = &mut self.active {
            active.speech_barged_in = true;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|active| !active.interrupted && !self.playback_belongs_to(&active.id))
        {
            self.interrupt_active(0, actions);
        }
        Ok(())
    }

    fn speech_stopped(&mut self, message: &Value, actions: &mut Actions) -> Result<(), VoiceError> {
        let item = id(message, "item_id")?;
        self.end_speech(item, actions);
        self.request_response(actions);
        Ok(())
    }

    fn end_speech(&mut self, item: &str, actions: &mut Actions) {
        if let Some(speech) = self
            .speech
            .as_mut()
            .filter(|speech| speech.item == item && speech.active)
        {
            speech.active = false;
            actions.emit(VoiceEvent::SpeechEnded);
        }
    }

    fn input_committed(
        &mut self,
        message: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        let item = id(message, "item_id")?;
        if !remember(&mut self.input_items, item)? {
            return Ok(());
        }
        if !self.committing {
            self.buffered_input = false;
        }
        self.committing = false;
        self.end_speech(item, actions);
        self.response_needed = true;
        self.request_response(actions);
        Ok(())
    }

    fn response_created(
        &mut self,
        message: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        let response = id(&message["response"], "id")?;
        if !remember(&mut self.responses, response)?
            || self.active.is_some()
            || !self.pending_calls.is_empty()
        {
            return Ok(());
        }
        self.response_requested = false;
        let speech_barged_in = self.speech.as_ref().is_some_and(|speech| speech.active);
        self.active = Some(Response {
            id: response.into(),
            speech_barged_in,
            interrupted: false,
            truncated: false,
            invalid_function_item: false,
            function_items: BTreeMap::new(),
        });
        if speech_barged_in {
            self.interrupt_active(0, actions);
        }
        Ok(())
    }

    fn active_frame(&self, message: &Value) -> bool {
        self.active.as_ref().is_some_and(|active| {
            !active.interrupted && message["response_id"].as_str() == Some(active.id.as_str())
        })
    }

    fn playback_belongs_to(&self, response: &str) -> bool {
        self.playback
            .as_ref()
            .is_some_and(|playback| playback.response == response)
    }

    fn audio(
        &mut self,
        message: &Value,
        done: bool,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        if !self.active_frame(message) || index(message, "content_index")? != 0 {
            return Ok(());
        }
        let item = id(message, "item_id")?;
        let output_index = index(message, "output_index")?;
        let response = id(message, "response_id")?;
        let playback = if self.playback_belongs_to(response) {
            &mut self.playback
        } else {
            &mut self.staged_playback
        };
        if done && playback.is_none() {
            return Ok(());
        }
        let playback = playback.get_or_insert_with(|| Playback {
            response: response.into(),
            item: item.into(),
            output_index,
            done: false,
            pcm: OutputPcm::default(),
        });
        if playback.item != item || playback.output_index != output_index || playback.done {
            return Ok(());
        }
        if done {
            playback.done = true;
            playback.pcm.finish(item, actions)?;
        } else {
            let pcm = decode_pcm(string(message, "delta")?)?;
            playback.pcm.push(item, &pcm, actions)?;
        }
        self.promote_playback();
        Ok(())
    }

    fn promote_playback(&mut self) {
        if let Some(playback) = self
            .staged_playback
            .take_if(|playback| playback.pcm.sent_samples() > 0)
        {
            self.playback = Some(playback);
        }
    }

    fn interrupt_active(&mut self, played_samples: u64, actions: &mut Actions) {
        if let Some(response) = self
            .active
            .as_mut()
            .filter(|response| !response.interrupted)
        {
            response.interrupted = true;
            response.truncated = self
                .playback
                .as_ref()
                .is_some_and(|playback| playback.response == response.id);
            let unheard_item = self.staged_playback.take().map(|playback| playback.item);
            response.function_items.clear();
            self.cancelled_responses.insert(response.id.clone());
            actions.send(json!({"type":"response.cancel","response_id":response.id,
                "event_id":format!("cancel_{}",response.id)}));
            if response.truncated {
                self.truncate_playback(played_samples, actions);
            } else if let Some(unheard_item) = unheard_item {
                response.truncated = true;
                truncate(actions, &unheard_item, 0);
            }
        }
    }

    fn truncate_playback(&mut self, played_samples: u64, actions: &mut Actions) {
        if let Some(playback) = self.playback.take() {
            truncate(actions, &playback.item, played_samples);
            actions.emit(VoiceEvent::OutputInterrupted {
                output_id: playback.item,
            });
        }
    }

    fn output_item_done(&mut self, message: &Value) -> Result<(), VoiceError> {
        if !self.active_frame(message) || message["item"]["type"] != "function_call" {
            return Ok(());
        }
        let part = index(message, "output_index")?;
        if part >= MAX_OUTPUT_ITEMS {
            return Err(VoiceError::Protocol);
        }
        if let Some(response) = &mut self.active {
            let item = &message["item"];
            let item = if item["status"] == "incomplete" {
                None
            } else {
                match FunctionItem::completed(item) {
                    Ok(item) => Some(item),
                    Err(_) => {
                        response.invalid_function_item = true;
                        return Ok(());
                    }
                }
            };
            match response.function_items.entry(part) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(item);
                }
                std::collections::btree_map::Entry::Occupied(entry) if entry.get() != &item => {
                    response.invalid_function_item = true;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn complete_tools(
        &mut self,
        response: &Response,
        output: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        let items = output.as_array().ok_or(VoiceError::Protocol)?;
        if response.invalid_function_item || items.len() > MAX_OUTPUT_ITEMS as usize {
            return Err(VoiceError::Protocol);
        }
        let mut calls = Vec::new();
        let mut batch = HashSet::new();
        for (index, item) in items.iter().enumerate() {
            if item["type"] != "function_call" || item["status"] == "incomplete" {
                continue;
            }
            let function = FunctionItem::completed(item)?;
            if response
                .function_items
                .get(&(index as u64))
                .is_some_and(|staged| staged.as_ref() != Some(&function))
                || self.calls.contains(&function.call_id)
                || !batch.insert(function.call_id.clone())
            {
                return Err(VoiceError::Protocol);
            }
            calls.push(function.proposal()?);
        }
        if response.function_items.iter().any(|(index, item)| {
            item.as_ref().is_some_and(|item| {
                items.get(*index as usize).is_none_or(|terminal| {
                    terminal["type"] != "function_call"
                        || terminal["id"].as_str() != Some(item.id.as_str())
                })
            })
        }) || self.calls.len() + batch.len() > MAX_SESSION_IDS
        {
            return Err(VoiceError::Protocol);
        }
        self.calls.extend(batch);
        if response.speech_barged_in {
            if !calls.is_empty() {
                let output = interrupted_outcome()?;
                for call in calls {
                    send_tool_output(actions, &call.call_id, &output);
                }
            }
            return Ok(());
        }
        if !calls.is_empty() {
            self.pending_response = Some(response.id.clone());
        }
        for call in calls {
            self.pending_calls.insert(call.call_id.clone());
            actions.emit(VoiceEvent::ToolCall(call));
        }
        Ok(())
    }

    fn response_done(&mut self, message: &Value, actions: &mut Actions) -> Result<(), VoiceError> {
        let end = &message["response"];
        let response_id = id(end, "id")?;
        let Some(response) = self.active.take_if(|response| response.id == response_id) else {
            return Ok(());
        };
        let status = string(end, "status")?;
        if status == "failed" {
            return Err(VoiceError::Provider);
        }
        if response.interrupted && !response.truncated {
            Self::truncate_unheard(&end["output"], actions)?;
        } else if status == "completed" && !response.interrupted {
            self.complete_tools(&response, &end["output"], actions)?;
            let playback = if self.playback_belongs_to(response_id) {
                &mut self.playback
            } else {
                &mut self.staged_playback
            };
            if let Some(playback) = playback {
                playback.pcm.finish(&playback.item, actions)?;
                playback.done = true;
            }
            self.promote_playback();
        } else if let Some(playback) = self
            .playback
            .take_if(|playback| playback.response == response_id)
        {
            actions.emit(VoiceEvent::OutputInterrupted {
                output_id: playback.item,
            });
        }
        self.staged_playback = None;
        if let Some(usage) = usage(&end["usage"]) {
            actions.emit(VoiceEvent::Usage(usage));
        }
        match status {
            "completed" | "incomplete" | "cancelled" => {}
            _ => return Err(VoiceError::Protocol),
        }
        self.request_response(actions);
        Ok(())
    }

    fn truncate_unheard(output: &Value, actions: &mut Actions) -> Result<(), VoiceError> {
        let Some(items) = output.as_array() else {
            return Ok(());
        };
        if let Some(item) = items.iter().find(|item| {
            item["type"] == "message"
                && item["role"] == "assistant"
                && item["content"][0]["type"] == "output_audio"
        }) {
            truncate(actions, id(item, "id")?, 0);
        }
        Ok(())
    }

    fn tool_result(
        &mut self,
        result: VoiceToolResult,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        if !self.pending_calls.contains(&result.call_id) {
            return Err(VoiceError::InvalidToolResult);
        }
        let output = tool_outcome(&result.outcome)?;
        self.pending_calls.remove(&result.call_id);
        send_tool_output(actions, &result.call_id, &output.to_string());
        if self.pending_calls.is_empty() {
            self.pending_response = None;
            self.response_needed = true;
            self.request_response(actions);
        }
        Ok(())
    }

    fn revoke_pending(&mut self, actions: &mut Actions) -> Result<(), VoiceError> {
        if !self.pending_calls.is_empty() {
            let output = interrupted_outcome()?;
            for call_id in std::mem::take(&mut self.pending_calls) {
                send_tool_output(actions, &call_id, &output);
                actions.emit(VoiceEvent::ToolCancelled { call_id });
            }
            self.pending_response = None;
        }
        Ok(())
    }

    fn provider_error(&mut self, message: &Value) -> Result<(), VoiceError> {
        let error = &message["error"];
        let code = error["code"].as_str();
        if self.ready() {
            match code {
                Some("response_cancel_not_active")
                    if error["event_id"].as_str().is_some_and(|event_id| {
                        event_id
                            .strip_prefix("cancel_")
                            .is_some_and(|id| self.cancelled_responses.remove(id))
                    }) =>
                {
                    return Ok(());
                }
                Some("input_audio_buffer_commit_empty") if self.committing => {
                    self.committing = false;
                    return Ok(());
                }
                _ => {}
            }
        }
        if code == Some("invalid_api_key") || error["type"] == "authentication_error" {
            return Err(VoiceError::Authentication);
        }
        Err(VoiceError::Provider)
    }
}

impl Protocol for State {
    fn begin(&mut self, _: &VoiceConfig, _: &mut Actions) -> Result<(), VoiceError> {
        Ok(())
    }

    fn ready(&self) -> bool {
        matches!(self.setup, Setup::Ready)
    }

    fn receive(
        &mut self,
        config: &VoiceConfig,
        message: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        let event = string(message, "type")?;
        if event == "error" {
            return self.provider_error(message);
        }
        if !self.ready() {
            return self.configure(config, message, actions);
        }
        match event {
            "input_audio_buffer.speech_started" => self.speech_started(message, actions),
            "input_audio_buffer.speech_stopped" => self.speech_stopped(message, actions),
            "input_audio_buffer.committed" => self.input_committed(message, actions),
            "response.created" => self.response_created(message, actions),
            "response.output_audio.delta" => self.audio(message, false, actions),
            "response.output_audio.done" => self.audio(message, true, actions),
            "response.output_item.done" => self.output_item_done(message),
            "response.done" => {
                let answering = self.active.is_some();
                self.response_done(message, actions)?;
                if config.sample.is_some() && answering && self.active.is_none() {
                    actions.emit(VoiceEvent::SampleDone);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn command(&mut self, command: VoiceCommand, actions: &mut Actions) -> Result<(), VoiceError> {
        match command {
            VoiceCommand::Audio(pcm) if !self.muted && !pcm.is_empty() => {
                self.buffered_input = true;
                actions.send(
                    json!({"type":"input_audio_buffer.append","audio":crate::media::encode(&pcm)}),
                );
            }
            VoiceCommand::Audio(_) => {}
            VoiceCommand::Mute(muted) => self.muted = muted,
            VoiceCommand::EndInput if self.buffered_input && !self.committing => {
                self.buffered_input = false;
                self.committing = true;
                actions.send(json!({"type":"input_audio_buffer.commit"}));
            }
            VoiceCommand::EndInput => {}
            VoiceCommand::Interrupt {
                output_id,
                played_samples,
            } => {
                if let Some(playback) = &self.playback
                    && playback.item == output_id
                {
                    if played_samples > playback.pcm.sent_samples() {
                        return Err(VoiceError::InvalidAudio);
                    }
                    let revoke_pending =
                        self.pending_response.as_deref() == Some(playback.response.as_str());
                    if self
                        .active
                        .as_ref()
                        .is_some_and(|active| active.id == playback.response)
                    {
                        self.interrupt_active(played_samples, actions);
                    } else {
                        self.truncate_playback(played_samples, actions);
                    }
                    if revoke_pending {
                        self.revoke_pending(actions)?;
                    }
                }
            }
            VoiceCommand::ToolResult(result) => self.tool_result(result, actions)?,
            VoiceCommand::Close => actions.close(VoiceClose::Client),
        }
        Ok(())
    }
}

fn send_tool_output(actions: &mut Actions, call_id: &str, output: &str) {
    actions.send(json!({"type":"conversation.item.create","item":{
        "type":"function_call_output","call_id":call_id,"output":output
    }}));
}

fn truncate(actions: &mut Actions, item: &str, samples: u64) {
    actions.send(
        json!({"type":"conversation.item.truncate","item_id":item,"content_index":0,
        "audio_end_ms":samples / u64::from(PCM_RATE / 1_000)}),
    );
}

fn interrupted_outcome() -> Result<String, VoiceError> {
    Ok(tool_outcome(&VoiceToolOutcome::Rejected {
        reason: VoiceToolRejection::Interrupted,
    })?
    .to_string())
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str, VoiceError> {
    value[key].as_str().ok_or(VoiceError::Protocol)
}

fn id<'a>(value: &'a Value, key: &str) -> Result<&'a str, VoiceError> {
    let id = string(value, key)?;
    valid_id(id).then_some(id).ok_or(VoiceError::Protocol)
}

fn index(value: &Value, key: &str) -> Result<u64, VoiceError> {
    value[key].as_u64().ok_or(VoiceError::Protocol)
}

fn remember(ids: &mut HashSet<String>, id: &str) -> Result<bool, VoiceError> {
    if ids.contains(id) {
        return Ok(false);
    }
    if ids.len() >= MAX_SESSION_IDS {
        return Err(VoiceError::Protocol);
    }
    Ok(ids.insert(id.into()))
}

fn usage(value: &Value) -> Option<VoiceUsage> {
    let usage = VoiceUsage {
        input_tokens: value["input_tokens"].as_u64(),
        output_tokens: value["output_tokens"].as_u64(),
        total_tokens: value["total_tokens"].as_u64(),
        cached_input_tokens: value["input_token_details"]["cached_tokens"].as_u64(),
        input_audio_tokens: value["input_token_details"]["audio_tokens"].as_u64(),
        output_audio_tokens: value["output_token_details"]["audio_tokens"].as_u64(),
    };
    (usage != VoiceUsage::default()).then_some(usage)
}
