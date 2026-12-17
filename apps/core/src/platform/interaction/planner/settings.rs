use crate::tools::policy::helper::{ModelSelection, selection};
use serde_json::{Map, Value, json};
use ycoding_schema::{JsonValue, parse_json, stringify_json};

macro_rules! choice {
    ($name:ident: $default:ident = $default_text:literal $(, $variant:ident = $text:literal)+) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub enum $name {
            #[default]
            $default,
            $($variant),+
        }
        impl $name {
            pub fn as_str(self) -> &'static str {
                match self {
                    Self::$default => $default_text,
                    $(Self::$variant => $text),+
                }
            }
            fn parse(text: &str) -> Option<Self> {
                [Self::$default, $(Self::$variant),+]
                    .into_iter()
                    .find(|value| value.as_str() == text)
            }
        }
    };
}

choice!(SpeechInput: System = "system", Local = "local", Off = "off");
choice!(SpeechOutput: System = "system", Silent = "silent");
choice!(Visual: Off = "off", Local = "local", Planner = "planner");
choice!(TargetBehavior: Ask = "ask", SuggestLast = "suggest_last");
choice!(Mode: Attended = "attended", Background = "background", Show = "show");
choice!(PointerSpeed: Normal = "normal", Slow = "slow", Fast = "fast", Instant = "instant");

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Speech {
    pub input: SpeechInput,
    pub output: SpeechOutput,
    pub language: Option<String>,
    pub voice: Option<String>,
    pub stop_phrases: Vec<String>,
    pub local_model: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub planner: ModelSelection,
    pub local_only: bool,
    pub speech: Speech,
    pub visual: Visual,
    pub target: TargetBehavior,
    pub mode: Mode,
    pub shortcut: Option<String>,
    pub pointer_speed: PointerSpeed,
    pub keep_typing_focus: bool,
    pub login_agent: bool,
    pub instructions: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            planner: ModelSelection::Session,
            local_only: false,
            speech: Speech::default(),
            visual: Visual::default(),
            target: TargetBehavior::default(),
            mode: Mode::default(),
            shortcut: None,
            pointer_speed: PointerSpeed::default(),
            keep_typing_focus: true,
            login_agent: false,
            instructions: None,
        }
    }
}

impl Settings {
    pub fn decode(section: Option<&JsonValue>) -> Self {
        let Some(Value::Object(root)) =
            section.and_then(|value| serde_json::from_str(&stringify_json(value)).ok())
        else {
            return Self::default();
        };
        let speech = root.get("speech").and_then(Value::as_object);
        let text = |object: Option<&Map<String, Value>>, key: &str| {
            object
                .and_then(|object| object.get(key))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let section = Some(&root);
        let defaults = Self::default();
        Self {
            planner: section
                .and_then(|section| section.get("planner"))
                .and_then(|value| parse_json(&value.to_string()).ok())
                .and_then(|value| selection(&value).ok())
                .unwrap_or(defaults.planner),
            local_only: section
                .and_then(|section| section.get("local_only"))
                .and_then(Value::as_bool)
                .unwrap_or(defaults.local_only),
            speech: Speech {
                input: text(speech, "input")
                    .and_then(|value| SpeechInput::parse(&value))
                    .unwrap_or_default(),
                output: text(speech, "output")
                    .and_then(|value| SpeechOutput::parse(&value))
                    .unwrap_or_default(),
                language: text(speech, "language"),
                voice: text(speech, "voice"),
                stop_phrases: speech
                    .and_then(|speech| speech.get("stop_phrases"))
                    .and_then(Value::as_array)
                    .map(|phrases| {
                        phrases
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
                local_model: text(speech, "local_model"),
            },
            visual: text(section, "visual")
                .and_then(|value| Visual::parse(&value))
                .unwrap_or_default(),
            target: text(section, "target")
                .and_then(|value| TargetBehavior::parse(&value))
                .unwrap_or_default(),
            mode: text(section, "mode")
                .and_then(|value| Mode::parse(&value))
                .unwrap_or_default(),
            shortcut: text(section, "shortcut"),
            pointer_speed: text(section, "pointer_speed")
                .and_then(|value| PointerSpeed::parse(&value))
                .unwrap_or_default(),
            keep_typing_focus: section
                .and_then(|section| section.get("keep_typing_focus"))
                .and_then(Value::as_bool)
                .unwrap_or(defaults.keep_typing_focus),
            login_agent: section
                .and_then(|section| section.get("login_agent"))
                .and_then(Value::as_bool)
                .unwrap_or(defaults.login_agent),
            instructions: text(section, "instructions"),
        }
    }

    pub fn encode(&self) -> JsonValue {
        let planner = match &self.planner {
            ModelSelection::Session => json!("session"),
            ModelSelection::Model(reference) => json!({
                "providerID": reference.provider_id.0.as_str(),
                "model": reference.id.as_str(),
                "variant": reference.variant.as_ref().and_then(|variant| variant.as_str()),
                "profile": reference.profile.as_ref().and_then(|profile| profile.0.as_str()),
            }),
        };
        let speech = json!({
            "input": self.speech.input.as_str(),
            "output": self.speech.output.as_str(),
            "language": self.speech.language,
            "voice": self.speech.voice,
            "stop_phrases": (!self.speech.stop_phrases.is_empty()).then_some(&self.speech.stop_phrases),
            "local_model": self.speech.local_model,
        });
        let value = without_nulls(json!({
            "planner": planner,
            "local_only": self.local_only,
            "speech": speech,
            "visual": self.visual.as_str(),
            "target": self.target.as_str(),
            "mode": self.mode.as_str(),
            "shortcut": self.shortcut,
            "pointer_speed": self.pointer_speed.as_str(),
            "keep_typing_focus": self.keep_typing_focus,
            "login_agent": self.login_agent,
            "instructions": self.instructions,
        }));
        parse_json(&value.to_string()).unwrap_or(JsonValue::Null)
    }
}

fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| (key, without_nulls(value)))
                .collect(),
        ),
        value => value,
    }
}
