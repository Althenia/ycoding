#![cfg(unix)]

mod cue_profile;

use ring::{
    digest::{Context, SHA256},
    rand::{SecureRandom, SystemRandom},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            fs::{DirBuilderExt, PermissionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    ptr,
    time::{Duration, Instant},
};

fn cli() -> &'static Path {
    static PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        if std::env::var_os("YCODING_TERMINAL_CAPTURE").as_deref()
            == Some(std::ffi::OsStr::new("resources"))
        {
            assert!(std::env::var_os("YCODING_TUI_CAPTURE").is_some());
            return std::env::current_exe()
                .unwrap()
                .with_file_name("ycoding-tui");
        }
        PathBuf::from(env!("CARGO_BIN_EXE_ycoding-tui"))
    })
}

const TITLE: &str = "Pine crossing";
const DRAFT: &str = "ภาษาไทย /: ? e\u{301}界";
const SYNC_END: &[u8] = b"\x1b[?2026l";

struct Private {
    home: PathBuf,
    password: String,
    output: PathBuf,
}

impl Private {
    fn new() -> Self {
        let mut bytes = [0; 36];
        SystemRandom::new().fill(&mut bytes).unwrap();
        let base = if std::env::var_os("YCODING_TERMINAL_CAPTURE").as_deref()
            == Some(std::ffi::OsStr::new("resources"))
        {
            std::env::temp_dir()
        } else {
            PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        };
        fs::create_dir_all(&base).unwrap();
        let home = base.canonicalize().unwrap().join(format!(
            "workbench-{}-{:08x}",
            std::process::id(),
            u32::from_ne_bytes(bytes[..4].try_into().unwrap())
        ));
        fs::DirBuilder::new().mode(0o700).create(&home).unwrap();
        let private = Self {
            output: home.join("output"),
            home,
            password: hex(&bytes[4..]),
        };
        for name in [
            "project", "config", "state", "data", "cache", "tmp", "output",
        ] {
            fs::create_dir(private.home.join(name)).unwrap();
        }
        private
    }

    fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut command = Command::new(program.as_ref());
        command
            .current_dir(self.home.join("project"))
            .env_clear()
            .env("HOME", &self.home)
            .env("CFFIXED_USER_HOME", &self.home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("SHELL", "/bin/sh")
            .env("LANG", "en_US.UTF-8")
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TMPDIR", self.home.join("tmp"))
            .env("XDG_CONFIG_HOME", self.home.join("config"))
            .env("XDG_STATE_HOME", self.home.join("state"))
            .env("XDG_DATA_HOME", self.home.join("data"))
            .env("XDG_CACHE_HOME", self.home.join("cache"))
            .env("YCODING_DISABLE_AUTOUPDATE", "true")
            .env("YCODING_DISABLE_UPDATE_CHECK", "true")
            .env("YCODING_DISABLE_MODELS_FETCH", "true")
            .env("YCODING_CONFIG_PROJECT_DISABLE", "true")
            .env("YCODING_PASSWORD", &self.password);
        command
    }

    fn runtime(&self) -> (Running, String) {
        self.serve(0)
    }

    fn serve(&self, requested: u16) -> (Running, String) {
        let runtime = cli().with_file_name("ycoding-runtime");
        assert!(
            runtime.is_file(),
            "build the sibling with cargo build --locked -p ycoding-runtime"
        );
        let paths = self.command(&runtime).arg("--paths").output().unwrap();
        assert!(paths.status.success());
        let paths: Value = serde_json::from_slice(&paths.stdout).unwrap();
        for key in ["config", "data", "cache", "state"] {
            assert!(
                Path::new(paths[key].as_str().unwrap()).starts_with(&self.home),
                "{key} is not isolated"
            );
        }
        let mut server = Running(
            self.command(&runtime)
                .args([
                    "serve",
                    "--stdio",
                    "--port",
                    &requested.to_string(),
                    "--hostname",
                    "127.0.0.1",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stdout = server.0.stdout.as_mut().unwrap();
        assert!(
            readable(
                stdout,
                Instant::now() + Duration::from_secs(60),
                "runtime startup",
            ),
            "runtime startup timed out"
        );
        let mut ready = String::new();
        assert!(
            BufReader::new(stdout).read_line(&mut ready).unwrap() > 0,
            "private runtime quit before announcing readiness"
        );
        let value: Value = serde_json::from_str(&ready).unwrap();
        let origin = value["url"].as_str().unwrap().trim_end_matches('/');
        let port = origin
            .strip_prefix("http://127.0.0.1:")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        assert_ne!(port, 0);
        (server, origin.into())
    }

    fn api(&self, origin: &str, op: &str, args: &[&str]) -> Value {
        let result = self
            .command(cli())
            .args(["api", op, "--server", origin])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{op} failed with {}",
            result.status
        );
        if result.stdout.is_empty() {
            assert!(matches!(
                op,
                "session.shell"
                    | "session.archive"
                    | "session.unarchive"
                    | "session.remove"
                    | "session.rename"
            ));
            return Value::Null;
        }
        serde_json::from_slice(&result.stdout).unwrap()
    }

    fn create(&self, origin: &str, title: &str) -> String {
        let created = self.api(
            origin,
            "session.create",
            &["--data", &json!({"title":title}).to_string()],
        );
        let id = created["data"]["id"].as_str().unwrap();
        assert!(id.starts_with("ses_"));
        assert_eq!(created["data"]["title"], title);
        assert_eq!(
            created["data"]["location"]["directory"],
            self.home.join("project").to_str().unwrap()
        );
        id.to_owned()
    }

    fn session(&self, origin: &str, id: &str, title: &str) -> Terminal {
        let mut command = self.command(cli());
        command
            .args(["--server", origin, "--session", id])
            .env("TMPDIR", &self.output);
        let mut terminal = Terminal::start(command);
        terminal.until("", "open the selected Session", |s| {
            s.rows(37, 127).nth(1).unwrap().contains(title)
                && s.contents().contains("F2  All screens")
                && s.rows(37, 127).nth(45).unwrap().contains("F1 Keys")
                && s.contents().contains("Message YCoding…")
                && !s.contents().contains("● ready")
        });
        terminal
    }

    fn outputs(&self) -> BTreeMap<String, String> {
        fs::read_dir(&self.output)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let path = entry.path();
                let stat = fs::symlink_metadata(&path).unwrap();
                assert!(stat.is_file());
                assert_eq!(stat.permissions().mode() & 0o777, 0o600);
                let name = entry.file_name().into_string().unwrap();
                assert!(!name.ends_with(".part"), "unfinished export");
                let contents = fs::read_to_string(path).expect("inert UTF-8");
                assert!(
                    !contents
                        .chars()
                        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
                );
                assert!(
                    !contents.contains(&self.password),
                    "private runtime credential in export"
                );
                (name, contents)
            })
            .collect()
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.home).unwrap();
    }
}

struct Running(Child);

impl Running {
    fn stop(mut self) {
        drop(self.0.stdin.take());
        let status = self.0.wait().unwrap();
        assert!(status.success(), "runtime exited with {status}");
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn readable(fd: &impl AsRawFd, until: Instant, stage: &str) -> bool {
    let mut fds = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let remaining = until.saturating_duration_since(Instant::now()).as_millis() as i32;
        if remaining == 0 {
            return false;
        }
        let result = unsafe { libc::poll(&mut fds, 1, remaining) };
        if result == -1 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if result == 0 {
            return false;
        }
        assert!(
            result > 0 && fds.revents & libc::POLLIN != 0,
            "no input while waiting for {stage}"
        );
        return true;
    }
}

fn terminal_modes(slave: &File) -> libc::termios {
    let mut modes = std::mem::MaybeUninit::uninit();
    assert_eq!(
        unsafe { libc::tcgetattr(slave.as_raw_fd(), modes.as_mut_ptr()) },
        0
    );
    unsafe { modes.assume_init() }
}

struct Terminal {
    process: Running,
    tty: File,
    slave: File,
    initial: libc::termios,
    parser: vt100::Parser,
    output: Vec<u8>,
    parsed: usize,
    clock: Instant,
    frames: usize,
    changes: usize,
    events: Vec<Value>,
}

impl Terminal {
    fn start(command: Command) -> Self {
        Self::at_size(command, 168, 48)
    }

    fn at_size(mut command: Command, cols: u16, rows: u16) -> Self {
        let (mut master, mut slave) = (-1, -1);
        let mut size = libc::winsize {
            ws_col: cols,
            ws_row: rows,
            ws_xpixel: cols * 10,
            ws_ypixel: rows * 21,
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
        let (tty, slave) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
        for fd in [&tty, &slave] {
            assert_eq!(
                unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) },
                0
            );
        }
        let initial = terminal_modes(&slave);
        command
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(Stdio::inherit());
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                #[cfg(not(target_os = "macos"))]
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let process = Running(command.spawn().unwrap());
        Self {
            process,
            tty,
            slave,
            initial,
            parser: vt100::Parser::new(rows, cols, 0),
            output: Vec::new(),
            parsed: 0,
            clock: Instant::now(),
            frames: 0,
            changes: 0,
            events: Vec::new(),
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        let size = libc::winsize {
            ws_col: cols,
            ws_row: rows,
            ws_xpixel: cols * 10,
            ws_ypixel: rows * 21,
        };
        self.events.push(json!({
            "resize":[cols,rows],"offset":self.parsed,"atUs":self.clock.elapsed().as_micros(),
        }));
        self.parser.screen_mut().set_size(rows, cols);
        assert_eq!(
            unsafe { libc::ioctl(self.tty.as_raw_fd(), libc::TIOCSWINSZ, &size) },
            0
        );
        #[cfg(target_os = "macos")]
        self.signal(libc::SIGWINCH);
    }

