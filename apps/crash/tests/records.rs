use std::{
    ffi::OsStr,
    fs,
    path::Path,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use ycoding_crash::{FILE, LIMIT, Recorder, log_directory, timestamp};

fn recorder(directory: &Path, build: &str) -> Recorder {
    Recorder::new(
        Some(directory.to_owned()),
        "fixture",
        build,
        "latest",
        thread::current().id(),
    )
}

fn lines(directory: &Path) -> Vec<String> {
    fs::read_to_string(directory.join(FILE))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_main_thread_panic_writes_one_bounded_structured_line() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("log");
    let recorder = recorder(&directory, "0.14.1");
    recorder.correlate("0a1b2c3d");

    assert!(recorder.record_panic(
        thread::current().id(),
        UNIX_EPOCH + Duration::from_secs(1_796_559_072)
    ));

    let written = lines(&directory);
    assert_eq!(written.len(), 1);
    assert_eq!(
        written[0],
        format!(
            "timestamp=2026-12-06T12:11:12.000Z level=ERROR run=0a1b2c3d message=\"fatal panic\" component=fixture category=panic channel=latest build=0.14.1 pid={}",
            std::process::id()
        )
    );
}

#[test]
fn unsafe_build_and_run_values_are_replaced_with_unknown() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("log");
    let recorder = recorder(&directory, "/Users/someone/work space token=abc");
    recorder.correlate(&"x".repeat(65));

    assert!(recorder.record_panic(thread::current().id(), SystemTime::now()));

    let line = lines(&directory).remove(0);
    assert!(line.contains(" run=unknown "), "{line}");
    assert!(line.contains(" build=unknown "), "{line}");
    assert!(
        !line.contains("someone") && !line.contains("token"),
        "{line}"
    );
}

#[test]
fn a_panic_off_the_main_thread_and_a_repeat_record_nothing_more() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("log");
    let recorder = recorder(&directory, "1.0.0");
    let worker = thread::spawn(|| thread::current().id()).join().unwrap();

    assert!(!recorder.record_panic(worker, SystemTime::now()));
    assert!(!directory.join(FILE).exists());

    assert!(recorder.record_panic(thread::current().id(), SystemTime::now()));
    assert!(!recorder.record_panic(thread::current().id(), SystemTime::now()));
    assert_eq!(lines(&directory).len(), 1);
}

#[cfg(unix)]
#[test]
fn the_record_directory_and_file_are_private_and_retention_stays_bounded() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("log");
    for index in 0..400 {
        let build = format!("build-{index}");
        assert!(
            recorder(&directory, &build).record_panic(thread::current().id(), SystemTime::now())
        );
    }

    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&directory), 0o700);
    assert_eq!(mode(&directory.join(FILE)), 0o600);
    let written = lines(&directory);
    assert!(fs::metadata(directory.join(FILE)).unwrap().len() as usize <= LIMIT);
    assert!(written.last().unwrap().contains("build=build-399 "));
    assert!(!written.iter().any(|line| line.contains("build=build-0 ")));
    assert!(written.windows(2).all(|pair| {
        let index = |line: &String| {
            line.split("build=build-")
                .nth(1)
                .unwrap()
                .split(' ')
                .next()
                .unwrap()
                .parse::<u32>()
                .unwrap()
        };
        index(&pair[0]) < index(&pair[1])
    }));
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn an_unsafe_directory_or_a_symlinked_file_is_never_written() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let root = tempfile::tempdir().unwrap();
    let open = root.path().join("open");
    fs::create_dir(&open).unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(!recorder(&open, "1.0.0").record_panic(thread::current().id(), SystemTime::now()));
    assert!(!open.join(FILE).exists());

    let linked = root.path().join("linked");
    fs::create_dir(&linked).unwrap();
    fs::set_permissions(&linked, fs::Permissions::from_mode(0o700)).unwrap();
    let target = root.path().join("target");
    fs::write(&target, "kept\n").unwrap();
    symlink(&target, linked.join(FILE)).unwrap();
    assert!(!recorder(&linked, "1.0.0").record_panic(thread::current().id(), SystemTime::now()));
    assert_eq!(fs::read_to_string(&target).unwrap(), "kept\n");
}

#[test]
fn an_unwritable_destination_reports_failure_without_panicking() {
    let root = tempfile::tempdir().unwrap();
    let blocker = root.path().join("blocker");
    fs::write(&blocker, "file").unwrap();

    assert!(
        !recorder(&blocker.join("log"), "1.0.0")
            .record_panic(thread::current().id(), SystemTime::now())
    );
    assert!(
        !Recorder::new(None, "fixture", "1.0.0", "latest", thread::current().id())
            .record_panic(thread::current().id(), SystemTime::now())
    );
}

#[test]
fn the_log_directory_follows_the_runtime_data_layout() {
    fn os(value: &str) -> Option<&OsStr> {
        Some(OsStr::new(value))
    }
    assert_eq!(
        log_directory("latest", os("/data"), os("/home/me")).unwrap(),
        Path::new("/data/ycoding/log")
    );
    assert_eq!(
        log_directory("beta", os("/data"), os("/home/me")).unwrap(),
        Path::new("/data/ycoding-beta/log")
    );
    assert_eq!(
        log_directory("local", os("relative"), os("/home/me")).unwrap(),
        Path::new("/home/me/.ycoding/data/log")
    );
    assert_eq!(
        log_directory("beta", os("relative"), os("/home/me")).unwrap(),
        Path::new("/home/me/.ycoding/beta/data/log")
    );
    assert_eq!(log_directory("latest", None, os("relative")), None);
    assert_eq!(log_directory("latest", None, None), None);
}

#[test]
fn timestamps_are_utc_milliseconds() {
    assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    assert_eq!(
        timestamp(UNIX_EPOCH + Duration::from_millis(1_796_559_072_045)),
        "2026-12-06T12:11:12.045Z"
    );
    assert_eq!(
        timestamp(UNIX_EPOCH + Duration::from_secs(1_709_164_800)),
        "2024-02-29T00:00:00.000Z"
    );
}
