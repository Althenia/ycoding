use serde::{Deserialize, Serialize};
use std::path::Path;
pub use ycoding_client::voice_device::{CUE_RATE, Cue, CueGate, CueKind, cue_samples, wav};
use ycoding_schema::voice::{
    VoiceChoice, VoiceOptions, VoicePersona, VoiceProvider, preview_sample, route,
};

pub const BARS: usize = 96;
pub fn runtime_path(
    layout: &Path,
    mode: crate::ui::Mode,
    endpoint: Option<&str>,
) -> std::path::PathBuf {
    let scope = match mode {
        crate::ui::Mode::Own => "own",
        crate::ui::Mode::Shared => endpoint.unwrap_or("managed"),
    };
    let key: String = ring::digest::digest(&ring::digest::SHA256, scope.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    layout.with_file_name(format!("voice-{key}.json"))
}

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
    pub const ALL: [Self; 3] = [Self::GeminiLive, Self::OpenaiRealtime, Self::Device];

    pub fn available(configured: Option<Cloud>) -> Vec<Self> {
        let mut sources = vec![Self::Device];
        if let Some(cloud) = configured {
            sources.push(Self::for_cloud(cloud));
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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RouteToken(String);

impl std::fmt::Debug for RouteToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RouteToken")
    }
}

impl RouteToken {
    fn valid(&self) -> bool {
        self.0.len() == 64
            && self
                .0
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceRoute {
    pub cloud: Cloud,
    pub label: Option<String>,
    pub token: Option<RouteToken>,
}

impl VoiceRoute {
    pub fn available(&self, caps: &crate::meeting::Capabilities) -> bool {
        caps.voice_ready()
            && match &caps.voice_routes {
                Some(routes) => routes.choices.iter().any(|row| self.matches(row)),
                None => {
                    self.token.is_none()
                        && caps.voice_cloud() == Some(self.cloud)
                        && caps.voice_profile == self.label
                }
            }
    }

    pub fn matches(&self, choice: &crate::meeting::VoiceRouteChoice) -> bool {
        self.cloud.integration() == choice.provider
            && self
                .token
                .as_ref()
                .is_some_and(|token| token.0 == choice.token)
    }
}

impl Source {
    pub fn for_cloud(cloud: Cloud) -> Self {
        match cloud {
            Cloud::GeminiLive => Self::GeminiLive,
            Cloud::OpenaiRealtime => Self::OpenaiRealtime,
        }
    }

    pub fn offered(caps: Option<&crate::meeting::Capabilities>) -> Vec<Self> {
        let Some(routes) = caps.and_then(|c| c.voice_routes.as_ref()) else {
            return Self::available(caps.and_then(crate::meeting::Capabilities::voice_cloud));
        };
        let mut sources = vec![Self::Device];
        for cloud in [Cloud::GeminiLive, Cloud::OpenaiRealtime] {
            if routes.choices.iter().any(|row| {
                row.provider == cloud.integration() && RouteToken(row.token.clone()).valid()
            }) {
                sources.push(Self::for_cloud(cloud));
            }
        }
        sources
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
    pub route_token: Option<RouteToken>,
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
#[serde(deny_unknown_fields)]
pub struct OutputChoice {
    pub uid: String,
    pub name: String,
}

pub fn missing_output_note(
    chosen: Option<&OutputChoice>,
    present: &[ycoding_client::voice_device::OutputDevice],
) -> Option<String> {
    let chosen = chosen?;
    (!present.iter().any(|device| device.uid == chosen.uid))
        .then(|| format!("{} is not connected. Using System default.", chosen.name))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Prefs {
    #[serde(default, skip_serializing)]
    pub output: Option<OutputChoice>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_token: Option<RouteToken>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            output: None,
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
            route_token: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Legacy {
    provider: Cloud,
}

fn output_path(preferences: &Path) -> std::path::PathBuf {
    preferences.with_file_name("voice-output.json")
}

impl Prefs {
    pub fn load_runtime(path: &Path, fallback: &Self) -> Result<Self, &'static str> {
        if !path.try_exists().map_err(|_| DEFAULTS_NOTICE)? {
            let mut prefs = fallback.clone();
            prefs.route_token = None;
            prefs.live_cloud = false;
            prefs.gemini_profile = None;
            prefs.openai_profile = None;
            return Ok(prefs);
        }
        Self::load(path)
    }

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
        let mut saved: Self = serde_json::from_slice(&bytes).map_err(|_| DEFAULTS_NOTICE)?;
        if let Ok(Some(chosen)) = crate::preferences::read_bounded(&output_path(path)) {
            saved.output = serde_json::from_slice(&chosen).ok();
        }
        if saved.version != 2
            || saved
                .route_token
                .as_ref()
                .is_some_and(|token| !token.valid())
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
        crate::preferences::write_atomic(path, &bytes, "voice-preferences")?;
        let chosen = output_path(path);
        let Some(output) = &self.output else {
            return match std::fs::remove_file(chosen) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(()),
                _ => Ok(()),
            };
        };
        let mut bytes = serde_json::to_vec(output).map_err(|_| ())?;
        bytes.push(b'\n');
        crate::preferences::write_atomic(&chosen, &bytes, "voice-output-preferences")
    }

    pub fn set_source(&mut self, source: Source) {
        if source != self.source {
            self.live_cloud = false;
            self.route_token = None;
        }
        self.source = source;
        if let Some(cloud) = source.cloud() {
            self.chat = cloud;
        }
    }

    pub fn set_route_token(&mut self, token: Option<String>) {
        let token = token.map(RouteToken);
        if self.route_token != token {
            self.live_cloud = false;
        }
        self.route_token = token;
        if self.route_token.is_some() {
            self.set_profile(None);
        }
    }

    pub fn resolve_route(&self, caps: &crate::meeting::Capabilities) -> Option<VoiceRoute> {
        if !caps.voice_ready() {
            return None;
        }
        let Some(routes) = &caps.voice_routes else {
            if self.route_token.is_some() {
                return None;
            }
            return Some(VoiceRoute {
                cloud: caps.voice_cloud()?,
                label: caps.voice_profile.clone(),
                token: None,
            });
        };
        let cloud = self.source.cloud()?;
        let mut choices = routes.choices.iter().filter(|row| {
            row.provider == cloud.integration()
                && self
                    .route_token
                    .as_ref()
                    .map_or(row.selected, |token| token.0 == row.token)
        });
        let choice = choices.next()?;
        let token = RouteToken(choice.token.clone());
        if choices.next().is_some() || !token.valid() {
            return None;
        }
        Some(VoiceRoute {
            cloud,
            label: Some(choice.label.clone()),
            token: Some(token),
        })
    }

    pub fn bind_route(&mut self, route: &VoiceRoute) {
        let same = self.route_token == route.token;
        self.set_source(Source::for_cloud(route.cloud));
        self.route_token.clone_from(&route.token);
        self.set_profile(if route.token.is_none() {
            route.label.clone()
        } else {
            None
        });
        if !same {
            self.live_cloud = false;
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
            route_token: self.route_token.clone(),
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
            route_token: self.route_token.clone(),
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
    pub route_token: Option<RouteToken>,
}

impl Selection {
    pub fn bind(&mut self, route: &VoiceRoute) {
        self.route_token.clone_from(&route.token);
        self.profile = if route.token.is_none() {
            route.label.clone()
        } else {
            None
        };
    }

    pub fn options(&self) -> VoiceOptions {
        VoiceOptions {
            voice: Some(self.voice.clone()),
            persona: Some(self.persona.wire()),
            locale: Some(self.locale.bcp47().into()),
            speed_percent: route(self.provider)
                .speed
                .then_some(self.speed.hundredths()),
            preview: false,
            profile: if self.route_token.is_none() {
                self.profile.clone()
            } else {
                None
            },
            route_token: self.route_token.as_ref().map(|token| token.0.clone()),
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
            route_token: None,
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

    pub fn playing_voice(&self) -> Option<&str> {
        match self.playing() {
            Some(Audition::Voice { voice, .. }) => voice.as_deref(),
            _ => None,
        }
    }

    pub fn is_playing_voice(&self, voice: &str) -> bool {
        matches!(
            self.playing(),
            Some(Audition::Voice {
                source,
                voice: Some(active),
                ..
            }) if *source == self.draft.source && active == voice
        )
    }

    pub fn is_playing_persona(&self, persona: Persona) -> bool {
        matches!(
            self.playing(),
            Some(Audition::Voice {
                persona: active,
                ..
            }) if *active == persona
        )
    }

    pub fn is_playing_cue(&self, cue: Cue) -> bool {
        matches!(self.playing(), Some(Audition::Cue(active, _)) if *active == cue)
    }

    pub fn playback_progress(&self) -> (f64, f64, f32) {
        match &self.playback {
            Playback::Playing {
                position, duration, ..
            } if duration.is_finite() && *duration > 0. => {
                let elapsed = if position.is_finite() {
                    position.clamp(0., *duration)
                } else {
                    0.
                };
                let ratio = (elapsed / *duration).clamp(0., 1.) as f32;
                (elapsed, *duration, ratio)
            }
            _ => (0., 0., 0.),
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
        self.last_audition = None;
        self.error = None;
        self.error_kind = None;
        self.previewed = None;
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
        self.error.is_some() && self.playing().is_none() && self.last_audition.is_some()
    }

    pub fn last_audition_is_cloud(&self) -> bool {
        self.last_audition.as_ref().is_some_and(Audition::is_cloud)
    }

    pub fn replay_audition(&mut self, audition: Audition) -> Effect {
        self.play(audition)
    }

    pub fn retry(&mut self) -> Effect {
        if !self.has_retryable_audition() {
            return Effect::None;
        }
        let Some(audition) = self.last_audition.take() else {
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
        if self.playing().is_some() {
            return self.stop();
        }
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
        self.interrupt()
    }

    pub fn choose_locale(&mut self, locale: Locale) -> Effect {
        self.draft.locale = locale;
        self.interrupt()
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
            return self.interrupt();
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
        self.interrupt()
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
        self.interrupt()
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

#[cfg(test)]
#[path = "voice_audio_tests.rs"]
mod tests;
