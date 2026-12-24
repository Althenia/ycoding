use super::{Directory, Isolated, read, string};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Output,
};

fn config(directory: &Directory) -> PathBuf {
    directory.0.join("config/ycoding")
}

fn run(directory: &Directory, args: &[&str]) -> (Option<i32>, String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = directory
        .isolated("test-v1", "latest")
        .args(args)
        .output()
        .unwrap();
    (
        status.code(),
        String::from_utf8(stdout).unwrap(),
        String::from_utf8(stderr).unwrap(),
    )
}

fn boot(directory: &Directory) {
    let (mut runtime, url, password, instance) = super::service(directory, "latest");
    let registration = read(&directory.registration("latest"));
    assert_eq!(string(&registration, "url"), url);
    assert_eq!(
        super::request(
            &url,
            "/api/service/stop",
            Some(&password),
            Some(&format!("{{\"instanceID\":\"{instance}\"}}")),
        )
        .1,
        "{\"accepted\":true}",
    );
    assert!(runtime.wait().success());
}

fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.ends_with(".backups") {
                continue;
            }
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path.strip_prefix(root).unwrap().to_str().unwrap().into();
                files.insert(name, fs::read(path).unwrap());
            }
        }
    }
    files
}

fn count(files: &BTreeMap<String, Vec<u8>>, directory: &str) -> usize {
    files
        .keys()
        .filter(|path| path.starts_with(directory))
        .count()
}

fn append(path: &Path, text: &str) {
    let content = fs::read_to_string(path).unwrap();
    fs::write(path, content + text).unwrap();
}

fn backups(config: &Path) -> usize {
    fs::read_dir(config.join(".backups")).map_or(0, |entries| {
        entries
            .filter(|entry| entry.as_ref().unwrap().path().is_dir())
            .count()
    })
}

#[test]
fn a_restart_restores_only_missing_mandatory_files_and_changes_nothing_that_exists() {
    let directory = Directory::new();
    let config = config(&directory);
    boot(&directory);
    let seeded = files(&config);
    assert_eq!(count(&seeded, "prompts/"), 6);
    assert_eq!(count(&seeded, "agents/"), 17);
    assert_eq!(count(&seeded, "commands/"), 21);
    assert_eq!(count(&seeded, "guardrails/"), 10);
    assert!(seeded.contains_key("commands/dev:analyze.md"));
    assert!(seeded.contains_key("ycoding.jsonc"));
    assert!(seeded.keys().all(|path| !path.starts_with('.')));

    append(&config.join("prompts/main.md"), "My own rule.\n");
    append(&config.join("agents/god.md"), "My own duty.\n");
    fs::remove_file(config.join("commands/learn.md")).unwrap();
    fs::create_dir(config.join("agents/builtin")).unwrap();
    for (path, content) in [
        ("prompts/base.txt", "Old provider prompt.\n"),
        ("prompts/occam.md", "Misplaced role.\n"),
        ("agents/builtin/occam.md", "Earlier tier.\n"),
        ("prompts/codex.md", "My Codex prompt.\n"),
    ] {
        fs::write(config.join(path), content).unwrap();
    }
    let edited = files(&config);
    for path in ["prompts/project.md", "prompts/base.md", "agents/zeus.md"] {
        fs::remove_file(config.join(path)).unwrap();
    }

    boot(&directory);
    assert_eq!(files(&config), edited);
    assert!(!config.join(".legacy-prompts-v1").exists());
}

