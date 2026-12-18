use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_core::resources::config::{
    Configuration, LoadOptions, Mutation, MutationPolicy, Roots, Scope, VoiceAssistantSettings,
    VoiceInterpreterSettings, VoiceRouteProvider, VoiceSettings,
};
use ycoding_schema::voice::VoicePersona;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "ycoding-config-voice-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("repo")).unwrap();
        Self(root)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }

    fn config(&self) -> Configuration {
        let env = ["CONFIG", "DATA", "CACHE", "STATE"]
            .into_iter()
            .map(|kind| {
                (
                    format!("XDG_{kind}_HOME"),
                    self.0
                        .join(kind.to_lowercase())
                        .to_str()
                        .unwrap()
                        .to_owned(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        Configuration::load(LoadOptions {
            directory: self.0.join("repo"),
            roots: Roots::runtime(&self.0.join("home"), &self.0.join("temp"), &env).unwrap(),
            project: true,
            file: None,
            content: None,
            env: BTreeMap::new(),
        })
        .unwrap()
    }

    fn writable(&self) -> Configuration {
        self.config()
            .with_mutation_policy(MutationPolicy(Arc::new(|mutation| {
                matches!(mutation, Mutation::Configuration(target) if target.scope == Scope::Global)
            })))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const GLOBAL: &str = "config/ycoding/ycoding.json";

#[test]
fn defaults_select_gpt_live_assistant_and_gemini_live_translate_interpreter() {
    let settings = Fixture::new().config().voice();
    assert_eq!(settings, VoiceSettings::default());
    assert_eq!(settings.assistant.provider, VoiceRouteProvider::OpenAiLive);
    assert_eq!(settings.assistant.model, "gpt-live-1.1");
    assert_eq!(settings.assistant.voice, "vesper");
    assert_eq!(settings.assistant.persona, VoicePersona::Direct);
    assert_eq!(settings.assistant.locale, "en-US");
    assert_eq!(settings.assistant.profile, None);

    assert_eq!(
        settings.interpreter.provider,
        VoiceRouteProvider::GeminiLive
    );
    assert_eq!(settings.interpreter.model, "gemini-4-live-translate");
    assert_eq!(settings.interpreter.voice.as_deref(), Some("Charon"));
    assert_eq!(settings.interpreter.target_language, "en");
    assert!(!settings.interpreter.echo_target_language);
    assert_eq!(settings.interpreter.profile, None);
}

#[test]
fn voice_settings_merge_global_and_project_layers_and_allow_model_overrides() {
    let fixture = Fixture::new();
    fixture.write(
        GLOBAL,
        r#"{
  "voice": {
    "assistant": {
      "provider": "openai_live",
      "model": "gpt-live-1",
      "voice": "marin",
      "persona": "guide",
      "locale": "th-TH",
      "profile": "team-openai"
    },
    "interpreter": {
      "provider": "gemini_live",
      "model": "gemini-4-live-translate",
      "voice": "Kore",
      "target_language": "th",
      "echo_target_language": true,
      "profile": "team-google"
    }
  }
}"#,
    );
    fixture.write(
        "repo/ycoding.json",
        r#"{
  "voice": {
    "assistant": {
      "model": "gpt-live-1.1",
      "voice": "meridian"
    }
  }
}"#,
    );
    let config = fixture.config();
    assert!(config.diagnostics.is_empty(), "{:?}", config.diagnostics);
    let settings = config.voice();
    assert_eq!(settings.assistant.provider, VoiceRouteProvider::OpenAiLive);
    assert_eq!(settings.assistant.model, "gpt-live-1.1");
    assert_eq!(settings.assistant.voice, "meridian");
    assert_eq!(settings.assistant.persona, VoicePersona::Guide);
    assert_eq!(settings.assistant.locale, "th-TH");
    assert_eq!(settings.assistant.profile.as_deref(), Some("team-openai"));

    assert_eq!(
        settings.interpreter.provider,
        VoiceRouteProvider::GeminiLive
    );
    assert_eq!(settings.interpreter.model, "gemini-4-live-translate");
    assert_eq!(settings.interpreter.voice.as_deref(), Some("Kore"));
    assert_eq!(settings.interpreter.target_language, "th");
    assert!(settings.interpreter.echo_target_language);
    assert_eq!(settings.interpreter.profile.as_deref(), Some("team-google"));
}

#[test]
fn changing_provider_without_model_uses_provider_default_and_invalid_units_recover() {
    let fixture = Fixture::new();
    fixture.write(
        GLOBAL,
        r#"{
  "voice": {
    "assistant": {
      "provider": "openai_realtime",
      "persona": "invalid-persona"
    },
    "interpreter": {
      "provider": "openai_live",
      "echo_target_language": "nope"
    }
  }
}"#,
    );
    let config = fixture.config();
    assert!(!config.diagnostics.is_empty());
    let settings = config.voice();
    assert_eq!(
        settings.assistant.provider,
        VoiceRouteProvider::OpenAiRealtime
    );
    assert_eq!(settings.assistant.model, "gpt-realtime-2.1");
    assert_eq!(settings.assistant.voice, "marin");
    assert_eq!(settings.assistant.persona, VoicePersona::Direct);

    assert_eq!(
        settings.interpreter.provider,
        VoiceRouteProvider::OpenAiLive
    );
    assert_eq!(settings.interpreter.model, "gpt-live-1.1");
    assert_eq!(settings.interpreter.voice.as_deref(), Some("vesper"));
    assert!(!settings.interpreter.echo_target_language);
}

#[test]
fn write_voice_preserves_comments_and_unrelated_keys() {
    let fixture = Fixture::new();
    fixture.write(
        GLOBAL,
        "// keep this comment\n{\n  \"username\": \"tester\"\n}\n",
    );
    let updated = VoiceSettings {
        assistant: VoiceAssistantSettings {
            provider: VoiceRouteProvider::OpenAiLive,
            model: "gpt-live-1".into(),
            voice: "stone".into(),
            persona: VoicePersona::Coach,
            locale: "en-US".into(),
            profile: Some("prod".into()),
        },
        interpreter: VoiceInterpreterSettings {
            provider: VoiceRouteProvider::GeminiLive,
            model: "gemini-4-live-translate".into(),
            voice: Some("Charon".into()),
            target_language: "ja".into(),
            echo_target_language: true,
            profile: None,
        },
    };
    fixture
        .writable()
        .write_voice(Scope::Global, &updated)
        .unwrap();
    let raw = fixture.read(GLOBAL);
    assert!(raw.contains("// keep this comment"));
    assert!(raw.contains("\"username\": \"tester\""));
    assert_eq!(fixture.config().voice(), updated);
}
