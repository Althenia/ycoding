use std::collections::{BTreeSet, HashSet};

use serde_json::{Value, json};

use super::wire::{Actions, OutputPcm, Protocol, decode_pcm, tool_outcome, valid_id};
use super::{
    FRAME_BYTES, PCM_RATE, VoiceClose, VoiceCommand, VoiceConfig, VoiceError, VoiceEvent,
    VoiceToolCall, VoiceToolOutcome, VoiceToolProposal, VoiceToolRejection, VoiceToolResult,
};

const MAX_DELEGATIONS: usize = 16_384;
const MAX_PENDING_DELEGATIONS: usize = 128;
const MAX_TRANSCRIPT_BYTES: usize = 4096;
const UTTERANCE_GAP_MS: u64 = 2_000;

#[derive(Default)]
pub(super) struct State {
    ready: bool,
    muted: bool,
    speaking: bool,
    input_transcript: String,
    input_end_ms: Option<u64>,
    invalid_input: bool,
    output: Option<Output>,
    next_output: u64,
    pcm: OutputPcm,
    delegations: HashSet<String>,
    pending_delegations: BTreeSet<String>,
}

struct Output {
    id: String,
    interrupted: bool,
}

impl State {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn finish_output(&mut self, actions: &mut Actions) -> Result<(), VoiceError> {
        if let Some(output) = self.output.take()
            && !output.interrupted
        {
            self.pcm.finish(&output.id, actions)?;
        }
        self.pcm.clear();
        Ok(())
    }

    fn push_audio(&mut self, delta: &str, actions: &mut Actions) -> Result<(), VoiceError> {
        let pcm = decode_pcm(delta)?;
        if pcm.is_empty() {
            return Ok(());
        }
        if self.output.is_none() {
            self.next_output = self
                .next_output
                .checked_add(1)
                .ok_or(VoiceError::Protocol)?;
            self.output = Some(Output {
                id: format!("openai-live-output-{}", self.next_output),
                interrupted: false,
            });
            self.pcm.clear();
        }
        let output = self.output.as_ref().ok_or(VoiceError::Protocol)?;
        if output.interrupted {
            return Ok(());
        }
        self.pcm.push(&output.id, &pcm, actions)
    }

    fn reset_input(&mut self) {
        self.speaking = false;
        self.input_transcript.clear();
        self.input_end_ms = None;
        self.invalid_input = false;
    }

    fn fragment(&mut self, message: &Value, delta: &str, actions: &mut Actions) {
        if delta.is_empty() || self.muted {
            return;
        }
        let start = message["start_ms"].as_u64();
        let end = message["end_ms"].as_u64();
        if let (Some(previous), Some(start)) = (self.input_end_ms, start)
            && start.saturating_sub(previous) > UTTERANCE_GAP_MS
        {
            self.reset_input();
        }
        if !self.speaking {
            self.speaking = true;
            actions.emit(VoiceEvent::SpeechStarted);
        }
        let separate = !self.input_transcript.is_empty()
            && !self.input_transcript.ends_with(char::is_whitespace)
            && !delta.starts_with(char::is_whitespace);
        self.invalid_input |= delta.contains('\0')
            || self.input_transcript.len() + delta.len() + usize::from(separate)
                > MAX_TRANSCRIPT_BYTES
            || matches!((start, end), (Some(a), Some(b)) if b < a)
            || matches!((self.input_end_ms, end), (Some(a), Some(b)) if b < a);
        self.input_end_ms = end;
        if !self.invalid_input {
            if separate {
                self.input_transcript.push(' ');
            }
            self.input_transcript.push_str(delta);
        }
    }

    fn delegation(&mut self, message: &Value, actions: &mut Actions) -> Result<(), VoiceError> {
        let delegation = message
            .get("delegation")
            .and_then(Value::as_object)
            .ok_or(VoiceError::Protocol)?;
        if delegation.get("target").and_then(Value::as_str) != Some("client") {
            return Ok(());
        }
        let id = delegation
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| valid_id(id))
            .ok_or(VoiceError::Protocol)?;
        if self.delegations.len() >= MAX_DELEGATIONS
            || self.pending_delegations.len() >= MAX_PENDING_DELEGATIONS
            || !self.delegations.insert(id.into())
        {
            return Err(VoiceError::Protocol);
        }
        let late = matches!(
            (message["offset_ms"].as_u64(), self.input_end_ms),
            (Some(offset), Some(end)) if offset < end
        );
        let proposal = if late || self.invalid_input || self.muted {
            None
        } else {
            delegated_request(self.input_transcript.trim())
        };
        if !late {
            if self.speaking {
                actions.emit(VoiceEvent::SpeechEnded);
            }
            self.reset_input();
        }
        let Some(proposal) = proposal else {
            actions.send(json!({
                "type": "session.commentary.append",
                "delegation_id": id,
                "content": "No work was submitted. Please repeat the complete request briefly."
            }));
            return Ok(());
        };
        self.pending_delegations.insert(id.into());
        actions.emit(VoiceEvent::ToolCall(VoiceToolCall {
            call_id: id.into(),
            proposal,
        }));
        Ok(())
    }

    fn tool_result(
        &mut self,
        result: VoiceToolResult,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        let _ = tool_outcome(&result.outcome)?;
        if !self.pending_delegations.remove(&result.call_id) {
            return Err(VoiceError::InvalidToolResult);
        }
        let content = match &result.outcome {
            VoiceToolOutcome::Accepted { work_id } => {
                format!("Accepted as work item {work_id}.")
            }
            VoiceToolOutcome::Status { work_id, status } => {
                format!("Work item {work_id} status is {status}.")
            }
            VoiceToolOutcome::Rejected { reason } => {
                let label = match reason {
                    VoiceToolRejection::Denied => "denied",
                    VoiceToolRejection::NotFound => "not found",
                    VoiceToolRejection::Unavailable => "unavailable",
                    VoiceToolRejection::Invalid => "invalid",
                    VoiceToolRejection::Interrupted => "interrupted",
                };
                format!("Request was rejected ({label}).")
            }
        };
        actions.send(json!({
            "type": "session.commentary.append",
            "delegation_id": result.call_id,
            "content": content,
        }));
        Ok(())
    }
}

