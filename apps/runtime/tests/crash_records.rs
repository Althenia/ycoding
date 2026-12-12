use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::SystemTime,
};
use ycoding_core::{
    observability,
    resources::config::Roots,
    ycoding_crash::{self, FILE, Recorder},
};
use ycoding_runtime::launch::{Parsed, parse_launch};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ycoding-crash-records-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn log_directory(channel: Option<&str>, data: Option<&str>) -> std::path::PathBuf {
    let environment = BTreeMap::from(
        [
            ("HOME", Some("/home/fixture")),
            ("XDG_DATA_HOME", data),
            ("YCODING_CHANNEL", channel),
        ]
        .map(|(key, value)| (key.to_owned(), value.map(str::to_owned))),
    );
    let Parsed::Run(config) =
        parse_launch(&[], |name| environment.get(name).cloned().flatten()).unwrap()
    else {
        panic!("expected a server run");
    };
    config.roots.log.clone()
}

#[test]
fn crash_records_land_beside_the_runtime_log_for_every_channel_and_data_home() {
    for (channel, data) in [
        (None, None),
        (Some("latest"), Some("/srv/data")),
        (Some("beta"), None),
        (Some("beta"), Some("/srv/data")),
        (Some("latest"), Some("relative/data")),
    ] {
        let expected = ycoding_crash::log_directory(
            channel.unwrap_or("local"),
            data.map(OsStr::new),
            Some(OsStr::new("/home/fixture")),
        )
        .unwrap();
        assert_eq!(
            log_directory(channel, data),
            expected,
            "{channel:?} {data:?}"
        );
    }
}

#[test]
fn runtime_diagnostic_run_id_correlates_with_crash_records() {
    let root = Scratch::new("correlate");
    let roots = Roots::development(root.path()).unwrap();
    let mut diagnostics = observability::install(observability::Options {
        log_directory: roots.log.clone(),
        version: "0.14.1".into(),
        channel: "latest".into(),
        local: false,
        environment: BTreeMap::new(),
        events: None,
        rotation: Default::default(),
    })
    .unwrap();
    let run = diagnostics.run().to_owned();
    tracing::info!("runtime crash correlation fixture");
    diagnostics.close().unwrap();

    let recorder = Recorder::new(
        Some(roots.log.clone()),
        "runtime",
        "0.14.1",
        "latest",
        thread::current().id(),
    );
    recorder.correlate(&run);
    assert!(recorder.record_panic(thread::current().id(), SystemTime::now()));

    let runtime_log = fs::read_to_string(roots.log.join("ycoding.log")).unwrap();
    let crash_log = fs::read_to_string(roots.log.join(FILE)).unwrap();
    let expected = format!(" run={run} ");
    assert_ne!(run, "unknown");
    assert!(runtime_log.contains(&expected), "{runtime_log}");
    assert!(crash_log.contains(&expected), "{crash_log}");
    assert!(
        crash_log.contains(" component=runtime category=panic channel=latest build=0.14.1 "),
        "{crash_log}"
    );
}

#[test]
fn handled_runtime_exits_write_no_crash_record() {
    let root = Scratch::new("handled");
    let crash = root.path().join("ycoding/log").join(FILE);
    for (args, code) in [
        (&["--help"][..], 0),
        (&["--unknown-crash-record-flag"][..], 2),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
            .args(args)
            .env("HOME", root.path())
            .env("XDG_DATA_HOME", root.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}");
        assert!(!crash.exists(), "{args:?} created {crash:?}");
    }
}
