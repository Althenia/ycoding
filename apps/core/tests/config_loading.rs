use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use ycoding_core::resources::catalog::{Catalog, models_dev};
use ycoding_core::resources::config::capabilities::{ConfigCapabilities, WebsearchProvider};
use ycoding_core::resources::config::{
    Configuration, Entry, LoadOptions, MissingFile, ParseSource, Roots, substitute,
};
use ycoding_schema::{JsonValue, parse_json};

static NEXT: AtomicU64 = AtomicU64::new(0);

#[test]
fn runtime_discovery_excludes_global_container_and_deduplicates_home_integrations() {
    let fixture = Fixture::new();
    let home = fixture.0.join("home");
    let project = home.join("workspace/project");
    let worktree = home.join(".ycoding/data/worktrees/repo/branch");
    for path in [
        project.join(".ycoding"),
        worktree.join(".ycoding"),
        home.join(".claude"),
        home.join(".agents"),
    ] {
        fs::create_dir_all(path).unwrap();
    }
    for channel in ["stable", "beta"] {
        for custom_config in [false, true] {
            let mut env = BTreeMap::new();
            if custom_config {
                env.insert(
                    "XDG_CONFIG_HOME".into(),
                    fixture.0.join("custom-config").to_str().unwrap().into(),
                );
            }
            let mut roots = Roots::runtime(&home, &fixture.0, &env).unwrap();
            roots.apply_channel(channel, &env);
            assert!(roots.is_global_root(&home.join(".ycoding")).unwrap());
            for directory in [&project, &worktree] {
                let configuration = Configuration::load(LoadOptions {
                    directory: directory.clone(),
                    roots: roots.clone(),
                    project: true,
                    file: None,
                    content: None,
                    env: BTreeMap::new(),
                })
                .unwrap();
                assert!(
                    configuration
                        .entries
                        .contains(&Entry::Directory(directory.join(".ycoding")))
                );
                assert!(
                    !configuration
                        .entries
                        .contains(&Entry::Directory(home.join(".ycoding")))
                );
                for entry in [
                    Entry::ClaudeDirectory(home.join(".claude")),
                    Entry::AgentsDirectory(home.join(".agents")),
                ] {
                    assert_eq!(
                        configuration
                            .entries
                            .iter()
                            .filter(|item| **item == entry)
                            .count(),
                        1
                    );
                }
            }
        }
    }
    let roots = Roots::development(&fixture.0).unwrap();
    assert!(!roots.is_global_root(&fixture.0.join(".ycoding")).unwrap());
    #[cfg(unix)]
    {
        let alias = fixture.0.join("home-alias");
        std::os::unix::fs::symlink(&home, &alias).unwrap();
        let roots = Roots::runtime(&home, &fixture.0, &BTreeMap::new()).unwrap();
        assert!(roots.is_global_root(&alias.join(".ycoding")).unwrap());
        assert!(!roots.contains_runtime_data(&roots.config).unwrap());
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "ycoding-config-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn write(&self, path: &str, text: &str) -> PathBuf {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn options(&self, directory: &str) -> LoadOptions {
        LoadOptions {
            directory: self.0.join(directory),
            roots: Roots::runtime(
                &self.0.join("home"),
                &self.0.join("temp"),
                &BTreeMap::from([
                    (
                        "XDG_CONFIG_HOME".into(),
                        self.0.join("global").to_str().unwrap().into(),
                    ),
                    (
                        "XDG_DATA_HOME".into(),
                        self.0.join("data").to_str().unwrap().into(),
                    ),
                    (
                        "XDG_CACHE_HOME".into(),
                        self.0.join("cache").to_str().unwrap().into(),
                    ),
                    (
                        "XDG_STATE_HOME".into(),
                        self.0.join("state").to_str().unwrap().into(),
                    ),
                ]),
            )
            .unwrap(),
            project: true,
            file: None,
            content: None,
            env: BTreeMap::new(),
        }
    }

    fn is_fixture_directory(&self, path: &Path) -> bool {
        if path.starts_with(&self.0) {
            return true;
        }
        // Runtime discovery also visits directories above the isolated fixture.
        assert!(
            path.file_name().is_some_and(|name| {
                name == ".ycoding" || name == ".claude" || name == ".agents"
            }) && path.parent().is_some_and(|parent| {
                self.0
                    .ancestors()
                    .skip(1)
                    .any(|ancestor| ancestor == parent)
            }),
            "unexpected non-ancestor discovery: {}",
            path.display()
        );
        false
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn model_context_window_uses_the_global_default_and_keeps_explicit_model_overrides() {
    let fixture = Fixture::new();
    let options = fixture.options("project");
    fs::create_dir_all(&options.directory).unwrap();
    options.roots.initialize().unwrap();
    let source = parse_json(r#"{"openai":{"id":"openai","name":"OpenAI","env":[],"npm":"@ai-sdk/openai","models":{"default":{"id":"default","name":"Default","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":1000000,"output":10000}},"manual":{"id":"manual","name":"Manual","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":1000000,"output":10000}}}}}"#).unwrap();
    let snapshots = models_dev::normalize(&source).unwrap();
    let default = Catalog::from_config(
        snapshots.clone(),
        &Configuration::load(options.clone()).unwrap(),
    )
    .unwrap();
    assert_eq!(default.providers[0].models[0].limit.context.get(), 500_000);
    fixture.write(
        "global/ycoding/ycoding.jsonc",
        r#"{"model_context_window_tokens":750000}"#,
    );
    fixture.write(
        "project/ycoding.jsonc",
        r#"{"model_context_window_tokens":900000,"providers":{"openai":{"models":{"manual":{"limit":{"context":800000}}}}}}"#,
    );
    let configured =
        Catalog::from_config(snapshots, &Configuration::load(options).unwrap()).unwrap();
    let models = &configured.providers[0].models;
    assert_eq!(models[0].limit.context.get(), 750_000);
    assert_eq!(models[1].limit.context.get(), 800_000);
}

#[test]
fn first_boot_creates_only_the_canonical_config_resources() {
    let fixture = Fixture::new();
    let options = fixture.options("project");
    fs::create_dir(&options.directory).unwrap();
    let roots = &options.roots;
    roots.initialize().unwrap();

    assert_eq!(roots.config, fixture.0.join("global/ycoding"));
    assert_eq!(roots.data, fixture.0.join("data/ycoding"));
    assert_eq!(roots.state, fixture.0.join("state/ycoding"));
    let configuration = roots.config.join("ycoding.jsonc");
    assert_eq!(fs::read_to_string(&configuration).unwrap(), "{}\n");
    for name in ["plugins", "skills"] {
        assert_eq!(fs::read_dir(roots.config.join(name)).unwrap().count(), 0);
    }
    assert!(roots.config.join("commands/learn.md").is_file());
    assert!(roots.config.join("commands/dev:analyze.md").is_file());
    fs::remove_file(roots.config.join("commands/learn.md")).unwrap();
    let guardrails = roots.config.join("guardrails");
    let rules = ycoding_core::process::guardrails::DEFAULT_RULES;
    assert_eq!(fs::read_dir(&guardrails).unwrap().count(), rules.len());
    for (name, content) in rules {
        assert_eq!(fs::read(guardrails.join(name)).unwrap(), content.as_bytes());
    }
    let prompts = roots.config.join("prompts");
    for name in ["project.md", "main.md", "notice.md", "child.md", "base.md"] {
        assert!(fs::metadata(prompts.join(name)).unwrap().len() > 0);
    }
    for name in ["god.md", "occam.md", "decision.md"] {
        assert!(roots.config.join("agents").join(name).is_file());
        assert!(!prompts.join(name).exists());
    }
    assert!(
        ycoding_core::resources::discovery::scan(
            &roots.config,
            ycoding_core::resources::discovery::Kind::Agent
        )
        .unwrap()
        .is_empty()
    );
    let default = Configuration::load(options.clone()).unwrap();
    assert!(default.latest("harness").is_none());
    assert!(!roots.data.join("repositories").exists());
    assert!(!roots.state.join("harness").exists());

    let existing = r#"{"harness":{"enabled":false}}"#;
    fs::write(&configuration, existing).unwrap();
    fs::write(prompts.join("project.md"), "User project prompt").unwrap();
    let main = fs::read(prompts.join("main.md")).unwrap();
    fs::remove_file(prompts.join("main.md")).unwrap();
    roots.initialize().unwrap();
    assert_eq!(fs::read_to_string(configuration).unwrap(), existing);
    assert_eq!(
        fs::read_to_string(prompts.join("project.md")).unwrap(),
        "User project prompt"
    );
    assert_eq!(fs::read(prompts.join("main.md")).unwrap(), main);
    assert!(!roots.config.join("commands/learn.md").exists());
    let agents = ycoding_core::resources::agent::builtin::catalog(
        roots,
        ycoding_schema::session_scope::Scope::Bound,
    )
    .unwrap();
    assert!(
        agents
            .iter()
            .filter_map(|agent| agent.system.as_ref())
            .any(|system| system
                .as_str()
                .is_some_and(|text| text.contains("User project prompt")))
    );
    let loaded = Configuration::load(options).unwrap();
    let settings = ycoding_core::session::harness_config::resolve(loaded.values("harness"))
        .unwrap()
        .unwrap();
    assert!(!settings.active());
}

#[test]
fn startup_adds_missing_mandatory_files_without_touching_existing_ones_or_commands() {
    let fixture = Fixture::new();
    let roots = Roots::development(&fixture.0.join("development")).unwrap();
    let prompts = roots.config.join("prompts");
    let tier = roots.config.join("agents/builtin");
    fs::create_dir_all(&prompts).unwrap();
    fs::create_dir_all(&tier).unwrap();
    let existing = [
        (roots.config.join("ycoding.jsonc"), "{}\n"),
        (prompts.join("base.txt"), "Old provider prompt.\n"),
        (prompts.join("god.md"), "Misplaced role.\n"),
        (prompts.join("codex.md"), "My Codex prompt.\n"),
        (tier.join("occam.md"), "Earlier tier.\n"),
    ];
    for (path, content) in &existing {
        fs::write(path, content).unwrap();
    }

    for _ in 0..2 {
        roots.initialize().unwrap();
        for (path, content) in &existing {
            assert_eq!(fs::read_to_string(path).unwrap(), *content);
        }
        for name in ["prompts/base.md", "agents/god.md", "agents/occam.md"] {
            assert!(roots.config.join(name).is_file(), "{name}");
        }
        assert_eq!(
            fs::read_dir(roots.config.join("commands")).unwrap().count(),
            0
        );
        for name in [
            ".legacy-prompts-v1",
            ".canonical-prompt-layout-v1",
            ".canonical-agent-layout-v2",
            ".lazy-provider-prompts-v1",
        ] {
            assert!(!roots.config.join(name).exists(), "{name}");
        }
    }
}

#[test]
fn resolved_sources_validate_and_a_source_with_a_missing_reference_is_left_out() {
    use ycoding_core::resources::config::Source;
    let fixture = Fixture::new();
    fixture.write("project/ycoding.json", r#"{"username":"project"}"#);
    let source = Source {
        origin: "https://config.example.test".into(),
        info: parse_json(
            r#"{"username":"resolved","capabilities":{"tools":{"enabled":false}},"unknown":true}"#,
        )
        .unwrap(),
    };
    let mut config =
        Configuration::load_with_sources(fixture.options("project"), vec![source]).unwrap();
    assert_eq!(
        config.latest("username"),
        Some(&parse_json(r#""resolved""#).unwrap())
    );
    assert_eq!(config.diagnostics.len(), 1);
    assert_eq!(
        config.diagnostics[0].path,
        "https://config.example.test".into()
    );
    assert!(!config.capabilities.allows_tool(&"read".into()));
    config
        .reload_with_sources(vec![Source {
            origin: "https://config.example.test".into(),
            info: parse_json(r#"{"username":"{file:missing}"}"#).unwrap(),
        }])
        .unwrap();
    assert!(config.left_out());
    assert_eq!(
        config.latest("username"),
        Some(&parse_json(r#""project""#).unwrap())
    );
    config.reload_with_sources(Vec::new()).unwrap();
    assert_eq!(
        config.latest("username"),
        Some(&parse_json(r#""project""#).unwrap())
    );
    assert!(config.capabilities.allows_tool(&"read".into()));
    assert!(config.diagnostics.is_empty());
}

fn strings(config: &Configuration, key: &str) -> Vec<String> {
    config
        .entries
        .iter()
        .filter_map(|entry| {
            let Entry::Document {
                info: JsonValue::Object(info),
                ..
            } = entry
            else {
                return None;
            };
            let Some(JsonValue::String(value)) = info.get(&key.into()) else {
                return None;
            };
            Some(value.to_utf8().unwrap())
        })
        .collect()
}

#[test]
fn ordered_discovery_crosses_repository_boundary_and_keeps_ecosystem_sources() {
    let fixture = Fixture::new();
    for (path, name) in [
        ("global/ycoding/ycoding.json", "global-json"),
        ("global/ycoding/ycoding.jsonc", "global-jsonc"),
        ("custom.json", "explicit"),
        ("ycoding.json", "outside"),
        ("repository/ycoding.json", "root-json"),
        ("repository/ycoding.jsonc", "root-jsonc"),
        ("repository/parent/ycoding.jsonc", "parent"),
        ("repository/parent/project/ycoding.json", "directory"),
        ("repository/.ycoding/ycoding.json", "root-dot"),
        (
            "repository/parent/project/.ycoding/ycoding.jsonc",
            "directory-dot",
        ),
    ] {
        fixture.write(path, &format!(r#"{{"$schema":"{name}"}}"#));
    }
    for directory in [
        "home/.claude",
        "home/.agents",
        "repository/.claude",
        "repository/.agents",
        "repository/parent/project/.claude",
        "repository/parent/project/.agents",
        "repository/.git",
    ] {
        fs::create_dir_all(fixture.0.join(directory)).unwrap();
    }
    let mut options = fixture.options("repository/parent/project");
    options.file = Some(fixture.0.join("custom.json"));
    options.content = Some(r#"{"$schema":"content"}"#.into());
    let config = Configuration::load(options).unwrap();
    assert_eq!(
        strings(&config, "$schema"),
        [
            "global-json",
            "global-jsonc",
            "explicit",
            "outside",
            "root-json",
            "root-jsonc",
            "parent",
            "directory",
            "root-dot",
            "directory-dot",
            "content"
        ]
    );
    assert_eq!(
        config.latest("$schema"),
        Some(&JsonValue::String("content".into()))
    );
    let directories = config
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Directory(path) if fixture.is_fixture_directory(path) => Some(path.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        directories,
        [
            fixture.0.join("global/ycoding"),
            fixture.0.join("repository/.ycoding"),
            fixture.0.join("repository/parent/project/.ycoding")
        ]
    );
    let claude = config
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::ClaudeDirectory(path) if fixture.is_fixture_directory(path) => {
                Some(path.clone())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        claude,
        [
            fixture.0.join("home/.claude"),
            fixture.0.join("repository/parent/project/.claude"),
            fixture.0.join("repository/.claude")
        ]
    );
    let agents = config
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::AgentsDirectory(path) if fixture.is_fixture_directory(path) => {
                Some(path.clone())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        agents,
        [
            fixture.0.join("home/.agents"),
            fixture.0.join("repository/parent/project/.agents"),
            fixture.0.join("repository/.agents")
        ]
    );
    assert!(matches!(&config.entries[0], Entry::ClaudeDirectory(_)));
    assert!(config.diagnostics.is_empty());
}

#[test]
fn project_opt_out_global_location_missing_files_and_legacy_names() {
    let fixture = Fixture::new();
    fixture.write("global/ycoding/ycoding.json", r#"{"shell":"global"}"#);
    fixture.write("home/.agents/agent.md", "unused");
    fixture.write("project/ycoding.json", r#"{"shell":"project"}"#);
    fixture.write("project/config.json", r#"{"shell":"legacy"}"#);
    let mut options = fixture.options("project");
    options.project = false;
    let config = Configuration::load(options).unwrap();
    assert_eq!(strings(&config, "shell"), ["global"]);
    assert!(
        config
            .entries
            .iter()
            .any(|entry| matches!(entry, Entry::AgentsDirectory(_)))
    );
    let config = Configuration::load(fixture.options("global/ycoding")).unwrap();
    assert_eq!(strings(&config, "shell"), ["global"]);
    let mut options = fixture.options("project");
    options.project = false;
    options.file = Some(fixture.0.join("does-not-exist.json"));
    let config = Configuration::load(options).unwrap();
    assert!(
        config.entries.iter().any(
            |entry| matches!(entry, Entry::File(path) if path.ends_with("does-not-exist.json"))
        )
    );
}

#[test]
fn home_roots_false_excludes_exact_home_roots_even_from_ancestors() {
    let fixture = Fixture::new();
    let global = fixture.write(
        "global/ycoding/ycoding.json",
        r#"{"shell":"global","capabilities":{"home_roots":false}}"#,
    );
    for directory in [
        "home/.claude",
        "home/.agents",
        "home/repo/.claude",
        "home/repo/.agents",
        "home/repo/app/.agents",
    ] {
        fs::create_dir_all(fixture.0.join(directory)).unwrap();
    }
    let ecosystem = |config: &Configuration| {
        config
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::AgentsDirectory(path) | Entry::ClaudeDirectory(path)
                    if fixture.is_fixture_directory(path) =>
                {
                    Some(path.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let mut options = fixture.options("home/repo/app");
    options.roots.home = fixture.0.join("home/repo/..");
    let mut config = Configuration::load(options).unwrap();
    assert_eq!(
        ecosystem(&config),
        [
            fixture.0.join("home/repo/.claude"),
            fixture.0.join("home/repo/app/.agents"),
            fixture.0.join("home/repo/.agents"),
        ]
    );
    assert_eq!(strings(&config, "shell"), ["global"]);
    assert!(config.diagnostics.is_empty());
    assert_eq!(
        fs::read_to_string(&global).unwrap(),
        r#"{"shell":"global","capabilities":{"home_roots":false}}"#
    );
    fixture.write(
        "home/repo/app/ycoding.json",
        r#"{"capabilities":{"home_roots":true}}"#,
    );
    config.reload().unwrap();
    assert_eq!(ecosystem(&config).len(), 5);
    assert_eq!(strings(&config, "shell"), ["global"]);
    fs::write(&global, r#"{"shell":"global"}"#).unwrap();
    fs::write(
        fixture.0.join("home/repo/app/ycoding.json"),
        r#"{"capabilities":{"home_roots":false}}"#,
    )
    .unwrap();
    config.reload().unwrap();
    assert_eq!(ecosystem(&config).len(), 3);
}

#[test]
fn latest_is_a_whole_defined_field_and_ordered_documents_preserve_merge_inputs() {
    let fixture = Fixture::new();
    fixture.write("global/ycoding/ycoding.json", r#"{"shell":"global","providers":{"base":{"name":"base"}},"permissions":[{"action":"read","resource":"*","effect":"ask"}]}"#);
    fixture.write("project/ycoding.json", r#"{"providers":{"last":{"name":"last"}},"permissions":[{"action":"edit","resource":"*","effect":"allow"}]}"#);
    let config = Configuration::load(fixture.options("project")).unwrap();
    assert_eq!(
        config.latest("shell"),
        Some(&JsonValue::String("global".into()))
    );
    assert_eq!(config.latest("default_agent"), None);
    assert_eq!(
        config.latest("providers"),
        Some(&parse_json(r#"{"last":{"name":"last"}}"#).unwrap())
    );
    assert_eq!(
        config.values("permissions").collect::<Vec<_>>(),
        [
            &parse_json(r#"[{"action":"read","resource":"*","effect":"ask"}]"#).unwrap(),
            &parse_json(r#"[{"action":"edit","resource":"*","effect":"allow"}]"#).unwrap()
        ]
    );
    assert_eq!(config.values("providers").count(), 2);
}

#[test]
fn capabilities_merge_each_leaf_and_replace_lists() {
    let fixture = Fixture::new();
    fixture.write(
        "global/ycoding/ycoding.json",
        r#"{"capabilities":{"instructions":{"global":false,"project":true,"exclude":["global"]},"builtin_instructions":{"enabled":false,"allow":["date"],"deny":["memory"]},"skills":{"enabled":false,"allow":["global"],"deny":["private"]},"tools":{"deny":["shell"],"allow":["shell"]},"mcp":{"enabled":false,"allow":["global"],"deny":["private"]},"plugins":{"enabled":false,"allow":["global"],"deny":["private"]},"home_roots":false,"websearch_provider":"exa"}}"#,
    );
    fixture.write(
        "explicit.json",
        r#"{"capabilities":{"instructions":{"exclude":["explicit"]},"skills":{"allow":["explicit"]},"tools":{"allow":["explicit"]},"plugins":{"allow":[]}}}"#,
    );
    fixture.write(
        "repo/ycoding.json",
        r#"{"capabilities":{"instructions":{"project":false},"builtin_instructions":{"enabled":true,"allow":["environment","date"]},"skills":{"allow":["project"]},"mcp":{"allow":["project"]}}}"#,
    );
    fixture.write(
        "repo/app/.ycoding/ycoding.json",
        r#"{"capabilities":{"tools":{"enabled":false},"plugins":{"deny":[]}}}"#,
    );
    fixture.write(
        "repo/app/.agents/ycoding.json",
        r#"{"capabilities":{"home_roots":true,"tools":{"deny":["*"]}}}"#,
    );
    let mut options = fixture.options("repo/app");
    options.file = Some(fixture.0.join("explicit.json"));
    options.content = Some(r#"{"capabilities":{"instructions":{"global":true,"exclude":[]},"skills":{"enabled":true},"tools":{"enabled":true,"allow":["read"]},"mcp":{"deny":[]},"websearch_provider":"parallel"}}"#.into());
    let mut config = Configuration::load(options).unwrap();
    assert!(config.diagnostics.is_empty());
    assert_eq!(config.values("capabilities").count(), 5);
    assert_eq!(config.capabilities.instructions.global, Some(true));
    assert_eq!(config.capabilities.instructions.project, Some(false));
    assert_eq!(config.capabilities.instructions.exclude, Some(vec![]));
    assert_eq!(config.capabilities.builtin_instructions.enabled, Some(true));
    assert_eq!(
        config.capabilities.builtin_instructions.allow,
        Some(vec!["environment".into(), "date".into()])
    );
    assert_eq!(
        config.capabilities.builtin_instructions.deny,
        Some(vec!["memory".into()])
    );
    assert_eq!(config.capabilities.skills.enabled, Some(true));
    assert_eq!(
        config.capabilities.skills.allow,
        Some(vec!["project".into()])
    );
    assert_eq!(
        config.capabilities.skills.deny,
        Some(vec!["private".into()])
    );
    assert_eq!(config.capabilities.tools.enabled, Some(true));
    assert_eq!(config.capabilities.tools.allow, Some(vec!["read".into()]));
    assert_eq!(config.capabilities.tools.deny, Some(vec!["shell".into()]));
    assert_eq!(config.capabilities.mcp.enabled, Some(false));
    assert_eq!(config.capabilities.mcp.allow, Some(vec!["project".into()]));
    assert_eq!(config.capabilities.mcp.deny, Some(vec![]));
    assert_eq!(config.capabilities.plugins.enabled, Some(false));
    assert_eq!(config.capabilities.plugins.allow, Some(vec![]));
    assert_eq!(config.capabilities.plugins.deny, Some(vec![]));
    assert_eq!(config.capabilities.home_roots, Some(false));
    assert_eq!(
        config.capabilities.websearch_provider,
        Some(WebsearchProvider::Parallel)
    );
    assert_eq!(
        ConfigCapabilities::resolve(&config.entries),
        config.capabilities
    );
    fixture.write(
        "global/ycoding/ycoding.json",
        r#"{"capabilities":{"tools":{"deny":["edit"]},"websearch_provider":"exa"}}"#,
    );
    config.reload().unwrap();
    assert_eq!(config.capabilities.tools.deny, Some(vec!["edit".into()]));
    assert_eq!(config.capabilities.tools.allow, Some(vec!["read".into()]));
    assert_eq!(config.capabilities.home_roots, None);
    assert_eq!(config.capabilities.plugins.enabled, None);
    assert_eq!(
        config.capabilities.websearch_provider,
        Some(WebsearchProvider::Parallel)
    );
}

#[test]
fn absent_capabilities_are_permissive_and_a_left_out_file_contributes_none() {
    let fixture = Fixture::new();
    let source = fixture.write("project/ycoding.json", r#"{"shell":"kept"}"#);
    let mut config = Configuration::load(fixture.options("project")).unwrap();
    assert_eq!(config.capabilities, ConfigCapabilities::default());
    for selection in [
        &config.capabilities.builtin_instructions,
        &config.capabilities.skills,
        &config.capabilities.tools,
        &config.capabilities.mcp,
        &config.capabilities.plugins,
    ] {
        assert!(selection.allows(&"anything".into()));
    }
    assert!(config.capabilities.allows_tool(&"skill".into()));
    fs::write(&source, r#"{"capabilities":{"tools":{"enabled":false}}}"#).unwrap();
    config.reload().unwrap();
    assert_eq!(config.capabilities.tools.enabled, Some(false));
    fs::write(
        &source,
        r#"{"username":"{file:missing.txt}","capabilities":{"tools":{"enabled":true}}}"#,
    )
    .unwrap();
    config.reload().unwrap();
    assert!(config.left_out());
    assert_eq!(config.latest("username"), None);
}

#[test]
fn snapshot_reloads_new_files_and_replaces_diagnostics_without_writing_sources() {
    let fixture = Fixture::new();
    let source = fixture.write(
        "project/ycoding.json",
        r#"{"snapshot":false,"shell":"first"}"#,
    );
    let invalid = fixture.write("project/ycoding.jsonc", "{ invalid");
    let mut config = Configuration::load(fixture.options("project")).unwrap();
    assert_eq!(config.diagnostics.len(), 2);
    fs::write(&invalid, r#"{"shell":"second"}"#).unwrap();
    assert_eq!(
        config.latest("shell"),
        Some(&JsonValue::String("first".into()))
    );
    config.reload().unwrap();
    assert_eq!(
        config.latest("shell"),
        Some(&JsonValue::String("second".into()))
    );
    assert_eq!(config.diagnostics.len(), 1);
    assert_eq!(
        config.diagnostics[0].json_path.as_ref().unwrap().as_str(),
        Some("$.snapshot")
    );
    assert_eq!(
        fs::read_to_string(source).unwrap(),
        r#"{"snapshot":false,"shell":"first"}"#
    );
    fixture.write(
        "project/.ycoding/ycoding.json",
        r#"{"shell":"new-directory"}"#,
    );
    config.reload().unwrap();
    assert_eq!(
        config.latest("shell"),
        Some(&JsonValue::String("new-directory".into()))
    );
}

#[test]
fn environment_and_file_substitutions_flow_into_loaded_configuration() {
    let fixture = Fixture::new();
    fixture.write("project/text.txt", " \u{feff}file\n\"value\"\n ");
    fixture.write("project/ycoding.jsonc", "{\n // Ignored reference: {file:missing.txt}\n \"username\": \"user-{env:MISSING}\", \"agents\": {\"reviewer\": {\"system\": \"{file:text.txt}\", \"description\": \"{env:VALUE}\"}} }");
    let mut options = fixture.options("project");
    options.env.insert("VALUE".into(), "configured".into());
    let config = Configuration::load(options).unwrap();
    assert_eq!(
        config.latest("username"),
        Some(&JsonValue::String("user-".into()))
    );
    assert_eq!(
        config.latest("agents"),
        Some(
            &parse_json(r#"{"reviewer":{"system":"file\n\"value\"","description":"configured"}}"#)
                .unwrap()
        )
    );
    let mut options = fixture.options("project");
    options.content = Some(r#"{"username":"{file:text.txt}"}"#.into());
    let config = Configuration::load(options).unwrap();
    assert_eq!(
        config.latest("username"),
        Some(&JsonValue::String("file\n\"value\"".into()))
    );
}

#[test]
fn substitution_keeps_raw_environment_values_honors_overrides_and_reports_file_errors() {
    let fixture = Fixture::new();
    let path = fixture.write("config.json", "{}");
    fixture.write("home/text.txt", " home text ");
    let source = ParseSource::Path(&path);
    let env = BTreeMap::from([
        ("VALUE".into(), "\"quoted\"".into()),
        ("REFERENCE".into(), "{file:~/text.txt}".into()),
    ]);
    assert_eq!(
        substitute(
            "{env:VALUE}/{env:MISSING}/{env:REFERENCE}",
            source,
            &fixture.0.join("home"),
            &env,
            MissingFile::Error
        )
        .unwrap(),
        "\"quoted\"//home text"
    );
    assert_eq!(
        substitute(
            "{file:missing.txt}",
            source,
            &fixture.0.join("home"),
            &env,
            MissingFile::Empty
        )
        .unwrap(),
        ""
    );
    let error = substitute(
        "{file:missing.txt}",
        source,
        &fixture.0.join("home"),
        &env,
        MissingFile::Error,
    )
    .unwrap_err();
    assert_eq!(error.source_path(), Some(path.as_path()));
    assert!(
        error
            .to_string()
            .contains("bad file reference: \"{file:missing.txt}\"")
    );
    assert!(error.to_string().contains("does not exist"));
    assert_eq!(
        substitute(
            " // {file:missing.txt}\n\"{file:missing.txt}\"",
            source,
            &fixture.0.join("home"),
            &env,
            MissingFile::Empty
        )
        .unwrap(),
        " // {file:missing.txt}\n\"\""
    );
}

#[test]
fn a_reload_leaves_out_a_file_whose_reference_is_missing() {
    let fixture = Fixture::new();
    let source = fixture.write("project/ycoding.json", r#"{"username":"before"}"#);
    let mut config = Configuration::load(fixture.options("project")).unwrap();
    fs::write(source, r#"{"username":"{file:missing.txt}"}"#).unwrap();
    config.reload().unwrap();
    assert!(config.left_out());
    assert_eq!(config.latest("username"), None);
}

#[test]
fn runtime_roots_match_xdg_defaults_overrides_and_test_home_does_not_move_data() {
    let fixture = Fixture::new();
    let home = fixture.0.join("home");
    let temp = fixture.0.join("temp");
    let roots = Roots::runtime(&home, &temp, &BTreeMap::new()).unwrap();
    assert_eq!(roots.data, home.join(".ycoding/data"));
    assert_eq!(roots.config, home.join(".ycoding/config"));
    assert_eq!(roots.cache, home.join(".ycoding/cache"));
    assert_eq!(roots.state, home.join(".ycoding/state"));
    assert_eq!(roots.tmp, temp.join("ycoding"));
    assert_eq!(roots.bin, roots.cache.join("bin"));
    assert_eq!(roots.log, roots.data.join("log"));
    assert_eq!(roots.repos, roots.data.join("repos"));
    let override_config = fixture.0.join("explicit");
    let roots = Roots::runtime(
        &home,
        &temp,
        &BTreeMap::from([
            (
                "YCODING_TEST_HOME".into(),
                fixture.0.join("test-home").to_str().unwrap().into(),
            ),
            (
                "YCODING_CONFIG_DIR".into(),
                override_config.to_str().unwrap().into(),
            ),
            (
                "XDG_DATA_HOME".into(),
                fixture.0.join("xdg-data").to_str().unwrap().into(),
            ),
            ("XDG_CACHE_HOME".into(), "relative-cache".into()),
        ]),
    )
    .unwrap();
    assert_eq!(roots.home, fixture.0.join("test-home"));
    assert_eq!(roots.os_home, home);
    assert_eq!(roots.data, fixture.0.join("xdg-data/ycoding"));
    assert_eq!(roots.cache, home.join(".ycoding/cache"));
    assert_eq!(roots.config, override_config);
}

fn legacy_environment(fixture: &Fixture) -> (PathBuf, PathBuf) {
    (fixture.0.join("home"), fixture.0.join("temp"))
}

#[test]
fn beta_roots_use_the_beta_home_tree_unless_xdg_overrides_them() {
    let fixture = Fixture::new();
    let (home, temp) = legacy_environment(&fixture);
    let environment = BTreeMap::new();
    let mut roots = Roots::runtime(&home, &temp, &environment).unwrap();
    roots.apply_channel("beta", &environment);
    assert_eq!(roots.data, home.join(".ycoding/beta/data"));
    assert_eq!(roots.config, home.join(".ycoding/beta/config"));
    assert_eq!(roots.cache, home.join(".ycoding/beta/cache"));
    assert_eq!(roots.state, home.join(".ycoding/beta/state"));
    assert_eq!(roots.tmp, temp.join("ycoding-beta"));
    assert_eq!(roots.log, roots.data.join("log"));
    assert_eq!(roots.bin, roots.cache.join("bin"));

    let xdg = fixture.0.join("xdg");
    let environment = BTreeMap::from([
        ("XDG_DATA_HOME".to_owned(), xdg.to_str().unwrap().to_owned()),
        (
            "YCODING_CONFIG_DIR".to_owned(),
            fixture.0.join("explicit").to_str().unwrap().to_owned(),
        ),
    ]);
    let mut roots = Roots::runtime(&home, &temp, &environment).unwrap();
    roots.apply_channel("beta", &environment);
    assert_eq!(roots.data, xdg.join("ycoding-beta"));
    assert_eq!(roots.config, fixture.0.join("explicit"));
    assert_eq!(roots.cache, home.join(".ycoding/beta/cache"));
}

#[test]
fn legacy_directories_move_to_the_ycoding_home_tree() {
    let fixture = Fixture::new();
    let (home, temp) = legacy_environment(&fixture);
    fixture.write("home/.local/share/ycoding/ycoding.redb", "store");
    fixture.write("home/.local/state/ycoding/service.json", "state");
    fixture.write(
        "home/.config/ycoding/ycoding.jsonc",
        r#"{"username":"kept"}"#,
    );
    fixture.write("home/.cache/ycoding/models.json", "cache");
    fixture.write("home/.local/share/ycoding-beta/beta.redb", "beta");
    let environment = BTreeMap::new();
    let roots = Roots::runtime(&home, &temp, &environment).unwrap();
    roots.migrate_legacy("latest", &environment).unwrap();
    assert_eq!(
        fs::read_to_string(roots.data.join("ycoding.redb")).unwrap(),
        "store"
    );
    assert_eq!(
        fs::read_to_string(roots.state.join("service.json")).unwrap(),
        "state"
    );
    assert_eq!(
        fs::read_to_string(roots.config.join("ycoding.jsonc")).unwrap(),
        r#"{"username":"kept"}"#
    );
    assert_eq!(
        fs::read_to_string(roots.cache.join("models.json")).unwrap(),
        "cache"
    );
    assert!(!home.join(".local/share/ycoding").exists());
    assert!(!home.join(".config/ycoding").exists());
    assert!(home.join(".local/share/ycoding-beta/beta.redb").is_file());

    let mut beta = Roots::runtime(&home, &temp, &environment).unwrap();
    beta.apply_channel("beta", &environment);
    beta.migrate_legacy("beta", &environment).unwrap();
    assert_eq!(
        fs::read_to_string(beta.data.join("beta.redb")).unwrap(),
        "beta"
    );
}

#[test]
fn legacy_migration_merges_into_a_seeded_target() {
    let fixture = Fixture::new();
    let (home, temp) = legacy_environment(&fixture);
    fixture.write(
        "home/.config/ycoding/ycoding.jsonc",
        r#"{"username":"legacy"}"#,
    );
    fixture.write("home/.config/ycoding/agents/a.md", "legacy agent");
    fixture.write("home/.config/ycoding/kept.txt", "legacy kept");
    fixture.write("home/.config/ycoding/same.txt", "same");
    fixture.write("home/.ycoding/config/ycoding.jsonc", "{}\n");
    fixture.write("home/.ycoding/config/agents/b.md", "new agent");
    fixture.write("home/.ycoding/config/kept.txt", "target kept");
    fixture.write("home/.ycoding/config/same.txt", "same");
    let environment = BTreeMap::new();
    let roots = Roots::runtime(&home, &temp, &environment).unwrap();
    roots.migrate_legacy("latest", &environment).unwrap();
    assert_eq!(
        fs::read_to_string(roots.config.join("ycoding.jsonc")).unwrap(),
        r#"{"username":"legacy"}"#
    );
    assert_eq!(
        fs::read_to_string(roots.config.join("agents/a.md")).unwrap(),
        "legacy agent"
    );
    assert_eq!(
        fs::read_to_string(roots.config.join("agents/b.md")).unwrap(),
        "new agent"
    );
    assert_eq!(
        fs::read_to_string(roots.config.join("kept.txt")).unwrap(),
        "target kept"
    );
    assert_eq!(
        fs::read_to_string(roots.config.join("same.txt")).unwrap(),
        "same"
    );
    assert_eq!(
        fs::read_to_string(home.join(".config/ycoding/kept.txt")).unwrap(),
        "legacy kept"
    );
    assert!(!home.join(".config/ycoding/same.txt").exists());
    assert!(!home.join(".config/ycoding/agents").exists());
}

#[test]
fn legacy_migration_respects_xdg_overrides_and_running_runtimes() {
    let fixture = Fixture::new();
    let (home, temp) = legacy_environment(&fixture);
    fixture.write("home/.local/share/ycoding/ycoding.redb", "store");
    fixture.write("home/.config/ycoding/ycoding.jsonc", "{}");
    let environment = BTreeMap::from([
        (
            "XDG_CONFIG_HOME".to_owned(),
            fixture.0.join("xdg-config").to_str().unwrap().to_owned(),
        ),
        ("XDG_DATA_HOME".to_owned(), "relative-data".to_owned()),
    ]);
    let roots = Roots::runtime(&home, &temp, &environment).unwrap();
    roots.migrate_legacy("latest", &environment).unwrap();
    assert!(home.join(".config/ycoding/ycoding.jsonc").is_file());
    assert!(!home.join(".local/share/ycoding").exists());
    assert!(roots.data.join("ycoding.redb").is_file());
    assert!(!roots.config.exists());

    let held = fixture.write("home/.local/state/ycoding/service.json.lock", "");
    let lease = fs::OpenOptions::new().write(true).open(&held).unwrap();
    lease.lock().unwrap();
    let environment = BTreeMap::new();
    let roots = Roots::runtime(&home, &temp, &environment).unwrap();
    assert!(roots.migrate_legacy("latest", &environment).is_err());
    assert!(held.is_file());
    assert!(!roots.state.exists());
    drop(lease);
    roots.migrate_legacy("latest", &environment).unwrap();
    assert!(roots.state.join("service.json.lock").is_file());
}

#[cfg(unix)]
#[test]
fn legacy_migration_never_merges_through_a_symlinked_target() {
    use std::os::unix::fs::symlink;

    for alias in ["home/.ycoding/config", "home/.ycoding"] {
        let fixture = Fixture::new();
        let (home, temp) = legacy_environment(&fixture);
        let source = fixture.write("home/.config/ycoding/important", "keep");
        let data = fixture.write("home/.local/share/ycoding/data", "also keep");
        let target = if alias.ends_with("/config") {
            fs::create_dir(home.join(".ycoding")).unwrap();
            source.parent().unwrap().to_owned()
        } else {
            fixture.write("outside/config/important", "keep");
            fixture.0.join("outside")
        };
        symlink(&target, fixture.0.join(alias)).unwrap();
        let environment = BTreeMap::new();
        let roots = Roots::runtime(&home, &temp, &environment).unwrap();
        assert!(
            roots.migrate_legacy("latest", &environment).is_err(),
            "{alias}"
        );
        assert_eq!(fs::read_to_string(&source).unwrap(), "keep");
        assert_eq!(fs::read_to_string(data).unwrap(), "also keep");
        assert!(!roots.data.exists());
        assert_eq!(fs::read_link(fixture.0.join(alias)).unwrap(), target);
    }
}

#[test]
fn development_roots_and_discovery_never_read_or_modify_normal_roots() {
    let fixture = Fixture::new();
    let sentinel = fixture.write("ycoding.json", r#"{"username":"outside-must-not-load"}"#);
    fixture.write(
        "normal/config/ycoding/ycoding.json",
        r#"{"username":"normal"}"#,
    );
    fixture.write(
        "development/config/ycoding/ycoding.json",
        r#"{"shell":"development"}"#,
    );
    fixture.write(
        "development/project/ycoding.json",
        r#"{"username":"isolated"}"#,
    );
    let roots = Roots::development(&fixture.0.join("development")).unwrap();
    for path in [
        &roots.home,
        &roots.os_home,
        &roots.config,
        &roots.data,
        &roots.cache,
        &roots.state,
        &roots.tmp,
        &roots.log,
        &roots.bin,
        &roots.repos,
    ] {
        assert!(path.starts_with(fixture.0.join("development")));
    }
    let config = Configuration::load(LoadOptions {
        directory: fixture.0.join("development/project"),
        roots,
        project: true,
        file: None,
        content: None,
        env: BTreeMap::new(),
    })
    .unwrap();
    assert_eq!(strings(&config, "username"), ["isolated"]);
    assert_eq!(strings(&config, "shell"), ["development"]);
    assert_eq!(
        fs::read_to_string(sentinel).unwrap(),
        r#"{"username":"outside-must-not-load"}"#
    );
    assert_eq!(
        fs::read_to_string(fixture.0.join("normal/config/ycoding/ycoding.json")).unwrap(),
        r#"{"username":"normal"}"#
    );
}

#[test]
fn development_rejects_explicit_files_and_file_substitution_that_escape_its_root() {
    let fixture = Fixture::new();
    let outside = fixture.write("outside.json", r#"{"username":"outside"}"#);
    fixture.write(
        "development/project/ycoding.json",
        r#"{"username":"inside"}"#,
    );
    let options = || LoadOptions {
        directory: fixture.0.join("development/project"),
        roots: Roots::development(&fixture.0.join("development")).unwrap(),
        project: true,
        file: None,
        content: None,
        env: BTreeMap::new(),
    };
    let mut explicit = options();
    explicit.file = Some(outside.clone());
    assert!(
        Configuration::load(explicit)
            .unwrap_err()
            .to_string()
            .contains("development root")
    );
    let mut content = options();
    content.content = Some(r#"{"username":"{file:../../outside.json}"}"#.into());
    let config = Configuration::load(content).unwrap();
    assert!(!format!("{:?}", config.entries).contains(r#""outside""#));
    assert!(config.diagnostics.iter().any(|diagnostic| {
        diagnostic.path.as_str() == Some("YCODING_CONFIG_CONTENT")
            && diagnostic
                .message
                .to_utf8()
                .is_ok_and(|message| message.contains("development root"))
    }));
    let mut directory = options();
    directory.directory = fixture.0.join("outside-project");
    assert!(
        Configuration::load(directory)
            .unwrap_err()
            .to_string()
            .contains("development root")
    );
    assert_eq!(
        fs::read_to_string(outside).unwrap(),
        r#"{"username":"outside"}"#
    );
}

#[cfg(unix)]
#[test]
fn development_rejects_symlink_escapes_before_any_configuration_read() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    let outside = fixture.write("normal.json", r#"{"username":"normal"}"#);
    fs::create_dir_all(fixture.0.join("development/project")).unwrap();
    symlink(outside, fixture.0.join("development/project/ycoding.json")).unwrap();
    let options = LoadOptions {
        directory: fixture.0.join("development/project"),
        roots: Roots::development(&fixture.0.join("development")).unwrap(),
        project: true,
        file: None,
        content: None,
        env: BTreeMap::new(),
    };
    assert!(
        Configuration::load(options)
            .unwrap_err()
            .to_string()
            .contains("development root")
    );
}

#[test]
fn runtime_root_initialization_creates_owned_paths_and_private_log_directory() {
    let fixture = Fixture::new();
    let roots = Roots::development(&fixture.0.join("development")).unwrap();
    roots.initialize().unwrap();
    for path in [
        &roots.data,
        &roots.config,
        &roots.cache,
        &roots.state,
        &roots.tmp,
        &roots.log,
        &roots.bin,
        &roots.repos,
    ] {
        assert!(path.is_dir());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&roots.log).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    assert!(!Path::new(&fixture.0.join("normal")).exists());
}

#[test]
fn nonmissing_nonpermission_file_errors_leave_the_file_out_and_name_it() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.0.join("project/ycoding.json")).unwrap();
    let config = Configuration::load(fixture.options("project")).unwrap();
    let named = config
        .diagnostics
        .iter()
        .find(|diagnostic| {
            diagnostic.path.as_str() == fixture.0.join("project/ycoding.json").to_str()
        })
        .expect("the file that cannot be read is named");
    assert!(named.message.to_utf8().unwrap().contains("cannot be read"));
}

#[test]
fn filesystem_text_decoding_matches_effect_text_decoder_before_jsonc_and_substitution() {
    let fixture = Fixture::new();
    let source = fixture.write("project/ycoding.json", "{}");
    let mut bytes = b"\xef\xbb\xbf{\"username\":\"".to_vec();
    bytes.push(0xff);
    bytes.extend_from_slice(b"\"}");
    fs::write(&source, bytes).unwrap();
    let config = Configuration::load(fixture.options("project")).unwrap();
    assert_eq!(
        config.latest("username"),
        Some(&JsonValue::String("\u{fffd}".into()))
    );
    let file = fixture.write("project/content.txt", "");
    fs::write(file, [0xef, 0xbb, 0xbf, 0xff]).unwrap();
    fs::write(source, r#"{"username":"{file:content.txt}"}"#).unwrap();
    let config = Configuration::load(fixture.options("project")).unwrap();
    assert_eq!(
        config.latest("username"),
        Some(&JsonValue::String("\u{fffd}".into()))
    );
}

#[test]
fn virtual_file_reference_failures_retain_the_virtual_source_name() {
    let fixture = Fixture::new();
    let error = substitute(
        "{file:missing.txt}",
        ParseSource::Virtual {
            source: "fixture.virtual",
            directory: &fixture.0,
        },
        &fixture.0,
        &BTreeMap::new(),
        MissingFile::Error,
    )
    .unwrap_err();
    assert_eq!(error.source_name(), Some("fixture.virtual"));
    assert!(error.source_path().is_none());
}

#[test]
fn explicit_global_overrides_retain_ts_relative_path_metadata() {
    let fixture = Fixture::new();
    let roots = Roots::runtime(
        &fixture.0.join("home"),
        &fixture.0.join("temp"),
        &BTreeMap::from([
            ("YCODING_CONFIG_DIR".into(), "relative-config".into()),
            ("YCODING_TEST_HOME".into(), "relative-home".into()),
        ]),
    )
    .unwrap();
    assert_eq!(roots.config, PathBuf::from("relative-config"));
    assert_eq!(roots.home, PathBuf::from("relative-home"));
    let roots = Roots::runtime(
        &fixture.0.join("home"),
        &fixture.0.join("temp"),
        &BTreeMap::from([("YCODING_CONFIG_DIR".into(), "".into())]),
    )
    .unwrap();
    assert_eq!(roots.config, PathBuf::new());
}

#[test]
fn dots_follow_the_trusted_global_file_across_reloads_and_ignore_project_layers() {
    let fixture = Fixture::new();
    fixture.write(
        "global/ycoding/ycoding.json",
        r#"{"dots":{"enabled":true,"profile":"work"}}"#,
    );
    fixture.write("repo/ycoding.json", r#"{"shell":"kept","dots":{}}"#);
    let mut config = Configuration::load(fixture.options("repo")).unwrap();
    assert!(config.diagnostics.is_empty());
    assert_eq!(
        config.native_dots_profile().unwrap().as_deref(),
        Some("work")
    );
    assert_eq!(
        ConfigCapabilities::resolve(&config.entries),
        config.capabilities
    );

    fixture.write(
        "global/ycoding/ycoding.json",
        r#"{"dots":{"enabled":false}}"#,
    );
    config.reload().unwrap();
    assert_eq!(config.native_dots_profile().unwrap(), None);

    fixture.write(
        "repo/ycoding.json",
        r#"{"dots":{"enabled":true,"profile":"project"}}"#,
    );
    config.reload().unwrap();
    assert_eq!(
        config.native_dots_profile().unwrap(),
        None,
        "a project file never enables Dots"
    );

    fixture.write("repo/ycoding.json", r#"{"dots":{"enabled":"yes"}}"#);
    config.reload().unwrap();
    assert_eq!(config.diagnostics.len(), 1);
    assert_eq!(
        config.native_dots_profile().unwrap(),
        None,
        "an invalid value never enables Dots"
    );

    fixture.write(
        "global/ycoding/ycoding.json",
        r#"{"dots":{"enabled":true}}"#,
    );
    fixture.write("repo/ycoding.json", r#"{"shell":"kept"}"#);
    config.reload().unwrap();
    assert_eq!(
        config.native_dots_profile().unwrap(),
        None,
        "enabled Dots without a profile stays disabled"
    );

    fixture.write("repo/ycoding.json", r#"{"shell":"kept"}"#);
    fixture.write("global/ycoding/ycoding.json", r#"{"shell":"kept"}"#);
    config.reload().unwrap();
    assert_eq!(config.native_dots_profile().unwrap(), None);
}

#[test]
fn cap_context_window_also_caps_limit_input_and_reported_antigravity_models() {
    let source = parse_json(
        r#"{"openai":{"id":"openai","name":"OpenAI","env":[],"npm":"@ai-sdk/openai","models":{"wide":{"id":"wide","name":"Wide","release_date":"2026-01-01","attachment":false,"reasoning":false,"tool_call":true,"limit":{"context":1000000,"input":936000,"output":64000}}}}}"#,
    )
    .unwrap();
    let snapshots = models_dev::normalize(&source).unwrap();
    let catalog = Catalog::new(snapshots);

    let openai = catalog
        .providers
        .iter()
        .find(|record| record.provider.id.0.as_str() == Some("openai"))
        .unwrap();
    let wide = openai
        .models
        .iter()
        .find(|model| model.id.as_str() == Some("wide"))
        .unwrap();
    assert_eq!(wide.limit.context.get(), 500_000);
    assert_eq!(
        wide.limit.input.map(ycoding_schema::schema::Int::get),
        Some(500_000)
    );

    let antigravity = ycoding_schema::provider::Id("antigravity".into());
    assert!(catalog.provider(&antigravity).is_none());
    assert!(!catalog.provider_runnable(&antigravity));
    let mut entries = catalog
        .providers
        .iter()
        .filter(|p| p.provider.id == antigravity);
    let acp = entries.next().unwrap();
    assert!(entries.next().is_none());
    assert_eq!(acp.provider.package.as_str(), Some("antigravity-acp"));
    assert!(acp.provider.integration_id.is_none());
    assert!(acp.models.is_empty());
    assert_eq!(
        catalog.effective_context_window(&antigravity, &"gemini-4-neon".into(), 1_048_576),
        500_000
    );
    assert_eq!(
        catalog.effective_context_window(&antigravity, &"gemini-4-neon".into(), 200_000),
        200_000
    );
}

#[test]
fn partial_model_override_without_limit_context_does_not_zero_effective_context_window() {
    let mut catalog = Catalog::new(Vec::new());
    catalog
        .configure(&[parse_json(
            r#"{"providers":{"antigravity":{"models":{"gemini-4-neon":{"variants":[{"id":"high"}]},"claude-opus-4-6":{"variants":[{"id":"high"}]}}},"openai":{"models":{"gpt-5.4":{"variants":[{"id":"high"}]}}}}}"#,
        )
        .unwrap()])
        .unwrap();

    assert_eq!(
        catalog.effective_context_window(
            &ycoding_schema::provider::Id("antigravity".into()),
            &"gemini-4-neon".into(),
            1_000_000,
        ),
        500_000
    );
    assert_eq!(
        catalog.effective_context_window(
            &ycoding_schema::provider::Id("antigravity".into()),
            &"claude-opus-4-6".into(),
            1_000_000,
        ),
        500_000
    );
    assert_eq!(
        catalog.effective_context_window(
            &ycoding_schema::provider::Id("openai".into()),
            &"gpt-5.4".into(),
            1_000_000,
        ),
        500_000
    );
}

#[test]
fn standalone_snapshot_preserves_global_model_context_window_tokens() {
    let fixture = Fixture::new();
    fixture.write(
        "global/ycoding/ycoding.json",
        r#"{"model_context_window_tokens":750000}"#,
    );
    let roots = fixture.options("project").roots;
    let snapshot = ycoding_core::resources::config::standalone::Snapshot::read(&roots).unwrap();
    assert_eq!(
        snapshot.configuration.model_context_window_tokens(),
        750_000
    );
}

#[cfg(unix)]
#[test]
fn a_settings_entry_that_cannot_be_read_is_named_left_as_it_is_and_never_stops_the_start() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};

    for name in ["ycoding.json", "ycoding.jsonc"] {
        for kind in ["dead link", "looping link", "folder", "no permission"] {
            let fixture = Fixture::new();
            let roots =
                Roots::runtime(&fixture.0.join("home"), &fixture.0, &BTreeMap::new()).unwrap();
            roots.initialize().unwrap();
            let path = roots.config.join(name);
            let _ = fs::remove_file(&path);
            match kind {
                "dead link" => symlink(roots.config.join("gone"), &path).unwrap(),
                "looping link" => symlink(&path, &path).unwrap(),
                "folder" => fs::create_dir(&path).unwrap(),
                _ => {
                    fs::write(&path, "{}\n").unwrap();
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
                }
            }
            let before = fs::symlink_metadata(&path).unwrap();
            let target = fs::read_link(&path).ok();

            roots.initialize().unwrap();
            let configuration = Configuration::load(LoadOptions {
                directory: roots.config.clone(),
                roots: roots.clone(),
                project: false,
                file: None,
                content: None,
                env: BTreeMap::new(),
            })
            .unwrap();

            assert!(
                configuration
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.path.as_str() == path.to_str()),
                "{name} {kind}: not named"
            );
            let after = fs::symlink_metadata(&path).unwrap();
            assert_eq!(after.ino(), before.ino(), "{name} {kind}: replaced");
            assert_eq!(after.mode(), before.mode(), "{name} {kind}");
            assert_eq!(fs::read_link(&path).ok(), target, "{name} {kind}");
            assert!(!roots.config.join("gone").exists(), "{name} {kind}");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_project_settings_link_to_itself_is_named_and_the_project_still_opens() {
    use std::os::unix::fs::symlink;

    for name in [
        "ycoding.json",
        "ycoding.jsonc",
        ".ycoding",
        ".claude",
        ".agents",
    ] {
        let fixture = Fixture::new();
        let roots = Roots::runtime(&fixture.0.join("home"), &fixture.0, &BTreeMap::new()).unwrap();
        roots.initialize().unwrap();
        let project = fixture.0.join("project");
        fs::create_dir_all(&project).unwrap();
        let link = project.join(name);
        symlink(&link, &link).unwrap();

        let configuration = Configuration::load(LoadOptions {
            directory: project,
            roots,
            project: true,
            file: None,
            content: None,
            env: BTreeMap::new(),
        })
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));

        assert!(
            configuration
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.path.as_str() == link.to_str()),
            "{name}: not named"
        );
        assert_eq!(fs::read_link(&link).unwrap(), link, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_settings_write_never_replaces_a_link_that_leads_nowhere() {
    let fixture = Fixture::new();
    let link = fixture.0.join("ycoding.json");
    std::os::unix::fs::symlink(fixture.0.join("gone"), &link).unwrap();

    let written = ycoding_jsonc::edit_file(
        &link,
        &[(vec!["autoupdate".to_owned()], JsonValue::Bool(false))],
    );

    assert!(written.is_err());
    assert!(link.is_symlink());
    assert!(!fixture.0.join("gone").exists());
}