fn delegated_request(text: &str) -> Option<VoiceToolProposal> {
    if text.is_empty() {
        return None;
    }
    for prefix in ["steer current turn", "ปรับงานนี้"] {
        if let Some((head, tail)) = text.split_at_checked(prefix.len())
            && head.eq_ignore_ascii_case(prefix)
        {
            let prompt = tail.trim_start_matches(|c: char| c.is_whitespace() || ",:.-".contains(c));
            if prompt.is_empty() {
                return None;
            }
            if prompt.len() != tail.len() || prefix == "ปรับงานนี้" {
                return Some(VoiceToolProposal::Steer {
                    work_id: "current".into(),
                    prompt: prompt.into(),
                });
            }
        }
    }
    Some(VoiceToolProposal::Submit {
        prompt: text.into(),
    })
}

impl Protocol for State {
    fn begin(&mut self, config: &VoiceConfig, actions: &mut Actions) -> Result<(), VoiceError> {
        let mut audio_output = serde_json::Map::new();
        if let Some(voice) = &config.voice {
            audio_output.insert("voice".into(), json!(voice));
        }
        let mut audio = json!({
            "format": {"type": "audio/pcm", "rate": PCM_RATE},
        });
        if !audio_output.is_empty() {
            audio["output"] = Value::Object(audio_output);
        }
        let mut session = json!({
            "model": config.model,
            "audio": audio,
        });
        if let Some(instructions) = &config.instructions {
            session["instructions"] = json!(instructions);
        }
        if config.sample.is_none() {
            session["delegation"] = json!({"type": "client"});
        }
        actions.send(json!({
            "type": "session.start",
            "session": session,
        }));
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
        let kind = message
            .get("type")
            .and_then(Value::as_str)
            .ok_or(VoiceError::Protocol)?;
        if kind == "error" {
            return Err(VoiceError::Provider);
        }
        if !self.ready {
            if kind != "session.started" {
                return Err(VoiceError::Protocol);
            }
            let session = message
                .get("session")
                .and_then(Value::as_object)
                .ok_or(VoiceError::Protocol)?;
            let id = session
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| valid_id(id))
                .ok_or(VoiceError::Protocol)?;
            let _ = id;
            self.ready = true;
            if let Some(sample) = &config.sample {
                actions.send(json!({
                    "type": "session.commentary.append",
                    "delegation_id": Value::Null,
                    "content": sample,
                }));
            }
            return Ok(());
        }
        match kind {
            "session.started" => return Err(VoiceError::Protocol),
            "session.input_transcript.delta" => {
                let delta = message
                    .get("delta")
                    .and_then(Value::as_str)
                    .ok_or(VoiceError::Protocol)?;
                self.fragment(message, delta, actions);
            }
            "session.output_audio.delta" => {
                let delta = message
                    .get("delta")
                    .and_then(Value::as_str)
                    .ok_or(VoiceError::Protocol)?;
                self.push_audio(delta, actions)?;
            }
            "session.output_audio.done" | "session.output_transcript.done" => {
                self.finish_output(actions)?;
                if config.sample.is_some() {
                    actions.emit(VoiceEvent::SampleDone);
                }
            }
            "session.delegation.created" => self.delegation(message, actions)?,
            "session.closed" => {
                self.finish_output(actions)?;
                actions.close(VoiceClose::Provider);
            }
            _ => {}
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
                    actions.send(json!({
                        "type": "session.input_audio.append",
                        "audio": crate::media::encode(&frame),
                    }));
                }
            }
            VoiceCommand::Mute(muted) => {
                if self.muted != muted {
                    self.muted = muted;
                    self.reset_input();
                    actions.send(json!({
                        "type": if muted {
                            "session.input_audio.mute"
                        } else {
                            "session.input_audio.unmute"
                        }
                    }));
                }
            }
            VoiceCommand::EndInput => {
                if self.speaking {
                    self.speaking = false;
                    actions.emit(VoiceEvent::SpeechEnded);
                }
            }
            VoiceCommand::Interrupt {
                output_id,
                played_samples,
            } => {
                if let Some(output) = self
                    .output
                    .as_mut()
                    .filter(|output| output.id == output_id && !output.interrupted)
                {
                    if played_samples > self.pcm.sent_samples() {
                        return Err(VoiceError::InvalidAudio);
                    }
                    output.interrupted = true;
                    self.pcm.clear();
                    actions.emit(VoiceEvent::OutputInterrupted { output_id });
                }
            }
            VoiceCommand::ToolResult(result) => self.tool_result(result, actions)?,
            VoiceCommand::Close => {
                actions.send(json!({"type": "session.close"}));
                actions.close(VoiceClose::Client);
            }
        }
        Ok(())
    }
}
