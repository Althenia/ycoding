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
    Mint,
    Subdued,
    Warning,
    Error,
    Composer,
    Selected,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Hit {
    Change {
        message: String,
        path: Option<String>,
    },
    RetryChanges,
    Toggle {
        message: String,
        part: String,
        target: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Line {
    pub text: String,
    pub ink: Ink,
    pub hit: Option<Hit>,
    pub spans: Vec<(crossterm::style::ContentStyle, String)>,
}

impl Line {
    pub fn new(text: impl Into<String>, ink: Ink) -> Self {
        Self {
            text: text.into(),
            ink,
            hit: None,
            spans: Vec::new(),
        }
    }
    pub fn action(mut self, hit: Hit) -> Self {
        self.hit = Some(hit);
        self
    }
}

pub(crate) fn cells(line: &Line, width: usize) -> Vec<(crossterm::style::ContentStyle, String)> {
    use crossterm::style::{Attribute, ContentStyle};
    let (fg, bg) = colors(line.ink);
    let mut base = ContentStyle {
        foreground_color: Some(fg),
        background_color: Some(bg),
        ..ContentStyle::default()
    };
    let spans = if line.spans.is_empty() {
        if matches!(line.ink, Ink::Primary | Ink::Chrome | Ink::Selected) {
            base.attributes.set(Attribute::Bold);
        }
        vec![(base, line.text.clone())]
    } else {
        line.spans
            .iter()
            .map(|(style, text)| {
                let mut style = *style;
                style.foreground_color = style.foreground_color.or(Some(fg));
                style.background_color = style.background_color.or(Some(bg));
                (style, text.clone())
            })
            .collect()
    };
    let mut result = Vec::with_capacity(width);
    'spans: for (style, text) in spans {
        for part in safe(&text).graphemes(true) {
            let cells = part.width();
            if cells == 0 {
                continue;
            }
            if result.len() + cells > width {
                break 'spans;
            }
            result.push((style, part.to_owned()));
            for _ in 1..cells {
                result.push((style, String::new()));
            }
        }
    }
    let mut fill = base;
    fill.attributes = Default::default();
    while result.len() < width {
        result.push((fill, " ".into()));
    }
    result
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Frame {
    pub width: usize,
    pub lines: Vec<Line>,
    pub cursor: Option<(u16, u16)>,
}

#[derive(Clone, Default)]
pub(crate) struct Editor {
    pub text: String,
    cursor: usize,
    pub pasted: bool,
    pastes: Vec<PasteSpan>,
}

#[derive(Clone)]
struct PasteSpan {
    start: usize,
    end: usize,
    label: String,
    file: Option<crate::clipboard::File>,
    reference: Option<(String, String)>,
}

impl Editor {
    pub fn insert(&mut self, text: &str) {
        if self.text.len().saturating_add(text.len()) <= 65_536 {
            self.adjust(self.cursor, self.cursor, text.len());
            self.text.insert_str(self.cursor, text);
            self.cursor += text.len();
        }
    }

    pub fn paste(&mut self, text: String, compact: bool) {
        let normalized = safe_lines(&text.replace("\r\n", "\n").replace('\r', "\n"));
        let trimmed = normalized.trim();
        let lines = trimmed.matches('\n').count() + 1;
        let summary = compact && (lines >= 3 || trimmed.len() > 150);
        let value = normalized.as_str();
        let start = self.cursor;
        self.pasted = true;
        self.insert(value);
        if summary && self.cursor == start + value.len() {
            self.pastes.push(PasteSpan {
                start,
                end: self.cursor,
                label: format!("[Pasted ~{lines} lines]"),
                file: None,
                reference: None,
            });
            self.pastes.sort_by_key(|span| span.start);
        }
    }

    pub(crate) fn attach(&mut self, files: Vec<crate::clipboard::File>) {
        for file in files {
            let kind = if file.mime == "application/pdf" {
                "PDF"
            } else if file.mime.contains("excel") || file.mime.contains("spreadsheet") {
                "Excel"
            } else {
                "Image"
            };
            let count = self
                .pastes
                .iter()
                .filter(|span| {
                    span.file.as_ref().is_some_and(|file| {
                        if kind == "Image" {
                            file.mime.starts_with("image/")
                        } else if kind == "PDF" {
                            file.mime == "application/pdf"
                        } else {
                            file.mime.contains("excel") || file.mime.contains("spreadsheet")
                        }
                    })
                })
                .count()
                + 1;
            let label = format!("[{kind} {count}]");
            let start = self.cursor;
            self.insert(&label);
            if self.cursor == start + label.len() {
                self.pastes.push(PasteSpan {
                    start,
                    end: self.cursor,
                    label,
                    file: Some(file),
                    reference: None,
                });
                self.pastes.sort_by_key(|span| span.start);
                self.pasted = true;
                self.insert(" ");
            }
        }
    }

    pub(crate) fn attachments(&self) -> Vec<crate::clipboard::File> {
        self.pastes
            .iter()
            .filter_map(|span| span.file.clone())
            .collect()
    }

    pub(crate) fn attachment_mentions(&self) -> Vec<serde_json::Value> {
        self.pastes
            .iter()
            .filter(|span| span.file.is_some())
            .map(|span| {
                serde_json::json!({
                    "start": self.text[..span.start].encode_utf16().count(),
                    "end": self.text[..span.end].encode_utf16().count(),
                    "text": span.label,
                })
            })
            .collect()
    }

    pub(crate) fn reference(&mut self, path: &str, directory: &str, start: u64, end: u64) {
        let Ok(mut uri) = url::Url::from_file_path(path) else {
            return;
        };
        uri.query_pairs_mut()
            .append_pair("start", &start.to_string());
        if end > start {
            uri.query_pairs_mut().append_pair("end", &end.to_string());
        }
        let display = std::path::Path::new(path)
            .strip_prefix(directory)
            .ok()
            .filter(|value| !value.as_os_str().is_empty())
            .and_then(|value| value.to_str())
            .unwrap_or(path);
        let name = format!(
            "{display}#{start}{}",
            if end > start {
                format!("-{end}")
            } else {
                String::new()
            }
        );
        let label = format!("@{name}");
        let pos = self.cursor;
        self.insert(&label);
        if self.cursor == pos + label.len() {
            self.pastes.push(PasteSpan {
                start: pos,
                end: self.cursor,
                label,
                file: None,
                reference: Some((uri.to_string(), name)),
            });
            self.pastes.sort_by_key(|span| span.start);
            if !self.text[self.cursor..].starts_with(' ') {
                self.insert(" ");
            }
        }
    }

    pub(crate) fn references(&self) -> Vec<serde_json::Value> {
        self.pastes.iter().filter_map(|span|span.reference.as_ref().map(|(uri,name)|serde_json::json!({"uri":uri,"name":name,"mention":{"start":self.text[..span.start].encode_utf16().count(),"end":self.text[..span.end].encode_utf16().count(),"text":span.label}}))).collect()
    }

    fn adjust(&mut self, start: usize, end: usize, inserted: usize) {
        self.pastes.retain_mut(|span| {
            if end <= span.start {
                span.start = span.start - (end - start) + inserted;
                span.end = span.end - (end - start) + inserted;
                true
            } else {
                start >= span.end
            }
        });
    }

    fn remove(&mut self, start: usize, end: usize) {
        self.adjust(start, end, 0);
        self.text.drain(start..end);
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub(crate) fn place_cursor(&mut self, row: usize, col: usize, width: usize, height: usize) {
        let width = width.max(1);
        let absolute_cursor_row = self.view(width, usize::MAX).1.1;
        let target_row = absolute_cursor_row.saturating_sub(height.saturating_sub(1)) + row;
        let mut tokens = Vec::new();
        let mut index = 0;
        let mut spans = self.pastes.iter().peekable();
        while index < self.text.len() {
            if spans.peek().is_some_and(|span| span.start == index) {
                let span = spans.next().unwrap();
                let parts = span.label.graphemes(true).collect::<Vec<_>>();
                for (position, part) in parts.iter().enumerate() {
                    let start = if position * 2 < parts.len() {
                        span.start
                    } else {
                        span.end
                    };
                    let end = if (position + 1) * 2 < parts.len() {
                        span.start
                    } else {
                        span.end
                    };
                    tokens.push((safe_lines(part), start, end));
                }
                index = span.end;
            } else {
                let part = self.text[index..].graphemes(true).next().unwrap();
                let end = index + part.len();
                for visible in safe_lines(part).graphemes(true) {
                    tokens.push((visible.to_owned(), index, end));
                }
                index = end;
            }
        }
        let mut candidates = vec![(0usize, 0usize, 0usize)];
        let (mut y, mut x) = (0usize, 0usize);
        for (part, start, end) in tokens {
            if part == "\n" {
                candidates.push((y, x.min(width), start));
                y += 1;
                x = 0;
                candidates.push((y, x, end));
                continue;
            }
            let cells = cell_width(&part).min(width);
            if x + cells > width {
                y += 1;
                x = 0;
            }
            candidates.push((y, x, start));
            x += cells;
            if x == width {
                candidates.push((y + 1, 0, end));
            } else {
                candidates.push((y, x, end));
            }
        }
        if let Some((_, _, offset)) = candidates
            .into_iter()
            .filter(|(y, _, _)| *y == target_row)
            .min_by_key(|(_, x, _)| x.abs_diff(col))
        {
            self.cursor = offset;
        }
    }

    pub fn cursor_cells(&self) -> usize {
        cell_width(&safe(&self.text[..self.cursor]))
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
                self.paste(text, false);
            }
            Key::Newline => self.insert("\n"),
            Key::Left | Key::Ctrl('b') => self.cursor = self.previous(),
            Key::Right | Key::Ctrl('f') => self.cursor = self.next(),
            Key::Ctrl('a') => {
                self.cursor = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
            }
            Key::Ctrl('e') => {
                self.cursor = self.text[self.cursor..]
                    .find('\n')
                    .map_or(self.text.len(), |i| self.cursor + i)
            }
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
                self.remove(start, self.cursor);
                self.cursor = start;
            }
            Key::Delete => {
                let end = self.next();
                self.remove(self.cursor, end);
            }
            Key::Ctrl('u') => {
                let start = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
                self.remove(start, self.cursor);
                self.cursor = start;
            }
            Key::Ctrl('k') => {
                let end = self.text[self.cursor..]
                    .find('\n')
                    .map_or(self.text.len(), |i| self.cursor + i);
                self.remove(self.cursor, end);
            }
            Key::Ctrl('w') => {
                let line = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
                let before = &self.text[line..self.cursor];
                let end = before.trim_end_matches(char::is_whitespace).len();
                let start = before[..end]
                    .char_indices()
                    .rev()
                    .find(|(_, ch)| ch.is_whitespace())
                    .map_or(0, |(i, ch)| i + ch.len_utf8());
                self.remove(line + start, self.cursor);
                self.cursor = line + start;
            }
            _ => {}
        }
        if self.text.is_empty() {
            self.pasted = false;
        }
    }

    fn previous(&self) -> usize {
        if let Some(span) = self.pastes.iter().find(|span| span.end == self.cursor) {
            return span.start;
        }
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        if let Some(span) = self.pastes.iter().find(|span| span.start == self.cursor) {
            return span.end;
        }
        self.cursor
            + self.text[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    pub fn view(&self, width: usize, height: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let mut display = String::new();
        let mut display_cursor = None;
        let mut start = 0;
        for span in &self.pastes {
            if self.cursor >= start && self.cursor < span.start {
                display_cursor = Some(display.len() + self.cursor - start);
            }
            display.push_str(&self.text[start..span.start]);
            if self.cursor >= span.start && self.cursor < span.end {
                display_cursor = Some(display.len());
            }
            display.push_str(&span.label);
            start = span.end;
        }
        if self.cursor >= start {
            display_cursor = Some(display.len() + self.cursor - start);
        }
        display.push_str(&self.text[start..]);
        let mut lines = wrap(&display, width);
        let before = wrap(&display[..display_cursor.unwrap_or(display.len())], width);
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub command: bool,
    pub hyper: bool,
}

impl Mods {
    const NONE: Self = Self {
        ctrl: false,
        shift: false,
        alt: false,
        command: false,
        hyper: false,
    };
    const SHIFT: Self = Self {
        shift: true,
        ..Self::NONE
    };
    const CTRL: Self = Self {
        ctrl: true,
        ..Self::NONE
    };
    const ALT: Self = Self {
        alt: true,
        ..Self::NONE
    };

    fn bits(mask: u32) -> Self {
        Self {
            ctrl: mask & 4 != 0,
            shift: mask & 1 != 0,
            alt: mask & 34 != 0,
            command: mask & 8 != 0,
            hyper: mask & 16 != 0,
        }
    }

    fn typing(self) -> bool {
        !self.ctrl && !self.alt && !self.command && !self.hyper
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
    Wheel { up: bool, row: usize, col: usize },
    Click { col: usize, row: usize },
    MouseDown { col: usize, row: usize },
    MouseDrag { col: usize, row: usize },
    ThemeMode(bool),
    Focus(bool),
    Tab,
    BackTab,
    Function(u8, bool),
    Chord(String, Mods),
}

impl Key {
    pub(crate) fn stroke(&self) -> Option<(String, Mods)> {
        let named = |name: &str| Some((name.to_owned(), Mods::NONE));
        match self {
            Key::Char(' ') => named("space"),
            Key::Char(letter) if letter.is_ascii_uppercase() => {
                Some((letter.to_ascii_lowercase().to_string(), Mods::SHIFT))
            }
            Key::Char(letter) => Some((letter.to_string(), Mods::NONE)),
            Key::Ctrl(letter) => Some((letter.to_string(), Mods::CTRL)),
            Key::Enter => named("return"),
            Key::Escape => named("escape"),
            Key::Up => named("up"),
            Key::Down => named("down"),
            Key::Left => named("left"),
            Key::Right => named("right"),
            Key::Home => named("home"),
            Key::End => named("end"),
            Key::Backspace => named("backspace"),
            Key::Delete => named("delete"),
            Key::PageUp => named("pageup"),
            Key::PageDown => named("pagedown"),
            Key::Tab => named("tab"),
            Key::BackTab => Some(("tab".to_owned(), Mods::SHIFT)),
            Key::Function(number, shift) => Some((
                format!("f{number}"),
                Mods {
                    shift: *shift,
                    ..Mods::NONE
                },
            )),
            Key::Chord(name, mods) => Some((name.clone(), *mods)),
            Key::Paste(_)
            | Key::Newline
            | Key::Wheel { .. }
            | Key::Click { .. }
            | Key::MouseDown { .. }
            | Key::MouseDrag { .. }
            | Key::ThemeMode(_)
            | Key::Focus(_) => None,
        }
    }
}

const KITTY: [&str; 111] = [
    "escape",
    "return",
    "tab",
    "backspace",
    "insert",
    "delete",
    "left",
    "right",
    "up",
    "down",
    "pageup",
    "pagedown",
    "home",
    "end",
    "capslock",
    "scrolllock",
    "numlock",
    "printscreen",
    "pause",
    "menu",
    "f1",
    "f2",
    "f3",
    "f4",
    "f5",
    "f6",
    "f7",
    "f8",
    "f9",
    "f10",
    "f11",
    "f12",
    "f13",
    "f14",
    "f15",
    "f16",
    "f17",
    "f18",
    "f19",
    "f20",
    "f21",
    "f22",
    "f23",
    "f24",
    "f25",
    "f26",
    "f27",
    "f28",
    "f29",
    "f30",
    "f31",
    "f32",
    "f33",
    "f34",
    "f35",
    "kp0",
    "kp1",
    "kp2",
    "kp3",
    "kp4",
    "kp5",
    "kp6",
    "kp7",
    "kp8",
    "kp9",
    "kpdecimal",
    "kpdivide",
    "kpmultiply",
    "kpminus",
    "kpplus",
    "kpenter",
    "kpequal",
    "kpseparator",
    "kpleft",
    "kpright",
    "kpup",
    "kpdown",
    "kppageup",
    "kppagedown",
    "kphome",
    "kpend",
    "kpinsert",
    "kpdelete",
    "clear",
    "mediaplay",
    "mediapause",
    "mediaplaypause",
    "mediareverse",
    "mediastop",
    "mediafastforward",
    "mediarewind",
    "medianext",
    "mediaprev",
    "mediarecord",
    "volumedown",
    "volumeup",
    "mute",
    "leftshift",
    "leftctrl",
    "leftalt",
    "leftsuper",
    "lefthyper",
    "leftmeta",
    "rightshift",
    "rightctrl",
    "rightalt",
    "rightsuper",
    "righthyper",
    "rightmeta",
    "iso_level3_shift",
    "iso_level5_shift",
];

const KEYPAD: [(&str, char); 17] = [
    ("kp0", '0'),
    ("kp1", '1'),
    ("kp2", '2'),
    ("kp3", '3'),
    ("kp4", '4'),
    ("kp5", '5'),
    ("kp6", '6'),
    ("kp7", '7'),
    ("kp8", '8'),
    ("kp9", '9'),
    ("kpdecimal", '.'),
    ("kpdivide", '/'),
    ("kpmultiply", '*'),
    ("kpminus", '-'),
    ("kpplus", '+'),
    ("kpequal", '='),
    ("kpseparator", ','),
];

pub(crate) fn chord(name: &str, mods: Mods) -> Option<Key> {
    let mut letters = name.chars();
    let single = match (letters.next(), letters.next()) {
        (Some(letter), None) if !letter.is_control() && letter != ' ' => Some(letter),
        _ => None,
    };
    if single.is_none() && name != "space" && !KITTY.contains(&name) {
        return None;
    }
    if name == "return" && [Mods::SHIFT, Mods::CTRL, Mods::ALT].contains(&mods)
        || name == "j" && mods == Mods::CTRL
    {
        return Some(Key::Newline);
    }
    if mods == Mods::NONE
        && let Some(key) = plain(name)
    {
        return Some(key);
    }
    let function = name
        .strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok());
    Some(match (single, function) {
        (_, Some(number)) if mods == Mods::NONE || mods == Mods::SHIFT => {
            Key::Function(number, mods.shift)
        }
        (Some(letter), _) if mods == Mods::NONE => Key::Char(letter),
        (Some(letter), _) if mods == Mods::SHIFT && letter.is_ascii_lowercase() => {
            Key::Char(letter.to_ascii_uppercase())
        }
        (Some(letter), _) if mods == Mods::CTRL && letter.is_ascii_graphic() => Key::Ctrl(letter),
        _ if mods == Mods::SHIFT && name == "tab" => Key::BackTab,
        _ => Key::Chord(name.to_owned(), mods),
    })
}

fn plain(name: &str) -> Option<Key> {
    Some(match name {
        "space" => Key::Char(' '),
        "return" => Key::Enter,
        "escape" => Key::Escape,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        _ => return None,
    })
}

fn character(letter: char, mods: Mods) -> Option<Key> {
    if mods.typing() {
        return Some(Key::Char(letter));
    }
    if letter == ' ' {
        return chord("space", mods);
    }
    chord(
        &letter.to_ascii_lowercase().to_string(),
        Mods {
            shift: mods.shift || letter.is_ascii_uppercase(),
            ..mods
        },
    )
}

// SGR coordinates are one-based. Activate clicks on release, as OpenTUI does.
fn mouse(sequence: &[u8]) -> Option<Key> {
    let report = sequence.strip_prefix(b"\x1b[<")?;
    let (end, params) = report.split_last()?;
    let mut fields = std::str::from_utf8(params).ok()?.split(';');
    let button = fields.next()?.parse::<u16>().ok()?;
    let col = usize::from(fields.next()?.parse::<u16>().ok()?.checked_sub(1)?);
    let row = usize::from(fields.next()?.parse::<u16>().ok()?.checked_sub(1)?);
    if fields.next().is_some() {
        return None;
    }
    let button = button & !28;
    match (button, *end) {
        (0, b'M') => Some(Key::MouseDown { col, row }),
        (32, b'M') => Some(Key::MouseDrag { col, row }),
        (64 | 65, b'M') => Some(Key::Wheel {
            up: button == 64,
            row,
            col,
        }),
        (0, b'm') => Some(Key::Click { col, row }),
        _ => None,
    }
}

enum Scan {
    Wait,
    Drop,
    Read(usize, Option<Key>),
}

fn escape(raw: &[u8], expired: bool) -> Scan {
    let Some(&next) = raw.get(1) else {
        return if expired {
            Scan::Read(1, Some(Key::Escape))
        } else {
            Scan::Wait
        };
    };
    let control = |letter: u8| {
        Scan::Read(
            2,
            character(
                char::from(letter),
                Mods {
                    ctrl: true,
                    ..Mods::ALT
                },
            ),
        )
    };
    match next {
        b'[' | b'O' => sequence(raw, expired),
        0x1b => match raw.get(2) {
            Some(b'[' | b'O') => match sequence(&raw[1..], expired) {
                Scan::Read(length, key) => Scan::Read(
                    length + 1,
                    key.and_then(|key| key.stroke())
                        .and_then(|(name, mods)| chord(&name, Mods { alt: true, ..mods })),
                ),
                scan => scan,
            },
            None if !expired => Scan::Wait,
            _ => Scan::Read(1, Some(Key::Escape)),
        },
        b'\r' | b'\n' => Scan::Read(2, Some(Key::Newline)),
        0x08 | 0x7f => Scan::Read(2, chord("backspace", Mods::ALT)),
        0x00 => control(b' '),
        0x01..=0x1a => control(b'a' + next - 1),
        0x1c..=0x1f => control(next + 0x40),
        b'F' => Scan::Read(2, chord("right", Mods::ALT)),
        b'B' => Scan::Read(2, chord("left", Mods::ALT)),
        0x20..=0x7e => Scan::Read(2, character(char::from(next), Mods::ALT)),
        _ => {
            let width = utf8(next);
            match raw.get(1..1 + width) {
                None if !expired => Scan::Wait,
                None => Scan::Read(1, Some(Key::Escape)),
                Some(bytes) => Scan::Read(
                    1 + width,
                    std::str::from_utf8(bytes)
                        .ok()
                        .and_then(|text| text.chars().next())
                        .and_then(|letter| character(letter, Mods::ALT)),
                ),
            }
        }
    }
}

fn sequence(raw: &[u8], expired: bool) -> Scan {
    let csi = raw[1] == b'[';
    let start = if csi && raw.get(2) == Some(&b'[') {
        3
    } else {
        2
    };
    let Some(end) = raw[start..]
        .iter()
        .position(|byte| (0x40..=0x7e).contains(byte) || csi && *byte == b'$')
        .map(|at| start + at + 1)
    else {
        return if expired || raw.len() > 64 {
            Scan::Drop
        } else {
            Scan::Wait
        };
    };
    let last = raw[end - 1];
    let key = if start == 3 {
        b"ABCDE"
            .iter()
            .position(|byte| *byte == last)
            .and_then(|at| chord(&format!("f{}", at + 1), Mods::NONE))
    } else if csi && raw[2] == b'<' {
        mouse(&raw[..end])
    } else if csi && raw[2..end - 1].is_empty() && last == b'I' {
        Some(Key::Focus(true))
    } else if csi && raw[2..end - 1].is_empty() && last == b'O' {
        Some(Key::Focus(false))
    } else if csi && last == b'n' && &raw[2..end - 1] == b"?997;1" {
        Some(Key::ThemeMode(false))
    } else if csi && last == b'n' && &raw[2..end - 1] == b"?997;2" {
        Some(Key::ThemeMode(true))
    } else {
        std::str::from_utf8(&raw[2..end - 1])
            .ok()
            .and_then(|params| {
                if csi {
                    control_sequence(params, last)
                } else {
                    single_shift(params, last)
                }
            })
    };
    Scan::Read(end, key)
}

fn control_sequence(params: &str, last: u8) -> Option<Key> {
    let fields = params.split(';').collect::<Vec<_>>();
    match last {
        b'u' => kitty(&fields),
        b'~' => tilde(&fields),
        b'$' => chord(edit(params)?, Mods::SHIFT),
        b'^' => chord(edit(params)?, Mods::CTRL),
        b'a'..=b'e' if params.is_empty() => chord(arrow(last.to_ascii_uppercase())?, Mods::SHIFT),
        _ => {
            let field = match fields.as_slice() {
                ["1", field] | [field] => *field,
                _ => return None,
            };
            let mods = modifiers(field)?;
            if last == b'Z' {
                return chord(
                    "tab",
                    Mods {
                        shift: true,
                        ..mods
                    },
                );
            }
            chord(arrow(last)?, mods)
        }
    }
}

fn single_shift(params: &str, last: u8) -> Option<Key> {
    let mods = modifiers(params)?;
    match last {
        b'M' => chord("return", mods),
        b'a'..=b'e' => chord(
            arrow(last.to_ascii_uppercase())?,
            Mods { ctrl: true, ..mods },
        ),
        b'X' => character('=', mods),
        b'j'..=b'y' => character(
            char::from(b"*+,-./0123456789"[usize::from(last - b'j')]),
            mods,
        ),
        _ => chord(arrow(last)?, mods),
    }
}

fn kitty(fields: &[&str]) -> Option<Key> {
    let mut codes = fields.first()?.split(':');
    let code = codes.next()?.parse::<u32>().ok()?;
    let mut alternate = || {
        codes
            .next()
            .and_then(|code| code.parse::<u32>().ok())
            .and_then(char::from_u32)
    };
    let shifted = alternate();
    let base = alternate();
    let mods = modifiers(fields.get(1).copied().unwrap_or_default())?;
    let text = fields
        .get(2)
        .and_then(|text| {
            text.split(':')
                .filter_map(|code| code.parse::<u32>().ok())
                .find_map(char::from_u32)
        })
        .filter(|letter| !letter.is_control());
    if let Some(name) = functional(code) {
        return match KEYPAD.iter().find(|(key, _)| *key == name) {
            Some((_, letter)) if mods.typing() => Some(Key::Char(*letter)),
            _ => chord(name, mods),
        };
    }
    let letter = match code {
        0 => text?,
        code => char::from_u32(code).filter(|letter| !letter.is_control())?,
    };
    if mods.typing() {
        return Some(Key::Char(text.unwrap_or(match shifted {
            Some(shifted) if mods.shift => shifted,
            _ if mods.shift => letter.to_uppercase().next().unwrap_or(letter),
            _ => letter,
        })));
    }
    character(
        if letter.is_ascii() {
            letter
        } else {
            base.unwrap_or(letter)
        },
        mods,
    )
}

fn functional(code: u32) -> Option<&'static str> {
    let name = match code {
        27 => "escape",
        13 => "return",
        9 => "tab",
        127 => "backspace",
        code => KITTY
            .get(usize::try_from(code.checked_sub(57344)?).ok()?)
            .copied()?,
    };
    Some(match name {
        "kpenter" => "return",
        "kpleft" => "left",
        "kpright" => "right",
        "kpup" => "up",
        "kpdown" => "down",
        "kppageup" => "pageup",
        "kppagedown" => "pagedown",
        "kphome" => "home",
        "kpend" => "end",
        "kpinsert" => "insert",
        "kpdelete" => "delete",
        name => name,
    })
}

fn tilde(fields: &[&str]) -> Option<Key> {
    match fields {
        ["27", mask, code] => {
            let mods = modifiers(mask)?;
            match code.parse::<u32>().ok()? {
                13 => chord("return", mods),
                27 => chord("escape", mods),
                9 => chord("tab", mods),
                8 | 127 => chord("backspace", mods),
                code => character(char::from_u32(code)?, mods),
            }
        }
        [number] => chord(edit(number)?, Mods::NONE),
        [number, mask] => chord(edit(number)?, modifiers(mask)?),
        _ => None,
    }
}

fn edit(number: &str) -> Option<&'static str> {
    Some(match number {
        "1" | "7" => "home",
        "2" => "insert",
        "3" => "delete",
        "4" | "8" => "end",
        "5" => "pageup",
        "6" => "pagedown",
        "11" => "f1",
        "12" => "f2",
        "13" => "f3",
        "14" => "f4",
        "15" => "f5",
        "17" => "f6",
        "18" => "f7",
        "19" => "f8",
        "20" => "f9",
        "21" => "f10",
        "23" => "f11",
        "24" => "f12",
        "29" => "menu",
        "57427" => "clear",
        _ => return None,
    })
}

fn arrow(last: u8) -> Option<&'static str> {
    Some(match last {
        b'A' => "up",
        b'B' => "down",
        b'C' => "right",
        b'D' => "left",
        b'E' => "clear",
        b'F' => "end",
        b'H' => "home",
        b'P' => "f1",
        b'Q' => "f2",
        b'R' => "f3",
        b'S' => "f4",
        _ => return None,
    })
}

