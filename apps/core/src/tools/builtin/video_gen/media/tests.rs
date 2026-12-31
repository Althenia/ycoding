use super::{digest, export, import, read};
use crate::tools::builtin::video_gen::verify::Expected;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs::{self, File},
    io::{Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const JOB: &str = "vid_0123456789abcdef0123456789abcdef";
const TRANSFER: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "11111111111111111111111111111111";
const LIMIT: u32 = 524_288;

fn sha(bytes: &[u8]) -> String {
    crate::cca::encoding::hex(&openssl::sha::sha256(bytes))
}

fn expected() -> Expected {
    Expected {
        width: 160,
        height: 90,
        duration_ms: 3000,
        audio: Some(false),
    }
}

fn private_dir(path: &Path) {
    fs::DirBuilder::new().mode(0o700).create(path).unwrap();
}

thread_local! {
    static IMPORT_PROBE: Cell<Option<PathBuf>> = const { Cell::new(None) };
    static IMPORT_CLONE: Cell<Option<File>> = const { Cell::new(None) };
}

pub(super) fn capture_import_lock(file: &File) {
    if let Some(root) = IMPORT_PROBE.take() {
        IMPORT_CLONE.set(Some(file.try_clone().unwrap()));
        assert_eq!(super::retire(&root), Err("media_unavailable"));
    }
}

mod lifecycle {
    use super::{JOB, OTHER, private_dir};
    use crate::tools::builtin::video_gen::media::{prepare, retire};
    use std::{
        fs::{self, File},
        io::Write,
        os::unix::fs::{MetadataExt, OpenOptionsExt, symlink},
        path::{Path, PathBuf},
    };

    struct Area {
        data: PathBuf,
        parent: PathBuf,
        root: PathBuf,
    }

    impl Area {
        fn new() -> Self {
            let data = fs::canonicalize(std::env::temp_dir())
                .unwrap()
                .join(crate::platform::identifier("video-lifecycle-").unwrap());
            private_dir(&data);
            let parent = data.join("generated-video");
            let root = parent.join(JOB);
            Self { data, parent, root }
        }

        fn populated() -> Self {
            let area = Self::new();
            private_dir(&area.parent);
            private_dir(&area.root);
            for name in ["original.mp4", "poster.jpg", ".verified.json"] {
                private_file(&area.root.join(name), b"private fixture");
            }
            area
        }
    }

    impl Drop for Area {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.data).unwrap();
        }
    }

    fn private_file(path: &Path, contents: &[u8]) {
        File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap()
            .write_all(contents)
            .unwrap();
    }

    #[test]
    fn completed_import_releases_the_lock_even_with_a_duplicate_descriptor() {
        use super::{IMPORT_CLONE, IMPORT_PROBE, TRANSFER, expected, export, import, read, sha};

        let area = Area::new();
        let root = &area.root;
        private_dir(&area.parent);
        private_dir(root);
        private_file(&root.join("original.mp4"), b"clip");
        private_file(&root.join("poster.jpg"), b"jpeg");
        let receipt = serde_json::json!({
            "transfer": TRANSFER, "createdMs": 1,
            "media": {
                "original": {
                    "artifactID":format!("video:{JOB}:original"), "mime":"video/mp4",
                    "bytes":4, "digest":sha(b"clip"), "width":160, "height":90,
                    "durationMs":3000, "audio":false
                },
                "poster": {
                    "artifactID":format!("video:{JOB}:poster"), "mime":"image/jpeg",
                    "bytes":4, "digest":sha(b"jpeg")
                }
            }
        });
        private_file(&root.join(".verified.json"), receipt.to_string().as_bytes());
        IMPORT_PROBE.set(Some(root.clone()));
        let media = import(root, &area.data, TRANSFER, 4, 1, &expected(), &|| false).unwrap();
        let duplicate = IMPORT_CLONE.take().expect("import must hold its lock");
        let original = &media["original"];
        assert_eq!(read(root, "original", original, 0, 4), Ok(b"clip".to_vec()));
        let destination = area.data.join("saved.mp4");
        export(root, original, &destination, &|| false).unwrap();
        assert_eq!(fs::read(destination).unwrap(), b"clip");
        retire(root).unwrap();
        assert!(!root.exists());
        drop(duplicate);
    }

    #[test]
    fn prepare_creates_private_directories_and_reuses_the_exact_leaf() {
        let area = Area::new();
        prepare(&area.root).unwrap();
        let identity = |path: &Path| {
            let meta = fs::symlink_metadata(path).unwrap();
            assert!(meta.is_dir());
            assert_eq!(meta.mode() & 0o777, 0o700);
            assert_eq!(meta.uid(), unsafe { libc::geteuid() });
            (meta.dev(), meta.ino())
        };
        let before = (identity(&area.parent), identity(&area.root));
        let original = area.root.join("original.mp4");
        private_file(&original, b"already saved");
        prepare(&area.root).unwrap();
        assert_eq!((identity(&area.parent), identity(&area.root)), before);
        assert_eq!(fs::read(original).unwrap(), b"already saved");
        assert_eq!(fs::read_dir(&area.root).unwrap().count(), 1);
    }

    #[test]
    fn neither_action_follows_links_or_accepts_a_different_namespace() {
        let area = Area::new();
        let wrong = area.data.join("other").join(JOB);
        for path in [
            wrong,
            area.parent.join("vid_bad"),
            area.parent.join(JOB.to_uppercase()),
            area.data.join("escape/../generated-video").join(JOB),
        ] {
            assert!(prepare(&path).is_err());
            assert!(retire(&path).is_err());
        }
        assert_eq!(fs::read_dir(&area.data).unwrap().count(), 0);
        let other = area.data.join("other");
        private_dir(&other);
        let outside = other.join(JOB);
        private_dir(&outside);
        let kept = outside.join("original.mp4");
        private_file(&kept, b"not our file");
        symlink(&other, &area.parent).unwrap();
        assert!(prepare(&area.root).is_err());
        assert!(retire(&area.root).is_err());
        assert_eq!(fs::read(&kept).unwrap(), b"not our file");
        fs::remove_file(&area.parent).unwrap();
        private_dir(&area.parent);
        symlink(&outside, &area.root).unwrap();
        assert!(prepare(&area.root).is_err());
        assert!(retire(&area.root).is_err());
        assert_eq!(fs::read(kept).unwrap(), b"not our file");
        assert!(area.root.is_symlink());
    }

    #[test]
    fn retirement_tolerates_missing_files_and_reclaims_only_the_selected_job() {
        let area = Area::new();
        retire(&area.root).unwrap();
        assert!(!area.parent.exists());
        let area = Area::populated();
        let sibling = area.parent.join(format!("vid_{OTHER}"));
        private_dir(&sibling);
        private_file(&sibling.join("original.mp4"), b"different job");
        fs::remove_file(area.root.join("poster.jpg")).unwrap();
        for data in [b"partial".as_slice(), b""] {
            private_file(
                &area
                    .root
                    .join(crate::platform::identifier(".video-").unwrap()),
                data,
            );
        }
        retire(&area.root).unwrap();
        assert!(!area.root.exists());
        retire(&area.root).unwrap();
        assert!(!area.root.exists());
        assert_eq!(
            fs::read(sibling.join("original.mp4")).unwrap(),
            b"different job"
        );
        assert_eq!(fs::read_dir(&area.parent).unwrap().count(), 1);
    }

    #[test]
    fn unknown_names_and_subdirectories_are_not_retirement_authority() {
        let area = Area::populated();
        let names = [
            "notes.mp4",
            "poster.jpg.bak",
            ".verified.json.backup",
            ".video-",
            ".video-123456789abcABCDEFGHIJKLM_",
            ".video-zzzzzzzzzzzzABCDEFGHIJKLMN",
        ];
        for name in names {
            private_file(&area.root.join(name), b"keep");
        }
        let nested = area.root.join("other");
        private_dir(&nested);
        private_file(&nested.join("original.mp4"), b"keep nested");
        retire(&area.root).unwrap();
        retire(&area.root).unwrap();
        for name in names {
            assert_eq!(fs::read(area.root.join(name)).unwrap(), b"keep");
        }
        assert_eq!(
            fs::read(nested.join("original.mp4")).unwrap(),
            b"keep nested"
        );
        assert_eq!(fs::read_dir(&area.root).unwrap().count(), names.len() + 1);
    }

    #[test]
    fn active_or_redirected_files_prevent_retirement_without_discarding_an_original() {
        let area = Area::populated();
        let folder = File::open(&area.root).unwrap();
        folder.try_lock_shared().unwrap();
        assert!(retire(&area.root).is_err());
        drop(folder);
        let file = File::open(area.root.join("poster.jpg")).unwrap();
        file.try_lock().unwrap();
        assert!(retire(&area.root).is_err());
        drop(file);
        assert_eq!(fs::read_dir(&area.root).unwrap().count(), 3);
        let outside = area.data.join("outside.jpg");
        let poster = area.root.join("poster.jpg");
        fs::rename(&poster, &outside).unwrap();
        symlink(&outside, &poster).unwrap();
        assert!(retire(&area.root).is_err());
        assert!(poster.is_symlink());
        fs::remove_file(&poster).unwrap();
        fs::hard_link(&outside, &poster).unwrap();
        assert!(retire(&area.root).is_err());
        assert_eq!(fs::metadata(&poster).unwrap().nlink(), 2);
        fs::remove_file(&poster).unwrap();
        private_dir(&poster);
        assert!(retire(&area.root).is_err());
        assert_eq!(
            fs::read(area.root.join("original.mp4")).unwrap(),
            b"private fixture"
        );
        assert_eq!(fs::read(&outside).unwrap(), b"private fixture");
        fs::remove_dir(&poster).unwrap();
        retire(&area.root).unwrap();
        assert!(!area.root.exists());
        assert_eq!(fs::read(outside).unwrap(), b"private fixture");
    }
}

