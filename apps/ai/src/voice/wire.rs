use super::{
    FRAME_BYTES, VoiceClose, VoiceCommand, VoiceConfig, VoiceError, VoiceEvent, VoiceToolCall,
    VoiceToolOutcome, VoiceToolProposal, VoiceToolRejection,
};
use serde_json::{Value, json};

pub(super) const MAX_WIRE_BYTES: usize = 256 * 1024;
const MAX_PCM_CHUNK_BYTES: usize = 48_000;
const MAX_PROMPT_BYTES: usize = 4096;
const MAX_ID_BYTES: usize = 128;

pub(super) trait Protocol {
    fn begin(&mut self, config: &VoiceConfig, actions: &mut Actions) -> Result<(), VoiceError>;
    fn ready(&self) -> bool;
    fn receive(
        &mut self,
        config: &VoiceConfig,
        message: &Value,
        actions: &mut Actions,
    ) -> Result<(), VoiceError>;
    fn command(&mut self, command: VoiceCommand, actions: &mut Actions) -> Result<(), VoiceError>;
}

#[derive(Default)]
pub(super) struct Actions {
    pub(super) outgoing: Vec<Value>,
    pub(super) events: Vec<VoiceEvent>,
    pub(super) ending: Option<VoiceClose>,
}

impl Actions {
    pub(super) fn send(&mut self, message: Value) {
        self.outgoing.push(message);
    }

    pub(super) fn emit(&mut self, event: VoiceEvent) {
        self.events.push(event);
    }

    pub(super) fn close(&mut self, reason: VoiceClose) {
        self.ending = Some(reason);
    }
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
}

pub(super) fn tool_definitions() -> Vec<Value> {
    [
        ("submit", "Propose new work in the current YCoding Session.", false, true),
        ("steer", "Propose an explicit correction to one active turn. Use 'current' for the running chat turn.", true, true),
        ("status", "Read the status of one existing work item.", true, false),
        ("cancel_specific", "Propose cancellation of exactly one existing work item.", true, false),
    ]
    .into_iter()
    .map(|(name, description, work, prompt)| {
        let mut properties = serde_json::Map::new();
        let mut required = Vec::new();
        if work {
            required.push("work_id");
            let target = if name == "steer" {
                "The returned work ID or 'current' for the running chat turn."
            } else {
                "The exact work ID previously provided by YCoding."
            };
            properties.insert("work_id".into(), json!({"type":"string", "description":target}));
        }
        if prompt {
            required.push("prompt");
            properties.insert("prompt".into(), json!({"type":"string", "description":"The user's request for this work."}));
        }
        json!({
            "type":"function", "name": name, "description": description,
            "parameters": {"type":"object", "properties":properties, "required":required, "additionalProperties":false}
        })
    })
    .collect()
}

pub(super) fn parse_tool(
    call_id: &str,
    name: &str,
    args: &Value,
) -> Result<VoiceToolCall, VoiceError> {
    let args = args.as_object().ok_or(VoiceError::Protocol)?;
    if !valid_id(call_id) {
        return Err(VoiceError::Protocol);
    }
    let work_id = || {
        args.get("work_id")
            .and_then(Value::as_str)
            .filter(|s| valid_id(s))
            .map(str::to_owned)
            .ok_or(VoiceError::Protocol)
    };
    let prompt = || {
        args.get("prompt")
            .and_then(Value::as_str)
            .filter(|s| s.len() <= MAX_PROMPT_BYTES && !s.trim().is_empty() && !s.contains('\0'))
            .map(str::to_owned)
            .ok_or(VoiceError::Protocol)
    };
    let proposal = match (name, args.len()) {
        ("submit", 1) => VoiceToolProposal::Submit { prompt: prompt()? },
        ("steer", 2) => VoiceToolProposal::Steer {
            work_id: work_id()?,
            prompt: prompt()?,
        },
        ("status", 1) => VoiceToolProposal::Status {
            work_id: work_id()?,
        },
        ("cancel_specific", 1) => VoiceToolProposal::CancelSpecific {
            work_id: work_id()?,
        },
        _ => return Err(VoiceError::Protocol),
    };
    Ok(VoiceToolCall {
        call_id: call_id.into(),
        proposal,
    })
}

pub(super) fn tool_outcome(outcome: &VoiceToolOutcome) -> Result<Value, VoiceError> {
    Ok(match outcome {
        VoiceToolOutcome::Accepted { work_id } if valid_id(work_id) => {
            json!({"outcome":"accepted", "work_id":work_id})
        }
        VoiceToolOutcome::Status { work_id, status } if valid_id(work_id) && valid_id(status) => {
            json!({"outcome":"status", "work_id":work_id, "status":status})
        }
        VoiceToolOutcome::Rejected { reason } => {
            let reason = match reason {
                VoiceToolRejection::Denied => "denied",
                VoiceToolRejection::NotFound => "not_found",
                VoiceToolRejection::Unavailable => "unavailable",
                VoiceToolRejection::Invalid => "invalid",
                VoiceToolRejection::Interrupted => "interrupted",
            };
            json!({"outcome":"rejected", "reason":reason})
        }
        _ => return Err(VoiceError::InvalidToolResult),
    })
}

pub(super) fn decode_pcm(encoding: &str) -> Result<Vec<u8>, VoiceError> {
    if encoding.len() > MAX_PCM_CHUNK_BYTES.div_ceil(3) * 4 {
        return Err(VoiceError::Protocol);
    }
    let pcm = crate::media::decode(encoding).map_err(|_| VoiceError::Protocol)?;
    if !pcm.len().is_multiple_of(2)
        || pcm.len() > MAX_PCM_CHUNK_BYTES
        || crate::media::encode(&pcm) != encoding
    {
        return Err(VoiceError::Protocol);
    }
    Ok(pcm)
}

#[derive(Default)]
pub(super) struct OutputPcm {
    tail: Vec<u8>,
    sent_samples: u64,
}

impl OutputPcm {
    pub(super) fn push(
        &mut self,
        output_id: &str,
        mut pcm: &[u8],
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        if !pcm.len().is_multiple_of(2) || pcm.len() > MAX_PCM_CHUNK_BYTES {
            return Err(VoiceError::Protocol);
        }
        if !self.tail.is_empty() {
            let take = (FRAME_BYTES - self.tail.len()).min(pcm.len());
            self.tail.extend_from_slice(&pcm[..take]);
            pcm = &pcm[take..];
            if self.tail.len() == FRAME_BYTES {
                let frame = std::mem::take(&mut self.tail);
                self.emit(output_id, frame, actions)?;
            }
        }
        let (frames, remainder) = pcm.as_chunks::<FRAME_BYTES>();
        for frame in frames {
            self.emit(output_id, frame.to_vec(), actions)?;
        }
        self.tail.extend_from_slice(remainder);
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        output_id: &str,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        if !self.tail.is_empty() {
            let frame = std::mem::take(&mut self.tail);
            self.emit(output_id, frame, actions)?;
        }
        Ok(())
    }

    fn emit(
        &mut self,
        output_id: &str,
        pcm: Vec<u8>,
        actions: &mut Actions,
    ) -> Result<(), VoiceError> {
        self.sent_samples = self
            .sent_samples
            .checked_add((pcm.len() / 2) as u64)
            .ok_or(VoiceError::Protocol)?;
        actions.emit(VoiceEvent::Audio {
            output_id: output_id.into(),
            pcm,
        });
        Ok(())
    }

    pub(super) fn clear(&mut self) {
        self.tail.clear();
        self.sent_samples = 0;
    }

    pub(super) fn sent_samples(&self) -> u64 {
        self.sent_samples
    }
}
