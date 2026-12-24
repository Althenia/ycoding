mod policy_fixture;

use policy_fixture::Fixture;
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, sync::Arc};
use ycoding_core::{
    process::guardrails::{CustomLayer, Guardrails, Input, Settings},
    resources::{
        agent,
        config::{Configuration, LoadOptions, Roots},
    },
    tools::policy::{Effect, permissions::Permissions},
};
use ycoding_schema::{permission, session_id::SessionId, session_scope::Scope};

const RULES: &str = r#""permissions":[{"action":"read","resource":"secret/*","effect":"deny"},{"action":"shell","resource":"*","effect":"deny"}]"#;

const ACTIONS: [(&str, &str); 7] = [
    ("read", "secret/key"),
    ("read", "notes.md"),
    ("grep", "password"),
    ("shell", "rm notes.md"),
    ("edit", "notes.md"),
    ("webfetch", "https://example.test"),
    ("subagent", "explore"),
];

const SESSION_ONLY: [&str; 4] = ["todowrite", "question", "goal", "task_complete"];

#[derive(Clone, Copy, Debug)]
enum Fault {
    Invalid,
    Unreadable,
    MissingReference,
    DanglingLink,
}

struct Home {
    path: PathBuf,
    roots: Roots,
}

impl Home {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "ycoding-left-out-{name}-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        fs::create_dir_all(path.join("project")).unwrap();
        let path = path.canonicalize().unwrap();
        let roots = Roots::development(&path).unwrap();
        fs::create_dir_all(&roots.config).unwrap();
        roots.seed_user_prompts().unwrap();
        Self { path, roots }
    }

    fn settings(&self) -> PathBuf {
        self.path.join("project/ycoding.json")
    }

    fn healthy(&self, rules: &str) {
        let _ = fs::remove_file(self.settings());
        fs::write(self.settings(), format!("{{{rules}}}")).unwrap();
    }

    fn broken(&self, fault: Fault) {
        self.healthy(RULES);
        let settings = self.settings();
        match fault {
            Fault::Invalid => fs::write(&settings, format!("{{{RULES},")).unwrap(),
            Fault::Unreadable => {
                fs::set_permissions(&settings, fs::Permissions::from_mode(0o000)).unwrap()
            }
            Fault::MissingReference => fs::write(
                &settings,
                format!(r#"{{{RULES},"username":"{{file:./gone.txt}}"}}"#),
            )
            .unwrap(),
            Fault::DanglingLink => {
                fs::remove_file(&settings).unwrap();
                std::os::unix::fs::symlink(self.path.join("gone.json"), &settings).unwrap()
            }
        }
    }

    fn load(&self) -> Configuration {
        Configuration::load(LoadOptions {
            directory: self.path.join("project"),
            roots: self.roots.clone(),
            project: true,
            file: None,
            content: None,
            env: Default::default(),
        })
        .expect("a settings file that cannot be used does not stop the start")
    }

    fn rules(&self) -> permission::Ruleset {
        let config = self.load();
        agent::Service::from_entries(
            &config.entries,
            &self.roots.home,
            agent::builtin::catalog(&self.roots, Scope::Bound).unwrap(),
            &mut Vec::new(),
        )
        .unwrap()
        .resolve(None)
        .unwrap()
        .permissions
        .clone()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn request(
    number: usize,
    session: &SessionId,
    action: &str,
    resource: &str,
) -> permission::Request {
    permission::Request {
        id: permission::Id::new(format!("per_{number}")).unwrap(),
        session_id: session.clone(),
        action: action.into(),
        resources: vec![resource.into()],
        save: Some(vec![resource.into()]),
        metadata: None,
        source: None,
        escalation: None,
        coordination_escalation: None,
        root_session_id: None,
        created: None,
    }
}

fn ask(
    permissions: &Permissions,
    number: usize,
    session: &SessionId,
    action: &str,
    resource: &str,
) -> Effect {
    permissions
        .ask(request(number, session, action, resource), None)
        .unwrap()
        .effect
}

#[test]
fn a_left_out_settings_file_is_named_and_the_start_goes_on() {
    for fault in [
        Fault::Invalid,
        Fault::Unreadable,
        Fault::MissingReference,
        Fault::DanglingLink,
    ] {
        let home = Home::new("named");
        home.broken(fault);
        let config = home.load();
        let named = config
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.path == home.settings().to_str().unwrap().into())
            .unwrap_or_else(|| panic!("{fault:?} names no file"));
        assert_eq!(named.reason.0.as_str(), Some("invalid-json"), "{fault:?}");
        assert!(
            named
                .message
                .to_utf8()
                .unwrap()
                .contains("every tool asks first"),
            "{fault:?} does not say why everything asks"
        );
    }
}

#[test]
fn nothing_but_the_sessions_own_tools_runs_unasked_while_rules_are_unknown() {
    for fault in [
        Fault::Invalid,
        Fault::Unreadable,
        Fault::MissingReference,
        Fault::DanglingLink,
    ] {
        let home = Home::new("asks");
        home.broken(fault);
        let fixture = Fixture::default();
        *fixture.rules.lock().unwrap() = home.rules();
        let root = fixture.session_with("ses_root", None, ["auto"; 3], true, None);
        let child = fixture.session_with("ses_child", Some("ses_root"), ["auto"; 3], false, None);
        let permissions = fixture.permissions();
        let mut number = 0;
        for session in [&root, &child] {
            for (action, resource) in ACTIONS {
                number += 1;
                let effect = ask(&permissions, number, session, action, resource);
                assert!(
                    effect != Effect::Allow,
                    "{fault:?}: {action} {resource} ran without a typed answer"
                );
            }
        }
        for action in SESSION_ONLY {
            number += 1;
            assert_eq!(
                ask(&permissions, number, &root, action, "*"),
                Effect::Allow,
                "{fault:?}: {action}"
            );
        }
    }
}

#[test]
fn a_typed_approval_counts_for_that_session_and_older_approvals_do_not() {
    let home = Home::new("typed");
    home.healthy(r#""permissions":[{"action":"shell","resource":"*","effect":"ask"}]"#);
    let fixture = Fixture::default();
    *fixture.rules.lock().unwrap() = home.rules();
    let first = fixture.session_with("ses_first", None, ["manual"; 3], false, None);
    let other = fixture.session_with("ses_other", None, ["manual"; 3], false, None);
    let permissions = fixture.permissions();
    let always = || permission::Reply("always".into());
    assert_eq!(ask(&permissions, 1, &first, "shell", "make"), Effect::Ask);
    permissions
        .reply(&permission::Id::new("per_1").unwrap(), always(), None)
        .unwrap();
    assert_eq!(ask(&permissions, 2, &first, "shell", "make"), Effect::Allow);

    home.broken(Fault::Invalid);
    *fixture.rules.lock().unwrap() = home.rules();
    assert_eq!(ask(&permissions, 3, &first, "shell", "make"), Effect::Ask);
    permissions
        .reply(&permission::Id::new("per_3").unwrap(), always(), None)
        .unwrap();
    assert_eq!(ask(&permissions, 4, &first, "shell", "make"), Effect::Allow);
    assert_eq!(ask(&permissions, 5, &other, "shell", "make"), Effect::Ask);
}

#[test]
fn the_fixed_file_ends_the_asking_without_a_restart() {
    let home = Home::new("fixed");
    home.broken(Fault::Invalid);
    let fixture = Fixture::default();
    *fixture.rules.lock().unwrap() = home.rules();
    let root = fixture.session_with("ses_root", None, ["auto"; 3], false, None);
    let permissions = fixture.permissions();
    assert_eq!(ask(&permissions, 1, &root, "edit", "notes.md"), Effect::Ask);

    home.healthy(RULES);
    *fixture.rules.lock().unwrap() = home.rules();
    assert_eq!(
        ask(&permissions, 2, &root, "edit", "notes.md"),
        Effect::Allow
    );
    assert_eq!(
        ask(&permissions, 3, &root, "read", "secret/key"),
        Effect::Deny
    );
}

#[test]
fn a_broken_agent_file_asks_like_a_broken_settings_file() {
    let home = Home::new("agent");
    let agents = home.path.join("project/.ycoding/agents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(agents.join("build.md"), "---\npermissions: [\n---\nbody\n").unwrap();
    let fixture = Fixture::default();
    *fixture.rules.lock().unwrap() = home.rules();
    let root = fixture.session_with("ses_root", None, ["auto"; 3], false, None);
    let permissions = fixture.permissions();
    assert_eq!(
        ask(&permissions, 1, &root, "shell", "rm notes.md"),
        Effect::Ask
    );
}

#[test]
fn unreadable_guardrail_rules_are_never_approved_automatically() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 2, false, None);
    let service = Guardrails::new(
        fixture.authority(),
        Settings {
            workdir: "/workspace/project".into(),
            custom: Arc::new(|| {
                vec![CustomLayer {
                    rules: Vec::new(),
                    invalid_files: vec!["guardrails/broken.md".into()],
                }]
            }),
            enabled: true,
            limits: Default::default(),
        },
        fixture.publisher(),
    );
    let admission = service
        .assert(Input {
            session_id: root,
            action: "shell".into(),
            resources: vec!["ls".into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    assert!(admission.wait.is_some(), "ran without a typed answer");
}