    fn frame(&mut self, deadline: Instant, stage: &str) -> bool {
        let mut block = [0; 16384];
        let mut start = self.parsed;
        loop {
            if let Some(i) = self.output[start..]
                .windows(SYNC_END.len())
                .position(|w| w == SYNC_END)
            {
                let next = start + i + SYNC_END.len();
                let previous = self.parser.screen().clone();
                self.parser.process(&self.output[self.parsed..next]);
                self.parsed = next;
                self.frames += 1;
                let screen = self.parser.screen();
                let (rows, cols) = screen.size();
                let changed = previous.hide_cursor() != screen.hide_cursor()
                    || (!screen.hide_cursor()
                        && previous.cursor_position() != screen.cursor_position())
                    || (0..rows)
                        .any(|y| (0..cols).any(|x| previous.cell(y, x) != screen.cell(y, x)));
                self.changes += usize::from(changed);
                self.events.push(json!({
                    "frame":self.frames,"changed":changed,
                    "atUs":self.clock.elapsed().as_micros(),"offset":next,
                }));
                return true;
            }
            if !readable(&self.tty, deadline, stage) {
                return false;
            }
            let n = self.tty.read(&mut block).unwrap();
            assert!(n > 0, "PTY closed during {stage}");
            assert!(
                self.output.len() + n <= 32 * 1024 * 1024,
                "excess terminal output during {stage}"
            );
            start = self
                .output
                .len()
                .saturating_sub(SYNC_END.len() - 1)
                .max(self.parsed);
            self.output.extend_from_slice(&block[..n]);
        }
    }

    fn until(&mut self, keys: &str, stage: &str, condition: impl Fn(&vt100::Screen) -> bool) {
        let now = Instant::now();
        if !keys.is_empty() {
            self.events.push(
                json!({"keys":keys,"offset":self.parsed,"atUs":self.clock.elapsed().as_micros()}),
            );
            self.tty.write_all(keys.as_bytes()).unwrap();
        }
        let deadline = now + Duration::from_secs(20);
        loop {
            assert!(
                self.frame(deadline, stage),
                "timed out waiting for {stage}: {} frames, {} bytes, viewport {:?}, caret {:?}",
                self.frames,
                self.parsed,
                self.parser.screen().size(),
                self.parser.screen().cursor_position()
            );
            if condition(self.parser.screen()) {
                break;
            }
        }
    }

    fn show(&mut self, keys: &str, expected: &str) {
        self.until(keys, expected, |s| s.contents().contains(expected));
    }

    fn edit_draft(&mut self) {
        self.until("i", "composer owns input", |screen| {
            !screen.hide_cursor()
                && screen.cursor_position() == (40, 43)
                && screen.rows(37, 88).nth(40).unwrap().starts_with("▌  ❯")
        });
    }

    fn park_draft(&mut self, draft: &str) {
        self.until("\x1b", "draft parked without submission", |screen| {
            screen.hide_cursor()
                && screen.contents().matches(draft).count() == 1
                && screen.contents().contains("+ Attach")
                && !screen.contents().contains("ALL SCREENS")
        });
    }

    fn open(&mut self, title: &str) {
        self.show("\x1bOQ", "ALL SCREENS");
        self.until(title, "select an exact finder match", |s| {
            let first = s.rows(41, 85).nth(14).unwrap();
            first.starts_with(&format!("▌ {title}  "))
                && s.contents().contains(&format!("/  {title}"))
        });
        self.until("\r", title, |s| {
            s.rows(37, 127)
                .nth(1)
                .unwrap()
                .contains(&format!("/ {title}  "))
                && !s.contents().contains("ALL SCREENS")
        });
    }

    fn finder_edges(&mut self, title: &str, size: (u16, u16)) {
        let (width, height) = size;
        assert_eq!(self.parser.screen().size(), (height, width));
        let (first, last, caption) = if width == 168 {
            (149, 163, "F2  All screens")
        } else {
            (70, 77, "F2  Menu")
        };
        assert_eq!(
            self.parser
                .screen()
                .rows(first, last - first + 1)
                .nth(1)
                .unwrap(),
            caption
        );
        for col in [first, last] {
            let x = col + 1;
            self.until(
                &format!("\x1b[<0;{x};2M\x1b[<0;{x};2m"),
                "Finder edge opens the menu",
                |s| s.contents().contains("ALL SCREENS") && s.contents().contains("157 / 157"),
            );
            self.until("\x1b", "Finder restores destination", |s| header(s, title));
        }
    }

    fn prepare_save(&mut self, format: &str) {
        if format == "Private preview" {
            self.open("Share session");
            let rows = self.parser.screen().rows(37, 127).collect::<Vec<_>>();
            assert!(
                rows.iter()
                    .any(|row| row.contains("Visibility") && row.contains("Private (local)"))
            );
            assert!(
                rows.iter()
                    .any(|row| row.contains("Include artifacts") && row.contains("Off"))
            );
            assert!(rows.iter().any(|row| row.contains("Create preview")));
            self.until("\x1b[B\x1b[B\r", format, |screen| {
                screen.contents().contains("Private preview")
                    && screen
                        .rows(37, 64)
                        .nth(8)
                        .unwrap()
                        .starts_with("▌ Save locally  ")
            });
        } else {
            self.open("Export transcript");
            let rows = self.parser.screen().rows(37, 127).collect::<Vec<_>>();
            let choices = [
                "Markdown",
                "Plain text",
                "Structured data",
                "Single attachment",
            ];
            let positions = choices.map(|label| {
                rows.iter()
                    .position(|r| r.contains(label))
                    .unwrap_or_else(|| panic!("missing choice: {label}"))
            });
            assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
            let n = choices.iter().position(|choice| *choice == format).unwrap();
            self.show(&format!("{}\r", "\x1b[B".repeat(n)), "Save locally");
        }
        let content = self.parser.screen().contents();
        assert!(!content.contains("not-for-preview.txt"));
        assert!(!content.contains("uncommitted paragraph"));
        assert!(!content.contains("private attachment bytes"));
        assert!(!content.contains("ycoding-upload://"));
        assert!(!content.contains("_Thinking:_"));
        assert!(!content.contains("https://") && !content.contains("http://"));
    }

    fn save(
        &mut self,
        private: &Private,
        prior: &BTreeMap<String, String>,
        prefix: &str,
        extension: &str,
    ) -> (String, String) {
        assert_eq!(
            &private.outputs(),
            prior,
            "file written before explicit consent"
        );
        self.until("\r", "saved locally", |s| {
            let content = s.contents();
            (content.contains(prefix) || content.contains("Saved"))
                && private.outputs().len() > prior.len()
        });
        let files = private.outputs();
        assert_eq!(files.len(), prior.len() + 1, "one file per Save");
        for (name, body) in prior {
            assert_eq!(files.get(name), Some(body), "earlier file changed");
        }
        let (name, text) = files
            .into_iter()
            .find(|(name, _)| !prior.contains_key(name))
            .unwrap();
        let uuid = name
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(extension))
            .unwrap_or_else(|| panic!("unexpected filename: {name}"));
        assert_eq!(uuid.len(), 36);
        assert!(
            uuid.bytes()
                .enumerate()
                .all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) {
                    c == b'-'
                } else {
                    c.is_ascii_hexdigit()
                })
        );
        assert!(text.contains(TITLE), "{name} lacks the current title");
        for forbidden in [
            "not-for-preview.txt",
            "private attachment bytes",
            "uncommitted paragraph",
            "ycoding-upload://",
            "_Thinking:_",
            "\"reasoning\"",
            "\"compactionCheckpoint\"",
            "Lakeside bypass",
        ] {
            assert!(!text.contains(forbidden), "{name}: unexpected {forbidden}");
        }
        (name, text)
    }

    fn terminate(mut self) {
        self.signal(libc::SIGTERM);
        self.restore();
    }

    fn signal(&self, signal: libc::c_int) {
        assert_eq!(
            unsafe { libc::kill(self.process.0.id().try_into().unwrap(), signal) },
            0
        );
    }

    fn restore(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut buf = [0; 8192];
        loop {
            let done = self.process.0.try_wait().unwrap();
            let now = Instant::now();
            assert!(
                now < deadline,
                "terminal did not exit after restoring its modes"
            );
            let until =
                deadline.min(now + Duration::from_millis(if done.is_some() { 2 } else { 50 }));
            if readable(&self.tty, until, "terminal shutdown") {
                let n = self.tty.read(&mut buf).unwrap();
                if n > 0 {
                    self.output.extend_from_slice(&buf[..n]);
                    continue;
                }
            }
            if let Some(status) = done {
                assert!(status.success(), "terminal exited with {status}");
                break;
            }
        }
        for marker in [
            "\x1b[?1006l",
            "\x1b[?2004l",
            "\x1b[<u",
            "\x1b[?7h",
            "\x1b[?1049l",
        ] {
            assert_eq!(
                self.output
                    .windows(marker.len())
                    .filter(|seq| *seq == marker.as_bytes())
                    .count(),
                1,
                "terminal mode {marker:?}"
            );
        }
        assert!(
            self.output
                .windows(b"\x1b[?25h\x1b[?1049l".len())
                .any(|w| w == b"\x1b[?25h\x1b[?1049l"),
            "cursor still hidden on exit"
        );
        assert!(
            !self
                .output
                .windows(b"\x1b]52;".len())
                .any(|w| w == b"\x1b]52;"),
            "a clipboard action was sent without an explicit copy"
        );
        let restored = terminal_modes(&self.slave);
        assert_eq!(restored.c_lflag, self.initial.c_lflag);
        assert_eq!(restored.c_iflag, self.initial.c_iflag);
        assert_eq!(restored.c_oflag, self.initial.c_oflag);
        assert_eq!(restored.c_cflag, self.initial.c_cflag);
        assert_eq!(restored.c_cc, self.initial.c_cc);
    }
}

