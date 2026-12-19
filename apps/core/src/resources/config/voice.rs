use super::{Configuration, Scope, Target, WriteError};
use ycoding_schema::{JsonObject, JsonValue, voice::VoicePersona};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceCloudProvider {
    OpenAi,
    Google,
}

impl VoiceCloudProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Google => "google",
        }
    }

    pub fn article_name(self) -> &'static str {
        match self {
            Self::OpenAi => "an OpenAI",
            Self::Google => "a Google",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "openai" => Some(Self::OpenAi),
            "google" => Some(Self::Google),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceRouteSettings {
    pub profile: Option<String>,
    pub model: String,
    pub voice: String,
    pub persona: VoicePersona,
    pub locale: String,
}

impl VoiceRouteSettings {
    pub fn openai_default() -> Self {
        Self {
            profile: None,
            model: "gpt-live-1.1".into(),
            voice: "vesper".into(),
            persona: VoicePersona::Direct,
            locale: "en-US".into(),
        }
    }

    pub fn google_default() -> Self {
        Self {
            profile: None,
            model: "gemini-4-live".into(),
            voice: "Kore".into(),
            persona: VoicePersona::Direct,
            locale: "en-US".into(),
        }
    }

    fn apply_layer(&mut self, object: &JsonObject) {
        if let Some(profile) = nonblank(object, "profile") {
            self.profile = Some(profile);
        }
        if let Some(model) = nonblank(object, "model") {
            self.model = model;
        }
        if let Some(voice) = nonblank(object, "voice") {
            self.voice = voice;
        }
        if let Some(persona) = nonblank(object, "persona")
            .as_deref()
            .and_then(parse_persona)
        {
            self.persona = persona;
        }
        if let Some(locale) = nonblank(object, "locale") {
            self.locale = locale;
        }
    }

    fn encode(&self) -> JsonValue {
        let mut map = JsonObject::new();
        if let Some(profile) = &self.profile {
            map.insert("profile".into(), JsonValue::String(profile.as_str().into()));
        }
        map.insert(
            "model".into(),
            JsonValue::String(self.model.as_str().into()),
        );
        map.insert(
            "voice".into(),
            JsonValue::String(self.voice.as_str().into()),
        );
        map.insert(
            "persona".into(),
            JsonValue::String(persona_str(self.persona).into()),
        );
        map.insert(
            "locale".into(),
            JsonValue::String(self.locale.as_str().into()),
        );
        JsonValue::Object(map)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceSettings {
    pub enable: bool,
    pub provider: VoiceCloudProvider,
    pub openai: VoiceRouteSettings,
    pub google: VoiceRouteSettings,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            enable: false,
            provider: VoiceCloudProvider::OpenAi,
            openai: VoiceRouteSettings::openai_default(),
            google: VoiceRouteSettings::google_default(),
        }
    }
}

impl VoiceSettings {
    pub fn selected(&self) -> &VoiceRouteSettings {
        match self.provider {
            VoiceCloudProvider::OpenAi => &self.openai,
            VoiceCloudProvider::Google => &self.google,
        }
    }

    pub fn profile(&self) -> Option<&str> {
        self.selected()
            .profile
            .as_deref()
            .filter(|s| !s.trim().is_empty())
    }

    pub fn is_configured(&self) -> bool {
        self.profile().is_some()
    }

    pub fn is_ready(&self) -> bool {
        self.enable && self.is_configured()
    }

    pub fn setup_issue(&self) -> Option<String> {
        let provider = self.provider.as_str();
        if !self.enable {
            return Some(format!(
                "Voice is off. Set voice.enable to true and voice.{provider}.profile to an API-key profile in ycoding.json."
            ));
        }
        if !self.is_configured() {
            return Some(format!(
                "voice.{provider}.profile is not set. Add {} API-key profile in Integrations, then set voice.{provider}.profile in ycoding.json.",
                self.provider.article_name()
            ));
        }
        None
    }

    pub fn apply_layer(&mut self, value: &JsonValue) {
        let JsonValue::Object(root) = value else {
            return;
        };
        if let Some(enable) = boolean(root, "enable") {
            self.enable = enable;
        }
        if let Some(provider) = nonblank(root, "provider")
            .as_deref()
            .and_then(VoiceCloudProvider::parse)
        {
            self.provider = provider;
        }
        if let Some(JsonValue::Object(openai)) = root.get(&"openai".into()) {
            self.openai.apply_layer(openai);
        }
        if let Some(JsonValue::Object(google)) = root.get(&"google".into()) {
            self.google.apply_layer(google);
        }
    }

    pub fn encode(&self) -> JsonValue {
        let mut root = JsonObject::new();
        root.insert("enable".into(), JsonValue::Bool(self.enable));
        root.insert(
            "provider".into(),
            JsonValue::String(self.provider.as_str().into()),
        );
        root.insert("openai".into(), self.openai.encode());
        root.insert("google".into(), self.google.encode());
        JsonValue::Object(root)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeetingRouteSettings {
    pub profile: Option<String>,
    pub model: String,
    pub voice: String,
    pub target_language: String,
    pub echo_target_language: bool,
}

impl MeetingRouteSettings {
    pub fn google_default() -> Self {
        Self {
            profile: None,
            model: "gemini-4-live-translate".into(),
            voice: "Charon".into(),
            target_language: "en".into(),
            echo_target_language: false,
        }
    }

    pub fn openai_default() -> Self {
        Self {
            profile: None,
            model: "gpt-live-1.1".into(),
            voice: "vesper".into(),
            target_language: "en".into(),
            echo_target_language: false,
        }
    }

    fn apply_layer(&mut self, object: &JsonObject, allow_echo: bool) {
        if let Some(profile) = nonblank(object, "profile") {
            self.profile = Some(profile);
        }
        if let Some(model) = nonblank(object, "model") {
            self.model = model;
        }
        if let Some(voice) = nonblank(object, "voice") {
            self.voice = voice;
        }
        if let Some(target_language) = nonblank(object, "target_language") {
            self.target_language = target_language;
        }
        if allow_echo && let Some(echo) = boolean(object, "echo_target_language") {
            self.echo_target_language = echo;
        }
    }

    fn encode(&self, include_echo: bool) -> JsonValue {
        let mut map = JsonObject::new();
        if let Some(profile) = &self.profile {
            map.insert("profile".into(), JsonValue::String(profile.as_str().into()));
        }
        map.insert(
            "model".into(),
            JsonValue::String(self.model.as_str().into()),
        );
        map.insert(
            "voice".into(),
            JsonValue::String(self.voice.as_str().into()),
        );
        map.insert(
            "target_language".into(),
            JsonValue::String(self.target_language.as_str().into()),
        );
        if include_echo {
            map.insert(
                "echo_target_language".into(),
                JsonValue::Bool(self.echo_target_language),
            );
        }
        JsonValue::Object(map)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeetingSettings {
    pub enable: bool,
    pub provider: VoiceCloudProvider,
    pub google: MeetingRouteSettings,
    pub openai: MeetingRouteSettings,
}

impl Default for MeetingSettings {
    fn default() -> Self {
        Self {
            enable: false,
            provider: VoiceCloudProvider::Google,
            google: MeetingRouteSettings::google_default(),
            openai: MeetingRouteSettings::openai_default(),
        }
    }
}

impl MeetingSettings {
    pub fn selected(&self) -> &MeetingRouteSettings {
        match self.provider {
            VoiceCloudProvider::Google => &self.google,
            VoiceCloudProvider::OpenAi => &self.openai,
        }
    }

    pub fn profile(&self) -> Option<&str> {
        self.selected()
            .profile
            .as_deref()
            .filter(|s| !s.trim().is_empty())
    }

    pub fn is_configured(&self) -> bool {
        self.profile().is_some()
    }

    pub fn is_ready(&self) -> bool {
        self.enable && self.is_configured()
    }

    pub fn setup_issue(&self) -> Option<String> {
        let provider = self.provider.as_str();
        if !self.enable {
            return Some(format!(
                "Meeting capture is off. Set meeting.enable to true and meeting.{provider}.profile to an API-key profile in ycoding.json."
            ));
        }
        if !self.is_configured() {
            return Some(format!(
                "meeting.{provider}.profile is not set. Add {} API-key profile in Integrations, then set meeting.{provider}.profile in ycoding.json.",
                self.provider.article_name()
            ));
        }
        None
    }

    pub fn apply_layer(&mut self, value: &JsonValue) {
        let JsonValue::Object(root) = value else {
            return;
        };
        if let Some(enable) = boolean(root, "enable") {
            self.enable = enable;
        }
        if let Some(provider) = nonblank(root, "provider")
            .as_deref()
            .and_then(VoiceCloudProvider::parse)
        {
            self.provider = provider;
        }
        if let Some(JsonValue::Object(google)) = root.get(&"google".into()) {
            self.google.apply_layer(google, true);
        }
        if let Some(JsonValue::Object(openai)) = root.get(&"openai".into()) {
            self.openai.apply_layer(openai, false);
        }
    }

    pub fn encode(&self) -> JsonValue {
        let mut root = JsonObject::new();
        root.insert("enable".into(), JsonValue::Bool(self.enable));
        root.insert(
            "provider".into(),
            JsonValue::String(self.provider.as_str().into()),
        );
        root.insert("google".into(), self.google.encode(true));
        root.insert("openai".into(), self.openai.encode(false));
        JsonValue::Object(root)
    }
}

fn nonblank(object: &JsonObject, key: &str) -> Option<String> {
    match object.get(&key.into()) {
        Some(JsonValue::String(value)) => value
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned),
        _ => None,
    }
}

fn boolean(object: &JsonObject, key: &str) -> Option<bool> {
    match object.get(&key.into()) {
        Some(JsonValue::Bool(value)) => Some(*value),
        _ => None,
    }
}

fn persona_str(persona: VoicePersona) -> &'static str {
    match persona {
        VoicePersona::Direct => "direct",
        VoicePersona::Guide => "guide",
        VoicePersona::Coach => "coach",
    }
}

fn parse_persona(value: &str) -> Option<VoicePersona> {
    match value {
        "direct" => Some(VoicePersona::Direct),
        "guide" => Some(VoicePersona::Guide),
        "coach" => Some(VoicePersona::Coach),
        _ => None,
    }
}

impl Configuration {
    pub fn voice(&self) -> VoiceSettings {
        let mut settings = VoiceSettings::default();
        for value in self.values("voice") {
            settings.apply_layer(value);
        }
        settings
    }

    pub fn write_voice(
        &self,
        scope: Scope,
        settings: &VoiceSettings,
    ) -> Result<Target, WriteError> {
        let value = settings.encode();
        self.write(scope, false, |text| {
            ycoding_jsonc::modify(text, &["voice".into()], &value)
                .map_err(|_| WriteError::InvalidConfig)
        })
    }

    pub fn meeting(&self) -> MeetingSettings {
        let mut settings = MeetingSettings::default();
        for value in self.values("meeting") {
            settings.apply_layer(value);
        }
        settings
    }

    pub fn write_meeting(
        &self,
        scope: Scope,
        settings: &MeetingSettings,
    ) -> Result<Target, WriteError> {
        let value = settings.encode();
        self.write(scope, false, |text| {
            ycoding_jsonc::modify(text, &["meeting".into()], &value)
                .map_err(|_| WriteError::InvalidConfig)
        })
    }
}
