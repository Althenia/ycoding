use crate::settings::Settings;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use ycoding_client::voice_device::{Cue, Provider, VoiceOptions, VoicePersona};
use ycoding_schema::voice;

const MAX_PREFERENCES_BYTES: u64 = 16 * 1024;
const ROUTE_ID_PREFIX: &str = "route_";
const ROUTE_ID_HEX_LEN: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum VoiceLocale {
    #[default]
    En,
    Th,
}

impl VoiceLocale {
    pub(crate) fn tag(self) -> &'static str {
        match self {
            Self::En => "en-US",
            Self::Th => "th-TH",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Th => "Thai",
        }
    }

    pub(crate) fn cycle(self) -> Self {
        match self {
            Self::En => Self::Th,
            Self::Th => Self::En,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PersonaChoice {
    #[default]
    Direct,
    Guide,
    Coach,
}

impl PersonaChoice {
    pub(crate) fn to_schema(self) -> VoicePersona {
        match self {
            Self::Direct => VoicePersona::Direct,
            Self::Guide => VoicePersona::Guide,
            Self::Coach => VoicePersona::Coach,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Direct => "Direct",
            Self::Guide => "Guide",
            Self::Coach => "Coach",
        }
    }

    pub(crate) fn cycle(self) -> Self {
        match self {
            Self::Direct => Self::Guide,
            Self::Guide => Self::Coach,
            Self::Coach => Self::Direct,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VoicePreferences {
    pub(crate) route_id: Option<String>,
    pub(crate) persona: PersonaChoice,
    pub(crate) cue: Cue,
    pub(crate) locale: VoiceLocale,
    pub(crate) speed_percent: u16,
    pub(crate) voice: Option<String>,
}

impl Default for VoicePreferences {
    fn default() -> Self {
        Self {
            route_id: None,
            persona: PersonaChoice::Direct,
            cue: Cue::Glass,
            locale: VoiceLocale::En,
            speed_percent: 100,
            voice: None,
        }
    }
}

fn hex_prefix(bytes: &[u8], chars: usize) -> String {
    let take = chars.div_ceil(2).min(bytes.len());
    let mut out = String::with_capacity(chars);
    for byte in &bytes[..take] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out.truncate(chars);
    out
}

pub(crate) fn valid_route_id(value: &str) -> bool {
    let Some(hex) = value.strip_prefix(ROUTE_ID_PREFIX) else {
        return false;
    };
    hex.len() == ROUTE_ID_HEX_LEN
        && hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn route_identity(provider: &str, label: &str, model: &str, token: &str) -> String {
    let mut buf = Vec::with_capacity(24 + provider.len() + label.len() + model.len() + token.len());
    buf.extend_from_slice(b"ycoding.voice.route.v1\0");
    buf.extend_from_slice(provider.as_bytes());
    buf.push(0);
    buf.extend_from_slice(label.as_bytes());
    buf.push(0);
    buf.extend_from_slice(model.as_bytes());
    buf.push(0);
    buf.extend_from_slice(token.as_bytes());
    let sum = digest(&SHA256, &buf);
    format!(
        "{ROUTE_ID_PREFIX}{}",
        hex_prefix(sum.as_ref(), ROUTE_ID_HEX_LEN)
    )
}

fn scope_filename(scope: &str) -> String {
    let mut buf = Vec::with_capacity(24 + scope.len());
    buf.extend_from_slice(b"ycoding.voice.scope.v1\0");
    buf.extend_from_slice(scope.as_bytes());
    let sum = digest(&SHA256, &buf);
    format!("{}.json", hex_prefix(sum.as_ref(), 32))
}

fn sanitize_speed(provider: Option<Provider>, speed: u16) -> u16 {
    let supports_speed = provider.is_none_or(|provider| voice::route(provider).speed);
    if supports_speed && (75..=130).contains(&speed) && speed.is_multiple_of(5) {
        speed
    } else {
        100
    }
}

fn sanitize_voice(provider: Option<Provider>, selected: Option<String>) -> Option<String> {
    let voice_id = selected?;
    let trimmed = voice_id.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    if let Some(provider) = provider {
        return voice::route(provider)
            .voices
            .iter()
            .any(|choice| choice.id == trimmed)
            .then(|| trimmed.to_owned());
    }
    Some(trimmed.to_owned())
}

impl VoicePreferences {
    pub(crate) fn cycle_cue(&mut self) {
        self.cue = match self.cue {
            Cue::Glass => Cue::Felt,
            Cue::Felt => Cue::Off,
            Cue::Off => Cue::Glass,
        };
    }

    pub(crate) fn sanitized(mut self, provider: Option<Provider>) -> Self {
        self.route_id = self.route_id.filter(|id| valid_route_id(id));
        self.speed_percent = sanitize_speed(provider, self.speed_percent);
        self.voice = sanitize_voice(provider, self.voice);
        self
    }

    pub(crate) fn effective_voice(&self, provider: Option<Provider>) -> String {
        if let Some(provider) = provider {
            let route = voice::route(provider);
            return sanitize_voice(Some(provider), self.voice.clone())
                .unwrap_or_else(|| route.default_voice.to_owned());
        }
        self.voice.clone().unwrap_or_else(|| "Default".to_owned())
    }

    pub(crate) fn cycle_voice(&mut self, provider: Provider) -> bool {
        let route = voice::route(provider);
        if route.voices.len() < 2 {
            return false;
        }
        let current = self
            .voice
            .as_deref()
            .and_then(|id| route.voices.iter().position(|choice| choice.id == id))
            .or_else(|| {
                route
                    .voices
                    .iter()
                    .position(|choice| choice.id == route.default_voice)
            })
            .unwrap_or(0);
        let next = (current + 1) % route.voices.len();
        self.voice = Some(route.voices[next].id.to_owned());
        true
    }

    pub(crate) fn cycle_speed(&mut self, provider: Provider) -> bool {
        if !voice::route(provider).speed {
            self.speed_percent = 100;
            return false;
        }
        let current = sanitize_speed(Some(provider), self.speed_percent);
        self.speed_percent = if current >= 130 { 75 } else { current + 5 };
        true
    }

    pub(crate) fn options(
        &self,
        provider: Provider,
        route_token: Option<String>,
        preview: bool,
    ) -> VoiceOptions {
        let route = voice::route(provider);
        let speed_percent = if route.speed {
            Some(sanitize_speed(Some(provider), self.speed_percent))
        } else {
            None
        };
        let voice = sanitize_voice(Some(provider), self.voice.clone())
            .or_else(|| Some(route.default_voice.to_owned()));
        VoiceOptions {
            voice,
            persona: Some(self.persona.to_schema()),
            locale: Some(self.locale.tag().to_owned()),
            speed_percent,
            preview,
            profile: None,
            route_token,
            live_generation: None,
            live_intent: None,
            check: false,
        }
    }

    pub(crate) fn path_for(scope: &str) -> Option<PathBuf> {
        let trimmed = scope.trim();
        if trimmed.is_empty() {
            return None;
        }
        let cli_path = Settings::path_from(|name| std::env::var_os(name))?;
        let dir = cli_path.parent()?.join("voice");
        Some(dir.join(scope_filename(trimmed)))
    }

    pub(crate) fn load_from(path: &Path) -> Self {
        let Ok(metadata) = std::fs::metadata(path) else {
            return Self::default();
        };
        if !metadata.is_file() || metadata.len() > MAX_PREFERENCES_BYTES {
            return Self::default();
        }
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|value| Self::from_value(&value))
            .unwrap_or_default()
            .sanitized(None)
    }

    fn from_value(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        let opt_string = |key: &str| match map.get(key) {
            None | Some(Value::Null) => Some(None),
            Some(Value::String(text)) => Some(Some(text.clone())),
            Some(_) => None,
        };
        let route_id = opt_string("route_id")?;
        let voice = opt_string("voice")?;
        let persona = match map.get("persona") {
            None => PersonaChoice::Direct,
            Some(Value::String(text)) => match text.as_str() {
                "direct" => PersonaChoice::Direct,
                "guide" => PersonaChoice::Guide,
                "coach" => PersonaChoice::Coach,
                _ => return None,
            },
            Some(_) => return None,
        };
        let cue = match map.get("cue") {
            None => Cue::Glass,
            Some(Value::String(text)) => match text.as_str() {
                "glass" => Cue::Glass,
                "felt" => Cue::Felt,
                "off" => Cue::Off,
                _ => return None,
            },
            Some(_) => return None,
        };
        let locale = match map.get("locale") {
            None => VoiceLocale::En,
            Some(Value::String(text)) => match text.as_str() {
                "en" => VoiceLocale::En,
                "th" => VoiceLocale::Th,
                _ => return None,
            },
            Some(_) => return None,
        };
        let speed_percent = match map.get("speed_percent") {
            None => 100,
            Some(Value::Number(number)) => u16::try_from(number.as_u64()?).ok()?,
            Some(_) => return None,
        };
        Some(Self {
            route_id,
            persona,
            cue,
            locale,
            speed_percent,
            voice,
        })
    }

    fn to_value(&self) -> Value {
        let persona = match self.persona {
            PersonaChoice::Direct => "direct",
            PersonaChoice::Guide => "guide",
            PersonaChoice::Coach => "coach",
        };
        let cue = match self.cue {
            Cue::Glass => "glass",
            Cue::Felt => "felt",
            Cue::Off => "off",
        };
        let locale = match self.locale {
            VoiceLocale::En => "en",
            VoiceLocale::Th => "th",
        };
        json!({
            "route_id": self.route_id,
            "persona": persona,
            "cue": cue,
            "locale": locale,
            "speed_percent": self.speed_percent,
            "voice": self.voice,
        })
    }

    pub(crate) fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let sanitized = self.clone().sanitized(None);
        let bytes = serde_json::to_vec(&sanitized.to_value())
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        std::fs::write(&tmp, &bytes)?;
        if let Err(error) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn load(scope: &str) -> Self {
        Self::path_for(scope)
            .map(|path| Self::load_from(&path))
            .unwrap_or_default()
    }

    pub(crate) fn save(&self, scope: &str) {
        if let Some(path) = Self::path_for(scope) {
            let _ = self.save_to(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_identity_distinguishes_colliding_labels_without_exposing_tokens() {
        let token_a = "1".repeat(64);
        let token_b = "2".repeat(64);
        let id_a = route_identity("openai", "Shared Label", "gpt-live-1.1", &token_a);
        let id_b = route_identity("openai", "Shared Label", "gpt-live-1.1", &token_b);
        assert_ne!(id_a, id_b);
        assert!(valid_route_id(&id_a));
        assert!(valid_route_id(&id_b));
        assert!(!id_a.contains(&token_a));
        assert!(!id_b.contains(&token_b));
        assert!(!valid_route_id(&token_a));
    }

    #[test]
    fn voice_and_speed_cycle_within_provider_catalog_only() {
        let mut prefs = VoicePreferences::default();
        assert!(prefs.cycle_voice(Provider::OpenAIRealtime));
        assert_eq!(prefs.voice.as_deref(), Some("meridian"));
        assert!(prefs.cycle_speed(Provider::OpenAIRealtime));
        assert_eq!(prefs.speed_percent, 105);

        assert!(!prefs.cycle_speed(Provider::GeminiLive));
        assert_eq!(prefs.speed_percent, 100);
        assert!(prefs.cycle_voice(Provider::GeminiLive));
        assert_eq!(prefs.voice.as_deref(), Some("Fenrir"));

        prefs.speed_percent = 130;
        assert!(prefs.cycle_speed(Provider::OpenAIRealtime));
        assert_eq!(prefs.speed_percent, 75);
    }

    #[test]
    fn cue_cycles_through_canonical_variants() {
        let mut prefs = VoicePreferences::default();
        assert_eq!(prefs.cue, Cue::Glass);
        prefs.cycle_cue();
        assert_eq!(prefs.cue, Cue::Felt);
        prefs.cycle_cue();
        assert_eq!(prefs.cue, Cue::Off);
        prefs.cycle_cue();
        assert_eq!(prefs.cue, Cue::Glass);
    }

    #[test]
    fn saved_json_format_preserves_keys_defaults_and_rejects_bad_types() {
        let dir = std::env::temp_dir().join(format!(
            "ycoding-voice-prefs-format-test-{}",
            std::process::id()
        ));
        let path = dir.join("prefs.json");
        let route_id = route_identity("openai", "Primary", "gpt-live-1.1", &"d".repeat(64));
        let prefs = VoicePreferences {
            route_id: Some(route_id.clone()),
            persona: PersonaChoice::Guide,
            cue: Cue::Off,
            locale: VoiceLocale::Th,
            speed_percent: 110,
            voice: Some("vesper".into()),
        };
        prefs.save_to(&path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            value,
            json!({
                "route_id": route_id,
                "persona": "guide",
                "cue": "off",
                "locale": "th",
                "speed_percent": 110,
                "voice": "vesper"
            })
        );

        std::fs::write(&path, r#"{"persona":"coach","unknown":123}"#).unwrap();
        assert_eq!(
            VoicePreferences::load_from(&path),
            VoicePreferences {
                persona: PersonaChoice::Coach,
                ..VoicePreferences::default()
            }
        );

        std::fs::write(&path, r#"{"route_id":null,"voice":null,"cue":"felt"}"#).unwrap();
        assert_eq!(
            VoicePreferences::load_from(&path),
            VoicePreferences {
                cue: Cue::Felt,
                ..VoicePreferences::default()
            }
        );

        for invalid in [
            "[]",
            "not json",
            r#"{"persona":"invalid"}"#,
            r#"{"cue":"chime"}"#,
            r#"{"locale":"ja"}"#,
            r#"{"speed_percent":"110"}"#,
            r#"{"route_id":42}"#,
            r#"{"voice":false}"#,
        ] {
            std::fs::write(&path, invalid).unwrap();
            assert_eq!(
                VoicePreferences::load_from(&path),
                VoicePreferences::default(),
                "expected default for {invalid}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferences_round_trip_without_tokens_and_reject_invalid_fields() {
        let dir =
            std::env::temp_dir().join(format!("ycoding-voice-prefs-test-{}", std::process::id()));
        let path = dir.join(scope_filename("runtime-a::/tmp/loc"));
        let route_id = route_identity("openai", "Primary", "gpt-live-1.1", &"a".repeat(64));
        let prefs = VoicePreferences {
            route_id: Some(route_id.clone()),
            persona: PersonaChoice::Coach,
            cue: Cue::Felt,
            locale: VoiceLocale::Th,
            speed_percent: 115,
            voice: Some("vesper".into()),
        };
        prefs.save_to(&path).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains(&"a".repeat(64)));
        assert!(!raw.contains("route_token"));
        assert!(!raw.contains("profile"));
        assert!(!raw.contains("output"));

        let loaded = VoicePreferences::load_from(&path);
        assert_eq!(loaded, prefs);

        let token_like = format!(
            r#"{{"route_id":"{}","speed_percent":999,"voice":"vesper"}}"#,
            "b".repeat(64)
        );
        std::fs::write(&path, token_like).unwrap();
        let sanitized = VoicePreferences::load_from(&path);
        assert!(sanitized.route_id.is_none());
        assert_eq!(sanitized.speed_percent, 100);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn options_match_provider_constraints_and_omit_profile_with_route_token() {
        let token = "c".repeat(64);
        let prefs = VoicePreferences {
            persona: PersonaChoice::Guide,
            locale: VoiceLocale::Th,
            speed_percent: 120,
            voice: Some("vesper".into()),
            ..VoicePreferences::default()
        };
        let openai = prefs.options(Provider::OpenAIRealtime, Some(token.clone()), true);
        assert_eq!(openai.speed_percent, Some(120));
        assert_eq!(openai.voice.as_deref(), Some("vesper"));
        assert_eq!(openai.locale.as_deref(), Some("th-TH"));
        assert_eq!(openai.profile, None);
        assert_eq!(openai.route_token.as_deref(), Some(token.as_str()));
        assert!(openai.preview);
        assert!(openai.check(Provider::OpenAIRealtime).is_ok());

        let gemini = prefs.options(Provider::GeminiLive, Some(token), true);
        assert_eq!(gemini.speed_percent, None);
        assert_eq!(gemini.voice.as_deref(), Some("Kore"));
        assert!(gemini.check(Provider::GeminiLive).is_ok());
    }
}
