use super::BoxFuture;
use super::config::{TranscriptionConfig, number};
use super::pcm::{AudioChunk, samples_base64};
use crate::exec::TaskHandle;
use crate::platform::process::{
    self, Control, KillOptions, KillSignal, OutputReceiver, StreamKind,
};
use crate::resources::credential;
use futures_channel::oneshot;
use futures_util::FutureExt;
use see::sync as watch;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const WORKER_SOURCE: &str = include_str!("../../../../extensions/meeting/python/worker.py");
const MAX_REQUEST_BYTES: usize = 12 * 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_STDERR_CHARACTERS: usize = 8192;
const MAX_STDERR_LINES: usize = 33;
const TERMINATE_GRACE: Duration = Duration::from_secs(2);
const EXIT_WAIT: Duration = Duration::from_secs(10);
const HUGGING_FACE: &str = "huggingface";
const GOOGLE_LIVE: &str = "google";
const OPENAI_LIVE: &str = "openai";
const WHISPER: &str = "WhisperForConditionalGeneration";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelDefinition {
    pub id: &'static str,
    pub provider: &'static str,
    pub language: &'static str,
    pub architecture: &'static str,
}

pub const MODELS: [ModelDefinition; 2] = [
    ModelDefinition {
        id: "biodatlab/whisper-th-large-v3-combined",
        provider: HUGGING_FACE,
        language: "th",
        architecture: WHISPER,
    },
    ModelDefinition {
        id: "openai/whisper-large-v3",
        provider: HUGGING_FACE,
        language: "*",
        architecture: WHISPER,
    },
];

