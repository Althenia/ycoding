// Exercise the installed-style binary through a PTY with only the runtime peer replaced.
use super::*;
use std::{
    fs::File,
    io::{Read, Write},
    net::SocketAddr,
    os::fd::{AsRawFd, FromRawFd},
    ptr,
};
use tokio::io::unix::AsyncFd;

struct Pty {
    master: AsyncFd<File>,
    screen: vt100::Parser,
}

impl Pty {
    fn open() -> (Self, File) {
        let (mut master, mut slave) = (-1, -1);
        let mut size = libc::winsize {
            ws_row: 24,
            ws_col: 80,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &raw mut size,
                )
            },
            0
        );
        let (master, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        for fd in [&master, &slave] {
            assert_eq!(
                unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
                0
            );
        }
        assert_eq!(
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
            0
        );
        (
            Self {
                master: AsyncFd::new(master).unwrap(),
                screen: vt100::Parser::new(24, 80, 0),
            },
            slave,
        )
    }

    async fn until(&mut self, text: &str) {
        let result = timeout(Duration::from_secs(4), async {
            while !self.screen.screen().contents().contains(text) {
                let mut ready = self.master.readable().await.unwrap();
                let mut bytes = [0; 8192];
                if let Ok(read) = ready.try_io(|fd| fd.get_ref().read(&mut bytes)) {
                    let count = read.unwrap();
                    assert!(count > 0);
                    self.screen.process(&bytes[..count]);
                }
            }
        })
        .await;
        assert!(
            result.is_ok(),
            "missing {text:?}\n{}",
            self.screen.screen().contents()
        );
    }

    fn key(&mut self, bytes: &[u8]) {
        self.master.get_ref().write_all(bytes).unwrap();
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(
            unsafe { libc::ioctl(self.master.get_ref().as_raw_fd(), libc::TIOCSWINSZ, &size) },
            0
        );
        self.screen.screen_mut().set_size(rows, cols);
    }
}

pub(super) async fn interact(
    address: SocketAddr,
    pending_seen: &tokio::sync::Notify,
) -> std::process::Output {
    let (mut pty, slave) = Pty::open();
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
        .arg(format!("--server=http://{address}"))
        .env_remove("YCODING_PASSWORD")
        .env("TERM", "xterm-256color")
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    pty.until("Message").await;
    pty.key(b"\x18r");
    pty.until("Choose a label").await;
    pty.key(b"\r");
    pty.until("Cancel request").await;
    pty.key(b"\t\x07");
    pty.until("Label is required").await;
    pty.resize(38, 14);
    pty.key(b"a");
    pty.until("> a").await;
    pty.key(b"\x1b[Z");
    pty.until("▸ Cancel request").await;
    pty.resize(140, 40);
    pty.key(b"\t");
    pty.until("▸ Reply").await;
    pty.key(b"\x07");
    pty.until("Submitting decision").await;
    pending_seen.notify_one();
    pty.until("Pending decisions").await;
    pty.key(b"\x1b[?7u\x1b[99;5u\x1b[99;5:3u\x1b[99;5u");
    child.wait_with_output().await.unwrap()
}

pub(super) async fn saved_session(
    address: SocketAddr,
    snapshot_ready: &tokio::sync::Notify,
    disconnect: &tokio::sync::Notify,
    fail: bool,
) -> std::process::Output {
    let (mut pty, slave) = Pty::open();
    pty.resize(140, 40);
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
        .args([
            format!("--server=http://{address}"),
            format!("--session={ROOT}"),
        ])
        .env_remove("YCODING_PASSWORD")
        .env("TERM", "xterm-256color")
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    if fail {
        pty.until("session.snapshot was not available · Ctrl+R")
            .await;
        let screen = pty.screen.screen().contents();
        assert!(!screen.contains("synthetic private detail"));
        assert!(!screen.contains("Reconnecting"));
        pty.key(b"\x12");
    } else {
        pty.until("Loading session…").await;
        snapshot_ready.notify_one();
    }
    pty.until("Recover this saved transcript").await;
    pty.until("Approval: Auto").await;
    pty.until("defer off").await;
    if fail {
        pty.until("session.outstanding was not available · Ctrl+R")
            .await;
    } else {
        pty.until("Last reported").await;
        pty.until("Synchronizing session…").await;
    }
    assert!(!pty.screen.screen().contents().contains("Reconnecting"));
    pty.key(b"Keep this draft\r editable");
    pty.until("Keep this draft editable").await;
    if fail {
        pty.key(b"\x12");
        pty.until("  ready").await;
        assert!(!pty.screen.screen().contents().contains("Ctrl+R"));
    } else {
        disconnect.notify_one();
        pty.until("Reconnecting…").await;
    }
    let screen = pty.screen.screen().contents();
    for retained in [
        "Recover this saved transcript",
        "Approval: Auto",
        "defer off",
        "Keep this draft editable",
    ] {
        assert!(screen.contains(retained), "missing {retained:?}\n{screen}");
    }
    assert_eq!(
        unsafe { libc::kill(child.id().unwrap().try_into().unwrap(), libc::SIGTERM) },
        0
    );
    child.wait_with_output().await.unwrap()
}

#[tokio::test]
async fn saved_session_reports_read_failures_and_recovers_without_resending() {
    let (result, requests) = run(
        &[],
        Fixture {
            saved_session: true,
            fail_saved_session: true,
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(result.status.success());
    for (operation, attempts) in [
        ("session.snapshot", 3),
        ("session.outstanding", 2),
        ("session.prompt", 0),
    ] {
        assert_eq!(
            requests
                .iter()
                .filter(|(name, _)| name == operation)
                .count(),
            attempts,
            "{operation}"
        );
    }
}

#[tokio::test]
async fn saved_session_renders_with_catalog_and_execution_activity_unavailable() {
    let (result, requests) = run(
        &[],
        Fixture {
            saved_session: true,
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(result.status.success());
    for operation in [
        "session.snapshot",
        "session.autonomy.get",
        "session.outstanding",
        "model.list",
    ] {
        assert!(
            requests.iter().any(|(name, _)| name == operation),
            "{operation} was not requested"
        );
    }
    assert!(!requests.iter().any(|(name, _)| name == "session.prompt"));
}

#[tokio::test]
async fn saved_antigravity_session_opens_in_its_recorded_directory() {
    let directory = "/synthetic/neon";
    let (result, requests) = run(
        &[],
        Fixture {
            saved_session: true,
            saved_session_directory: Some(directory),
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(result.status.success());
    let locations: Vec<_> = requests
        .iter()
        .filter(|(operation, _)| operation == "location.get")
        .map(|(_, request)| &request["query"]["location"]["directory"])
        .collect();
    assert_eq!(locations, [&json!(directory)]);
    assert!(
        !requests
            .iter()
            .any(|(name, _)| matches!(name.as_str(), "session.prompt" | "session.resume"))
    );
}

#[tokio::test]
async fn form_review_in_the_terminal_validates_resizes_and_sends_one_typed_reply() {
    let fixture = Fixture {
        review_form: true,
        ..Default::default()
    };
    let (result, requests) = run(&[], fixture, false).await;
    assert!(result.status.success());
    let replies: Vec<_> = requests
        .iter()
        .filter(|(name, _)| matches!(name.as_str(), "session.form.reply" | "session.form.cancel"))
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].0, "session.form.reply");
    assert_eq!(
        replies[0].1,
        json!({"params":{"sessionID":"global","formID":"frm_terminal"},"payload":{"answer":{"label":"a"}}})
    );
}