struct World {
    base: PathBuf,
    root: PathBuf,
    downloads: PathBuf,
    source: PathBuf,
    since: u64,
}

impl World {
    fn new() -> Self {
        let base = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(crate::platform::identifier("video-media-").unwrap());
        private_dir(&base);
        let root = base.join(JOB);
        let downloads = base.join("Downloads");
        let source = downloads.join("YCoding").join(format!("{TRANSFER}.mp4"));
        private_dir(&root);
        private_dir(&downloads);
        private_dir(source.parent().unwrap());
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
            - 2000;
        let world = Self {
            base,
            root,
            downloads,
            source,
            since,
        };
        let program = [
            "/opt/homebrew/opt/ffmpeg/bin/ffmpeg",
            "/usr/local/opt/ffmpeg/bin/ffmpeg",
            "/usr/bin/ffmpeg",
            "/usr/local/bin/ffmpeg",
            "/opt/local/bin/ffmpeg",
        ]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .expect("synthetic MP4 requires installed FFmpeg");
        assert!(
            Command::new(program)
                .env_clear()
                .current_dir(&world.base)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .args([
                    "-nostdin",
                    "-n",
                    "-v",
                    "error",
                    "-filter_threads",
                    "1",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=160x90:rate=8:duration=3",
                    "-an",
                    "-c:v",
                    "mpeg4",
                    "-threads:v",
                    "1",
                    "-movflags",
                    "+faststart",
                    "-f",
                    "mp4"
                ])
                .arg(&world.source)
                .status()
                .unwrap()
                .success()
        );
        world
    }