pub const LIVE_MODELS: [ModelDefinition; 5] = [
    ModelDefinition {
        id: "gemini-4-live-translate",
        provider: GOOGLE_LIVE,
        language: "*",
        architecture: "GeminiLiveTranslate",
    },
    ModelDefinition {
        id: "gemini-4-live",
        provider: GOOGLE_LIVE,
        language: "*",
        architecture: "GeminiLive",
    },
    ModelDefinition {
        id: "gpt-live-1.1",
        provider: OPENAI_LIVE,
        language: "*",
        architecture: "OpenAILive",
    },
    ModelDefinition {
        id: "gpt-live-1",
        provider: OPENAI_LIVE,
        language: "*",
        architecture: "OpenAILive",
    },
    ModelDefinition {
        id: "gpt-realtime-2.1",
        provider: OPENAI_LIVE,
        language: "*",
        architecture: "OpenAIRealtime",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Failure,
    ChunkLimit,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptionError {
    pub kind: ErrorKind,
    pub message: String,
}

impl TranscriptionError {
    fn failure(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Failure,
            message: message.into(),
        }
    }

    fn cancelled() -> Self {
        Self {
            kind: ErrorKind::Cancelled,
            message: "Transcription cancelled".into(),
        }
    }
}

impl fmt::Display for TranscriptionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for TranscriptionError {}

pub fn sanitize_error(message: &str) -> String {
    let cleaned: String = message
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut units = 0;
    let bounded: String = cleaned
        .chars()
        .take_while(|character| {
            units += character.len_utf16();
            units <= 300
        })
        .collect();
    if bounded.is_empty() {
        "Transcription failed".into()
    } else {
        bounded
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transcript {
    pub start_ms: f64,
    pub end_ms: f64,
    pub text: String,
    pub translation: Option<Translation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Translation {
    pub original: Option<String>,
    pub target_language: String,
}

impl Translation {
    pub(super) fn record(&self, segment: &mut Value, text: &str) {
        if let Some(original) = self
            .original
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            segment["originalText"] = json!(original);
        }
        segment["translatedText"] = json!(text);
        segment["targetLanguage"] = json!(self.target_language);
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Metrics {
    pub device: Option<String>,
    pub warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Health {
    pub healthy: bool,
    pub initialized: bool,
    pub metrics: Option<Metrics>,
}

#[derive(Clone, Debug, Default)]
pub struct TranscribeContext {
    pub hints: Vec<String>,
    pub signal: Option<watch::Receiver<bool>>,
}

pub trait TranscriptionProvider: Send + Sync {
    fn id(&self) -> &str;
    fn pins_profile(&self) -> bool {
        false
    }
    fn initialize<'a>(
        &'a self,
        config: &'a TranscriptionConfig,
    ) -> BoxFuture<'a, Result<(), TranscriptionError>>;
    fn transcribe<'a>(
        &'a self,
        chunk: &'a AudioChunk,
        context: TranscribeContext,
    ) -> BoxFuture<'a, Result<Vec<Transcript>, TranscriptionError>>;
    fn transcribe_confirmed<'a>(
        &'a self,
        chunk: &'a AudioChunk,
        context: TranscribeContext,
    ) -> BoxFuture<'a, Result<Vec<Transcript>, TranscriptionError>> {
        self.transcribe(chunk, context)
    }
    fn health_check(&self) -> BoxFuture<'_, Result<Health, TranscriptionError>>;
    fn dispose(&self) -> BoxFuture<'_, ()>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compatibility {
    pub supported: bool,
    pub provider: String,
    pub reason: Option<&'static str>,
}

pub fn is_live_provider(provider: &str) -> bool {
    matches!(provider, GOOGLE_LIVE | OPENAI_LIVE)
}

pub(super) fn supports_live_voice(provider: &str, model: &str, voice: &str) -> bool {
    use ycoding_schema::voice::{VoiceProvider, route};
    let route = match provider {
        GOOGLE_LIVE => route(VoiceProvider::GeminiLive),
        OPENAI_LIVE => route(VoiceProvider::OpenAIRealtime),
        _ => return false,
    };
    let supported = LIVE_MODELS
        .iter()
        .any(|m| m.provider == provider && m.id == model)
        || matches!(
            (provider, model),
            (
                GOOGLE_LIVE,
                "gemini-2.5-flash-native-audio-preview-12-2025" | "gemini-live-1"
            ) | (
                OPENAI_LIVE,
                "gpt-realtime" | "gpt-realtime-2.1-mini" | "gpt-live-1.2"
            )
        );
    supported
        && route.voices.iter().any(|choice| choice.id == voice)
        && (!model.starts_with("gpt-realtime")
            || matches!(
                voice,
                "marin"
                    | "cedar"
                    | "alloy"
                    | "ash"
                    | "ballad"
                    | "coral"
                    | "echo"
                    | "sage"
                    | "shimmer"
                    | "verse"
            ))
}

fn live_voice(config: &TranscriptionConfig) -> &str {
    config
        .voice
        .as_deref()
        .unwrap_or(match config.provider.as_str() {
            OPENAI_LIVE if config.model.starts_with("gpt-realtime") => "marin",
            OPENAI_LIVE => "vesper",
            _ => "Charon",
        })
}

pub fn model_compatibility(config: &TranscriptionConfig) -> Compatibility {
    let reason = if is_live_provider(&config.provider) {
        (!supports_live_voice(&config.provider, &config.model, live_voice(config)))
            .then_some("Select a compatible live model and voice for this provider")
    } else if config.provider == HUGGING_FACE {
        if MODELS.iter().any(|model| model.id == config.model) {
            None
        } else {
            Some("Unsupported model")
        }
    } else {
        Some("Unsupported provider")
    };
    Compatibility {
        supported: reason.is_none(),
        provider: config.provider.clone(),
        reason,
    }
}

pub fn create_provider(
    config: &TranscriptionConfig,
) -> Result<Arc<dyn TranscriptionProvider>, TranscriptionError> {
    let compatibility = model_compatibility(config);
    if let Some(reason) = compatibility.reason {
        return Err(TranscriptionError::failure(reason));
    }
    if is_live_provider(&config.provider) {
        return Err(TranscriptionError::failure(
            "Live cloud transcription requires runtime credentials",
        ));
    }
    Ok(Arc::new(HuggingFaceProvider {
        config: config.clone(),
        worker: Worker::new(config.clone(), true),
        state: Mutex::new(ProviderState {
            initialized: false,
            disposed: false,
            metrics: None,
        }),
    }))
}

type KeyResolver = Arc<dyn Fn() -> Result<String, TranscriptionError> + Send + Sync>;

pub(super) fn live_key(
    service: &credential::Service,
    binding: &credential::Binding,
) -> Option<String> {
    let info = service.resolve_binding(binding).ok()?;
    let ycoding_schema::credential::Value::Key(value) = info.secret().domain().ok()? else {
        return None;
    };
    let key = value.key.to_utf8().ok()?;
    ((1..=4096).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic())).then_some(key)
}

pub fn create_live_provider(
    config: &TranscriptionConfig,
    credentials: credential::Service,
) -> Result<Arc<dyn TranscriptionProvider>, TranscriptionError> {
    if !is_live_provider(&config.provider) {
        return create_provider(config);
    }
    Ok(Arc::new(LiveTranscriptionProvider::from_profile(
        config,
        credentials,
    )?))
}

impl LiveTranscriptionProvider {
    fn from_profile(
        config: &TranscriptionConfig,
        credentials: credential::Service,
    ) -> Result<Self, TranscriptionError> {
        let compatibility = model_compatibility(config);
        if let Some(reason) = compatibility.reason {
            return Err(TranscriptionError::failure(reason));
        }
        let vendor = config.provider.clone();
        let profile = config.profile.clone();
        let binding = OnceLock::new();
        let resolve_key: KeyResolver = Arc::new(move || {
            let Some(name) = &profile else {
                return Err(TranscriptionError::failure(format!(
                    "Meeting live transcription requires an API key profile. Set meeting.{vendor}.profile in ycoding.json."
                )));
            };
            let pinned = binding.get_or_init(|| {
                credentials
                    .bind(
                        vendor.as_str().into(),
                        vendor.as_str().into(),
                        name.as_str().into(),
                    )
                    .ok()
            });
            pinned.as_ref().and_then(|saved| live_key(&credentials, saved)).ok_or_else(|| {
                TranscriptionError::failure(format!(
                    "Meeting API-key profile changed or unavailable. Reselect meeting.{vendor}.profile before sending audio."
                ))
            })
        });
        Ok(Self {
            config: config.clone(),
            resolve_key,
            loopback_port: None,
            state: Mutex::new(ProviderState {
                initialized: false,
                disposed: false,
                metrics: None,
            }),
        })
    }
}

pub fn create_live_provider_loopback(
    config: &TranscriptionConfig,
    api_key: String,
    port: u16,
) -> Result<Arc<dyn TranscriptionProvider>, TranscriptionError> {
    if !is_live_provider(&config.provider) {
        return Err(TranscriptionError::failure("Unsupported provider"));
    }
    let compatibility = model_compatibility(config);
    if let Some(reason) = compatibility.reason {
        return Err(TranscriptionError::failure(reason));
    }
    let resolve_key: KeyResolver = Arc::new(move || Ok(api_key.clone()));
    Ok(Arc::new(LiveTranscriptionProvider {
        config: config.clone(),
        resolve_key,
        loopback_port: Some(port),
        state: Mutex::new(ProviderState {
            initialized: false,
            disposed: false,
            metrics: None,
        }),
    }))
}

pub async fn list_models(config: &TranscriptionConfig) -> Result<Vec<Value>, TranscriptionError> {
    if is_live_provider(&config.provider) {
        return Ok(LIVE_MODELS
            .iter()
            .map(|model| {
                json!({
                    "id": model.id,
                    "provider": model.provider,
                    "language": model.language,
                    "task": "transcribe",
                    "architecture": model.architecture,
                    "installed": true,
                })
            })
            .collect());
    }
    let worker = Worker::new(config.clone(), true);
    let response = worker
        .request(
            request(
                "inventory",
                [
                    ("models", model_ids()),
                    ("cacheDir", json!(config.cache_dir)),
                ],
            ),
            None,
        )
        .await;
    worker.close().await;
    let inventory = response?
        .get("inventory")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| {
            TranscriptionError::failure("Transcription worker omitted model inventory")
        })?;
    Ok(MODELS
        .iter()
        .map(|model| {
            let mut value = json!({
                "id": model.id,
                "provider": model.provider,
                "language": model.language,
                "task": "transcribe",
                "architecture": model.architecture,
                "installed": false,
            });
            if let Some(Value::Object(found)) = inventory
                .iter()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(model.id))
            {
                for (key, entry) in found {
                    value[key] = entry.clone();
                }
            }
            value
        })
        .collect())
}

pub async fn install_model(
    model: &str,
    authorized: bool,
    config: &TranscriptionConfig,
) -> Result<(), TranscriptionError> {
    if !authorized {
        return Err(TranscriptionError::failure(
            "Model installation requires explicit authorization",
        ));
    }
    if !MODELS
        .iter()
        .any(|known| known.id == model && known.provider == HUGGING_FACE)
    {
        return Err(TranscriptionError::failure("Unsupported model"));
    }
    let worker = Worker::new(config.with_model(model), false);
    let response = worker
        .request(
            request(
                "install",
                [
                    ("model", json!(model)),
                    ("models", model_ids()),
                    ("cacheDir", json!(config.cache_dir)),
                    ("authorized", json!(true)),
                ],
            ),
            None,
        )
        .await;
    worker.close().await;
    response.map(|_| ())
}