fn modifiers(field: &str) -> Option<Mods> {
    let (mask, event) = field.split_once(':').unwrap_or((field, "1"));
    let mask = if mask.is_empty() {
        1
    } else {
        mask.parse::<u32>().ok()?
    };
    (event != "3").then(|| Mods::bits(mask.saturating_sub(1)))
}

fn utf8(first: u8) -> usize {
    match first {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => 0,
    }
}

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

#[derive(Default)]
struct Decoder {
    raw: Vec<u8>,
    paste: Option<Vec<u8>>,
    overflow: bool,
}

#[cfg(test)]
pub(crate) fn decode_input(bytes: &[u8]) -> Vec<Key> {
    Decoder::default().feed(bytes, true)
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
                match escape(&self.raw, expired) {
                    Scan::Wait => break,
                    Scan::Drop => {
                        self.raw.clear();
                        break;
                    }
                    Scan::Read(length, key) => {
                        self.raw.drain(..length);
                        keys.extend(key);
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
                    0x00 => chord("space", Mods::CTRL),
                    0x01..=0x1a => Some(Key::Ctrl(char::from(b'a' + first - 1))),
                    0x1c..=0x1f => Some(Key::Ctrl(char::from(first + 0x40))),
                    0x20..=0x7e => Some(Key::Char(char::from(first))),
                    _ => None,
                });
                continue;
            }
            let width = utf8(first);
            if width == 0 {
                self.raw.remove(0);
                continue;
            }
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
const MODES_ON: &[u8] = b"\x1b[?2004h\x1b[?1004h\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?2031h\x1b[?996n\x1b[>5u\x1b[>4;1m";
#[cfg(unix)]
const MODES_OFF: &[u8] =
    b"\x1b[>4;0m\x1b[<u\x1b[?2031l\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[?1004l\x1b[?2004l";