#[test]
fn empty_home_finder_dismissal_matches_clean_pty_after_resize() {
    let private = Private::new();
    let (server, origin) = private.runtime();
    let file = private.home.join("config/ycoding/cli.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let start = |cols, rows| {
        let mut command = private.command(cli());
        command.args(["--server", &origin]);
        let mut terminal = Terminal::at_size(command, cols, rows);
        terminal.until("", "empty Home", |s| {
            let text = s.contents();
            header(s, "New session")
                && !text.contains("Loading recent Sessions")
                && !text.contains("Default agent")
                && !text.contains("Approval: ?")
        });
        terminal
    };
    let mut colors = Vec::new();
    for mode in ["dark", "light"] {
        fs::write(
            &file,
            json!({"theme":{"mode":mode,"name":"ycoding"},"animations":false}).to_string(),
        )
        .unwrap();
        let mut terminal = start(168, 48);
        colors.push(terminal.parser.screen().cell(0, 37).unwrap().bgcolor());
        for (cols, rows) in [(80, 24), (110, 50), (120, 42), (160, 48), (209, 58)] {
            terminal.show("\x1bOQ", "ALL SCREENS");
            terminal.resize(cols, rows);
            terminal.until("", "resized finder", |s| {
                s.size() == (rows, cols) && s.contents().contains("157 / 157")
            });
            terminal.until("\x1b", "back to Home", |s| header(s, "New session"));
            let clean = start(cols, rows);
            let actual = terminal.parser.screen();
            let expected = clean.parser.screen();
            let differences: Vec<_> = (0..rows)
                .flat_map(|y| (0..cols).map(move |x| (y, x)))
                .filter(|&(y, x)| actual.cell(y, x) != expected.cell(y, x))
                .collect();
            assert!(
                differences.is_empty(),
                "{mode} {cols}x{rows}: {} changed cells, first {:?}",
                differences.len(),
                differences.first()
            );
            assert_eq!(actual.hide_cursor(), expected.hide_cursor());
            clean.terminate();
        }
        terminal.terminate();
    }
    assert_ne!(colors[0], colors[1]);
    assert!(
        private.api(&origin, "session.list", &[])["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    server.stop();
}

#[test]
fn empty_session_removal_survives_restart() {
    let private = Private::new();
    let (server, origin) = private.runtime();
    let created = private.api(&origin, "session.create", &[]);
    let id = created["data"]["id"].as_str().unwrap();
    let selector = format!("sessionID={id}");
    let target = ["--param", &selector];
    let fork = private.api(
        &origin,
        "session.fork",
        &["--param", &selector, "--data", "{}"],
    );
    let independent = fork["data"]["id"].as_str().unwrap();
    assert_ne!(id, independent);
    private.api(
        &origin,
        "session.archive",
        &["--param", &selector, "--data", r#"{"removed":true}"#],
    );
    let archived = private.api(&origin, "session.get", &target);
    assert!(archived["data"]["time"]["archived"].is_number());
    assert!(archived["data"]["time"]["removed"].is_number());
    private.api(&origin, "session.unarchive", &target);
    let restored = private.api(&origin, "session.get", &target);
    assert_eq!(restored["data"]["id"], id);
    assert!(restored["data"]["time"].get("archived").is_none());
    assert!(restored["data"]["time"].get("removed").is_none());
    let command = format!("commandID={id}");
    let remove = ["--param", &selector, "--param", &command];
    private.api(&origin, "session.remove", &remove);
    let verify = |origin: &str| {
        let result = private
            .command(cli())
            .args(["api", "session.get", "--server", origin])
            .args(target)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("SessionNotFound"));
        let other = private.api(
            origin,
            "session.get",
            &["--param", &format!("sessionID={independent}")],
        );
        assert_eq!(other["data"]["id"], independent);
    };
    verify(&origin);
    server.stop();
    let (server, origin) = private.runtime();
    verify(&origin);
    private.api(&origin, "session.remove", &remove);
    verify(&origin);
    server.stop();
}

#[test]
fn cold_home_loads_recent_sessions_without_opening_the_library() {
    let private = Private::new();
    let (server, origin) = private.runtime();
    let id = private.create(&origin, TITLE);
    let selector = format!("sessionID={id}");
    let read = |op| private.api(&origin, op, &["--param", &selector]);
    let before = read("session.snapshot");
    let recent = |s: &vt100::Screen| {
        header(s, "New session")
            && !s.contents().contains("Loading recent Sessions")
            && s.rows(0, s.size().1)
                .any(|row| row.contains(TITLE) && row.contains('›'))
    };
    let mut command = private.command(cli());
    command.args(["--server", &origin]);
    let mut terminal = Terminal::start(command);
    terminal.until("", "cold Home shows the existing recent Session", recent);
    assert!(terminal.parser.screen().hide_cursor());
    terminal.until("i", "Home editor takes focus", |s| {
        recent(s) && !s.hide_cursor()
    });
    terminal.show(&format!("\x1b[200~{DRAFT}\x1b[201~"), DRAFT);
    let caret = terminal.parser.screen().cursor_position();
    for (cols, rows) in [(80, 24), (168, 48)] {
        terminal.resize(cols, rows);
        terminal.until("", "recent Session and draft survive redraw", |s| {
            s.size() == (rows, cols)
                && recent(s)
                && !s.hide_cursor()
                && s.rows(0, cols)
                    .nth(s.cursor_position().0.into())
                    .unwrap()
                    .contains(DRAFT)
        });
    }
    assert_eq!(terminal.parser.screen().cursor_position(), caret);
    terminal.park_draft(DRAFT);
    terminal.until("c", "open the recent Session", |s| {
        header(s, TITLE) && !s.contents().contains(DRAFT)
    });
    terminal.terminate();

    let mut selected = private.session(&origin, &id, TITLE);
    selected.until("n", "Home after an explicit Session launch", recent);
    selected.terminate();
    let after = read("session.snapshot");
    assert_eq!(after["session"]["id"], id);
    assert_eq!(after["messages"], before["messages"]);
    assert_eq!(read("session.pending.list")["data"], json!([]));
    let inventory = private.api(&origin, "session.list", &[]);
    assert_eq!(inventory["data"].as_array().unwrap().len(), 1);
    assert_eq!(inventory["data"][0]["id"], id);
    server.stop();
}

#[test]
fn connected_finder_resize_and_paste_keep_one_session_and_restore_the_terminal() {
    let private = Private::new();
    let (server, origin) = private.runtime();
    let id = private.create(&origin, TITLE);
    let selector = format!("sessionID={id}");
    let snapshot = || private.api(&origin, "session.snapshot", &["--param", &selector]);
    let pending = || private.api(&origin, "session.pending.list", &["--param", &selector]);
    let queued = private.api(
        &origin,
        "session.prompt",
        &[
            "--param",
            &selector,
            "--data",
            &json!({"text":"Hold at the junction","delivery":"queue","resume":false}).to_string(),
        ],
    );
    assert_eq!(queued["data"]["sessionID"], id);
    let before_queue = pending();
    assert_eq!(before_queue["data"].as_array().unwrap().len(), 1);
    assert_eq!(before_queue["data"][0]["id"], queued["data"]["id"]);
    assert_eq!(
        before_queue["data"][0]["data"]["text"],
        "Hold at the junction"
    );
    let before = snapshot();
    assert_eq!(before["session"]["title"], TITLE);
    assert_eq!(before["session"]["id"], id);
    let mut command = private.command(cli());
    command.args(["--server", &origin]);
    let mut terminal = Terminal::start(command);
    terminal.until("", "Home", |s| header(s, "New session"));
    terminal.show("\x10", "ALL SCREENS");
    terminal.until("\x1b[B", "request Board", |s| {
        s.rows(41, 85).nth(15).unwrap().starts_with("▌ Board  ")
    });
    terminal.until("\r", "pending Board destination", |s| {
        s.rows(37, 127)
            .nth(1)
            .unwrap()
            .contains("/ Session library  ")
            && s.contents().contains("Choose a Session")
            && s.contents().contains(TITLE)
    });
    terminal.until("\r", "chosen Board", |s| {
        s.rows(37, 127).nth(1).unwrap().contains("/ Board  ")
            && !s.contents().contains("Choose a Session")
    });
    terminal.until("\x1bOR", "selected Session", |s| {
        s.rows(37, 127).nth(1).unwrap().contains(TITLE) && s.contents().contains("F2  All screens")
    });
    let modes = terminal_modes(&terminal.slave);
    assert_eq!(modes.c_lflag & (libc::ICANON | libc::ECHO), 0);
    assert!(terminal.parser.screen().alternate_screen());
    assert!(terminal.parser.screen().bracketed_paste());
    terminal.show("\x1bOQ", "ALL SCREENS");
    assert_eq!(
        terminal.parser.screen().cell(14, 41).unwrap().contents(),
        "▌"
    );
    assert_eq!(
        terminal.parser.screen().cell(14, 41).unwrap().fgcolor(),
        vt100::Color::Rgb(115, 227, 189)
    );
    terminal.show("meetings", "/  meetings");
    terminal.show("\r", "/ Meetings");
    terminal.until("\x1bOR", "selected Session after Meetings", |s| {
        header(s, TITLE) && s.hide_cursor() && s.contents().contains("Message YCoding…")
    });
    terminal.edit_draft();
    terminal.show(&format!("\x1b[200~{DRAFT}\x1b[201~"), DRAFT);
    terminal.park_draft(DRAFT);
    terminal.resize(80, 24);
    terminal.until("", "80×24 with intact draft", |s| {
        s.rows(70, 8).nth(1).unwrap() == "F2  Menu" && s.contents().contains(DRAFT)
    });
    terminal.show("\x1b[<0;74;2M\x1b[<0;74;2m", "ALL SCREENS");
    terminal.until("\x1b[<65;15;9M", "wheel selects Board", |s| {
        s.rows(4, 72).nth(9).unwrap().starts_with("▌ Board  ")
    });
    terminal.show("\r", "/ Board");
    terminal.show("jk\x1b[15~", "/ Timeline");
    terminal.show("\x1bOR", DRAFT);
    terminal.resize(168, 48);
    terminal.until("", "restored Session and draft", |s| {
        s.rows(37, 127).nth(1).unwrap().contains(TITLE)
            && s.contents().matches(DRAFT).count() == 1
            && !s.contents().contains(&format!("{DRAFT}jk"))
    });
    terminal.show("\x10", "ALL SCREENS");
    terminal.show("delete session permanently?", "Delete session permanently?");
    terminal.until("\r", "deletion confirmation", |s| {
        s.rows(37, 127)
            .nth(1)
            .unwrap()
            .contains("/ Delete session permanently?")
            && s.contents().contains(TITLE)
            && s.contents().contains("Cancel")
    });
    terminal.until("\x1b", "cancel deletion", |s| {
        s.rows(37, 127).nth(1).unwrap().contains(TITLE)
            && s.contents().contains(DRAFT)
            && !s.contents().contains("Delete session permanently?")
    });
    terminal.until("\x03", "clear draft without quitting", |s| {
        !s.contents().contains(DRAFT) && !s.contents().contains("Press Ctrl+C again to quit")
    });
    terminal.show("\x03", "Press Ctrl+C again to quit");
    terminal.tty.write_all(b"\x03").unwrap();
    terminal.restore();
    drop(terminal);
    let after = snapshot();
    assert_eq!(before["session"]["id"], after["session"]["id"]);
    assert_eq!(before["session"]["title"], after["session"]["title"]);
    assert_eq!(before["messages"], after["messages"]);
    assert_eq!(before_queue, pending());
    let inventory = private.api(&origin, "session.list", &[]);
    let sessions = inventory["data"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], id);
    server.stop();
    if let Some(output) = std::env::var_os("YCODING_TUI_CAPTURE") {
        let checklist =
            std::env::var_os("YCODING_TUI_LAYOUT").expect("supply the approved checklist");
        atlas(Path::new(&checklist), Path::new(&output));
    }
}

#[test]
fn chat_transcript_uses_full_width_without_moving_the_composer() {
    let compact = [
        "Please compare the two bridge routes and check which crossing stays",
        "open during the winter so the road crew can bring all the trucks back",
        "before dark.",
    ];
    let prompt = compact.join(" ");
    assert!(prompt.is_ascii());
    assert_eq!(prompt.len(), 150);
    let private = Private::new();
    let (server, origin) = private.runtime();
    let id = private.create(&origin, TITLE);
    let selector = format!("sessionID={id}");
    let read = |op| private.api(&origin, op, &["--param", &selector]);
    let queued = private.api(
        &origin,
        "session.prompt",
        &[
            "--param",
            &selector,
            "--data",
            &json!({"text":prompt,"delivery":"queue","resume":false}).to_string(),
        ],
    );
    assert_eq!(queued["data"]["sessionID"], id);
    let pending = read("session.pending.list");
    assert_eq!(pending["data"].as_array().unwrap().len(), 1);
    assert_eq!(pending["data"][0]["id"], queued["data"]["id"]);
    assert_eq!(pending["data"][0]["data"]["text"], prompt);
    let before = read("session.snapshot");
    let mut terminal = private.session(&origin, &id, TITLE);
    terminal.edit_draft();
    terminal.show(&format!("\x1b[200~{DRAFT}\x1b[201~"), DRAFT);
    terminal.until("\x18b", "hide Activity with the index open", |s| {
        let text = s.contents();
        text.contains("WORKSPACE") && !text.contains("ACTIVITY") && text.contains("✓ Queued")
    });
    for (cols, rows) in [(209, 58), (80, 24), (209, 58)] {
        let (track, editor, caret, menu, finder) = if cols == 209 {
            (43..205, 71..176, (50, 93), 190, "F2  All screens")
        } else {
            (2..78, 2..78, (16, 24), 70, "F2  Menu")
        };
        terminal.resize(cols, rows);
        terminal.until("", "Chat at the requested size", |s| {
            let width = finder.len().try_into().unwrap();
            header(s, TITLE) && s.rows(menu, width).nth(1).unwrap() == finder
        });
        let screen = terminal.parser.screen();
        let text = screen.contents();
        assert_eq!(text.contains("WORKSPACE"), cols == 209);
        assert!(!text.contains("ACTIVITY"));
        assert_eq!(text.matches("✓ Queued").count(), 1);
        assert_eq!(text.matches(DRAFT).count(), 1);
        assert!(!screen.hide_cursor());
        assert_eq!(screen.cursor_position(), caret);
        let span = |y, mark: &str| {
            let cell = |x| screen.cell(y, x).unwrap();
            let start = (track.start..cols)
                .find(|&x| cell(x).contents() == mark)
                .unwrap();
            let end = (start..cols)
                .find(|&x| {
                    !cell(x).is_wide_continuation() && cell(x).bgcolor() != cell(start).bgcolor()
                })
                .unwrap_or(cols);
            start..end
        };
        assert_eq!(span(caret.0, "▌"), editor, "composer at {cols}×{rows}");
        assert_eq!(
            screen.cell(caret.0, editor.end - 4).unwrap().contents(),
            "↵"
        );
        assert_eq!(
            screen
                .rows(editor.start + 6, 16)
                .nth(caret.0.into())
                .unwrap(),
            DRAFT
        );
        let y = screen
            .rows(0, cols)
            .position(|row| row.contains("Please compare"))
            .unwrap();
        assert_eq!(
            span(y.try_into().unwrap(), "▏"),
            track,
            "prompt at {cols}×{rows}"
        );
        let lines = screen
            .rows(track.start + 3, track.end - track.start - 3)
            .skip(y)
            .take_while(|row| !row.trim().is_empty())
            .map(|row| row.trim_end().to_owned())
            .collect::<Vec<_>>();
        if cols == 209 {
            assert_eq!(lines, [prompt.as_str()]);
        } else {
            assert_eq!(lines, compact);
        }
    }
    terminal.park_draft(DRAFT);
    terminal.terminate();
    assert_eq!(read("session.pending.list"), pending);
    let after = read("session.snapshot");
    assert_eq!(after["session"]["id"], id);
    assert_eq!(after["messages"], before["messages"]);
    assert_eq!(
        private.api(&origin, "session.active", &[])["data"],
        json!({})
    );
    let usage = read("session.usage");
    assert_eq!(usage["data"]["physical"], 0);
    assert_eq!(usage["data"]["logical"], 0);
    assert!(private.outputs().is_empty());
    server.stop();
}

#[test]
fn usage_features_match_the_prepared_dashboard_and_keep_the_draft() {
    let private = Private::new();
    let (server, origin) = private.runtime();
    let id = private.create(&origin, TITLE);
    let selector = format!("sessionID={id}");
    let pending = || private.api(&origin, "session.pending.list", &["--param", &selector]);
    let queued = private.api(
        &origin,
        "session.prompt",
        &[
            "--param",
            &selector,
            "--data",
            &json!({"text":"Keep this input queued", "delivery":"queue", "resume":false})
                .to_string(),
        ],
    );
    let before = pending();
    assert_eq!(before["data"][0]["id"], queued["data"]["id"]);
    let mut terminal = private.session(&origin, &id, TITLE);
    terminal.edit_draft();
    terminal.show(&format!("\x1b[200~{DRAFT}\x1b[201~"), DRAFT);
    terminal.park_draft(DRAFT);
    terminal.show("\x18U", "Features");
    terminal.until("\r", "feature evidence for the admitted input", |s| {
        let text = s.contents();
        text.contains("FEATURE COMPARISON")
            && text.contains("Admit prompt once")
            && text.contains("Harness² guidance")
    });
    let dashboard = private.api(&origin, "usage.dashboard", &[]);
    let data = &dashboard["data"];
    assert_eq!(data["status"], "ready");
    let report = &data["features"];
    let revision = report["revision"].as_str().unwrap();
    assert!(!revision.is_empty());
    assert_eq!(data["revision"], revision);
    let rows = report["rows"].as_array().unwrap();
    let admission = rows
        .iter()
        .find(|row| row["id"] == "run.admission")
        .unwrap();
    assert_eq!(
        admission["pending"].as_u64().unwrap(),
        before["data"].as_array().unwrap().len() as u64
    );
    let harness = rows
        .iter()
        .find(|row| row["id"] == "service.harness")
        .unwrap();
    let label = harness["label"].as_str().unwrap();
    terminal.show("d", "name ▲");
    terminal.show("f", "Feature filters");
    terminal.until("feature name", "choose feature name", |s| {
        !s.hide_cursor()
            && s.contents().contains("feature name")
            && s.contents().contains("Feature name")
    });
    terminal.show("\r", "Filter by feature name");
    terminal.until("guidance", "find Harness² guidance", |s| {
        s.contents().contains("guidance") && !s.hide_cursor()
    });
    terminal.until("\r", "filter down to the selected feature", |s| {
        let text = s.contents();
        !text.contains("Filter by feature name")
            && !text.contains("Admit prompt once")
            && text
                .lines()
                .any(|line| line.contains('▌') && line.contains(label))
    });
    terminal.show("\r", "Evidence receipt");
    let pane = terminal.parser.screen().rows(52, 98).collect::<String>();
    let compact = |text: &str| text.split_whitespace().collect::<String>();
    let shown = compact(&pane);
    for expected in [
        label.to_owned(),
        format!("Revision: {revision}"),
        format!(
            "Observations: {}",
            harness["observations"].as_u64().unwrap()
        ),
        format!("Exposed: {}", harness["exposed"].as_u64().unwrap()),
        format!("Overlap: {}", harness["overlap"].as_u64().unwrap()),
        harness["receipt"].as_str().unwrap().to_owned(),
    ] {
        assert!(
            !expected.is_empty() && shown.contains(&compact(&expected)),
            "receipt differs from the published feature"
        );
    }
    for forbidden in [
        private.password.as_str(),
        id.as_str(),
        "Keep this input queued",
        DRAFT,
        "$0.00",
    ] {
        assert!(!pane.contains(forbidden));
    }
    terminal.resize(80, 24);
    terminal.until("", "narrow receipt", |s| {
        s.contents().contains("Evidence receipt") && s.contents().contains(label)
    });
    terminal.show("\x1b[F", "Revision:");
    terminal.until("\x1b", "return to selected feature", |s| {
        let text = s.contents();
        !text.contains("Evidence receipt")
            && text
                .lines()
                .any(|line| line.contains('▌') && line.contains(label))
    });
    terminal.show("\x1b", "BACKEND ANALYTICS");
    terminal.show("\x1b", DRAFT);
    terminal.terminate();
    assert_eq!(pending(), before);
    assert!(
        private.api(&origin, "session.active", &[])["data"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(private.outputs().is_empty());
    server.stop();
}

#[test]
fn private_preview_and_export_require_explicit_save_and_reject_retired_sessions() {
    let private = Private::new();
    let (server, origin) = private.runtime();
    let other = private.create(&origin, "Lakeside bypass");
    let id = private.create(&origin, TITLE);
    assert_ne!(other, id);
    let selector = format!("sessionID={id}");
    let read = |op| private.api(&origin, op, &["--param", &selector]);
    let command = "printf 'trail-%s' bridge";
    private.api(
        &origin,
        "session.shell",
        &[
            "--param",
            &selector,
            "--data",
            &json!({"command":command}).to_string(),
        ],
    );
    let snapshot = read("session.snapshot");
    let messages = snapshot["messages"].as_array().unwrap();
    let shell = messages
        .iter()
        .find(|message| message["type"] == "shell" && message["command"] == command)
        .expect("recorded Session shell command");
    assert_eq!(shell["exit"], 0);
    assert_eq!(shell["output"]["output"], "trail-bridge");
    let prompt = json!({
        "text": "uncommitted paragraph",
        "delivery": "queue",
        "resume": false,
        "files": [{
            "uri": "data:text/plain,private%20attachment%20bytes",
            "name": "not-for-preview.txt"
        }]
    });
    let queued = private.api(
        &origin,
        "session.prompt",
        &["--param", &selector, "--data", &prompt.to_string()],
    );
    let inbox = read("session.pending.list");
    assert_eq!(inbox["data"][0]["id"], queued["data"]["id"]);
    let attachment = &inbox["data"][0]["data"]["files"][0];
    assert_eq!(attachment["name"], "not-for-preview.txt");
    assert_eq!(attachment["content"]["type"], "managed");
    let digest = attachment["content"]["digest"].as_str().unwrap();
    assert_eq!(digest.len(), 64);
    let grant = read("session.interaction.status");
    assert!(matches!(
        grant["data"]["state"].as_str(),
        Some("unavailable" | "stopped")
    ));
    let mut terminal = private.session(&origin, &id, TITLE);
    let ready = |screen: &vt100::Screen| {
        let text = screen.contents();
        text.contains("trail-bridge")
            && text.contains("✓ Queued")
            && text.contains("uncommitted paragraph")
            && text.contains("not-for-preview.txt")
            && text
                .lines()
                .any(|line| line.contains("ACTIVITY") && line.contains("Idle"))
    };
    if !ready(terminal.parser.screen()) {
        terminal.until("", "synchronized Chat before Share", ready);
    }
    assert!(private.outputs().is_empty());
    let mut saved = BTreeMap::new();
    for (format, prefix, suffix) in [
        ("Private preview", "preview-", ".txt"),
        ("Markdown", "session-", ".md"),
        ("Plain text", "session-", ".txt"),
        ("Structured data", "session-", ".json"),
        ("Private preview", "preview-", ".txt"),
    ] {
        terminal.prepare_save(format);
        assert_eq!(private.outputs(), saved);
        terminal.until("\x1b", "cancel before write", |s| {
            !s.contents().contains("Save locally")
        });
        assert_eq!(private.outputs(), saved);
        terminal.prepare_save(format);
        let (name, text) = terminal.save(&private, &saved, prefix, suffix);
        assert!(!text.contains(digest));
        assert!(!text.contains(&other));
        if suffix == ".json" {
            let object: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(object.as_object().unwrap().len(), 2);
            assert_eq!(object["info"]["id"], id);
            assert_eq!(object["info"]["title"], TITLE);
            let exported = object["messages"].as_array().unwrap();
            assert_eq!(exported.len(), messages.len());
            let same = exported
                .iter()
                .filter(|m| m["id"] == shell["id"])
                .collect::<Vec<_>>();
            assert_eq!(same.len(), 1);
            assert!(same[0].to_string().contains("trail-bridge"));
        } else {
            assert!(
                text.contains("trail-bridge"),
                "{name}: public output omitted"
            );
            assert!(
                !text.contains("https://") && !text.contains("http://"),
                "{name}: unexpected link"
            );
        }
        assert!(saved.insert(name, text).is_none());
        terminal.until("\x1b", "dismiss the saved file receipt", |s| {
            let visible = s.contents();
            !visible.contains("Saved locally")
                && !visible.contains("Save locally")
                && visible.contains(if format == "Private preview" {
                    "Create preview"
                } else {
                    "Single attachment"
                })
        });
        terminal.until("\x1b", "restore the original Session after export", |s| {
            header(s, TITLE)
        });
        assert_eq!(saved, private.outputs());
    }
    let previews = saved
        .iter()
        .filter_map(|(name, text)| name.starts_with("preview-").then_some(text))
        .collect::<Vec<_>>();
    assert!(
        matches!(previews.as_slice(), [first, second] if first == second),
        "repeated Save must produce two separate, identical private previews"
    );
    assert_eq!(grant, read("session.interaction.status"));
    assert_eq!(inbox, read("session.pending.list"));
    assert_eq!(snapshot["messages"], read("session.snapshot")["messages"]);
    terminal.prepare_save("Private preview");
    private.api(&origin, "session.archive", &["--param", &selector]);
    assert!(read("session.get")["data"]["time"]["archived"].is_number());
    terminal.until("\r", "reject stale Save", |s| {
        !s.contents().contains("Save locally") && !s.contents().contains("trail-bridge")
    });
    assert_eq!(private.outputs(), saved);
    terminal.show("\x1bOQ", "ALL SCREENS");
    assert!(!terminal.parser.screen().contents().contains("trail-bridge"));
    terminal.terminate();
    assert_eq!(private.outputs(), saved);
    let other_state = private.api(
        &origin,
        "session.snapshot",
        &["--param", &format!("sessionID={other}")],
    );
    assert_eq!(other_state["session"]["title"], "Lakeside bypass");
    assert!(other_state["messages"].as_array().unwrap().is_empty());
    assert_eq!(inbox, read("session.pending.list"));
    assert!(
        private.api(&origin, "session.active", &[])["data"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    server.stop();
}

fn fingerprint(path: &Path) -> String {
    let mut digest = Context::new(&SHA256);
    let mut file = File::open(path).unwrap();
    let mut block = [0; 65536];
    loop {
        let n = file.read(&mut block).unwrap();
        if n == 0 {
            break;
        }
        digest.update(&block[..n]);
    }
    hex(digest.finish().as_ref())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        write!(&mut out, "{b:02x}").unwrap();
        out
    })
}

fn color(value: vt100::Color) -> Value {
    match value {
        vt100::Color::Default => Value::Null,
        vt100::Color::Rgb(r, g, b) => json!(format!("#{r:02x}{g:02x}{b:02x}")),
        vt100::Color::Idx(i) => json!(i),
    }
}

fn cells(screen: &vt100::Screen) -> Value {
    let (height, width) = screen.size();
    let grid = (0..height)
        .map(|row| {
            let mut runs = Vec::new();
            let mut x = 0;
            while x < width {
                let first = screen.cell(row, x).unwrap();
                let style = |c: &vt100::Cell| {
                    (
                        c.fgcolor(),
                        c.bgcolor(),
                        c.bold(),
                        c.inverse(),
                        c.dim(),
                        c.italic(),
                        c.underline(),
                    )
                };
                let mut glyphs = Vec::new();
                while let Some(c) = screen.cell(row, x) {
                    if style(c) != style(first) {
                        break;
                    }
                    glyphs.push(if c.is_wide_continuation() {
                        ""
                    } else if c.has_contents() {
                        c.contents()
                    } else {
                        " "
                    });
                    x += 1;
                    if x == width {
                        break;
                    }
                }
                let (fg, bg, bold, inverse, dim, italic, underline) = style(first);
                runs.push(json!([
                    glyphs,
                    color(fg),
                    color(bg),
                    bold,
                    inverse,
                    dim,
                    italic,
                    underline
                ]));
            }
            runs
        })
        .collect::<Vec<_>>();
    let (row, col) = screen.cursor_position();
    let cursor = (!screen.hide_cursor()).then_some([col, row]);
    json!({"viewport":[width,height],"cursor":cursor,"rows":grid})
}

struct Capture<'a> {
    private: &'a Private,
    directory: PathBuf,
    stream: String,
    offset: usize,
    event: usize,
}

impl Capture<'_> {
    fn seal(&self) {
        let files = fs::read_dir(&self.directory)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                assert!(entry.file_type().unwrap().is_file());
                (
                    entry.file_name().into_string().unwrap(),
                    fingerprint(&entry.path()),
                )
            })
            .collect::<BTreeMap<_, _>>();
        self.write("files.json", &serde_json::to_vec(&files).unwrap());
        eprintln!(
            "terminal evidence files: {}",
            fingerprint(&self.directory.join("files.json"))
        );
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        assert!(
            !bytes
                .windows(self.private.password.len())
                .any(|piece| piece == self.private.password.as_bytes()),
            "refusing credential in {name}"
        );
        File::create_new(self.directory.join(name))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    fn save(&mut self, terminal: &mut Terminal, id: &str, state: &str) {
        let limit = Instant::now() + Duration::from_millis(850);
        while terminal.frame(
            (Instant::now() + Duration::from_millis(85)).min(limit),
            "settle",
        ) {}
        let screen = terminal.parser.screen();
        assert!(screen.alternate_screen());
        assert!(screen.bracketed_paste());
        let file = format!("{id}-{state}");
        let mut data = cells(screen);
        let mut visible = String::new();
        for row in screen.rows(0, screen.size().1) {
            visible.push_str(&row);
        }
        assert!(
            !visible.contains(&self.private.password),
            "runtime credential visible on screen"
        );
        data["stream"] = json!(self.stream);
        data["id"] = json!(id);
        data["state"] = json!(state);
        data["from"] = json!(self.offset);
        data["to"] = json!(terminal.parsed);
        data["events"] = json!(terminal.events[self.event..]);
        self.write(
            &format!("{file}.ansi"),
            &terminal.output[self.offset..terminal.parsed],
        );
        self.write(&format!("{file}.json"), &serde_json::to_vec(&data).unwrap());
        self.offset = terminal.parsed;
        self.event = terminal.events.len();
    }

    fn begin(&mut self, name: &str) {
        self.stream = name.to_owned();
        self.offset = 0;
        self.event = 0;
    }

    fn finish(&mut self, mut terminal: Terminal) {
        self.write(
            &format!("{}-exit.json", self.stream),
            &serde_json::to_vec(&terminal.events[self.event..]).unwrap(),
        );
        terminal.signal(libc::SIGTERM);
        terminal.restore();
        self.write(
            &format!("{}-exit.ansi", self.stream),
            &terminal.output[self.offset..],
        );
    }
}

