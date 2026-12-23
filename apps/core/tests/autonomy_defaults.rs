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
    Configuration, LoadOptions, Mutation, MutationPolicy, Roots, Scope,
};
use ycoding_core::session::autonomy::{
    DecisionMode, Defaults, DefaultsChange, ExecutionMode, Refusal,
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "ycoding-autonomy-defaults-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("repo")).unwrap();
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

    fn config(&self, project: Option<&str>) -> Configuration {
        let path = |name: &str| self.0.join(name).to_str().unwrap().to_owned();
        if let Some(text) = project {
            self.write("repo/ycoding.json", text);
        }
        Configuration::load(LoadOptions {
            directory: self.0.join("repo"),
            roots: Roots::runtime(
                &self.0.join("home"),
                &self.0.join("temp"),
                &BTreeMap::from([
                    ("XDG_CONFIG_HOME".into(), path("global")),
                    ("XDG_DATA_HOME".into(), path("data")),
                    ("XDG_CACHE_HOME".into(), path("cache")),
                    ("XDG_STATE_HOME".into(), path("state")),
                ]),
            )
            .unwrap(),
            project: true,
            file: None,
            content: None,
            env: BTreeMap::new(),
        })
        .unwrap()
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

const GLOBAL: &str = "global/ycoding/ycoding.json";

fn change(
    permissions: Option<DecisionMode>,
    guardrails: Option<DecisionMode>,
    answers: Option<DecisionMode>,
) -> DefaultsChange {
    DefaultsChange {
        permissions,
        guardrails,
        answers,
        execution: None,
    }
}

#[test]
fn unset_defaults_are_manual_and_project_files_never_set_them() {
    let fixture = Fixture::new();
    let defaults = fixture
        .config(Some(r#"{"autonomy":{"defaults":{"permissions":"auto"}}}"#))
        .autonomy_defaults()
        .unwrap();
    assert_eq!(defaults, Defaults::default());
    assert_eq!(defaults.initial_decisions(), None);
}

#[test]
fn a_retired_yolo_default_fails_validation_and_starts_every_category_manual() {
    for text in [
        r#"{"autonomy":{"defaults":{"permissions":"yolo","guardrails":"auto"}}}"#,
        r#"{"autonomy":{"defaults":{"guardrails":"auto","yolo_accepted_at":{"answers":1790000000000}}}}"#,
    ] {
        let fixture = Fixture::new();
        fixture.write(GLOBAL, text);
        assert_eq!(
            fixture.config(None).autonomy_defaults().unwrap(),
            Defaults::default(),
            "{text}"
        );
    }
}

#[test]
fn saving_without_a_category_is_refused_and_writes_nothing() {
    let fixture = Fixture::new();
    let original = r#"{"plugins":[]}"#;
    fixture.write(GLOBAL, original);
    let empty = fixture
        .config(None)
        .write_autonomy_defaults(change(None, None, None))
        .unwrap();
    assert_eq!(empty, Err(Refusal::NoCategory));
    assert_eq!(fixture.read(GLOBAL), original);
}

#[test]
fn saving_auto_writes_the_default_directly_and_keeps_comments() {
    let fixture = Fixture::new();
    fixture.write(GLOBAL, "{\n  // keep me\n  \"plugins\": []\n}\n");
    let saved = fixture
        .config(None)
        .write_autonomy_defaults(change(
            Some(DecisionMode::Auto),
            Some(DecisionMode::Auto),
            None,
        ))
        .unwrap()
        .unwrap();
    assert_eq!(saved.permissions, DecisionMode::Auto);
    assert_eq!(saved.guardrails, DecisionMode::Auto);
    assert_eq!(saved.answers, DecisionMode::Manual);
    let text = fixture.read(GLOBAL);
    assert!(text.contains("// keep me"), "{text}");
    assert!(!text.contains("yolo"), "{text}");
    assert_eq!(fixture.config(None).autonomy_defaults().unwrap(), saved);
}

#[test]
fn saving_replaces_a_retired_yolo_default_and_its_acceptance_record() {
    let fixture = Fixture::new();
    fixture.write(
        GLOBAL,
        r#"{"autonomy":{"defaults":{"answers":"yolo","yolo_accepted_at":{"answers":10}}}}"#,
    );
    let config = fixture.config(None);
    let saved = config
        .write_autonomy_defaults(change(None, None, Some(DecisionMode::Auto)))
        .unwrap()
        .unwrap();
    assert_eq!(saved.answers, DecisionMode::Auto);
    assert!(!fixture.read(GLOBAL).contains("yolo"));
    let reset = config
        .write_autonomy_defaults(change(None, None, Some(DecisionMode::Manual)))
        .unwrap()
        .unwrap();
    assert_eq!(reset, Defaults::default());
}

#[test]
fn only_nonmanual_defaults_produce_initial_decisions() {
    let defaults = Defaults::default()
        .apply(change(Some(DecisionMode::Auto), None, None))
        .unwrap();
    assert!(defaults.initial_decisions().is_some());
    assert!(Defaults::default().initial_decisions().is_none());
}

#[test]
fn approve_for_me_defaults_round_trip_and_produce_initial_decisions() {
    let fixture = Fixture::new();
    let config = fixture.config(None);
    let saved = config
        .write_autonomy_defaults(change(
            Some(DecisionMode::ApproveForMe),
            Some(DecisionMode::ApproveForMe),
            Some(DecisionMode::ApproveForMe),
        ))
        .unwrap()
        .unwrap();
    assert_eq!(saved.permissions, DecisionMode::ApproveForMe);
    assert_eq!(saved.guardrails, DecisionMode::ApproveForMe);
    assert_eq!(saved.answers, DecisionMode::ApproveForMe);
    assert_eq!(fixture.config(None).autonomy_defaults().unwrap(), saved);
    let text = fixture.read(GLOBAL);
    assert!(text.contains("\"approve_for_me\""), "{text}");
    assert!(saved.initial_decisions().is_some());
}

#[test]
fn a_full_access_default_is_saved_read_back_and_removed_when_sandboxed_again() {
    let fixture = Fixture::new();
    let config = fixture.config(None);
    let execution = |mode| DefaultsChange {
        execution: Some(mode),
        ..DefaultsChange::default()
    };
    let saved = config
        .write_autonomy_defaults(execution(ExecutionMode::FullAccess))
        .unwrap()
        .unwrap();
    assert_eq!(saved.execution, ExecutionMode::FullAccess);
    assert_eq!(fixture.config(None).autonomy_defaults().unwrap(), saved);
    assert!(fixture.read(GLOBAL).contains("\"full_access\""));
    let reset = config
        .write_autonomy_defaults(execution(ExecutionMode::Sandboxed))
        .unwrap()
        .unwrap();
    assert_eq!(reset, Defaults::default());
    assert!(!fixture.read(GLOBAL).contains("execution"));
}
