use crate::{
    preferences::{Preferences, validate_profile_label},
    text::has_secret_pattern,
};
use serde::{Deserialize, Serialize};

const ROUTE_ERROR: &str = "Select a compatible live model and profile. Use Hybrid for Gemini 3.8 TTS; no automatic fallback";
const TRANSFER_ERROR: &str = "Review the selected audio, reasoning and synthesis destinations and explicitly allow cross-provider transfer";

const MAX_WAV_BYTES: usize = 3_000_000;
const MIN_WAV_BYTES: usize = 44;
const MAX_WAV_CHUNKS: usize = 64;
const TARGET_SAMPLE_RATE: u32 = 24_000;
const TARGET_CHANNELS: u16 = 1;
const TARGET_BITS_PER_SAMPLE: u16 = 16;
const TARGET_BLOCK_ALIGN: u16 = 2;
const TARGET_BYTE_RATE: u32 = 48_000;
const MAX_MODEL_BYTES: usize = 256;
const MAX_CUSTOM_VOICE_BYTES: usize = 128;
const GOOGLE_REF_MIN_SAMPLES: usize = 10 * TARGET_SAMPLE_RATE as usize;
const GOOGLE_REF_MAX_SAMPLES: usize = 30 * TARGET_SAMPLE_RATE as usize;
const OPENAI_REF_MIN_SAMPLES: usize = 5 * TARGET_SAMPLE_RATE as usize;
const OPENAI_REF_MAX_SAMPLES: usize = 60 * TARGET_SAMPLE_RATE as usize;
const CONSENT_MIN_SAMPLES: usize = TARGET_SAMPLE_RATE as usize;
const CONSENT_MAX_SAMPLES: usize = 60 * TARGET_SAMPLE_RATE as usize;
const ACTIVITY_FRAME_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) / 10;
const MIN_FRAME_AC_VARIANCE: i128 = 40_000;
const SILENCE_TRIM_THRESHOLD: u16 = 200;

const GOOGLE_BUILTIN_VOICES: &[&str] = &[
    "Zephyr",
    "Puck",
    "Charon",
    "Kore",
    "Fenrir",
    "Leda",
    "Orus",
    "Aoede",
    "Callirrhoe",
    "Autonoe",
    "Enceladus",
    "Iapetus",
    "Umbriel",
    "Algieba",
    "Despina",
    "Erinome",
    "Algenib",
    "Rasalgethi",
    "Laomedeia",
    "Achernar",
    "Alnilam",
    "Schedar",
    "Gacrux",
    "Pulcherrima",
    "Achird",
    "Zubenelgenubi",
    "Vindemiatrix",
    "Sadachbia",
    "Sadaltager",
    "Sulafat",
];

const OPENAI_LIVE_BUILTIN_VOICES: &[&str] =
    &["vesper", "meridian", "gleam", "stone", "ripple", "halo"];

const OPENAI_REALTIME_BUILTIN_VOICES: &[&str] = &[
    "marin", "cedar", "alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse",
];

const OPENAI_REALTIME_MODELS: &[&str] =
    &["gpt-realtime", "gpt-realtime-2.1", "gpt-realtime-2.1-mini"];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Route {
    pub provider: String,
    pub model: String,
    pub profile: String,
    pub voice: String,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceKind {
    Builtin,
    Replicated,
    Temporary,
    Designed,
}

impl VoiceKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "builtin" => Some(Self::Builtin),
            "replicated" => Some(Self::Replicated),
            "temporary" => Some(Self::Temporary),
            "designed" => Some(Self::Designed),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Replicated => "replicated",
            Self::Temporary => "temporary",
            Self::Designed => "designed",
        }
    }
}

fn is_safe_id(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && !has_secret_pattern(value, true)
}

fn is_custom_voice_id(value: &str) -> bool {
    let Some(suffix) = value.strip_prefix("voice_") else {
        return false;
    };
    !suffix.is_empty()
        && value.len() <= MAX_CUSTOM_VOICE_BYTES
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && !has_secret_pattern(value, true)
        && !has_secret_pattern(suffix, true)
}

