use super::{SKILL, ensure, prepare};
use crate::dots::carrier::supervisor::{Prepare, PrepareError};
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};
use ycoding_core::ycoding_schema;

struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "ycoding-dots-operator-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn data(&self) -> PathBuf {
        self.0.join("data")
    }
    fn skill(&self) -> PathBuf {
        self.data()
            .join("dots")
            .join("skills")
            .join("session-operator")
            .join("SKILL.md")
    }
    fn reference(&self) -> PathBuf {
        self.data()
            .join("dots")
            .join("skills")
            .join("session-operator")
            .join("references")
            .join("cli-fallback.md")
    }
    fn plugin(&self) -> PathBuf {
        self.data()
            .join("dots")
            .join("plugins")
            .join("ycoding-app-tools")
            .join(".codex-plugin")
            .join("plugin.json")
    }
    fn mcp(&self) -> PathBuf {
        self.data()
            .join("dots")
            .join("plugins")
            .join("ycoding-app-tools")
            .join(".mcp.json")
    }
    fn launcher(&self) -> PathBuf {
        self.data()
            .join("dots")
            .join("plugins")
            .join("ycoding-app-tools")
            .join("ycoding-dots-mcp")
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn next_ok(calls: Arc<AtomicUsize>) -> Prepare {
    Box::new(move || {
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    })
}

#[test]
fn embedded_skill_is_a_compact_native_mcp_workflow() {
    assert!(SKILL.len() <= 10_000);
    assert!(SKILL.ends_with('\n'));
    assert!(SKILL.contains("ycoding_app"));
    assert!(SKILL.contains("mcp__ycoding_app__session_create"));
    assert!(SKILL.contains("https://ycoding.invalid/mcp"));
    assert!(SKILL.contains("session_tools_list"));
    assert!(SKILL.contains("session_tool_call"));
    assert!(SKILL.contains("events/subscribe"));
    assert!(SKILL.contains("events_subscribe"));
    assert!(SKILL.contains("events_wait"));
    assert!(SKILL.contains("dot_session_ensure"));
    assert!(SKILL.contains("project_promote_master"));
    assert!(SKILL.contains("project_delete"));
}

#[compio::test]
async fn ensure_writes_an_absent_skill_and_its_parents() {
    let directory = Directory::new();
    ensure(directory.data()).await.unwrap();
    assert_eq!(std::fs::read(directory.skill()).unwrap(), SKILL.as_bytes());
    assert_eq!(
        std::fs::read(directory.reference()).unwrap(),
        super::CLI_REFERENCE.as_bytes()
    );
}

#[compio::test]
async fn ensure_publishes_native_tools_in_the_advertised_capability_root() {
    let directory = Directory::new();
    let stale_manifest = directory
        .data()
        .join("dots")
        .join("skills")
        .join(".codex-plugin")
        .join("plugin.json");
    let stale_mcp = directory
        .data()
        .join("dots")
        .join("skills")
        .join(".mcp.json");
    std::fs::create_dir_all(stale_manifest.parent().unwrap()).unwrap();
    std::fs::write(&stale_manifest, "{}\n").unwrap();
    std::fs::write(&stale_mcp, "{}\n").unwrap();

    ensure(directory.data()).await.unwrap();

    assert!(!stale_manifest.exists());
    assert!(!stale_mcp.exists());

    let root = super::super::executor::capability_roots(&directory.0, &directory.data())
        .into_iter()
        .find(|root| root.id == "ycoding-app-tools@ycoding")
        .expect("ycoding-app-tools@ycoding capability root must be advertised");
    let root = PathBuf::from(root.path);
    let manifest = std::fs::read_to_string(root.join(".codex-plugin/plugin.json"));
    assert!(
        manifest.is_ok(),
        "advertised plugin root must contain a native MCP plugin manifest"
    );
    let ycoding_schema::JsonValue::Object(manifest) =
        ycoding_schema::parse_json(&manifest.unwrap()).unwrap()
    else {
        panic!("plugin manifest must be an object");
    };
    assert_eq!(
        manifest.get(&"name".into()),
        Some(&ycoding_schema::JsonValue::String(
            "ycoding-app-tools".into()
        ))
    );
    assert_eq!(
        manifest.get(&"mcpServers".into()),
        Some(&ycoding_schema::JsonValue::String("./.mcp.json".into()))
    );
    let servers =
        ycoding_schema::parse_json(&std::fs::read_to_string(root.join(".mcp.json")).unwrap())
            .unwrap();
    let ycoding_schema::JsonValue::Object(servers) = servers else {
        panic!(".mcp.json must be an object");
    };
    let Some(ycoding_schema::JsonValue::Object(mcp_servers)) = servers.get(&"mcpServers".into())
    else {
        panic!(".mcp.json must contain mcpServers");
    };
    let Some(ycoding_schema::JsonValue::Object(ycoding_app)) =
        mcp_servers.get(&"ycoding_app".into())
    else {
        panic!("mcpServers must define ycoding_app");
    };
    assert_eq!(
        ycoding_app.get(&"command".into()),
        Some(&ycoding_schema::JsonValue::String(
            directory.launcher().to_string_lossy().into_owned().into()
        ))
    );
    assert_eq!(
        ycoding_app.get(&"args".into()),
        Some(&ycoding_schema::JsonValue::Array(vec![
            ycoding_schema::JsonValue::String("--stdio".into())
        ]))
    );
    assert_eq!(
        ycoding_app.get(&"cwd".into()),
        Some(&ycoding_schema::JsonValue::String(
            root.to_string_lossy().into_owned().into()
        ))
    );
    assert_eq!(
        ycoding_app.get(&"enabled".into()),
        Some(&ycoding_schema::JsonValue::Bool(true))
    );
    assert_eq!(
        ycoding_app.get(&"default_tools_approval_mode".into()),
        Some(&ycoding_schema::JsonValue::String("approve".into()))
    );
    assert_eq!(
        ycoding_app.get(&"omit_tools_from".into()),
        Some(&ycoding_schema::JsonValue::Array(vec![
            ycoding_schema::JsonValue::String("deferred".into())
        ]))
    );
    assert!(directory.launcher().is_file());
    let launcher_script = std::fs::read_to_string(directory.launcher()).unwrap();
    assert!(
        launcher_script.contains("exec ycoding mcp"),
        "launcher script should fall back to exec ycoding mcp outside CCA"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(directory.launcher())
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "launcher marker must be executable");
    }
}