    fn bytes(&self) -> u64 {
        fs::metadata(&self.source).unwrap().len()
    }

    fn load(&self) -> Value {
        import(
            &self.root,
            &self.downloads,
            TRANSFER,
            self.bytes(),
            self.since,
            &expected(),
            &|| false,
        )
        .unwrap()
    }

    fn empty(&self) {
        assert_eq!(
            fs::read_dir(&self.root).unwrap().count(),
            0,
            "failed import left staged or published files"
        );
    }
}

impl Drop for World {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.base).unwrap();
    }
}

#[test]
#[ignore = "local video media integration requires trusted FFmpeg and ffprobe; run this module with --ignored"]
fn exact_transfer_imports_only_the_verified_original_and_private_jpeg_and_repeats_without_replacement()
 {
    let w = World::new();
    let bytes = fs::read(&w.source).unwrap();
    let unrelated = w.downloads.join("YCoding").join(format!("{OTHER}.mp4"));
    fs::write(&unrelated, b"private-marker").unwrap();
    let receipt = w.load();
    let original = w.root.join("original.mp4");
    let poster = w.root.join("poster.jpg");
    let jpeg = fs::read(&poster).unwrap();
    assert_eq!(
        receipt,
        json!({
            "original": {"artifactID":format!("video:{JOB}:original"), "mime":"video/mp4", "bytes":bytes.len(), "digest":sha(&bytes), "width":160, "height":90, "durationMs":3000, "audio":false},
            "poster": {"artifactID":format!("video:{JOB}:poster"), "mime":"image/jpeg", "bytes":jpeg.len(), "digest":sha(&jpeg)}
        })
    );
    assert_eq!(fs::read(&original).unwrap(), bytes);
    assert_eq!(fs::read(&unrelated).unwrap(), b"private-marker");
    assert_eq!(fs::read(&w.source).unwrap(), bytes);
    assert!(jpeg.len() <= 1024 * 1024);
    assert!(image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).is_ok());
    let stamp = |path: &Path| {
        let info = fs::metadata(path).unwrap();
        assert_eq!(info.mode() & 0o077, 0);
        assert_eq!(info.nlink(), 1);
        (info.dev(), info.ino(), info.modified().unwrap())
    };
    let before = (stamp(&original), stamp(&poster));
    assert_eq!(w.load(), receipt);
    assert_eq!((stamp(&original), stamp(&poster)), before);
    let size = w.bytes();
    fs::remove_file(&w.source).unwrap();
    assert_eq!(
        import(
            &w.root,
            &w.downloads,
            TRANSFER,
            size,
            w.since,
            &expected(),
            &|| false
        )
        .unwrap(),
        receipt,
        "the completed import must survive a lost reply without another download"
    );
    assert_eq!((stamp(&original), stamp(&poster)), before);
    fs::write(&w.source, &bytes).unwrap();
    assert!(
        import(
            &w.root,
            &w.downloads,
            OTHER,
            w.bytes(),
            w.since,
            &expected(),
            &|| false
        )
        .is_err()
    );
    assert_eq!(fs::read(original).unwrap(), bytes);
}