fn is_builtin_voice(provider: &str, model: &str, value: &str) -> bool {
    if value.starts_with("voice_") {
        return false;
    }
    match provider {
        "google" => GOOGLE_BUILTIN_VOICES.contains(&value),
        "openai" => match model {
            "gpt-live-1" | "gpt-live-1.1" | "gpt-live-1.2" => {
                OPENAI_LIVE_BUILTIN_VOICES.contains(&value)
            }
            _ if is_openai_realtime_model(model) => OPENAI_REALTIME_BUILTIN_VOICES.contains(&value),
            _ => false,
        },
        _ => false,
    }
}

fn is_openai_realtime_model(model: &str) -> bool {
    OPENAI_REALTIME_MODELS.contains(&model)
}

fn live_listener_voice(provider: &str, model: &str) -> Option<&'static str> {
    match (provider, model) {
        ("google", "gemini-live-1" | "gemini-4-live") => Some("Kore"),
        ("openai", "gpt-live-1" | "gpt-live-1.1" | "gpt-live-1.2") => Some("vesper"),
        ("openai", m) if is_openai_realtime_model(m) => Some("marin"),
        _ => None,
    }
}

fn validate_route_speech(speech: &Route, language: &str) -> Result<(), &'static str> {
    let kind = if speech.voice.is_empty() {
        VoiceKind::Temporary
    } else if speech.voice.starts_with("voice_") {
        VoiceKind::Replicated
    } else {
        VoiceKind::Builtin
    };
    validate_voice(
        &speech.provider,
        &speech.model,
        kind,
        &speech.voice,
        language,
    )
}

pub fn live_route(prefs: &Preferences, speech: &Route) -> Result<Route, &'static str> {
    prefs.validate()?;
    validate_profile_label(&speech.profile)?;
    if prefs.pipeline == "native" {
        if speech.model.ends_with("-tts")
            || prefs
                .live_provider
                .as_ref()
                .is_some_and(|p| p != &speech.provider)
            || prefs
                .live_profile
                .as_ref()
                .is_some_and(|p| p != &speech.profile)
            || prefs
                .live_model
                .as_ref()
                .is_some_and(|p| p != &speech.model)
        {
            return Err(ROUTE_ERROR);
        }
        if speech.model == "gemini-4-live-translate"
            && (!prefs.translate || !matches!(prefs.language.as_str(), "th" | "en"))
        {
            return Err("Choose translation and an explicit Thai or English target");
        }
        validate_route_speech(speech, &prefs.language)?;
        return Ok(speech.clone());
    }
    let provider = prefs.live_provider.as_deref().ok_or(ROUTE_ERROR)?;
    let profile = prefs.live_profile.as_deref().ok_or(ROUTE_ERROR)?;
    let model = prefs.live_model.as_deref().ok_or(ROUTE_ERROR)?;
    if !prefs.allow_transfer
        && (provider != speech.provider
            || prefs.reasoning_provider.as_deref() != Some(provider)
            || profile != speech.profile
            || prefs.reasoning_profile.as_deref() != Some(profile))
    {
        return Err(TRANSFER_ERROR);
    }
    if speech.model == "gemini-4-live-translate" {
        return Err("Translation requires spoken input; select a conversational or TTS voice");
    }
    validate_route_speech(speech, &prefs.language)?;
    let voice = live_listener_voice(provider, model).ok_or(ROUTE_ERROR)?;
    Ok(Route {
        provider: provider.into(),
        profile: profile.into(),
        model: model.into(),
        voice: voice.into(),
    })
}

pub fn validate_voice(
    provider: &str,
    model: &str,
    kind: VoiceKind,
    value: &str,
    language: &str,
) -> Result<(), &'static str> {
    validate_voice_model(provider, model, kind, language)?;
    match kind {
        VoiceKind::Temporary => {
            if !value.is_empty() {
                return Err("Temporary voices require an empty identifier");
            }
        }
        VoiceKind::Builtin => {
            if !is_builtin_voice(provider, model, value) {
                return Err("Unknown builtin voice identifier");
            }
        }
        VoiceKind::Replicated | VoiceKind::Designed => {
            if !is_custom_voice_id(value) {
                return Err("Custom voices require a voice_ identifier");
            }
        }
    }

    Ok(())
}

