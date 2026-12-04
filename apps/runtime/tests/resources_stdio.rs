use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};
use ycoding_core::resources::memory::{
    Limits, Options, Repository, Scope, Service,
    cutover::{Interrupted, Stage, published},
};
use ycoding_core::ycoding_schema::{JsonValue, parse_json, stringify_json};

fn invoke(input: JsonValue) -> JsonValue {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
        .arg("--ycoding-internal-resources-v1")
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stringify_json(&input).as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    parse_json(std::str::from_utf8(&output.stdout).unwrap()).unwrap()
}

#[test]
fn resources_stdio_preserves_embedded_skills_and_rejects_url_and_write_requests() {
    let location = if cfg!(windows) {
        "C:/embedded/SKILL.md"
    } else {
        "/embedded/SKILL.md"
    };
    let skill = parse_json(&format!(r#"{{"id":"guide","name":"Guide","location":"{location}","content":"Loaded without a skill file."}}"#)).unwrap();
    let result = invoke(
        parse_json(&format!(
            r#"{{"operation":"skill","sources":[{{"type":"embedded","skill":{}}}]}}"#,
            stringify_json(&skill)
        ))
        .unwrap(),
    );
    assert_eq!(
        result,
        parse_json(&format!(
            r#"{{"ok":true,"value":[{}]}}"#,
            stringify_json(&skill)
        ))
        .unwrap()
    );
    for rejected in [
        r#"{"operation":"skill","sources":[{"type":"url","url":"https://example.invalid/skills"}]}"#,
        r#"{"operation":"memory","action":"write"}"#,
    ] {
        assert_eq!(
            invoke(parse_json(rejected).unwrap()),
            parse_json(r#"{"ok":false,"code":"InvalidConcept"}"#).unwrap()
        );
    }
}

#[test]
fn resources_stdio_checks_approved_root_before_opening_content() {
    let dir = std::env::current_dir().unwrap().canonicalize().unwrap();
    let data = dir.join("uncreated-stdio-test-memory-root");
    let root = data.join("memory/knowledge");
    let path_json =
        |path: &std::path::Path| stringify_json(&JsonValue::String(path.to_str().unwrap().into()));
    let request = |approved_root| {
        parse_json(&format!(
        r#"{{"operation":"memory","action":"list","scope":"knowledge","approvedRoot":{},"directory":{},"data":{},"home":{},"limits":{{"enabled":true,"max_concept_bytes":65536,"max_bundle_bytes":8388608,"max_concepts":1000}}}}"#,
        path_json(approved_root), path_json(&dir), path_json(&data), path_json(&dir),
    )).unwrap()
    };
    assert!(!data.exists());
    assert_eq!(
        invoke(request(&dir)),
        parse_json(r#"{"ok":false,"code":"UnsafePath"}"#).unwrap()
    );
    assert_eq!(
        invoke(request(&root)),
        parse_json(r#"{"ok":true,"value":{"concepts":[],"total":0,"warnings":[]}}"#).unwrap()
    );
    assert!(!data.exists());
}

const UNSAFE: &str = r#"{"ok":false,"code":"UnsafePath"}"#;

struct Scratch {
    root: PathBuf,
    workspace: PathBuf,
    base: PathBuf,
    repository: String,
    digests: [String; 2],
}

fn make_writable(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_symlink() {
        return;
    }
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    if meta.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            make_writable(&entry.path());
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        make_writable(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn path_json(path: &Path) -> String {
    stringify_json(&JsonValue::String(path.to_str().unwrap().into()))
}

fn note(title: &str, body: &str) -> String {
    format!("---\ntype: Decision\ntitle: {title}\n---\n{body}\n")
}

impl Scratch {
    fn options(root: &Path, workspace: &Path) -> Options {
        Options {
            directory: workspace.to_owned(),
            home: root.to_owned(),
            data: root.join("data"),
            repository: Some(Repository {
                directory: workspace.to_owned(),
                common_directory: workspace.join(".git"),
                worktrees: vec![workspace.to_owned()],
            }),
            limits: Limits::default(),
        }
    }

    fn service(&self) -> Service {
        Service::new(Self::options(&self.root, &self.workspace)).unwrap()
    }

    fn seeded() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "ycoding-stdio-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let workspace = root.join("workspace");
        fs::create_dir(&workspace).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q", "."])
                .current_dir(&workspace)
                .status()
                .unwrap()
                .success()
        );
        let service = Service::new(Self::options(&root, &workspace)).unwrap();
        let repository = service
            .status(Scope::Repository)
            .unwrap()
            .repository
            .unwrap()
            .id;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for (scope, content) in [
            (
                Scope::Knowledge,
                note("Keep shared", "Shared latency notes."),
            ),
            (
                Scope::Repository,
                note("Keep repo", "Repository latency notes."),
            ),
        ] {
            runtime
                .block_on(service.write(scope, "keep", &content, None, false))
                .unwrap();
        }
        let digests = [Scope::Knowledge, Scope::Repository]
            .map(|scope| service.read(scope, "keep").unwrap().digest);
        let base = root.join("data/memory");
        Self {
            root,
            workspace,
            base,
            repository,
            digests,
        }
    }

    fn logical(&self, scope: Scope) -> PathBuf {
        match scope {
            Scope::Knowledge => self.base.join("knowledge"),
            Scope::Repository => self.base.join("repository").join(&self.repository),
        }
    }

    fn request(&self, action: &str, scope: Scope, approved: &Path) -> JsonValue {
        let name = if scope == Scope::Knowledge {
            "knowledge"
        } else {
            "repository"
        };
        let arguments = match action {
            "read" => r#","id":"keep""#,
            "search" => r#","query":"latency""#,
            _ => "",
        };
        parse_json(&format!(
            r#"{{"operation":"memory","action":"{action}","scope":"{name}","approvedRoot":{},"directory":{},"data":{},"home":{},"repository":{{"directory":{},"commonDirectory":{},"worktrees":[{}]}},"limits":{{"enabled":true,"max_concept_bytes":65536,"max_bundle_bytes":8388608,"max_concepts":1000}}{arguments}}}"#,
            path_json(approved),
            path_json(&self.workspace),
            path_json(&self.root.join("data")),
            path_json(&self.root),
            path_json(&self.workspace),
            path_json(&self.workspace.join(".git")),
            path_json(&self.workspace),
        ))
        .unwrap()
    }

    fn assert_reads_match_source(&self) {
        for (index, scope) in [Scope::Knowledge, Scope::Repository]
            .into_iter()
            .enumerate()
        {
            let approved = self.logical(scope);
            let listing = stringify_json(&invoke(self.request("list", scope, &approved)));
            assert!(
                listing.contains(r#""ok":true"#) && listing.contains(r#""id":"keep""#),
                "{scope:?} list: {listing}"
            );
            let read = stringify_json(&invoke(self.request("read", scope, &approved)));
            assert!(
                read.contains(r#""ok":true"#) && read.contains(&self.digests[index]),
                "{scope:?} read: {read}"
            );
            let search = stringify_json(&invoke(self.request("search", scope, &approved)));
            assert!(
                search.contains(r#""ok":true"#) && search.contains(r#""id":"keep""#),
                "{scope:?} search: {search}"
            );
        }
    }

    fn assert_rejected(&self, scope: Scope, approved: &Path) {
        for action in ["list", "read", "search", "root"] {
            assert_eq!(
                invoke(self.request(action, scope, approved)),
                parse_json(UNSAFE).unwrap(),
                "{action} {scope:?} accepted {approved:?}"
            );
        }
    }

    fn generation(&self) -> PathBuf {
        published(&self.base)
            .unwrap()
            .expect("a generation must be published")
    }

    fn tree(path: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            let child = entry.path();
            let meta = fs::symlink_metadata(&child).unwrap();
            if meta.is_dir() {
                out.push(format!("d {}", child.display()));
                Self::tree(&child, out);
            } else {
                out.push(format!("f {} {}", child.display(), meta.len()));
            }
        }
    }

    fn root_of(&self, scope: Scope, approved: &Path) -> PathBuf {
        let reply = stringify_json(&invoke(self.request("root", scope, approved)));
        let text: String = reply
            .split(r#""root":""#)
            .nth(1)
            .unwrap_or_else(|| panic!("root reply: {reply}"))
            .split('"')
            .next()
            .unwrap()
            .to_owned();
        PathBuf::from(text)
    }

    fn snapshot(&self) -> Vec<String> {
        let mut out = Vec::new();
        Self::tree(&self.base, &mut out);
        out.sort();
        out
    }
}

#[test]
fn reads_serve_the_old_roots_when_first_use_is_refused() {
    let scratch = Scratch::seeded();
    fs::write(scratch.base.join("repository/stray.txt"), "not a root\n").unwrap();
    scratch.assert_reads_match_source();
    assert_eq!(published(&scratch.base).unwrap(), None);
}

#[test]
fn reads_after_first_use_migration_serve_the_published_generation() {
    let scratch = Scratch::seeded();
    scratch.assert_reads_match_source();
    let generation = scratch.generation();
    assert!(generation.starts_with(&scratch.base));
    assert_ne!(generation, scratch.base);
}

#[test]
fn reads_after_reopen_verify_the_generation_without_importing_again() {
    let scratch = Scratch::seeded();
    scratch.assert_reads_match_source();
    let imported = scratch.snapshot();
    scratch.assert_reads_match_source();
    assert_eq!(scratch.snapshot(), imported);
}

#[test]
fn reads_after_an_interrupted_first_use_resume_it_on_the_next_open() {
    let scratch = Scratch::seeded();
    let interrupted = scratch.service().cut_over_with(&mut |stage| {
        if stage == Stage::Swapped {
            Err(Interrupted)
        } else {
            Ok(())
        }
    });
    assert!(interrupted.is_err());
    assert_eq!(published(&scratch.base).unwrap(), None);
    scratch.assert_reads_match_source();
    assert!(published(&scratch.base).unwrap().is_some());
}

#[test]
fn approval_rejects_every_root_except_the_requested_logical_root() {
    let scratch = Scratch::seeded();
    let other = scratch
        .base
        .join("repository/repo_0000000000000000000000000000000000000000000000000000000000000000");
    let alias = scratch.root.join("alias");
    std::os::unix::fs::symlink(scratch.logical(Scope::Knowledge), &alias).unwrap();

    scratch.assert_rejected(Scope::Repository, &other);
    scratch.assert_rejected(Scope::Knowledge, &alias);
    scratch.assert_rejected(Scope::Knowledge, &scratch.logical(Scope::Repository));
    assert!(
        !scratch.base.join(".cutover").exists(),
        "a rejected approval must not start the first-use migration"
    );

    scratch.assert_reads_match_source();
    let generation = scratch.generation();
    scratch.assert_rejected(Scope::Knowledge, &generation.join("knowledge"));
    scratch.assert_rejected(
        Scope::Repository,
        &generation.join("repository").join(&scratch.repository),
    );
    scratch.assert_rejected(
        Scope::Knowledge,
        &generation.join("repository").join(&scratch.repository),
    );
    scratch.assert_rejected(Scope::Repository, &generation.join("knowledge"));
    scratch.assert_rejected(Scope::Knowledge, &generation);
    scratch.assert_rejected(Scope::Repository, &other);
    scratch.assert_rejected(Scope::Knowledge, &alias);
    let generation_alias = scratch.root.join("generation-alias");
    std::os::unix::fs::symlink(generation.join("knowledge"), &generation_alias).unwrap();
    scratch.assert_rejected(Scope::Knowledge, &generation_alias);
    assert_eq!(published(&scratch.base).unwrap(), Some(generation));
}

#[test]
fn root_resolution_returns_the_authoritative_root_and_never_starts_a_migration() {
    let scratch = Scratch::seeded();
    for scope in [Scope::Knowledge, Scope::Repository] {
        let logical = scratch.logical(scope);
        assert_eq!(scratch.root_of(scope, &logical), logical);
    }
    assert!(!scratch.base.join(".cutover").exists());
    assert_eq!(published(&scratch.base).unwrap(), None);

    scratch.assert_reads_match_source();
    let generation = scratch.generation();
    assert_eq!(
        scratch.root_of(Scope::Knowledge, &scratch.logical(Scope::Knowledge)),
        generation.join("knowledge")
    );
    assert_eq!(
        scratch.root_of(Scope::Repository, &scratch.logical(Scope::Repository)),
        generation.join("repository").join(&scratch.repository)
    );
}

#[test]
fn root_resolution_fails_closed_on_a_damaged_pointer() {
    let scratch = Scratch::seeded();
    scratch.assert_reads_match_source();
    fs::write(scratch.base.join(".cutover/pointer"), "generation-1\n").unwrap();
    for scope in [Scope::Knowledge, Scope::Repository] {
        let reply = invoke(scratch.request("root", scope, &scratch.logical(scope)));
        assert_eq!(
            reply,
            parse_json(r#"{"ok":false,"code":"Unavailable"}"#).unwrap()
        );
    }
}
