use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use ycoding_runtime::launch::{HarnessOperation, LaunchError, Parsed, parse_launch};

fn now_ms() -> u128 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_millis()
}

fn parse(line: &str) -> Result<Parsed, LaunchError> {
    let args = line
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    parse_launch(&args, |key| (key == "HOME").then(|| "/synthetic".into()))
}

fn tree(directory: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut entries = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    entries.sort();
    entries
        .into_iter()
        .flat_map(|path| {
            if path.is_dir() {
                let mut nested = vec![(path.clone(), None)];
                nested.extend(tree(&path));
                nested
            } else {
                let content = fs::read(&path).unwrap();
                vec![(path, Some(content))]
            }
        })
        .collect()
}

#[test]
fn status_and_restore_select_their_own_action() {
    for (line, restores) in [("harness status", false), ("harness restore", true)] {
        let parsed = parse(line);
        assert!(
            matches!(&parsed, Ok(Parsed::HarnessLessons { restore, .. }) if *restore == restores),
            "{line}: {parsed:?}"
        );
    }
}

#[test]
fn every_other_command_form_in_the_usage_text_is_accepted() {
    for line in [
        "",
        "serve",
        "serve --hostname 127.0.0.1 --port 0 --service --cors http://localhost --meeting",
        "serve --stdio --frontend-executable /opt/ycoding",
    ] {
        assert!(matches!(parse(line), Ok(Parsed::Run(_))), "{line}");
    }
    assert!(matches!(parse("compact"), Ok(Parsed::Compact(_))));
    assert!(matches!(parse("--paths"), Ok(Parsed::Paths(_))));
    assert!(matches!(parse("--help"), Ok(Parsed::Help)));
    assert!(matches!(parse("--version"), Ok(Parsed::Version(_))));
    assert!(matches!(
        parse("harness report pairs.json"),
        Ok(Parsed::HarnessReport(path)) if path == Path::new("pairs.json")
    ));
    for scope in ["user", "repository"] {
        for (action, validates) in [("validate", true), ("adopt", false)] {
            let line = format!("harness {action} {scope} AGENTS.md before after");
            assert!(
                matches!(
                    parse(&line),
                    Ok(Parsed::HarnessAdopt {
                        operation: HarnessOperation::Adopt { validate_only, .. },
                        ..
                    }) if validate_only == validates
                ),
                "{line}"
            );
        }
    }
    assert!(matches!(
        parse("harness rollback transaction before after"),
        Ok(Parsed::HarnessAdopt {
            operation: HarnessOperation::Rollback { .. },
            ..
        })
    ));
    assert!(matches!(
        parse("harness plugin-init identity binary"),
        Ok(Parsed::HarnessPluginInit { .. })
    ));
}

#[test]
fn unknown_harness_words_and_extra_words_are_refused() {
    for line in [
        "harness",
        "harness bogus",
        "harness status extra",
        "harness restore extra",
        "harness status --paths",
        "harness restore one two",
    ] {
        assert!(matches!(parse(line), Err(LaunchError::Usage(_))), "{line}");
    }
}

