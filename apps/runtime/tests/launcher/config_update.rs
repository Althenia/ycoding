use super::{Directory, Isolated, read, string, support};
use prost::Message;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::{Duration, Instant},
};
use support::{Client, basic, session_scope, success, text};
use ycoding_protocol::v5;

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
        genuine(backup);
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

fn plant(folder: &Path, records: &[(&str, &str)]) {
    let mut manifest = String::new();
    for (action, path) in records {
        manifest.push_str(&format!("{action} {path}\n"));
        let copies: &[&str] = if *action == "added" {
            &["written"]
        } else {
            &["files", "written"]
        };
        for kind in copies {
            let copy = folder.join(kind).join(path);
            fs::create_dir_all(copy.parent().unwrap()).unwrap();
            fs::write(copy, "Planted.\n").unwrap();
        }
    }
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("manifest"), manifest).unwrap();
}

fn genuine(folder: &Path) {
    plant(folder, &[("updated", "prompts/main.md")]);
}

fn plant_genuine(root: &Path, year: &str, count: u32) -> Vec<PathBuf> {
    (1..=count)
        .map(|serial| {
            let folder = root.join(format!("{year}0101-{serial:06}"));
            genuine(&folder);
            folder
        })
        .collect()
}

fn folders(root: &Path) -> usize {
    fs::read_dir(root)
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().path().is_dir())
        .count()
}

fn edit_every_shipped_file(config: &Path) {
    for path in files(config).keys() {
        if ["prompts/", "agents/", "commands/"]
            .iter()
            .any(|directory| path.starts_with(directory))
        {
            append(&config.join(path), "My old line.\n");
        }
    }
}

fn without_temporaries(mut files: BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
    files.retain(|path, _| {
        let name = path.rsplit('/').next().unwrap();
        !(name.starts_with(".update-") && name.ends_with(".tmp"))
    });
    files
}

fn newest_backup_is_unfinished(config: &Path) -> bool {
    fs::read_dir(config.join(".backups")).is_ok_and(|entries| {
        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .max()
            .is_some_and(|newest| newest.join("unfinished").is_file())
    })
}

fn kill_part_way(
    directory: &Directory,
    args: &[&str],
    edited: &Edited,
    to: &BTreeMap<String, Vec<u8>>,
    prepare: impl Fn() -> BTreeMap<String, Vec<u8>>,
) {
    let config = config(directory);
    let first = config.join(&edited.first);
    let last = config.join(&edited.last);
    let mut seen = String::new();
    for attempt in 1..=25 {
        let from = prepare();
        let replaced = || fs::read(&first).ok().as_ref() == to.get(&edited.first);
        let mut child = directory
            .isolated("test-v1", "latest")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !replaced() && child.try_wait().unwrap().is_none() && Instant::now() < deadline {}
        let overdue = Instant::now() >= deadline;
        let _ = child.kill();
        let status = child.wait().unwrap();
        let pending = fs::read(&last).ok().as_ref() == from.get(&edited.last);
        let marked = newest_backup_is_unfinished(&config);
        #[cfg(unix)]
        let by_us = std::os::unix::process::ExitStatusExt::signal(&status) == Some(9);
        #[cfg(not(unix))]
        let by_us = status.code() == Some(1);
        seen = format!(
            "attempt {attempt}: {status}, first replaced {}, last still old {pending}, unfinished {marked}",
            replaced()
        );
        assert!(!overdue, "`{args:?}` did not finish in 10 s, {seen}");
        if by_us && replaced() && pending && marked {
            return;
        }
    }
    panic!("`{args:?}` was never killed between its first and last replacement, {seen}");
}

struct Edited {
    originals: BTreeMap<String, Vec<u8>>,
    updated: BTreeMap<String, Vec<u8>>,
    first: String,
    last: String,
}

