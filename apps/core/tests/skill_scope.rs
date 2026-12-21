use std::{collections::BTreeMap, fs, path::Path};
use ycoding_core::resources::{
    config::{Entry, Roots},
    skill::{self, Scope},
};
use ycoding_schema::{
    DomainDecode, parse_json,
    skill::{EmbeddedSource, Info, Source},
};

fn write_skill(directory: &Path, id: &str) {
    fs::create_dir_all(directory.join(id)).unwrap();
    fs::write(
        directory.join(id).join("SKILL.md"),
        format!("---\nname: {id}\ndescription: fixture\n---\nBody of {id}."),
    )
    .unwrap();
}

#[compio::test]
async fn manual_activation_keeps_the_file_discoverable_but_out_of_implicit_guidance() {
    let root = std::env::temp_dir().join(format!("ycoding-activation-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    for (id, metadata) in [
        ("explicit", "metadata: {activation: manual}"),
        ("malformed", "metadata: {activation: [auto]}"),
        ("standard", ""),
        (
            "triggered",
            "metadata: {activation: auto, events: session.input.promoted}",
        ),
    ] {
        fs::create_dir(root.join(id)).unwrap();
        fs::write(
            root.join(id).join("SKILL.md"),
            format!("---\nname: {id}\ndescription: fixture\n{metadata}\n---\nbody"),
        )
        .unwrap();
    }
    let mut service = skill::Service::new(&root);
    service.source(Source::Directory(ycoding_schema::skill::DirectorySource {
        path: ycoding_core::resources::discovery::absolute_path(&root).unwrap(),
    }));
    let discovered = service.list().await.unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(discovered.len(), 4);
    let offered =
        skill::instructions::summaries_by(&discovered.iter().collect::<Vec<_>>(), Ord::cmp);
    assert_eq!(
        offered
            .iter()
            .map(|s| s.id.as_str().unwrap())
            .collect::<Vec<_>>(),
        ["standard", "triggered"]
    );
}

#[compio::test]
async fn skill_scope_follows_project_then_global_root_containment_of_the_skill_location() {
    let base = std::env::temp_dir().join(format!("ycoding-skill-scope-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let base = fs::canonicalize(base).unwrap();
    let roots = Roots::development(&base).unwrap();
    let work = base.join("work");
    let project = work.join("repo");
    let location = project.join("nested");
    fs::create_dir_all(&location).unwrap();
    write_skill(&project.join(".claude/skills"), "project-claude");
    write_skill(&location.join(".agents/skills"), "nested-agents");
    write_skill(&work.join(".claude/skills"), "ancestor-claude");
    write_skill(&work.join(".ycoding/skills"), "ancestor-ycoding");
    write_skill(&roots.home.join(".agents/skills"), "global-agents");
    write_skill(&roots.home.join(".claude/skills"), "global-claude");
    write_skill(&roots.config.join("skills"), "global-config");
    write_skill(&roots.config.join("skill"), "config-singular");
    let entries = [
        Entry::ClaudeDirectory(roots.home.join(".claude")),
        Entry::ClaudeDirectory(project.join(".claude")),
        Entry::ClaudeDirectory(work.join(".claude")),
        Entry::AgentsDirectory(roots.home.join(".agents")),
        Entry::AgentsDirectory(location.join(".agents")),
        Entry::Directory(roots.config.clone()),
        Entry::Directory(work.join(".ycoding")),
    ];
    let mut service =
        skill::Service::from_entries(&entries, &location, &roots.home, &roots.cache).unwrap();
    service.source(Source::Embedded(EmbeddedSource {
        skill: Info::decode(
            &parse_json(r#"{"id":"embedded","name":"embedded","location":"/builtin/embedded/SKILL.md","content":"Embedded body."}"#)
                .unwrap(),
        )
        .unwrap(),
    }));
    service.source(Source::Embedded(EmbeddedSource {
        skill: Info::decode(
            &parse_json(&format!(
                r#"{{"id":"embedded-in-project","name":"embedded-in-project","location":"{}","content":"Embedded body."}}"#,
                project.join("tools/SKILL.md").display()
            ))
            .unwrap(),
        )
        .unwrap(),
    }));
    let scopes = service
        .list()
        .await
        .unwrap()
        .iter()
        .map(|info| {
            (
                info.id.to_utf8().unwrap(),
                skill::scope(info, Some(&project), &roots),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        scopes,
        BTreeMap::from([
            ("ycoding".into(), None),
            ("chatgpt-connectors".into(), None),
            ("browser-use".into(), None),
            ("computer-use".into(), None),
            ("report".into(), None),
            ("project-claude".into(), Some(Scope::Project)),
            ("nested-agents".into(), Some(Scope::Project)),
            ("ancestor-claude".into(), None),
            ("ancestor-ycoding".into(), None),
            ("global-agents".into(), Some(Scope::Global)),
            ("global-claude".into(), Some(Scope::Global)),
            ("global-config".into(), Some(Scope::Global)),
            ("config-singular".into(), None),
            ("embedded".into(), None),
            ("embedded-in-project".into(), Some(Scope::Project)),
        ])
    );
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn skill_scope_containment_is_component_wise_and_prefers_the_project() {
    let roots = Roots::development(Path::new("/fixture")).unwrap();
    let info = |location: &str| {
        Info::decode(
            &parse_json(&format!(
                r#"{{"id":"x","name":"x","location":"{location}","content":"x"}}"#
            ))
            .unwrap(),
        )
        .unwrap()
    };
    let project = Path::new("/fixture/repo");
    for (location, expected) in [
        ("/fixture/repo/SKILL.md", Some(Scope::Project)),
        ("/fixture/repo-other/SKILL.md", None),
        ("/fixture/.agents/skills-other/x/SKILL.md", None),
        (
            "/fixture/.agents/skills/x/../y/SKILL.md",
            Some(Scope::Global),
        ),
        ("/fixture/.agents/skills/../x/SKILL.md", None),
        (
            "/fixture/config/ycoding/skills/x/SKILL.md",
            Some(Scope::Global),
        ),
    ] {
        assert_eq!(
            skill::scope(&info(location), Some(project), &roots),
            expected,
            "{location}"
        );
    }
    assert_eq!(
        skill::scope(
            &info("/fixture/.claude/skills/x/SKILL.md"),
            Some(Path::new("/fixture")),
            &roots
        ),
        Some(Scope::Project)
    );
}

#[cfg(unix)]
#[test]
fn skill_scope_treats_a_project_directory_without_utf8_as_a_plain_path() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let roots = Roots::development(Path::new("/fixture")).unwrap();
    let info = |location: &str| {
        Info::decode(
            &parse_json(&format!(
                r#"{{"id":"x","name":"x","location":"{location}","content":"x"}}"#
            ))
            .unwrap(),
        )
        .unwrap()
    };
    let project = Path::new(OsStr::from_bytes(b"/fixture/repo-\xff"));
    for project in [Some(project), None] {
        assert_eq!(
            skill::scope(&info("/fixture/repo-\u{ff}/SKILL.md"), project, &roots),
            None
        );
        assert_eq!(
            skill::scope(&info("/fixture/.claude/skills/x/SKILL.md"), project, &roots),
            Some(Scope::Global)
        );
    }
    assert_eq!(
        skill::scope(
            &info("/fixture/repo/SKILL.md"),
            Some(Path::new(OsStr::from_bytes(b"/fixture"))),
            &roots
        ),
        Some(Scope::Project)
    );
}

#[compio::test]
async fn skill_source_metadata_and_preserved_scope_without_widening_eligibility() {
    use ycoding_schema::{DomainEncode, JsonValue};

    let base = std::env::temp_dir().join(format!(
        "ycoding-skill-source-oracle-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let base = fs::canonicalize(base).unwrap();
    let roots = Roots::development(&base).unwrap();
    let project = base.join("work/repo");
    fs::create_dir_all(&project).unwrap();
    write_skill(&project.join(".ycoding/skills"), "proj-skill");
    write_skill(&roots.config.join("skills"), "global-skill");
    write_skill(&roots.config.join(".ycoding/skills"), "config-nested");
    write_skill(&roots.repos.join("repo_1/skills"), "repo-config-skill");
    let entries = [
        Entry::Directory(roots.config.clone()),
        Entry::Directory(roots.config.join(".ycoding")),
        Entry::Directory(roots.repos.join("repo_1")),
        Entry::Directory(project.join(".ycoding")),
    ];
    let mut service =
        skill::Service::from_entries(&entries, &project, &roots.home, &roots.cache).unwrap();
    let discovered = service.list().await.unwrap();
    let by_id = discovered
        .iter()
        .map(|info| (info.id.to_utf8().unwrap(), info))
        .collect::<BTreeMap<_, _>>();

    assert_eq!(
        skill::scope(by_id["proj-skill"], Some(&project), &roots),
        Some(Scope::Project)
    );
    assert_eq!(
        skill::scope(by_id["global-skill"], Some(&project), &roots),
        Some(Scope::Global)
    );
    assert_eq!(
        skill::scope(by_id["config-nested"], Some(&project), &roots),
        None
    );
    assert_eq!(
        skill::scope(by_id["repo-config-skill"], Some(&project), &roots),
        None
    );
    assert_eq!(skill::scope(by_id["ycoding"], Some(&project), &roots), None);

    let JsonValue::Object(builtin_json) = by_id["ycoding"].encode() else {
        panic!("expected skill JSON object");
    };
    assert_eq!(
        builtin_json.get(&"source".into()),
        Some(&JsonValue::String("builtin".into()))
    );
    fs::remove_dir_all(base).unwrap();
}
