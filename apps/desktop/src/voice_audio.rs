use serde::{Deserialize, Serialize};
use std::path::Path;
use ycoding_schema::voice::{
    VoiceChoice, VoiceOptions, VoicePersona, VoiceProvider, preview_sample, route,
};

pub const BARS: usize = 96;
pub const CUE_RATE: u32 = 22_050;
pub const DEFAULTS_NOTICE: &str =
    "Saved voice settings could not be read. Voice uses the defaults.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Cloud {
    GeminiLive,
    OpenaiRealtime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Device,
    GeminiLive,
    OpenaiRealtime,
}

impl Source {
    pub fn available(configured: Option<Cloud>) -> Vec<Self> {
        let mut sources = vec![Self::Device];
        if let Some(cloud) = configured {
            sources.push(match cloud {
                Cloud::GeminiLive => Self::GeminiLive,
                Cloud::OpenaiRealtime => Self::OpenaiRealtime,
            });
        }
        sources
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Device => "On this Mac",
            Self::GeminiLive => "Gemini Live",
            Self::OpenaiRealtime => "OpenAI Realtime",
        }
    }

    pub fn cloud(self) -> Option<Cloud> {
        match self {
            Self::Device => None,
            Self::GeminiLive => Some(Cloud::GeminiLive),
            Self::OpenaiRealtime => Some(Cloud::OpenaiRealtime),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Locale {
    En,
    Th,
}

impl Locale {
    pub const ALL: [Self; 2] = [Self::En, Self::Th];

    pub fn tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Th => "th",
        }
    }

    pub fn bcp47(self) -> &'static str {
        match self {
            Self::En => "en-US",
            Self::Th => "th-TH",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Th => "ภาษาไทย · Thai",
        }
    }

    pub fn matches(self, language: &str) -> bool {
        language
            .split(['-', '_'])
            .next()
            .is_some_and(|primary| primary.eq_ignore_ascii_case(self.tag()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Persona {
    Direct,
    Guide,
    Coach,
}

impl Persona {
    pub const ALL: [Self; 3] = [Self::Direct, Self::Guide, Self::Coach];

    pub fn label(self) -> &'static str {
        match self {
            Self::Direct => "Direct",
            Self::Guide => "Guide",
            Self::Coach => "Coach",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::Direct => "Give the next action in one sentence.",
            Self::Guide => "Name the control and explain what it does.",
            Self::Coach => "Suggest a small experiment and a way to check it.",
        }
    }

    pub fn wire(self) -> VoicePersona {
        match self {
            Self::Direct => VoicePersona::Direct,
            Self::Guide => VoicePersona::Guide,
            Self::Coach => VoicePersona::Coach,
        }
    }

    pub fn sample(self, locale: Locale) -> &'static str {
        preview_sample(Some(self.wire()), Some(locale.bcp47()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Cue {
    Glass,
    Felt,
    Off,
}

impl Cue {
    pub const ALL: [Self; 3] = [Self::Glass, Self::Felt, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Glass => "Glass",
            Self::Felt => "Felt",
            Self::Off => "Off",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::Glass => "Clear, high chimes",
            Self::Felt => "Soft, low notes",
            Self::Off => "No interface sounds",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CueKind {
    Listen,
    Pause,
    Done,
}

impl CueKind {
    pub const ALL: [Self; 3] = [Self::Listen, Self::Pause, Self::Done];

    pub fn label(self) -> &'static str {
        match self {
            Self::Listen => "Listen",
            Self::Pause => "Pause",
            Self::Done => "Done",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct Speed(u16);

impl Speed {
    pub const MIN: Self = Self(75);
    pub const MAX: Self = Self(130);
    pub const DEFAULT: Self = Self(100);
    const STEP: u16 = 5;

    pub fn step(self, steps: i16) -> Self {
        let value = i32::from(self.0) + i32::from(steps) * i32::from(Self::STEP);
        Self(value.clamp(i32::from(Self::MIN.0), i32::from(Self::MAX.0)) as u16)
    }

    pub fn factor(self) -> f32 {
        f32::from(self.0) / 100.
    }

    pub fn hundredths(self) -> u16 {
        self.0
    }

    pub fn label(self) -> String {
        format!("{}.{:02}×", self.0 / 100, self.0 % 100)
    }
}

impl TryFrom<u16> for Speed {
    type Error = &'static str;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        if (Self::MIN.0..=Self::MAX.0).contains(&value) && value.is_multiple_of(Self::STEP) {
            Ok(Self(value))
        } else {
            Err("speaking speed must be 0.75×–1.30× in 0.05× steps")
        }
    }
}

impl From<Speed> for u16 {
    fn from(speed: Speed) -> Self {
        speed.0
    }
}

impl Cloud {
    pub fn provider(self) -> VoiceProvider {
        match self {
            Self::GeminiLive => VoiceProvider::GeminiLive,
            Self::OpenaiRealtime => VoiceProvider::OpenAIRealtime,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::GeminiLive => "Gemini Live",
            Self::OpenaiRealtime => "OpenAI Realtime",
        }
    }

    pub fn voices(self) -> &'static [VoiceChoice] {
        route(self.provider()).voices
    }

    pub fn default_voice(self) -> &'static str {
        route(self.provider()).default_voice
    }

    pub fn speed(self) -> bool {
        route(self.provider()).speed
    }

    pub fn offers(self, voice: &str) -> bool {
        self.voices().iter().any(|row| row.id == voice)
    }

    pub fn integration(self) -> &'static str {
        match self {
            Self::GeminiLive => "google",
            Self::OpenaiRealtime => "openai",
        }
    }
}

const PROFILE_NAME: usize = 256;

fn profile_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= PROFILE_NAME && !name.chars().any(char::is_control)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyProfile {
    pub name: String,
    pub active: bool,
    pub status: Option<String>,
}

pub fn key_profiles(cloud: Cloud, integrations: &[serde_json::Value]) -> Vec<KeyProfile> {
    let keys: Vec<KeyProfile> = integrations
        .iter()
        .filter(|item| item["id"] == cloud.integration())
        .flat_map(|item| item["connections"].as_array().into_iter().flatten())
        .filter(|connection| connection["type"] == "credential" && connection["kind"] == "key")
        .filter_map(|connection| {
            let name = connection["label"]
                .as_str()
                .filter(|name| profile_name(name))?;
            Some(KeyProfile {
                name: name.to_owned(),
                active: connection["active"] == true,
                status: connection["status"]
                    .as_str()
                    .filter(|status| *status != "connected")
                    .map(|status| status.replace('_', " ")),
            })
        })
        .collect();
    keys.iter()
        .filter(|key| keys.iter().filter(|other| other.name == key.name).count() == 1)
        .cloned()
        .collect()
}

pub const LOCAL_ONLY_CHAT: &str = "Voice chat runs in the cloud. Your device voice only plays samples and speaks Live control. Choose Gemini Live or OpenAI Realtime to talk to this Session.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    pub cloud: Cloud,
    pub voice: String,
    pub profile: Option<String>,
    pub machine: &'static str,
}

impl Destination {
    pub fn disclosure(&self) -> String {
        format!(
            "Voice chat sends your microphone audio to {} with the {} voice, using {} on {}. This is a cloud service and may incur provider charges.",
            self.cloud.label(),
            self.voice,
            self.profile
                .as_deref()
                .map_or("the active profile".to_owned(), |name| format!(
                    "the {name} profile"
                )),
            self.machine,
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Lookup<'a> {
    Pending,
    Failed(&'a str),
    Ready(&'a [serde_json::Value]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gate {
    Wait,
    Local,
    Blocked(String),
    Confirm(Destination),
    Start(Destination),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Prefs {
    pub version: u8,
    pub source: Source,
    pub chat: Cloud,
    pub locale: Locale,
    pub device_voice: Option<String>,
    pub gemini_voice: String,
    pub openai_voice: String,
    pub persona: Persona,
    pub speed: Speed,
    pub cue: Cue,
    #[serde(default)]
    pub live_cloud: bool,
    #[serde(default)]
    pub gemini_profile: Option<String>,
    #[serde(default)]
    pub openai_profile: Option<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            version: 2,
            source: Source::GeminiLive,
            chat: Cloud::GeminiLive,
            locale: Locale::En,
            device_voice: None,
            gemini_voice: Cloud::GeminiLive.default_voice().into(),
            openai_voice: Cloud::OpenaiRealtime.default_voice().into(),
            persona: Persona::Direct,
            speed: Speed::DEFAULT,
            cue: Cue::Glass,
            live_cloud: false,
            gemini_profile: None,
            openai_profile: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Legacy {
    provider: Cloud,
}

impl Prefs {
    pub fn load(path: &Path) -> Result<Self, &'static str> {
        let Some(bytes) = crate::preferences::read_bounded(path).map_err(|()| DEFAULTS_NOTICE)?
        else {
            return Ok(Self::default());
        };
        if let Ok(legacy) = serde_json::from_slice::<Legacy>(&bytes) {
            return Ok(Self {
                source: match legacy.provider {
                    Cloud::GeminiLive => Source::GeminiLive,
                    Cloud::OpenaiRealtime => Source::OpenaiRealtime,
                },
                chat: legacy.provider,
                ..Self::default()
            });
        }
        let saved: Self = serde_json::from_slice(&bytes).map_err(|_| DEFAULTS_NOTICE)?;
        if saved.version != 2
            || !Cloud::GeminiLive.offers(&saved.gemini_voice)
            || !Cloud::OpenaiRealtime.offers(&saved.openai_voice)
            || saved
                .source
                .cloud()
                .is_some_and(|cloud| cloud != saved.chat)
            || saved
                .device_voice
                .as_ref()
                .is_some_and(|voice| voice.is_empty() || voice.len() > 512)
            || (saved.live_cloud && saved.source.cloud().is_none())
            || [&saved.gemini_profile, &saved.openai_profile]
                .into_iter()
                .flatten()
                .any(|name| !profile_name(name))
        {
            return Err(DEFAULTS_NOTICE);
        }
        Ok(saved)
    }

    pub(crate) fn save(&self, path: &Path) -> Result<(), ()> {
        let mut bytes = serde_json::to_vec(self).map_err(|_| ())?;
        bytes.push(b'\n');
        crate::preferences::write_atomic(path, &bytes, "voice-preferences")
    }

    pub fn set_source(&mut self, source: Source) {
        if source != self.source {
            self.live_cloud = false;
        }
        self.source = source;
        if let Some(cloud) = source.cloud() {
            self.chat = cloud;
        }
    }

    pub fn voice(&self) -> Option<&str> {
        match self.source {
            Source::Device => self.device_voice.as_deref(),
            Source::GeminiLive => Some(&self.gemini_voice),
            Source::OpenaiRealtime => Some(&self.openai_voice),
        }
    }

    pub fn set_voice(&mut self, voice: &str) {
        match self.source {
            Source::Device => self.device_voice = Some(voice.into()),
            Source::GeminiLive if Cloud::GeminiLive.offers(voice) => {
                self.gemini_voice = voice.into()
            }
            Source::OpenaiRealtime if Cloud::OpenaiRealtime.offers(voice) => {
                self.openai_voice = voice.into()
            }
            Source::GeminiLive | Source::OpenaiRealtime => {}
        }
    }

    pub fn set_live_cloud(&mut self, enabled: bool) {
        self.live_cloud = enabled && self.source.cloud().is_some();
    }

    fn profile_for(&self, cloud: Cloud) -> Option<&str> {
        match cloud {
            Cloud::GeminiLive => self.gemini_profile.as_deref(),
            Cloud::OpenaiRealtime => self.openai_profile.as_deref(),
        }
    }

    pub fn profile(&self) -> Option<&str> {
        self.profile_for(self.source.cloud()?)
    }

    pub fn set_profile(&mut self, name: Option<String>) {
        if name.as_deref().is_some_and(|name| !profile_name(name)) {
            return;
        }
        match self.source {
            Source::Device => {}
            Source::GeminiLive => self.gemini_profile = name,
            Source::OpenaiRealtime => self.openai_profile = name,
        }
    }

    pub fn live_selection(&self) -> Option<Selection> {
        (self.live_cloud && self.source.cloud().is_some()).then(|| self.selection())
    }

    pub fn chat_voice(&self) -> &str {
        match self.chat {
            Cloud::GeminiLive => &self.gemini_voice,
            Cloud::OpenaiRealtime => &self.openai_voice,
        }
    }

    pub fn speed_supported(&self) -> bool {
        self.source.cloud().is_none_or(Cloud::speed)
    }

    pub fn speech_voice(&self) -> Option<&str> {
        self.device_voice.as_deref()
    }

    pub fn sample(&self) -> &'static str {
        self.persona.sample(self.locale)
    }

    pub fn chat_gate(
        &self,
        machine: &'static str,
        lookup: Lookup,
        confirmed: Option<&Destination>,
    ) -> Gate {
        self.chat_gate_with_profile(machine, lookup, confirmed, self.profile())
    }

    pub fn server_prefs(&self, server_cloud: Cloud) -> Self {
        let mut effective = self.clone();
        effective.source = match server_cloud {
            Cloud::GeminiLive => Source::GeminiLive,
            Cloud::OpenaiRealtime => Source::OpenaiRealtime,
        };
        effective.chat = server_cloud;
        if !server_cloud.offers(effective.chat_voice()) {
            effective.set_voice(server_cloud.default_voice());
        }
        effective
    }

    pub fn chat_gate_for_server(
        &self,
        machine: &'static str,
        lookup: Lookup,
        confirmed: Option<&Destination>,
        server_cloud: Cloud,
        profile: Option<&str>,
    ) -> Gate {
        if self.source.cloud().is_none() {
            return Gate::Local;
        }
        self.server_prefs(server_cloud)
            .chat_gate_with_profile(machine, lookup, confirmed, profile)
    }

    pub fn chat_gate_with_profile(
        &self,
        machine: &'static str,
        lookup: Lookup,
        confirmed: Option<&Destination>,
        profile: Option<&str>,
    ) -> Gate {
        let Some(cloud) = self.source.cloud() else {
            return Gate::Local;
        };
        if let Some(name) = profile {
            let blocked = |reason: String| {
                Gate::Blocked(format!(
                    "The API key profile {name} {reason}. Retry, or choose another profile in Voice & audio."
                ))
            };
            match lookup {
                Lookup::Pending => return Gate::Wait,
                Lookup::Failed(error) => {
                    return blocked(format!("could not be checked: {error}"));
                }
                Lookup::Ready(items) => {
                    match key_profiles(cloud, items)
                        .iter()
                        .find(|key| key.name == name)
                    {
                        None => {
                            return blocked(format!(
                                "is missing or ambiguous in Integrations on {machine}: not in Integrations"
                            ));
                        }
                        Some(key) => {
                            if let Some(status) = &key.status {
                                return blocked(format!("is {status}"));
                            }
                        }
                    }
                }
            }
        }
        let destination = self.destination_with_profile(machine, profile);
        if confirmed == Some(&destination) {
            Gate::Start(destination)
        } else {
            Gate::Confirm(destination)
        }
    }

    pub fn destination(&self, machine: &'static str) -> Destination {
        self.destination_with_profile(machine, self.profile_for(self.chat))
    }

    pub fn destination_with_profile(
        &self,
        machine: &'static str,
        profile: Option<&str>,
    ) -> Destination {
        Destination {
            cloud: self.chat,
            voice: self.chat_voice().to_owned(),
            profile: profile.map(str::to_owned),
            machine,
        }
    }

    pub fn chat_selection(&self) -> Result<Selection, &'static str> {
        match self.source {
            Source::Device => Err(LOCAL_ONLY_CHAT),
            Source::GeminiLive | Source::OpenaiRealtime => Ok(self.selection()),
        }
    }

    pub fn chat_summary(&self) -> String {
        match self.chat_selection() {
            Ok(selection) => format!(
                "Session voice chat uses {} with {}. Previews play on this Mac; cloud previews ask first and send only a fixed sample line.",
                self.chat.label(),
                selection.voice
            ),
            Err(_) => "Session voice chat is off while the source is On this Mac. Previews play on this Mac and open no cloud route; choose Gemini Live or OpenAI Realtime to chat.".into(),
        }
    }

    pub fn selection(&self) -> Selection {
        Selection {
            provider: self.chat.provider(),
            voice: self.chat_voice().to_owned(),
            persona: self.persona,
            locale: self.locale,
            speed: self.speed,
            profile: self.profile_for(self.chat).map(str::to_owned),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub provider: VoiceProvider,
    pub voice: String,
    pub persona: Persona,
    pub locale: Locale,
    pub speed: Speed,
    pub profile: Option<String>,
}

impl Selection {
    pub fn options(&self) -> VoiceOptions {
        VoiceOptions {
            voice: Some(self.voice.clone()),
            persona: Some(self.persona.wire()),
            locale: Some(self.locale.bcp47().into()),
            speed_percent: route(self.provider)
                .speed
                .then_some(self.speed.hundredths()),
            preview: false,
            profile: self.profile.clone(),
            live_generation: None,
            live_intent: None,
            check: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Voice,
    Persona,
    Sounds,
}

impl Tab {
    pub const ALL: [Self; 3] = [Self::Voice, Self::Persona, Self::Sounds];

    pub fn label(self) -> &'static str {
        match self {
            Self::Voice => "Voice",
            Self::Persona => "Persona",
            Self::Sounds => "Sounds",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Audition {
    Voice {
        source: Source,
        voice: Option<String>,
        locale: Locale,
        persona: Persona,
        speed: Speed,
        profile: Option<String>,
        text: &'static str,
    },
    Cue(Cue, CueKind),
}

impl Audition {
    pub fn is_cloud(&self) -> bool {
        matches!(
            self,
            Self::Voice {
                source: Source::GeminiLive | Source::OpenaiRealtime,
                ..
            }
        )
    }

    pub fn selection(&self) -> Option<Selection> {
        let Self::Voice {
            source,
            voice: Some(voice),
            locale,
            persona,
            speed,
            profile,
            ..
        } = self
        else {
            return None;
        };
        Some(Selection {
            provider: source.cloud()?.provider(),
            voice: voice.clone(),
            persona: *persona,
            locale: *locale,
            speed: *speed,
            profile: profile.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    Stop,
    Play { generation: u64, audition: Audition },
    Saved { prefs: Prefs, example: Audition },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Playback {
    Idle,
    Preparing {
        generation: u64,
        audition: Audition,
    },
    Playing {
        generation: u64,
        audition: Audition,
        bars: Vec<f32>,
        duration: f64,
        position: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Busy,
    Profile,
    Output,
    Other,
}

impl ErrorKind {
    pub fn classify(message: &str) -> Self {
        let lower = message.to_ascii_lowercase();
        if lower.contains("busy")
            || lower.contains("in use")
            || lower.contains("concurrency")
            || lower.contains("rate limit")
            || lower.contains("429")
            || lower.contains("another call")
        {
            return Self::Busy;
        }
        if lower.contains("profile")
            || lower.contains("api key")
            || lower.contains("api-key")
            || lower.contains("credential")
            || lower.contains("not configured")
            || lower.contains("voice.google")
            || lower.contains("voice.openai")
            || lower.contains("unauthorized")
        {
            return Self::Profile;
        }
        if lower.contains("could not play")
            || lower.contains("audio output")
            || lower.contains("output device")
            || lower.contains("autoplay")
            || lower.contains("blocked")
        {
            return Self::Output;
        }
        Self::Other
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Busy => "Service busy",
            Self::Profile => "Profile error",
            Self::Output => "Audio output blocked",
            Self::Other => "Preview unavailable",
        }
    }
}

pub struct Lab {
    pub saved: Prefs,
    pub draft: Prefs,
    pub tab: Tab,
    pub playback: Playback,
    pub error: Option<String>,
    pub error_kind: Option<ErrorKind>,
    last_audition: Option<Audition>,
    previewed: Option<String>,
    generation: u64,
}

impl Lab {
    pub fn new(saved: Prefs) -> Self {
        Self {
            draft: saved.clone(),
            saved,
            tab: Tab::Voice,
            playback: Playback::Idle,
            error: None,
            error_kind: None,
            last_audition: None,
            previewed: None,
            generation: 0,
        }
    }

    pub fn dirty(&self) -> bool {
        self.draft != self.saved
    }

    pub fn playing(&self) -> Option<&Audition> {
        match &self.playback {
            Playback::Idle => None,
            Playback::Preparing { audition, .. } | Playback::Playing { audition, .. } => {
                Some(audition)
            }
        }
    }

    fn voice_audition(&self) -> Audition {
        Audition::Voice {
            source: self.draft.source,
            voice: self.draft.voice().map(str::to_owned),
            locale: self.draft.locale,
            persona: self.draft.persona,
            speed: if self.draft.speed_supported() {
                self.draft.speed
            } else {
                Speed::DEFAULT
            },
            profile: self.draft.profile().map(str::to_owned),
            text: self.draft.sample(),
        }
    }

    pub fn current(&self) -> Option<Audition> {
        match self.tab {
            Tab::Sounds => (self.draft.cue != Cue::Off)
                .then_some(Audition::Cue(self.draft.cue, CueKind::Listen)),
            Tab::Voice | Tab::Persona => Some(self.voice_audition()),
        }
    }

    pub fn interrupt(&mut self) -> Effect {
        self.stop()
    }

    fn stop(&mut self) -> Effect {
        self.generation = self.generation.wrapping_add(1);
        if matches!(self.playback, Playback::Idle) {
            return Effect::None;
        }
        self.playback = Playback::Idle;
        Effect::Stop
    }

    fn play(&mut self, audition: Audition) -> Effect {
        self.stop();
        self.error = None;
        self.error_kind = None;
        self.last_audition = Some(audition.clone());
        self.playback = Playback::Preparing {
            generation: self.generation,
            audition: audition.clone(),
        };
        Effect::Play {
            generation: self.generation,
            audition,
        }
    }

    pub fn preview_voice(&mut self, voice: &str) -> Effect {
        self.previewed = Some(voice.to_owned());
        let audition = Audition::Voice {
            source: self.draft.source,
            voice: Some(voice.to_owned()),
            locale: self.draft.locale,
            persona: self.draft.persona,
            speed: if self.draft.speed_supported() {
                self.draft.speed
            } else {
                Speed::DEFAULT
            },
            profile: self.draft.profile().map(str::to_owned),
            text: self.draft.sample(),
        };
        self.toggle(Some(audition))
    }

    pub fn previewed_voice(&self) -> Option<&str> {
        self.previewed.as_deref()
    }

    pub fn select_voice(&mut self, voice: &str) -> Effect {
        self.draft.set_voice(voice);
        Effect::None
    }

    pub fn has_retryable_audition(&self) -> bool {
        self.last_audition.is_some()
    }

    pub fn last_audition_is_cloud(&self) -> bool {
        self.last_audition.as_ref().is_some_and(Audition::is_cloud)
    }

    pub fn replay_audition(&mut self, audition: Audition) -> Effect {
        self.play(audition)
    }

    pub fn retry(&mut self) -> Effect {
        let Some(audition) = self.last_audition.clone() else {
            return Effect::None;
        };
        self.play(audition)
    }

    fn toggle(&mut self, audition: Option<Audition>) -> Effect {
        match audition {
            Some(audition) if self.playing() != Some(&audition) => self.play(audition),
            _ => self.stop(),
        }
    }

    pub fn toggle_preview(&mut self) -> Effect {
        let current = self.current();
        self.toggle(current)
    }

    pub fn choose_tab(&mut self, tab: Tab) -> Effect {
        self.tab = tab;
        self.error = None;
        self.error_kind = None;
        self.stop()
    }

    pub fn choose_source(&mut self, source: Source) -> Effect {
        self.draft.set_source(source);
        self.stop()
    }

    pub fn choose_locale(&mut self, locale: Locale) -> Effect {
        self.draft.locale = locale;
        self.stop()
    }

    pub fn choose_voice(&mut self, voice: &str) -> Effect {
        self.draft.set_voice(voice);
        let audition = self.voice_audition();
        self.toggle(Some(audition))
    }

    pub fn choose_persona(&mut self, persona: Persona) -> Effect {
        self.draft.persona = persona;
        let audition = self.voice_audition();
        self.toggle(Some(audition))
    }

    pub fn choose_cue(&mut self, cue: Cue) -> Effect {
        self.draft.cue = cue;
        if cue == Cue::Off {
            return self.stop();
        }
        self.toggle(Some(Audition::Cue(cue, CueKind::Listen)))
    }

    pub fn play_cue(&mut self, kind: CueKind) -> Effect {
        if self.draft.cue == Cue::Off {
            return self.stop();
        }
        self.toggle(Some(Audition::Cue(self.draft.cue, kind)))
    }

    pub fn choose_profile(&mut self, name: Option<String>) -> Effect {
        self.draft.set_profile(name);
        self.stop()
    }

    pub fn choose_live_cloud(&mut self, enabled: bool) -> Effect {
        self.draft.set_live_cloud(enabled);
        Effect::None
    }

    pub fn step_speed(&mut self, steps: i16) -> Effect {
        if !self.draft.speed_supported() {
            return Effect::None;
        }
        self.draft.speed = self.draft.speed.step(steps);
        self.stop()
    }

    pub fn reset(&mut self) -> Effect {
        let device_voice = self.draft.device_voice.take();
        self.draft = Prefs {
            device_voice,
            ..Prefs::default()
        };
        self.error = None;
        self.error_kind = None;
        self.previewed = None;
        self.stop()
    }

    pub fn cancel(&mut self) -> Effect {
        self.draft = self.saved.clone();
        self.error = None;
        self.error_kind = None;
        self.previewed = None;
        self.stop()
    }

    pub fn save(&mut self) -> Effect {
        if self.draft.source == Source::Device && self.draft.device_voice.is_none() {
            self.error = Some("Choose a voice on this Mac before saving.".into());
            return Effect::None;
        }
        self.stop();
        self.saved = self.draft.clone();
        Effect::Saved {
            prefs: self.saved.clone(),
            example: self.voice_audition(),
        }
    }

    pub fn started(&mut self, generation: u64, bars: Vec<f32>, duration: f64) -> bool {
        let Playback::Preparing {
            generation: pending,
            audition,
        } = &self.playback
        else {
            return false;
        };
        if *pending != generation {
            return false;
        }
        self.playback = Playback::Playing {
            generation,
            audition: audition.clone(),
            bars,
            duration,
            position: 0.,
        };
        true
    }

    pub fn advanced(&mut self, generation: u64, at: f64) -> bool {
        match &mut self.playback {
            Playback::Playing {
                generation: playing,
                position,
                duration,
                ..
            } if *playing == generation => {
                *position = at.clamp(0., *duration);
                true
            }
            _ => false,
        }
    }

    pub fn measured(
        &mut self,
        generation: u64,
        bars: Vec<f32>,
        duration: f64,
        position: f64,
    ) -> bool {
        let audition = match &self.playback {
            Playback::Preparing {
                generation: g,
                audition,
            }
            | Playback::Playing {
                generation: g,
                audition,
                ..
            } if *g == generation => audition.clone(),
            _ => return false,
        };
        self.playback = Playback::Playing {
            generation,
            audition,
            bars,
            duration,
            position: position.clamp(0., duration),
        };
        true
    }

    pub fn finished(&mut self, generation: u64, failure: Option<String>) -> bool {
        let current = match &self.playback {
            Playback::Preparing { generation: g, .. } | Playback::Playing { generation: g, .. } => {
                *g
            }
            Playback::Idle => return false,
        };
        if current != generation {
            return false;
        }
        self.playback = Playback::Idle;
        self.error_kind = failure.as_deref().map(ErrorKind::classify);
        self.error = failure;
        true
    }

    pub fn played_bars(&self) -> usize {
        match &self.playback {
            Playback::Playing {
                position, duration, ..
            } => played_bars(*position, *duration),
            _ => 0,
        }
    }
}

pub fn played_bars(position: f64, duration: f64) -> usize {
    if duration.is_nan() || duration <= 0. || !position.is_finite() {
        return 0;
    }
    ((position / duration).clamp(0., 1.) * BARS as f64).floor() as usize
}

pub fn resample(levels: &[f32]) -> Vec<f32> {
    if levels.is_empty() {
        return vec![0.; BARS];
    }
    let loudest = levels.iter().copied().fold(0., f32::max);
    (0..BARS)
        .map(|bar| {
            let start = bar * levels.len() / BARS;
            let end = ((bar + 1) * levels.len() / BARS)
                .max(start + 1)
                .min(levels.len());
            let peak = levels[start..end].iter().copied().fold(0., f32::max);
            if loudest > 0. { peak / loudest } else { 0. }
        })
        .collect()
}

pub fn bars(samples: &[i16]) -> Vec<f32> {
    if samples.is_empty() {
        return vec![0.; BARS];
    }
    let peaks = (0..BARS)
        .map(|bar| {
            let start = bar * samples.len() / BARS;
            let end = ((bar + 1) * samples.len() / BARS)
                .max(start + 1)
                .min(samples.len());
            let sum = samples[start..end]
                .iter()
                .map(|sample| f64::from(*sample).powi(2))
                .sum::<f64>();
            (sum / (end - start) as f64).sqrt() as f32
        })
        .collect::<Vec<_>>();
    let loudest = peaks.iter().copied().fold(0., f32::max);
    if loudest <= 0. {
        return vec![0.; BARS];
    }
    peaks.into_iter().map(|peak| peak / loudest).collect()
}

fn notes(cue: Cue, kind: CueKind) -> &'static [f32] {
    match (cue, kind) {
        (Cue::Off, _) => &[],
        (Cue::Glass, CueKind::Listen) => &[1567.98, 2093.0],
        (Cue::Glass, CueKind::Pause) => &[1760.0],
        (Cue::Glass, CueKind::Done) => &[2093.0, 1567.98, 2637.02],
        (Cue::Felt, CueKind::Listen) => &[392.0, 523.25],
        (Cue::Felt, CueKind::Pause) => &[440.0],
        (Cue::Felt, CueKind::Done) => &[523.25, 392.0, 659.26],
    }
}

pub fn cue_samples(cue: Cue, kind: CueKind) -> Vec<i16> {
    let notes = notes(cue, kind);
    if notes.is_empty() {
        return Vec::new();
    }
    let rate = CUE_RATE as f32;
    let spacing = (0.11 * rate) as usize;
    let ring = (match cue {
        Cue::Glass => 0.42,
        Cue::Felt | Cue::Off => 0.34,
    } * rate) as usize;
    let mut mix = vec![0f32; spacing * (notes.len() - 1) + ring];
    for (index, frequency) in notes.iter().enumerate() {
        for step in 0..ring {
            let time = step as f32 / rate;
            let (attack, decay, partial, gain) = match cue {
                Cue::Glass => (
                    0.003,
                    9.0,
                    0.22 * (std::f32::consts::TAU * frequency * 2.76 * time).sin()
                        * (-24.0 * time).exp(),
                    0.32,
                ),
                Cue::Felt | Cue::Off => (
                    0.018,
                    7.0,
                    0.12 * (std::f32::consts::TAU * frequency * 2.0 * time).sin(),
                    0.36,
                ),
            };
            let envelope = (time / attack).min(1.) * (-decay * time).exp();
            let tone = (std::f32::consts::TAU * frequency * time).sin() + partial;
            mix[index * spacing + step] += tone * envelope * gain;
        }
    }
    mix.into_iter()
        .map(|value| (value.clamp(-1., 1.) * f32::from(i16::MAX)) as i16)
        .collect()
}

pub fn wav(samples: &[i16], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[derive(Default)]
pub struct CueGate {
    last: Option<(CueKind, std::time::Instant)>,
}

impl CueGate {
    pub const SPACING: std::time::Duration = std::time::Duration::from_millis(700);

    pub fn admit(&mut self, cue: Cue, kind: CueKind, now: std::time::Instant) -> bool {
        if cue == Cue::Off {
            return false;
        }
        if self.last.is_some_and(|(previous, at)| {
            previous == kind || now.saturating_duration_since(at) < Self::SPACING
        }) {
            return false;
        }
        self.last = Some((kind, now));
        true
    }
}

#[cfg(test)]
#[path = "voice_audio_tests.rs"]
mod tests;
