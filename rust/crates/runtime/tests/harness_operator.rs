#![cfg(target_os = "linux")]

use std::{fs, process::Command};
use ycoding_core::platform::{git, worktree};

#[test]
fn native_operator_adoption_commits_only_exact_approved_bytes() {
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
    fs::remove_dir_all(root).unwrap();
}