fn header(screen: &vt100::Screen, title: &str) -> bool {
    let text = screen.contents();
    if text.contains("ALL SCREENS") {
        return false;
    }
    if title == "Team & shells" {
        return text.contains("Team & shells")
            && text.contains("Esc Close")
            && text.contains("Active ")
            && text.contains("Finished ")
            && text.contains("Find a task")
            && text.contains("Details");
    }
    if text.contains("Esc Close") && text.contains("Team & shells") && text.contains("Find a task")
    {
        return false;
    }
    let heading = screen.rows(0, screen.size().1).nth(1).unwrap();
    if title == "New session" {
        return heading.trim_start().starts_with("▚▞  YCoding")
            && text.contains("Start a conversation")
            && !text.contains("WORKSPACE");
    }
    heading.contains(&format!("/ {title}  "))
}

fn atlas(checklist: &Path, output: &Path) {
    assert_eq!(
        fingerprint(checklist),
        "d5942fd58c2e896bc13e8e8afa165a23a07fd46608bc375f61f34273f87a42dc"
    );
    let checklist_json: Value = serde_json::from_slice(&fs::read(checklist).unwrap()).unwrap();
    let layout = checklist.with_file_name("layout.json");
    assert_eq!(checklist_json["files"]["layout.json"], fingerprint(&layout));
    let inventory: Value = serde_json::from_slice(&fs::read(&layout).unwrap()).unwrap();
    let pages = inventory["pairs"].as_array().unwrap();
    assert_eq!(pages.len(), 157);
    let parent = checklist.parent().unwrap().join("actual");
    assert_eq!(output.parent(), Some(parent.as_path()));
    fs::create_dir_all(&parent).unwrap();
    assert_eq!(parent, parent.canonicalize().unwrap());
    fs::DirBuilder::new().mode(0o700).create(output).unwrap();
    let directory = output.join("raw");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let private = Private::new();
    let mut capture = Capture {
        private: &private,
        directory,
        stream: String::new(),
        offset: 0,
        event: 0,
    };
    let build = || {
        json!({
            "tui": fingerprint(cli()),
            "runtime": fingerprint(&cli().with_file_name("ycoding-runtime")),
            "driver": fingerprint(&std::env::current_exe().unwrap()),
            "platform": std::env::consts::OS,
            "machine": std::env::consts::ARCH,
        })
    };
    let identity = build();
    capture.write("build.json", &serde_json::to_vec(&identity).unwrap());
    let (server, origin) = private.runtime();
    let session = private.create(&origin, TITLE);
    if std::env::var_os("YCODING_TERMINAL_CAPTURE").as_deref()
        == Some(std::ffi::OsStr::new("resources"))
    {
        exercise(&capture, server, &origin, &session);
        assert_eq!(identity, build());
        capture.seal();
        eprintln!(
            "terminal resources: {}",
            fingerprint(&capture.directory.join("build.json"))
        );
        return;
    }
    let selector = format!("sessionID={session}");
    let session_key = hex(ring::digest::digest(&SHA256, session.as_bytes()).as_ref());
    let state = || {
        let read = |op| private.api(&origin, op, &["--param", &selector]);
        let records = private.api(&origin, "session.list", &[]);
        let snapshot = read("session.snapshot");
        assert_eq!(records["data"].as_array().unwrap().len(), 1);
        assert_eq!(records["data"][0]["id"], session);
        assert_eq!(snapshot["session"]["id"], session);
        assert_eq!(snapshot["session"]["title"], TITLE);
        assert!(private.outputs().is_empty());
        assert!(
            private.api(&origin, "session.active", &[])["data"]
                .as_object()
                .unwrap()
                .is_empty()
        );
        let pending = read("session.pending.list");
        assert!(pending["data"].as_array().unwrap().is_empty());
        let grant = read("session.interaction.status");
        assert!(matches!(
            grant["data"]["state"].as_str(),
            Some("unavailable" | "stopped")
        ));
        let messages = &snapshot["messages"];
        json!({
            "session":session_key,
            "title":TITLE,
            "messages":messages.as_array().unwrap().len(),
            "history":hex(ring::digest::digest(&SHA256,&serde_json::to_vec(messages).unwrap()).as_ref()),
            "pending":pending["data"],
            "interaction":grant["data"]["state"],
            "exports":private.outputs().len(),
            "sessions":records["data"].as_array().unwrap().len(),
        })
    };
    private.api(
        &origin,
        "session.shell",
        &[
            "--param",
            &selector,
            "--data",
            r#"{"command":"printf 'trail-%s' bridge"}"#,
        ],
    );
    let before = state();
    assert!(before["messages"].as_u64().unwrap() > 0);
    capture.write("before.json", &serde_json::to_vec(&before).unwrap());
    for (part, chunk) in pages.chunks(14).enumerate() {
        capture.begin(&format!("atlas-{part:02}"));
        let mut terminal = private.session(&origin, &session, TITLE);
        for (index, page) in chunk.iter().enumerate() {
            let id = page["id"].as_str().unwrap();
            let original = page["title"].as_str().unwrap();
            let title = if id == "team" {
                assert_eq!(original, "Team & processes");
                "Team & shells"
            } else {
                original
            };
            let destination = if id == "focus" { TITLE } else { title };
            if id == "home" {
                continue;
            }
            terminal.until("\x1bOQ", "unfiltered finder", |s| {
                s.contents().contains("157 / 157")
                    && s.rows(41, 85).nth(14).unwrap().starts_with("▌ Focus  ")
            });
            if id == "focus" {
                capture.save(&mut terminal, id, "menu");
            }
            if part + index > 0 {
                let keys = format!("{}{}", "\x1b[6~".repeat(part), "\x1b[B".repeat(index));
                terminal.until(&keys, title, |s| {
                    s.rows(41, 85)
                        .any(|row| row.starts_with(&format!("▌ {title}  ")))
                });
            }
            if id == "farewell" {
                capture.save(&mut terminal, "focus", "menuEnd");
            }
            let row = terminal
                .parser
                .screen()
                .rows(41, 85)
                .position(|r| r.starts_with(&format!("▌ {title}  ")))
                .unwrap();
            let input = if (part * 14 + index).is_multiple_of(2) {
                "\r".to_owned()
            } else {
                format!("\x1b[<0;44;{}M\x1b[<0;44;{}m", row + 1, row + 1)
            };
            terminal.until(&input, destination, |s| header(s, destination));
            if id != "team" {
                terminal.finder_edges(destination, (168, 48));
            }
            capture.save(&mut terminal, id, "initial");
            assert!(
                header(terminal.parser.screen(), destination),
                "{id} changed after opening"
            );
            terminal.resize(80, 24);
            terminal.until("", destination, |s| {
                header(s, destination) && s.rows(70, 8).nth(1).unwrap() == "F2  Menu"
            });
            if id != "team" {
                terminal.finder_edges(destination, (80, 24));
            }
            capture.save(&mut terminal, id, "compact");
            assert!(
                header(terminal.parser.screen(), destination),
                "{id} changed after resize"
            );
            terminal.resize(168, 48);
            terminal.until("", destination, |s| {
                header(s, destination) && s.rows(149, 15).nth(1).unwrap() == "F2  All screens"
            });
            if id == "rename" {
                terminal.until("\r", "rename field", |s| {
                    s.contents().contains("Esc  Cancel") && s.contents().contains(TITLE)
                });
                capture.save(&mut terminal, id, "field");
                terminal.until("\x1b", "cancel rename", |s| {
                    !s.contents().contains("Esc  Cancel") && header(s, destination)
                });
            }
            if id == "team" {
                terminal.until(
                    "\x1b[<0;150;2M\x1b[<0;150;2m",
                    "dismiss Team without opening the covered finder",
                    |s| header(s, TITLE),
                );
                terminal.finder_edges(TITLE, (168, 48));
            } else if id != "focus" {
                terminal.until("\x1bOR", "return to the same Session", |s| header(s, TITLE));
            }
        }
        if part == 0 {
            terminal.edit_draft();
            terminal.show("ก", "ก");
            capture.save(&mut terminal, "focus", "draft");
            terminal.park_draft("ก");
        }
        capture.finish(terminal);
    }
    capture.begin("home");
    let mut command = private.command(cli());
    command.args(["--server", &origin]);
    let mut terminal = Terminal::start(command);
    terminal.until("", "new session", |s| {
        header(s, "New session") && s.contents().contains(TITLE)
    });
    terminal.finder_edges("New session", (168, 48));
    capture.save(&mut terminal, "home", "initial");
    terminal.resize(80, 24);
    terminal.until("", "compact home", |s| {
        s.rows(70, 8).nth(1).unwrap() == "F2  Menu" && header(s, "New session")
    });
    terminal.finder_edges("New session", (80, 24));
    capture.save(&mut terminal, "home", "compact");
    capture.finish(terminal);
    interactions(&mut capture, &origin, &session);
    let after = state();
    capture.write("after.json", &serde_json::to_vec(&after).unwrap());
    assert_eq!(
        before, after,
        "navigation modified the Session, grants, or exports"
    );
    server.stop();
    assert_eq!(identity, build());
    capture.seal();
    eprintln!(
        "terminal evidence: {}",
        fingerprint(&capture.directory.join("build.json"))
    );
}