#[test]
fn config_update_backs_up_replaces_shipped_bodies_and_restore_puts_them_back() {
    let directory = Directory::new();
    let config = config(&directory);

    let (code, output, error) = run(&directory, &["config", "update"]);
    assert_eq!(code, Some(0), "{error}");
    assert!(output.contains("added     prompts/main.md"), "{output}");
    let ignore = config.join(".backups/.gitignore");
    assert_eq!(fs::read_to_string(&ignore).unwrap(), "*\n");
    fs::remove_file(&ignore).unwrap();
    let shipped = files(&config);
    assert_eq!(count(&shipped, "commands/"), 21);
    assert!(!shipped.contains_key("prompts/codex.md"));
    assert!(!shipped.contains_key("ycoding.jsonc"));
    assert!(!directory.0.join("data").exists());

    let main = config.join("prompts/main.md");
    fs::write(&main, "---\nid: main\ndescription: Mine\n---\nOld main.\n").unwrap();
    let god = fs::read_to_string(config.join("agents/god.md")).unwrap();
    let own_god = god.replacen("---\n", "---\nmodel: fixture/mine\n", 1);
    fs::write(
        config.join("agents/god.md"),
        own_god.clone() + "Old duty.\n",
    )
    .unwrap();
    let own_agent = "---\ndescription: My zeus\n---\nMine.\n";
    fs::write(config.join("agents/zeus.md"), own_agent).unwrap();
    fs::write(
        config.join("commands/learn.md"),
        "---\ndescription: Old\nmodel: fixture/mine\nsubtask: true\n---\nOld learn.\n",
    )
    .unwrap();
    fs::remove_file(config.join("commands/dev:plan.md")).unwrap();
    fs::write(config.join("prompts/codex.md"), "Old Codex.\n").unwrap();
    for (path, content) in [
        ("ycoding.jsonc", "{\"username\":\"me\"}\n"),
        ("commands/mine.md", "Mine.\n"),
        ("AGENTS.md", "Mine.\n"),
    ] {
        fs::write(config.join(path), content).unwrap();
    }
    let before = files(&config);
    let taken = backups(&config);

    let (code, listing, error) = run(&directory, &["config", "update", "--check"]);
    assert_eq!(code, Some(1), "{error}");
    for expected in [
        "updated   prompts/main.md",
        "updated   prompts/codex.md",
        "updated   agents/god.md",
        "updated   commands/learn.md",
        "added     commands/dev:plan.md",
        "kept      agents/zeus.md (your own agent",
        "1 added, 4 updated, 1 kept",
        "Nothing was written.",
    ] {
        assert!(listing.contains(expected), "{expected}: {listing}");
    }
    assert_eq!(files(&config), before);
    assert_eq!(backups(&config), taken);

    let (code, output, error) = run(&directory, &["config", "update"]);
    assert_eq!(code, Some(0), "{error}");
    assert!(
        output.contains("Undo with: ycoding config restore"),
        "{output}"
    );
    assert_eq!(fs::read_to_string(&ignore).unwrap(), "*\n");
    let updated = files(&config);
    assert_eq!(
        String::from_utf8(updated["prompts/main.md"].clone()).unwrap(),
        format!(
            "---\nid: main\ndescription: Mine\n---\n{}",
            String::from_utf8(shipped["prompts/main.md"].clone())
                .unwrap()
                .split_once("\n---\n")
                .unwrap()
                .1
        )
    );
    assert_eq!(updated["agents/god.md"], own_god.into_bytes());
    assert_eq!(updated["agents/zeus.md"], own_agent.as_bytes());
    let learn = String::from_utf8(updated["commands/learn.md"].clone()).unwrap();
    assert!(
        learn.contains("model: fixture/mine\nsubtask: true\n---"),
        "{learn}"
    );
    assert!(!learn.contains("Old learn."));
    assert_eq!(
        updated["commands/dev:plan.md"],
        shipped["commands/dev:plan.md"]
    );
    assert_ne!(updated["prompts/codex.md"], before["prompts/codex.md"]);
    for path in ["ycoding.jsonc", "commands/mine.md", "AGENTS.md"] {
        assert_eq!(updated[path], before[path]);
    }
    assert_eq!(backups(&config), taken + 1);

    let (code, output, _) = run(&directory, &["config", "update"]);
    assert_eq!(code, Some(0));
    assert!(output.contains("Already up to date"), "{output}");
    assert_eq!(backups(&config), taken + 1);
    assert_eq!(run(&directory, &["config", "update", "--check"]).0, Some(0));

    append(&main, "Edited after the update.\n");
    let edited = fs::read(&main).unwrap();
    append(&config.join("commands/dev:plan.md"), "Keep me.\n");
    let plan = fs::read(config.join("commands/dev:plan.md")).unwrap();
    let (code, output, error) = run(&directory, &["config", "restore"]);
    assert_eq!(code, Some(0), "{error}");
    assert!(
        output.contains("kept      commands/dev:plan.md (edited since the update)"),
        "{output}"
    );
    let mut expected = before.clone();
    expected.insert("commands/dev:plan.md".into(), plan);
    assert_eq!(files(&config), expected);
    let saved = output
        .lines()
        .find_map(|line| line.strip_prefix("Your edited files were saved in "))
        .unwrap();
    assert_eq!(
        fs::read(Path::new(saved).join("prompts/main.md")).unwrap(),
        edited
    );

    let (code, output, _) = run(&directory, &["config", "restore"]);
    assert_eq!(code, Some(0));
    assert!(output.contains("Already restored"), "{output}");

    let root = config.join(".backups");
    let holding_edits = root.join("19990101-000000");
    let saved_edit = holding_edits
        .join(Path::new(saved).file_name().unwrap())
        .join("prompts/main.md");
    fs::rename(Path::new(saved).parent().unwrap(), &holding_edits).unwrap();
    let older = (1..=11)
        .map(|serial| root.join(format!("19990101-0000{serial:02}")))
        .collect::<Vec<_>>();
    for backup in &older {
        fs::create_dir(backup).unwrap();
        fs::write(backup.join("manifest"), "").unwrap();
    }
    assert_eq!(run(&directory, &["config", "update"]).0, Some(0));
    assert_eq!(fs::read(saved_edit).unwrap(), edited);
    assert!(!older[0].exists());
    assert!(older[10].exists());
}

