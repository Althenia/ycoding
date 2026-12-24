// Exercise the installed-style binary through a PTY with only the runtime peer replaced.
use super::*;
use compio::runtime::fd::PollFd;
use std::{
    fs::File,
    io::{Read, Write},
    net::SocketAddr,
    os::fd::{AsRawFd, FromRawFd},
    ptr,
};

struct Pty {
    master: PollFd<File>,
    screen: vt100::Parser,
    env: IsolatedEnv,
}

struct SpawnedChild(Option<compio::process::Child>);

impl Drop for SpawnedChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
        }
    }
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
        let env = IsolatedEnv::new("pty");
        (
            Self {
                master: PollFd::new(master).unwrap(),
                screen: vt100::Parser::new(24, 80, 0),
                env,
            },
            slave,
        )
    }

    async fn until_matching(
        &mut self,
        description: &str,
        predicate: impl Fn(&vt100::Screen) -> bool,
    ) {
        let result = timeout(Duration::from_secs(4), async {
            while !predicate(self.screen.screen()) {
                let mut bytes = [0; 8192];
                match (&*self.master).read(&mut bytes) {
                    Ok(count) => {
                        assert!(count > 0);
                        self.screen.process(&bytes[..count]);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        self.master.read_ready().await.unwrap();
                    }
                    Err(error) => panic!("could not read terminal: {error}"),
                }
            }
        })
        .await;
        assert!(
            result.is_ok(),
            "missing {description}\n{}",
            self.screen.screen().contents()
        );
    }

    async fn until_drawn(&mut self) {
        let mut bytes = [0; 8192];
        while self.screen.screen().contents().trim().is_empty() {
            match (&*self.master).read(&mut bytes) {
                Ok(count) => {
                    assert!(count > 0, "the terminal closed before drawing");
                    self.screen.process(&bytes[..count]);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    self.master.read_ready().await.unwrap();
                }
                Err(error) => panic!("could not read terminal: {error}"),
            }
        }
    }

    async fn until(&mut self, text: &str) {
        self.until_matching(&format!("{text:?}"), |screen| {
            screen.contents().contains(text)
        })
        .await;
    }

    async fn until_action_selected(&mut self, selected: &str, unselected: &str) {
        self.until_matching(
            &format!("selected action {selected:?} (unselected {unselected:?})"),
            |screen| action_selected(screen, selected, unselected),
        )
        .await;
    }

    fn key(&mut self, bytes: &[u8]) {
        (&*self.master).write_all(bytes).unwrap();
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(
            unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size) },
            0
        );
        self.screen.screen_mut().set_size(rows, cols);
    }
    fn spawn(&self, slave: File, args: &[String]) -> SpawnedChild {
        let mut command = self.env.command();
        command
            .args(args)
            .env("TERM", "xterm-256color")
            .stdin(slave.try_clone().unwrap())
            .unwrap()
            .stdout(slave.try_clone().unwrap())
            .unwrap()
            .stderr(slave)
            .unwrap();
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        SpawnedChild(Some(command.spawn().unwrap()))
    }

    async fn shutdown(self, mut child: SpawnedChild) -> std::process::Output {
        let child = child.0.take().unwrap();
        assert_eq!(
            unsafe { libc::kill(child.id().try_into().unwrap(), libc::SIGTERM) },
            0
        );
        let drain = async {
            let mut bytes = [0; 8192];
            loop {
                match (&*self.master).read(&mut bytes) {
                    Ok(0) => break,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        self.master.read_ready().await.unwrap();
                    }
                    Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                    Err(error) => panic!("could not drain terminal: {error}"),
                    Ok(_) => {}
                }
            }
        };
        let output = child.wait_with_output().fuse();
        let mut output = std::pin::pin!(output);
        select! {
            result = output.as_mut() => result.unwrap(),
            () = drain.fuse() => output.await.unwrap(),
        }
    }
}