#[cfg(unix)]
pub(crate) struct Terminal {
    stdout: io::Stdout,
    decoder: Decoder,
    last_byte: std::time::Instant,
    frame: Option<Frame>,
    monochrome: bool,
    title: Option<String>,
    mouse: bool,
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
            title: None,
            mouse: true,
        };
        execute!(
            owner.stdout,
            terminal::EnterAlternateScreen,
            terminal::DisableLineWrap,
            cursor::Hide
        )?;
        owner.stdout.write_all(MODES_ON)?;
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
            if !line.spans.is_empty() {
                let mut room = frame.width;
                for (style, text) in &line.spans {
                    let value = trim_cells(&safe(text), room);
                    room = room.saturating_sub(cell_width(&value));
                    let mut style = *style;
                    if self.monochrome {
                        style.foreground_color = None;
                        style.background_color = None;
                    }
                    queue!(self.stdout, style::PrintStyledContent(style.apply(value)))?;
                    if room == 0 {
                        break;
                    }
                }
                queue!(
                    self.stdout,
                    style::SetAttribute(style::Attribute::Reset),
                    style::Print(" ".repeat(room))
                )?;
                continue;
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

    pub fn title(&mut self, title: Option<&str>) -> io::Result<()> {
        use std::io::Write as _;
        let next = title.unwrap_or_default();
        if self.title.as_deref() == Some(next) || (self.title.is_none() && next.is_empty()) {
            return Ok(());
        }
        write!(self.stdout, "\x1b]0;{}\x07", safe(next))?;
        self.title = Some(next.to_owned());
        self.stdout.flush()
    }

    pub fn background(&mut self) -> io::Result<()> {
        self.suspend(|| unsafe { libc::kill(0, libc::SIGTSTP) })
            .map(drop)
    }

    pub fn copy(&mut self, text: &str) -> io::Result<()> {
        use std::io::Write as _;
        crate::clipboard::write_with(
            text,
            |text| {
                let sequence = format!("\x1b]52;c;{}\x07", base64(text.as_bytes()));
                if std::env::var_os("TMUX").is_some() {
                    write!(self.stdout, "\x1bPtmux;\x1b{sequence}\x1b\\")?;
                } else if std::env::var_os("STY").is_some() {
                    write!(self.stdout, "\x1bP{sequence}\x1b\\")?;
                } else {
                    self.stdout.write_all(sequence.as_bytes())?;
                }
                self.stdout.flush()
            },
            crate::clipboard::write_platform,
        )
    }

    pub fn mouse(&mut self, enabled: bool) -> io::Result<()> {
        use std::io::Write as _;
        if self.mouse != enabled {
            self.stdout.write_all(if enabled {
                b"\x1b[?1000h\x1b[?1002h\x1b[?1006h"
            } else {
                b"\x1b[?1006l\x1b[?1002l\x1b[?1000l"
            })?;
            self.stdout.flush()?;
            self.mouse = enabled;
        }
        Ok(())
    }

    pub fn suspend<T>(&mut self, run: impl FnOnce() -> T) -> io::Result<T> {
        use crossterm::{cursor, execute, style, terminal};
        use std::io::Write as _;
        self.stdout.write_all(MODES_OFF)?;
        execute!(
            self.stdout,
            style::ResetColor,
            style::SetAttribute(style::Attribute::Reset),
            terminal::EnableLineWrap,
            cursor::Show,
            terminal::LeaveAlternateScreen
        )?;
        terminal::disable_raw_mode()?;
        let result = run();
        terminal::enable_raw_mode()?;
        execute!(
            self.stdout,
            terminal::EnterAlternateScreen,
            terminal::DisableLineWrap,
            cursor::Hide
        )?;
        self.stdout.write_all(MODES_ON)?;
        let mouse = self.mouse;
        self.mouse = true;
        self.mouse(mouse)?;
        self.stdout.flush()?;
        self.frame = None;
        Ok(result)
    }
}

