use std::{fs, process::Command};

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
    let unmatched = r#"{"source":"recorded","measurement":"native-dry-run","task":"harness-task-fixture","round":1,"phase":"candidate","baseline":{"outcome":"completed","tokens":20,"latencyMs":15},"pairs":[],"unpaired":[{"reason":"mismatched-execution"}]}"#;
    fs::write(&path, unmatched).unwrap();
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
        .replace(r#""source":"synthetic""#, r#""source":"recorded","measurement":"native-dry-run","task":"harness-task-other","round":1,"phase":"candidate","baseline":{"outcome":"failed","tokens":20,"latencyMs":15}"#);
    fs::write(&path, wrong_pair).unwrap();
    assert!(!run().status.success());
    fs::remove_file(path).unwrap();
}
