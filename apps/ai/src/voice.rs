use crate::auth::Credential;
use std::fmt;

mod gemini;
pub mod live;
mod openai;
mod openai_live;
mod transport;
mod wire;

pub use transport::VoiceConnection;

pub const PCM_RATE: u32 = 24_000;
pub const FRAME_SAMPLES: usize = 480;
pub const FRAME_BYTES: usize = FRAME_SAMPLES * 2;

pub const GEMINI_LIVE_ENDPOINT: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
pub const OPENAI_REALTIME_ENDPOINT: &str = "wss://api.openai.com/v1/realtime";
pub const OPENAI_LIVE_ENDPOINT: &str = "wss://api.openai.com/v1/live/sessions";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    GeminiLive,
    OpenAIRealtime,
    OpenAILive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslationConfig {
    pub target_language_code: String,
    pub echo_target_language: bool,
}

#[derive(Clone)]
pub struct VoiceConfig {
    pub provider: Provider,
    pub endpoint: String,
    pub model: String,
    pub instructions: Option<String>,
    pub voice: Option<String>,
    pub language: Option<String>,
    pub speed_percent: Option<u16>,
    pub sample: Option<String>,
    pub gemini_async_tools: bool,
    pub translation: Option<TranslationConfig>,
}

impl VoiceConfig {
    pub fn new(provider: Provider, endpoint: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider,
            endpoint: endpoint.into(),
            model: model.into(),
            instructions: None,
            voice: None,
            language: None,
            speed_percent: None,
            sample: None,
            gemini_async_tools: false,
            translation: None,
        }
    }
}

impl fmt::Debug for VoiceConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceConfig")
            .field("provider", &self.provider)
            .field("gemini_async_tools", &self.gemini_async_tools)
            .field("sample", &self.sample.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(PartialEq, Eq)]
pub enum VoiceCommand {
    Audio(Vec<u8>),
    Mute(bool),
    EndInput,
    Interrupt {
        output_id: String,
        played_samples: u64,
    },
    ToolResult(VoiceToolResult),
    Close,
}

impl fmt::Debug for VoiceCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio(_) => f.write_str("Audio(<redacted>)"),
            Self::Mute(muted) => f.debug_tuple("Mute").field(muted).finish(),
            Self::EndInput => f.write_str("EndInput"),
            Self::Interrupt { .. } => f.write_str("Interrupt(<redacted>)"),
            Self::ToolResult(_) => f.write_str("ToolResult(<redacted>)"),
            Self::Close => f.write_str("Close"),
        }
    }
}

#[derive(PartialEq, Eq)]
pub enum VoiceEvent {
    Audio { output_id: String, pcm: Vec<u8> },
    SpeechStarted,
    SpeechEnded,
    OutputInterrupted { output_id: String },
    ToolCall(VoiceToolCall),
    ToolCancelled { call_id: String },
    Usage(VoiceUsage),
    SampleDone,
    Closed(VoiceClose),
    Error(VoiceError),
}

impl fmt::Debug for VoiceEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio { .. } => f.write_str("Audio(<redacted>)"),
            Self::SpeechStarted => f.write_str("SpeechStarted"),
            Self::SpeechEnded => f.write_str("SpeechEnded"),
            Self::OutputInterrupted { .. } => f.write_str("OutputInterrupted(<redacted>)"),
            Self::ToolCall(_) => f.write_str("ToolCall(<redacted>)"),
            Self::ToolCancelled { .. } => f.write_str("ToolCancelled(<redacted>)"),
            Self::Usage(usage) => f.debug_tuple("Usage").field(usage).finish(),
            Self::SampleDone => f.write_str("SampleDone"),
            Self::Closed(reason) => f.debug_tuple("Closed").field(reason).finish(),
            Self::Error(error) => f.debug_tuple("Error").field(error).finish(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct VoiceToolCall {
    pub call_id: String,
    pub proposal: VoiceToolProposal,
}

impl fmt::Debug for VoiceToolCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VoiceToolCall(<redacted>)")
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum VoiceToolProposal {
    Submit { prompt: String },
    Steer { work_id: String, prompt: String },
    Status { work_id: String },
    CancelSpecific { work_id: String },
}

impl fmt::Debug for VoiceToolProposal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Submit { .. } => "Submit(<redacted>)",
            Self::Steer { .. } => "Steer(<redacted>)",
            Self::Status { .. } => "Status(<redacted>)",
            Self::CancelSpecific { .. } => "CancelSpecific(<redacted>)",
        })
    }
}

#[derive(PartialEq, Eq)]
pub struct VoiceToolResult {
    pub call_id: String,
    pub outcome: VoiceToolOutcome,
}

impl fmt::Debug for VoiceToolResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceToolResult")
            .field("outcome", &self.outcome)
            .finish_non_exhaustive()
    }
}

#[derive(PartialEq, Eq)]
pub enum VoiceToolOutcome {
    Accepted { work_id: String },
    Status { work_id: String, status: String },
    Rejected { reason: VoiceToolRejection },
}

impl fmt::Debug for VoiceToolOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Accepted { .. } => f.write_str("Accepted(<redacted>)"),
            Self::Status { .. } => f.write_str("Status(<redacted>)"),
            Self::Rejected { reason } => f.debug_tuple("Rejected").field(reason).finish(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceToolRejection {
    Denied,
    NotFound,
    Unavailable,
    Invalid,
    Interrupted,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VoiceUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub input_audio_tokens: Option<u64>,
    pub output_audio_tokens: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceClose {
    Client,
    Provider,
    ProviderGoingAway,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VoiceError {
    #[error("invalid voice provider configuration")]
    InvalidConfig,
    #[error("voice provider authentication failed")]
    Authentication,
    #[error("voice provider timed out")]
    Timeout,
    #[error("voice provider transport failed")]
    Transport,
    #[error("voice provider sent an invalid event")]
    Protocol,
    #[error("voice provider rejected the session or event")]
    Provider,
    #[error("invalid voice PCM frame or playback cursor")]
    InvalidAudio,
    #[error("invalid voice tool result")]
    InvalidToolResult,
    #[error("voice stream exceeded a bounded queue")]
    Backpressure,
    #[error("voice connection closed")]
    Closed,
}

pub async fn connect(
    config: VoiceConfig,
    credential: Credential,
) -> Result<VoiceConnection, VoiceError> {
    let protocol: Box<dyn wire::Protocol + Send> = match config.provider {
        Provider::GeminiLive => Box::new(gemini::State::new()),
        Provider::OpenAIRealtime => Box::new(openai::State::new()),
        Provider::OpenAILive => Box::new(openai_live::State::new()),
    };
    transport::connect(config, credential, protocol).await
}
