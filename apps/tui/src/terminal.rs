use std::io;
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

pub(crate) use crate::terminal_text::{safe, safe_multiline};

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
    for line in safe_multiline(text).split('\n') {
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
    ElevatedSubdued,
    Warning,
    Composer,
    Selected,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Hit {
    Change {
        message: String,
        path: Option<String>,
    },
    Toggle {
        message: String,
        part: String,
        target: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LinkSpan {
    pub cols: std::ops::Range<usize>,
    pub url: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum SelectionArea {
    #[default]
    All,
    Text(std::ops::Range<usize>),
    None,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum CopyMeta {
    #[default]
    Normal,
    SoftWrap {
        space: bool,
    },
    TableRow {
        table: u64,
        markdown: std::sync::Arc<str>,
        row: usize,
        rows: usize,
        cells: Vec<std::ops::Range<usize>>,
        continuation: bool,
    },
}

impl CopyMeta {
    pub(crate) fn shifted(&self, offset: usize) -> Self {
        match self {
            Self::TableRow {
                table,
                markdown,
                row,
                rows,
                cells,
                continuation,
            } => Self::TableRow {
                table: *table,
                markdown: markdown.clone(),
                row: *row,
                rows: *rows,
                cells: cells
                    .iter()
                    .map(|cell| cell.start + offset..cell.end + offset)
                    .collect(),
                continuation: *continuation,
            },
            other => other.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Line {
    pub text: String,
    pub ink: Ink,
    pub hit: Option<Hit>,
    pub links: Vec<LinkSpan>,
    pub spans: Vec<(crossterm::style::ContentStyle, String)>,
    pub skill_dollars: Vec<usize>,
    pub selectable: SelectionArea,
    pub copy: CopyMeta,
}

impl Line {
    pub fn new(text: impl Into<String>, ink: Ink) -> Self {
        Self {
            text: text.into(),
            ink,
            hit: None,
            links: Vec::new(),
            spans: Vec::new(),
            skill_dollars: Vec::new(),
            selectable: SelectionArea::All,
            copy: CopyMeta::Normal,
        }
    }
    pub fn action(mut self, hit: Hit) -> Self {
        self.hit = Some(hit);
        self
    }

    pub fn link_at(&self, col: usize) -> Option<&str> {
        self.link_span_at(col).map(|link| link.url.as_str())
    }

    pub fn link_span_at(&self, col: usize) -> Option<&LinkSpan> {
        self.links.iter().find(|link| {
            link.cols.contains(&col) && (self.hit.is_none() || url::Url::parse(&link.url).is_ok())
        })
    }
}

pub(crate) fn allowed_uri(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Ok(parsed) = url::Url::parse(trimmed) {
        return match parsed.scheme() {
            "http" | "https" if parsed.has_host() => Some(parsed.to_string()),
            "mailto" => Some(parsed.to_string()),
            "file" if parsed.to_file_path().is_ok() => Some(parsed.to_string()),
            _ => None,
        };
    }
    is_file_reference(trimmed).then(|| trimmed.to_owned())
}

fn known_file_extension(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "rs" | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "json"
            | "jsonc"
            | "toml"
            | "md"
            | "mdx"
            | "py"
            | "go"
            | "sh"
            | "bash"
            | "zsh"
            | "yml"
            | "yaml"
            | "css"
            | "scss"
            | "html"
            | "htm"
            | "sql"
            | "txt"
            | "lock"
            | "cfg"
            | "ini"
            | "env"
            | "xml"
            | "svg"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "hpp"
            | "java"
            | "kt"
            | "swift"
            | "rb"
            | "php"
            | "proto"
            | "fbs"
            | "nix"
            | "zig"
            | "lua"
            | "vim"
            | "panel"
            | "tsv"
            | "csv"
            | "log"
            | "pdf"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
    )
}

pub(crate) fn split_line_col(token: &str) -> (&str, Option<usize>, Option<usize>) {
    if let Some((rest, last)) = token.rsplit_once(':')
        && let Ok(last) = last.parse::<usize>()
        && last > 0
    {
        if let Some((base, middle)) = rest.rsplit_once(':')
            && let Ok(middle) = middle.parse::<usize>()
            && middle > 0
            && !base.is_empty()
        {
            return (base, Some(middle), Some(last));
        }
        if !rest.is_empty() {
            return (rest, Some(last), None);
        }
    }
    (token, None, None)
}

fn is_file_reference(token: &str) -> bool {
    if token.is_empty() || token.contains("://") || token.starts_with("//") {
        return false;
    }
    let (path, line, _) = split_line_col(token);
    let has_line = line.is_some();
    if path.is_empty() || path == "/" || path == "." || path == ".." {
        return false;
    }
    if path.chars().any(|ch| {
        ch.is_whitespace() || ch.is_control() || matches!(ch, '<' | '>' | '"' | '\'' | '`' | '|')
    }) {
        return false;
    }
    let has_slash = path.contains('/');
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str());
    let has_known_ext = ext.is_some_and(known_file_extension);
    if path.starts_with("./") || path.starts_with("../") {
        let rest = path.trim_start_matches("./").trim_start_matches("../");
        return !rest.is_empty()
            && (has_line || has_known_ext || rest.contains('/') || rest.contains('.'));
    }
    if path.starts_with('/') {
        let segments = path.split('/').filter(|s| !s.is_empty()).count();
        return segments >= 2 && (has_line || has_known_ext || segments >= 3);
    }
    if has_slash {
        let mut parts = path.split('/');
        let first = parts.next().unwrap_or_default();
        if first.is_empty() || !first.chars().any(|ch| ch.is_ascii_alphanumeric()) {
            return false;
        }
        return has_line || has_known_ext;
    }
    has_line && has_known_ext
}

pub(crate) fn scan_uris(text: &str) -> Vec<(std::ops::Range<usize>, String)> {
    const PREFIXES: [&str; 4] = ["https://", "http://", "mailto:", "file://"];
    let mut found: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut cursor = 0;
    while cursor < text.len() {
        let Some((offset, prefix)) = PREFIXES
            .iter()
            .filter_map(|prefix| text[cursor..].find(prefix).map(|at| (at, *prefix)))
            .min_by_key(|(at, _)| *at)
        else {
            break;
        };
        let start = cursor + offset;
        let preceded_by_word = text[..start]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_alphanumeric());
        if preceded_by_word {
            cursor = start + prefix.len();
            continue;
        }
        let mut end = start + prefix.len();
        for (rel, ch) in text[end..].char_indices() {
            if ch.is_whitespace()
                || ch.is_control()
                || matches!(ch, '<' | '>' | '"' | '\'' | '`' | '[' | ']')
            {
                break;
            }
            end = start + prefix.len() + rel + ch.len_utf8();
        }
        while end > start + prefix.len() {
            let candidate = &text[start..end];
            let Some(last) = candidate.chars().next_back() else {
                break;
            };
            let strip = if last == ')' {
                let opens = candidate.bytes().filter(|&b| b == b'(').count();
                let closes = candidate.bytes().filter(|&b| b == b')').count();
                closes > opens
            } else {
                matches!(last, '.' | ',' | ';' | ':' | '!' | '?')
            };
            if !strip {
                break;
            }
            end -= last.len_utf8();
        }
        if let Some(url) = allowed_uri(&text[start..end]) {
            found.push((start..end, url));
            cursor = end;
        } else {
            cursor = start + prefix.len();
        }
    }

    let is_delim = |ch: char| {
        ch.is_whitespace()
            || ch.is_control()
            || matches!(
                ch,
                '<' | '>' | '"' | '\'' | '`' | '[' | ']' | '(' | '{' | '}' | '|'
            )
    };
    let mut idx = 0;
    while idx < text.len() {
        while let Some(ch) = text[idx..].chars().next() {
            if is_delim(ch) {
                idx += ch.len_utf8();
            } else {
                break;
            }
        }
        if idx >= text.len() {
            break;
        }
        let token_start = idx;
        while let Some(ch) = text[idx..].chars().next() {
            if is_delim(ch) {
                break;
            }
            idx += ch.len_utf8();
        }
        let mut token_end = idx;
        while token_end > token_start {
            let candidate = &text[token_start..token_end];
            let Some(last) = candidate.chars().next_back() else {
                break;
            };
            let strip = if last == ')' {
                let opens = candidate.bytes().filter(|&b| b == b'(').count();
                let closes = candidate.bytes().filter(|&b| b == b')').count();
                closes > opens
            } else {
                matches!(last, '.' | ',' | ';' | ':' | '!' | '?')
            };
            if !strip {
                break;
            }
            token_end -= last.len_utf8();
        }
        if token_start < token_end {
            let range = token_start..token_end;
            let overlaps = found
                .iter()
                .any(|(existing, _)| existing.start < range.end && range.start < existing.end);
            if !overlaps {
                let slice = &text[range.clone()];
                if is_file_reference(slice) {
                    found.push((range, slice.to_owned()));
                }
            }
        }
    }
    found.sort_by_key(|(range, _)| range.start);
    found
}

pub(crate) fn highlight_skills(
    line: &mut Line,
    ranges: Vec<(std::ops::Range<usize>, bool)>,
    inset: usize,
    width: usize,
) {
    if ranges.is_empty() {
        return;
    }
    let mut cells = cells(line, width);
    for (range, first) in ranges {
        for (style, _) in cells
            .iter_mut()
            .take(inset.saturating_add(range.end))
            .skip(inset.saturating_add(range.start))
        {
            style.foreground_color = Some(crate::chrome::INFO);
        }
        let column = inset.saturating_add(range.start);
        if first
            && let Some((_, value)) = cells.get_mut(column)
            && value == "$"
        {
            *value = "★".into();
            line.skill_dollars.push(column);
        }
    }
    line.spans = cells;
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

pub(crate) use crate::composer_editor::Editor;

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
    CtrlCPress,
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
    MouseMove { col: usize, row: usize },
    ThemeMode(bool),
    Focus(bool),
    Tab,
    BackTab,
    Function(u8, bool),
    Chord(String, Mods),
    Repeat(Box<Key>),
}

impl Key {
    pub(crate) fn into_key(self) -> Self {
        match self {
            Self::Repeat(key) => *key,
            key => key,
        }
    }

    pub(crate) fn is_newline_stroke(&self) -> bool {
        matches!(self, Self::Ctrl('j'))
            || matches!(self, Self::Chord(name, mods) if name == "return"
                && [Mods::SHIFT, Mods::CTRL, Mods::ALT].contains(mods))
    }

    pub(crate) fn semantic_newline(self) -> Self {
        if self.is_newline_stroke() {
            Self::Newline
        } else {
            self
        }
    }

    pub(crate) fn stroke(&self) -> Option<(String, Mods)> {
        let named = |name: &str| Some((name.to_owned(), Mods::NONE));
        match self {
            Key::Char(' ') => named("space"),
            Key::Char(letter) if letter.is_ascii_uppercase() => {
                Some((letter.to_ascii_lowercase().to_string(), Mods::SHIFT))
            }
            Key::Char(letter) => Some((letter.to_string(), Mods::NONE)),
            Key::Ctrl(letter) => Some((letter.to_string(), Mods::CTRL)),
            Key::CtrlCPress => Some(("c".to_owned(), Mods::CTRL)),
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
            Key::Repeat(key) => key.stroke(),
            Key::Paste(_)
            | Key::Newline
            | Key::Wheel { .. }
            | Key::Click { .. }
            | Key::MouseDown { .. }
            | Key::MouseDrag { .. }
            | Key::MouseMove { .. }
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
        (35, b'M') => Some(Key::MouseMove { col, row }),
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

fn escape(raw: &[u8], expired: bool, key_events: &mut bool) -> Scan {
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
        b'[' | b'O' => sequence(raw, expired, key_events),
        0x1b => match raw.get(2) {
            Some(b'[' | b'O') => {
                let mut nested_events = *key_events;
                match sequence(&raw[1..], expired, &mut nested_events) {
                    Scan::Read(length, key) => Scan::Read(
                        length + 1,
                        key.and_then(|key| key.stroke())
                            .and_then(|(name, mods)| chord(&name, Mods { alt: true, ..mods })),
                    ),
                    scan => scan,
                }
            }
            None if !expired => Scan::Wait,
            _ => Scan::Read(1, Some(Key::Escape)),
        },
        b'\r' | b'\n' => Scan::Read(2, chord("return", Mods::ALT)),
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

fn sequence(raw: &[u8], expired: bool, key_events: &mut bool) -> Scan {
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
    } else if csi && last == b'u' && raw[2] == b'?' {
        if let Ok(flags) = std::str::from_utf8(&raw[3..end - 1])
            .unwrap_or_default()
            .parse::<u32>()
        {
            *key_events = flags & 2 != 0;
        }
        None
    } else if csi && last == b'n' && &raw[2..end - 1] == b"?997;1" {
        Some(Key::ThemeMode(false))
    } else if csi && last == b'n' && &raw[2..end - 1] == b"?997;2" {
        Some(Key::ThemeMode(true))
    } else {
        std::str::from_utf8(&raw[2..end - 1])
            .ok()
            .and_then(|params| {
                if csi {
                    control_sequence(params, last, key_events)
                } else {
                    single_shift(params, last)
                }
            })
    };
    Scan::Read(end, key)
}

fn control_sequence(params: &str, last: u8, key_events: &mut bool) -> Option<Key> {
    let fields = params.split(';').collect::<Vec<_>>();
    let field = fields.get(1).copied().unwrap_or_default();
    let (mask, event) = field
        .split_once(':')
        .map_or((field, None), |(mask, event)| (mask, Some(event)));
    let key = match last {
        b'u' => kitty_event(&fields, mask, event, key_events),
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
                chord(
                    "tab",
                    Mods {
                        shift: true,
                        ..mods
                    },
                )
            } else {
                chord(arrow(last)?, mods)
            }
        }
    }?;
    Some(if event == Some("2") {
        Key::Repeat(Box::new(key))
    } else {
        key
    })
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

fn kitty_event(
    fields: &[&str],
    mask: &str,
    event: Option<&str>,
    key_events: &mut bool,
) -> Option<Key> {
    let key = kitty(fields, modifiers(mask)?)?;
    if key == Key::Ctrl('c') {
        match event {
            Some("1") => return Some(Key::CtrlCPress),
            Some("2" | "3") => {
                // A reported repeat or release also proves this input reports event types.
                *key_events = true;
                return None;
            }
            None if *key_events => return Some(Key::CtrlCPress),
            _ => {}
        }
    }
    match event {
        None | Some("1" | "2") => Some(key),
        _ => None,
    }
}

fn kitty(fields: &[&str], mods: Mods) -> Option<Key> {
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
    key_events: bool,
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
                match escape(&self.raw, expired, &mut self.key_events) {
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
                    b'\n' => Some(Key::Ctrl('j')),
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
                            .filter(|ch| {
                                !ch.is_control() && !crate::terminal_text::BIDI.contains(ch)
                            })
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
const MODES_ON: &[u8] = b"\x1b[?2004h\x1b[?1004h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h\x1b[?2031h\x1b[?996n\x1b[>7u\x1b[?u\x1b[>4;1m";
#[cfg(unix)]
const MODES_OFF: &[u8] =
    b"\x1b[>4;0m\x1b[<u\x1b[?2031l\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?1004l\x1b[?2004l";

#[cfg(unix)]
pub(crate) const FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_millis(35);
#[cfg(unix)]
const INPUT_FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

#[cfg(unix)]
pub(crate) struct Event {
    pub tick: bool,
    pub keys: Vec<Key>,
}

#[cfg(unix)]
async fn wait_until(deadline: Option<std::time::Instant>) {
    match deadline {
        Some(deadline) => compio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(unix)]
#[derive(Default)]
struct PaintClock {
    last: Option<std::time::Instant>,
    requested: Option<std::time::Instant>,
    pending: bool,
    interactive: bool,
}

#[cfg(unix)]
impl PaintClock {
    fn request(&mut self, now: std::time::Instant) -> bool {
        self.pending = self.next().is_some_and(|next| now < next);
        if self.pending {
            return false;
        }
        self.requested = Some(now);
        self.interactive = false;
        true
    }

    fn presented(&mut self, changed: bool) {
        if let Some(requested) = self.requested.take()
            && changed
        {
            self.last = Some(requested);
        }
    }

    fn input(&mut self, keys: &[Key]) {
        self.interactive |= keys
            .iter()
            .any(|key| !matches!(key, Key::Wheel { .. } | Key::Focus(_) | Key::ThemeMode(_)));
    }

    fn next(&self) -> Option<std::time::Instant> {
        self.last.map(|last| {
            last + if self.interactive {
                INPUT_FRAME_INTERVAL
            } else {
                FRAME_INTERVAL
            }
        })
    }

    fn deadline(&self) -> Option<std::time::Instant> {
        self.next().filter(|_| self.pending)
    }
}

#[cfg(unix)]
struct Input {
    tty: compio::runtime::fd::PollFd<std::fs::File>,
    decoder: Decoder,
    last_byte: std::time::Instant,
}

#[cfg(unix)]
impl Input {
    fn open(inherited: std::os::fd::BorrowedFd<'_>) -> io::Result<Self> {
        use std::os::{
            fd::AsRawFd as _,
            unix::{
                ffi::OsStrExt as _,
                fs::{MetadataExt as _, OpenOptionsExt as _},
            },
        };
        let mut name = [0; libc::PATH_MAX as usize];
        let error =
            unsafe { libc::ttyname_r(inherited.as_raw_fd(), name.as_mut_ptr(), name.len()) };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
        let tty = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_NOFOLLOW)
            .open(std::ffi::OsStr::from_bytes(name.to_bytes()))?;
        let actual = tty.metadata()?;
        let expected = std::fs::File::from(inherited.try_clone_to_owned()?).metadata()?;
        if (actual.dev(), actual.ino(), actual.rdev())
            != (expected.dev(), expected.ino(), expected.rdev())
        {
            return Err(io::Error::other(
                "the reopened input is not the inherited terminal",
            ));
        }
        Ok(Self {
            tty: compio::runtime::fd::PollFd::new(tty)?,
            decoder: Decoder::default(),
            last_byte: std::time::Instant::now(),
        })
    }

    async fn next(&mut self) -> io::Result<Vec<Key>> {
        use futures_util::{FutureExt as _, select_biased};
        let mut bytes = [0; 8192];
        loop {
            let deadline = (self.decoder.paste.is_none()
                && self.decoder.raw.first() == Some(&0x1b))
            .then(|| self.last_byte + std::time::Duration::from_millis(55));
            let keys = select_biased! {
                length = self.read(&mut bytes).fuse() => {
                    self.last_byte = std::time::Instant::now();
                    self.decoder.feed(&bytes[..length?], false)
                }
                _ = wait_until(deadline).fuse() => self.decoder.feed(&[], true),
            };
            if !keys.is_empty() {
                return Ok(keys);
            }
        }
    }

    async fn read(&self, bytes: &mut [u8]) -> io::Result<usize> {
        use std::io::Read as _;
        loop {
            match (&*self.tty).read(bytes) {
                Ok(0) => break,
                Ok(n) => return Ok(n),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.tty.read_ready().await?;
                }
                Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "terminal input closed",
        ))
    }
}

pub(crate) fn render_screen(target: &mut ratatui::Frame<'_>, source: &Frame, monochrome: bool) {
    use ratatui::{
        layout::{Constraint, Layout},
        style::{Modifier, Style},
        text::{Line as TextLine, Span},
        widgets::Paragraph,
    };
    use ratatui_crossterm::FromCrossterm as _;
    let area = target.area();
    let rows = Layout::vertical(vec![Constraint::Length(1); source.lines.len()]).split(area);
    for (line, row) in source.lines.iter().zip(rows.iter()) {
        let (fg, bg) = colors(line.ink);
        let mut base = Style::default();
        if !monochrome {
            base = base
                .fg(ratatui::style::Color::from_crossterm(fg))
                .bg(ratatui::style::Color::from_crossterm(bg));
        }
        let spans = if line.spans.is_empty() {
            let style = if matches!(line.ink, Ink::Primary | Ink::Chrome | Ink::Selected) {
                base.add_modifier(Modifier::BOLD)
            } else {
                base
            };
            vec![Span::styled(safe(&line.text), style)]
        } else {
            line.spans
                .iter()
                .map(|(style, text)| {
                    let mut style = *style;
                    if monochrome {
                        style.foreground_color = None;
                        style.background_color = None;
                        style.underline_color = None;
                    }
                    Span::styled(safe(text), base.patch(Style::from_crossterm(style)))
                })
                .collect()
        };
        target.render_widget(Paragraph::new(TextLine::from(spans)).style(base), *row);
    }
    if let Some((column, row)) = source.cursor
        && column < area.width
        && row < area.height
    {
        target.set_cursor_position((area.x + column, area.y + row));
    }
}

#[cfg(unix)]
const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
#[cfg(unix)]
const SYNC_END: &[u8] = b"\x1b[?2026l";

#[cfg(unix)]
trait FrameBackend: ratatui::backend::Backend {
    fn begin_frame(&mut self) {}
    fn finish_frame(&mut self) -> Result<(), Self::Error> {
        self.flush()
    }
    fn abort_frame(&mut self) {}
}

#[cfg(all(unix, test))]
impl FrameBackend for ratatui::backend::TestBackend {}

#[cfg(unix)]
struct SyncBackend<W: io::Write> {
    output: W,
    buffer: Vec<u8>,
    syncing: bool,
}

#[cfg(unix)]
impl<W: io::Write> SyncBackend<W> {
    fn new(output: W) -> Self {
        Self {
            output,
            buffer: Vec::new(),
            syncing: false,
        }
    }

    fn drain_output(&mut self) -> io::Result<()> {
        if !self.buffer.is_empty() {
            let result = self.output.write_all(&self.buffer);
            self.buffer.clear();
            result?;
        }
        self.output.flush()
    }

    fn flush_if_unbuffered(&mut self) -> io::Result<()> {
        if self.syncing {
            Ok(())
        } else {
            self.drain_output()
        }
    }
}

#[cfg(unix)]
impl<W: io::Write> FrameBackend for SyncBackend<W> {
    fn begin_frame(&mut self) {
        self.buffer.clear();
        self.buffer.extend_from_slice(SYNC_BEGIN);
        self.syncing = true;
    }

    fn finish_frame(&mut self) -> io::Result<()> {
        self.syncing = false;
        self.buffer.extend_from_slice(SYNC_END);
        let result = self
            .output
            .write_all(&self.buffer)
            .and_then(|()| self.output.flush());
        self.buffer.clear();
        result
    }

    fn abort_frame(&mut self) {
        self.syncing = false;
        self.buffer.clear();
    }
}

#[cfg(unix)]
impl<W: io::Write> ratatui::backend::Backend for SyncBackend<W> {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
    {
        ratatui_crossterm::CrosstermBackend::new(&mut self.buffer).draw(content)
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        ratatui_crossterm::CrosstermBackend::new(&mut self.buffer).append_lines(n)?;
        self.flush_if_unbuffered()
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        ratatui_crossterm::CrosstermBackend::new(&mut self.buffer).hide_cursor()?;
        self.flush_if_unbuffered()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        ratatui_crossterm::CrosstermBackend::new(&mut self.buffer).show_cursor()?;
        self.flush_if_unbuffered()
    }

    fn get_cursor_position(&mut self) -> io::Result<ratatui::layout::Position> {
        self.drain_output()?;
        ratatui_crossterm::CrosstermBackend::new(&mut self.output).get_cursor_position()
    }

    fn set_cursor_position<P: Into<ratatui::layout::Position>>(
        &mut self,
        position: P,
    ) -> io::Result<()> {
        ratatui_crossterm::CrosstermBackend::new(&mut self.buffer).set_cursor_position(position)?;
        self.flush_if_unbuffered()
    }

    fn clear(&mut self) -> io::Result<()> {
        self.clear_region(ratatui::backend::ClearType::All)
    }

    fn clear_region(&mut self, clear_type: ratatui::backend::ClearType) -> io::Result<()> {
        ratatui_crossterm::CrosstermBackend::new(&mut self.buffer).clear_region(clear_type)?;
        self.flush_if_unbuffered()
    }

    fn size(&self) -> io::Result<ratatui::layout::Size> {
        ratatui_crossterm::CrosstermBackend::new(io::sink()).size()
    }

    fn window_size(&mut self) -> io::Result<ratatui::backend::WindowSize> {
        ratatui_crossterm::CrosstermBackend::new(&mut self.output).window_size()
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_if_unbuffered()
    }
}

#[cfg(unix)]
struct Screen<B: FrameBackend> {
    terminal: ratatui::Terminal<B>,
    frame: Option<Frame>,
    monochrome: bool,
}

#[cfg(unix)]
impl<B: FrameBackend> Screen<B> {
    fn draw(&mut self, frame: Frame) -> Result<bool, B::Error> {
        if self.frame.as_ref() == Some(&frame) {
            return Ok(false);
        }
        self.terminal.backend_mut().begin_frame();
        match self.paint(&frame) {
            Ok(()) => {
                self.terminal.backend_mut().finish_frame()?;
                self.frame = Some(frame);
                Ok(true)
            }
            Err(error) => {
                self.terminal.backend_mut().abort_frame();
                Err(error)
            }
        }
    }

    fn paint(&mut self, frame: &Frame) -> Result<(), B::Error> {
        self.terminal.hide_cursor()?;
        self.terminal.autoresize()?;
        let cursor = {
            let mut target = self.terminal.get_frame();
            let area = target.area();
            render_screen(&mut target, frame, self.monochrome);
            frame
                .cursor
                .filter(|&(column, row)| column < area.width && row < area.height)
                .map(|(column, row)| ratatui::layout::Position::new(area.x + column, area.y + row))
        };
        self.terminal.flush()?;
        if let Some(position) = cursor {
            self.terminal.set_cursor_position(position)?;
            self.terminal.show_cursor()?;
        }
        self.terminal.swap_buffers();
        Ok(())
    }

    fn clear(&mut self) -> Result<(), B::Error> {
        self.terminal.clear()?;
        self.frame = None;
        Ok(())
    }
}

#[cfg(unix)]
pub(crate) struct Terminal {
    stdout: io::Stdout,
    screen: Screen<SyncBackend<io::Stdout>>,
    input: Input,
    paint_clock: PaintClock,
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
        use std::{io::Write as _, os::fd::AsFd as _};
        let input = Input::open(io::stdin().as_fd())?;
        let screen = Screen {
            terminal: ratatui::Terminal::new(SyncBackend::new(io::stdout()))?,
            frame: None,
            monochrome: std::env::var_os("NO_COLOR").is_some(),
        };
        terminal::enable_raw_mode()?;
        let mut owner = Self {
            stdout: io::stdout(),
            screen,
            input,
            paint_clock: PaintClock::default(),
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

    pub async fn event(&mut self, ticks: &mut compio::time::Interval) -> io::Result<Event> {
        use futures_util::{FutureExt as _, select_biased};
        let paint_deadline = self.paint_clock.deadline();
        select_biased! {
            keys = self.input.next().fuse() => {
                let mut keys = keys?;
                for _ in 0..32 {
                    let Some(next) = self.input.next().now_or_never() else { break };
                    keys.extend(next?);
                }
                self.paint_clock.input(&keys);
                Ok(Event { keys, tick: ticks.tick().now_or_never().is_some() })
            },
            _ = ticks.tick().fuse() => Ok(Event { tick: true, keys: Vec::new() }),
            _ = wait_until(paint_deadline).fuse() => {
                self.paint_clock.pending = false;
                Ok(Event { tick: false, keys: Vec::new() })
            }
        }
    }

    pub fn paint_due(&mut self) -> bool {
        self.paint_clock.request(std::time::Instant::now())
    }

    pub fn draw(&mut self, frame: Frame) -> io::Result<()> {
        let changed = self.screen.draw(frame)?;
        self.paint_clock.presented(changed);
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
                b"\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h"
            } else {
                b"\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l"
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
        self.input.decoder.key_events = false;
        self.stdout.write_all(MODES_ON)?;
        let mouse = self.mouse;
        self.mouse = true;
        self.mouse(mouse)?;
        self.stdout.flush()?;
        self.screen.clear()?;
        self.paint_clock = PaintClock::default();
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
        Ink::ElevatedSubdued => (rgb(152, 162, 179), rgb(29, 33, 40)),
        Ink::Warning => (rgb(240, 190, 98), background),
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
    fn transcript_links_include_file_references_and_skip_prose() {
        let text = "See apps/tui/src/view.rs:42:7, ./README.md and file:///tmp/notes.txt or https://example.test/a. Also e.g. 1.2.3 and/or v2.";
        let found = scan_uris(text)
            .into_iter()
            .map(|(range, target)| (text[range].to_owned(), target))
            .collect::<Vec<_>>();
        assert_eq!(
            found,
            vec![
                (
                    "apps/tui/src/view.rs:42:7".to_owned(),
                    "apps/tui/src/view.rs:42:7".to_owned()
                ),
                ("./README.md".to_owned(), "./README.md".to_owned()),
                (
                    "file:///tmp/notes.txt".to_owned(),
                    "file:///tmp/notes.txt".to_owned()
                ),
                (
                    "https://example.test/a".to_owned(),
                    "https://example.test/a".to_owned()
                ),
            ]
        );
        assert_eq!(allowed_uri("src/lib.rs:3").as_deref(), Some("src/lib.rs:3"));
        assert_eq!(allowed_uri("javascript:alert(1)"), None);
        assert_eq!(allowed_uri("rm -rf /"), None);
    }

    #[cfg(unix)]
    #[test]
    fn ratatui_screen_preserves_cells_cursor_and_resize() {
        let backend = ratatui::backend::TestBackend::new(8, 2);
        let mut screen = Screen {
            terminal: ratatui::Terminal::new(backend).unwrap(),
            frame: None,
            monochrome: false,
        };
        let frame = Frame {
            width: 8,
            lines: vec![
                Line::new("A界B", Ink::Normal),
                Line::new("next", Ink::Chrome),
            ],
            cursor: Some((3, 1)),
        };
        assert!(screen.draw(frame.clone()).unwrap());
        let backend = screen.terminal.backend();
        assert_eq!(backend.buffer()[(0, 0)].symbol(), "A");
        assert_eq!(backend.buffer()[(1, 0)].symbol(), "界");
        assert_eq!(backend.buffer()[(3, 0)].symbol(), "B");
        assert!(backend.cursor_visible());
        assert_eq!(
            backend.cursor_position(),
            ratatui::layout::Position::new(3, 1)
        );
        assert!(!screen.draw(frame).unwrap());
        screen.terminal.backend_mut().resize(5, 3);
        let resized = Frame {
            width: 5,
            lines: vec![Line::new("short", Ink::Normal)],
            cursor: None,
        };
        assert!(screen.draw(resized.clone()).unwrap());
        assert_eq!(screen.terminal.backend().buffer()[(4, 0)].symbol(), "t");
        assert!(!screen.terminal.backend().cursor_visible());
        screen.clear().unwrap();
        assert!(screen.draw(resized).unwrap());
        assert_eq!(screen.terminal.backend().buffer()[(4, 0)].symbol(), "t");
    }

    #[cfg(unix)]
    #[test]
    fn ratatui_crossterm_screen_emits_no_output_for_unchanged_frame() {
        let mut output = Vec::new();
        {
            let backend = SyncBackend::new(&mut output);
            let terminal = ratatui::Terminal::with_options(
                backend,
                ratatui::TerminalOptions {
                    viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 8, 2)),
                },
            )
            .unwrap();
            let mut screen = Screen {
                terminal,
                frame: None,
                monochrome: false,
            };
            let frame = Frame {
                width: 8,
                lines: vec![Line::new("A界B", Ink::Normal)],
                cursor: None,
            };
            assert!(screen.draw(frame.clone()).unwrap());
            let after_first = screen.terminal.backend().output.len();
            assert!(!screen.draw(frame).unwrap());
            assert_eq!(screen.terminal.backend().output.len(), after_first);
        }
        let mut parser = vt100::Parser::new(2, 8, 0);
        parser.process(&output);
        assert_eq!(parser.screen().cell(0, 0).unwrap().contents(), "A");
        assert_eq!(parser.screen().cell(0, 1).unwrap().contents(), "界");
        assert_eq!(parser.screen().cell(0, 3).unwrap().contents(), "B");
    }

    #[cfg(unix)]
    #[test]
    fn spinner_redraw_hides_cursor_and_flushes_synchronized_frame() {
        use std::{cell::RefCell, rc::Rc};

        #[derive(Default)]
        struct FlushState {
            pending: Vec<u8>,
            flushes: Vec<Vec<u8>>,
        }

        #[derive(Clone, Default)]
        struct FlushLog(Rc<RefCell<FlushState>>);

        impl FlushLog {
            fn take(&self) -> Vec<Vec<u8>> {
                std::mem::take(&mut self.0.borrow_mut().flushes)
            }
        }

        impl io::Write for FlushLog {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.borrow_mut().pending.extend_from_slice(buf);
                Ok(buf.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                let mut state = self.0.borrow_mut();
                if !state.pending.is_empty() {
                    let chunk = std::mem::take(&mut state.pending);
                    state.flushes.push(chunk);
                }
                Ok(())
            }
        }

        let log = FlushLog::default();
        let frame_with = |glyph: &str, cursor: Option<(u16, u16)>| Frame {
            width: 16,
            lines: vec![
                Line::new(format!("   ..{glyph}    shell"), Ink::Normal),
                Line::new("   draft", Ink::Composer),
            ],
            cursor,
        };
        let first_flushes;
        let second_flushes;
        let hidden_flushes;
        {
            let backend = SyncBackend::new(log.clone());
            let terminal = ratatui::Terminal::with_options(
                backend,
                ratatui::TerminalOptions {
                    viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 16, 2)),
                },
            )
            .unwrap();
            let mut screen = Screen {
                terminal,
                frame: None,
                monochrome: false,
            };
            assert!(screen.draw(frame_with("⠋", Some((8, 1)))).unwrap());
            first_flushes = log.take();
            assert!(screen.draw(frame_with("⠙", Some((8, 1)))).unwrap());
            second_flushes = log.take();
            assert!(screen.draw(frame_with("⠸", None)).unwrap());
            hidden_flushes = log.take();
        }

        let mut parser = vt100::Parser::new(2, 16, 0);
        for chunk in &first_flushes {
            parser.process(chunk);
        }
        assert_eq!(parser.screen().cell(0, 5).unwrap().contents(), "⠋");
        assert!(!parser.screen().hide_cursor());
        assert_eq!(parser.screen().cursor_position(), (1, 8));

        assert_eq!(
            second_flushes.len(),
            1,
            "spinner redraw must flush atomically in one write, got {} flushes",
            second_flushes.len()
        );
        let chunk = &second_flushes[0];
        assert!(chunk.starts_with(b"\x1b[?2026h"));
        assert!(chunk.ends_with(b"\x1b[?2026l"));
        let hide_at = chunk
            .windows(6)
            .position(|window| window == b"\x1b[?25l")
            .expect("spinner redraw must hide hardware cursor before writing cells");
        let glyph_bytes = "⠙".as_bytes();
        let glyph_at = chunk
            .windows(glyph_bytes.len())
            .position(|window| window == glyph_bytes)
            .expect("spinner redraw must write updated glyph");
        let show_at = chunk
            .windows(6)
            .position(|window| window == b"\x1b[?25h")
            .expect("spinner redraw must restore visible composer cursor");
        assert!(
            hide_at < glyph_at,
            "cursor must be hidden before drawing spinner cell"
        );
        assert!(
            glyph_at < show_at,
            "cursor must remain hidden while drawing spinner cell"
        );
        for byte in chunk {
            parser.process(&[*byte]);
            if !parser.screen().hide_cursor() {
                assert_eq!(
                    parser.screen().cursor_position(),
                    (1, 8),
                    "visible hardware cursor strayed away from composer during spinner redraw"
                );
            }
        }
        assert_eq!(parser.screen().cell(0, 5).unwrap().contents(), "⠙");
        assert!(!parser.screen().hide_cursor());
        assert_eq!(parser.screen().cursor_position(), (1, 8));

        assert_eq!(hidden_flushes.len(), 1);
        assert!(hidden_flushes[0].starts_with(b"\x1b[?2026h"));
        assert!(hidden_flushes[0].ends_with(b"\x1b[?2026l"));
        assert!(
            !hidden_flushes[0]
                .windows(6)
                .any(|window| window == b"\x1b[?25h"),
            "hidden-cursor frame must not show the cursor"
        );
        for byte in &hidden_flushes[0] {
            parser.process(&[*byte]);
            if !parser.screen().hide_cursor() {
                assert_eq!(
                    parser.screen().cursor_position(),
                    (1, 8),
                    "visible hardware cursor strayed while hiding cursor"
                );
            }
        }
        assert!(parser.screen().hide_cursor());
        assert_eq!(parser.screen().cell(0, 5).unwrap().contents(), "⠸");
    }

    #[cfg(unix)]
    #[compio::test]
    async fn terminal_input_wakes_without_a_frame_tick_and_keeps_packet_order() -> io::Result<()> {
        use std::{
            io::Write as _,
            os::fd::{AsFd as _, AsRawFd as _, FromRawFd as _},
        };
        let (mut master, mut slave) = (-1, -1);
        if unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut master = unsafe { std::fs::File::from_raw_fd(master) };
        let slave = unsafe { std::fs::File::from_raw_fd(slave) };
        let mut settings = std::mem::MaybeUninit::<libc::termios>::uninit();
        if unsafe { libc::tcgetattr(slave.as_raw_fd(), settings.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut settings = unsafe { settings.assume_init() };
        unsafe { libc::cfmakeraw(&mut settings) };
        if unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &settings) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let bound = std::time::Duration::from_secs(1);
        let mut input = Input::open(slave.as_fd())?;
        let flags = unsafe { libc::fcntl(slave.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0 && flags & libc::O_NONBLOCK == 0);

        let timed_out = |_| io::Error::from(io::ErrorKind::TimedOut);
        master.write_all(b"a\x1b[<64;4;8M\x1b[20")?;
        let keys = compio::time::timeout(bound, input.next())
            .await
            .map_err(timed_out)??;
        assert!(matches!(
            keys.as_slice(),
            [
                Key::Char('a'),
                Key::Wheel {
                    up: true,
                    col: 3,
                    row: 7
                }
            ]
        ));
        master.write_all(b"0~\x03paste\x1b[201~b\x1b")?;
        let keys = compio::time::timeout(bound, input.next())
            .await
            .map_err(timed_out)??;
        assert!(
            matches!(keys.as_slice(), [Key::Paste(text), Key::Char('b')] if text == "\x03paste")
        );
        assert!(matches!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)??
                .as_slice(),
            [Key::Escape]
        ));

        // Real raw PTY packets keep legacy ETX and XTerm streams unverified.
        master.write_all(b"\x03\x03\x1b[27;5;99~")?;
        assert_eq!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)??,
            [Key::Ctrl('c'), Key::Ctrl('c'), Key::Ctrl('c')]
        );
        // A Kitty query reply establishes that omitted event types mean Press.
        master.write_all(b"\x1b[?7u\x1b[99;5u\x1b[99;5:2u\x1b[99;5:2u")?;
        assert_eq!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)??,
            [Key::CtrlCPress]
        );
        master.write_all(b"\x1b[99;5:3u\x1b[99;5u")?;
        assert_eq!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)??,
            [Key::CtrlCPress]
        );

        master.write_all(b"\x1b[O\x1b[I")?;
        assert_eq!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)??,
            [Key::Focus(false), Key::Focus(true)]
        );

        drop(master);
        assert_eq!(
            compio::time::timeout(bound, input.next())
                .await
                .map_err(timed_out)?
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn unchanged_frame_does_not_delay_next_wheel_paint() {
        let mut clock = PaintClock::default();
        let mut screen = Screen {
            terminal: ratatui::Terminal::new(ratatui::backend::TestBackend::new(8, 2)).unwrap(),
            frame: None,
            monochrome: false,
        };
        let frame = Frame {
            width: 8,
            lines: vec![Line::new("first", Ink::Normal)],
            cursor: None,
        };
        let start = std::time::Instant::now();
        assert!(clock.request(start));
        let changed = screen.draw(frame.clone()).unwrap();
        assert!(changed);
        clock.presented(changed);
        assert!(clock.request(start + FRAME_INTERVAL));
        let changed = screen.draw(frame).unwrap();
        assert!(!changed);
        clock.presented(changed);
        clock.input(&[Key::Wheel {
            up: false,
            row: 0,
            col: 0,
        }]);
        let wheel_time = start + FRAME_INTERVAL + std::time::Duration::from_millis(1);
        assert!(clock.request(wheel_time));
        let changed = screen
            .draw(Frame {
                width: 8,
                lines: vec![Line::new("second", Ink::Normal)],
                cursor: None,
            })
            .unwrap();
        assert!(changed);
        clock.presented(changed);
        assert!(!clock.request(wheel_time + std::time::Duration::from_millis(1)));
        assert_eq!(clock.deadline(), Some(wheel_time + FRAME_INTERVAL));
    }

    #[cfg(unix)]
    #[test]
    fn paint_clock_coalesces_input_without_delaying_the_first_frame() {
        let mut clock = PaintClock::default();
        let start = std::time::Instant::now();
        assert!(clock.request(start));
        clock.presented(true);
        assert!(clock.deadline().is_none());
        let deadline = start + FRAME_INTERVAL;
        assert!(!clock.request(start));
        assert!(!clock.request(deadline - std::time::Duration::from_millis(1)));
        assert_eq!(clock.deadline(), Some(deadline));
        clock.input(&[Key::Wheel {
            up: true,
            row: 0,
            col: 0,
        }]);
        assert_eq!(clock.deadline(), Some(deadline));
        clock.input(&[Key::Char('a')]);
        let interactive = start + INPUT_FRAME_INTERVAL;
        assert_eq!(clock.deadline(), Some(interactive));
        assert!(!clock.request(interactive - std::time::Duration::from_millis(1)));
        assert!(clock.request(interactive));
        clock.presented(true);
        assert!(clock.deadline().is_none());
    }

    #[test]
    fn editor_file_mention_tracks_utf16_offsets_and_uri() {
        let mut editor = Editor::default();
        editor.insert("😀 ");
        editor.reference("/repo/src/a.rs", "/repo", 3, 5);
        assert_eq!(editor.text(), "😀 @src/a.rs#3-5 ");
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
        assert_eq!(editor.text(), "before@a.rs#2 after");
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
        assert_eq!(editor.text(), "first\nXhello world\nlast");
        editor.edit(Key::Ctrl('e'));
        editor.edit(Key::Ctrl('w'));
        assert_eq!(editor.text(), "first\nXhello \nlast");
        editor.edit(Key::Ctrl('a'));
        editor.edit(Key::Ctrl('k'));
        assert_eq!(editor.text(), "first\n\nlast");
        editor.insert("a\u{2003}é");
        editor.edit(Key::Ctrl('w'));
        assert_eq!(editor.text(), "first\na\u{2003}\nlast");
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
        assert_eq!(editor.text(), "/interrupt\n\\u{3}");
    }

    #[test]
    fn compact_paste_keeps_unicode_and_surrounding_edits() {
        let mut editor = Editor::default();
        editor.insert("前");
        editor.paste("\nα\nβ\nγ\n".into(), true);
        editor.insert("後");
        assert_eq!(editor.text(), "前\nα\nβ\nγ\n後");
        let (lines, _) = editor.view(80, 5);
        assert_eq!(lines, vec!["前[Pasted ~3 lines]後"]);
        editor.edit(Key::Left);
        editor.edit(Key::Backspace);
        assert_eq!(editor.text(), "前後");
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
        assert_eq!(editor.text(), "first\n界");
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
        assert_eq!(
            decode(b"\x1b[27;2;13~"),
            [Key::Chord("return".into(), Mods::SHIFT)]
        );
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
        assert_eq!(decode(b"\x1b\r"), [Key::Chord("return".into(), Mods::ALT)]);
        let mut decoder = Decoder::default();
        assert!(decoder.feed(b"\x1b", false).is_empty());
        assert_eq!(decoder.feed(b"", true), [Key::Escape]);
        assert!(decoder.feed(b"\x1b\x1b", false).is_empty());
        assert_eq!(decoder.feed(b"", true), [Key::Escape, Key::Escape]);
    }

    #[test]
    fn ctrl_c_press_requires_kitty_proof_and_ignores_autorepeat() {
        let mut decoder = Decoder::default();
        assert_eq!(
            decoder.feed(b"\x03\x1b[99;5u", true),
            [Key::Ctrl('c'), Key::Ctrl('c')]
        );
        assert_eq!(decoder.feed(b"\x1b[99;5:1u", true), [Key::CtrlCPress]);
        assert!(decoder.feed(b"\x1b[99;5:2u", true).is_empty());
        assert_eq!(decoder.feed(b"\x1b[99;5u", true), [Key::CtrlCPress]);
        assert_eq!(decoder.feed(b"\x1b[?5u\x1b[99;5u", true), [Key::Ctrl('c')]);
        assert!(decoder.feed(b"\x1b[99;5:3u", true).is_empty());
        assert_eq!(
            decoder.feed(b"\x1b[99;5u\x03", true),
            [Key::CtrlCPress, Key::Ctrl('c')]
        );
        assert_eq!(
            decoder.feed(b"\x1b[97;1:2u", true),
            [Key::Repeat(Box::new(Key::Char('a')))]
        );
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
            let key = stroke(name);
            let key = if bytes.windows(2).any(|window| window == b":2") {
                Key::Repeat(Box::new(key))
            } else {
                key
            };
            assert_eq!(decode(bytes), [key], "{name}");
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
            (b"\x1b[13;2u", Key::Chord("return".into(), Mods::SHIFT)),
            (b"\x1b[13;3u", Key::Chord("return".into(), Mods::ALT)),
            (b"\x1b[13;5u", Key::Chord("return".into(), Mods::CTRL)),
            (b"\x1b[106;5u", Key::Ctrl('j')),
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
    fn terminal_modes_negotiate_key_events_and_restore_in_reverse() {
        let modes = [
            ("\x1b[?2004h", "\x1b[?2004l"),
            ("\x1b[?1004h", "\x1b[?1004l"),
            ("\x1b[?1000h", "\x1b[?1000l"),
            ("\x1b[?1002h", "\x1b[?1002l"),
            ("\x1b[?1003h", "\x1b[?1003l"),
            ("\x1b[?1006h", "\x1b[?1006l"),
            ("\x1b[?2031h", "\x1b[?2031l"),
            ("\x1b[>7u\x1b[?u", "\x1b[<u"),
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