pub fn validate_voice_model(
    provider: &str,
    model: &str,
    kind: VoiceKind,
    language: &str,
) -> Result<(), &'static str> {
    if !matches!(provider, "google" | "openai") {
        return Err("Unsupported voice provider");
    }
    if !is_safe_id(model, MAX_MODEL_BYTES) {
        return Err("Invalid voice model identifier");
    }
    if !matches!(language, "en" | "th" | "auto" | "mixed") {
        return Err("Invalid voice language");
    }
    match provider {
        "google" => validate_google_voice(model, kind, language),
        "openai" => validate_openai_voice(model, kind),
        _ => Err("Unsupported voice provider"),
    }
}

fn validate_google_voice(model: &str, kind: VoiceKind, language: &str) -> Result<(), &'static str> {
    match model {
        "gemini-live-1" | "gemini-4-live" => {
            if !matches!(kind, VoiceKind::Builtin | VoiceKind::Replicated) {
                return Err("Google designed and temporary voices require a TTS model");
            }
            Ok(())
        }
        "gemini-4-live-translate" => {
            if kind != VoiceKind::Builtin {
                return Err("Google translate models support builtin voices only");
            }
            Ok(())
        }
        "gemini-3.8-flash-tts" => Ok(()),
        "gemini-3.8-flash-lite-tts" => {
            if language != "en" {
                return Err("Google flash-lite TTS does not support Thai");
            }
            Ok(())
        }
        _ => Err("Unsupported Google voice model"),
    }
}

fn validate_openai_voice(model: &str, kind: VoiceKind) -> Result<(), &'static str> {
    if kind == VoiceKind::Temporary {
        return Err("Temporary voices are not supported by OpenAI");
    }
    match model {
        "gpt-live-1.2" | "gpt-live-1.1" | "gpt-live-1" => Ok(()),
        _ if is_openai_realtime_model(model) => {
            if kind == VoiceKind::Designed {
                return Err("OpenAI designed voices require gpt-live");
            }
            Ok(())
        }
        _ => Err("Unsupported OpenAI voice model"),
    }
}

pub fn validate_enrollment(
    provider: &str,
    reference: &[u8],
    consent: &[u8],
) -> Result<(), &'static str> {
    let (ref_min, ref_max) = match provider {
        "google" => (GOOGLE_REF_MIN_SAMPLES, GOOGLE_REF_MAX_SAMPLES),
        "openai" => (OPENAI_REF_MIN_SAMPLES, OPENAI_REF_MAX_SAMPLES),
        _ => return Err("Unsupported enrollment provider"),
    };
    let ref_pcm = parse_strict_wav(reference)?;
    let consent_pcm = parse_strict_wav(consent)?;
    let ref_samples = ref_pcm.len() / 2;
    if !(ref_min..=ref_max).contains(&ref_samples) {
        return Err("Reference clip duration is out of range");
    }
    let consent_samples = consent_pcm.len() / 2;
    if !(CONSENT_MIN_SAMPLES..=CONSENT_MAX_SAMPLES).contains(&consent_samples) {
        return Err("Consent clip duration is out of range");
    }
    let trimmed_ref = trim_silence(ref_pcm);
    let trimmed_consent = trim_silence(consent_pcm);
    if trimmed_ref.is_empty()
        || trimmed_consent.is_empty()
        || ref_pcm == consent_pcm
        || trimmed_ref == trimmed_consent
    {
        return Err("Consent recording must be distinct from reference audio");
    }
    Ok(())
}

fn parse_strict_wav(bytes: &[u8]) -> Result<&[u8], &'static str> {
    if bytes.len() < MIN_WAV_BYTES {
        return Err("WAV file is too short");
    }
    if bytes.len() > MAX_WAV_BYTES {
        return Err("WAV file exceeds 3MB limit");
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("Invalid RIFF/WAVE header");
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    if riff_size < 36 || riff_size.checked_add(8) != Some(bytes.len()) {
        return Err("RIFF size does not match file length");
    }

    let mut offset = 12usize;
    let mut chunks = 0usize;
    let mut fmt_seen = false;
    let mut data_pcm: Option<&[u8]> = None;

    while offset < bytes.len() {
        chunks += 1;
        if chunks > MAX_WAV_CHUNKS {
            return Err("WAV file contains too many chunks");
        }
        let header_end = offset.checked_add(8).ok_or("WAV chunk offset overflow")?;
        if header_end > bytes.len() {
            return Err("Truncated WAV chunk header");
        }
        let id = &bytes[offset..offset + 4];
        if !id.iter().all(|b| b.is_ascii() && !b.is_ascii_control()) {
            return Err("Invalid WAV chunk identifier");
        }
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let payload_end = header_end
            .checked_add(size)
            .ok_or("WAV chunk size overflow")?;
        let padded_size = size
            .checked_add(size & 1)
            .ok_or("WAV chunk size overflow")?;
        let next_offset = header_end
            .checked_add(padded_size)
            .ok_or("WAV chunk offset overflow")?;
        if payload_end > bytes.len() || next_offset > bytes.len() {
            return Err("Truncated WAV chunk payload");
        }
        let payload = &bytes[header_end..payload_end];

        match id {
            b"fmt " => {
                if fmt_seen {
                    return Err("Duplicate WAV fmt chunk");
                }
                validate_fmt_chunk(payload)?;
                fmt_seen = true;
            }
            b"data" => {
                if data_pcm.is_some() {
                    return Err("Duplicate WAV data chunk");
                }
                validate_pcm16_data(payload)?;
                data_pcm = Some(payload);
            }
            _ => {}
        }

        offset = next_offset;
    }

    if !fmt_seen {
        return Err("Missing WAV fmt chunk");
    }
    data_pcm.ok_or("Missing WAV data chunk")
}

