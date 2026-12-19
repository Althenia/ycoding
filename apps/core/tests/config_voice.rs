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
    Configuration, LoadOptions, MeetingRouteSettings, MeetingSettings, Mutation, MutationPolicy,
    Roots, Scope, VoiceCloudProvider, VoiceRouteSettings, VoiceSettings,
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
fn defaults_disable_voice_and_meeting_and_set_provider_defaults() {
    let config = Fixture::new().config();
    let voice = config.voice();
    assert_eq!(voice, VoiceSettings::default());
    assert!(!voice.enable);
    assert!(!voice.is_configured());
    assert!(!voice.is_ready());
    assert_eq!(voice.provider, VoiceCloudProvider::OpenAi);
    assert_eq!(voice.openai.model, "gpt-live-1.1");
    assert_eq!(voice.openai.voice, "vesper");
    assert_eq!(voice.openai.persona, VoicePersona::Direct);
    assert_eq!(voice.openai.locale, "en-US");
    assert_eq!(voice.openai.profile, None);
    assert_eq!(voice.google.model, "gemini-4-live");
    assert_eq!(voice.google.voice, "Kore");
    assert_eq!(voice.google.persona, VoicePersona::Direct);
    assert_eq!(voice.google.locale, "en-US");
    assert_eq!(voice.google.profile, None);
    assert_eq!(
        voice.setup_issue().as_deref(),
        Some(
            "Voice is off. Set voice.enable to true and voice.openai.profile to an API-key profile in ycoding.json."
        )
    );

    let meeting = config.meeting();
    assert_eq!(meeting, MeetingSettings::default());
    assert!(!meeting.enable);
    assert!(!meeting.is_configured());
    assert!(!meeting.is_ready());
    assert_eq!(meeting.provider, VoiceCloudProvider::Google);
    assert_eq!(meeting.google.model, "gemini-4-live-translate");
    assert_eq!(meeting.google.voice, "Charon");
    assert_eq!(meeting.google.target_language, "en");
    assert!(!meeting.google.echo_target_language);
    assert_eq!(meeting.google.profile, None);
    assert_eq!(meeting.openai.model, "gpt-live-1.1");
    assert_eq!(meeting.openai.voice, "vesper");
    assert_eq!(meeting.openai.target_language, "en");
    assert_eq!(meeting.openai.profile, None);
    assert_eq!(
        meeting.setup_issue().as_deref(),
        Some(
            "Meeting capture is off. Set meeting.enable to true and meeting.google.profile to an API-key profile in ycoding.json."
        )
    );
}

#[test]
fn voice_and_meeting_merge_global_and_project_layers_and_report_setup_issues() {
    let fixture = Fixture::new();
    fixture.write(
        GLOBAL,
        r#"{
  "voice": {
    "enable": true,
    "provider": "openai",
    "openai": {
      "profile": "team-openai",
      "model": "gpt-realtime-2.1",
      "voice": "marin",
      "persona": "guide",
      "locale": "th-TH"
    },
    "google": {
      "model": "gemini-4-live",
      "voice": "Puck"
    }
  },
  "meeting": {
    "enable": true,
    "provider": "google",
    "google": {
      "profile": "team-google",
      "target_language": "th",
      "echo_target_language": true
    }
  }
}"#,
    );
    fixture.write(
        "repo/ycoding.json",
        r#"{
  "voice": {
    "provider": "google",
    "openai": {
      "voice": "cedar"
    }
  },
  "meeting": {
    "provider": "openai"
  }
}"#,
    );
    let config = fixture.config();
    assert!(config.diagnostics.is_empty(), "{:?}", config.diagnostics);

    let voice = config.voice();
    assert!(voice.enable);
    assert_eq!(voice.provider, VoiceCloudProvider::Google);
    assert!(!voice.is_configured());
    assert!(!voice.is_ready());
    assert_eq!(
        voice.setup_issue().as_deref(),
        Some(
            "voice.google.profile is not set. Add a Google API-key profile in Integrations, then set voice.google.profile in ycoding.json."
        )
    );
    assert_eq!(voice.openai.profile.as_deref(), Some("team-openai"));
    assert_eq!(voice.openai.model, "gpt-realtime-2.1");
    assert_eq!(voice.openai.voice, "cedar");
    assert_eq!(voice.openai.persona, VoicePersona::Guide);
    assert_eq!(voice.openai.locale, "th-TH");
    assert_eq!(voice.google.voice, "Puck");

    let meeting = config.meeting();
    assert!(meeting.enable);
    assert_eq!(meeting.provider, VoiceCloudProvider::OpenAi);
    assert!(!meeting.is_configured());
    assert!(!meeting.is_ready());
    assert_eq!(
        meeting.setup_issue().as_deref(),
        Some(
            "meeting.openai.profile is not set. Add an OpenAI API-key profile in Integrations, then set meeting.openai.profile in ycoding.json."
        )
    );
    assert_eq!(meeting.google.profile.as_deref(), Some("team-google"));
    assert_eq!(meeting.google.target_language, "th");
    assert!(meeting.google.echo_target_language);
}

