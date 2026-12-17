use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_core::{
    platform::interaction::planner::{
        Mode, PointerSpeed, Settings, Speech, SpeechInput, SpeechOutput, TargetBehavior, Visual,
    },
    resources::config::{
        Configuration, LoadOptions, Mutation, MutationPolicy, Roots, Scope, WriteError,
    },
    tools::policy::helper::ModelSelection,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "ycoding-config-live-control-{}-{}",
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
fn defaults_keep_visual_sharing_off_and_inherit_the_session_model() {
    let settings = Fixture::new().config().live_control();
    assert_eq!(settings, Settings::default());
    assert_eq!(settings.planner, ModelSelection::Session);
    assert_eq!(settings.visual, Visual::Off);
    assert!(!settings.local_only);
    assert_eq!(settings.speech.output, SpeechOutput::System);
    assert_eq!(settings.mode, Mode::Attended);
    assert!(settings.keep_typing_focus);
    assert!(!settings.login_agent);
}

#[test]
fn live_control_is_read_from_the_global_file_and_a_project_cannot_widen_sharing() {
    let fixture = Fixture::new();
    fixture.write(
        GLOBAL,
        r#"{"live_control":{"planner":"llama/qwen3-8b","local_only":true,"visual":"local","speech":{"input":"local","output":"silent","language":"en-US","stop_phrases":["stop control"]},"pointer_speed":"fast","target":"suggest_last","mode":"background","shortcut":"cmd+shift+l","keep_typing_focus":false,"login_agent":true,"instructions":"Use keyboard first."}}"#,
    );
    fixture.write(
        "repo/ycoding.json",
        r#"{"live_control":{"visual":"planner","local_only":false,"planner":"cloud/big"}}"#,
    );
    let settings = fixture.config().live_control();
    let ModelSelection::Model(planner) = &settings.planner else {
        panic!("the configured planner is kept")
    };
    assert_eq!(planner.provider_id.0.as_str(), Some("llama"));
    assert_eq!(planner.id.as_str(), Some("qwen3-8b"));
    assert!(settings.local_only);
    assert_eq!(settings.visual, Visual::Local);
    assert_eq!(
        settings.speech,
        Speech {
            input: SpeechInput::Local,
            output: SpeechOutput::Silent,
            language: Some("en-US".into()),
            voice: None,
            stop_phrases: vec!["stop control".into()],
            local_model: None,
        }
    );
    assert_eq!(settings.pointer_speed, PointerSpeed::Fast);
    assert_eq!(settings.target, TargetBehavior::SuggestLast);
    assert_eq!(settings.mode, Mode::Background);
    assert_eq!(settings.shortcut.as_deref(), Some("cmd+shift+l"));
    assert!(!settings.keep_typing_focus);
    assert!(settings.login_agent);
    assert_eq!(
        settings.instructions.as_deref(),
        Some("Use keyboard first.")
    );
}

#[test]
fn an_unreadable_global_file_falls_back_to_defaults() {
    let fixture = Fixture::new();
    fixture.write(GLOBAL, r#"{"live_control":{"visual":"planner""#);
    assert_eq!(fixture.config().live_control(), Settings::default());
}

#[test]
fn writing_and_resetting_preserve_unrelated_settings_and_comments() {
    let fixture = Fixture::new();
    fixture.write(
        GLOBAL,
        "{\n  // keep me\n  \"model\": \"llama/qwen3-8b\"\n}\n",
    );
    let wanted = Settings {
        visual: Visual::Planner,
        pointer_speed: PointerSpeed::Slow,
        speech: Speech {
            output: SpeechOutput::Silent,
            ..Speech::default()
        },
        instructions: Some("Narrate briefly.".into()),
        ..Settings::default()
    };
    assert_eq!(
        fixture.config().write_live_control(&wanted),
        Err(WriteError::ScopeNotAllowed)
    );
    fixture.writable().write_live_control(&wanted).unwrap();
    assert_eq!(fixture.config().live_control(), wanted);
    let written = fixture.read(GLOBAL);
    assert!(written.contains("// keep me"));
    assert!(written.contains("\"model\": \"llama/qwen3-8b\""));

    fixture.writable().reset_live_control().unwrap();
    assert_eq!(fixture.config().live_control(), Settings::default());
    let reset = fixture.read(GLOBAL);
    assert!(reset.contains("// keep me"));
    assert!(reset.contains("\"model\": \"llama/qwen3-8b\""));
}
