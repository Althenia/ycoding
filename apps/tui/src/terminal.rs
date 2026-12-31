use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

pub(crate) use crate::terminal_text::{safe, safe_multiline};

pub(crate) fn cell_width(text: &str) -> usize {
    if text.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
        return text.len();
    }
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

pub(crate) fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::<String>::new();
    for word in safe(text).split_whitespace() {
        match lines.last_mut() {
            Some(line) if cell_width(line) + 1 + cell_width(word) <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.extend(wrap(word, width)),
        }
    }
    lines
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Ink {
    Normal,
    Chrome,
    Primary,
    Mint,
    Subdued,
    Warning,
    Composer,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Hit {
    SubagentTask {
        id: String,
        right: usize,
    },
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

impl Hit {
    pub(crate) fn heap_bytes(&self) -> usize {
        match self {
            Self::SubagentTask { id, .. } => id.capacity(),
            Self::Change { message, path } => {
                message.capacity() + path.as_ref().map_or(0, String::capacity)
            }
            Self::Toggle {
                message,
                part,
                target,
            } => message.capacity() + part.capacity() + target.capacity(),
        }
    }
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

#[derive(Default)]
pub(crate) struct SharedBytes(std::collections::BTreeSet<*const u8>);

impl SharedBytes {
    pub(crate) fn charge(&mut self, bytes: &[u8]) -> usize {
        if self.0.insert(bytes.as_ptr()) {
            bytes.len()
        } else {
            0
        }
    }
}

impl CopyMeta {
    pub(crate) fn heap_bytes(&self, shared: &mut SharedBytes) -> usize {
        match self {
            Self::TableRow {
                markdown, cells, ..
            } => {
                shared.charge(markdown.as_bytes())
                    + cells.capacity() * size_of::<std::ops::Range<usize>>()
            }
            _ => 0,
        }
    }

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

/// What a transcript row stands for on the Focus Sheet's spine.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Node {
    Prompt,
    Reply,
    Tool,
    Subagent(u8),
    Gate,
    Error,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Line {
    pub node: Option<Node>,
    pub text: String,
    pub ink: Ink,
    pub hit: Option<Hit>,
    pub links: Vec<LinkSpan>,
    pub spans: Vec<(crate::style::ContentStyle, String)>,
    pub skill_dollars: Vec<usize>,
    pub selectable: SelectionArea,
    pub copy: CopyMeta,
    pub images: Vec<crate::graphics::Slice>,
    pub mark: Option<&'static crate::graphics::Slice>,
}

impl Line {
    pub(crate) fn heap_bytes(&self, shared: &mut SharedBytes) -> usize {
        self.text.capacity()
            + self.hit.as_ref().map_or(0, Hit::heap_bytes)
            + self.links.capacity() * size_of::<LinkSpan>()
            + self
                .links
                .iter()
                .map(|link| link.url.capacity())
                .sum::<usize>()
            + self.spans.capacity() * size_of::<(crate::style::ContentStyle, String)>()
            + self
                .spans
                .iter()
                .map(|(_, text)| text.capacity())
                .sum::<usize>()
            + self.skill_dollars.capacity() * size_of::<usize>()
            + self.copy.heap_bytes(shared)
            + self.images.capacity() * size_of::<crate::graphics::Slice>()
            + self
                .images
                .iter()
                .map(|slice| {
                    use crate::graphics::Picture;
                    shared.charge(slice.label.as_bytes())
                        + slice.generated.as_ref().map_or(0, |image| {
                            shared.charge(image.session.as_bytes())
                                + shared.charge(image.message.as_bytes())
                                + shared.charge(image.digest.as_bytes())
                                + shared.charge(image.name.as_bytes())
                        })
                        + match &slice.picture {
                            Picture::Ready(image) | Picture::Overlay(image) => {
                                shared.charge(image.bytes())
                            }
                            Picture::Attachment(id) => id.capacity(),
                            Picture::Missing(label) => shared.charge(label.as_bytes()),
                        }
                })
                .sum::<usize>()
    }

    pub fn new(text: impl Into<String>, ink: Ink) -> Self {
        Self {
            node: None,
            text: text.into(),
            ink,
            hit: None,
            links: Vec::new(),
            spans: Vec::new(),
            skill_dollars: Vec::new(),
            selectable: SelectionArea::All,
            copy: CopyMeta::Normal,
            images: Vec::new(),
            mark: None,
        }
    }
    pub(crate) fn blank(&self) -> bool {
        if self.spans.is_empty() {
            self.text.trim().is_empty()
        } else {
            self.spans.iter().all(|(_, text)| text.trim().is_empty())
        }
    }

    pub fn action(mut self, hit: Hit) -> Self {
        self.hit = Some(hit);
        self
    }

    pub fn with_images(mut self, width: usize, images: Vec<crate::graphics::Slice>) -> Self {
        self.images = images;
        let mut spans: Vec<(crate::style::ContentStyle, String)> = Vec::new();
        for (col, (mut style, text)) in cells(&self, width).into_iter().enumerate() {
            if self.images.iter().any(|slice| {
                (usize::from(slice.col)..usize::from(slice.col) + usize::from(slice.cols))
                    .contains(&col)
            }) {
                style.attributes.set(crate::style::Attribute::Hidden);
            }
            match spans.last_mut() {
                Some((last, value)) if *last == style => value.push_str(&text),
                _ => spans.push((style, text)),
            }
        }
        self.text = spans.iter().map(|(_, text)| text.as_str()).collect();
        self.spans = spans;
        self
    }

    pub fn with_overlay_images(mut self, images: Vec<crate::graphics::Slice>) -> Self {
        self.images.extend(images);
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

pub(crate) fn cells(line: &Line, width: usize) -> Vec<(crate::style::ContentStyle, String)> {
    let mut result = Vec::with_capacity(width);
    visit_cells(line, width, |_, style, text| {
        result.push((style, text.to_owned()))
    });
    result
}

pub(crate) fn visit_cells(
    line: &Line,
    width: usize,
    mut visit: impl FnMut(usize, crate::style::ContentStyle, &str),
) {
    use crate::style::{Attribute, ContentStyle};
    let (fg, bg) = colors(line.ink);
    let mut base = ContentStyle {
        foreground_color: Some(fg),
        background_color: Some(bg),
        ..ContentStyle::default()
    };
    let mut col = 0;
    let mut put = |style: ContentStyle, text: &str| {
        let escaped = crate::terminal_text::needs_escape(text).then(|| safe(text));
        let text = escaped.as_deref().unwrap_or(text);
        if text.is_ascii() {
            let n = text.len().min(width - col);
            for index in 0..n {
                visit(col + index, style, &text[index..index + 1]);
            }
            col += n;
            return n == text.len();
        }
        for part in text.graphemes(true) {
            let cells = part.width();
            if cells == 0 {
                continue;
            }
            if col + cells > width {
                return false;
            }
            visit(col, style, part);
            for offset in 1..cells {
                visit(col + offset, style, "");
            }
            col += cells;
        }
        true
    };
    if line.spans.is_empty() {
        if matches!(line.ink, Ink::Primary | Ink::Chrome) {
            base.attributes.set(Attribute::Bold);
        }
        put(base, &line.text);
    } else {
        for (style, text) in &line.spans {
            let mut style = *style;
            style.foreground_color = style.foreground_color.or(Some(fg));
            style.background_color = style.background_color.or(Some(bg));
            if !put(style, text) {
                break;
            }
        }
    }
    let mut fill = base;
    fill.attributes = Default::default();
    for index in col..width {
        visit(index, fill, " ");
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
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
    MenuClick { col: usize, row: usize },
    MouseDrag { col: usize, row: usize },
    MouseMove { col: usize, row: usize },
    ThemeMode(bool),
    Focus(bool),
    Tab,
    BackTab,
    Function(u8, bool),
    Chord(String, Mods),
    Repeat(Box<Key>),
    PasteEvent,
    Reply(Reply),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Reply {
    Graphics {
        id: u32,
        ok: bool,
        feature: Option<u8>,
        placeholders: bool,
    },
    DeviceAttributes,
    CellSize {
        width: u16,
        height: u16,
    },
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
            | Key::MenuClick { .. }
            | Key::MouseDrag { .. }
            | Key::MouseMove { .. }
            | Key::ThemeMode(_)
            | Key::Focus(_)
            | Key::PasteEvent
            | Key::Reply(_) => None,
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
        (2, b'M') => Some(Key::MenuClick { col, row }),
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
    ReadMany(usize, Vec<Key>),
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
        b'_' | b']' | b'P' => string_sequence(raw, expired),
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
                    Scan::ReadMany(length, batch) => Scan::ReadMany(
                        length + 1,
                        batch
                            .into_iter()
                            .filter_map(|key| {
                                key.stroke().and_then(|(name, mods)| {
                                    chord(&name, Mods { alt: true, ..mods })
                                })
                            })
                            .collect(),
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

const STRING_LIMIT: usize = 65_536;

fn string_sequence(raw: &[u8], expired: bool) -> Scan {
    let terminator = raw[2..]
        .iter()
        .enumerate()
        .find_map(|(at, byte)| match byte {
            0x07 => Some((2 + at, 2 + at + 1)),
            0x1b if raw.get(2 + at + 1) == Some(&b'\\') => Some((2 + at, 2 + at + 2)),
            _ => None,
        });
    let Some((body_end, end)) = terminator else {
        return if expired && raw.len() == 2 {
            Scan::Read(2, character(char::from(raw[1]), Mods::ALT))
        } else if expired || raw.len() > STRING_LIMIT {
            Scan::Drop
        } else {
            Scan::Wait
        };
    };
    let body = &raw[2..body_end];
    let key = match raw[1] {
        b'_' => graphics_reply(body),
        b']' => clipboard_event(body),
        _ => None,
    };
    Scan::Read(end, key)
}

fn graphics_reply(body: &[u8]) -> Option<Key> {
    let reply = crate::graphics::kitty::parse_reply(body.strip_prefix(b"G")?)?;
    Some(Key::Reply(Reply::Graphics {
        id: reply.id,
        ok: reply.ok,
        feature: reply.feature,
        placeholders: reply.placeholders,
    }))
}

fn clipboard_event(body: &[u8]) -> Option<Key> {
    let body = std::str::from_utf8(body.strip_prefix(b"5522;")?).ok()?;
    let metadata = body.split(';').next().unwrap_or_default();
    let option = |key: &str| {
        metadata
            .split(':')
            .find_map(|field| field.trim().strip_prefix(key)?.trim().strip_prefix('='))
            .map(str::trim)
    };
    (option("type") == Some("read") && option("status") == Some("DONE")).then_some(Key::PasteEvent)
}

fn sequence(raw: &[u8], expired: bool, key_events: &mut bool) -> Scan {
    let csi = raw[1] == b'[';
    let start = if csi && raw.get(2) == Some(&b'[') {
        3
    } else {
        2
    };
    let private = csi && raw.get(2) == Some(&b'?');
    let Some(end) = raw[start..]
        .iter()
        .position(|byte| (0x40..=0x7e).contains(byte) || csi && !private && *byte == b'$')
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
    } else if private && last == b'c' {
        Some(Key::Reply(Reply::DeviceAttributes))
    } else if private && last == b'y' && raw[..end - 1].ends_with(b"$") {
        None
    } else if csi && last == b't' && raw[2..end - 1].starts_with(b"6;") {
        std::str::from_utf8(&raw[4..end - 1])
            .ok()
            .and_then(|params| params.split_once(';'))
            .and_then(|(height, width)| {
                Some(Key::Reply(Reply::CellSize {
                    width: width.parse().ok()?,
                    height: height.parse().ok()?,
                }))
            })
    } else if csi && last == b'n' && &raw[2..end - 1] == b"?997;1" {
        Some(Key::ThemeMode(false))
    } else if csi && last == b'n' && &raw[2..end - 1] == b"?997;2" {
        Some(Key::ThemeMode(true))
    } else if csi {
        let keys = std::str::from_utf8(&raw[2..end - 1])
            .ok()
            .map(|params| control_sequence(params, last, key_events))
            .unwrap_or_default();
        return if keys.len() > 1 {
            Scan::ReadMany(end, keys)
        } else {
            Scan::Read(end, keys.into_iter().next())
        };
    } else {
        std::str::from_utf8(&raw[2..end - 1])
            .ok()
            .and_then(|params| single_shift(params, last))
    };
    Scan::Read(end, key)
}

fn control_sequence(params: &str, last: u8, key_events: &mut bool) -> Vec<Key> {
    let fields = params.split(';').collect::<Vec<_>>();
    let field = fields.get(1).copied().unwrap_or_default();
    let (mask, event) = field
        .split_once(':')
        .map_or((field, None), |(mask, event)| (mask, Some(event)));
    let keys = match last {
        b'u' => kitty_event(&fields, mask, event, key_events),
        b'~' => tilde(&fields).into_iter().collect(),
        b'$' => edit(params)
            .and_then(|name| chord(name, Mods::SHIFT))
            .into_iter()
            .collect(),
        b'^' => edit(params)
            .and_then(|name| chord(name, Mods::CTRL))
            .into_iter()
            .collect(),
        b'a'..=b'e' if params.is_empty() => arrow(last.to_ascii_uppercase())
            .and_then(|name| chord(name, Mods::SHIFT))
            .into_iter()
            .collect(),
        _ => {
            let field = match fields.as_slice() {
                ["1", field] | [field] => *field,
                _ => return Vec::new(),
            };
            let Some(mods) = modifiers(field) else {
                return Vec::new();
            };
            if last == b'Z' {
                chord(
                    "tab",
                    Mods {
                        shift: true,
                        ..mods
                    },
                )
            } else {
                arrow(last).and_then(|name| chord(name, mods))
            }
            .into_iter()
            .collect()
        }
    };
    if event == Some("2") {
        keys.into_iter()
            .map(|key| Key::Repeat(Box::new(key)))
            .collect()
    } else {
        keys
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

fn kitty_event(
    fields: &[&str],
    mask: &str,
    event: Option<&str>,
    key_events: &mut bool,
) -> Vec<Key> {
    let raw_mask = if mask.is_empty() {
        1
    } else {
        let Ok(parsed) = mask.parse::<u32>() else {
            return Vec::new();
        };
        parsed
    };
    let bits = raw_mask.saturating_sub(1);
    let mods = Mods::bits(bits);
    let caps_lock = bits & 64 != 0;
    let keys = kitty(fields, mods, caps_lock);
    if keys.as_slice() == [Key::Ctrl('c')] {
        match event {
            Some("1") => return vec![Key::CtrlCPress],
            Some("2" | "3") => {
                *key_events = true;
                return Vec::new();
            }
            None if *key_events => return vec![Key::CtrlCPress],
            _ => {}
        }
    }
    match event {
        None | Some("1" | "2") => keys,
        _ => Vec::new(),
    }
}

fn kitty(fields: &[&str], mods: Mods, caps_lock: bool) -> Vec<Key> {
    let Some(first) = fields.first() else {
        return Vec::new();
    };
    let mut codes = first.split(':');
    let Some(code) = codes.next().and_then(|code| code.parse::<u32>().ok()) else {
        return Vec::new();
    };
    let mut alternate = || {
        codes
            .next()
            .and_then(|code| code.parse::<u32>().ok())
            .and_then(char::from_u32)
    };
    let shifted = alternate();
    let base = alternate();
    let text: Vec<char> = fields
        .get(2)
        .map(|text| {
            text.split(':')
                .filter_map(|code| code.parse::<u32>().ok())
                .filter_map(char::from_u32)
                .filter(|letter| {
                    !letter.is_control() && !crate::terminal_text::BIDI.contains(letter)
                })
                .collect()
        })
        .unwrap_or_default();
    if let Some(name) = functional(code) {
        return match KEYPAD.iter().find(|(key, _)| *key == name) {
            Some((_, letter)) if mods.typing() => vec![Key::Char(*letter)],
            _ => chord(name, mods).into_iter().collect(),
        };
    }
    if mods.typing() && !text.is_empty() {
        return text.into_iter().map(Key::Char).collect();
    }
    let Some(letter) = (match code {
        0 => text.first().copied(),
        code => char::from_u32(code).filter(|letter| !letter.is_control()),
    }) else {
        return Vec::new();
    };
    if mods.typing() {
        let ch = if caps_lock && letter.is_ascii_alphabetic() {
            if !mods.shift {
                shifted.unwrap_or_else(|| letter.to_ascii_uppercase())
            } else {
                letter.to_ascii_lowercase()
            }
        } else {
            match shifted {
                Some(shifted) if mods.shift => shifted,
                _ if mods.shift => letter.to_uppercase().next().unwrap_or(letter),
                _ => letter,
            }
        };
        return vec![Key::Char(ch)];
    }
    character(
        if letter.is_ascii() {
            letter
        } else {
            base.unwrap_or(letter)
        },
        mods,
    )
    .into_iter()
    .collect()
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
pub(crate) struct Decoder {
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
    pub(crate) fn waiting_escape(&self) -> bool {
        self.paste.is_none() && self.raw.first() == Some(&0x1b)
    }

    pub(crate) fn feed(&mut self, bytes: &[u8], expired: bool) -> Vec<Key> {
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
                    Scan::ReadMany(length, batch) => {
                        self.raw.drain(..length);
                        keys.extend(batch);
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

fn colors(ink: Ink) -> (crate::style::Color, crate::style::Color) {
    use crate::{chrome, dialog};
    match ink {
        Ink::Normal => (chrome::TEXT, chrome::BACKGROUND),
        Ink::Chrome => (chrome::TEXT, chrome::CHROME),
        Ink::Mint => (chrome::SUCCESS, chrome::BACKGROUND),
        Ink::Primary => (chrome::INFO, chrome::BACKGROUND),
        Ink::Subdued => (chrome::SUBDUED, chrome::BACKGROUND),
        Ink::Warning => (chrome::WARNING, chrome::BACKGROUND),
        Ink::Composer => (chrome::TEXT, dialog::PANEL),
    }
}

/// Marks the first row at or after `from` that shows something as the spine node `node`.
pub(crate) fn mark(lines: &mut [Line], from: usize, node: Node) {
    if let Some(line) = lines.iter_mut().skip(from).find(|line| !line.blank()) {
        line.node = Some(node);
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
    fn right_button_press_opens_the_menu_and_its_release_is_ignored() {
        let mut decoder = Decoder::default();
        assert_eq!(
            decoder.feed(b"\x1b[<2;5;3M\x1b[<2;5;3m\x1b[<6;7;2M", false),
            [
                Key::MenuClick { col: 4, row: 2 },
                Key::MenuClick { col: 6, row: 1 }
            ]
        );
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
        assert_eq!(decode(b"\x1b[Z"), [Key::BackTab]);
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

    #[test]
    fn kitty_keyboard_multi_codepoint_text_and_lock_modifiers_decode_faithfully() {
        assert_eq!(
            decode(b"\x1b[0;;3585:3637:3657u"),
            [Key::Char('ก'), Key::Char('ี'), Key::Char('้')]
        );
        assert_eq!(
            decode(b"\x1b[101;;101:769u"),
            [Key::Char('e'), Key::Char('\u{0301}')]
        );
        assert_eq!(decode(b"\x1b[97;65u"), [Key::Char('A')]);
        assert_eq!(decode(b"\x1b[97;66u"), [Key::Char('a')]);
        assert_eq!(decode(b"\x1b[99;69u"), [Key::Ctrl('c')]);
        assert_eq!(decode(b"\x1b[99;133u"), [Key::Ctrl('c')]);
        assert!(decode(b"\x1b[97;:3u").is_empty());
        assert!(decode(b"\x1b[1;:3A").is_empty());
    }

    #[test]
    fn kitty_graphics_feature_replies_preserve_feature_and_placeholder_flags() {
        assert_eq!(
            decode(b"\x1b_Gi=16777215,e=T,U=1;OK\x1b\\"),
            [Key::Reply(Reply::Graphics {
                id: 16_777_215,
                ok: true,
                feature: Some(b'T'),
                placeholders: true,
            })]
        );
        assert_eq!(
            decode(b"\x1b_Gi=16777214,e=f;OK\x1b\\"),
            [Key::Reply(Reply::Graphics {
                id: 16_777_214,
                ok: true,
                feature: Some(b'f'),
                placeholders: false,
            })]
        );
        assert_eq!(
            decode(b"\x1b_Gi=16777214,e=f;EINVAL:unsupported\x1b\\"),
            [Key::Reply(Reply::Graphics {
                id: 16_777_214,
                ok: false,
                feature: Some(b'f'),
                placeholders: false,
            })]
        );
    }

    #[test]
    fn bracketed_paste_preserves_thai_combining_marks_cjk_and_emoji_and_widths_stay_bounded() {
        let payload = "สวัสดี น้ำ กี้ 中文 🚴";
        let mut raw = Vec::new();
        raw.extend_from_slice(b"\x1b[200~");
        raw.extend_from_slice(payload.as_bytes());
        raw.extend_from_slice(b"\x1b[201~");
        assert_eq!(decode(&raw), [Key::Paste(payload.to_owned())]);
        assert!(cell_width("กี้") <= 2);
        assert_eq!(cell_width("中文"), 4);
        assert!(cell_width(&trim_cells(payload, 8)) <= 8);
    }
}