fn label_style(
    screen: &vt100::Screen,
    label: &str,
) -> Option<(bool, vt100::Color, vt100::Color, bool)> {
    let (rows, cols) = screen.size();
    let width = label.chars().count();
    for row in 0..rows {
        let mut line = String::with_capacity(cols as usize);
        for col in 0..cols {
            let cell = screen.cell(row, col)?;
            let text = cell.contents();
            line.push_str(if text.is_empty() { " " } else { text });
        }
        let Some(byte_col) = line.find(label) else {
            continue;
        };
        let start = line[..byte_col].chars().count();
        let first = screen.cell(row, start as u16)?;
        let (bold, fg, bg) = (first.bold(), first.fgcolor(), first.bgcolor());
        let uniform = (0..width).all(|offset| {
            screen
                .cell(row, (start + offset) as u16)
                .is_some_and(|cell| {
                    cell.bold() == bold && cell.fgcolor() == fg && cell.bgcolor() == bg
                })
        });
        if uniform {
            return Some((bold, fg, bg, line.contains('▸')));
        }
    }
    None
}

/// The selected action reads as bold coloured text on the same ground as its siblings, with no
/// `▸` marker on the action row: actions are never filled buttons.
fn action_selected(screen: &vt100::Screen, selected: &str, unselected: &str) -> bool {
    let Some((sel_bold, sel_fg, sel_bg, sel_marker)) = label_style(screen, selected) else {
        return false;
    };
    let Some((unsel_bold, unsel_fg, unsel_bg, unsel_marker)) = label_style(screen, unselected)
    else {
        return false;
    };
    !sel_marker
        && !unsel_marker
        && sel_bold
        && !unsel_bold
        && sel_fg != unsel_fg
        && sel_bg == unsel_bg
}

pub(super) async fn interact(
    address: SocketAddr,
    pending_seen: &maitake_sync::WaitQueue,
) -> std::process::Output {
    let (mut pty, slave) = Pty::open();
    let child = pty.spawn(
        slave,
        &[
            format!("--server=http://{address}"),
            format!("--workspace={FORM_WORKSPACE}"),
        ],
    );
    pty.until("Message").await;
    pty.key(b"\x18r");
    pty.until("Choose a label").await;
    pty.key(b"\r");
    pty.until("Cancel request").await;
    pty.key(b"\t\r");
    pty.until("Label is required").await;
    pty.resize(38, 14);
    pty.key(b"a");
    pty.until("   a   ").await;
    pty.key(b"\x1b[Z");
    pty.until_action_selected("Cancel request", "Reply").await;
    pty.resize(140, 40);
    pty.key(b"\t");
    pty.until_action_selected("Reply", "Cancel request").await;
    pty.key(b"\r\x1b[13;1:2u");
    pty.until("Submitting decision").await;
    pending_seen.wake();
    pty.until_matching("settled form on the landing screen", |screen| {
        let text = screen.contents();
        text.contains("What shall we build?")
            && !text.contains("Submitting decision")
            && !text.contains("Choose a label")
    })
    .await;
    assert!(!pty.screen.screen().contents().contains("Choose a label"));
    pty.shutdown(child).await
}