fn model_ids() -> Value {
    Value::Array(
        MODELS
            .iter()
            .filter(|model| model.provider == HUGGING_FACE)
            .map(|model| json!(model.id))
            .collect(),
    )
}

fn request<const N: usize>(operation: &str, fields: [(&str, Value); N]) -> Map<String, Value> {
    let mut message = Map::new();
    message.insert("op".into(), json!(operation));
    for (key, value) in fields {
        message.insert(key.into(), value);
    }
    message
}

struct ProviderState {
    initialized: bool,
    disposed: bool,
    metrics: Option<Metrics>,
}

struct HuggingFaceProvider {
    config: TranscriptionConfig,
    worker: Worker,
    state: Mutex<ProviderState>,
}

impl HuggingFaceProvider {
    fn state(&self) -> std::sync::MutexGuard<'_, ProviderState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn refresh(&self) {
        if self.worker.failed() {
            self.state().initialized = false;
        }
    }
}

impl TranscriptionProvider for HuggingFaceProvider {
    fn id(&self) -> &str {
        HUGGING_FACE
    }

    fn initialize<'a>(
        &'a self,
        selected: &'a TranscriptionConfig,
    ) -> BoxFuture<'a, Result<(), TranscriptionError>> {
        Box::pin(async move {
            if self.state().disposed {
                return Err(TranscriptionError::failure(
                    "Transcription provider is disposed",
                ));
            }
            if *selected != self.config {
                return Err(TranscriptionError::failure(
                    "Provider configuration changes require creating a provider",
                ));
            }
            if self.state().initialized {
                return Ok(());
            }
            let mut message = selected.to_value();
            let Value::Object(fields) = &mut message else {
                unreachable!("configuration serializes as an object")
            };
            fields.insert("op".into(), json!("initialize"));
            fields.insert("models".into(), model_ids());
            let response = self.worker.request(std::mem::take(fields), None).await?;
            let mut state = self.state();
            state.initialized = true;
            state.metrics = Some(metrics(&response));
            Ok(())
        })
    }

    fn transcribe<'a>(
        &'a self,
        chunk: &'a AudioChunk,
        context: TranscribeContext,
    ) -> BoxFuture<'a, Result<Vec<Transcript>, TranscriptionError>> {
        Box::pin(async move {
            self.refresh();
            let (initialized, disposed) = {
                let state = self.state();
                (state.initialized, state.disposed)
            };
            if !initialized || disposed {
                return Err(TranscriptionError::failure(
                    "Transcription provider is not initialized",
                ));
            }
            if context
                .signal
                .as_ref()
                .is_some_and(|signal| *signal.borrow())
            {
                return Err(TranscriptionError::cancelled());
            }
            if chunk.id.is_empty()
                || chunk.id.len() > 128
                || !chunk.start_ms.is_finite()
                || chunk.start_ms < 0.0
            {
                return Err(TranscriptionError::failure("Invalid audio chunk metadata"));
            }
            if !(8000..=192_000).contains(&chunk.sample_rate) {
                return Err(TranscriptionError::failure(
                    "Audio sample rate must be between 8000 and 192000 Hz",
                ));
            }
            if chunk.samples.is_empty() {
                return Ok(Vec::new());
            }
            if chunk.samples.len() > chunk.sample_rate as usize * self.config.chunk_seconds as usize
            {
                return Err(TranscriptionError {
                    kind: ErrorKind::ChunkLimit,
                    message: "Audio chunk exceeds the configured duration limit".into(),
                });
            }
            if chunk.samples.iter().any(|sample| !sample.is_finite()) {
                return Err(TranscriptionError::failure("Audio samples must be finite"));
            }
            if context.hints.len() > 64
                || context
                    .hints
                    .iter()
                    .any(|hint| hint.encode_utf16().count() > 512)
                || context.hints.iter().map(String::len).sum::<usize>() > 8192
            {
                return Err(TranscriptionError::failure(
                    "Transcription hints exceed the count or size limit",
                ));
            }
            let message = request(
                "transcribe",
                [
                    (
                        "chunk",
                        json!({
                            "id": chunk.id,
                            "source": chunk.source.as_str(),
                            "startMs": number(chunk.start_ms),
                            "sampleRate": chunk.sample_rate,
                            "samples": samples_base64(&chunk.samples),
                        }),
                    ),
                    ("hints", json!(context.hints)),
                ],
            );
            let response = self.worker.request(message, context.signal).await;
            self.refresh();
            let response = response?;
            let results = response
                .get("results")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    TranscriptionError::failure("Transcription worker omitted transcript results")
                })?;
            let update = metrics(&response);
            let mut state = self.state();
            let merged = state.metrics.get_or_insert_with(Metrics::default);
            merged.device = update.device.or(merged.device.take());
            merged.warning = update.warning.or(merged.warning.take());
            drop(state);
            Ok(results
                .iter()
                .filter_map(|item| {
                    Some(Transcript {
                        start_ms: item.get("startMs")?.as_f64()?,
                        end_ms: item.get("endMs")?.as_f64()?,
                        text: item.get("text")?.as_str()?.into(),
                        translation: None,
                    })
                })
                .collect())
        })
    }

    fn health_check(&self) -> BoxFuture<'_, Result<Health, TranscriptionError>> {
        Box::pin(async move {
            self.refresh();
            let (initialized, disposed, known) = {
                let state = self.state();
                (state.initialized, state.disposed, state.metrics.clone())
            };
            if !initialized || disposed {
                return Ok(Health {
                    healthy: false,
                    initialized: false,
                    metrics: known,
                });
            }
            let response = self.worker.request(request("health", []), None).await;
            self.refresh();
            let healthy = response?
                .get("healthy")
                .and_then(Value::as_bool)
                .ok_or_else(|| {
                    TranscriptionError::failure("Transcription worker omitted health status")
                })?;
            Ok(Health {
                healthy,
                initialized: true,
                metrics: self.state().metrics.clone(),
            })
        })
    }

    fn dispose(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if std::mem::replace(&mut self.state().disposed, true) {
                return;
            }
            self.worker.close().await;
            let mut state = self.state();
            state.initialized = false;
            state.metrics = None;
        })
    }
}