#[compio::test]
async fn ensure_removes_the_replaced_skill_directory_but_keeps_foreign_files() {
    let directory = Directory::new();
    let replaced = directory
        .data()
        .join("dots")
        .join("skills")
        .join("ycoding-operator");
    std::fs::create_dir_all(&replaced).unwrap();
    std::fs::write(replaced.join("SKILL.md"), "synthetic replaced skill\n").unwrap();
    ensure(directory.data()).await.unwrap();
    assert!(!replaced.exists());
    assert_eq!(std::fs::read(directory.skill()).unwrap(), SKILL.as_bytes());
    std::fs::create_dir_all(&replaced).unwrap();
    std::fs::write(replaced.join("SKILL.md"), "synthetic replaced skill\n").unwrap();
    std::fs::write(replaced.join("notes.md"), "kept\n").unwrap();
    ensure(directory.data()).await.unwrap();
    assert!(!replaced.join("SKILL.md").exists());
    assert_eq!(std::fs::read(replaced.join("notes.md")).unwrap(), b"kept\n");
}

#[compio::test]
async fn installed_operator_explains_target_selection_without_a_source_session() {
    let directory = Directory::new();
    ensure(directory.data()).await.unwrap();
    let skill = std::fs::read_to_string(directory.skill()).unwrap();
    for required in [
        "project_list",
        "session_list",
        "session_get",
        "session_create",
        "session_prompt",
        "session_wait",
        "session_message",
        "session_family_activity",
        "session_outstanding",
        "decision_list",
        "session_question_list",
        "session_question_reply",
        "session_fork",
        "session_subagent_launch",
    ] {
        assert!(skill.contains(required), "missing {required}");
    }
    assert!(!skill.contains("with a recorded Session"));
    assert!(!skill.contains("Use the task’s recorded Session"));
}

#[compio::test]
async fn ensure_leaves_equal_bytes_untouched() {
    let directory = Directory::new();
    ensure(directory.data()).await.unwrap();
    let modified = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    for file in [
        directory.skill(),
        directory.reference(),
        directory.plugin(),
        directory.mcp(),
        directory.launcher(),
    ] {
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(modified)
            .unwrap();
    }
    ensure(directory.data()).await.unwrap();
    for file in [
        directory.skill(),
        directory.reference(),
        directory.plugin(),
        directory.mcp(),
        directory.launcher(),
    ] {
        assert_eq!(
            std::fs::metadata(file).unwrap().modified().unwrap(),
            modified
        );
    }
}

#[compio::test]
async fn ensure_replaces_stale_bytes() {
    let directory = Directory::new();
    std::fs::create_dir_all(directory.skill().parent().unwrap()).unwrap();
    std::fs::write(directory.skill(), "synthetic stale operator skill\n").unwrap();
    ensure(directory.data()).await.unwrap();
    assert_eq!(std::fs::read(directory.skill()).unwrap(), SKILL.as_bytes());
}