#[cfg(unix)]
#[test]
fn a_config_update_that_cannot_finish_changes_nothing() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let directory = Directory::new();
    let config = config(&directory);
    assert_eq!(run(&directory, &["config", "update"]).0, Some(0));
    let main = config.join("prompts/main.md");
    fs::write(&main, "Old main.\n").unwrap();
    append(&config.join("agents/god.md"), "Old duty.\n");
    let before = files(&config);
    let taken = backups(&config);
    let agents = config.join("agents");
    let permissions = fs::metadata(&agents).unwrap().permissions();

    fs::set_permissions(&agents, fs::Permissions::from_mode(0o500)).unwrap();
    let (code, _, error) = run(&directory, &["config", "update"]);
    fs::set_permissions(&agents, permissions).unwrap();
    assert_eq!(code, Some(1));
    assert!(
        error.contains("agents/god.md") && error.contains("Nothing was changed."),
        "{error}"
    );
    assert_eq!(files(&config), before);
    assert_eq!(backups(&config), taken);

    let lock = fs::File::open(config.join(".backups/lock")).unwrap();
    lock.lock().unwrap();
    let (code, _, error) = run(&directory, &["config", "update"]);
    drop(lock);
    assert_eq!(code, Some(1));
    assert!(
        error.contains("Another `ycoding config` command is running"),
        "{error}"
    );
    assert_eq!(files(&config), before);

    let outside = directory.0.join("outside.md");
    fs::write(&outside, "Elsewhere.\n").unwrap();
    fs::remove_file(&main).unwrap();
    symlink(&outside, &main).unwrap();
    let (code, _, error) = run(&directory, &["config", "update"]);
    assert_eq!(code, Some(1));
    assert!(
        error.contains("symbolic link") && error.contains("main.md"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(outside).unwrap(), "Elsewhere.\n");
}