struct LiveTranscriptionProvider {
    config: TranscriptionConfig,
    resolve_key: KeyResolver,
    loopback_port: Option<u16>,
    state: Mutex<ProviderState>,
}

impl LiveTranscriptionProvider {
    fn state(&self) -> std::sync::MutexGuard<'_, ProviderState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    async fn api_key(&self) -> Result<String, TranscriptionError> {
        let resolver = self.resolve_key.clone();
        let result = crate::exec::spawn_blocking(move || resolver())
            .await
            .map_err(|_| TranscriptionError::failure("Failed to resolve API key profile"))
            .and_then(|value| value);
        let mut state = self.state();
        if state.disposed {
            return Err(TranscriptionError::failure(
                "Transcription provider is disposed",
            ));
        }
        if result.is_err() {
            state.initialized = false;
            state.metrics = None;
        }
        result
    }
}

fn resample_16k_i16(samples: &[f32], sample_rate: u32) -> Vec<i16> {
    let to_i16 = |s: f32| (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
    if sample_rate == 16_000 {
        return samples.iter().copied().map(to_i16).collect();
    }
    let out_len = ((samples.len() as u64 * 16_000) / u64::from(sample_rate)).max(1) as usize;
    let ratio = sample_rate as f64 / 16_000.0;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = (pos.floor() as usize).min(samples.len().saturating_sub(1));
        let next = (idx + 1).min(samples.len().saturating_sub(1));
        let frac = (pos - idx as f64) as f32;
        let sample = samples[idx] + (samples[next] - samples[idx]) * frac;
        out.push(to_i16(sample));
    }
    out
}

fn live_instructions(config: &TranscriptionConfig, hints: &[String]) -> String {
    let mut text = if config.provider == GOOGLE_LIVE && config.model == "gemini-4-live-translate" {
        format!(
            "Translate meeting audio accurately into {}. Keep technical names and product identifiers intact.",
            config.language
        )
    } else {
        "Listen quietly to the meeting audio and transcribe spoken words accurately without extra commentary."
            .to_owned()
    };
    if !hints.is_empty() {
        text.push_str(" Vocabulary hints: ");
        text.push_str(&hints.join(", "));
        text.push('.');
    }
    text
}

impl TranscriptionProvider for LiveTranscriptionProvider {
    fn id(&self) -> &str {
        &self.config.provider
    }

    fn pins_profile(&self) -> bool {
        true
    }

    fn initialize<'a>(
        &'a self,
        selected: &'a TranscriptionConfig,
    ) -> BoxFuture<'a, Result<(), TranscriptionError>> {
        Box::pin(async move {
            if self.state().disposed {
                return Err(TranscriptionError::failure(
                    "Transcription provider is disposed",
                ));
            }
            if *selected != self.config {
                return Err(TranscriptionError::failure(
                    "Provider configuration changes require creating a provider",
                ));
            }
            self.api_key().await?;
            let mut state = self.state();
            if state.disposed {
                return Err(TranscriptionError::failure(
                    "Transcription provider is disposed",
                ));
            }
            state.initialized = true;
            state.metrics = Some(Metrics {
                device: Some("cloud-live".into()),
                warning: None,
            });
            Ok(())
        })
    }

    fn transcribe<'a>(
        &'a self,
        chunk: &'a AudioChunk,
        context: TranscribeContext,
    ) -> BoxFuture<'a, Result<Vec<Transcript>, TranscriptionError>> {
        self.live_chunk(chunk, context, TranscriptUse::Preview)
    }

    fn transcribe_confirmed<'a>(
        &'a self,
        chunk: &'a AudioChunk,
        context: TranscribeContext,
    ) -> BoxFuture<'a, Result<Vec<Transcript>, TranscriptionError>> {
        self.live_chunk(chunk, context, TranscriptUse::Evidence)
    }

    fn health_check(&self) -> BoxFuture<'_, Result<Health, TranscriptionError>> {
        Box::pin(async move {
            let initialized = self.state().initialized;
            let valid = initialized && self.api_key().await.is_ok();
            let state = self.state();
            Ok(Health {
                healthy: valid && state.initialized && !state.disposed,
                initialized: state.initialized,
                metrics: state.metrics.clone(),
            })
        })
    }

    fn dispose(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let mut state = self.state();
            state.disposed = true;
            state.initialized = false;
            state.metrics = None;
        })
    }
}

enum TranscriptUse {
    Preview,
    Evidence,
}

