use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc, Barrier,
        atomic::{AtomicU64, Ordering},
    },
};
use ycoding_core::resources::config::{
    AgentSettings, AgentSettingsChange, AgentSettingsRefusal, Configuration, LoadOptions, Mutation,
    MutationPolicy, Roots, Scope,
};
use ycoding_core::ycoding_schema::{JsonValue, parse_json};

static NEXT: AtomicU64 = AtomicU64::new(0);

const GLOBAL: &str = r#"{
  // the comment stays
  "default_agent": "god",
  "permissions": [{ "action": "shell", "resource": "*", "effect": "deny" }],
  "capabilities": { "skills": { "deny": ["secret-skill"] }, "home_roots": false },
  "memory": { "path": "notes" }
}
"#;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "ycoding-agent-settings-core-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("project")).unwrap();
        let root = fs::canonicalize(root).unwrap();
        Roots::development(&root).unwrap().initialize().unwrap();
        Self(root)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join("config/ycoding").join(name)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.file(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.file(name)).unwrap()
    }

    fn config(&self) -> Configuration {
        Configuration::load(LoadOptions {
            directory: self.0.join("project"),
            roots: Roots::development(&self.0).unwrap(),
            project: false,
            file: None,
            content: None,
            env: Default::default(),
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

fn parsed(text: &str) -> JsonValue {
    ycoding_jsonc::parse(text).unwrap()
}

fn memory(value: bool) -> AgentSettingsChange {
    AgentSettingsChange {
        memory: Some(value),
        ..Default::default()
    }
}

fn skills(value: bool) -> AgentSettingsChange {
    AgentSettingsChange {
        skills: Some(value),
        ..Default::default()
    }
}

#[test]
fn unset_settings_read_as_the_runtime_defaults() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.config().agent_settings().unwrap(),
        AgentSettings {
            default_agent: "god".into(),
            skills: true,
            memory: true,
        }
    );
}

#[test]
fn a_set_changes_its_own_keys_and_no_other() {
    let fixture = Fixture::new();
    fixture.write("ycoding.json", GLOBAL);
    let written = fixture
        .config()
        .write_agent_settings(AgentSettingsChange {
            default_agent: Some("review".into()),
            skills: Some(false),
            memory: Some(false),
        })
        .unwrap()
        .unwrap();
    assert_eq!(
        written,
        AgentSettings {
            default_agent: "review".into(),
            skills: false,
            memory: false,
        }
    );
    let text = fixture.read("ycoding.json");
    assert!(text.contains("// the comment stays"));
    assert_eq!(
        parsed(&text),
        parse_json(
            r#"{"default_agent":"review","permissions":[{"action":"shell","resource":"*","effect":"deny"}],"capabilities":{"skills":{"deny":["secret-skill"],"enabled":false},"home_roots":false},"memory":{"path":"notes","enabled":false}}"#
        )
        .unwrap()
    );
}

#[test]
fn two_fields_set_at_the_same_time_both_survive() {
    let fixture = Fixture::new();
    let config = Arc::new(fixture.config());
    for _ in 0..25 {
        fixture.write("ycoding.json", GLOBAL);
        let start = Arc::new(Barrier::new(2));
        let writers = [skills(false), memory(false)].map(|change| {
            let (config, start) = (config.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                config.write_agent_settings(change).unwrap().unwrap();
            })
        });
        for writer in writers {
            writer.join().unwrap();
        }
        let settings = config.agent_settings().unwrap();
        assert!(!settings.skills && !settings.memory, "{settings:?}");
    }
}

#[test]
fn an_empty_or_shadowed_change_is_refused_and_writes_nothing() {
    let fixture = Fixture::new();
    fixture.write("ycoding.json", GLOBAL);
    fixture.write("ycoding.jsonc", r#"{"memory":{"enabled":true}}"#);
    assert_eq!(
        fixture
            .config()
            .write_agent_settings(AgentSettingsChange::default())
            .unwrap(),
        Err(AgentSettingsRefusal::Empty)
    );
    assert_eq!(
        fixture
            .config()
            .write_agent_settings(memory(false))
            .unwrap(),
        Err(AgentSettingsRefusal::Overridden)
    );
    assert_eq!(fixture.read("ycoding.json"), GLOBAL);
    assert!(
        !fixture
            .config()
            .write_agent_settings(skills(false))
            .unwrap()
            .unwrap()
            .skills
    );
}

#[test]
fn a_global_file_that_cannot_be_read_is_an_error_not_a_default() {
    let fixture = Fixture::new();
    let config = fixture.config();
    fixture.write("ycoding.json", "{ \"memory\": ");
    assert!(config.agent_settings().is_err());
    assert!(config.write_agent_settings(memory(false)).is_err());
    assert_eq!(fixture.read("ycoding.json"), "{ \"memory\": ");
}