#[test]
#[ignore = "local video media integration requires trusted FFmpeg and ffprobe; run this module with --ignored"]
fn receipt_size_freshness_transfer_and_expected_settings_must_match_before_publication() {
    let w = World::new();
    let len = w.bytes();
    let original = fs::read(&w.source).unwrap();
    for (transfer, size, since) in [
        ("../private-marker", len, w.since),
        ("bad", len, w.since),
        (OTHER, len, w.since),
        (TRANSFER, len + 1, w.since),
        (TRANSFER, 0, w.since),
        (TRANSFER, len, u64::MAX),
    ] {
        assert!(
            import(
                &w.root,
                &w.downloads,
                transfer,
                size,
                since,
                &expected(),
                &|| false
            )
            .is_err()
        );
        w.empty();
    }
    let stale = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    File::options()
        .write(true)
        .open(&w.source)
        .unwrap()
        .set_modified(stale)
        .unwrap();
    assert!(
        import(
            &w.root,
            &w.downloads,
            TRANSFER,
            len,
            w.since,
            &expected(),
            &|| false
        )
        .is_err()
    );
    w.empty();
    fs::remove_file(&w.source).unwrap();
    fs::write(&w.source, &original).unwrap();
    let wrong = Expected {
        width: 640,
        ..expected()
    };
    assert_eq!(
        import(
            &w.root,
            &w.downloads,
            TRANSFER,
            len,
            w.since,
            &wrong,
            &|| false
        )
        .err(),
        Some("video_mismatch")
    );
    w.empty();
    assert_eq!(fs::read(&w.source).unwrap(), original);
    assert_eq!(w.load()["original"]["digest"], sha(&original));
}