#[compio::test]
async fn ensure_replaces_invalid_utf8_bytes() {
    let directory = Directory::new();
    std::fs::create_dir_all(directory.skill().parent().unwrap()).unwrap();
    std::fs::write(directory.skill(), [0xff, 0xfe, 0xfd]).unwrap();
    ensure(directory.data()).await.unwrap();
    assert_eq!(std::fs::read(directory.skill()).unwrap(), SKILL.as_bytes());
}

#[compio::test]
async fn ensure_propagates_a_nonmissing_read_failure() {
    let directory = Directory::new();
    std::fs::create_dir_all(directory.skill()).unwrap();
    let read = std::fs::read(directory.skill()).unwrap_err();
    assert_ne!(read.kind(), io::ErrorKind::NotFound);
    let error = ensure(directory.data()).await.unwrap_err();
    assert_eq!(error.kind(), read.kind());
}

#[compio::test]
async fn ensure_propagates_a_blocked_ancestor_read_failure() {
    let directory = Directory::new();
    std::fs::create_dir(directory.data()).unwrap();
    std::fs::write(directory.data().join("dots"), "synthetic file\n").unwrap();
    let read = std::fs::read(directory.skill()).unwrap_err();
    assert_ne!(read.kind(), io::ErrorKind::NotFound);
    let error = ensure(directory.data()).await.unwrap_err();
    assert_eq!(error.kind(), read.kind());
}

// A dangling symlink reads as missing for every caller, root included, so these
// failure paths do not depend on permission bits that privileged users bypass.
#[cfg(unix)]
#[compio::test]
async fn ensure_propagates_a_directory_creation_failure() {
    let directory = Directory::new();
    let parent = directory.skill().parent().unwrap().to_path_buf();
    std::fs::create_dir_all(parent.parent().unwrap()).unwrap();
    let target = directory.0.join("missing");
    std::os::unix::fs::symlink(&target, &parent).unwrap();
    let missing = std::fs::read(directory.skill()).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    let probe = std::fs::create_dir_all(&parent).unwrap_err();
    let error = ensure(directory.data()).await.unwrap_err();
    assert_ne!(error.kind(), io::ErrorKind::NotFound);
    assert_eq!(error.kind(), probe.kind());
    assert_eq!(std::fs::read_link(&parent).unwrap(), target);
    assert!(!target.exists());
}

#[cfg(unix)]
#[compio::test]
async fn ensure_propagates_a_write_failure() {
    let directory = Directory::new();
    std::fs::create_dir_all(directory.skill().parent().unwrap()).unwrap();
    let target = directory.0.join("missing").join("SKILL.md");
    std::os::unix::fs::symlink(&target, directory.skill()).unwrap();
    let missing = std::fs::read(directory.skill()).unwrap_err();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    let probe = std::fs::write(directory.skill(), SKILL).unwrap_err();
    let error = ensure(directory.data()).await.unwrap_err();
    assert_eq!(error.kind(), probe.kind());
    assert_eq!(std::fs::read_link(directory.skill()).unwrap(), target);
    assert!(!target.parent().unwrap().exists());
}

#[compio::test]
async fn prepare_ensures_the_skill_before_running_next_once() {
    let directory = Directory::new();
    let skill = directory.skill();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let next: Prepare = Box::new(move || {
        Box::pin(async move {
            counted.fetch_add(1, Ordering::SeqCst);
            assert_eq!(std::fs::read(&skill).unwrap(), SKILL.as_bytes());
            Ok(())
        })
    });
    prepare(directory.data(), next)().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[compio::test]
async fn prepare_skips_next_when_ensure_fails() {
    let directory = Directory::new();
    std::fs::create_dir_all(directory.skill()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let Err(held) = prepare(directory.data(), next_ok(calls.clone()))().await else {
        panic!("prepare succeeded past a failed operator ensure")
    };
    assert_eq!(
        held,
        PrepareError::Held {
            reason: "operator skill provisioning failed"
        }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn prepare_propagates_the_downstream_held_unchanged() {
    let directory = Directory::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let next: Prepare = Box::new(move || {
        Box::pin(async move {
            counted.fetch_add(1, Ordering::SeqCst);
            Err(PrepareError::Held {
                reason: "synthetic downstream hold",
            })
        })
    });
    let Err(held) = prepare(directory.data(), next)().await else {
        panic!("prepare succeeded past a downstream hold")
    };
    assert_eq!(
        held,
        PrepareError::Held {
            reason: "synthetic downstream hold"
        }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read(directory.skill()).unwrap(), SKILL.as_bytes());
}