pub(super) async fn saved_session(
    address: SocketAddr,
    snapshot_ready: &maitake_sync::WaitQueue,
    disconnect: &maitake_sync::WaitQueue,
    fail: bool,
) -> std::process::Output {
    let (mut pty, slave) = Pty::open();
    pty.resize(140, 40);
    let child = pty.spawn(
        slave,
        &[
            format!("--server=http://{address}"),
            format!("--session={ROOT}"),
        ],
    );
    pty.until_drawn().await;
    if fail {
        pty.until("session.snapshot failed: The runtime rejected the operation")
            .await;
        let screen = pty.screen.screen().contents();
        assert!(!screen.contains("synthetic private detail"));
        assert!(!screen.contains("Reconnecting"));
        pty.key(b"\x12");
    } else {
        pty.until("Loading session…").await;
        snapshot_ready.wake();
    }
    // From 120 columns a Session opens on the Board, whose prompt card wraps the title; `2`
    // opens Focus, where the composer takes typing and a first-use terminal this wide already docks
    // the Context rail, so `sidebar_toggle` here would close it.
    pty.until("Recover this saved").await;
    pty.key(b"2");
    pty.until("Recover this saved transcript").await;
    pty.until("Approval: Auto").await;
    pty.until("defer off").await;
    if fail {
        pty.until("session.active failed: The runtime rejected the operation")
            .await;
    } else {
        pty.until("Last reported").await;
        pty.until("Synchronizing session…").await;
    }
    assert!(!pty.screen.screen().contents().contains("Reconnecting"));
    pty.key(b"Queued while syncing\rKeep this draft editable");
    pty.until("Queued while syncing").await;
    pty.until("Keep this draft editable").await;
    let screen = pty.screen.screen().contents();
    assert!(!screen.contains("send error"), "{screen}");
    assert!(!screen.contains("Send not confirmed"), "{screen}");
    if fail {
        pty.key(b"\x12");
        pty.until("● ready").await;
        pty.until_matching("two admitted receipts", |screen| {
            screen.contents().matches('✓').count() >= 2
        })
        .await;
        assert!(!pty.screen.screen().contents().contains("Ctrl+R"));
        assert!(!pty.screen.screen().contents().contains("send error"));
    } else {
        disconnect.wake();
        pty.until("Reconnecting…").await;
    }
    let screen = pty.screen.screen().contents();
    for retained in [
        "Recover this saved transcript",
        "Approval: Auto",
        "defer off",
        "Queued while syncing",
        "Keep this draft editable",
    ] {
        assert!(screen.contains(retained), "missing {retained:?}\n{screen}");
    }
    pty.shutdown(child).await
}

pub(super) async fn live_session_form(
    address: SocketAddr,
    snapshot_ready: &maitake_sync::WaitQueue,
    transition: &maitake_sync::WaitQueue,
) -> std::process::Output {
    let (mut pty, slave) = Pty::open();
    let child = pty.spawn(
        slave,
        &[
            format!("--server=http://{address}"),
            format!("--session={ROOT}"),
        ],
    );
    pty.until_drawn().await;
    pty.until("Loading session…").await;
    snapshot_ready.wake();
    pty.until("Recover this saved").await;
    pty.key(b"keep this draft\x1b[D");
    pty.until("keep this draft").await;
    transition.wake();
    pty.until("Input arrived while editing").await;
    pty.key(b"\r\x7f\t\r");
    pty.until("Live label is required").await;
    transition.wake();
    pty.until("keep this draft").await;
    assert!(
        !pty.screen
            .screen()
            .contents()
            .contains("Input arrived while editing")
    );
    pty.key(b"!");
    pty.until("keep this draf!t").await;
    pty.shutdown(child).await
}

#[compio::test]
async fn session_form_docks_on_its_event_while_activity_is_unavailable() {
    let (result, requests) = run(
        &[],
        Fixture {
            saved_session: true,
            live_session_form: true,
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(result.status.success());
    assert!(requests.iter().any(|(name, _)| name == "session.active"));
    assert!(
        requests
            .iter()
            .any(|(name, _)| name == "session.permission.list")
    );
    assert!(!requests.iter().any(|(name, _)| matches!(
        name.as_str(),
        "session.prompt" | "session.resume" | "session.form.reply" | "session.form.cancel"
    )));
}

#[compio::test]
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
    let prompts: Vec<_> = requests
        .iter()
        .filter(|(name, _)| name == "session.prompt")
        .collect();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(prompts[0].1["payload"]["resume"], false);
    assert_eq!(prompts[1].1["payload"]["resume"], true);
    assert_eq!(
        prompts[0].1["payload"]["id"], prompts[1].1["payload"]["id"],
        "admit and wake must share one stable idempotent input ID"
    );
    assert_eq!(prompts[0].1["payload"]["text"], "Queued while syncing");
    for (operation, attempts) in [("session.snapshot", 4), ("session.active", 3)] {
        assert!(
            requests
                .iter()
                .filter(|(name, _)| name == operation)
                .count()
                >= attempts - 1,
            "{operation}: {:?}",
            requests
                .iter()
                .filter(|(name, _)| name == operation)
                .count()
        );
    }
}

#[compio::test]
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
        "session.active",
        "model.list",
    ] {
        assert!(
            requests.iter().any(|(name, _)| name == operation),
            "{operation} was not requested"
        );
    }
    assert!(!requests.iter().any(|(name, _)| name == "session.prompt"));
}

