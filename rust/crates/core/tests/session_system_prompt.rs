use ycoding_core::{
    resources::{agent, catalog::Catalog},
    session::generate,
};
use ycoding_schema::{DomainDecode, model, parse_json};

const BASE: &str = include_str!("../src/session/system_prompt/base.md");
const ANTHROPIC: &str = include_str!("../src/session/system_prompt/anthropic.md");
const CODEX: &str = include_str!("../src/session/system_prompt/codex.md");
const GEMINI: &str = include_str!("../src/session/system_prompt/gemini.md");
const GPT: &str = include_str!("../src/session/system_prompt/gpt.md");
const KIMI: &str = include_str!("../src/session/system_prompt/kimi.md");
const META: &str = include_str!("../src/session/system_prompt/meta.md");
const TRINITY: &str = include_str!("../src/session/system_prompt/trinity.md");

#[test]
fn an_agent_without_a_system_prompt_gets_the_catalog_model_family_prompt_or_the_base_prompt() {
    let catalog = catalog();
    for (provider, id, expected) in [
        ("openai", "gpt-5", GPT),
        ("openai", "gpt-4.1", GPT),
        ("openai", "o3", GPT),
        ("openai", "o1-mini", GPT),
        ("openai", "gpt-5-codex", CODEX),
        ("google", "gemini-2.5-pro", GEMINI),
        ("google", "gemini", BASE),
        ("anthropic", "claude-sonnet-4", ANTHROPIC),
        ("anthropic", "Claude-Opus-4", ANTHROPIC),
        ("moonshot", "kimi-k2", KIMI),
        ("arcee", "trinity-large", TRINITY),
        ("meta", "muse-spark", META),
        ("local", "llama-3.3", BASE),
        ("openai", "gpt-claude-bridge", ANTHROPIC),
        ("google", "gemini-kimi-bridge", KIMI),
        ("openai", "openai-alias", GPT),
        ("openai", "gpt-5-alias", BASE),
        ("openai", "codex-family-alias", CODEX),
        ("claude", "plain-model", BASE),
        ("anthropic", "claude-unlisted", ANTHROPIC),
    ] {
        assert_eq!(
            texts(generate::system(
                &agent::empty("build".into()),
                &catalog,
                &selection(provider, id),
                &[],
                "Initial instructions".into(),
            )),
            [expected, "Initial instructions"],
            "{provider}/{id}"
        );
    }
}

#[test]
fn an_agent_system_prompt_precedes_initial_instructions_and_is_never_replaced() {
    let catalog = catalog();
    let mut configured = agent::empty("build".into());
    configured.system = Some("Agent prompt".into());
    for (provider, id) in [
        ("anthropic", "claude-sonnet-4"),
        ("openai", "gpt-5-codex"),
        ("meta", "muse-spark"),
        ("local", "llama-3.3"),
    ] {
        assert_eq!(
            texts(generate::system(
                &configured,
                &catalog,
                &selection(provider, id),
                &[],
                "Initial instructions".into(),
            )),
            ["Agent prompt", "Initial instructions"],
            "{provider}/{id}"
        );
    }
    assert_eq!(
        texts(generate::system(
            &configured,
            &catalog,
            &selection("openai", "gpt-5"),
            &[],
            "".into(),
        )),
        ["Agent prompt"]
    );
}

#[test]
fn an_empty_agent_system_prompt_counts_as_absent() {
    let catalog = catalog();
    let mut empty = agent::empty("build".into());
    empty.system = Some("".into());
    assert_eq!(
        texts(generate::system(
            &empty,
            &catalog,
            &selection("anthropic", "claude-sonnet-4"),
            &[],
            "Initial instructions".into(),
        )),
        [ANTHROPIC, "Initial instructions"]
    );
    assert_eq!(
        texts(generate::system(
            &empty,
            &catalog,
            &selection("local", "llama-3.3"),
            &[],
            "".into(),
        )),
        [BASE]
    );
}

