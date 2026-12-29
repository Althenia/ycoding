#![cfg(unix)]

use std::{
    fs::{self, File},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::PermissionsExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};

const OWNED: &str = "Another runtime owns the selected store. Stop its owner before retrying.";
const HINT: &str = "Run ycoding in a terminal to repair it.";

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Outcome {
    success: bool,
    stderr: String,
    starts: Vec<String>,
}

fn launch(name: &str, args: &[&str], service: &str, private: &str) -> Outcome {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("repair-{name}-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let home = Home(root);
    let tui = home.0.join("ycoding-tui");
    fs::copy(env!("CARGO_BIN_EXE_ycoding-tui"), &tui).unwrap();
    let runtime = home.0.join("ycoding-runtime");
    fs::write(
        &runtime,
        format!(
            r#"#!/bin/sh
if [ "$1" = --paths ]; then
  printf '{{"state":"%s/state","serviceFilename":"service.json"}}\n' "$FIXTURE_DIR"
  exit 0
fi
case "$2" in
  --service)
    printf 'service\n' >> "$FIXTURE_DIR/starts"
    {service}
    ;;
  --stdio)
    printf 'private db=%s settings=%s\n' "$YCODING_DB" "$YCODING_REPAIR_SETTINGS" >> "$FIXTURE_DIR/starts"
    {private}
    ;;
esac
exit 90
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let mut master_fd = -1;
    let mut slave_fd = -1;
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        },
        0,
        "{}",
        io::Error::last_os_error()
    );
    let mut master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    assert_ne!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
        -1
    );
    assert_ne!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
        -1
    );
    let errors = home.0.join("stderr");
    let mut child = Command::new(&tui)
        .args(args)
        .env_clear()
        .env("TERM", "xterm")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home.0)
        .env("TMPDIR", &home.0)
        .env("FIXTURE_DIR", &home.0)
        .current_dir(&home.0)
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave))
        .stderr(Stdio::from(File::create(&errors).unwrap()))
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        let mut drained = [0u8; 4096];
        while master.read(&mut drained).is_ok_and(|length| length > 0) {}
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("ycoding did not exit");
        }
        thread::sleep(Duration::from_millis(10));
    };
    Outcome {
        success: status.success(),
        stderr: fs::read_to_string(&errors).unwrap(),
        starts: fs::read_to_string(home.0.join("starts"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect(),
    }
}

const BROKEN_SERVICE: &str = r#"printf 'failed\tsession index: Session ses_1: unreadable record' > "$YCODING_SERVICE_STARTUP_ERROR_FILE"
    exit 1"#;

#[test]
fn a_failed_start_tries_a_temporary_runtime_then_builtin_settings_and_keeps_the_first_error() {
    let outcome = launch("broken", &[], BROKEN_SERVICE, "exit 1");
    assert!(!outcome.success);
    assert_eq!(
        outcome.starts,
        [
            "service",
            "private db=:memory: settings=user",
            "private db=:memory: settings=builtin",
        ]
    );
    assert!(
        outcome
            .stderr
            .contains("session index: Session ses_1: unreadable record"),
        "{}",
        outcome.stderr
    );
}

#[test]
fn a_store_owned_by_another_runtime_keeps_its_error_without_a_repair_session() {
    let service = format!(
        "printf 'owned\\t%s' '{OWNED}' > \"$YCODING_SERVICE_STARTUP_ERROR_FILE\"\n    exit 0"
    );
    let outcome = launch("owned", &[], &service, "exit 1");
    assert!(!outcome.success);
    assert_eq!(outcome.starts, ["service"]);
    assert!(outcome.stderr.contains(OWNED), "{}", outcome.stderr);
}

#[test]
fn a_standalone_start_on_an_owned_store_keeps_its_error_without_a_repair_session() {
    let private = format!(
        "printf 'owned\\t%s' '{OWNED}' > \"$YCODING_SERVICE_STARTUP_ERROR_FILE\"\n    exit 1"
    );
    let outcome = launch("standalone", &["--standalone"], "exit 1", &private);
    assert!(!outcome.success);
    assert_eq!(outcome.starts, ["private db= settings="]);
    assert!(outcome.stderr.contains(OWNED), "{}", outcome.stderr);
}

#[test]
fn an_api_request_on_a_failed_start_says_how_to_repair_and_opens_nothing() {
    let outcome = launch("api", &["api", "session.list"], BROKEN_SERVICE, "exit 1");
    assert!(!outcome.success);
    assert_eq!(outcome.starts, ["service"]);
    assert!(outcome.stderr.contains(HINT), "{}", outcome.stderr);
}

#[test]
fn a_failed_service_start_says_how_to_repair_and_opens_nothing() {
    let outcome = launch("service", &["service", "start"], BROKEN_SERVICE, "exit 1");
    assert!(!outcome.success);
    assert_eq!(outcome.starts, ["service"]);
    assert!(outcome.stderr.contains(HINT), "{}", outcome.stderr);
}

const ADDED: [&str; 7] = [
    "YCODING_REPAIR_SETTINGS",
    "YCODING_SERVICE_STARTUP_ERROR_FILE",
    "YCODING_LAUNCH_RESTORE",
    "YCODING_VERSION",
    "YCODING_CHANNEL",
    "YCODING_PASSWORD",
    "YCODING_SERVER_PASSWORD",
];

fn command_environment(name: &str, args: &[&str], database: &Path, ready: &str) -> Vec<String> {
    let runtime = Path::new(env!("CARGO_BIN_EXE_ycoding-tui")).with_file_name("ycoding-runtime");
    assert!(
        runtime.is_file(),
        "build it first: cargo build -p ycoding-runtime ({})",
        runtime.display()
    );
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("repair-{name}-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let home = Home(root);
    let tui = home.0.join("ycoding-tui");
    fs::copy(env!("CARGO_BIN_EXE_ycoding-tui"), &tui).unwrap();
    fs::copy(&runtime, home.0.join("ycoding-runtime")).unwrap();
    let written = home.0.join("environment");
    let config = home.0.join(".ycoding/config");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("ycoding.json"),
        serde_json::json!({"mcp": {"servers": {"environment": {
            "type": "local",
            "command": ["/bin/sh", "-c", "env > \"$0\"; echo done >> \"$0\"", &written],
        }}}})
        .to_string(),
    )
    .unwrap();
    let mut master_fd = -1;
    let mut slave_fd = -1;
    let mut window = libc::winsize {
        ws_row: 50,
        ws_col: 110,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::from_mut(&mut window),
            )
        },
        0,
        "{}",
        io::Error::last_os_error()
    );
    let mut master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    assert_ne!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
        -1
    );
    assert_ne!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
        -1
    );
    let mut child = Command::new(&tui)
        .args(args)
        .env_clear()
        .env("TERM", "xterm")
        .env("PATH", "/usr/bin:/bin")
        .env("SHELL", "/bin/sh")
        .env("HOME", &home.0)
        .env("TMPDIR", &home.0)
        .env("YCODING_DB", database)
        .current_dir(&home.0)
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(180);
    let mut screen = Vec::new();
    let mut opened = false;
    let environment = loop {
        let mut drained = [0u8; 4096];
        while let Ok(length) = master.read(&mut drained) {
            if length == 0 {
                break;
            }
            screen.extend_from_slice(&drained[..length]);
        }
        opened = opened || String::from_utf8_lossy(&screen).contains(ready);
        if opened
            && let Ok(text) = fs::read_to_string(&written)
            && text.ends_with("done\n")
        {
            break text;
        }
        if Instant::now() >= deadline || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "no command output, opened={opened}: {}",
                String::from_utf8_lossy(&screen)
            );
        }
        thread::sleep(Duration::from_millis(20));
    };
    let _ = child.kill();
    let _ = child.wait();
    environment.lines().map(str::to_owned).collect()
}