impl LiveTranscriptionProvider {
    fn live_chunk<'a>(
        &'a self,
        chunk: &'a AudioChunk,
        context: TranscribeContext,
        purpose: TranscriptUse,
    ) -> BoxFuture<'a, Result<Vec<Transcript>, TranscriptionError>> {
        Box::pin(async move {
            let (initialized, disposed) = {
                let state = self.state();
                (state.initialized, state.disposed)
            };
            if !initialized || disposed {
                return Err(TranscriptionError::failure(
                    "Transcription provider is not initialized",
                ));
            }
            if context
                .signal
                .as_ref()
                .is_some_and(|signal| *signal.borrow())
            {
                return Err(TranscriptionError::cancelled());
            }
            if chunk.id.is_empty()
                || chunk.id.len() > 128
                || !chunk.start_ms.is_finite()
                || chunk.start_ms < 0.0
            {
                return Err(TranscriptionError::failure("Invalid audio chunk metadata"));
            }
            if !(8000..=192_000).contains(&chunk.sample_rate) {
                return Err(TranscriptionError::failure(
                    "Audio sample rate must be between 8000 and 192000 Hz",
                ));
            }
            if chunk.samples.is_empty() {
                return Ok(Vec::new());
            }
            if chunk.samples.len() > chunk.sample_rate as usize * self.config.chunk_seconds as usize
            {
                return Err(TranscriptionError {
                    kind: ErrorKind::ChunkLimit,
                    message: "Audio chunk exceeds the configured duration limit".into(),
                });
            }
            if chunk.samples.iter().any(|sample| !sample.is_finite()) {
                return Err(TranscriptionError::failure("Audio samples must be finite"));
            }
            if context.hints.len() > 64
                || context
                    .hints
                    .iter()
                    .any(|hint| hint.encode_utf16().count() > 512)
                || context.hints.iter().map(String::len).sum::<usize>() > 8192
            {
                return Err(TranscriptionError::failure(
                    "Transcription hints exceed the count or size limit",
                ));
            }
            let api_key = self.api_key().await?;
            if context
                .signal
                .as_ref()
                .is_some_and(|signal| *signal.borrow())
            {
                return Err(TranscriptionError::cancelled());
            }
            let pcm = resample_16k_i16(&chunk.samples, chunk.sample_rate);
            let duration_ms = (chunk.samples.len() as f64 / f64::from(chunk.sample_rate)) * 1000.0;
            let provider = if self.config.provider == OPENAI_LIVE {
                ycoding_ai::live::Provider::OpenAi
            } else {
                ycoding_ai::live::Provider::Gemini
            };
            let voice = live_voice(&self.config).to_owned();
            let translation = (self.config.provider == GOOGLE_LIVE
                && self.config.model == "gemini-4-live-translate")
                .then(|| ycoding_ai::voice::TranslationConfig {
                    target_language_code: self.config.language.clone(),
                    echo_target_language: self.config.echo_target_language,
                });
            let live_config = ycoding_ai::live::Config {
                provider,
                model: self.config.model.clone(),
                voice,
                api_key,
                instructions: live_instructions(&self.config, &context.hints),
                translation,
            };
            let (cmd_tx, cmd_rx) = async_channel::bounded(16);
            let (evt_tx, evt_rx) = async_channel::bounded(32);
            let port = self.loopback_port;
            let session_task = crate::exec::spawn_local(async move {
                match port {
                    Some(port) => {
                        ycoding_ai::live::run_loopback(live_config, cmd_rx, evt_tx, port).await
                    }
                    None => ycoding_ai::live::run(live_config, cmd_rx, evt_tx).await,
                }
            });
            let limit = Duration::from_millis(self.config.request_timeout_ms.min(60_000));
            let outcome = crate::exec::timeout(limit, async {
                loop {
                    match evt_rx.recv().await {
                        Ok(ycoding_ai::live::Event::Ready) => break,
                        Ok(_) => continue,
                        Err(_) => {
                            return Err(TranscriptionError::failure(
                                "Live transcription session closed before ready",
                            ));
                        }
                    }
                }
                for frame in pcm.chunks(8_000) {
                    if context
                        .signal
                        .as_ref()
                        .is_some_and(|signal| *signal.borrow())
                    {
                        let _ = cmd_tx.try_send(ycoding_ai::live::Command::Cancel);
                        return Err(TranscriptionError::cancelled());
                    }
                    cmd_tx
                        .send(ycoding_ai::live::Command::Audio(frame.to_vec()))
                        .await
                        .map_err(|_| {
                            TranscriptionError::failure("Live transcription audio stream closed")
                        })?;
                }
                let mut partial = None;
                let mut segments = Vec::new();
                let mut translation = None;
                loop {
                    if context
                        .signal
                        .as_ref()
                        .is_some_and(|signal| *signal.borrow())
                    {
                        let _ = cmd_tx.try_send(ycoding_ai::live::Command::Cancel);
                        return Err(TranscriptionError::cancelled());
                    }
                    match evt_rx.recv().await {
                        Ok(ycoding_ai::live::Event::Transcript { text, finalized }) => {
                            let trimmed = text.trim();
                            if !trimmed.is_empty() {
                                if finalized {
                                    segments.push(trimmed.to_owned());
                                    partial = None;
                                } else {
                                    partial = Some(text);
                                }
                            }
                        }
                        Ok(ycoding_ai::live::Event::Translation {
                            original,
                            text,
                            target_language,
                        }) => {
                            if !text.trim().is_empty() {
                                partial = None;
                                segments.push(text.trim().to_owned());
                                translation = Some(Translation {
                                    original,
                                    target_language,
                                });
                            }
                        }
                        Ok(
                            ycoding_ai::live::Event::Interrupted
                            | ycoding_ai::live::Event::SpeechStarted,
                        ) => {
                            partial = None;
                        }
                        Ok(ycoding_ai::live::Event::TurnEnd { .. }) => {
                            if matches!(purpose, TranscriptUse::Preview)
                                && self.config.provider == OPENAI_LIVE
                                && self.config.model.starts_with("gpt-live")
                                && segments.is_empty()
                                && let Some(text) = partial.take()
                            {
                                segments.push(text.trim().to_owned());
                            }
                            break;
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                let _ = cmd_tx.try_send(ycoding_ai::live::Command::Cancel);
                if partial.is_some() && segments.is_empty() {
                    return Err(TranscriptionError::failure(
                        "Live transcription ended before the transcript was confirmed",
                    ));
                }
                let text = segments.join(" ");
                if text.trim().is_empty() {
                    Ok(Vec::new())
                } else {
                    Ok(vec![Transcript {
                        start_ms: chunk.start_ms,
                        end_ms: chunk.start_ms + duration_ms.max(1.0),
                        text,
                        translation,
                    }])
                }
            })
            .await;
            cmd_tx.close();
            let _ = crate::exec::timeout(Duration::from_secs(2), session_task).await;
            match outcome {
                Ok(result) => result,
                Err(_) => Err(TranscriptionError::failure("Live transcription timed out")),
            }
        })
    }
}

#[cfg(test)]
#[compio::test]
async fn stale_live_profile_rejects_a_nonempty_chunk_before_opening_transport() {
    use crate::resources::credential::Service;
    use ycoding_schema::{DomainEncode, credential};
    use ycoding_store::{Catalog, Metadata, Options, Store, resources};
    let store = Store::disposable(
        Options::core(),
        Catalog::new(1, resources::TABLES),
        Metadata::new([7; 16], 1),
    )
    .unwrap();
    let service = Service::new(store.client());
    let config = TranscriptionConfig::parse(&json!({"provider":"openai", "model":"gpt-live-1.1", "profile":"meeting", "voice":"vesper", "requestTimeoutMs":500})).unwrap();
    let save = async |now| {
        let value = credential::Value::Key(credential::Key {
            key: "synthetic-live".into(),
            metadata: None,
        });
        service
            .create(
                format!("fixture-{now}").into(),
                "openai".into(),
                Some("meeting".into()),
                resources::Secret::new(value.encode()).unwrap(),
                now,
            )
            .await
            .unwrap();
    };
    save(1).await;
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider = LiveTranscriptionProvider::from_profile(&config, service.clone()).unwrap();
    provider.loopback_port = Some(listener.local_addr().unwrap().port());
    provider.initialize(&config).await.unwrap();
    save(2).await;
    let chunk = AudioChunk {
        id: "chunk".into(),
        source: super::pcm::AudioSource::Remote,
        start_ms: 0.0,
        sample_rate: 16_000,
        samples: vec![0.1; 160],
    };
    let result = provider
        .transcribe_confirmed(&chunk, TranscribeContext::default())
        .await
        .unwrap_err();
    assert!(
        compio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err(),
        "a stale profile opened the loopback transport"
    );
    assert_eq!(result.kind, ErrorKind::Failure);
    assert!(result.message.contains("profile"));
    assert!(!provider.health_check().await.unwrap().healthy);
    provider.dispose().await;
    service.shutdown().await.unwrap();
    store.shutdown().unwrap();
}

#[cfg(test)]
#[compio::test]
async fn stale_live_profile_survives_retries_and_analysis_only_configure_without_rebinding() {
    use super::{
        bridge::CaptureMessage,
        config::MeetingConfig,
        pcm::AudioSource,
        runtime::{HEARTBEAT_TIMEOUT, MeetingRuntime, ProviderFactory, RuntimeOptions},
        store::{MeetingDatabase, uuid},
    };
    use ycoding_schema::{DomainEncode, credential::Key};
    use ycoding_store::resources::Secret;

    let directory = std::env::temp_dir().join(format!("meeting-retry-{}", uuid().unwrap()));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("meetings.redb");
    let store = crate::test_support::store();
    let service = credential::Service::new(store.client());
    let save = async |key: &str, now| {
        let value = ycoding_schema::credential::Value::Key(Key {
            key: key.into(),
            metadata: None,
        });
        service
            .create(
                "fixture".into(),
                "openai".into(),
                Some("meeting".into()),
                Secret::new(value.encode()).unwrap(),
                now,
            )
            .await
            .unwrap()
    };
    let initial = save("synthetic-live", 1).await;
    let bind = || {
        service
            .bind("openai".into(), "openai".into(), "meeting".into())
            .unwrap()
    };
    let original = bind();
    assert!(live_key(&service, &original).is_some());
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let loads = Arc::new(AtomicU64::new(0));
    let count = loads.clone();
    let credentials = service.clone();
    let factory: ProviderFactory = Arc::new(move |config| {
        count.fetch_add(1, Ordering::SeqCst);
        let mut provider = LiveTranscriptionProvider::from_profile(config, credentials.clone())?;
        provider.loopback_port = Some(port);
        Ok(Arc::new(provider))
    });
    let config = MeetingConfig::parse(&json!({
        "transcription": {
            "provider":"openai", "model":"gpt-live-1.1", "voice":"vesper", "profile":"meeting",
            "chunkSeconds":1, "overlapSeconds":0, "requestTimeoutMs":500
        },
        "analysis": {"incremental":true}
    }))
    .unwrap();
    let runtime = MeetingRuntime::new(RuntimeOptions {
        directory: directory.clone(),
        database: MeetingDatabase::open(&path).unwrap(),
        config: config.clone(),
        create_session: Arc::new(|_, _| Box::pin(async { Ok("ses_one".into()) })),
        provider_factory: Some(factory),
        heartbeat_timeout: HEARTBEAT_TIMEOUT,
        generate: None,
        mcp: None,
    })
    .await
    .unwrap();
    let armed = runtime.control(json!({"action":"start"})).await.unwrap();
    let id = armed["meeting"]["id"].as_str().unwrap();
    assert_eq!(armed["health"]["status"], "ready");
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    let started = runtime
        .capture(CaptureMessage::Start {
            capture_id: "capture".into(),
            microphone: false,
        })
        .await
        .unwrap();
    assert_eq!(started, json!({"accepted":true}));
    save("synthetic-rotated", 2).await;
    let rotated = save("synthetic-live", 3).await;
    assert!(rotated.id() == initial.id() && rotated.label() == initial.label());
    assert!(rotated.account_generation() > initial.account_generation());
    assert!(live_key(&service, &original).is_none());
    assert!(live_key(&service, &bind()).is_some());
    let accepted = runtime
        .capture(CaptureMessage::Audio {
            capture_id: "capture".into(),
            source: AudioSource::Remote,
            sequence: 0,
            start_ms: 0.0,
            sample_rate: 16_000,
            samples: vec![0.2; 16_000],
        })
        .await
        .unwrap();
    assert_eq!(accepted, json!({"accepted":true, "duplicate":false}));
    runtime.settled().await;
    let failed = runtime.database().jobs(id).unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["status"], "failed");
    assert_eq!(failed[0]["attempts"], 1);
    assert!(failed[0]["error"].as_str().unwrap().contains("profile"));
    assert_eq!(
        runtime
            .capture(CaptureMessage::Heartbeat {
                capture_id: "capture".into()
            })
            .await
            .unwrap(),
        json!({"stop":true, "reason":"inference_failed"})
    );
    assert!(runtime.database().segments(id, -1, 1).unwrap().is_empty());
    assert!(
        compio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );

    let mut analysis_only = config;
    analysis_only.analysis.incremental = false;
    let retry = json!({"action":"retry", "meetingID":id});
    let configure = json!({"action":"configure", "config":analysis_only.to_value()});
    let mut outcomes = Vec::new();
    for action in [&retry, &retry, &configure, &retry] {
        let result = runtime.control(action.clone()).await;
        runtime.settled().await;
        let connected = compio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_ok();
        outcomes.push((
            action["action"].as_str().unwrap(),
            result,
            connected,
            runtime.database().jobs(id).unwrap(),
            runtime.status(Some(id)).unwrap(),
        ));
    }
    let retained = runtime.status(Some(id)).unwrap();
    assert_eq!(retained["audio"]["error"], failed[0]["error"]);
    let detail = retained["meeting"]["error"].as_str().unwrap();
    assert!(detail.contains("profile"));
    let settings = directory.join("settings.json");
    let saved = async || match crate::exec::fs::read(&settings).await {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("cannot read meeting settings: {error}"),
    };
    let before = saved().await;
    let mut timeout_only = retained["config"].clone();
    assert_eq!(timeout_only["transcription"]["requestTimeoutMs"], 500);
    timeout_only["transcription"]["requestTimeoutMs"] = json!(750);
    let timeout = json!({"action":"configure", "config":timeout_only});
    let alternate = analysis_only.transcription.with_model("gpt-live-1");
    assert!(model_compatibility(&alternate).supported);
    let select = json!({"action":"model-select", "model":alternate.model});
    let mut guarded = Vec::new();
    for (step, action) in [
        ("requestTimeoutMs", &timeout),
        ("retry after timeout edit", &retry),
        ("live model selection", &select),
        ("retry after model edit", &retry),
    ] {
        let result = runtime.control(action.clone()).await;
        runtime.settled().await;
        let connected = compio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_ok();
        guarded.push((
            step,
            result,
            connected,
            saved().await == before,
            runtime.database().jobs(id).unwrap(),
            runtime.status(Some(id)).unwrap(),
        ));
    }
    runtime.close().await.unwrap();
    let reopened = MeetingDatabase::open(&path).unwrap();
    let jobs = reopened.jobs(id).unwrap();
    let segments = reopened.segments(id, -1, 1).unwrap();
    reopened.close().await.unwrap();
    service.shutdown().await.unwrap();
    store.shutdown().unwrap();
    std::fs::remove_dir_all(directory).unwrap();

    for (action, result, connected, current, state) in outcomes {
        assert!(!connected, "{action} opened transport for retained audio");
        assert_eq!(current, failed, "{action} changed the failed job");
        assert_eq!(state["health"]["status"], "error");
        assert_eq!(state["health"]["error"], failed[0]["error"]);
        assert_eq!(state["audio"]["backlog"], 1);
        assert_eq!(state["segments"], json!([]));
        assert!(state["config"]["transcription"] == analysis_only.transcription.to_value());
        match result {
            Ok(_) => {
                assert_eq!(action, "configure", "a stale retry reported success");
                assert_eq!(state["config"]["analysis"]["incremental"], false);
            }
            Err(error) => assert!(
                error.0.contains("profile"),
                "{action} lost the profile error"
            ),
        }
    }
    for (step, result, connected, unchanged, current, state) in guarded {
        assert!(!connected, "{step} opened transport for retained audio");
        let Err(error) = result else {
            panic!("{step} was accepted with a stale live profile");
        };
        let reason = error.0.to_ascii_lowercase();
        assert!(
            reason.contains("profile") || reason.contains("retained") && reason.contains("audio"),
            "{step} did not explain why retained audio was refused"
        );
        assert!(unchanged, "{step} changed saved settings");
        assert!(
            state["config"] == retained["config"],
            "{step} changed the configuration"
        );
        assert_eq!(current, failed, "{step} changed the failed job");
        assert_eq!(state["audio"]["backlog"], 1);
        assert_eq!(state["audio"]["error"], retained["audio"]["error"]);
        assert_eq!(state["meeting"]["error"], retained["meeting"]["error"]);
        assert_eq!(state["health"], retained["health"]);
        assert_eq!(state["segments"], json!([]));
    }
    assert_eq!(
        loads.load(Ordering::SeqCst),
        1,
        "the live provider was rebound"
    );
    assert_eq!(jobs, failed);
    assert!(segments.is_empty());
}