fn validate_fmt_chunk(payload: &[u8]) -> Result<(), &'static str> {
    let valid_len = payload.len() == 16
        || (payload.len() == 18 && u16::from_le_bytes([payload[16], payload[17]]) == 0);
    if !valid_len {
        return Err("Unsupported WAV fmt chunk size");
    }
    let audio_format = u16::from_le_bytes([payload[0], payload[1]]);
    let channels = u16::from_le_bytes([payload[2], payload[3]]);
    let sample_rate = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let byte_rate = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
    let block_align = u16::from_le_bytes([payload[12], payload[13]]);
    let bits_per_sample = u16::from_le_bytes([payload[14], payload[15]]);

    if audio_format != 1 {
        return Err("WAV must use uncompressed linear PCM");
    }
    if channels != TARGET_CHANNELS {
        return Err("WAV must be mono");
    }
    if sample_rate != TARGET_SAMPLE_RATE {
        return Err("WAV must use 24kHz sample rate");
    }
    if bits_per_sample != TARGET_BITS_PER_SAMPLE {
        return Err("WAV must use 16-bit samples");
    }
    if byte_rate != TARGET_BYTE_RATE || block_align != TARGET_BLOCK_ALIGN {
        return Err("WAV byte rate or block align mismatch");
    }
    Ok(())
}

fn validate_pcm16_data(payload: &[u8]) -> Result<(), &'static str> {
    if payload.is_empty() || !payload.len().is_multiple_of(2) {
        return Err("WAV data must contain whole PCM16 samples");
    }
    let frame_bytes = ACTIVITY_FRAME_SAMPLES * 2;
    let mut total_frames = 0usize;
    let mut active_frames = 0usize;
    for frame in payload.chunks(frame_bytes) {
        let n = (frame.len() / 2) as i128;
        if n == 0 {
            continue;
        }
        total_frames += 1;
        let mut sum = 0i128;
        let mut sum_sq = 0i128;
        for &pair in frame.as_chunks::<2>().0 {
            let sample = i16::from_le_bytes(pair) as i128;
            sum += sample;
            sum_sq += sample * sample;
        }
        let ac_numerator = sum_sq * n - sum * sum;
        if ac_numerator >= MIN_FRAME_AC_VARIANCE * n * n {
            active_frames += 1;
        }
    }
    if total_frames == 0 || active_frames == 0 {
        return Err("WAV audio is silent");
    }
    if active_frames.saturating_mul(5) < total_frames {
        return Err("WAV audio has no signal variation");
    }
    Ok(())
}

fn trim_silence(pcm: &[u8]) -> &[u8] {
    let mut start = 0usize;
    while start + 2 <= pcm.len() {
        let sample = i16::from_le_bytes([pcm[start], pcm[start + 1]]);
        if sample.unsigned_abs() >= SILENCE_TRIM_THRESHOLD {
            break;
        }
        start += 2;
    }
    let mut end = pcm.len();
    while end >= start + 2 {
        let sample = i16::from_le_bytes([pcm[end - 2], pcm[end - 1]]);
        if sample.unsigned_abs() >= SILENCE_TRIM_THRESHOLD {
            break;
        }
        end -= 2;
    }
    &pcm[start..end]
}