fn activity(terminal: &Terminal) -> Value {
    let sample = Command::new("/bin/ps")
        .env_clear()
        .args([
            "-p",
            &terminal.process.0.id().to_string(),
            "-o",
            "rss=",
            "-o",
            "time=",
        ])
        .output()
        .unwrap();
    assert!(sample.status.success());
    let fields = std::str::from_utf8(&sample.stdout)
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>();
    assert_eq!(fields.len(), 2);
    json!({
        "rssKiB":fields[0].parse::<u64>().unwrap(),
        "cpuTime":fields[1],
        "atUs":terminal.clock.elapsed().as_micros(),
        "unixMs":std::time::UNIX_EPOCH.elapsed().unwrap().as_millis(),
        "frames":terminal.frames,
        "changed":terminal.changes,
        "event":terminal.events.len(),
    })
}

fn counters(private: &Private, origin: &str) -> Value {
    let monitor = private.api(origin, "monitoring.get", &[]);
    let history = &monitor["data"]["historical"];
    let subscribers = history["rows"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["metric"] == "event_subscribers"));
    json!({
        "generation":history["runtimeGeneration"],
        "from":history["windowStartMs"],
        "published":history["generatedAtMs"],
        "available":history["availability"],
        "reading":monitor["data"]["live"]["observedAtMs"],
        "drops":history["droppedSamples"],
        "subscribers":subscribers,
    })
}