fn metrics(response: &Value) -> Metrics {
    let text = |key: &str| {
        response
            .get("metrics")
            .and_then(|metrics| metrics.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    Metrics {
        device: text("device"),
        warning: text("warning"),
    }
}

struct Shared {
    next_id: AtomicU64,
    dead: AtomicBool,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, TranscriptionError>>>>,
    stderr_tail: Mutex<String>,
}

impl Shared {
    fn fail_all(&self, error: TranscriptionError) -> TranscriptionError {
        self.dead.store(true, Ordering::Release);
        let error = if error.kind == ErrorKind::Cancelled {
            error
        } else {
            let tail = self
                .stderr_tail
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .trim()
                .to_owned();
            let detail = match tail.lines().last() {
                Some(line) => format!("{}: {line}", error.message),
                None => error.message,
            };
            TranscriptionError::failure(sanitize_error(&detail))
        };
        let pending = std::mem::take(
            &mut *self
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        for (_, sender) in pending {
            let _ = sender.send(Err(error.clone()));
        }
        error
    }

    fn append_stderr(&self, bytes: &[u8]) {
        let mut tail = self
            .stderr_tail
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        tail.push_str(&String::from_utf8_lossy(bytes));
        let characters = tail.chars().count();
        if characters > MAX_STDERR_CHARACTERS {
            *tail = tail
                .chars()
                .skip(characters - MAX_STDERR_CHARACTERS)
                .collect();
        }
        let lines: Vec<_> = tail.split('\n').collect();
        if lines.len() > MAX_STDERR_LINES {
            *tail = lines[lines.len() - MAX_STDERR_LINES..].join("\n");
        }
    }
}

struct Live {
    control: Control,
    exit: watch::Receiver<bool>,
    monitor: TaskHandle<()>,
}

struct Worker {
    config: TranscriptionConfig,
    offline: bool,
    shared: Arc<Shared>,
    live: maitake_sync::Mutex<Option<Live>>,
}

impl Worker {
    fn new(config: TranscriptionConfig, offline: bool) -> Self {
        Self {
            config,
            offline,
            shared: Arc::new(Shared {
                next_id: AtomicU64::new(0),
                dead: AtomicBool::new(false),
                pending: Mutex::new(HashMap::new()),
                stderr_tail: Mutex::new(String::new()),
            }),
            live: maitake_sync::Mutex::new(None),
        }
    }

    fn failed(&self) -> bool {
        self.shared.dead.load(Ordering::Acquire)
    }

    async fn control(&self) -> Result<Control, TranscriptionError> {
        let mut live = self.live.lock().await;
        if let Some(live) = live.as_ref() {
            return Ok(live.control.clone());
        }
        let mut command =
            process::Command::new(self.config.python_executable.clone(), ["-c", WORKER_SOURCE]);
        command
            .env
            .insert("HF_HUB_CACHE".into(), self.config.cache_dir.clone());
        if self.offline {
            command.env.insert("HF_HUB_OFFLINE".into(), "1".into());
            command
                .env
                .insert("TRANSFORMERS_OFFLINE".into(), "1".into());
            command
                .env
                .insert("HF_HUB_DISABLE_TELEMETRY".into(), "1".into());
        }
        let mut child = process::spawn(command).await.map_err(|_| {
            self.shared.fail_all(TranscriptionError::failure(
                "Transcription worker failed to start",
            ))
        })?;
        let control = child.control();
        let Some(output) = child.take_output() else {
            return Err(self.shared.fail_all(TranscriptionError::failure(
                "Transcription worker failed to start",
            )));
        };
        let (exited, exit) = watch::channel(false);
        let reader = crate::exec::spawn(read_output(self.shared.clone(), control.clone(), output));
        let shared = self.shared.clone();
        let monitor = crate::exec::spawn(async move {
            let status = child.wait().await.ok().and_then(|exit| exit.code);
            let _ = reader.await;
            shared.fail_all(TranscriptionError::failure(format!(
                "Transcription worker exited ({})",
                status.map_or("signal".to_owned(), |code| code.to_string())
            )));
            let _ = exited.send(true);
        });
        *live = Some(Live {
            control: control.clone(),
            exit,
            monitor,
        });
        Ok(control)
    }

    async fn request(
        &self,
        mut message: Map<String, Value>,
        mut signal: Option<watch::Receiver<bool>>,
    ) -> Result<Value, TranscriptionError> {
        if signal.as_ref().is_some_and(|signal| *signal.borrow()) {
            return Err(TranscriptionError::cancelled());
        }
        if self.failed() {
            return Err(TranscriptionError::failure(
                "Transcription worker is unavailable",
            ));
        }
        let control = self.control().await?;
        let id = (self.shared.next_id.fetch_add(1, Ordering::AcqRel) + 1).to_string();
        message.insert("id".into(), json!(id));
        let mut line = Value::Object(message).to_string();
        line.push('\n');
        if line.len() > MAX_REQUEST_BYTES {
            return Err(TranscriptionError::failure(
                "Transcription request exceeds the protocol limit",
            ));
        }
        let (sender, mut response) = oneshot::channel();
        self.shared
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(id, sender);
        if control.write(line.into_bytes()).await.is_err() {
            let error = self.shared.fail_all(TranscriptionError::failure(
                "Could not write to transcription worker",
            ));
            let _ = control.signal(KillSignal::Term).await;
            return Err(error);
        }
        let cancelled = async {
            match signal.as_mut() {
                Some(signal) => {
                    let _ = signal.wait_for(|cancelled| *cancelled).await;
                }
                None => std::future::pending().await,
            }
        };
        let sleep =
            crate::exec::sleep(Duration::from_millis(self.config.request_timeout_ms)).fuse();
        let cancelled = cancelled.fuse();
        futures_util::pin_mut!(sleep, cancelled);
        futures_util::select! {
            result = response => result.unwrap_or_else(|_| Err(TranscriptionError::failure("Transcription worker is unavailable"))),
            _ = sleep => {
                let error = self.shared.fail_all(TranscriptionError::failure("Transcription worker request timed out"));
                let _ = control.kill(KillOptions { signal: KillSignal::Kill, force_kill_after: Some(Duration::ZERO) }).await;
                Err(error)
            }
            _ = cancelled => {
                let error = self.shared.fail_all(TranscriptionError::cancelled());
                let _ = control.signal(KillSignal::Term).await;
                Err(error)
            }
        }
    }

    async fn close(&self) {
        self.shared
            .fail_all(TranscriptionError::failure("Transcription worker closed"));
        let Some(mut live) = self.live.lock().await.take() else {
            return;
        };
        let _ = live.control.close_input().await;
        let _ = live
            .control
            .kill(KillOptions {
                signal: KillSignal::Term,
                force_kill_after: Some(TERMINATE_GRACE),
            })
            .await;
        if crate::exec::timeout(EXIT_WAIT, live.exit.wait_for(|exited| *exited))
            .await
            .is_err()
        {
            live.control.terminate_now();
            live.monitor.abort();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(live) = self.live.try_lock()
            && let Some(live) = live.as_ref()
        {
            live.control.terminate_now();
        }
    }
}

async fn read_output(shared: Arc<Shared>, control: Control, output: OutputReceiver) {
    let mut buffer: Vec<u8> = Vec::new();
    while let Ok(chunk) = output.recv().await {
        match chunk.kind {
            StreamKind::Stderr => shared.append_stderr(&chunk.bytes),
            StreamKind::Stdout => {
                buffer.extend_from_slice(&chunk.bytes);
                while let Some(newline) = buffer.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=newline).collect();
                    if line.len() - 1 > MAX_RESPONSE_BYTES
                        || !receive(&shared, &line[..line.len() - 1])
                    {
                        shared.fail_all(TranscriptionError::failure(
                            if line.len() - 1 > MAX_RESPONSE_BYTES {
                                "Transcription worker response exceeds the protocol limit"
                            } else {
                                "Transcription worker returned invalid JSON"
                            },
                        ));
                        control.terminate_now();
                        return;
                    }
                }
                if buffer.len() > MAX_RESPONSE_BYTES {
                    shared.fail_all(TranscriptionError::failure(
                        "Transcription worker response exceeds the protocol limit",
                    ));
                    control.terminate_now();
                    return;
                }
            }
            StreamKind::Fd(_) => (),
        }
    }
}

fn receive(shared: &Shared, line: &[u8]) -> bool {
    let Ok(response) = serde_json::from_slice::<Value>(line) else {
        return false;
    };
    if !valid_response(&response) {
        return false;
    }
    let Some(sender) = shared
        .pending
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(response["id"].as_str().unwrap_or_default())
    else {
        return true;
    };
    let _ = sender.send(if response["ok"] == Value::Bool(true) {
        Ok(response)
    } else {
        Err(TranscriptionError::failure(sanitize_error(
            response
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Transcription worker failed"),
        )))
    });
    true
}

fn valid_response(response: &Value) -> bool {
    let optional = |key: &str, check: fn(&Value) -> bool| response.get(key).is_none_or(check);
    response.get("id").is_some_and(Value::is_string)
        && response.get("ok").is_some_and(Value::is_boolean)
        && optional("error", Value::is_string)
        && optional("healthy", Value::is_boolean)
        && optional("results", |results| {
            results.as_array().is_some_and(|items| {
                items.iter().all(|item| {
                    item.get("startMs").is_some_and(Value::is_number)
                        && item.get("endMs").is_some_and(Value::is_number)
                        && item.get("text").is_some_and(Value::is_string)
                })
            })
        })
        && optional("metrics", |metrics| {
            metrics.as_object().is_some_and(|map| {
                [
                    "initializationMs",
                    "inferenceMs",
                    "realTimeFactor",
                    "peakMemoryMb",
                ]
                .iter()
                .all(|key| map.get(*key).is_none_or(Value::is_number))
                    && ["device", "warning"]
                        .iter()
                        .all(|key| map.get(*key).is_none_or(Value::is_string))
            })
        })
        && optional("inventory", |inventory| {
            inventory.as_array().is_some_and(|items| {
                items.iter().all(|item| {
                    item.get("id").is_some_and(Value::is_string)
                        && item.get("installed").is_some_and(Value::is_boolean)
                        && item.get("architecture").is_none_or(Value::is_string)
                        && item.get("reason").is_none_or(Value::is_string)
                })
            })
        })
}
