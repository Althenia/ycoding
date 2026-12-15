pub const SAMPLE_RATE: u32 = 24_000;
pub const FRAME_SAMPLES: usize = 480;
pub const FRAME_BYTES: usize = 2 * FRAME_SAMPLES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceProvider {
    GeminiLive,
    OpenAIRealtime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceStart {
    pub session_id: String,
    pub provider: VoiceProvider,
    pub client_epoch: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceStatus {
    Listening,
    Speaking,
    Thinking,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceError {
    Unavailable,
    Denied,
    Invalid,
    Overloaded,
    Provider,
}

#[derive(PartialEq, Eq)]
pub enum VoiceCommand {
    Audio(Vec<u8>),
    Mute(bool),
    Interrupt {
        output_id: String,
        played_samples: u64,
    },
    Stop,
}

#[derive(PartialEq, Eq)]
pub enum VoiceEvent {
    Audio { output_id: String, pcm: Vec<u8> },
    Status(VoiceStatus),
    Error(VoiceError),
    End,
}

#[derive(Default)]
pub struct Playback {
    outputs: std::collections::HashSet<String>,
    active: Option<String>,
    samples: u64,
    signalled: bool,
}

impl Playback {
    pub fn accept(&mut self, event: &VoiceEvent) -> Result<bool, VoiceError> {
        match event {
            VoiceEvent::Audio { output_id, pcm } => {
                if self.active.as_ref() != Some(output_id) {
                    if self.outputs.contains(output_id) {
                        return Ok(false);
                    }
                    if self.outputs.len() == 4096 {
                        return Err(VoiceError::Overloaded);
                    }
                    self.outputs.insert(output_id.clone());
                    self.active = Some(output_id.clone());
                    self.samples = 0;
                    self.signalled = false;
                }
                if self.signalled {
                    return Ok(false);
                }
                self.samples = self.samples.saturating_add((pcm.len() / 2) as u64);
            }
            VoiceEvent::Status(VoiceStatus::Interrupted) => {
                if self.active.is_none() || self.signalled {
                    return Ok(false);
                }
                self.signalled = true;
            }
            _ => {}
        }
        Ok(true)
    }

    pub fn signalled(&self) -> bool {
        self.signalled
    }

    pub fn interrupt(&mut self, output_id: &str, played_samples: u64) -> bool {
        if self.active.as_deref() != Some(output_id) || played_samples > self.samples {
            return false;
        }
        self.active = None;
        self.signalled = false;
        true
    }
}