fn catalog() -> Catalog {
    let mut catalog = Catalog::default();
    catalog
        .configure(&[parse_json(
            r#"{"providers":{
                "openai":{"models":{
                    "gpt-5":{},"gpt-4.1":{},"o3":{},"o1-mini":{},"gpt-5-codex":{},"gpt-claude-bridge":{},
                    "openai-alias":{"modelID":"gpt-5"},
                    "gpt-5-alias":{"modelID":"custom-model"},
                    "codex-family-alias":{"modelID":"custom-deployment","family":"gpt-codex"}
                }},
                "google":{"models":{"gemini-2.5-pro":{},"gemini":{},"gemini-kimi-bridge":{}}},
                "anthropic":{"models":{"claude-sonnet-4":{},"Claude-Opus-4":{}}},
                "moonshot":{"models":{"kimi-k2":{}}},
                "arcee":{"models":{"trinity-large":{"modelID":"arcee-ai/trinity-large"}}},
                "meta":{"models":{"muse-spark":{"modelID":"meta/muse-spark-1.1"}}},
                "claude":{"models":{"plain-model":{}}},
                "local":{"models":{"llama-3.3":{}}}
            }}"#,
        )
        .unwrap()])
        .unwrap();
    catalog
}

fn selection(provider: &str, id: &str) -> model::Ref {
    model::Ref::decode(
        &parse_json(&format!(r#"{{"providerID":"{provider}","id":"{id}"}}"#)).unwrap(),
    )
    .unwrap()
}

fn texts(system: Vec<ycoding_ai::llm::TextPart>) -> Vec<String> {
    system
        .into_iter()
        .map(|part| part.text.to_utf8().unwrap())
        .collect()
}

#[test]
fn installed_system_prompt_and_canonical_agents_file_feed_the_same_prefix() {
    use std::fs;
    use ycoding_core::resources::{config::Roots, instruction_discovery};

    let directory =
        std::env::temp_dir().join(format!("ycoding-system-prefix-{}", std::process::id()));
    let roots = Roots::development(&directory).unwrap();
    roots.initialize().unwrap();
    let repo = directory.join("repository");
    fs::create_dir_all(repo.join("prompts")).unwrap();
    let config_prompt = roots.config.join("prompts/gpt.md");
    for (name, content) in [
        ("base.md", BASE),
        ("anthropic.md", ANTHROPIC),
        ("codex.md", CODEX),
        ("gemini.md", GEMINI),
        ("gpt.md", GPT),
        ("kimi.md", KIMI),
        ("meta.md", META),
        ("trinity.md", TRINITY),
    ] {
        assert!(
            ycoding_core::resources::discovery::markdown::parse(
                &fs::read_to_string(roots.config.join("prompts").join(name)).unwrap(),
            )
            .unwrap()
            .content
                == content,
            "{name}"
        );
    }
    fs::write(
        &config_prompt,
        "---\nid: gpt\ndescription: Provider instructions\n---\n  Configured provider prompt\r\n\n",
    )
    .unwrap();
    fs::write(repo.join("prompts/gpt.md"), "Repository provider prompt").unwrap();
    fs::write(
        roots.config.join("AGENTS.md"),
        "Original operating guidance",
    )
    .unwrap();
    let sources = instruction_discovery::Options {
        directory: repo.clone(),
        project_root: repo.clone(),
        global_config: roots.config.clone(),
        project: true,
        max_bytes: None,
    };
    let paths = generate::SystemPromptPaths {
        configuration: roots.config.clone(),
        repository: Some(repo.clone()),
    };
    let catalog = catalog();
    let agent = agent::empty("build".into());
    let build = |initial: String| {
        generate::system_with_paths(
            &agent,
            &catalog,
            &selection("openai", "gpt-5"),
            &[],
            initial.into(),
            Some(&paths),
        )
    };
    let original = instruction_discovery::observe(&sources);
    let initial = original.render(None, &sources).unwrap();
    let outgoing = texts(build(initial).unwrap());
    assert_eq!(outgoing[0], "  Configured provider prompt\r\n\n");
    assert!(outgoing[1].contains("Original operating guidance"));

    fs::write(roots.config.join("AGENTS.md"), "Revised operating guidance").unwrap();
    let instruction_discovery::Observation::Available(previous) = original else {
        panic!("expected a canonical instruction file");
    };
    let update = instruction_discovery::observe(&sources)
        .render(Some(&previous), &sources)
        .unwrap();
    assert!(update.contains("Revised operating guidance"));

    fs::remove_file(&config_prompt).unwrap();
    assert_eq!(
        texts(build(update.clone()).unwrap())[0],
        "Repository provider prompt"
    );
    fs::remove_file(repo.join("prompts/gpt.md")).unwrap();
    assert!(
        build(update)
            .unwrap_err()
            .to_string()
            .contains(config_prompt.to_str().unwrap())
    );
    fs::remove_dir_all(directory).unwrap();
}