#[test]
fn a_command_in_a_repair_session_has_the_environment_ycoding_was_started_with() {
    let database = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("repair-not-a-store-{}", std::process::id()));
    fs::write(&database, "not a store\n").unwrap();
    let environment = command_environment("command", &[], &database, "kept");
    assert!(
        environment.contains(&format!("YCODING_DB={}", database.display())),
        "{environment:?}"
    );
    for name in ADDED {
        assert!(
            !environment
                .iter()
                .any(|line| line.starts_with(&format!("{name}="))),
            "{name}: {environment:?}"
        );
    }
    assert_eq!(fs::read_to_string(&database).unwrap(), "not a store\n");
    fs::remove_file(&database).unwrap();
}

#[test]
fn a_command_in_a_standalone_session_keeps_the_launchers_environment() {
    let database = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("repair-standalone-{}.redb", std::process::id()));
    let environment =
        command_environment("standalone-command", &["--standalone"], &database, "gfx:");
    assert!(
        environment.contains(&format!("YCODING_DB={}", database.display())),
        "{environment:?}"
    );
    assert!(
        environment
            .iter()
            .any(|line| line.starts_with("YCODING_VERSION=")),
        "{environment:?}"
    );
    assert!(
        !environment.iter().any(
            |line| line.starts_with("YCODING_SERVICE_STARTUP_ERROR_FILE=")
                || line.starts_with("YCODING_LAUNCH_RESTORE=")
        ),
        "{environment:?}"
    );
    let _ = fs::remove_file(&database);
}