#[cfg(unix)]
#[test]
fn status_writes_nothing_and_restore_keeps_existing_files() {
    use std::os::unix::fs::symlink;

    let home = std::env::temp_dir().join(format!("ycoding-harness-readonly-{}", now_ms()));
    let harness = home.join(".ycoding/data/repositories/repo_fixture/harness");
    let lessons = "repository/repo_fixture/experiences";
    let archive = harness.join("experience-archive").join(lessons);
    let current = harness.join("experience").join(lessons);
    let legacy = home.join(".local/share/ycoding/marker");
    for directory in [archive.as_path(), &current, legacy.parent().unwrap()] {
        fs::create_dir_all(directory).unwrap();
    }
    fs::write(archive.join("one.md"), "archived one").unwrap();
    fs::write(archive.join("two.md"), "archived two").unwrap();
    fs::write(current.join("one.md"), "kept").unwrap();
    for name in ["folder.md", "dangling.md", "linked.md"] {
        fs::write(archive.join(name), name).unwrap();
    }
    let outside = home.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(current.join("folder.md")).unwrap();
    symlink(outside.join("absent"), current.join("dangling.md")).unwrap();
    fs::write(outside.join("linked"), "outside").unwrap();
    symlink(outside.join("linked"), current.join("linked.md")).unwrap();
    let other = "repository/repo_linked/experiences";
    let archived_other = harness.join("experience-archive").join(other);
    fs::create_dir_all(&archived_other).unwrap();
    fs::write(archived_other.join("behind.md"), "behind a link").unwrap();
    let linked_folder = harness.join("experience/repository/repo_linked");
    symlink(&outside, &linked_folder).unwrap();
    fs::write(&legacy, "legacy").unwrap();
    let archived = tree(&harness.join("experience-archive"));
    let run = |action: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(["harness", action])
            .env_clear()
            .env("HOME", &home)
            .env("TMPDIR", &home)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    fs::remove_file(current.join("dangling.md")).unwrap();
    fs::remove_file(&linked_folder).unwrap();
    let emulator = home.join(".cache/rosetta");
    fs::create_dir_all(&emulator).unwrap();
    let written = || {
        tree(&home)
            .into_iter()
            .filter(|(path, _)| path == &emulator || !path.starts_with(&emulator))
            .collect::<Vec<_>>()
    };
    let before = written();
    run("status");
    assert_eq!(written(), before, "status must write nothing");
    symlink(outside.join("absent"), current.join("dangling.md")).unwrap();
    symlink(&outside, &linked_folder).unwrap();
    let kept = [
        current.join("dangling.md"),
        current.join("folder.md"),
        current.join("linked.md"),
        current.join("one.md"),
        linked_folder.clone(),
    ];
    let listed = |output: &str| {
        for path in &kept {
            assert!(
                output.contains(&format!("\n  {}", path.display())),
                "{path:?}: {output}"
            );
        }
    };
    let first = run("restore");
    assert!(first.contains("1 earlier lesson files restored"), "{first}");
    assert!(first.contains("5 paths already there"), "{first}");
    listed(&first);
    assert_eq!(fs::read_to_string(current.join("one.md")).unwrap(), "kept");
    assert_eq!(
        fs::read_to_string(current.join("two.md")).unwrap(),
        "archived two"
    );
    assert!(!outside.join("absent").exists());
    assert_eq!(
        fs::read_to_string(outside.join("linked")).unwrap(),
        "outside"
    );
    assert!(!outside.join("experiences").exists());
    let second = run("restore");
    assert!(!second.contains("lesson files restored"), "{second}");
    assert!(second.contains("6 paths already there"), "{second}");
    listed(&second);
    assert_eq!(tree(&harness.join("experience-archive")), archived);
    assert_eq!(fs::read_to_string(&legacy).unwrap(), "legacy");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn comparison_retention_refuses_undated_expired_and_linkable_native_receipts() {
    let path = std::env::temp_dir().join(format!(
        "ycoding-harness-comparison-retention-{}.json",
        std::process::id()
    ));
    let native = r#"{"source":"recorded","measurement":"native-dry-run","task":"harness-task-fixture","round":1,"phase":"candidate","baseline":{"outcome":"completed","tokens":20,"latencyMs":15},"pairs":[],"unpaired":[{"reason":"mismatched-execution"}]}"#;
    let with = |fields: &str| format!("{{{fields},{}", &native[1..]);
    let now = now_ms();
    for (input, error) in [
        (native.to_owned(), Some("no trusted retention timestamp")),
        (
            with(&format!(r#""recordedAtMs":{}"#, now - 8 * 86_400_000)),
            Some("expired"),
        ),
        (
            with(&format!(r#""recordedAtMs":{now},"runID":"evt_fixture""#)),
            Some("legacy identifier"),
        ),
        (
            with(&format!(r#""recordedAtMs":{now},"runRef":"fixture""#)),
            Some("legacy identifier"),
        ),
        (with(&format!(r#""recordedAtMs":{now}"#)), None),
    ] {
        fs::write(&path, &input).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(["harness", "report"])
            .arg(&path)
            .output()
            .unwrap();
        if let Some(error) = error {
            assert!(!result.status.success());
            assert!(result.stdout.is_empty());
            assert!(String::from_utf8_lossy(&result.stderr).contains(error));
        } else {
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), input);
    }
    fs::remove_file(path).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn native_operator_adoption_commits_only_exact_approved_bytes() {
    use ycoding_core::platform::{git, worktree};

    let root = std::env::temp_dir().join(format!("ycoding-native-adoption-{}", std::process::id()));
    let config_home = root.join("config");
    let state_home = root.join("state");
    let data_home = root.join("data");
    let config = config_home.join("ycoding");
    let state = state_home.join("ycoding/harness");
    let checkout = root.join("checkout");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&state).unwrap();
    fs::create_dir_all(data_home.join("ycoding")).unwrap();
    fs::create_dir_all(&checkout).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&checkout)
            .status()
            .unwrap()
            .success()
    );
    let repo = git::Service::new(64 * 1024)
        .discover(&checkout)
        .unwrap()
        .unwrap();
    let key = worktree::repository_key(&repo, "test", &checkout).unwrap();
    let source = config.join("AGENTS.md");
    let before = root.join("before");
    let after = root.join("after");
    fs::write(&source, b"abc").unwrap();
    fs::write(&before, b"abc").unwrap();
    fs::write(&after, b"").unwrap();
    let command = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(arguments)
            .arg(&before)
            .arg(&after)
            .current_dir(&checkout)
            .env("HOME", &root)
            .env("XDG_CONFIG_HOME", &config_home)
            .env("XDG_STATE_HOME", &state_home)
            .env("XDG_DATA_HOME", &data_home)
            .env_remove("YCODING_CONFIG_DIR")
            .env_remove("YCODING_CHANNEL")
            .output()
            .unwrap()
    };
    let invoke = || command(&["harness", "adopt", "user", "AGENTS.md"]);
    assert!(!invoke().status.success());
    fs::write(
        config.join("ycoding.jsonc"),
        r#"{"harness":{"enabled":true}}"#,
    )
    .unwrap();
    assert!(!invoke().status.success());
    assert_eq!(fs::read(&source).unwrap(), b"abc");
    fs::write(state.join("approvals.json"), format!(
        r#"{{"schemaVersion":1,"plugins":[],"resources":[{{"repositoryId":"{key}","scope":"user","path":"AGENTS.md","beforeSha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad","afterSha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}}]}}"#
    )).unwrap();
    let adopted = invoke();
    assert!(
        adopted.status.success(),
        "{}",
        String::from_utf8_lossy(&adopted.stderr)
    );
    assert!(fs::read(&source).unwrap().is_empty());
    assert!(!invoke().status.success());
    let lineage = data_home
        .join("ycoding/repositories")
        .join(&key)
        .join("harness/adoptions");
    let records = fs::read_dir(&lineage)
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert!(records.iter().any(|item| item.contains("\"committed\"")));
    assert!(
        records
            .iter()
            .any(|item| item.contains("\"conflict-before-exchange\""))
    );
    let transaction = String::from_utf8(adopted.stdout).unwrap();
    let transaction = transaction.trim();
    assert!(lineage.join(format!("{transaction}.jsonl")).is_file());
    let rollback = || command(&["harness", "rollback", transaction]);
    assert!(!rollback().status.success());
    let path = state.join("approvals.json");
    let mut approvals = fs::read_to_string(&path).unwrap();
    approvals = approvals
        .replace(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "SWAP",
        )
        .replace(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        )
        .replace(
            "SWAP",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        );
    fs::write(path, approvals).unwrap();
    let restored = rollback();
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stderr)
    );
    assert_eq!(fs::read(&source).unwrap(), b"abc");
    assert!(fs::read_dir(lineage).unwrap().any(|entry| {
        let body = fs::read_to_string(entry.unwrap().path()).unwrap();
        body.contains(&format!("\"rollbackOf\":\"{transaction}\""))
            && body.contains("\"committed\"")
    }));
    // The active #96 role layout is editable, but adoption cannot change
    // agent configuration frontmatter even with a matching byte grant.
    let role = config.join("agents/god.md");
    fs::create_dir_all(role.parent().unwrap()).unwrap();
    let original = b"---\nbuiltin_role: true\ndescription: God\n---\nOriginal role.\n";
    let modified_permissions = b"---\nbuiltin_role: true\ndescription: God\npermissions:\n  bash: allow\n---\nRevised role.\n";
    let revised_body = b"---\nbuiltin_role: true\ndescription: God\n---\nRevised role.\n";
    fs::write(&role, original).unwrap();
    fs::write(&before, original).unwrap();
    let approve = |replacement: &[u8]| {
        use ycoding_core::resources::memory::format::sha256;
        fs::write(&after, replacement).unwrap();
        fs::write(
            state.join("approvals.json"),
            format!(
                r#"{{"schemaVersion":1,"plugins":[],"resources":[{{"repositoryId":"{key}","scope":"user","path":"agents/god.md","beforeSha256":"{}","afterSha256":"{}"}}]}}"#,
                sha256(original), sha256(replacement),
            ),
        )
        .unwrap();
    };
    let adopt_role = || command(&["harness", "adopt", "user", "agents/god.md"]);
    approve(modified_permissions);
    let denied = adopt_role();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("must preserve frontmatter"));
    assert_eq!(fs::read(&role).unwrap(), original);
    approve(revised_body);
    let validate = || command(&["harness", "validate", "user", "agents/god.md"]);
    let entries = || {
        fs::read_dir(
            data_home
                .join("ycoding/repositories")
                .join(&key)
                .join("harness/adoptions"),
        )
        .unwrap()
        .count()
    };
    let count = entries();
    let preflight = validate();
    assert!(
        preflight.status.success(),
        "{}",
        String::from_utf8_lossy(&preflight.stderr)
    );
    assert_eq!(preflight.stdout, b"valid\n");
    assert_eq!(fs::read(&role).unwrap(), original);
    assert_eq!(entries(), count);
    fs::write(&role, b"concurrent edit").unwrap();
    assert!(!validate().status.success());
    assert_eq!(entries(), count);
    fs::write(&role, original).unwrap();

    let revised = adopt_role();
    assert!(
        revised.status.success(),
        "{}",
        String::from_utf8_lossy(&revised.stderr)
    );
    assert_eq!(fs::read(&role).unwrap(), revised_body);
    let roots = ycoding_core::resources::config::Roots::runtime(
        &root,
        &root,
        &[
            (
                "XDG_CONFIG_HOME".to_string(),
                config_home.display().to_string(),
            ),
            (
                "XDG_STATE_HOME".to_string(),
                state_home.display().to_string(),
            ),
            ("XDG_DATA_HOME".to_string(), data_home.display().to_string()),
        ]
        .into(),
    )
    .unwrap();
    roots.initialize().unwrap();
    let agents = ycoding_core::resources::agent::builtin::catalog(
        &roots,
        ycoding_core::ycoding_schema::session_scope::Scope::Bound,
    )
    .unwrap();
    let system = agents
        .iter()
        .find(|agent| agent.id.as_str() == Some("god"))
        .and_then(|agent| agent.system.as_ref())
        .and_then(|system| system.as_str())
        .unwrap();
    assert!(system.contains("Revised role."));
    assert!(!system.contains("Original role."));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_report_distinguishes_fixture_pipeline_from_improvement() {
    let path = std::env::temp_dir().join(format!(
        "ycoding-harness-report-{}.json",
        std::process::id()
    ));
    let fixture = r#"{"source":"synthetic","pairs":[{"task":"fixture","baseline":{"outcome":"failed","tokens":20,"latencyMs":15},"candidate":{"outcome":"completed","tokens":30,"latencyMs":12}}]}"#;
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(["harness", "report"])
            .arg(&path)
            .output()
            .unwrap()
    };
    fs::write(&path, fixture).unwrap();
    let result = run();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(report.contains(r#""basis":"pipeline-fixture""#));
    assert!(report.contains(r#""improvementEstablished":false"#));
    assert!(report.contains(r#""tokenDelta":10"#));
    assert!(report.contains(r#""latencyMsDelta":-3"#));
    fs::write(&path, fixture.replace(r#""tokens":20"#, r#""tokens":null"#)).unwrap();
    let result = run();
    assert!(result.status.success());
    let partial = String::from_utf8(result.stdout).unwrap();
    assert!(partial.contains(r#""tokens":null"#));
    assert!(!partial.contains("tokenDelta"));
    assert!(partial.contains(r#""latencyMsDelta":-3"#));
    fs::write(&path, fixture.replace("synthetic", "recorded")).unwrap();
    let result = run();
    assert!(result.status.success());
    assert!(
        String::from_utf8(result.stdout)
            .unwrap()
            .contains("observational-pairs")
    );
    fs::write(&path, fixture.replace(r#""tokens":20"#, r#""tokens":-1"#)).unwrap();
    assert!(!run().status.success());
    let unmatched = format!(
        r#"{{"source":"recorded","measurement":"native-dry-run","recordedAtMs":{},"task":"harness-task-fixture","round":1,"phase":"candidate","baseline":{{"outcome":"completed","tokens":20,"latencyMs":15}},"pairs":[],"unpaired":[{{"reason":"mismatched-execution"}}]}}"#,
        now_ms()
    );
    fs::write(&path, &unmatched).unwrap();
    let result = run();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report = String::from_utf8(result.stdout).unwrap();
    assert!(report.contains("mismatched-execution"));
    assert!(!report.contains("tokenDelta"));
    for reason in [
        "baseline-sufficient",
        "proposal-unavailable",
        "proposal-invalid",
    ] {
        fs::write(&path, unmatched.replace("mismatched-execution", reason)).unwrap();
        let result = run();
        assert!(result.status.success(), "{reason}");
        let report = String::from_utf8(result.stdout).unwrap();
        assert!(report.contains(reason));
        assert!(!report.contains("tokenDelta"));
    }
    let wrong_pair = fixture
        .replace(r#""source":"synthetic""#, &format!(r#""source":"recorded","measurement":"native-dry-run","recordedAtMs":{},"task":"harness-task-other","round":1,"phase":"candidate","baseline":{{"outcome":"failed","tokens":20,"latencyMs":15}}"#, now_ms()))
        .replace(r#""task":"fixture""#, &format!(r#""task":"harness-task-fixture","candidateID":"{}""#, "c".repeat(64)));
    fs::write(&path, wrong_pair).unwrap();
    let result = run();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("does not match its task and baseline")
    );
    fs::remove_file(path).unwrap();
}

#[test]
fn paired_report_refuses_dry_run_verification_and_keeps_actual_cost_separate() {
    let path = std::env::temp_dir().join(format!(
        "ycoding-harness-lineage-{}.json",
        std::process::id()
    ));
    let run = |input: &str| {
        fs::write(&path, input).unwrap();
        Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(["harness", "report"])
            .arg(&path)
            .output()
            .unwrap()
    };
    let metrics = |tokens, cost| {
        format!(
            r#"{{"outcome":"completed","tokens":{tokens},"latencyMs":12,"tokenBasis":"measured","costMicrousd":{cost}}}"#
        )
    };
    let recorded = format!(
        r#"{{"source":"recorded","pairs":[{{"task":"opaque","baseline":{},"candidate":{}}}]}}"#,
        metrics(20, 8),
        metrics(22, 11)
    );
    let output = run(&recorded);
    assert!(output.status.success());
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains(r#""costMicrousdDelta":3"#));
    assert!(report.contains(r#""improvementEstablished":false"#));
    let finding = "a".repeat(64);
    let candidate = "b".repeat(64);
    let version = "a".repeat(32);
    let baseline = r#"{"outcome":"completed","tokens":30,"latencyMs":20,"tokenBasis":"estimated","costMicrousd":null}"#;
    let dry = format!(
        r#"{{
        "source":"recorded","measurement":"native-dry-run","recordedAtMs":{},"task":"harness-task-fixture","round":1,"phase":"verification",
        "finding": {{"id":"{finding}","kind":"baseline-screening","baseVersion":"hv_{version}","evidenceIDs":[]}},
        "result":"fixture-verified","parentCandidateIDs":["{candidate}"], "baseline":{baseline},
        "pairs":[{{"task":"harness-task-fixture","candidateID":"{candidate}","findingID":"{finding}","baseline":{baseline},"candidate":{baseline},"eligibility":"eligible"}}],"unpaired":[]
    }}"#,
        now_ms()
    );
    assert!(!run(&dry).status.success());
    let dry = dry.replace("fixture-verified", "advisory-only");
    let output = run(&dry);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains(r#""reportedFixtureVerification":false"#));
    assert!(!report.contains("costMicrousdDelta"));
    let mismatched = dry.replace(
        &format!(r#""findingID":"{finding}""#),
        &format!(r#""findingID":"{}""#, "c".repeat(64)),
    );
    assert!(!run(&mismatched).status.success());
    fs::remove_file(path).unwrap();
}

#[test]
fn status_and_restore_cover_every_repository_store() {
    let root = std::env::temp_dir().join(format!("ycoding-harness-status-{}", now_ms()));
    let data = root.join("data");
    let harness = data.join("ycoding/repositories/repo_fixture/harness");
    let lesson = harness.join("experience/repository/repo_fixture/experiences/one.md");
    std::fs::create_dir_all(lesson.parent().unwrap()).unwrap();
    std::fs::write(
        &lesson,
        "---\ntype: Experience\nx-ycoding-cue: \"cue\"\nx-ycoding-lesson: \"text\"\n---\n",
    )
    .unwrap();
    let run = |action: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(["harness", action])
            .env_clear()
            .env("HOME", &root)
            .env("TMPDIR", &root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_DATA_HOME", &data)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    };
    let waiting = run("status");
    assert!(
        waiting.contains("repo_fixture") && waiting.contains("waiting: 1 earlier lesson files"),
        "{waiting}"
    );
    ycoding_core::harness::Ledger::new(&harness)
        .import()
        .unwrap();
    assert!(!lesson.exists());
    let imported = run("status");
    for line in [
        "lessons: 0 active, 1 candidate, 0 retired",
        "delivered: 0 matches",
        "withheld: 0 matches",
        "no claim before 30 matches in each group",
        "cost: 0 reflection requests",
        "last save: never",
        "last error: none",
    ] {
        assert!(imported.contains(line), "{line}: {imported}");
    }
    assert!(run("restore").contains("1 earlier lesson files restored"));
    assert!(lesson.is_file());
    std::fs::remove_dir_all(root).unwrap();
}