#[test]
fn legacy_draft_voice_keys_are_dropped_without_breaking_boot_and_invalid_units_recover() {
    let fixture = Fixture::new();
    fixture.write(
        GLOBAL,
        r#"{
  "voice": {
    "enabled": true,
    "assistant": { "provider": "openai_live", "profile": "old" },
    "interpreter": { "provider": "gemini_live" },
    "meeting": { "profile": "old", "persona": "coach" },
    "enable": true,
    "provider": "google",
    "google": {
      "profile": "work-google",
      "persona": "invalid-persona"
    }
  },
  "meeting": {
    "enable": true,
    "provider": "google",
    "google": {
      "profile": "work-google",
      "echo_target_language": "nope"
    }
  }
}"#,
    );
    let config = fixture.config();
    assert!(!config.diagnostics.is_empty());
    assert!(
        config
            .diagnostics
            .iter()
            .all(|d| d.fail_closed != Some(true))
    );
    ycoding_core::extension::Configuration::reject_obsolete(&config).unwrap();

    let voice = config.voice();
    assert!(voice.enable);
    assert_eq!(voice.provider, VoiceCloudProvider::Google);
    assert_eq!(voice.google.profile.as_deref(), Some("work-google"));
    assert_eq!(voice.google.persona, VoicePersona::Direct);
    assert_eq!(voice.setup_issue(), None);

    let meeting = config.meeting();
    assert!(meeting.enable);
    assert_eq!(meeting.provider, VoiceCloudProvider::Google);
    assert_eq!(meeting.google.profile.as_deref(), Some("work-google"));
    assert!(!meeting.google.echo_target_language);
    assert_eq!(meeting.setup_issue(), None);
}

#[test]
fn write_voice_and_meeting_preserve_comments_and_unrelated_keys() {
    let fixture = Fixture::new();
    fixture.write(
        GLOBAL,
        "// keep this comment\n{\n  \"username\": \"tester\"\n}\n",
    );
    let updated_voice = VoiceSettings {
        enable: true,
        provider: VoiceCloudProvider::OpenAi,
        openai: VoiceRouteSettings {
            profile: Some("prod".into()),
            model: "gpt-live-1".into(),
            voice: "stone".into(),
            persona: VoicePersona::Coach,
            locale: "en-US".into(),
        },
        google: VoiceRouteSettings::google_default(),
    };
    let updated_meeting = MeetingSettings {
        enable: true,
        provider: VoiceCloudProvider::Google,
        google: MeetingRouteSettings {
            profile: Some("meet-google".into()),
            model: "gemini-4-live-translate".into(),
            voice: "Charon".into(),
            target_language: "ja".into(),
            echo_target_language: true,
        },
        openai: MeetingRouteSettings::openai_default(),
    };
    let writable = fixture.writable();
    writable.write_voice(Scope::Global, &updated_voice).unwrap();
    writable
        .write_meeting(Scope::Global, &updated_meeting)
        .unwrap();
    let raw = fixture.read(GLOBAL);
    assert!(raw.contains("// keep this comment"));
    assert!(raw.contains("\"username\": \"tester\""));
    let reloaded = fixture.config();
    assert_eq!(reloaded.voice(), updated_voice);
    assert_eq!(reloaded.meeting(), updated_meeting);
}
