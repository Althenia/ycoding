pub mod diagnostics;
pub mod generation;
mod metrics;
pub mod pause_guard;
pub mod playback;
mod preferences;
pub mod pronunciation;
pub mod ratings;
pub mod speakers;
pub mod style;
mod text;
pub mod turn;
mod voice;
pub mod wake;

pub use metrics::{EventCounters, LatencyMetrics, Metrics, audio_estimate};
pub use preferences::{Preferences, TurnGate};
pub use text::detect_language;
pub use voice::{
    Route, VoiceKind, live_route, validate_enrollment, validate_voice, validate_voice_model,
};

pub fn safe_text(text: &str, limit: usize) -> bool {
    !text.trim().is_empty()
        && text.encode_utf16().count() <= limit
        && !text::has_disallowed_control(text, true)
        && !text::has_secret_pattern(text, false)
}