fn exercise(capture: &Capture<'_>, mut server: Running, origin: &str, session: &str) {
    let private = capture.private;
    let selector = format!("sessionID={session}");
    let call = |n: usize| {
        private.api(
            origin,
            "session.shell",
            &[
                "--param",
                &selector,
                "--data",
                &json!({"command":format!("printf 'crossing-%s' {n:04}")}).to_string(),
            ],
        )
    };
    for n in 1..=120 {
        call(n);
    }
    let count = || {
        let mut total = 0;
        let mut args = vec![
            "--param".to_owned(),
            selector.clone(),
            "--param".to_owned(),
            "limit=100".to_owned(),
        ];
        let mut ids = std::collections::BTreeSet::new();
        loop {
            let snapshot = private.api(
                origin,
                "session.snapshot",
                &args.iter().map(String::as_str).collect::<Vec<_>>(),
            );
            assert_eq!(snapshot["session"]["id"], session);
            let messages = snapshot["messages"].as_array().unwrap();
            assert!(!messages.is_empty() && messages.len() <= 100);
            for message in messages {
                assert_eq!(message["type"], "shell");
                assert_eq!(message["exit"], 0);
                assert!(ids.insert(message["id"].as_str().unwrap().to_owned()));
                total += 1;
            }
            let Some(before) = snapshot["before"].as_str() else {
                break;
            };
            args.truncate(4);
            args.extend(["--param".to_owned(), format!("before={before}")]);
        }
        total
    };
    let mut history = count();
    assert_eq!(history, 120);
    let mut terminal = private.session(origin, session, TITLE);
    terminal.edit_draft();
    terminal.show("retained draft", "retained draft");
    terminal.park_draft("retained draft");
    let port = origin.rsplit_once(':').unwrap().1.parse::<u16>().unwrap();
    let mut streams = 0;
    let mut restarts = 0;
    let mut prior = counters(private, origin);
    capture.write("warmup.ansi", &terminal.output[..terminal.parsed]);
    capture.write(
        "warmup.json",
        &serde_json::to_vec(&terminal.events).unwrap(),
    );
    for scenario in ["navigation", "resize", "streaming", "reconnect"] {
        let mut measurements = Vec::new();
        let bytes = terminal.parsed;
        let event = terminal.events.len();
        let before = history;
        let mut cycles = 0;
        for phase in ["before", "during", "after"] {
            for _ in 0..3 {
                for active in [true, false] {
                    let start = activity(&terminal);
                    let until = Instant::now() + Duration::from_secs(34);
                    let mut latency = Vec::new();
                    let mut steps = 0;
                    if phase == "during" && active {
                        match scenario {
                            "navigation" => {
                                for _ in 0..12 {
                                    terminal.until("\x1bOS", "Board", |s| header(s, "Board"));
                                    terminal
                                        .until("\x1b[15~", "Timeline", |s| header(s, "Timeline"));
                                    terminal.until("\x1bOR", "Focus", |s| {
                                        header(s, TITLE) && s.contents().contains("retained draft")
                                    });
                                    steps += 1;
                                }
                            }
                            "resize" => {
                                for _ in 0..10 {
                                    terminal.resize(80, 24);
                                    terminal.until("", "compact", |s| {
                                        s.rows(70, 8).nth(1).unwrap() == "F2  Menu"
                                            && s.contents().contains("retained draft")
                                    });
                                    terminal.resize(168, 48);
                                    terminal.until("", "wide", |s| {
                                        s.rows(149, 15).nth(1).unwrap() == "F2  All screens"
                                            && s.contents().contains("retained draft")
                                    });
                                    steps += 1;
                                }
                            }
                            "streaming" => {
                                for _ in 0..6 {
                                    streams += 1;
                                    let n = 120 + streams;
                                    call(n);
                                    let marker = format!("crossing-{n:04}");
                                    terminal.until("", &marker, |s| {
                                        s.contents().contains(&marker)
                                            && s.contents().contains("retained draft")
                                    });
                                    steps += 1;
                                }
                            }
                            "reconnect" => {
                                server.stop();
                                terminal.show("", "Connection interrupted");
                                let (new, endpoint) = private.serve(port);
                                server = new;
                                assert_eq!(endpoint, origin);
                                restarts += 1;
                                let title = format!("Bridge reopen {restarts}");
                                let rename = |name: &str| {
                                    private.api(
                                        origin,
                                        "session.rename",
                                        &[
                                            "--param",
                                            &selector,
                                            "--data",
                                            &json!({"title":name}).to_string(),
                                        ],
                                    )
                                };
                                rename(&title);
                                terminal.until("", "new epoch", |s| {
                                    header(s, &title) && s.contents().contains("retained draft")
                                });
                                rename(TITLE);
                                terminal.until("", "live Session after restart", |s| {
                                    header(s, TITLE) && s.contents().contains("retained draft")
                                });
                                steps += 1;
                            }
                            _ => unreachable!(),
                        }
                    }
                    if active {
                        for _ in 0..3 {
                            for (keys, expected) in
                                [("\x10", "ALL SCREENS"), ("\x1b", "retained draft")]
                            {
                                let clock = Instant::now();
                                terminal.until(keys, expected, |s| {
                                    s.contents().contains(expected)
                                        && s.contents().contains("ALL SCREENS") == (keys == "\x10")
                                });
                                latency.push(clock.elapsed().as_micros());
                            }
                        }
                    }
                    while terminal.frame(until, "observe terminal changes") {}
                    let end = activity(&terminal);
                    let next = counters(private, origin);
                    assert!(header(terminal.parser.screen(), TITLE));
                    assert_eq!(
                        terminal
                            .parser
                            .screen()
                            .contents()
                            .matches("retained draft")
                            .count(),
                        1
                    );
                    cycles += steps;
                    let mode = if active { "active" } else { "idle" };
                    measurements.push(json!({
                        "from":start,"to":end,"mode":mode,"phase":phase,
                        "latencyUs":latency,"gauges":[prior,next],"cycles":steps,
                    }));
                    prior = next;
                }
            }
        }
        history = count();
        assert_eq!(history, 120 + streams);
        assert!(cycles >= 3);
        let data = json!({
            "scenario":scenario,"history":before,"endHistory":history,"cycles":cycles,
            "windows":measurements,"events":terminal.events[event..],"from":bytes,"to":terminal.parsed,
        });
        capture.write(
            &format!("{scenario}.json"),
            &serde_json::to_vec(&data).unwrap(),
        );
        capture.write(
            &format!("{scenario}.ansi"),
            &terminal.output[bytes..terminal.parsed],
        );
    }
    let end = terminal.parsed;
    capture.write(
        "last-gauge.json",
        &serde_json::to_vec(&counters(private, origin)).unwrap(),
    );
    assert_eq!(streams, 18);
    assert_eq!(restarts, 3);
    assert!(private.outputs().is_empty());
    terminal.signal(libc::SIGTERM);
    terminal.restore();
    capture.write("resources-exit.ansi", &terminal.output[end..]);
    server.stop();
}

