use crate::PrivateAudio;
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use yecho_core::{
    Preferences, VoiceKind, pronunciation::PronunciationDictionary, safe_text, style::ProfileStyle,
};
use zeroize::Zeroizing;

pub const CONTRACT_MAJOR: u32 = 2;
pub const SDK_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const INPUT_HZ: u32 = 16_000;
pub const OUTPUT_HZ: u32 = 24_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Error {
    pub code: &'static str,
    pub message: &'static str,
}

impl Error {
    pub const fn new(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;
pub(crate) const STALE: Error = Error::new(
    "stale_generation",
    "This action belongs to a different or ended call.",
);
pub(crate) const BUSY: Error = Error::new(
    "busy",
    "Leave the active destination before changing rooms or profiles.",
);
pub(crate) const EXPIRED: Error = Error::new(
    "expired",
    "Permission expired or was revoked. Review this destination again.",
);
pub(crate) const NOT_READY: Error =
    Error::new("not_ready", "The room is not ready for public speech.");
pub(crate) const NO_HOST: Error = Error::new(
    "host_unavailable",
    "This host did not supply the required device, store or credential access.",
);
pub(crate) const CLOSED: Error = Error::new("shutdown", "The voice engine has shut down.");
pub(crate) const FULL: Error = Error::new(
    "backpressure",
    "Delivery is full. Save and acknowledge final events before continuing.",
);

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Clone, Default)]
pub struct Cancellation {
    stopped: Arc<OnceLock<Instant>>,
    parents: Arc<[Cancellation]>,
    pub(crate) expires: Option<u64>,
    #[cfg(any(feature = "meet", feature = "discord"))]
    scope: Option<Arc<Target>>,
    #[cfg(feature = "meet")]
    attempt: Option<Arc<str>>,
    #[cfg(feature = "discord")]
    media: Option<Arc<std::sync::atomic::AtomicU64>>,
    #[cfg(feature = "discord")]
    epoch: Option<u64>,
    #[cfg(feature = "discord")]
    pub(crate) translation: Option<Arc<crate::discord::TranslationConsent>>,
    #[cfg(feature = "discord")]
    pub(crate) retention: Option<Arc<std::sync::Mutex<crate::recap::Speakers>>>,
}
impl Cancellation {
    pub(crate) fn for_call(target: &Target, expiry: u64, id: &str, translating: bool) -> Self {
        let _ = (target, id, translating);
        Self {
            #[cfg(any(feature = "meet", feature = "discord"))]
            scope: Some(Arc::new(target.clone())),
            #[cfg(feature = "meet")]
            attempt: Some(Arc::from(id)),
            #[cfg(feature = "discord")]
            media: matches!(target, Target::Discord { .. })
                .then(|| Arc::new(std::sync::atomic::AtomicU64::new(0))),
            #[cfg(feature = "discord")]
            translation: (translating && matches!(target, Target::Discord { .. }))
                .then(Arc::default),
            ..Self::until(expiry)
        }
    }
    #[cfg(feature = "meet")]
    pub(crate) fn attempt_id(&self) -> Option<&str> {
        self.attempt.as_deref()
    }
    #[cfg(feature = "discord")]
    pub(crate) fn invalidate_media(&self) {
        if let Some(media) = &self.media {
            media.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
    }
    pub(crate) fn ticket(&self) -> Self {
        Self {
            expires: self.expires,
            #[cfg(feature = "discord")]
            media: self.media.clone(),
            #[cfg(feature = "discord")]
            epoch: self
                .media
                .as_ref()
                .map(|m| m.load(std::sync::atomic::Ordering::Acquire)),
            ..Self::default()
        }
    }
    #[cfg(any(feature = "meet", feature = "discord"))]
    pub(crate) fn authorize(&self, target: &Target) -> Result<()> {
        self.check()?;
        if self.scope.as_deref() != Some(target) {
            return Err(Error::new(
                "room_permission",
                "Prepare this exact destination through the engine before joining.",
            ));
        }
        Ok(())
    }
    pub fn bounded(&self, expires: u64) -> Self {
        Self {
            expires: Some(self.expires.map_or(expires, |t| t.min(expires))),
            ..self.clone()
        }
    }
    pub(crate) fn all<const N: usize>(parents: [&Self; N]) -> Self {
        Self {
            expires: parents.iter().filter_map(|parent| parent.expires).min(),
            parents: parents.into_iter().cloned().collect(),
            ..Self::default()
        }
    }
    pub(crate) fn age(&self) -> Option<Duration> {
        self.parents
            .iter()
            .filter_map(Self::age)
            .chain(self.stopped.get().map(Instant::elapsed))
            .max()
    }
    pub fn until(expires: u64) -> Self {
        Self {
            expires: Some(expires),
            ..Self::default()
        }
    }
    pub fn cancelled(&self) -> bool {
        #[cfg(feature = "discord")]
        if let (Some(media), Some(epoch)) = (&self.media, self.epoch)
            && media.load(std::sync::atomic::Ordering::Acquire) != epoch
        {
            return true;
        }
        self.stopped.get().is_some()
            || self.expires.is_some_and(|t| t <= now_ms())
            || self.parents.iter().any(Self::cancelled)
    }
    pub fn cancel(&self) {
        self.stopped.get_or_init(Instant::now);
    }
    pub fn check(&self) -> Result<()> {
        if self.expires.is_some_and(|t| t <= now_ms()) {
            return Err(EXPIRED);
        }
        if self.cancelled() {
            return Err(Error::new("cancelled", "Voice operation cancelled."));
        }
        Ok(())
    }
}

pub struct Secret(Zeroizing<String>);
impl Secret {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

pub trait Credentials: Send + Sync {
    fn resolve(&self, provider: &str, account: &str) -> Result<Secret>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomClaim {
    pub id: String,
    pub destination: String,
}

pub trait Host: Credentials {
    fn pending_room(&self) -> Result<Option<RoomClaim>> {
        Ok(None)
    }
    fn claim_room(&self, _claim: &RoomClaim) -> Result<()> {
        Ok(())
    }
    fn release_room(&self, _id: &str) -> Result<()> {
        Ok(())
    }
    fn system_voice(&self, _voice: &str, _text: &str, _cancel: &Cancellation) -> Result<Vec<i16>> {
        Err(NO_HOST)
    }
    fn play_private(
        &self,
        _audio: &PrivateAudio,
        _cancel: &Cancellation,
        _level: &mut dyn FnMut(f32),
    ) -> Result<()> {
        Err(NO_HOST)
    }
    fn begin_call(&self, _id: &str, _destination: &str, _started_ms: u64) -> Result<()> {
        Err(NO_HOST)
    }
    fn append(&self, _id: &str, _segment: &Segment) -> Result<()> {
        Err(NO_HOST)
    }
    fn finish(&self, _id: &str, _ended_ms: u64, _outcome: &Outcome) -> Result<()> {
        Err(NO_HOST)
    }
    fn recap_consent(&self, _id: &str, _consents: &[crate::RecapConsent]) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub model: String,
    pub voice: String,
    pub account: String,
    pub kind: String,
    pub expires_at_ms: Option<u64>,
    #[serde(default)]
    pub revoked: bool,
    pub consent_id: Option<String>,
    #[serde(default)]
    pub preferences: Preferences,
    #[serde(default)]
    pub dictionary: PronunciationDictionary,
    #[serde(default)]
    pub style: ProfileStyle,
}

fn opaque(s: &str) -> bool {
    safe_text(s, 128)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !s.contains("..")
}

impl Profile {
    pub fn system() -> Self {
        Self {
            id: "system".into(),
            label: "System voice".into(),
            provider: "system".into(),
            model: "system".into(),
            voice: "default".into(),
            account: "default".into(),
            kind: "builtin".into(),
            expires_at_ms: None,
            revoked: false,
            consent_id: None,
            preferences: Preferences::default(),
            dictionary: PronunciationDictionary::default(),
            style: ProfileStyle::default(),
        }
    }
    pub fn instructions(&self, context: Option<&str>) -> String {
        let mut preferences = self.preferences.clone();
        preferences.particle.clear();
        let mut style = self.style.clone();
        style.use_particle &= preferences.language != "en";
        style.translate_opt_in = preferences.translate;
        format!(
            "{}\n{}",
            preferences.instructions(context),
            style.instructions()
        )
    }
    pub fn validate_enrollment(&self) -> Result<()> {
        self.validate_fields()?;
        if self.kind != "replicated" {
            return Err(Error::new(
                "enrollment_kind",
                "Choose a replicated voice for enrollment.",
            ));
        }
        yecho_core::validate_voice_model(
            &self.provider,
            &self.model,
            VoiceKind::Replicated,
            &self.preferences.language,
        )
        .map_err(|e| Error::new("voice", e))?;
        crate::provider::processing_routes(self).map(|_| ())
    }
    fn validate_fields(&self) -> Result<()> {
        if self.revoked || self.expires_at_ms.is_some_and(|t| t <= now_ms()) {
            return Err(EXPIRED);
        }
        let invalid = Error::new(
            "invalid_profile",
            "Check the voice name, model, account binding and consent.",
        );
        if !opaque(&self.id)
            || !opaque(&self.account)
            || !safe_text(&self.label, 128)
            || self.label.chars().any(char::is_control)
            || self.label.contains('@')
        {
            return Err(invalid);
        }
        self.preferences
            .validate()
            .map_err(|msg| Error::new("preferences", msg))?;
        self.style
            .validate()
            .map_err(|msg| Error::new("style", msg))?;
        let mut checked = PronunciationDictionary::default();
        for rule in self.dictionary.rules() {
            checked
                .upsert(rule.clone())
                .map_err(|msg| Error::new("pronunciation", msg))?;
        }
        if checked != self.dictionary {
            return Err(invalid);
        }
        Ok(())
    }
    pub fn validate(&self) -> Result<()> {
        self.validate_fields()?;
        let invalid = Error::new(
            "invalid_profile",
            "Check the voice model, kind and consent.",
        );
        let kind = VoiceKind::parse(&self.kind).ok_or(invalid)?;
        if self.provider == "system" {
            let prefs = &self.preferences;
            if prefs.translate
                || self.style.translate_opt_in
                || prefs.live_provider.is_some()
                || prefs.live_model.is_some()
                || prefs.live_profile.is_some()
                || prefs.reasoning_provider.is_some()
                || prefs.reasoning_model.is_some()
                || prefs.reasoning_profile.is_some()
            {
                return Err(Error::new(
                    "system_route",
                    "System voices play back locally. Choose a cloud voice for translation, transcription or replies.",
                ));
            }
            if kind != VoiceKind::Builtin
                || self.model != "system"
                || self.consent_id.is_some()
                || !safe_text(&self.voice, 256)
                || self.voice.chars().any(char::is_control)
            {
                return Err(invalid);
            }
            return Ok(());
        }
        yecho_core::validate_voice(
            &self.provider,
            &self.model,
            kind,
            &self.voice,
            &self.preferences.language,
        )
        .map_err(|msg| Error::new("voice", msg))?;
        match kind {
            VoiceKind::Builtin if self.consent_id.is_none() => Ok(()),
            VoiceKind::Replicated | VoiceKind::Designed
                if self.consent_id.as_deref().is_some_and(|v| {
                    opaque(v)
                        && (if self.provider == "google" || kind == VoiceKind::Designed {
                            v == self.voice
                        } else {
                            v.starts_with("cons_") && v.len() > 5
                        })
                }) =>
            {
                Ok(())
            }
            VoiceKind::Temporary => Err(Error::new(
                "temporary_reference",
                "Use an authorized temporary voice reference, not a saved key.",
            )),
            _ => Err(Error::new(
                "voice_consent",
                "This voice needs a valid consent reference from the same account.",
            )),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Target {
    Rehearsal,
    Tab,
    Meet {
        url: String,
    },
    Discord {
        guild_id: String,
        channel_id: String,
    },
}
impl Target {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Rehearsal => "rehearsal",
            Self::Tab => "tab",
            Self::Meet { .. } => "meet",
            Self::Discord { .. } => "discord",
        }
    }
    pub fn public(&self) -> bool {
        matches!(self, Self::Meet { .. } | Self::Discord { .. })
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Copilot,
    Participant,
    Delegate,
}
impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Copilot => "copilot",
            Self::Participant => "participant",
            Self::Delegate => "delegate",
        }
    }
}

#[derive(Clone)]
pub struct Grant {
    pub mode: Mode,
    pub provider_permission: bool,
    pub reviewed_context: String,
    pub reviewed: bool,
    pub retain: bool,
    pub addressed_only: bool,
    pub expires_at_ms: u64,
}
impl Grant {
    pub fn private() -> Self {
        Self {
            mode: Mode::Copilot,
            provider_permission: false,
            reviewed_context: String::new(),
            reviewed: false,
            retain: false,
            addressed_only: true,
            expires_at_ms: now_ms() + 3_600_000,
        }
    }
}

#[derive(Clone, Default)]
pub struct Options {
    #[cfg(feature = "meet")]
    pub meet: Option<crate::meet::Config>,
    #[cfg(feature = "discord")]
    pub discord: Option<crate::discord::Config>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Capabilities {
    pub meet: bool,
    pub discord: bool,
    pub tab: bool,
    pub private_playback: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Idle,
    Prepared,
    Connecting,
    Admitted,
    Ready,
    Recovering,
    Leaving,
    Failed,
    Left,
    Shutdown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    Completed,
    Stopped,
    Failed,
    Unsaved,
}
impl Ending {
    pub fn name(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Unsaved => "unsaved",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Outcome {
    pub ending: Ending,
    pub reason: &'static str,
    pub complete: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    pub id: u64,
    pub speaker: Option<String>,
    pub text: String,
    pub finalised: bool,
    pub at_ms: u64,
}

#[derive(Clone, Default, Serialize)]
pub struct Snapshot {
    pub generation: u64,
    pub sequence: u64,
    pub state: State,
    pub call_id: Option<String>,
    pub destination: Option<Target>,
    pub profile: Option<Profile>,
    pub mode: Mode,
    pub addressed_only: bool,
    pub listening: bool,
    pub muted: bool,
    pub host_muted: bool,
    pub encrypted: bool,
    pub stopping: bool,
    pub pending_room: Option<RoomClaim>,
    pub speaking: bool,
    pub previewing: bool,
    pub takeover: bool,
    pub media: bool,
    pub input_level: f32,
    pub output_level: f32,
    pub issue: Option<&'static str>,
    pub reason: Option<&'static str>,
    pub outcome: Option<Outcome>,
    pub persisted: bool,
    pub segments: Vec<Segment>,
    pub draft: Option<String>,
    /// True for an unconfirmed translation, independently of other speakers' segments.
    pub draft_partial: bool,
    pub review_id: Option<u64>,
    pub consented: Vec<String>,
    pub saving: Vec<String>,
    pub dropped_frames: u64,
    pub queue_age_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub retain: bool,
}

pub trait Transport: Send {
    fn poll(&mut self, timeout: Duration) -> Result<Option<TransportEvent>>;
    fn play(&mut self, pcm: &[i16]) -> Result<()>;
    fn interrupt(&mut self) -> Result<()>;
    fn set_listening(&mut self, enabled: bool) -> Result<()>;
    fn leave(&mut self) -> Result<()>;
    fn recap_permissions(&self) -> Option<std::collections::BTreeMap<String, u64>> {
        None
    }
}

pub enum TransportEvent {
    Admitted,
    Ready,
    Media,
    Audio {
        speaker: Option<String>,
        pcm: Vec<i16>,
    },
    Consent {
        speaker: String,
        granted: bool,
    },
    Saving {
        speaker: String,
        granted: bool,
    },
    Muted(bool),
    Encryption(bool),
    Recovering,
    Disconnected(&'static str),
    Dropped(u64),
}
