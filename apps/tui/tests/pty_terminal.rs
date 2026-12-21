#![cfg(unix)]

use std::{
    fs::File,
    io::{self, Read, Write},
    net::TcpListener,
    os::fd::{AsRawFd, FromRawFd},
    process::{Child, Command, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};

struct Running {
    tui: Child,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.tui.kill();
        let _ = self.tui.wait();
    }
}

fn open_pty(cols: u16, rows: u16) -> (File, File) {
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
    let master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    assert_ne!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
        -1
    );
    assert_ne!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
        -1
    );
    set_winsize(&master, cols, rows);
    (master, slave)
}

fn set_winsize(fd: &File, cols: u16, rows: u16) {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: cols.saturating_mul(10),
        ws_ypixel: rows.saturating_mul(20),
    };
    assert_eq!(
        unsafe { libc::ioctl(fd.as_raw_fd(), libc::TIOCSWINSZ, &size) },
        0,
        "{}",
        io::Error::last_os_error()
    );
}

fn termios_of(fd: &File) -> libc::termios {
    let mut attrs = unsafe { std::mem::zeroed::<libc::termios>() };
    assert_eq!(
        unsafe { libc::tcgetattr(fd.as_raw_fd(), &mut attrs) },
        0,
        "{}",
        io::Error::last_os_error()
    );
    attrs
}

fn drain(master: &mut File, out: &mut Vec<u8>) {
    let mut buf = [0u8; 4096];
    loop {
        match master.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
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

fn hold_listener() -> (String, TcpListener, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let holder = listener.try_clone().unwrap();
    let handle = thread::spawn(move || {
        let mut held = Vec::new();
        let _ = holder.set_nonblocking(true);
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            if let Ok((stream, _)) = holder.accept() {
                held.push(stream);
            }
            thread::sleep(Duration::from_millis(10));
        }
    });
    (format!("http://{}", addr), listener, handle)
}

#[test]
fn non_tty_and_dumb_term_refuse_interactive_launch_without_escape_output() {
    let output = Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
        .arg("--server")
        .arg("http://127.0.0.1:1")
        .env("TERM", "xterm-256color")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("usable terminal"), "{stderr}");

    let (mut master, slave) = open_pty(80, 24);
    let status = Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
        .arg("--server")
        .arg("http://127.0.0.1:1")
        .env("TERM", "dumb")
        .stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave))
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!status.status.success());
    let mut bytes = Vec::new();
    drain(&mut master, &mut bytes);
    let out = String::from_utf8_lossy(&bytes);
    assert!(!out.contains("\x1b[?1049h"), "{out:?}");
}

#[test]
fn pty_lifecycle_enters_raw_alt_screen_handles_probes_resize_and_restores_on_sigterm() {
    let (origin, _listener, _handle) = hold_listener();
    let (mut master, slave) = open_pty(100, 30);
    let initial = termios_of(&slave);
    assert_ne!(initial.c_lflag & libc::ICANON, 0);
    assert_ne!(initial.c_lflag & libc::ECHO, 0);

    let mut running = Running {
        tui: Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
            .arg("--server")
            .arg(&origin)
            .env_clear()
            .env("TERM", "xterm-256color")
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    };

    let mut out = Vec::new();
    until("TUI never entered alt screen and raw mode", || {
        drain(&mut master, &mut out);
        let text = String::from_utf8_lossy(&out);
        let live = termios_of(&slave);
        let raw = (live.c_lflag & libc::ICANON) == 0 && (live.c_lflag & libc::ECHO) == 0;
        (raw && text.contains("\x1b[?1049h") && text.contains("\x1b[>7u")).then_some(())
    });

    master.write_all(b"\x1b[6;20;10t\x1b[?62;c").unwrap();
    set_winsize(&master, 80, 24);
    let pid: libc::pid_t = running.tui.id().try_into().unwrap();
    assert_eq!(unsafe { libc::kill(pid, libc::SIGWINCH) }, 0);
    thread::sleep(Duration::from_millis(80));
    assert!(
        running.tui.try_wait().unwrap().is_none(),
        "TUI exited unexpectedly after resize"
    );

    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let status = until("TUI did not exit after SIGTERM", || {
        drain(&mut master, &mut out);
        running.tui.try_wait().unwrap()
    });
    assert!(status.success(), "TUI exited with {status}");
    drain(&mut master, &mut out);

    let restored = termios_of(&slave);
    assert_ne!(restored.c_lflag & libc::ICANON, 0);
    assert_ne!(restored.c_lflag & libc::ECHO, 0);

    let text = String::from_utf8_lossy(&out);
    assert!(text.contains("\x1b[?1006l"), "{text:?}");
    assert!(text.contains("\x1b[<u"), "{text:?}");
    assert!(text.contains("\x1b[?2004l"), "{text:?}");
    assert!(text.contains("\x1b[?25h"), "{text:?}");
    assert!(text.contains("\x1b[?1049l"), "{text:?}");
    assert!(!text.contains("d=a"), "{text:?}");
    assert!(!text.contains("d=A"), "{text:?}");
}

#[test]
fn pty_under_gnu_screen_skips_kitty_probe_and_restores_cleanly() {
    let (origin, _listener, _handle) = hold_listener();
    let (mut master, slave) = open_pty(90, 26);

    let mut running = Running {
        tui: Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
            .arg("--server")
            .arg(&origin)
            .env_clear()
            .env("TERM", "screen-256color")
            .env("STY", "1234.pts-0.host")
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    };

    let mut out = Vec::new();
    until("TUI under Screen never entered alt screen", || {
        drain(&mut master, &mut out);
        String::from_utf8_lossy(&out)
            .contains("\x1b[?1049h")
            .then_some(())
    });

    let pid: libc::pid_t = running.tui.id().try_into().unwrap();
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let status = until("TUI under Screen did not exit after SIGTERM", || {
        drain(&mut master, &mut out);
        running.tui.try_wait().unwrap()
    });
    assert!(status.success(), "TUI exited with {status}");
    drain(&mut master, &mut out);

    let text = String::from_utf8_lossy(&out);
    assert!(
        !text.contains("\x1b_G"),
        "GNU Screen must not receive raw or DCS-broken Kitty graphics probes: {text:?}"
    );
    assert!(text.contains("\x1b[?1049l"), "{text:?}");
}

#[test]
fn pty_under_tmux_wraps_kitty_probe_in_dcs_and_restores_cleanly() {
    let (origin, _listener, _handle) = hold_listener();
    let (mut master, slave) = open_pty(140, 42);

    let mut running = Running {
        tui: Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
            .arg("--server")
            .arg(&origin)
            .env_clear()
            .env("TERM", "tmux-256color")
            .env("TMUX", "/tmp/tmux-1000/default,1234,0")
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    };

    let mut out = Vec::new();
    until("TUI under tmux never entered alt screen", || {
        drain(&mut master, &mut out);
        String::from_utf8_lossy(&out)
            .contains("\x1b[?1049h")
            .then_some(())
    });

    let pid: libc::pid_t = running.tui.id().try_into().unwrap();
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let status = until("TUI under tmux did not exit after SIGTERM", || {
        drain(&mut master, &mut out);
        running.tui.try_wait().unwrap()
    });
    assert!(status.success(), "TUI exited with {status}");
    drain(&mut master, &mut out);

    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("\x1bPtmux;\x1b\x1b_G"),
        "tmux must wrap Kitty probes in DCS passthrough: {text:?}"
    );
    assert!(text.contains("\x1b[?1049l"), "{text:?}");
    assert!(!text.contains("d=a") && !text.contains("d=A"), "{text:?}");
}