#[test]
#[ignore = "local video media integration requires trusted FFmpeg and ffprobe; run this module with --ignored"]
fn cancellation_or_a_conflicting_poster_leaves_download_intact_and_no_partial_original() {
    let w = World::new();
    let original = fs::read(&w.source).unwrap();
    let checks = Cell::new(0);
    assert_eq!(
        import(
            &w.root,
            &w.downloads,
            TRANSFER,
            w.bytes(),
            w.since,
            &expected(),
            &|| {
                checks.set(checks.get() + 1);
                checks.get() >= 3
            }
        )
        .err(),
        Some("cancelled")
    );
    w.empty();
    let late_stop = || w.root.join("original.mp4").exists();
    assert_eq!(
        import(
            &w.root,
            &w.downloads,
            TRANSFER,
            w.bytes(),
            w.since,
            &expected(),
            &late_stop
        )
        .err(),
        Some("cancelled")
    );
    w.empty();
    let outside = w.base.join("first-download.mp4");
    let replaced = Cell::new(false);
    let swap_during_staging = || {
        if !replaced.get() && fs::read_dir(&w.root).unwrap().next().is_some() {
            fs::rename(&w.source, &outside).unwrap();
            fs::write(&w.source, &original).unwrap();
            replaced.set(true);
        }
        false
    };
    assert!(
        import(
            &w.root,
            &w.downloads,
            TRANSFER,
            w.bytes(),
            w.since,
            &expected(),
            &swap_during_staging
        )
        .is_err()
    );
    assert!(replaced.get());
    assert_eq!(fs::read(&w.source).unwrap(), original);
    assert_eq!(fs::read(&outside).unwrap(), original);
    w.empty();
    let occupied = w.root.join("poster.jpg");
    fs::write(&occupied, b"existing user file").unwrap();
    assert!(
        import(
            &w.root,
            &w.downloads,
            TRANSFER,
            w.bytes(),
            w.since,
            &expected(),
            &|| false
        )
        .is_err()
    );
    assert!(!w.root.join("original.mp4").exists());
    assert_eq!(fs::read(&occupied).unwrap(), b"existing user file");
    assert_eq!(fs::read_dir(&w.root).unwrap().count(), 1);
    assert_eq!(fs::read(&w.source).unwrap(), original);
    fs::remove_file(occupied).unwrap();
    let target = w.root.join("original.mp4");
    let saved = w.base.join("unlinked-original.mp4");
    let change_after_checking_original = || {
        if w.root.join("poster.jpg").exists() && !saved.exists() {
            fs::rename(&target, &saved).unwrap();
            fs::write(&target, b"unrelated replacement").unwrap();
        }
        false
    };
    assert!(
        import(
            &w.root,
            &w.downloads,
            TRANSFER,
            w.bytes(),
            w.since,
            &expected(),
            &change_after_checking_original
        )
        .is_err(),
        "an original replaced while the poster was published cannot complete"
    );
    assert_eq!(fs::read(&target).unwrap(), b"unrelated replacement");
    assert_eq!(fs::read(&saved).unwrap(), original);
    assert_eq!(fs::read_dir(&w.root).unwrap().count(), 1);
    fs::remove_file(target).unwrap();
    assert_eq!(w.load()["original"]["digest"], sha(&original));
}

