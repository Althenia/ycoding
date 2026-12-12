#![cfg(unix)]

use std::{
    fs::{self, File},
    io::{self, Read},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::PermissionsExt,
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};

struct Bundle(PathBuf);

impl Drop for Bundle {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Running {
    tui: Child,
    release: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = fs::write(&self.release, "exit\n");
        let _ = self.tui.kill();
        let _ = self.tui.wait();
    }
}

fn until<T>(expectation: &str, mut observe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(observed) = observe() {
            return observed;
        }
        assert!(Instant::now() < deadline, "{expectation}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn sigterm_during_private_readiness_closes_stdin_and_reaps_before_exit() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("private-startup-{}", std::process::id()));
    fs::create_dir_all(root.parent().unwrap()).unwrap();
    fs::create_dir(&root).unwrap();
    let bundle = Bundle(root);
    let tui = bundle.0.join("ycoding-tui");
    fs::copy(env!("CARGO_BIN_EXE_ycoding-tui"), &tui).unwrap();
    let runtime = bundle.0.join("ycoding-runtime");
    fs::write(
        &runtime,
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$FIXTURE_DIR/invocations"
[ "$1" = serve ] && [ "$2" = --stdio ] || exit 90
printf '%s\n' "$$" > "$FIXTURE_DIR/pending"
if IFS= read -r input; then exit 91; fi
printf 'eof\n' > "$FIXTURE_DIR/eof"
printf '{"url":"http://127.0.0.1:1"}\n' || exit 92
printf 'written\n' > "$FIXTURE_DIR/late-readiness"
while [ -d "$FIXTURE_DIR" ] && [ ! -f "$FIXTURE_DIR/release" ]; do sleep 0.01; done
printf 'cleaned\n' > "$FIXTURE_DIR/cleaned"
"#,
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
    let mut running = Running {
        tui: Command::new(tui)
            .arg("--standalone")
            .env_clear()
            .env("TERM", "xterm")
            .env("PATH", "/usr/bin:/bin")
            .env("FIXTURE_DIR", &bundle.0)
            .current_dir(&bundle.0)
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave))
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
        release: bundle.0.join("release"),
    };
    let runtime_pid = until("synthetic runtime did not start", || {
        let pending = fs::read_to_string(bundle.0.join("pending")).ok()?;
        pending.strip_suffix('\n')?.parse::<libc::pid_t>().ok()
    });
    assert!(runtime_pid > 1);
    assert_eq!(
        unsafe { libc::kill(running.tui.id().try_into().unwrap(), libc::SIGTERM) },
        0
    );
    until(
        "private runtime never observed stdin EOF after SIGTERM",
        || {
            (fs::read_to_string(bundle.0.join("eof")).as_deref().ok() == Some("eof\n"))
                .then_some(())
        },
    );
    until(
        "private runtime could not write readiness after stdin EOF",
        || {
            (fs::read_to_string(bundle.0.join("late-readiness"))
                .as_deref()
                .ok()
                == Some("written\n"))
            .then_some(())
        },
    );
    assert!(
        running.tui.try_wait().unwrap().is_none(),
        "TUI exited before the child could finish cleanup"
    );
    fs::write(&running.release, "exit\n").unwrap();
    let status = until("TUI did not exit after the private child finished", || {
        running.tui.try_wait().unwrap()
    });
    assert!(status.success(), "TUI exited with {status}");
    assert_eq!(
        fs::read_to_string(bundle.0.join("cleaned")).unwrap(),
        "cleaned\n"
    );
    assert_eq!(
        unsafe { libc::kill(runtime_pid, 0) },
        -1,
        "private child was still present after TUI exit"
    );
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    let calls = fs::read_to_string(bundle.0.join("invocations")).unwrap();
    assert_eq!(
        calls.lines().count(),
        1,
        "unexpected bundled runtime invocations: {calls}"
    );
    let mut output = [0; 1];
    match master.read(&mut output) {
        Ok(0) => {}
        Err(error)
            if error.kind() == io::ErrorKind::WouldBlock
                || error.raw_os_error() == Some(libc::EIO) => {}
        result => panic!("TUI opened the session terminal after cancellation: {result:?}"),
    }
}