fn edited_config(directory: &Directory) -> Edited {
    let config = config(directory);
    assert_eq!(run(directory, &["config", "update"]).0, Some(0));
    fs::remove_dir_all(config.join(".backups")).unwrap();
    edit_every_shipped_file(&config);
    fs::write(config.join("commands/mine.md"), "Mine.\n").unwrap();
    fs::write(config.join("ycoding.jsonc"), "{\"username\":\"me\"}\n").unwrap();
    let originals = files(&config);
    assert_eq!(run(directory, &["config", "update"]).0, Some(0));
    let updated = files(&config);
    let backup = fs::read_dir(config.join(".backups"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_dir())
        .unwrap();
    let manifest = fs::read_to_string(backup.join("manifest")).unwrap();
    let paths = manifest
        .lines()
        .map(|line| line.split_once(' ').unwrap().1.to_owned())
        .collect::<Vec<_>>();
    Edited {
        originals,
        updated,
        first: paths.first().unwrap().clone(),
        last: paths.last().unwrap().clone(),
    }
}

fn put_back(config: &Path, files: &BTreeMap<String, Vec<u8>>) {
    for (path, content) in files {
        fs::write(config.join(path), content).unwrap();
    }
    let _ = fs::remove_dir_all(config.join(".backups"));
}

fn saved_edits(config: &Path, relative: &str) -> Vec<Vec<u8>> {
    fs::read_dir(config.join(".backups"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .flat_map(|backup| fs::read_dir(backup).unwrap())
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("edited-")
        })
        .filter_map(|edited| fs::read(edited.join(relative)).ok())
        .collect()
}

#[test]
fn an_update_killed_part_way_is_undone_by_restore_every_time() {
    let directory = Directory::new();
    let config = config(&directory);
    let edited = edited_config(&directory);
    for _ in 0..2 {
        kill_part_way(
            &directory,
            &["config", "update"],
            &edited,
            &edited.updated,
            || {
                put_back(&config, &edited.originals);
                edited.originals.clone()
            },
        );
        append(&config.join(&edited.first), "Edited after the crash.\n");
        let mine = fs::read(config.join(&edited.first)).unwrap();
        let (code, output, error) = run(&directory, &["config", "restore"]);
        assert_eq!(code, Some(0), "{error}{output}");
        assert_eq!(without_temporaries(files(&config)), edited.originals);
        assert_eq!(saved_edits(&config, &edited.first), [mine]);
    }
}

#[test]
fn a_restore_killed_part_way_is_finished_by_the_next_restore_every_time() {
    let directory = Directory::new();
    let config = config(&directory);
    let edited = edited_config(&directory);
    for _ in 0..2 {
        let mine = std::cell::RefCell::new(Vec::new());
        kill_part_way(
            &directory,
            &["config", "restore"],
            &edited,
            &edited.originals,
            || {
                put_back(&config, &edited.originals);
                assert_eq!(run(&directory, &["config", "update"]).0, Some(0));
                append(&config.join(&edited.first), "Edited after the update.\n");
                *mine.borrow_mut() = fs::read(config.join(&edited.first)).unwrap();
                files(&config)
            },
        );
        let (code, output, error) = run(&directory, &["config", "restore"]);
        assert_eq!(code, Some(0), "{error}{output}");
        assert_eq!(without_temporaries(files(&config)), edited.originals);
        assert_eq!(saved_edits(&config, &edited.first), [mine.into_inner()]);
    }
}

#[test]
fn an_update_killed_part_way_and_run_again_is_still_undone_by_one_restore() {
    let directory = Directory::new();
    let config = config(&directory);
    let edited = edited_config(&directory);
    for _ in 0..2 {
        kill_part_way(
            &directory,
            &["config", "update"],
            &edited,
            &edited.updated,
            || {
                put_back(&config, &edited.originals);
                edited.originals.clone()
            },
        );
        append(&config.join(&edited.first), "Edited after the crash.\n");
        let mine = fs::read(config.join(&edited.first)).unwrap();
        let (code, output, error) = run(&directory, &["config", "update"]);
        assert_eq!(code, Some(0), "{error}{output}");
        let saved = output
            .lines()
            .find_map(|line| line.strip_prefix("Your edited files were saved in "))
            .unwrap();
        assert_eq!(
            fs::read(Path::new(saved).join(&edited.first)).unwrap(),
            mine
        );
        assert_eq!(without_temporaries(files(&config)), edited.updated);
        let (code, output, error) = run(&directory, &["config", "restore"]);
        assert_eq!(code, Some(0), "{error}{output}");
        assert_eq!(without_temporaries(files(&config)), edited.originals);
        assert_eq!(saved_edits(&config, &edited.first), [mine]);
    }
}

#[test]
fn a_restore_killed_part_way_then_an_update_is_still_undone_by_one_restore() {
    let directory = Directory::new();
    let config = config(&directory);
    let edited = edited_config(&directory);
    for _ in 0..2 {
        kill_part_way(
            &directory,
            &["config", "restore"],
            &edited,
            &edited.originals,
            || {
                put_back(&config, &edited.originals);
                assert_eq!(run(&directory, &["config", "update"]).0, Some(0));
                files(&config)
            },
        );
        append(&config.join(&edited.first), "Edited after the crash.\n");
        let mine = fs::read(config.join(&edited.first)).unwrap();
        let (code, output, error) = run(&directory, &["config", "update"]);
        assert_eq!(code, Some(0), "{error}{output}");
        let saved = output
            .lines()
            .find_map(|line| line.strip_prefix("Your edited files were saved in "))
            .unwrap();
        assert_eq!(
            fs::read(Path::new(saved).join(&edited.first)).unwrap(),
            mine
        );
        assert_eq!(without_temporaries(files(&config)), edited.updated);
        let (code, output, error) = run(&directory, &["config", "restore"]);
        assert_eq!(code, Some(0), "{error}{output}");
        assert_eq!(without_temporaries(files(&config)), edited.originals);
        assert_eq!(saved_edits(&config, &edited.first), [mine]);
    }
}

#[compio::test]
async fn check_startup_and_a_model_switch_revise_nothing() {
    let directory = Directory::new();
    let config = config(&directory);
    boot(&directory);
    edit_every_shipped_file(&config);
    fs::write(
        config.join("ycoding.json"),
        r#"{"model":"fixture/first","providers":{"fixture":{"name":"Scripted","package":"@ai-sdk/openai-compatible","settings":{"baseURL":"http://127.0.0.1:9","apiKey":"fixture"},"models":{"first":{"name":"First","api":"chat","capabilities":{"tools":true,"input":["text"],"output":["text"]},"limit":{"context":128000,"output":8192}},"second":{"name":"Second","api":"chat","capabilities":{"tools":true,"input":["text"],"output":["text"]},"limit":{"context":128000,"output":8192}}}}}}"#,
    )
    .unwrap();
    let before = files(&config);
    let taken = backups(&config);

    assert_eq!(run(&directory, &["config", "update", "--check"]).0, Some(1));
    assert_eq!(files(&config), before);
    assert_eq!(backups(&config), taken);

    let workspace = directory.0.join("project");
    fs::create_dir_all(&workspace).unwrap();
    let (mut runtime, url, password, instance) = super::service(&directory, "latest");
    let address = url.strip_prefix("http://").unwrap().parse().unwrap();
    let mut client = Client::open(address, &[("authorization", basic(&password))])
        .await
        .unwrap();
    let _: v5::SessionCreateResult = success(
        client
            .call(
                "session.create",
                support::wire::location_scope(&workspace.to_string_lossy()),
                v5::SessionCreateRequest {
                    payload: v5::SessionCreateRequestPayload {
                        id: Some(text("ses_switch")),
                        title: Some(text("ses_switch")),
                        ..Default::default()
                    },
                }
                .encode_to_vec(),
            )
            .await,
    );
    let _: v5::SessionSwitchModelResult = success(
        client
            .call(
                "session.switchModel",
                session_scope("ses_switch"),
                v5::SessionSwitchModelRequest {
                    params: v5::SessionSwitchModelRequestParams {
                        session_id: text("ses_switch"),
                    },
                    payload: v5::SessionSwitchModelRequestPayload {
                        model: Some(v5::ModelRef {
                            provider_id: text("fixture"),
                            id: text("second"),
                            variant: None,
                            profile: None,
                        }),
                    },
                }
                .encode_to_vec(),
            )
            .await,
    );
    drop(client);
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
    assert_eq!(files(&config), before);
    assert_eq!(backups(&config), taken);
}

#[cfg(unix)]
fn run_beside_planted_temporaries(
    directory: &Directory,
    args: &[&str],
    victim: &Path,
) -> (Option<i32>, String, PathBuf) {
    let config = config(directory);
    let base = directory.isolated("test-v1", "latest");
    let mut shell = std::process::Command::new("/bin/sh");
    for (key, value) in base.get_envs() {
        match value {
            Some(value) => shell.env(key, value),
            None => shell.env_remove(key),
        };
    }
    let output = shell
        .arg("-c")
        .arg(
            r#"config=$1; victim=$2; shift 2
ln -s "$victim" "$config/prompts/.update-$$.tmp"
ln -s "$victim" "$config/agents/.update-$$.tmp"
ln -s "$victim" "$config/.backups/.update-$$.tmp"
printf 'Mine.\n' > "$config/commands/.update-$$.tmp"
printf '%s' "$$" > "$config/planted"
exec "$@""#,
        )
        .arg("sh")
        .arg(&config)
        .arg(victim)
        .arg(base.get_program())
        .args(args)
        .output()
        .unwrap();
    let pid = fs::read_to_string(config.join("planted")).unwrap();
    fs::remove_file(config.join("planted")).unwrap();
    (
        output.status.code(),
        String::from_utf8(output.stderr).unwrap(),
        PathBuf::from(format!(".update-{pid}.tmp")),
    )
}

#[cfg(unix)]
#[test]
fn update_and_restore_never_write_through_a_planted_temporary_or_lock_file() {
    use std::os::unix::fs::symlink;

    let directory = Directory::new();
    let config = config(&directory);
    let edited = edited_config(&directory);
    put_back(&config, &edited.originals);
    fs::create_dir(config.join(".backups")).unwrap();
    let victim = directory.0.join("victim.md");
    fs::write(&victim, "Elsewhere.\n").unwrap();
    for (args, expected) in [
        (&["config", "update"][..], &edited.updated),
        (&["config", "restore"][..], &edited.originals),
    ] {
        let (code, error, planted) = run_beside_planted_temporaries(&directory, args, &victim);
        assert_eq!(code, Some(0), "{args:?}: {error}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "Elsewhere.\n");
        for link in ["prompts", "agents", ".backups"] {
            let link = config.join(link).join(&planted);
            assert_eq!(fs::read_link(&link).unwrap(), victim, "{args:?}");
            fs::remove_file(link).unwrap();
        }
        let file = config.join("commands").join(&planted);
        assert_eq!(fs::read_to_string(&file).unwrap(), "Mine.\n", "{args:?}");
        fs::remove_file(file).unwrap();
        assert_eq!(&files(&config), expected, "{args:?}");
    }

    let lock = config.join(".backups/lock");
    fs::remove_file(&lock).unwrap();
    let outside = directory.0.join("made-through-the-lock");
    symlink(&outside, &lock).unwrap();
    let (code, _, error) = run(&directory, &["config", "update"]);
    assert_eq!(code, Some(1));
    assert!(error.contains("symbolic link"), "{error}");
    assert!(!outside.exists());
    assert_eq!(files(&config), edited.originals);

    let root = config.join(".backups");
    let moved = directory.0.join("elsewhere-backups");
    fs::remove_file(&lock).unwrap();
    fs::rename(&root, &moved).unwrap();
    symlink(&moved, &root).unwrap();
    let kept = files(&moved);
    for args in [["config", "update"], ["config", "restore"]] {
        let (code, _, error) = run(&directory, &args);
        assert_eq!(code, Some(1), "{args:?}");
        assert!(error.contains("symbolic link"), "{args:?}: {error}");
        assert_eq!(files(&moved), kept, "{args:?}");
        assert_eq!(files(&config), edited.originals, "{args:?}");
    }
}

#[cfg(unix)]
#[test]
fn restore_and_pruning_use_only_backups_this_program_made() {
    use std::os::unix::fs::symlink;

    let directory = Directory::new();
    let config = config(&directory);
    let edited = edited_config(&directory);
    let root = config.join(".backups");
    let outside = directory.0.join("outside");
    let line = "updated prompts/main.md\n";
    genuine(&outside.join("backup"));
    fs::write(outside.join("manifest"), line).unwrap();
    genuine(&root.join("zzz-notes"));
    genuine(&root.join("0-notes"));
    symlink(outside.join("backup"), root.join("99990101-000001")).unwrap();
    symlink(outside.join("backup"), root.join("19990101-000000")).unwrap();
    genuine(&root.join("99990101-000002"));
    fs::remove_file(root.join("99990101-000002/manifest")).unwrap();
    symlink(
        outside.join("manifest"),
        root.join("99990101-000002/manifest"),
    )
    .unwrap();
    genuine(&root.join("99990101-000003"));
    fs::write(root.join("99990101-000003/manifest"), "my own list\n").unwrap();
    let foreign = |root: &Path| {
        ["zzz-notes", "0-notes", "99990101-000002", "99990101-000003"]
            .map(|name| files(&root.join(name)))
    };
    let kept = foreign(&root);
    let elsewhere = files(&outside);

    let (code, output, error) = run(&directory, &["config", "restore"]);
    assert_eq!(code, Some(0), "{error}{output}");
    assert_eq!(files(&config), edited.originals);

    plant_genuine(&root, "1999", 10);
    let (code, _, error) = run(&directory, &["config", "update"]);
    assert_eq!(code, Some(0), "{error}");
    assert!(!root.join("19990101-000001").exists());
    assert!(root.join("19990101-000010").exists());
    for link in ["99990101-000001", "19990101-000000"] {
        assert_eq!(
            fs::read_link(root.join(link)).unwrap(),
            outside.join("backup")
        );
    }
    assert_eq!(foreign(&root), kept);
    assert_eq!(files(&outside), elsewhere);

    let copy = root.join("99990101-000004");
    genuine(&copy);
    fs::remove_file(copy.join("files/prompts/main.md")).unwrap();
    symlink(outside.join("manifest"), copy.join("files/prompts/main.md")).unwrap();
    let (code, output, error) = run(&directory, &["config", "restore"]);
    assert_eq!(code, Some(0), "{error}{output}");
    assert_eq!(files(&config), edited.originals);
}

#[test]
fn a_folder_with_its_own_files_is_neither_restored_from_nor_pruned() {
    let directory = Directory::new();
    let config = config(&directory);
    let edited = edited_config(&directory);
    let root = config.join(".backups");
    plant_genuine(&root, "1999", 11);
    let foreign = ["19980101-000000", "99990101-000000"].map(|name| {
        let folder = root.join(name);
        fs::create_dir_all(folder.join("files/prompts")).unwrap();
        fs::write(folder.join("files/prompts/main.md"), "Planted.\n").unwrap();
        fs::write(folder.join("manifest"), "updated prompts/main.md\n").unwrap();
        fs::write(folder.join("notes.txt"), "Keep me.\n").unwrap();
        folder
    });
    let kept = foreign.each_ref().map(|folder| files(folder));

    let (code, output, error) = run(&directory, &["config", "restore"]);
    assert_eq!(code, Some(0), "{error}{output}");
    assert_eq!(files(&config), edited.originals);

    let (code, _, error) = run(&directory, &["config", "update"]);
    assert_eq!(code, Some(0), "{error}");
    assert_eq!(foreign.each_ref().map(|folder| files(folder)), kept);
    assert_eq!(folders(&root), 10 + foreign.len());
}

#[test]
fn a_backup_made_by_0_4_6_restores_and_is_pruned_like_any_other() {
    let directory = Directory::new();
    let config = config(&directory);
    assert_eq!(run(&directory, &["config", "update"]).0, Some(0));
    let root = config.join(".backups");
    fs::remove_dir_all(&root).unwrap();
    let shipped = files(&config);
    let keep = |folder: &Path, kind: &str, path: &str, content: &[u8]| {
        let copy = folder.join(kind).join(path);
        fs::create_dir_all(copy.parent().unwrap()).unwrap();
        fs::write(copy, content).unwrap();
    };

    let first = root.join("19990101-000000");
    keep(&first, "files", "prompts/main.md", b"Original main.\n");
    keep(
        &first,
        "written",
        "prompts/main.md",
        &shipped["prompts/main.md"],
    );
    keep(
        &first,
        "written",
        "commands/dev:plan.md",
        &shipped["commands/dev:plan.md"],
    );
    fs::write(
        first.join("manifest"),
        "updated prompts/main.md\nadded commands/dev:plan.md\n",
    )
    .unwrap();
    let (code, output, error) = run(&directory, &["config", "restore"]);
    assert_eq!(code, Some(0), "{error}{output}");
    let mut expected = shipped.clone();
    expected.insert("prompts/main.md".into(), b"Original main.\n".to_vec());
    expected.remove("commands/dev:plan.md");
    assert_eq!(files(&config), expected);

    let only_added = root.join("19990101-000001");
    keep(
        &only_added,
        "written",
        "commands/learn.md",
        &shipped["commands/learn.md"],
    );
    fs::write(only_added.join("manifest"), "added commands/learn.md\n").unwrap();
    let (code, output, error) = run(&directory, &["config", "restore"]);
    assert_eq!(code, Some(0), "{error}{output}");
    expected.remove("commands/learn.md");
    assert_eq!(files(&config), expected);

    plant_genuine(&root, "2000", 10);
    let (code, _, error) = run(&directory, &["config", "update"]);
    assert_eq!(code, Some(0), "{error}");
    assert!(!first.exists());
    assert!(!only_added.exists());
    assert_eq!(folders(&root), 10);
}

#[cfg(unix)]
#[test]
fn a_backup_holding_anything_unexpected_is_never_pruned() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let directory = Directory::new();
    let config = config(&directory);
    assert_eq!(run(&directory, &["config", "update"]).0, Some(0));
    let root = config.join(".backups");
    fs::remove_dir_all(&root).unwrap();
    fs::create_dir(&root).unwrap();
    let outside = directory.0.join("outside.md");
    fs::write(&outside, "Planted.\n").unwrap();
    let odd = [1, 2, 3, 4, 5, 6].map(|serial| {
        let folder = root.join(format!("19980101-{serial:06}"));
        genuine(&folder);
        folder
    });
    fs::write(odd[0].join("notes.txt"), "Keep me.\n").unwrap();
    fs::remove_file(odd[1].join("files/prompts/main.md")).unwrap();
    symlink(&outside, odd[1].join("files/prompts/main.md")).unwrap();
    fs::remove_file(odd[2].join("written/prompts/main.md")).unwrap();
    fs::hard_link(&outside, odd[2].join("written/prompts/main.md")).unwrap();
    let edits = odd[4].join("edited-19980101-000000/prompts");
    fs::create_dir_all(&edits).unwrap();
    fs::write(edits.join("main.md"), "My edit.\n").unwrap();
    fs::write(odd[5].join(".update-42.tmp"), "Half written.\n").unwrap();
    let kept = odd.each_ref().map(|folder| files(folder));
    let unreadable = odd[3].join("written/prompts/main.md");
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    plant_genuine(&root, "1999", 11);
    fs::write(config.join("prompts/main.md"), "Old main.\n").unwrap();

    let (code, _, error) = run(&directory, &["config", "update"]);
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(code, Some(0), "{error}");
    assert_eq!(odd.each_ref().map(|folder| files(folder)), kept);
    assert!(
        fs::symlink_metadata(odd[1].join("files/prompts/main.md"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(folders(&root), 10 + odd.len());
}

#[test]
fn records_that_leave_the_folder_name_an_unknown_file_or_repeat_one_are_not_ours() {
    let directory = Directory::new();
    let config = config(&directory);
    let edited = edited_config(&directory);
    let root = config.join(".backups");
    plant_genuine(&root, "1999", 11);
    let odd = ["1998", "9999"]
        .iter()
        .flat_map(|year| {
            ["../x", "prompts/unknown.md", "prompts/main.md"]
                .iter()
                .enumerate()
                .map(|(serial, second)| {
                    let folder = root.join(format!("{year}0101-{serial:06}"));
                    genuine(&folder);
                    if *second == "prompts/unknown.md" {
                        plant(
                            &folder,
                            &[("updated", "prompts/main.md"), ("updated", *second)],
                        );
                    } else {
                        fs::write(
                            folder.join("manifest"),
                            format!("updated prompts/main.md\nupdated {second}\n"),
                        )
                        .unwrap();
                    }
                    folder
                })
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let kept = odd.iter().map(|folder| files(folder)).collect::<Vec<_>>();

    let (code, output, error) = run(&directory, &["config", "restore"]);
    assert_eq!(code, Some(0), "{error}{output}");
    assert_eq!(files(&config), edited.originals);

    let (code, _, error) = run(&directory, &["config", "update"]);
    assert_eq!(code, Some(0), "{error}");
    assert_eq!(
        odd.iter().map(|folder| files(folder)).collect::<Vec<_>>(),
        kept
    );
    assert_eq!(folders(&root), 10 + odd.len());
}