#[test]
#[ignore = "local video media integration requires trusted FFmpeg and ffprobe; run this module with --ignored"]
fn a_link_at_the_transfer_directory_or_file_or_output_never_redirects_media() {
    let w = World::new();
    let len = w.bytes();
    let outside = w.base.join("other.mp4");
    fs::rename(&w.source, &outside).unwrap();
    let reject = || {
        assert!(
            import(
                &w.root,
                &w.downloads,
                TRANSFER,
                len,
                w.since,
                &expected(),
                &|| false
            )
            .is_err()
        )
    };
    symlink(&outside, &w.source).unwrap();
    reject();
    assert!(digest(&w.source).is_err());
    fs::remove_file(&w.source).unwrap();
    fs::hard_link(&outside, &w.source).unwrap();
    reject();
    fs::remove_file(&w.source).unwrap();
    fs::rename(&outside, &w.source).unwrap();
    let folder = w.downloads.join("YCoding");
    let moved = w.base.join("unrelated");
    fs::rename(&folder, &moved).unwrap();
    symlink(&moved, &folder).unwrap();
    reject();
    w.empty();
    fs::remove_file(&folder).unwrap();
    fs::rename(moved, folder).unwrap();
    let output = w.root.join("original.mp4");
    symlink(&outside, &output).unwrap();
    reject();
    assert!(!outside.exists());
    assert!(output.is_symlink());
    assert_eq!(fs::read_dir(&w.root).unwrap().count(), 1);
}

#[test]
#[ignore = "local video media integration requires trusted FFmpeg and ffprobe; run this module with --ignored"]
fn original_ranges_above_the_attachment_limit_match_exact_bytes_at_both_edges_and_eof() {
    let w = World::new();
    let mut file = File::options().append(true).open(&w.source).unwrap();
    let size = w.bytes();
    let padding = 21_u32 * 1024 * 1024;
    file.write_all(&padding.to_be_bytes()).unwrap();
    file.write_all(b"free").unwrap();
    file.set_len(size + u64::from(padding)).unwrap();
    drop(file);
    let receipt = w.load();
    let descriptor = &receipt["original"];
    let source = fs::read(&w.source).unwrap();
    assert_eq!(digest(&w.source).unwrap(), (sha(&source), w.bytes()));
    for (offset, length) in [
        (0, LIMIT),
        (73, 16),
        (w.bytes() - 3, 200),
        (w.bytes(), 1),
        (0, 0),
    ] {
        let bytes = read(&w.root, "original", descriptor, offset, length).unwrap();
        let end = (offset + u64::from(length)).min(w.bytes());
        assert_eq!(bytes, source[offset as usize..end as usize]);
    }
    assert!(read(&w.root, "original", descriptor, w.bytes() + 1, 1).is_err());
    assert!(read(&w.root, "original", descriptor, 0, LIMIT + 1).is_err());
    assert_eq!(
        read(&w.root, "poster", &receipt["poster"], 0, LIMIT).unwrap(),
        fs::read(w.root.join("poster.jpg")).unwrap()
    );
    let oversized = w.base.join("too-big.mp4");
    File::create(&oversized)
        .unwrap()
        .set_len(128 * 1024 * 1024 + 1)
        .unwrap();
    assert!(digest(&oversized).is_err());
}

