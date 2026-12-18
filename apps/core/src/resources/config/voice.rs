use super::{Configuration, Scope, Target, WriteError};
use ycoding_schema::{JsonObject, JsonValue, voice::VoicePersona};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceRouteProvider {
    OpenAiLive,
    OpenAiRealtime,
    GeminiLive,
}

impl VoiceRouteProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiLive => "openai_live",
            Self::OpenAiRealtime => "openai_realtime",
            Self::GeminiLive => "gemini_live",
        }
    }

    pub fn vendor(self) -> &'static str {
        match self {
            Self::OpenAiLive | Self::OpenAiRealtime => "openai",
            Self::GeminiLive => "google",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "openai_live" => Some(Self::OpenAiLive),
            "openai_realtime" => Some(Self::OpenAiRealtime),
            "gemini_live" => Some(Self::GeminiLive),
            _ => None,
        }
    }

    pub fn default_assistant_model(self) -> &'static str {
        match self {
            Self::OpenAiLive => "gpt-live-1.1",
            Self::OpenAiRealtime => "gpt-realtime-2.1",
            Self::GeminiLive => "gemini-4-live",
        }
    }

    pub fn default_assistant_voice(self) -> &'static str {
        match self {
            Self::OpenAiLive => "vesper",
            Self::OpenAiRealtime => "marin",
            Self::GeminiLive => "Kore",
        }
    }

    pub fn default_interpreter_model(self) -> &'static str {
        match self {
            Self::GeminiLive => "gemini-4-live-translate",
            Self::OpenAiLive => "gpt-live-1.1",
            Self::OpenAiRealtime => "gpt-realtime-2.1",
        }
    }

    pub fn default_interpreter_voice(self) -> &'static str {
        match self {
            Self::GeminiLive => "Charon",
            Self::OpenAiLive => "vesper",
            Self::OpenAiRealtime => "marin",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceAssistantSettings {
    pub provider: VoiceRouteProvider,
    pub model: String,
    pub voice: String,
    pub persona: VoicePersona,
    pub locale: String,
    pub profile: Option<String>,
}

impl Default for VoiceAssistantSettings {
    fn default() -> Self {
        let provider = VoiceRouteProvider::OpenAiLive;
        Self {
            provider,
            model: provider.default_assistant_model().into(),
            voice: provider.default_assistant_voice().into(),
            persona: VoicePersona::Direct,
            locale: "en-US".into(),
            profile: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceInterpreterSettings {
    pub provider: VoiceRouteProvider,
    pub model: String,
    pub voice: Option<String>,
    pub target_language: String,
    pub echo_target_language: bool,
    pub profile: Option<String>,
}

impl Default for VoiceInterpreterSettings {
    fn default() -> Self {
        let provider = VoiceRouteProvider::GeminiLive;
        Self {
            provider,
            model: provider.default_interpreter_model().into(),
            voice: Some(provider.default_interpreter_voice().into()),
            target_language: "en".into(),
            echo_target_language: false,
            profile: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VoiceSettings {
    pub assistant: VoiceAssistantSettings,
    pub interpreter: VoiceInterpreterSettings,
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

impl VoiceSettings {
    pub fn apply_layer(&mut self, value: &JsonValue) {
        let JsonValue::Object(root) = value else {
            return;
        };
        if let Some(JsonValue::Object(assistant)) = root.get(&"assistant".into()) {
            let model = nonblank(assistant, "model");
            let voice = nonblank(assistant, "voice");
            if let Some(provider) = nonblank(assistant, "provider")
                .as_deref()
                .and_then(VoiceRouteProvider::parse)
                && provider != self.assistant.provider
            {
                self.assistant.provider = provider;
                if model.is_none() {
                    self.assistant.model = provider.default_assistant_model().into();
                }
                if voice.is_none() {
                    self.assistant.voice = provider.default_assistant_voice().into();
                }
            }
            if let Some(model) = model {
                self.assistant.model = model;
            }
            if let Some(voice) = voice {
                self.assistant.voice = voice;
            }
            if let Some(persona) = nonblank(assistant, "persona")
                .as_deref()
                .and_then(parse_persona)
            {
                self.assistant.persona = persona;
            }
            if let Some(locale) = nonblank(assistant, "locale") {
                self.assistant.locale = locale;
            }
            if let Some(profile) = nonblank(assistant, "profile") {
                self.assistant.profile = Some(profile);
            }
        }
        if let Some(JsonValue::Object(interpreter)) = root.get(&"interpreter".into()) {
            let model = nonblank(interpreter, "model");
            let voice = nonblank(interpreter, "voice");
            if let Some(provider) = nonblank(interpreter, "provider")
                .as_deref()
                .and_then(VoiceRouteProvider::parse)
                && provider != self.interpreter.provider
            {
                self.interpreter.provider = provider;
                if model.is_none() {
                    self.interpreter.model = provider.default_interpreter_model().into();
                }
                if voice.is_none() {
                    self.interpreter.voice = Some(provider.default_interpreter_voice().into());
                }
            }
            if let Some(model) = model {
                self.interpreter.model = model;
            }
            if let Some(voice) = voice {
                self.interpreter.voice = Some(voice);
            }
            if let Some(target_language) = nonblank(interpreter, "target_language") {
                self.interpreter.target_language = target_language;
            }
            if let Some(echo) = boolean(interpreter, "echo_target_language") {
                self.interpreter.echo_target_language = echo;
            }
            if let Some(profile) = nonblank(interpreter, "profile") {
                self.interpreter.profile = Some(profile);
            }
        }
    }

    pub fn encode(&self) -> JsonValue {
        let mut assistant = JsonObject::new();
        assistant.insert(
            "provider".into(),
            JsonValue::String(self.assistant.provider.as_str().into()),
        );
        assistant.insert(
            "model".into(),
            JsonValue::String(self.assistant.model.as_str().into()),
        );
        assistant.insert(
            "voice".into(),
            JsonValue::String(self.assistant.voice.as_str().into()),
        );
        assistant.insert(
            "persona".into(),
            JsonValue::String(persona_str(self.assistant.persona).into()),
        );
        assistant.insert(
            "locale".into(),
            JsonValue::String(self.assistant.locale.as_str().into()),
        );
        if let Some(profile) = &self.assistant.profile {
            assistant.insert("profile".into(), JsonValue::String(profile.as_str().into()));
        }

        let mut interpreter = JsonObject::new();
        interpreter.insert(
            "provider".into(),
            JsonValue::String(self.interpreter.provider.as_str().into()),
        );
        interpreter.insert(
            "model".into(),
            JsonValue::String(self.interpreter.model.as_str().into()),
        );
        if let Some(voice) = &self.interpreter.voice {
            interpreter.insert("voice".into(), JsonValue::String(voice.as_str().into()));
        }
        interpreter.insert(
            "target_language".into(),
            JsonValue::String(self.interpreter.target_language.as_str().into()),
        );
        interpreter.insert(
            "echo_target_language".into(),
            JsonValue::Bool(self.interpreter.echo_target_language),
        );
        if let Some(profile) = &self.interpreter.profile {
            interpreter.insert("profile".into(), JsonValue::String(profile.as_str().into()));
        }

        let mut root = JsonObject::new();
        root.insert("assistant".into(), JsonValue::Object(assistant));
        root.insert("interpreter".into(), JsonValue::Object(interpreter));
        JsonValue::Object(root)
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
}