#[cfg(unix)]
pub(crate) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    bytes
        .chunks(3)
        .flat_map(|chunk| {
            let value = chunk.iter().enumerate().fold(0u32, |value, (at, byte)| {
                value | u32::from(*byte) << (16 - 8 * at)
            });
            (0..4).map(move |at| {
                if at > chunk.len() {
                    '='
                } else {
                    char::from(ALPHABET[(value >> (18 - 6 * at) & 63) as usize])
                }
            })
        })
        .collect()
}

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
        Ink::Mint => (rgb(103, 215, 164), background),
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
        let _ = self.stdout.write_all(MODES_OFF);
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
    fn editor_file_mention_tracks_utf16_offsets_and_uri() {
        let mut editor = Editor::default();
        editor.insert("😀 ");
        editor.reference("/repo/src/a.rs", "/repo", 3, 5);
        assert_eq!(editor.text, "😀 @src/a.rs#3-5 ");
        assert_eq!(
            editor.references(),
            vec![
                serde_json::json!({"uri":"file:///repo/src/a.rs?start=3&end=5","name":"src/a.rs#3-5","mention":{"start":3,"end":16,"text":"@src/a.rs#3-5"}})
            ]
        );
    }

    #[test]
    fn editor_mention_before_space_does_not_duplicate_it() {
        let mut editor = Editor::default();
        editor.insert("before after");
        for _ in 0..6 {
            editor.edit(Key::Left);
        }
        editor.reference("/repo/a.rs", "/repo", 2, 2);
        assert_eq!(editor.text, "before@a.rs#2 after");
        assert_eq!(editor.references()[0]["mention"]["text"], "@a.rs#2");
    }

    #[test]
    fn composer_line_editing_shortcuts_preserve_surrounding_lines() {
        let mut editor = Editor::default();
        editor.insert("first\nhello world\nlast");
        editor.edit(Key::Up);
        editor.edit(Key::Ctrl('a'));
        editor.edit(Key::Ctrl('f'));
        editor.edit(Key::Ctrl('b'));
        editor.edit(Key::Char('X'));
        assert_eq!(editor.text, "first\nXhello world\nlast");
        editor.edit(Key::Ctrl('e'));
        editor.edit(Key::Ctrl('w'));
        assert_eq!(editor.text, "first\nXhello \nlast");
        editor.edit(Key::Ctrl('a'));
        editor.edit(Key::Ctrl('k'));
        assert_eq!(editor.text, "first\n\nlast");
        editor.insert("a\u{2003}é");
        editor.edit(Key::Ctrl('w'));
        assert_eq!(editor.text, "first\na\u{2003}\nlast");
    }

    #[test]
    fn clipboard_payload_is_padded_base64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64("✗ spawn".as_bytes()), "4pyXIHNwYXdu");
    }

    #[test]
    fn fragmented_mouse_reports_use_release_and_one_based_coordinates() {
        let mut decoder = Decoder::default();
        assert_eq!(
            decoder.feed(b"\x1b[<0;12;4M\x1b[<0;12", false),
            [Key::MouseDown { col: 11, row: 3 }]
        );
        assert_eq!(
            decoder.feed(b";4m\x1b[<64;4;8M", false),
            [
                Key::Click { col: 11, row: 3 },
                Key::Wheel {
                    up: true,
                    row: 7,
                    col: 3
                }
            ]
        );
        assert!(decoder.feed(b"\x1b[<0;0;0m", false).is_empty());
    }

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
    fn compact_paste_keeps_unicode_and_surrounding_edits() {
        let mut editor = Editor::default();
        editor.insert("前");
        editor.paste("\nα\nβ\nγ\n".into(), true);
        editor.insert("後");
        assert_eq!(editor.text, "前\nα\nβ\nγ\n後");
        let (lines, _) = editor.view(80, 5);
        assert_eq!(lines, vec!["前[Pasted ~3 lines]後"]);
        editor.edit(Key::Left);
        editor.edit(Key::Backspace);
        assert_eq!(editor.text, "前後");
        assert_eq!(editor.view(80, 5).0, vec!["前後"]);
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

    fn stroke(text: &str) -> Key {
        let (modifiers, name) = text.rsplit_once('+').unwrap_or(("", text));
        let has = |flag: &str| modifiers.split('+').any(|item| item == flag);
        chord(
            name,
            Mods {
                ctrl: has("ctrl"),
                shift: has("shift"),
                alt: has("alt"),
                command: has("super"),
                hyper: has("hyper"),
            },
        )
        .unwrap()
    }

    fn decode(bytes: &[u8]) -> Vec<Key> {
        Decoder::default().feed(bytes, false)
    }

    #[test]
    fn legacy_modifier_sequences_report_every_modifier() {
        for (bytes, name) in [
            (&b"\x1b[1;3F"[..], "alt+end"),
            (b"\x1b[1;3H", "alt+home"),
            (b"\x1b[1;3A", "alt+up"),
            (b"\x1b[1;3B", "alt+down"),
            (b"\x1b[1;4A", "alt+shift+up"),
            (b"\x1b[1;4B", "alt+shift+down"),
            (b"\x1b[1;5D", "ctrl+left"),
            (b"\x1b[1;5C", "ctrl+right"),
            (b"\x1b[1;2C", "shift+right"),
            (b"\x1b[1;2H", "shift+home"),
            (b"\x1b[1;7H", "ctrl+alt+home"),
            (b"\x1b[1;7F", "ctrl+alt+end"),
            (b"\x1b[1;9A", "super+up"),
            (b"\x1b[1;17A", "hyper+up"),
            (b"\x1b[5;7~", "ctrl+alt+pageup"),
            (b"\x1b[6;7~", "ctrl+alt+pagedown"),
            (b"\x1b[3;5~", "ctrl+delete"),
            (b"\x1b[3;3~", "alt+delete"),
            (b"\x1b[3;2~", "shift+delete"),
            (b"\x1b[4;3~", "alt+end"),
            (b"\x1b[2~", "insert"),
            (b"\x1b[29~", "menu"),
            (b"\x1b[27;6;71~", "ctrl+shift+g"),
            (b"\x1b[27;7;103~", "ctrl+alt+g"),
            (b"\x1b[27;5;45~", "ctrl+-"),
            (b"\x1b[27;5;9~", "ctrl+tab"),
            (b"\x1b[27;3;127~", "alt+backspace"),
            (b"\x1b[a", "shift+up"),
            (b"\x1bOa", "ctrl+up"),
            (b"\x1b[5$", "shift+pageup"),
            (b"\x1b[5^", "ctrl+pageup"),
        ] {
            assert_eq!(decode(bytes), [stroke(name)], "{name}");
        }
        assert_eq!(decode(b"\x1b[1;2Z"), [Key::BackTab]);
        assert_eq!(decode(b"\x1b[27;2;13~"), [Key::Newline]);
    }

    #[test]
    fn escape_prefixed_bytes_report_alt() {
        for (bytes, name) in [
            (&b"\x1bb"[..], "alt+b"),
            (b"\x1bG", "alt+shift+g"),
            (b"\x1b\x07", "ctrl+alt+g"),
            (b"\x1b\x19", "ctrl+alt+y"),
            (b"\x1b\x05", "ctrl+alt+e"),
            (b"\x1b\x15", "ctrl+alt+u"),
            (b"\x1b\x04", "ctrl+alt+d"),
            (b"\x1b\x02", "ctrl+alt+b"),
            (b"\x1b\x06", "ctrl+alt+f"),
            (b"\x1b\x0b", "ctrl+alt+k"),
            (b"\x1b\x1d", "ctrl+alt+]"),
            (b"\x1b\x00", "ctrl+alt+space"),
            (b"\x1b\x7f", "alt+backspace"),
            (b"\x1b ", "alt+space"),
            (b"\x1bF", "alt+right"),
            (b"\x1bB", "alt+left"),
            (b"\x1b\x1b[F", "alt+end"),
            (b"\x1b\x1b[H", "alt+home"),
            (b"\x1b\x1b[A", "alt+up"),
            (b"\x1b\x1bOB", "alt+down"),
            (b"\x1b\x1b[1;2A", "alt+shift+up"),
            ("\x1bé".as_bytes(), "alt+é"),
        ] {
            assert_eq!(decode(bytes), [stroke(name)], "{name}");
        }
        assert_eq!(decode(b"\x1b\r"), [Key::Newline]);
        let mut decoder = Decoder::default();
        assert!(decoder.feed(b"\x1b", false).is_empty());
        assert_eq!(decoder.feed(b"", true), [Key::Escape]);
        assert!(decoder.feed(b"\x1b\x1b", false).is_empty());
        assert_eq!(decoder.feed(b"", true), [Key::Escape, Key::Escape]);
    }

    #[test]
    fn kitty_sequences_report_modifiers_and_skip_releases() {
        for (bytes, name) in [
            (&b"\x1b[103;7u"[..], "ctrl+alt+g"),
            (b"\x1b[103:71;6u", "ctrl+shift+g"),
            (b"\x1b[121;7u", "ctrl+alt+y"),
            (b"\x1b[91;7u", "ctrl+alt+["),
            (b"\x1b[107;8u", "ctrl+alt+shift+k"),
            (b"\x1b[122;9u", "super+z"),
            (b"\x1b[122:90;10u", "super+shift+z"),
            (b"\x1b[97;17u", "hyper+a"),
            (b"\x1b[97;33u", "alt+a"),
            (b"\x1b[1092::97;5u", "ctrl+a"),
            (b"\x1b[32;5u", "ctrl+space"),
            (b"\x1b[127;5u", "ctrl+backspace"),
            (b"\x1b[57399;5u", "ctrl+kp0"),
            (b"\x1b[57376;5u", "ctrl+f13"),
            (b"\x1b[1;3F", "alt+end"),
            (b"\x1b[1;3:1F", "alt+end"),
            (b"\x1b[1;3:2F", "alt+end"),
            (b"\x1b[103;7:2u", "ctrl+alt+g"),
            (b"\x1b[5;7:1~", "ctrl+alt+pageup"),
        ] {
            assert_eq!(decode(bytes), [stroke(name)], "{name}");
        }
        for (bytes, key) in [
            (&b"\x1b[27u"[..], Key::Escape),
            (b"\x1b[99;5u", Key::Ctrl('c')),
            (b"\x1b[120;5u", Key::Ctrl('x')),
            (b"\x1b[104;5u", Key::Ctrl('h')),
            (b"\x1b[45;5u", Key::Ctrl('-')),
            (b"\x1b[97;2u", Key::Char('A')),
            (b"\x1b[49:33;2u", Key::Char('!')),
            (b"\x1b[57404;129u", Key::Char('5')),
            (b"\x1b[57414u", Key::Enter),
            (b"\x1b[0;;228u", Key::Char('\u{e4}')),
            (b"\x1b[9;2u", Key::BackTab),
            (b"\x1b[13;2u", Key::Newline),
            (b"\x1b[13;3u", Key::Newline),
            (b"\x1b[13;5u", Key::Newline),
            (b"\x1b[106;5u", Key::Newline),
        ] {
            assert_eq!(decode(bytes), [key], "{bytes:?}");
        }
        for bytes in [
            &b"\x1b[103;7:3u"[..],
            b"\x1b[1;3:3F",
            b"\x1b[5;7:3~",
            b"\x1b[27;1:3u",
            b"\x1b[?5u",
        ] {
            assert!(decode(bytes).is_empty(), "{bytes:?}");
        }
        let mut decoder = Decoder::default();
        assert!(decoder.feed(b"\x1b[103;", false).is_empty());
        assert_eq!(decoder.feed(b"7u", false), [stroke("ctrl+alt+g")]);
    }

    #[test]
    fn every_function_key_decodes() {
        for (bytes, number) in [
            (&b"\x1bOP"[..], 1),
            (b"\x1bOQ", 2),
            (b"\x1bOR", 3),
            (b"\x1bOS", 4),
            (b"\x1b[11~", 1),
            (b"\x1b[12~", 2),
            (b"\x1b[13~", 3),
            (b"\x1b[14~", 4),
            (b"\x1b[15~", 5),
            (b"\x1b[17~", 6),
            (b"\x1b[18~", 7),
            (b"\x1b[19~", 8),
            (b"\x1b[20~", 9),
            (b"\x1b[21~", 10),
            (b"\x1b[23~", 11),
            (b"\x1b[24~", 12),
            (b"\x1b[[A", 1),
            (b"\x1b[[E", 5),
            (b"\x1b[P", 1),
            (b"\x1b[Q", 2),
            (b"\x1b[S", 4),
            (b"\x1b[57364u", 1),
            (b"\x1b[57376u", 13),
            (b"\x1b[57398u", 35),
        ] {
            assert_eq!(decode(bytes), [Key::Function(number, false)], "{bytes:?}");
        }
        for (bytes, number) in [
            (&b"\x1b[1;2P"[..], 1),
            (b"\x1b[1;2Q", 2),
            (b"\x1b[12;2~", 2),
            (b"\x1bO2Q", 2),
            (b"\x1b[1;2R", 3),
            (b"\x1bO2S", 4),
            (b"\x1b[15;2~", 5),
            (b"\x1b[24;2~", 12),
            (b"\x1b[57398;2u", 35),
        ] {
            assert_eq!(decode(bytes), [Key::Function(number, true)], "{bytes:?}");
        }
        for (bytes, name) in [
            (&b"\x1b[15;5~"[..], "ctrl+f5"),
            (b"\x1b[1;3P", "alt+f1"),
            (b"\x1b[24;7~", "ctrl+alt+f12"),
        ] {
            assert_eq!(decode(bytes), [stroke(name)], "{name}");
        }
    }

    #[test]
    fn control_bytes_focus_reports_and_mouse_interleave_with_keys() {
        assert_eq!(
            decode(b"\x00\x1c\x1d\x1e\x1f\x07"),
            [
                stroke("ctrl+space"),
                Key::Ctrl('\\'),
                Key::Ctrl(']'),
                Key::Ctrl('^'),
                Key::Ctrl('_'),
                Key::Ctrl('g'),
            ]
        );
        assert_eq!(
            decode(b"\x1b[I\x1b[1;3F\x1b[O\x1b[<64;4;8M\x1b[103;7u\x1b[<0;2;3m"),
            [
                Key::Focus(true),
                stroke("alt+end"),
                Key::Focus(false),
                Key::Wheel {
                    up: true,
                    row: 7,
                    col: 3
                },
                stroke("ctrl+alt+g"),
                Key::Click { col: 1, row: 2 },
            ]
        );
        assert_eq!(
            decode(b"\x1b[200~\x1b[1;3F\x1b[201~\x1bOM"),
            [Key::Paste("\x1b[1;3F".into()), Key::Enter]
        );
    }

    #[cfg(unix)]
    #[test]
    fn terminal_modes_match_the_bun_renderer_and_restore_in_reverse() {
        let modes = [
            ("\x1b[?2004h", "\x1b[?2004l"),
            ("\x1b[?1004h", "\x1b[?1004l"),
            ("\x1b[?1000h", "\x1b[?1000l"),
            ("\x1b[?1002h", "\x1b[?1002l"),
            ("\x1b[?1006h", "\x1b[?1006l"),
            ("\x1b[?2031h", "\x1b[?2031l"),
            ("\x1b[>5u", "\x1b[<u"),
            ("\x1b[>4;1m", "\x1b[>4;0m"),
        ];
        let on = modes
            .iter()
            .map(|(on, _)| *on)
            .collect::<String>()
            .replace("\x1b[?2031h", "\x1b[?2031h\x1b[?996n");
        let off = modes.iter().rev().map(|(_, off)| *off).collect::<String>();
        assert_eq!(MODES_ON, on.as_bytes());
        assert_eq!(MODES_OFF, off.as_bytes());
    }

    fn session() -> crate::session::App {
        use serde_json::json;
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/tmp/ycoding/keys".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_keys".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = json!({
            "id": "ses_keys",
            "title": "Keys",
            "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
        });
        app.transcript.messages = (0..6)
            .flat_map(|index| {
                [
                    json!({"id": format!("msg_user_{index}"), "type": "user", "text": format!("Question {index}"),
                        "time": {"created": index * 10_000 + 1, "consumed": index * 10_000 + 2}}),
                    json!({"id": format!("msg_assistant_{index}"), "type": "assistant", "agent": "build",
                        "model": {"providerID": "test", "id": "test-model"},
                        "content": [{"type": "text", "text": format!("Answer {index}")}], "finish": "stop",
                        "time": {"created": index * 10_000 + 2_000, "completed": index * 10_000 + 4_000}}),
                ]
            })
            .collect();
        app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.transcript.still = true;
        app
    }

    #[test]
    fn decoded_bun_default_strokes_reach_their_commands() {
        let size = (110, 50);
        for (last_user, last, find) in [
            (
                &b"\x1b[1;3F"[..],
                &b"\x1b[103;7u"[..],
                &b"\x1b[103:71;6u"[..],
            ),
            (b"\x1b\x1b[F", b"\x1b\x07", b"\x1b[27;6;71~"),
        ] {
            let mut app = session();
            let press = |app: &mut crate::session::App, bytes: &[u8]| {
                for key in Decoder::default().feed(bytes, false) {
                    app.press(key, size);
                }
            };
            press(&mut app, last_user);
            assert_eq!(app.navigation.aligned.as_deref(), Some("msg_user_5"));
            app.press(Key::Home, size);
            assert!(app.transcript.anchor.is_some());
            press(&mut app, last);
            assert!(app.transcript.anchor.is_none());
            assert!(!crate::find::engaged(&app));
            press(&mut app, find);
            assert!(crate::find::engaged(&app));
        }
    }
}