fn interactions(capture: &mut Capture<'_>, origin: &str, session: &str) {
    let private = capture.private;
    capture.begin("shortcuts");
    let mut terminal = private.session(origin, session, TITLE);
    for (id, title, key) in [
        ("help", "Keyboard guide", "\x1bOP"),
        ("board", "Board", "\x1bOS"),
        ("timeline", "Timeline", "\x1b[15~"),
        ("meet", "Meetings", "\x1b[17~"),
    ] {
        terminal.until(key, title, |s| header(s, title));
        capture.save(&mut terminal, id, "shortcut");
        terminal.until("\x1bOR", "F3", |s| header(s, TITLE));
    }
    capture.save(&mut terminal, "focus", "shortcut");
    terminal.show("\x10", "ALL SCREENS");
    terminal.until("sessionSkills", "search by ID", |screen| {
        screen.contents().contains("/  sessionSkills")
            && screen
                .rows(41, 85)
                .nth(14)
                .unwrap()
                .starts_with("▌ Session skills  ")
            && screen.rows(117, 7).nth(9).unwrap() == "1 / 157"
    });
    terminal.until("\r", "Session skills", |s| header(s, "Session skills"));
    capture.save(&mut terminal, "sessionSkills", "search");
    terminal.until("\x1bOR", "F3", |s| header(s, TITLE));
    terminal.until("\x1b[<0;7;17M\x1b[<0;7;17m", "Board by pointer", |s| {
        header(s, "Board")
    });
    capture.save(&mut terminal, "board", "railClick");
    terminal.until("\x1bOR", "F3", |s| header(s, TITLE));
    for (width, height, caption) in [(168, 48, "F2  All screens"), (80, 24, "F2  Menu")] {
        if width != 168 {
            terminal.resize(width, height);
            terminal.until("", "compact finder button", |s| {
                header(s, TITLE) && s.rows(70, 8).nth(1).unwrap() == caption
            });
        }
        let caption_x = if width == 168 { 149 } else { 70 };
        assert_eq!(
            terminal
                .parser
                .screen()
                .rows(caption_x, caption.len().try_into().unwrap())
                .nth(1)
                .unwrap(),
            caption
        );
        for x in usize::from(caption_x)..usize::from(caption_x) + caption.len() {
            let press = format!("\x1b[<0;{};2M\x1b[<0;{};2m", x + 1, x + 1);
            terminal.until(&press, "visible finder hit", |s| {
                s.contents().contains("ALL SCREENS") && s.contents().contains("157 / 157")
            });
            terminal.until("\x1b", "return from finder", |s| header(s, TITLE));
        }
        capture.save(&mut terminal, "focus", &format!("finderHit{width}"));
    }
    terminal.resize(168, 48);
    terminal.until("", "wide finder button", |s| {
        header(s, TITLE) && s.rows(149, 15).nth(1).unwrap() == "F2  All screens"
    });
    terminal.edit_draft();
    terminal.show(&format!("\x1b[200~{DRAFT}\x1b[201~"), DRAFT);
    capture.save(&mut terminal, "focus", "paste");
    for (width, height) in [
        (154, 38),
        (154, 37),
        (153, 38),
        (119, 32),
        (119, 31),
        (118, 32),
        (80, 24),
        (79, 23),
        (168, 48),
    ] {
        terminal.resize(width, height);
        terminal.until("", "resize preserves graphemes and caret", |s| {
            let (y, x) = s.cursor_position();
            let finder = if width >= 110 {
                "F2  All screens"
            } else {
                "F2  Menu"
            };
            !s.hide_cursor()
                && y < height
                && x < width
                && s.contents().contains(DRAFT)
                && s.rows(0, width).nth(1).unwrap().contains(finder)
        });
        capture.save(&mut terminal, "focus", &format!("resize{width}x{height}"));
    }
    terminal.park_draft(DRAFT);
    capture.finish(terminal);
    for (state, mode, name, bg) in [
        (
            "light",
            "light",
            "ycoding",
            vt100::Color::Rgb(243, 243, 249),
        ),
        (
            "contrast",
            "dark",
            "high-contrast",
            vt100::Color::Rgb(0, 0, 0),
        ),
        ("mono", "dark", "monochrome", vt100::Color::Rgb(17, 17, 17)),
        ("noColor", "dark", "ycoding", vt100::Color::Default),
    ] {
        capture.begin(state);
        let file = private.home.join("config/ycoding/cli.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            file,
            json!({"theme":{"mode":mode,"name":name},"animations":false}).to_string(),
        )
        .unwrap();
        let mut command = private.command(cli());
        command.args(["--server", origin, "--session", session]);
        if state == "noColor" {
            command.env("NO_COLOR", "1");
        }
        let mut terminal = Terminal::start(command);
        terminal.until("", state, |s| {
            header(s, TITLE) && s.contents().contains("F2  All screens")
        });
        capture.save(&mut terminal, "focus", state);
        let screen = terminal.parser.screen();
        assert_eq!(screen.cell(0, 37).unwrap().bgcolor(), bg, "{state}");
        if state == "noColor" {
            for y in 0..48 {
                for x in 0..168 {
                    let cell = screen.cell(y, x).unwrap();
                    assert_eq!(cell.fgcolor(), vt100::Color::Default);
                    assert_eq!(cell.bgcolor(), vt100::Color::Default);
                }
            }
        }
        capture.finish(terminal);
    }
}