#[test]
fn deliberate_ctrl_c_exits_the_binary_only_after_second_kitty_press() {
    use std::io::Write as _;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut size = libc::winsize {
        ws_row: 30,
        ws_col: 120,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let (mut master_fd, mut slave_fd) = (-1, -1);
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                ptr::null_mut(),
                ptr::null_mut(),
                &raw mut size,
            )
        },
        0,
        "{}",
        io::Error::last_os_error()
    );
    let mut master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    let termios = || {
        let mut terminal = std::mem::MaybeUninit::uninit();
        assert_eq!(
            unsafe { libc::tcgetattr(slave.as_raw_fd(), terminal.as_mut_ptr()) },
            0
        );
        unsafe { terminal.assume_init() }
    };
    let initial = termios();
    assert_ne!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
        -1
    );
    assert_ne!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
        -1
    );
    assert_ne!(
        unsafe { libc::fcntl(slave.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
        -1
    );

    struct RunningTui(Child);
    impl Drop for RunningTui {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut running = RunningTui(
        Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
            .args(["--server", &origin])
            .env_clear()
            .env("TERM", "xterm")
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut screen = vt100::Parser::new(size.ws_row, size.ws_col, 0);
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    let mut collect = |master: &mut File, sequence: &[u8], screen_text: Option<&str>| {
        loop {
            match master.read(&mut buffer) {
                Ok(0) => break,
                Ok(length) => {
                    let bytes = &buffer[..length];
                    screen.process(bytes);
                    output.extend_from_slice(bytes);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("reading TUI terminal output: {error}"),
            }
        }
        let sequence_seen = sequence.is_empty()
            || output
                .windows(sequence.len())
                .any(|bytes| bytes == sequence);
        (sequence_seen && screen_text.is_none_or(|text| screen.screen().contents().contains(text)))
            .then_some(())
    };
    until("TUI did not request Kitty event types", || {
        collect(&mut master, b"\x1b[>7u\x1b[?u", None)
    });
    let raw = termios();
    assert_eq!(raw.c_lflag & libc::ICANON, 0);

    master.write_all(b"\x03\x03").unwrap();
    until("legacy repeats did not leave an explicit-exit hint", || {
        collect(&mut master, b"", Some("Use /exit to quit in this terminal")).or_else(|| {
            // The reconnect overlay offers Ctrl+D once the connection wait ages.
            collect(&mut master, b"", Some("Press Ctrl+D to exit this terminal"))
        })
    });
    assert!(running.0.try_wait().unwrap().is_none());

    master
        .write_all(b"\x1b[?7u\x1b[99;5u\x1b[99;5:2u\x1b[99;5:2u")
        .unwrap();
    until(
        "first deliberate press did not leave the double-press hint",
        || collect(&mut master, b"", Some("Press Ctrl+C again to exit")),
    );
    assert!(running.0.try_wait().unwrap().is_none());

    master.write_all(b"\x1b[99;5:3u\x1b[99;5u").unwrap();
    let status = until("second deliberate press did not exit the TUI", || {
        running.0.try_wait().unwrap()
    });
    assert!(status.success(), "TUI exited with {status}");
    until(
        "TUI did not restore the terminal buffer and keyboard modes",
        || {
            collect(&mut master, b"\x1b[>4;0m\x1b[<u", None)?;
            collect(&mut master, b"\x1b[?1049l", None)
        },
    );
    let restored = termios();
    assert_eq!(restored.c_lflag, initial.c_lflag);
    assert_eq!(restored.c_iflag, initial.c_iflag);
    assert_eq!(restored.c_oflag, initial.c_oflag);
}

#[test]
fn sigterm_restores_the_terminal_modes_screen_and_cooked_input() {
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut size = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let (mut master_fd, mut slave_fd) = (-1, -1);
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                ptr::null_mut(),
                ptr::null_mut(),
                &raw mut size,
            )
        },
        0,
        "{}",
        io::Error::last_os_error()
    );
    let mut master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    let termios = || {
        let mut terminal = std::mem::MaybeUninit::uninit();
        assert_eq!(
            unsafe { libc::tcgetattr(slave.as_raw_fd(), terminal.as_mut_ptr()) },
            0
        );
        unsafe { terminal.assume_init() }
    };
    let initial = termios();
    for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
        assert_ne!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            -1
        );
    }
    assert_ne!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
        -1
    );
    struct RunningTui(Child);
    impl Drop for RunningTui {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut running = RunningTui(
        Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
            .args(["--server", &origin])
            .env_clear()
            .env("TERM", "xterm-ghostty")
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    let mut collect = |master: &mut File, sequence: &[u8]| {
        loop {
            match master.read(&mut buffer) {
                Ok(0) => break,
                Ok(length) => output.extend_from_slice(&buffer[..length]),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                Err(error) => panic!("reading TUI terminal output: {error}"),
            }
        }
        output
            .windows(sequence.len())
            .position(|bytes| bytes == sequence)
    };
    let entered = until(
        "TUI did not enter the alternate screen with paste events",
        || {
            collect(&mut master, b"\x1b[?1049h")?;
            collect(&mut master, b"\x1b[?5522h")
        },
    );
    assert_eq!(termios().c_lflag & libc::ICANON, 0);
    assert_eq!(
        unsafe { libc::kill(running.0.id().try_into().unwrap(), libc::SIGTERM) },
        0
    );
    let status = until("TUI did not exit after SIGTERM", || {
        collect(&mut master, b"\x1b");
        running.0.try_wait().unwrap()
    });
    assert!(status.success(), "TUI exited with {status}");
    let left = until("TUI did not leave the alternate screen", || {
        collect(&mut master, b"\x1b[?25h\x1b[?1049l")
    });
    assert!(left > entered);
    for restored in [
        &b"\x1b[?5522l"[..],
        b"\x1b[>4;0m\x1b[<u",
        b"\x1b[?2031l\x1b[?1004l\x1b[?2004l",
        b"\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l",
    ] {
        let at = collect(&mut master, restored)
            .unwrap_or_else(|| panic!("missing restore {:?}", String::from_utf8_lossy(restored)));
        assert!(at > entered && at < left);
    }
    let restored = termios();
    assert_eq!(restored.c_lflag, initial.c_lflag);
    assert_eq!(restored.c_iflag, initial.c_iflag);
    assert_eq!(restored.c_oflag, initial.c_oflag);
}
