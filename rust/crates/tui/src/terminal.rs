use std::io;
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

const BIDI: &[char] = &[
    '\u{061c}', '\u{200e}', '\u{200f}', '\u{2028}', '\u{2029}', '\u{202a}', '\u{202b}', '\u{202c}',
    '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
];

pub(crate) fn safe(text: &str) -> String {
    safe_lines(text).replace('\n', " ")
}

fn safe_lines(text: &str) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\n' => output.push(ch),
            '\t' => output.push_str("    "),
            ch if ch.is_control() || BIDI.contains(&ch) => {
                let _ = write!(output, "\\u{{{:x}}}", ch as u32);
            }
            _ => output.push(ch),
        }
    }
    output
}

pub(crate) fn cell_width(text: &str) -> usize {
    text.graphemes(true).map(|grapheme| grapheme.width()).sum()
}

pub(crate) fn trim_cells(text: &str, width: usize) -> String {
    if cell_width(text) <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut available = width - 1;
    let mut kept = String::new();
    for part in text.graphemes(true) {
        let cells = part.width();
        if cells > available {
            break;
        }
        kept.push_str(part);
        available -= cells;
    }
    kept.push('…');
    kept
}

pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut result = Vec::new();
    let width = width.max(1);
    for line in safe_lines(text).split('\n') {
        let mut current = String::new();
        let mut used = 0;
        for part in line.graphemes(true) {
            let cells = part.width();
            if cells > width {
                if !current.is_empty() {
                    result.push(std::mem::take(&mut current));
                }
                result.push("…".into());
                used = 0;
                continue;
            }
            if used + cells > width {
                result.push(std::mem::take(&mut current));
                used = 0;
            }
            current.push_str(part);
            used += cells;
        }
        if !current.is_empty() || line.is_empty() {
            result.push(current);
        }
    }
    result
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Ink {
    Normal,
    Chrome,
    Primary,
    Subdued,
    Warning,
    Error,
    Composer,
    Selected,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Line {
    pub text: String,
    pub ink: Ink,
}

impl Line {
    pub fn new(text: impl Into<String>, ink: Ink) -> Self {
        Self {
            text: text.into(),
            ink,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Frame {
    pub width: usize,
    pub lines: Vec<Line>,
    pub cursor: Option<(u16, u16)>,
}

#[derive(Default)]
pub(crate) struct Editor {
    pub text: String,
    cursor: usize,
    pub pasted: bool,
}

impl Editor {
    pub fn insert(&mut self, text: &str) {
        if self.text.len().saturating_add(text.len()) <= 65_536 {
            self.text.insert_str(self.cursor, text);
            self.cursor += text.len();
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn edit(&mut self, input: Key) {
        match input {
            Key::Char(ch) => {
                let mut buffer = [0; 4];
                self.insert(ch.encode_utf8(&mut buffer));
            }
            Key::Paste(text) => {
                self.pasted = true;
                self.insert(&safe_lines(&text.replace("\r\n", "\n").replace('\r', "\n")));
            }
            Key::Newline => self.insert("\n"),
            Key::Left => self.cursor = self.previous(),
            Key::Right => self.cursor = self.next(),
            Key::Home => self.cursor = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1),
            Key::End => {
                self.cursor = self.text[self.cursor..]
                    .find('\n')
                    .map_or(self.text.len(), |i| self.cursor + i)
            }
            Key::Up | Key::Down => {
                let start = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
                let column = self.text[start..self.cursor].graphemes(true).count();
                let target = if input == Key::Up {
                    start
                        .checked_sub(1)
                        .map(|newline| self.text[..newline].rfind('\n').map_or(0, |i| i + 1))
                } else {
                    self.text[self.cursor..]
                        .find('\n')
                        .map(|i| self.cursor + i + 1)
                };
                if let Some(target) = target {
                    let rest = &self.text[target..];
                    let line = rest.split('\n').next().unwrap_or_default();
                    self.cursor = target
                        + line
                            .grapheme_indices(true)
                            .nth(column)
                            .map_or(line.len(), |(i, _)| i);
                }
            }
            Key::Backspace => {
                let start = self.previous();
                self.text.drain(start..self.cursor);
                self.cursor = start;
            }
            Key::Delete => {
                let end = self.next();
                self.text.drain(self.cursor..end);
            }
            Key::Ctrl('u') => {
                let start = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
                self.text.drain(start..self.cursor);
                self.cursor = start;
            }
            _ => {}
        }
        if self.text.is_empty() {
            self.pasted = false;
        }
    }

    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.text[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    pub fn view(&self, width: usize, height: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let mut lines = wrap(&self.text, width);
        let before = wrap(&self.text[..self.cursor], width);
        let mut row = before.len().saturating_sub(1);
        let mut column = before.last().map_or(0, |line| cell_width(line));
        if column >= width {
            row += 1;
            column = 0;
            if row >= lines.len() {
                lines.push(String::new());
            }
        }
        let first = row.saturating_sub(height.saturating_sub(1));
        (
            lines.into_iter().skip(first).take(height).collect(),
            (column, row.saturating_sub(first)),
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Key {
    Char(char),
    Ctrl(char),
    Paste(String),
    Enter,
    Newline,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Backspace,
    Delete,
    PageUp,
    PageDown,
    Tab,
}

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

#[derive(Default)]
struct Decoder {
    raw: Vec<u8>,
    paste: Option<Vec<u8>>,
    overflow: bool,
}

impl Decoder {
    fn feed(&mut self, bytes: &[u8], expired: bool) -> Vec<Key> {
        self.raw.extend_from_slice(bytes);
        let mut keys = Vec::new();
        while !self.raw.is_empty() {
            if let Some(paste) = &mut self.paste {
                let end = self
                    .raw
                    .windows(PASTE_END.len())
                    .position(|window| window == PASTE_END);
                let n = end.unwrap_or_else(|| self.raw.len().saturating_sub(PASTE_END.len() - 1));
                if paste.len().saturating_add(n) <= 65_536 && !self.overflow {
                    paste.extend(self.raw.drain(..n));
                } else {
                    self.overflow = true;
                    self.raw.drain(..n);
                }
                if end.is_none() {
                    break;
                }
                self.raw.drain(..PASTE_END.len());
                if let Some(paste) = self.paste.take()
                    && !std::mem::take(&mut self.overflow)
                {
                    keys.push(Key::Paste(String::from_utf8_lossy(&paste).into_owned()));
                }
                continue;
            }
            let first = self.raw[0];
            if first == 0x1b {
                if self.raw.starts_with(PASTE_START) {
                    self.raw.drain(..PASTE_START.len());
                    self.paste = Some(Vec::new());
                    continue;
                }
                if self.raw.len() == 1 {
                    if !expired {
                        break;
                    }
                    keys.push(Key::Escape);
                    self.raw.clear();
                    continue;
                }
                match self.raw[1] {
                    b'[' | b'O' => {
                        let end = self.raw[2..]
                            .iter()
                            .position(|ch| (0x40..=0x7e).contains(ch));
                        let Some(end) = end.map(|i| i + 3) else {
                            if expired || self.raw.len() > 64 {
                                self.raw.clear();
                            }
                            break;
                        };
                        let key = match &self.raw[..end] {
                            b"\x1b[A" | b"\x1bOA" => Some(Key::Up),
                            b"\x1b[B" | b"\x1bOB" => Some(Key::Down),
                            b"\x1b[C" | b"\x1bOC" => Some(Key::Right),
                            b"\x1b[D" | b"\x1bOD" => Some(Key::Left),
                            b"\x1b[H" | b"\x1bOH" | b"\x1b[1~" => Some(Key::Home),
                            b"\x1b[F" | b"\x1bOF" | b"\x1b[4~" => Some(Key::End),
                            b"\x1b[3~" => Some(Key::Delete),
                            b"\x1b[5~" => Some(Key::PageUp),
                            b"\x1b[6~" => Some(Key::PageDown),
                            b"\x1b[13;2u" | b"\x1b[13;3u" | b"\x1b[13;5u" | b"\x1b[27;2;13~" => {
                                Some(Key::Newline)
                            }
                            _ => None,
                        };
                        self.raw.drain(..end);
                        keys.extend(key);
                    }
                    b'\r' | b'\n' => {
                        self.raw.drain(..2);
                        keys.push(Key::Newline);
                    }
                    0x1b => {
                        self.raw.remove(0);
                        keys.push(Key::Escape);
                    }
                    _ => {
                        self.raw.drain(..2);
                    }
                }
                continue;
            }
            if first.is_ascii() {
                self.raw.remove(0);
                keys.extend(match first {
                    b'\r' => Some(Key::Enter),
                    b'\n' => Some(Key::Newline),
                    b'\t' => Some(Key::Tab),
                    0x08 | 0x7f => Some(Key::Backspace),
                    0x01..=0x1a => Some(Key::Ctrl(char::from(b'a' + first - 1))),
                    0x20..=0x7e => Some(Key::Char(char::from(first))),
                    _ => None,
                });
                continue;
            }
            let width = match first {
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf4 => 4,
                _ => {
                    self.raw.remove(0);
                    continue;
                }
            };
            if self.raw.len() < width {
                break;
            }
            match std::str::from_utf8(&self.raw[..width]) {
                Ok(ch) => {
                    keys.extend(
                        ch.chars()
                            .filter(|ch| !ch.is_control() && !BIDI.contains(ch))
                            .map(Key::Char),
                    );
                    self.raw.drain(..width);
                }
                Err(_) => {
                    self.raw.remove(0);
                }
            }
        }
        keys
    }
}

#[cfg(unix)]
pub(crate) struct Terminal {
    stdout: io::Stdout,
    decoder: Decoder,
    last_byte: std::time::Instant,
    frame: Option<Frame>,
    monochrome: bool,
}

#[cfg(unix)]
impl Terminal {
    pub fn require_tty() -> io::Result<()> {
        use std::io::IsTerminal as _;
        if !io::stdin().is_terminal()
            || !io::stdout().is_terminal()
            || std::env::var("TERM").as_deref() == Ok("dumb")
        {
            Err(io::Error::other(
                "interactive mode needs a usable terminal on stdin and stdout",
            ))
        } else {
            Ok(())
        }
    }

    pub fn open() -> io::Result<Self> {
        use crossterm::{cursor, execute, terminal};
        use std::io::Write as _;
        terminal::enable_raw_mode()?;
        let mut owner = Self {
            stdout: io::stdout(),
            decoder: Decoder::default(),
            last_byte: std::time::Instant::now(),
            frame: None,
            monochrome: std::env::var_os("NO_COLOR").is_some(),
        };
        execute!(
            owner.stdout,
            terminal::EnterAlternateScreen,
            terminal::DisableLineWrap,
            cursor::Hide
        )?;
        owner.stdout.write_all(b"\x1b[?2004h")?;
        owner.stdout.flush()?;
        Ok(owner)
    }

    pub fn size(&self) -> io::Result<(usize, usize)> {
        crossterm::terminal::size().map(|(cols, rows)| (usize::from(cols), usize::from(rows)))
    }

    pub fn keys(&mut self) -> io::Result<Vec<Key>> {
        let mut descriptor = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut bytes = [0u8; 8192];
        let ready = unsafe { libc::poll(&mut descriptor, 1, 0) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        if ready > 0 && descriptor.revents & libc::POLLIN != 0 {
            let length =
                unsafe { libc::read(descriptor.fd, bytes.as_mut_ptr().cast(), bytes.len()) };
            if length > 0 {
                self.last_byte = std::time::Instant::now();
                return Ok(self.decoder.feed(&bytes[..length as usize], false));
            }
            if length < 0
                && matches!(
                    io::Error::last_os_error().kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                )
            {
                return Ok(Vec::new());
            }
            return Err(io::Error::other("terminal input closed"));
        }
        if ready > 0 && descriptor.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err(io::Error::other("terminal input closed"));
        }
        Ok(self.decoder.feed(
            &[],
            self.last_byte.elapsed() >= std::time::Duration::from_millis(55),
        ))
    }

    pub fn draw(&mut self, frame: Frame) -> io::Result<()> {
        use crossterm::{cursor, queue, style, terminal};
        use std::io::Write as _;
        if self.frame.as_ref() == Some(&frame) {
            return Ok(());
        }
        queue!(
            self.stdout,
            cursor::Hide,
            style::SetAttribute(style::Attribute::Reset)
        )?;
        for (row, line) in frame.lines.iter().enumerate() {
            queue!(self.stdout, cursor::MoveTo(0, row as u16))?;
            if !self.monochrome {
                let (ink, fill) = colors(line.ink);
                queue!(
                    self.stdout,
                    style::SetForegroundColor(ink),
                    style::SetBackgroundColor(fill)
                )?;
            }
            if matches!(line.ink, Ink::Primary | Ink::Chrome | Ink::Selected) {
                queue!(self.stdout, style::SetAttribute(style::Attribute::Bold))?;
            }
            let text = trim_cells(&safe(&line.text), frame.width);
            let pad = frame.width.saturating_sub(cell_width(&text));
            queue!(
                self.stdout,
                style::Print(text),
                style::Print(" ".repeat(pad)),
                style::SetAttribute(style::Attribute::NormalIntensity)
            )?;
        }
        if self
            .frame
            .as_ref()
            .is_some_and(|old| old.lines.len() > frame.lines.len())
        {
            queue!(
                self.stdout,
                cursor::MoveTo(0, frame.lines.len() as u16),
                terminal::Clear(terminal::ClearType::FromCursorDown)
            )?;
        }
        if let Some((column, row)) = frame.cursor {
            queue!(self.stdout, cursor::MoveTo(column, row), cursor::Show)?;
        }
        self.stdout.flush()?;
        self.frame = Some(frame);
        Ok(())
    }
}

#[cfg(unix)]
fn colors(ink: Ink) -> (crossterm::style::Color, crossterm::style::Color) {
    use crossterm::style::Color;
    let rgb = |r, g, b| Color::Rgb { r, g, b };
    let text = rgb(242, 244, 247);
    let background = rgb(21, 24, 29);
    let chrome = rgb(15, 17, 21);
    let primary = rgb(121, 184, 255);
    match ink {
        Ink::Normal => (text, background),
        Ink::Chrome => (text, chrome),
        Ink::Primary => (primary, background),
        Ink::Subdued => (rgb(152, 162, 179), background),
        Ink::Warning => (rgb(240, 190, 98), background),
        Ink::Error => (rgb(239, 125, 132), background),
        Ink::Composer => (text, rgb(29, 33, 40)),
        Ink::Selected => (chrome, primary),
    }
}

#[cfg(unix)]
impl Drop for Terminal {
    fn drop(&mut self) {
        use crossterm::{cursor, execute, style, terminal};
        use std::io::Write as _;
        let _ = self.stdout.write_all(b"\x1b[?2004l");
        let _ = execute!(
            self.stdout,
            style::ResetColor,
            style::SetAttribute(style::Attribute::Reset),
            terminal::EnableLineWrap,
            cursor::Show,
            terminal::LeaveAlternateScreen
        );
        let _ = self.stdout.flush();
        let _ = terminal::disable_raw_mode();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bracketed_paste_does_not_admit_commands_or_emit_control_keys() {
        let mut decoder = Decoder::default();
        assert_eq!(decoder.feed(b"\x1b[20", false), []);
        assert_eq!(decoder.feed(b"0~/interrupt\r\x03\x1b[20", false), []);
        let keys = decoder.feed(b"1~", false);
        assert_eq!(keys.len(), 1);
        let mut editor = Editor::default();
        editor.edit(keys.into_iter().next().unwrap());
        assert!(editor.pasted);
        assert_eq!(editor.text, "/interrupt\n\\u{3}");
    }

    #[test]
    fn renderer_escapes_control_text_and_wraps_wide_graphemes() {
        let wrapped = wrap("界a\u{1b}]52;test\u{7}\n👩‍💻z", 3);
        assert_eq!(wrapped.first().map(String::as_str), Some("界a"));
        assert_eq!(wrapped.last().map(String::as_str), Some("👩‍💻z"));
        assert!(
            wrapped
                .iter()
                .all(|line| cell_width(line) <= 3 && !line.chars().any(char::is_control))
        );
        assert_eq!(safe("name\u{202e}\nrow"), "name\\u{202e} row");
    }

    #[test]
    fn short_composer_keeps_unicode_caret_in_bounds() {
        let mut editor = Editor::default();
        editor.insert("first\n界e\u{301}");
        let (lines, caret) = editor.view(4, 1);
        assert_eq!(lines, ["界e\u{301}"]);
        assert_eq!(caret, (3, 0));
        editor.edit(Key::Backspace);
        assert_eq!(editor.text, "first\n界");
    }
}