#[compio::test]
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

pub(super) async fn in_place_switch(address: SocketAddr) -> std::process::Output {
    let (mut pty, slave) = Pty::open();
    // Below 120 columns a Session opens in Focus, where Up reaches the parent; the Board keeps
    // the arrows for its own units.
    pty.resize(110, 40);
    let child = pty.spawn(
        slave,
        &[
            format!("--server=http://{address}"),
            format!("--session={CHILD}"),
        ],
    );
    pty.until("Child subagent message").await;
    pty.until("● ready").await;
    assert!(!pty.screen.screen().contents().contains("Reconnecting"));

    pty.key(b"\x1b[A");
    pty.until("Root parent message").await;
    pty.until("● ready").await;
    assert!(!pty.screen.screen().contents().contains("Reconnecting"));

    pty.key(b"\x18l");
    pty.until("Other Session").await;
    pty.key(b"\x1b[B\r");
    pty.until("Other session message").await;
    pty.until("● ready").await;
    assert!(!pty.screen.screen().contents().contains("Reconnecting"));

    pty.key(b"\x18n");
    pty.until("Message YCoding").await;
    assert!(!pty.screen.screen().contents().contains("Reconnecting"));

    pty.shutdown(child).await
}

#[compio::test]
async fn in_place_session_switch_reuses_live_connection_and_skips_same_location_reloads() {
    let (result, requests) = run(
        &[],
        Fixture {
            in_place_switch: true,
            ..Default::default()
        },
        false,
    )
    .await;
    assert!(result.status.success());
    let count = |operation: &str| {
        requests
            .iter()
            .filter(|(name, _)| name == operation)
            .count()
    };
    assert_eq!(count("event.subscribe"), 0, "{requests:?}");
    assert_eq!(
        requests
            .iter()
            .filter(|(name, req)| name == "track.subscribe" && req["track"] == "index")
            .count(),
        1,
        "{requests:?}"
    );
    for session_id in [CHILD, ROOT, "ses_other"] {
        let expected = format!("session/{session_id}/live");
        assert!(
            requests
                .iter()
                .any(|(name, req)| name == "track.subscribe" && req["track"] == expected),
            "missing {expected} track subscription: {requests:?}"
        );
    }
    assert_eq!(count("location.get"), 1, "{requests:?}");
    assert_eq!(count("vcs.branch"), 1, "{requests:?}");
    assert_eq!(count("model.list"), 1, "{requests:?}");
    assert!(count("session.snapshot") >= 3, "{requests:?}");
}

#[compio::test]
async fn form_review_in_the_terminal_validates_resizes_and_sends_one_typed_reply() {
    let fixture = Fixture {
        review_form: true,
        ..Default::default()
    };
    let (result, requests) = run(&[], fixture, false).await;
    assert!(result.status.success());
    assert!(
        requests
            .iter()
            .any(|(name, request)| name == "session.form.list"
                && request["params"]["sessionID"] == "global")
    );
    assert!(!requests.iter().any(|(name, _)| name == "form.request.list"));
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
