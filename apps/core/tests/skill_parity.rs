use std::{fs, path::Path};
use ycoding_core::resources::{
    config::Entry,
    skill::{self, Service},
};
use ycoding_schema::{
    DomainDecode, parse_json,
    schema::AbsolutePath,
    skill::{Info, Source, SourceKind},
};

const YCODING: &str = include_str!("../src/resources/skill/bundled/ycoding/SKILL.md");
const CHATGPT_CONNECTORS: &str =
    include_str!("../src/resources/skill/bundled/chatgpt-connectors/SKILL.md");
const BROWSER_USE: &str = include_str!("../src/resources/skill/bundled/browser-use/SKILL.md");
const COMPUTER_USE: &str = include_str!("../src/resources/skill/bundled/computer-use/SKILL.md");
const REPORT: &str = include_str!("../src/resources/skill/bundled/report/SKILL.md");
const BUNDLED_IDS: [&str; 5] = [
    "ycoding",
    "chatgpt-connectors",
    "browser-use",
    "computer-use",
    "report",
];
const SNAPSHOT: &str = "\n\n## Runtime Diagnostics Snapshot\n\nThese values were captured when the built-in report skill was registered. Verify them before publishing.\n\n";

#[compio::test]
async fn catalog_refreshes_activation_metadata_and_removes_deleted_sources() {
    let root = std::env::temp_dir().join(format!(
        "ycoding-skill-refresh-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let directory = root.join("example");
    fs::create_dir_all(&directory).unwrap();
    let file = directory.join("SKILL.md");
    fs::write(&file, "---\nname: example\ndescription: example\nmetadata:\n  activation: auto\n  keywords: old phrase\n  tags: release\n---\nold content\n").unwrap();
    let mut service = Service::new(&root);
    service.source(Source::Directory(ycoding_schema::skill::DirectorySource {
        path: AbsolutePath::new(root.to_str().unwrap()).unwrap(),
    }));
    let first = service.list().await.unwrap();
    assert_eq!(first.len(), 1);
    let metadata = service.activation_metadata(&first[0]).unwrap();
    assert_eq!(
        metadata.get(&"tags".into()),
        Some(&ycoding_schema::JsonValue::String("release".into()))
    );
    assert_eq!(
        metadata.get(&"keywords".into()),
        Some(&ycoding_schema::JsonValue::String("old phrase".into()))
    );
    fs::write(&file, "---\nname: example\ndescription: example\nmetadata:\n  activation: auto\n  keywords: new phrase\n  tags: release\n---\nnew content\n").unwrap();
    assert!(service.changed(&file));
    let second = service.list().await.unwrap();
    let metadata = service.activation_metadata(&second[0]).unwrap();
    assert_eq!(
        metadata.get(&"activation".into()),
        Some(&ycoding_schema::JsonValue::String("auto".into()))
    );
    assert_eq!(
        metadata.get(&"tags".into()),
        Some(&ycoding_schema::JsonValue::String("release".into()))
    );
    assert_eq!(
        metadata.get(&"keywords".into()),
        Some(&ycoding_schema::JsonValue::String("new phrase".into()))
    );
    assert!(second[0].content.as_str().unwrap().contains("new content"));
    fs::write(&file, "---\nname: example\ndescription: example\nmetadata:\n  activation: auto\n  keywords: new phrase\n  tags: deploy\n---\nnew content\n").unwrap();
    assert!(service.changed(&file));
    let third = service.list().await.unwrap();
    let metadata = service.activation_metadata(&third[0]).unwrap();
    assert_eq!(
        metadata.get(&"activation".into()),
        Some(&ycoding_schema::JsonValue::String("auto".into()))
    );
    assert_eq!(
        metadata.get(&"tags".into()),
        Some(&ycoding_schema::JsonValue::String("deploy".into()))
    );
    fs::remove_file(&file).unwrap();
    assert!(service.changed(&file));
    assert!(service.list().await.unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn skill_sources_keep_bundled_then_ecosystem_then_ycoding_then_configured_order_and_dedupe() {
    let entries = vec![Entry::ClaudeDirectory("/home/test/.claude".into()), Entry::ClaudeDirectory("/repo/nested/.claude".into()), Entry::ClaudeDirectory("/repo/.claude".into()), Entry::AgentsDirectory("/home/test/.agents".into()), Entry::Directory("/global".into()), Entry::Directory("/repo/.ycoding".into()), Entry::Document { path: Some("/repo/ycoding.json".into()), info: parse_json(r#"{"skills":["./skills","~/shared","/global/skills","https://example.test/catalog","./skills"]}"#).unwrap() }];
    let mut service = Service::from_entries(
        &entries,
        Path::new("/repo/nested"),
        Path::new("/home/test"),
        Path::new("/fixture/cache"),
    )
    .unwrap();
    assert_eq!(
        service
            .sources()
            .iter()
            .map(|s| s.key().to_utf8().unwrap())
            .collect::<Vec<_>>(),
        [
            "embedded:ycoding",
            "embedded:chatgpt-connectors",
            "embedded:browser-use",
            "embedded:computer-use",
            "embedded:report",
            "directory:/home/test/.claude/skills",
            "directory:/repo/nested/.claude/skills",
            "directory:/repo/.claude/skills",
            "directory:/home/test/.agents/skills",
            "directory:/global/skill",
            "directory:/global/skills",
            "directory:/repo/.ycoding/skill",
            "directory:/repo/.ycoding/skills",
            "directory:/repo/nested/skills",
            "directory:/home/test/shared",
            "url:https://example.test/catalog"
        ]
    );
    assert!(service.changed(Path::new("/repo/nested/skills/x/SKILL.md")));
    assert!(!service.changed(Path::new("/repo/nested/skills-other/x.md")));
    assert_eq!(service.revision(), 1);
}

#[test]
fn skill_decoded_frontmatter_reads_unprefixed_string_metadata_and_retains_content() {
    let data = parse_json(r#"{"name":"z","description":"desc","metadata":{"display-name":"Display","slash":" TRUE ","activation":"manual","conflicts":" other , other","instruction-conflicts":" core/instructions "}}"#).unwrap();
    let info = skill::from_frontmatter(Path::new("/skills/z/SKILL.md"), &data, "Body\n").unwrap();
    assert_eq!(info.id, "z".into());
    assert_eq!(info.name, "Display".into());
    assert_eq!(info.slash, Some(true));
    assert_eq!(info.autoinvoke, Some(false));
    assert_eq!(info.content, "Body\n".into());
    assert_eq!(
        info.conflicts.as_ref().unwrap().skills,
        vec!["other".into()]
    );
    assert_eq!(info.conflicts.as_ref().unwrap().instructions.len(), 1);
    let plain = skill::from_frontmatter(
        Path::new("/skills/team/SKILL.md"),
        &parse_json(r#"{"name":"team","description":"Does work. Use when needed."}"#).unwrap(),
        "",
    )
    .unwrap();
    assert_eq!(plain.id, "team".into());
    assert_eq!(plain.name, "team".into());
    assert_eq!(plain.conflicts, None);
    assert_eq!(plain.slash, None);
    assert_eq!(plain.autoinvoke, None);
}

#[test]
fn skill_decoded_frontmatter_rejects_specification_violations_and_malformed_extensions() {
    for input in [
        r#"{}"#,
        r#"{"name":"x"}"#,
        r#"{"name":null,"description":"d"}"#,
        r#"{"name":"other","description":"d"}"#,
        r#"{"name":"x","description":"d","metadata":"plain"}"#,
        r#"{"name":"x","description":"d","metadata":{"conflicts":" "}}"#,
        r#"{"name":"x","description":"d","metadata":{"conflicts":["a"]}}"#,
        r#"{"name":"x","description":"d","metadata":{"instruction-conflicts":"Bad"}}"#,
    ] {
        assert!(
            skill::from_frontmatter(
                Path::new("/skills/x/SKILL.md"),
                &parse_json(input).unwrap(),
                "Body"
            )
            .is_err(),
            "{input}"
        );
    }
    let data = parse_json(r#"{"name":"x","description":"d","metadata":{"slash":"maybe","ycoding/conflicts":{"extra":1}}}"#).unwrap();
    let info = skill::from_frontmatter(Path::new("/skills/x/SKILL.md"), &data, "Body").unwrap();
    assert_eq!(info.slash, None);
    assert_eq!(info.conflicts, None);
    let source = ycoding_schema::skill::Source::decode(&parse_json(r#"{"type":"embedded","skill":{"id":"one","name":"One","location":"/builtin/one/SKILL.md","content":"body"}}"#).unwrap()).unwrap();
    let mut service = Service::new(Path::new("/fixture/cache"));
    service.source(source.clone());
    service.source(source);
    assert_eq!(service.sources().len(), 1);
    assert_eq!(service.embedded().len(), 1);
    assert_eq!(service.embedded()[0].content, "body".into());
    assert!(!service.changed(Path::new("/builtin/one/SKILL.md")));
    assert_eq!(service.revision(), 0);
}

#[compio::test]
async fn bundled_skills_lead_the_catalog_with_reference_metadata_and_content() {
    let interaction = [
        (
            "browser-use",
            "Browser use",
            BROWSER_USE,
            "/builtin/browser-use/SKILL.md",
        ),
        (
            "computer-use",
            "Computer use",
            COMPUTER_USE,
            "/builtin/computer-use/SKILL.md",
        ),
    ];
    let mut service = Service::from_entries(
        &[],
        Path::new("/fixture/repo"),
        Path::new("/fixture/home"),
        Path::new("/fixture/cache"),
    )
    .unwrap();
    let skills = service.list().await.unwrap();
    assert_eq!(ids(&skills), BUNDLED_IDS);
    assert_eq!(
        skills[0],
        Info {
            id: "ycoding".into(),
            name: "YCoding".into(),
            description: Some(description(YCODING).into()),
            slash: None,
            autoinvoke: None,
            conflicts: None,
            location: AbsolutePath::new("/builtin/ycoding/SKILL.md").unwrap(),
            content: body(YCODING).into(),
            source: Some(SourceKind::Builtin),
        }
    );
    let ycoding = skills[0].content.to_utf8().unwrap();
    for guidance in [
        "apps/core",
        "apps/runtime",
        "apps/protocol",
        "ycoding api session.get --param sessionID=<id>",
        "cargo build --locked -p ycoding-runtime --bin ycoding-runtime",
        "cargo test --locked -p <crate> --test <target> -- <case> --exact",
    ] {
        assert!(
            ycoding.contains(guidance),
            "missing native guidance: {guidance}"
        );
    }
    assert!(!ycoding.contains("bun run"));
    assert_eq!(
        Info {
            content: "".into(),
            ..skills[4].clone()
        },
        Info {
            id: "report".into(),
            name: "Report".into(),
            description: Some(description(REPORT).into()),
            slash: Some(true),
            autoinvoke: None,
            conflicts: None,
            location: AbsolutePath::new("/builtin/report/SKILL.md").unwrap(),
            content: "".into(),
            source: Some(SourceKind::Builtin),
        }
    );
    let content = skills[4].content.to_utf8().unwrap();
    let diagnostics = content
        .strip_prefix(body(REPORT))
        .unwrap()
        .strip_prefix(SNAPSHOT)
        .unwrap();
    assert_eq!(
        diagnostics
            .lines()
            .map(|line| line.split_once(": ").unwrap().0)
            .collect::<Vec<_>>(),
        [
            "- ycoding version",
            "- install/channel",
            "- OS",
            "- Terminal",
            "- Shell",
            "- Active plugins"
        ]
    );
    assert!(diagnostics.ends_with("\n- Active plugins: None found in config"));
    assert_eq!(
        skills[1],
        Info {
            id: "chatgpt-connectors".into(),
            name: "ChatGPT connectors".into(),
            description: Some(description(CHATGPT_CONNECTORS).into()),
            slash: None,
            autoinvoke: None,
            conflicts: None,
            location: AbsolutePath::new("/builtin/chatgpt-connectors/SKILL.md").unwrap(),
            content: body(CHATGPT_CONNECTORS).into(),
            source: Some(SourceKind::Builtin),
        }
    );
    let connectors = skills[1].content.to_utf8().unwrap();
    for literal in [
        "search({ query:",
        "tools.chatgpt.<connector>.<operation>",
        "`chatgpt_<connector ID>_<tool>_<hash>`",
        "tools.chatgpt.library.prepare",
        "tools.chatgpt.library.upload",
        "tools.chatgpt.library.list",
        "tools.chatgpt.library.download",
        "tools.chatgpt.library.materialize",
        "account_connectors.chatgpt.enabled",
        "returns text without structured data, Code Mode returns that text",
        "## Hosted file references",
        "`file_uri` with `file_id` and `download_url`",
        "`source_file` with those fields plus `file_name` and `mime_type`",
        "Neither a local path nor a Library `attachmentURI` or `fileID`",
        "If no authorized flow supplies the required reference, stop.",
        "Do not route the file through another tool to work around a denial.",
    ] {
        assert!(connectors.contains(literal), "{literal}");
    }
    for (actual, (id, name, source, path)) in skills[2..4].iter().zip(interaction) {
        assert_eq!(
            *actual,
            Info {
                id: id.into(),
                name: name.into(),
                description: Some(description(source).into()),
                slash: None,
                autoinvoke: None,
                conflicts: None,
                location: AbsolutePath::new(path).unwrap(),
                content: body(source).into(),
                source: Some(SourceKind::Builtin),
            }
        );
    }
    assert_eq!(
        service.embedded().into_iter().cloned().collect::<Vec<_>>(),
        skills
    );
}

#[test]
fn background_window_guidance_keeps_discovery_launch_and_stop_distinct() {
    let guide = body(COMPUTER_USE);
    for direction in [
        "selection.bundleID",
        "selection.targetID",
        "selection.launch",
        "only when asked to open",
        "switch away from the app",
        r#"operation: "stop""#,
        "Do not retry",
        "never replay",
    ] {
        assert!(
            guide.contains(direction),
            "missing background guidance: {direction}"
        );
    }
}

#[compio::test]
async fn configured_skills_replace_bundled_skills_in_their_catalog_position() {
    let root = std::env::temp_dir().join(format!("ycoding-bundled-skills-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("skills/ycoding")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let guide = root.join("skills/ycoding/SKILL.md");
    fs::write(
        &guide,
        "---\nname: ycoding\ndescription: Project guide. Use when working here.\nmetadata:\n  display-name: Project YCoding\n---\nProject guide",
    )
    .unwrap();
    fs::create_dir_all(root.join("skills/report")).unwrap();
    fs::write(
        root.join("skills/report/SKILL.md"),
        "---\nname: report\ndescription: Local report\n---\nLocal report body",
    )
    .unwrap();
    let mut service = Service::from_entries(
        &[Entry::Directory(root.clone())],
        &root,
        &root,
        &root.join("cache"),
    )
    .unwrap();
    let skills = service.list().await.unwrap();
    assert_eq!(ids(&skills), BUNDLED_IDS);
    assert_eq!(skills[0].name, "Project YCoding".into());
    assert_eq!(skills[0].content, "Project guide".into());
    assert_eq!(
        skills[0].location,
        AbsolutePath::new(guide.to_str().unwrap()).unwrap()
    );
    assert_eq!(skills[4].name, "report".into());
    assert_eq!(skills[4].description, Some("Local report".into()));
    assert_eq!(skills[4].slash, None);
    assert_eq!(skills[4].content, "Local report body".into());
    fs::remove_dir_all(root).unwrap();
}

#[compio::test]
#[cfg(unix)]
async fn catalog_notices_a_missing_root_and_a_dangling_directory_link_becoming_available() {
    let base = std::env::temp_dir().join(format!("ycoding-skill-link-{}", std::process::id()));
    fs::create_dir(&base).unwrap();
    let root = base.join("skills");
    let target = base.join("external");
    let mut service = Service::new(&base);
    service.source(Source::Directory(ycoding_schema::skill::DirectorySource {
        path: AbsolutePath::new(root.to_str().unwrap()).unwrap(),
    }));
    assert!(service.list().await.unwrap().is_empty());
    fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(&target, root.join("linked")).unwrap();
    assert!(service.list().await.unwrap().is_empty());
    fs::create_dir(&target).unwrap();
    fs::write(
        target.join("SKILL.md"),
        "---\nname: linked\ndescription: linked\n---\nbody",
    )
    .unwrap();
    assert_eq!(ids(&service.list().await.unwrap()), ["linked"]);
    fs::remove_dir_all(base).unwrap();
}

#[compio::test]
async fn catalog_rechecks_capabilities_and_new_sources_after_a_warm_list() {
    let base = Path::new("/fixture");
    let mut service = Service::from_entries(&[], base, base, base).unwrap();
    let original = service.list().await.unwrap();
    let mut added = original[0].clone();
    added.id = "new-skill".into();
    service.source(Source::Embedded(ycoding_schema::skill::EmbeddedSource {
        skill: added.clone(),
    }));
    assert_eq!(service.list().await.unwrap().last(), Some(&added));
    let entries = [Entry::Document {
        path: None,
        info: parse_json(r#"{"capabilities":{"skills":{"allow":["report"]}}}"#).unwrap(),
    }];
    service.configure(&entries, base, base).unwrap();
    assert_eq!(ids(&service.list().await.unwrap()), ["report"]);
    assert!(service.activation_metadata(&original[0]).is_none());
    service.configure(&[], base, base).unwrap();
    assert_eq!(service.list().await.unwrap().last(), Some(&added));
}

#[compio::test]
async fn skill_capability_selection_filters_bundled_skills() {
    for (capabilities, expected) in [
        (
            r#"{"skills":{"deny":["ycoding","chatgpt-connectors","browser-use","computer-use","report"]}}"#,
            &[][..],
        ),
        (r#"{"skills":{"allow":["rep*"]}}"#, &["report"][..]),
        (r#"{"skills":{"enabled":false}}"#, &[][..]),
    ] {
        let entries = [Entry::Document {
            path: None,
            info: parse_json(&format!(r#"{{"capabilities":{capabilities}}}"#)).unwrap(),
        }];
        let mut service = Service::from_entries(
            &entries,
            Path::new("/fixture/repo"),
            Path::new("/fixture/home"),
            Path::new("/fixture/cache"),
        )
        .unwrap();
        assert_eq!(
            ids(&service.list().await.unwrap()),
            expected,
            "{capabilities}"
        );
        assert_eq!(
            service
                .embedded()
                .iter()
                .map(|skill| skill.id.to_utf8().unwrap())
                .collect::<Vec<_>>(),
            expected,
            "{capabilities}"
        );
    }
}

#[cfg(unix)]
#[test]
fn report_diagnostics_follow_the_reference_snapshot() {
    let root =
        std::env::temp_dir().join(format!("ycoding-report-diagnostics-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("dot/plugins/folder.ts")).unwrap();
    fs::create_dir_all(root.join("dot/plugins/nested")).unwrap();
    fs::create_dir_all(root.join("dot/plugin")).unwrap();
    let root = fs::canonicalize(root).unwrap();
    for file in [
        "dot/plugins/b.ts",
        "dot/plugin/a.js",
        "dot/plugins/.hidden.js",
        "dot/plugins/notes.md",
        "dot/plugins/nested/c.ts",
    ] {
        fs::write(root.join(file), "").unwrap();
    }
    let location = root.join("work");
    let entries = [
        Entry::Document {
            path: Some(root.join("config/ycoding.json")),
            info: parse_json(r#"{"plugins":["zeta-package",{"package":"./local/plugin.ts","options":{"level":1}},"../shared/tool.js","file:///opt/plugins/a%20b.ts","-ycoding.command"]}"#).unwrap(),
        },
        Entry::Document {
            path: None,
            info: parse_json(r#"{"plugins":["./inline.ts"]}"#).unwrap(),
        },
        Entry::Directory(root.join("dot")),
        Entry::AgentsDirectory(root.join(".agents")),
    ];
    let mut plugins = [
        "zeta-package".to_owned(),
        root.join("config/local/plugin.ts").display().to_string(),
        root.join("shared/tool.js").display().to_string(),
        "/opt/plugins/a b.ts".to_owned(),
        "-ycoding.command".to_owned(),
        location.join("inline.ts").display().to_string(),
        root.join("dot/plugin/a.js").display().to_string(),
        root.join("dot/plugins/.hidden.js").display().to_string(),
        root.join("dot/plugins/b.ts").display().to_string(),
    ];
    plugins.sort();
    let uname = |flag: &str| {
        String::from_utf8(
            std::process::Command::new("uname")
                .arg(flag)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned()
    };
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    let system = format!("{} {} ({platform} {arch})", uname("-s"), uname("-r"));
    assert_eq!(
        diagnostics(
            &entries,
            &location,
            &[
                ("YCODING_VERSION", "1.2.3"),
                ("YCODING_CHANNEL", "beta"),
                ("TERM_PROGRAM", "Fixture"),
                ("TERM", ""),
                ("COLORTERM", "truecolor"),
                ("ComSpec", "C:\\Windows\\cmd.exe"),
                ("COMSPEC", "unused"),
            ]
        ),
        format!(
            "- ycoding version: 1.2.3\n- install/channel: beta\n- OS: {system}\n- Terminal: TERM_PROGRAM=Fixture, COLORTERM=truecolor\n- Shell: C:\\Windows\\cmd.exe\n- Active plugins: {}",
            plugins.join(", ")
        )
    );
    assert_eq!(
        diagnostics(
            &[],
            &location,
            &[
                ("YCODING_VERSION", ""),
                ("SHELL", ""),
                ("ComSpec", "unused")
            ]
        ),
        format!(
            "- ycoding version: {}\n- install/channel: local\n- OS: {system}\n- Terminal: Unavailable: terminal environment variables are not set\n- Shell: \n- Active plugins: None found in config",
            env!("CARGO_PKG_VERSION")
        )
    );
    assert!(
        diagnostics(&[], &location, &[])
            .contains("\n- Shell: Unavailable: shell environment variable is not set\n")
    );
    fs::remove_dir_all(root).unwrap();
}

fn diagnostics(entries: &[Entry], location: &Path, variables: &[(&str, &str)]) -> String {
    let sources = skill::builtin::sources(entries, location, |key| {
        variables
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| (*value).to_owned())
    })
    .unwrap();
    let [
        Source::Embedded(ycoding),
        Source::Embedded(_),
        Source::Embedded(_),
        Source::Embedded(_),
        Source::Embedded(report),
    ] = sources.as_slice()
    else {
        panic!("bundled skill sources");
    };
    assert_eq!(ycoding.skill.id, "ycoding".into());
    assert_eq!(report.skill.id, "report".into());
    report
        .skill
        .content
        .to_utf8()
        .unwrap()
        .strip_prefix(body(REPORT))
        .unwrap()
        .strip_prefix(SNAPSHOT)
        .unwrap()
        .to_owned()
}

fn ids(skills: &[Info]) -> Vec<String> {
    skills
        .iter()
        .map(|skill| skill.id.to_utf8().unwrap())
        .collect()
}

fn body(source: &str) -> &str {
    source.split_once("\n---\n").unwrap().1
}
fn description(source: &str) -> String {
    serde_json::from_str(
        source
            .lines()
            .find_map(|l| l.strip_prefix("description: "))
            .unwrap(),
    )
    .unwrap()
}