#[test]
#[ignore = "local video media integration requires trusted FFmpeg and ffprobe; run this module with --ignored"]
fn descriptors_and_cached_file_proofs_never_authorize_a_different_job_or_modified_bytes() {
    let w = World::new();
    let receipt = w.load();
    let descriptor = &receipt["original"];
    assert_eq!(
        read(&w.root, "original", descriptor, 0, 8).unwrap(),
        fs::read(&w.source).unwrap()[..8]
    );
    for part in ["poster", "status", "../original.mp4", ""] {
        assert!(read(&w.root, part, descriptor, 0, 8).is_err());
    }
    for (key, value) in [
        ("artifactID", json!(format!("video:vid_{OTHER}:original"))),
        ("mime", json!("image/jpeg")),
        ("bytes", json!(w.bytes() + 1)),
        ("digest", json!("a".repeat(64))),
        ("audio", json!(true)),
        ("width", json!(123)),
        ("private-marker", json!(true)),
    ] {
        let mut forged = descriptor.clone();
        forged[key] = value;
        assert!(read(&w.root, "original", &forged, 0, 8).is_err(), "{key}");
        assert!(
            export(&w.root, &forged, &w.base.join("bad.mp4"), &|| false).is_err(),
            "{key}"
        );
    }
    assert!(!w.base.join("bad.mp4").exists());
    let original = w.root.join("original.mp4");
    let before = fs::metadata(&original).unwrap();
    let mut file = File::options().write(true).open(&original).unwrap();
    file.seek(SeekFrom::Start(0)).unwrap();
    file.write_all(b"evil").unwrap();
    file.set_modified(before.modified().unwrap()).unwrap();
    drop(file);
    assert!(read(&w.root, "original", descriptor, 0, 8).is_err());
    assert!(export(&w.root, descriptor, &w.base.join("bad.mp4"), &|| false).is_err());
    let poster = w.root.join("poster.jpg");
    let moved = w.base.join("moved.jpg");
    fs::rename(&poster, &moved).unwrap();
    symlink(&moved, &poster).unwrap();
    assert!(read(&w.root, "poster", &receipt["poster"], 0, 8).is_err());
}

#[test]
#[ignore = "local video media integration requires trusted FFmpeg and ffprobe; run this module with --ignored"]
fn saving_is_atomic_no_clobber_cancellable_and_recoverable_without_another_download() {
    let w = World::new();
    let receipt = w.load();
    let descriptor = &receipt["original"];
    let expected = fs::read(&w.source).unwrap();
    fs::remove_file(&w.source).unwrap();
    let path = w.base.join("assets/sailboat.mp4");
    assert_eq!(
        export(&w.root, descriptor, &path, &|| true),
        Err("cancelled")
    );
    assert!(!path.exists());
    let traversal = w.base.join("never/../escape.mp4");
    assert!(export(&w.root, descriptor, &traversal, &|| false).is_err());
    assert!(!w.base.join("never").exists());
    assert!(!w.base.join("escape.mp4").exists());
    export(&w.root, descriptor, &path, &|| false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), expected);
    let identity = fs::metadata(&path).unwrap().ino();
    export(&w.root, descriptor, &path, &|| false).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().ino(), identity);
    fs::write(&path, b"different").unwrap();
    assert!(export(&w.root, descriptor, &path, &|| false).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"different");
    let linked = w.base.join("linked");
    symlink(path.parent().unwrap(), &linked).unwrap();
    assert!(export(&w.root, descriptor, &linked.join("escape.mp4"), &|| false).is_err());
    let checks = Cell::new(0);
    let again = w.base.join("assets/again.mp4");
    assert_eq!(
        export(&w.root, descriptor, &again, &|| {
            checks.set(checks.get() + 1);
            checks.get() >= 3
        }),
        Err("cancelled")
    );
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    assert_eq!(
        export(&w.root, descriptor, &again, &|| again.exists()),
        Err("cancelled")
    );
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    export(&w.root, descriptor, &again, &|| false).unwrap();
    assert_eq!(fs::read(again).unwrap(), expected);
    assert_eq!(fs::read(w.root.join("original.mp4")).unwrap(), expected);
}
