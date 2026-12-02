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
use ycoding_core::session::prompt_cache::sha256;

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
fn embedded_skill_matches_the_pinned_digest() {
    assert_eq!(SKILL.len(), 29_937);
    assert_eq!(
        sha256(SKILL),
        "594b7e86dc02c51b4ae4f3577693e2f496928c2da56fad713023022750bb83b8"
    );
    assert!(SKILL.ends_with('\n'));
}

#[tokio::test]
async fn ensure_writes_an_absent_skill_and_its_parents() {
    let directory = Directory::new();
    ensure(directory.data()).await.unwrap();
    assert_eq!(std::fs::read(directory.skill()).unwrap(), SKILL.as_bytes());
}

#[tokio::test]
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

#[tokio::test]
async fn ensure_leaves_equal_bytes_untouched() {
    let directory = Directory::new();
    std::fs::create_dir_all(directory.skill().parent().unwrap()).unwrap();
    std::fs::write(directory.skill(), SKILL).unwrap();
    let modified = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    std::fs::File::options()
        .write(true)
        .open(directory.skill())
        .unwrap()
        .set_modified(modified)
        .unwrap();
    ensure(directory.data()).await.unwrap();
    assert_eq!(std::fs::read(directory.skill()).unwrap(), SKILL.as_bytes());
    assert_eq!(
        std::fs::metadata(directory.skill())
            .unwrap()
            .modified()
            .unwrap(),
        modified
    );
}

#[tokio::test]
async fn ensure_replaces_stale_bytes() {
    let directory = Directory::new();
    std::fs::create_dir_all(directory.skill().parent().unwrap()).unwrap();
    std::fs::write(directory.skill(), "synthetic stale operator skill\n").unwrap();
    ensure(directory.data()).await.unwrap();
    assert_eq!(std::fs::read(directory.skill()).unwrap(), SKILL.as_bytes());
}

#[tokio::test]
async fn ensure_replaces_invalid_utf8_bytes() {
    let directory = Directory::new();
    std::fs::create_dir_all(directory.skill().parent().unwrap()).unwrap();
    std::fs::write(directory.skill(), [0xff, 0xfe, 0xfd]).unwrap();
    ensure(directory.data()).await.unwrap();
    assert_eq!(std::fs::read(directory.skill()).unwrap(), SKILL.as_bytes());
}

#[tokio::test]
async fn ensure_propagates_a_nonmissing_read_failure() {
    let directory = Directory::new();
    std::fs::create_dir_all(directory.skill()).unwrap();
    let read = std::fs::read(directory.skill()).unwrap_err();
    assert_ne!(read.kind(), io::ErrorKind::NotFound);
    let error = ensure(directory.data()).await.unwrap_err();
    assert_eq!(error.kind(), read.kind());
}

#[tokio::test]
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
#[tokio::test]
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
#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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

#[tokio::test]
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
