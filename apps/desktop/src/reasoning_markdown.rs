use std::ops::Range;

pub(crate) use pulldown_cmark::Alignment;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Style {
    pub strong: bool,
    pub italic: bool,
    pub struck: bool,
    pub monospace: bool,
    pub link: bool,
    pub color: Option<u32>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Block {
    Text {
        text: String,
        spans: Vec<(Range<usize>, Style)>,
        links: Vec<Link>,
        quote_depth: usize,
        heading_level: Option<u8>,
        source: Range<usize>,
    },
    Rule {
        quote_depth: usize,
    },
    Code {
        language: String,
        text: String,
        quote_depth: usize,
        source: Range<usize>,
    },
    Table {
        quote_depth: usize,
        alignment: Vec<Alignment>,
        header: Vec<Text>,
        rows: Vec<Vec<Text>>,
        source: Range<usize>,
    },
}

pub(crate) fn canonical_source(
    source: &str,
    range: &Range<usize>,
    quote_depth: usize,
    fallback: &str,
) -> String {
    let slice = source
        .get(range.clone())
        .map(|slice| slice.trim_end_matches(['\n', '\r']))
        .filter(|slice| !slice.is_empty())
        .unwrap_or(fallback);
    if quote_depth == 0 {
        return slice.to_owned();
    }
    let prefix = "> ".repeat(quote_depth);
    slice
        .lines()
        .map(|line| {
            if line.trim_start().starts_with('>') {
                line.to_owned()
            } else {
                format!("{prefix}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn language_label(language: &str) -> &'static str {
    match language
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "md" | "markdown" => "Markdown",
        "ts" | "tsx" | "typescript" => "TypeScript",
        "js" | "jsx" | "javascript" | "mjs" | "cjs" => "JavaScript",
        "rs" | "rust" => "Rust",
        "py" | "python" => "Python",
        "json" | "jsonc" => "JSON",
        "sh" | "bash" | "shell" | "zsh" => "Bash",
        _ => "Code",
    }
}

pub(crate) fn code_scroll_target(key: &str, offset: f32, maximum: f32) -> Option<f32> {
    let target = match key {
        "left" => offset + 40.,
        "right" => offset - 40.,
        "home" => 0.,
        "end" => -maximum,
        _ => return None,
    };
    Some(target.clamp(-maximum, 0.))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum JsonSyntax {
    Comment,
    Property,
    String,
    Number,
    Literal,
}

pub(crate) fn json_fence_spans(text: &str) -> Vec<(Range<usize>, Option<JsonSyntax>)> {
    use JsonSyntax::*;
    let mut spans = Vec::new();
    let mut start = 0;
    let mut offset = 0;
    while offset < text.len() {
        let rest = &text[offset..];
        let styled = if rest.starts_with("//") {
            Some((rest.find('\n').unwrap_or(rest.len()), Comment))
        } else if let Some(body) = rest.strip_prefix("/*") {
            Some((body.find("*/").map_or(rest.len(), |end| end + 4), Comment))
        } else if let Some(body) = rest.strip_prefix('"') {
            let mut end = 1;
            let mut escaped = false;
            for ch in body.chars() {
                if matches!(ch, '\n' | '\r') {
                    break;
                }
                end += ch.len_utf8();
                if ch == '"' && !escaped {
                    break;
                }
                escaped = ch == '\\' && !escaped;
            }
            let role = if rest[end..].trim_start().starts_with(':') {
                Property
            } else {
                String
            };
            Some((end, role))
        } else if let Some(literal) = ["true", "false", "null"].into_iter().find(|literal| {
            let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
            rest.starts_with(literal)
                && (offset == 0 || !word(text.as_bytes()[offset - 1]))
                && !rest
                    .as_bytes()
                    .get(literal.len())
                    .copied()
                    .is_some_and(word)
        }) {
            Some((literal.len(), Literal))
        } else {
            json_number_length(rest.as_bytes()).map(|end| (end, Number))
        };
        if let Some((length, role)) = styled {
            if start < offset {
                spans.push((start..offset, None));
            }
            spans.push((offset..offset + length, Some(role)));
            offset += length;
            start = offset;
        } else {
            offset += rest.chars().next().expect("nonempty suffix").len_utf8();
        }
    }
    if start < offset {
        spans.push((start..offset, None));
    }
    spans
}

fn json_number_length(bytes: &[u8]) -> Option<usize> {
    let digits = |offset: usize| {
        bytes[offset..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let sign = usize::from(bytes.first() == Some(&b'-'));
    let whole = digits(sign);
    if whole == 0 {
        return None;
    }
    let mut end = sign + whole;
    if bytes.get(end) == Some(&b'.') {
        let fraction = digits(end + 1);
        if fraction > 0 {
            end += 1 + fraction;
        }
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let start = end + 1 + usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits(start);
        if exponent > 0 {
            end = start + exponent;
        }
    }
    Some(end)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LinkTarget {
    Url(url::Url),
    File {
        path: String,
        line: Option<u32>,
        column: Option<u32>,
    },
}

impl LinkTarget {
    pub(crate) fn display_key(&self) -> String {
        match self {
            Self::Url(url) => url.as_str().to_owned(),
            Self::File { path, line, column } => match (line, column) {
                (Some(line), Some(col)) => format!("{path}:{line}:{col}"),
                (Some(line), None) => format!("{path}:{line}"),
                _ => path.clone(),
            },
        }
    }

    pub(crate) fn bare_name(&self) -> Option<&str> {
        match self {
            Self::File {
                path, line: None, ..
            } if !path.contains('/') => Some(path),
            _ => None,
        }
    }

    pub(crate) fn present_in(&self, directory: Option<&str>) -> bool {
        let Some(path) = self.bare_name() else {
            return true;
        };
        let Some(root) = directory
            .filter(|directory| !directory.trim().is_empty())
            .and_then(|directory| std::fs::canonicalize(directory).ok())
        else {
            return false;
        };
        std::fs::canonicalize(root.join(path))
            .is_ok_and(|file| file.is_file() && file.starts_with(&root))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Link {
    pub range: Range<usize>,
    pub target: LinkTarget,
}

impl Link {
    pub(crate) fn label<'a>(&self, text: &'a str) -> Option<&'a str> {
        text.get(self.range.clone())
            .filter(|label| !label.trim().is_empty())
    }
}

fn split_line_col(raw: &str) -> (&str, Option<u32>, Option<u32>) {
    let Some((prefix, last)) = raw.rsplit_once(':') else {
        return (raw, None, None);
    };
    let Ok(last_num) = last.parse::<u32>() else {
        return (raw, None, None);
    };
    if last_num == 0 {
        return (raw, None, None);
    }
    if let Some((base, mid)) = prefix.rsplit_once(':')
        && let Ok(mid_num) = mid.parse::<u32>()
        && mid_num > 0
        && !base.is_empty()
    {
        return (base, Some(mid_num), Some(last_num));
    }
    if prefix.is_empty() {
        return (raw, None, None);
    }
    (prefix, Some(last_num), None)
}

fn parse_file_fragment(fragment: &str) -> (Option<u32>, Option<u32>) {
    let trimmed = fragment.trim_start_matches(['L', 'l']);
    if let Some((l, c)) = trimmed.split_once(['C', 'c', ':']) {
        return (
            l.parse::<u32>().ok().filter(|&n| n > 0),
            c.parse::<u32>().ok().filter(|&n| n > 0),
        );
    }
    (trimmed.parse::<u32>().ok().filter(|&n| n > 0), None)
}

fn has_file_extension(segment: &str) -> bool {
    let Some((stem, ext)) = segment.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && !ext.is_empty()
        && ext.len() <= 10
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        && ext.bytes().any(|b| b.is_ascii_alphabetic())
}

fn is_valid_path_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | '~' | '+' | '@' | '%')
}

fn decode_percent_path(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn parse_file_candidate(raw: &str) -> Option<LinkTarget> {
    if raw.is_empty()
        || raw.starts_with("//")
        || raw.starts_with("/*")
        || raw.contains("://")
        || raw.contains('\\')
    {
        return None;
    }
    let (raw_path, line, column) = split_line_col(raw);
    if raw_path.is_empty() || raw_path.contains(':') || !raw_path.chars().all(is_valid_path_char) {
        return None;
    }
    let decoded = decode_percent_path(raw_path);
    let path = decoded.as_str();
    let trailing_dir = path.ends_with('/') && path.len() > 1;
    let trimmed = if trailing_dir {
        path.trim_end_matches('/')
    } else {
        path
    };
    if trimmed.is_empty() {
        return None;
    }
    let last_segment = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if last_segment.is_empty() || last_segment == "." || last_segment == ".." {
        return None;
    }
    let plausible = if trimmed.starts_with('/') || trimmed.starts_with("~/") {
        let segments = trimmed
            .split('/')
            .filter(|s| !s.is_empty() && *s != "~")
            .count();
        segments >= 2 || (segments == 1 && (has_file_extension(last_segment) || trailing_dir))
    } else if trimmed.starts_with("./") || trimmed.starts_with("../") {
        true
    } else if trimmed.contains('/') {
        let first = trimmed.split('/').next().unwrap_or("");
        !first.is_empty()
            && !first.chars().all(|c| c.is_ascii_digit())
            && (has_file_extension(last_segment) || line.is_some() || trailing_dir)
    } else {
        !trailing_dir && line.is_some() && has_file_extension(last_segment)
    };
    if !plausible {
        return None;
    }
    Some(LinkTarget::File {
        path: decoded,
        line,
        column,
    })
}

fn allowed_target(raw: &str) -> Option<LinkTarget> {
    if let Ok(url) = url::Url::parse(raw) {
        return match url.scheme() {
            "http" | "https" if url.has_host() => Some(LinkTarget::Url(url)),
            "mailto" => Some(LinkTarget::Url(url)),
            "file" => {
                let (frag_line, frag_col) = url
                    .fragment()
                    .map(parse_file_fragment)
                    .unwrap_or((None, None));
                let raw_path = url
                    .to_file_path()
                    .ok()
                    .and_then(|p| p.to_str().map(ToOwned::to_owned))
                    .unwrap_or_else(|| url.path().to_owned());
                if raw_path.is_empty() {
                    return None;
                }
                let (path, line, column) = split_line_col(&raw_path);
                Some(LinkTarget::File {
                    path: path.to_owned(),
                    line: line.or(frag_line),
                    column: column.or(frag_col),
                })
            }
            _ => None,
        };
    }
    parse_file_candidate(raw).or_else(|| bare_file_name(raw))
}

fn bare_file_name(raw: &str) -> Option<LinkTarget> {
    let path = decode_percent_path(raw);
    (raw.chars().all(is_valid_path_char)
        && !path.contains(['/', '\\', ':'])
        && has_file_extension(&path))
    .then_some(LinkTarget::File {
        path,
        line: None,
        column: None,
    })
}

fn scan_uris(text: &str) -> Vec<(Range<usize>, LinkTarget)> {
    const PREFIXES: [&str; 4] = ["https://", "http://", "mailto:", "file://"];
    let mut found = Vec::new();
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
        if let Some(target) = allowed_target(&text[start..end]) {
            found.push((start..end, target));
            cursor = end;
        } else {
            cursor = start + prefix.len();
        }
    }
    found
}

fn scan_file_paths(text: &str, existing: &[Range<usize>]) -> Vec<(Range<usize>, LinkTarget)> {
    let mut found = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = text[i..].chars().next().unwrap();
        let is_token_char = is_valid_path_char(ch) || ch == ':';
        if !is_token_char {
            i += ch.len_utf8();
            continue;
        }
        let preceded_by_boundary = i == 0
            || text[..i].chars().next_back().is_some_and(|prev| {
                prev.is_whitespace()
                    || matches!(prev, '(' | '[' | '{' | '<' | '"' | '\'' | '`' | ',' | ';')
            });
        let start = i;
        while i < bytes.len() {
            let c = text[i..].chars().next().unwrap();
            if is_valid_path_char(c) || c == ':' {
                i += c.len_utf8();
            } else {
                break;
            }
        }
        if !preceded_by_boundary {
            continue;
        }
        let mut end = i;
        while end > start {
            let last = text[start..end].chars().next_back().unwrap();
            if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | ')') {
                end -= last.len_utf8();
            } else {
                break;
            }
        }
        if end <= start {
            continue;
        }
        let overlaps = existing
            .iter()
            .any(|range| range.start < end && start < range.end);
        if overlaps {
            continue;
        }
        if let Some(target) = parse_file_candidate(&text[start..end]) {
            found.push((start..end, target));
        }
    }
    found
}

pub(crate) fn plain_text_links(text: &str) -> (Vec<(Range<usize>, Style)>, Vec<Link>) {
    let mut parsed = Text::default();
    parsed.push(text, Style::default());
    parsed.add_bare_links();
    (parsed.spans, parsed.links)
}

#[derive(Debug, Default, Eq, PartialEq)]
pub(crate) struct Text {
    pub value: String,
    pub spans: Vec<(Range<usize>, Style)>,
    pub links: Vec<Link>,
    source: Option<Range<usize>>,
}

struct Table {
    source: Range<usize>,
    alignment: Vec<Alignment>,
    header: Vec<Text>,
    rows: Vec<Vec<Text>>,
    row: Vec<Text>,
    in_header: bool,
}

impl Text {
    fn push(&mut self, text: &str, style: Style) {
        if text.is_empty() {
            return;
        }
        let start = self.value.len();
        self.value.push_str(text);
        if let Some((last, active)) = self.spans.last_mut()
            && *active == style
        {
            last.end = self.value.len();
        } else {
            self.spans.push((start..self.value.len(), style));
        }
    }

    fn add_bare_links(&mut self) {
        let mut candidates = scan_uris(&self.value);
        let mut occupied: Vec<Range<usize>> =
            self.links.iter().map(|link| link.range.clone()).collect();
        occupied.extend(candidates.iter().map(|(range, _)| range.clone()));
        candidates.extend(scan_file_paths(&self.value, &occupied));
        if candidates.is_empty() {
            return;
        }
        candidates.sort_by_key(|(range, _)| range.start);
        let mut added = Vec::new();
        for (range, target) in candidates {
            let overlaps_link = self.links.iter().any(|existing| {
                existing.range.start < range.end && range.start < existing.range.end
            }) || added.iter().any(|existing: &Link| {
                existing.range.start < range.end && range.start < existing.range.end
            });
            if !overlaps_link {
                added.push(Link { range, target });
            }
        }
        if added.is_empty() {
            return;
        }
        let mut updated = Vec::with_capacity(self.spans.len() + added.len() * 2);
        for (span, style) in std::mem::take(&mut self.spans) {
            let mut cursor = span.start;
            for link in &added {
                if link.range.end <= cursor || link.range.start >= span.end {
                    continue;
                }
                let hit_start = link.range.start.max(cursor);
                let hit_end = link.range.end.min(span.end);
                if cursor < hit_start {
                    updated.push((cursor..hit_start, style));
                }
                updated.push((
                    hit_start..hit_end,
                    Style {
                        link: true,
                        ..style
                    },
                ));
                cursor = hit_end;
            }
            if cursor < span.end {
                updated.push((cursor..span.end, style));
            }
        }
        self.spans = updated;
        self.links.extend(added);
        self.links.sort_by_key(|link| link.range.start);
    }

    fn extend_source(&mut self, range: Range<usize>) {
        self.source = Some(match self.source.take() {
            Some(known) => known.start.min(range.start)..known.end.max(range.end),
            None => range,
        });
    }

    fn finish(&mut self, blocks: &mut Vec<Block>, quote_depth: usize, heading_level: Option<u8>) {
        let source = self.source.take().unwrap_or(0..0);
        if !self.value.trim().is_empty() {
            self.add_bare_links();
            blocks.push(Block::Text {
                text: std::mem::take(&mut self.value),
                spans: std::mem::take(&mut self.spans),
                links: std::mem::take(&mut self.links),
                quote_depth,
                heading_level,
                source,
            });
        } else {
            self.value.clear();
            self.spans.clear();
            self.links.clear();
        }
    }
}

pub(crate) fn parse(input: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph = Text::default();
    let mut code: Option<(String, String, Range<usize>)> = None;
    let mut lists = Vec::<Option<u64>>::new();
    let mut quote_depth = 0;
    let mut heading_level: Option<u8> = None;
    let mut active_link: Option<(usize, Option<LinkTarget>)> = None;
    let mut image_depth = 0usize;
    let mut image_link = None;
    let mut table: Option<Table> = None;
    let (mut strong, mut italic, mut struck) = (0usize, 0usize, 0usize);
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES;
    for (event, range) in Parser::new_ext(input, options).into_offset_iter() {
        if let Some((_, source, _)) = &mut code {
            match event {
                Event::End(TagEnd::CodeBlock) => {
                    let (language, mut text, source) = code.take().expect("code block");
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    blocks.push(Block::Code {
                        language,
                        text,
                        quote_depth,
                        source,
                    });
                }
                Event::Text(text) => source.push_str(&text),
                _ => {}
            }
            continue;
        }
        let extends_source = matches!(
            &event,
            Event::Text(_)
                | Event::Code(_)
                | Event::Html(_)
                | Event::InlineHtml(_)
                | Event::SoftBreak
                | Event::HardBreak
                | Event::TaskListMarker(_)
                | Event::Start(
                    Tag::Item
                        | Tag::Heading { .. }
                        | Tag::Strong
                        | Tag::Emphasis
                        | Tag::Strikethrough
                        | Tag::Link { .. }
                        | Tag::Image { .. }
                )
        );
        let style = Style {
            strong: strong > 0 || table.as_ref().is_some_and(|table| table.in_header),
            italic: italic > 0,
            struck: struck > 0,
            monospace: false,
            color: None,
            link: active_link
                .as_ref()
                .is_some_and(|(_, target)| target.is_some())
                || image_link.is_some(),
        };
        match event {
            Event::Start(Tag::Table(alignment)) => {
                paragraph.finish(&mut blocks, quote_depth, heading_level.take());
                table = Some(Table {
                    source: range.clone(),
                    alignment,
                    header: Vec::new(),
                    rows: Vec::new(),
                    row: Vec::new(),
                    in_header: false,
                });
            }
            Event::Start(Tag::TableHead) => {
                if let Some(table) = &mut table {
                    table.in_header = true;
                }
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(table) = &mut table {
                    let mut cell = std::mem::take(&mut paragraph);
                    cell.add_bare_links();
                    table.row.push(cell);
                }
            }
            Event::End(TagEnd::TableHead) => {
                if let Some(table) = &mut table {
                    table.in_header = false;
                    table.header = std::mem::take(&mut table.row);
                }
            }
            Event::End(TagEnd::TableRow) => {
                if let Some(table) = &mut table {
                    table.rows.push(std::mem::take(&mut table.row));
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some(Table {
                    source,
                    alignment,
                    header,
                    rows,
                    ..
                }) = table.take()
                {
                    blocks.push(Block::Table {
                        quote_depth,
                        alignment,
                        header,
                        rows,
                        source,
                    });
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                paragraph.finish(&mut blocks, quote_depth, heading_level.take());
                let language = match &kind {
                    CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or("text"),
                    CodeBlockKind::Indented => "text",
                };
                code = Some((language.to_owned(), String::new(), range.clone()));
            }
            Event::Start(Tag::Link { dest_url, .. }) if image_depth == 0 => {
                active_link = Some((paragraph.value.len(), allowed_target(&dest_url)));
            }
            Event::End(TagEnd::Link) if image_depth == 0 => {
                if let Some((start, Some(target))) = active_link.take()
                    && start < paragraph.value.len()
                {
                    paragraph.links.push(Link {
                        range: start..paragraph.value.len(),
                        target,
                    });
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                if image_depth == 0 && active_link.is_none() {
                    image_link =
                        allowed_target(&dest_url).map(|target| (paragraph.value.len(), target));
                }
                image_depth += 1;
            }
            Event::End(TagEnd::Image) => {
                image_depth -= 1;
                if image_depth == 0
                    && let Some((start, target)) = image_link.take()
                    && start < paragraph.value.len()
                {
                    paragraph.links.push(Link {
                        range: start..paragraph.value.len(),
                        target,
                    });
                }
            }
            Event::Start(Tag::Strong) => strong += 1,
            Event::Start(Tag::Heading { level, .. }) => {
                paragraph.finish(&mut blocks, quote_depth, heading_level.take());
                heading_level = Some(level as u8);
                strong += 1;
            }
            Event::End(TagEnd::Strong) => strong = strong.saturating_sub(1),
            Event::End(TagEnd::Heading(_)) => {
                strong = strong.saturating_sub(1);
                paragraph.finish(&mut blocks, quote_depth, heading_level.take());
            }
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic = italic.saturating_sub(1),
            Event::Start(Tag::Strikethrough) => struck += 1,
            Event::End(TagEnd::Strikethrough) => struck = struck.saturating_sub(1),
            Event::Start(Tag::List(start)) => lists.push(start),
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                paragraph.finish(&mut blocks, quote_depth, heading_level.take());
                paragraph.push(&"  ".repeat(lists.len().saturating_sub(1)), style);
                if let Some(Some(number)) = lists.last_mut() {
                    paragraph.push(&format!("{number}. "), style);
                    *number = number.saturating_add(1);
                } else {
                    paragraph.push("• ", style);
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                paragraph.finish(&mut blocks, quote_depth, heading_level.take());
                quote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                paragraph.finish(&mut blocks, quote_depth, heading_level.take());
                quote_depth -= 1;
            }
            Event::End(TagEnd::Item | TagEnd::Paragraph | TagEnd::HtmlBlock) => {
                paragraph.finish(&mut blocks, quote_depth, heading_level.take());
            }
            Event::Code(text) => paragraph.push(
                &text,
                Style {
                    monospace: true,
                    ..style
                },
            ),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                paragraph.push(&text, style);
            }
            Event::SoftBreak => paragraph.push("\n", style),
            Event::HardBreak => paragraph.push("\n", style),
            Event::Rule => {
                paragraph.finish(&mut blocks, quote_depth, heading_level.take());
                blocks.push(Block::Rule { quote_depth });
            }
            Event::TaskListMarker(done) => paragraph.push(if done { "☑ " } else { "☐ " }, style),
            _ => {}
        }
        if extends_source {
            paragraph.extend_source(range);
        }
    }
    paragraph.finish(&mut blocks, quote_depth, heading_level.take());
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_image_labels_keep_safe_link_targets_without_loading_images() {
        let source = "**![Café guide](https://example.test/guide)**, \
            [![nested](https://example.test/image)](https://example.test/page), \
            ![local](file:///tmp/private), ![script](javascript:alert%281%29), \
            [![blocked alias](https://example.test/image)](javascript:alert%281%29)";
        let blocks = parse(source);
        let [
            Block::Text {
                text, spans, links, ..
            },
        ] = blocks.as_slice()
        else {
            panic!("expected selectable text");
        };
        assert_eq!(text, "Café guide, nested, local, script, blocked alias");
        assert_eq!(
            links
                .iter()
                .map(|link| (&text[link.range.clone()], link.target.display_key()))
                .collect::<Vec<_>>(),
            [
                ("Café guide", "https://example.test/guide".to_owned()),
                ("nested", "https://example.test/page".to_owned()),
                ("local", "/tmp/private".to_owned()),
            ]
        );
        assert!(spans.iter().any(|(range, style)| {
            &text[range.clone()] == "Café guide" && style.strong && style.link
        }));
        assert!(
            spans
                .iter()
                .filter(|(_, style)| style.link)
                .all(|(range, _)| {
                    !text[range.clone()].contains("script")
                        && !text[range.clone()].contains("blocked alias")
                })
        );
    }

    #[test]
    fn reasoning_table_preserves_alignment_and_selectable_inline_cells() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/reasoning-table-journey.json"
        ))
        .unwrap();
        let blocks = parse(fixture["source"].as_str().unwrap());
        let [
            Block::Text { text: before, .. },
            Block::Table {
                quote_depth: 0,
                alignment,
                header,
                rows,
                ..
            },
            Block::Text { text: after, .. },
        ] = blocks.as_slice()
        else {
            panic!("unexpected Markdown blocks {blocks:?}");
        };
        assert_eq!(before, "Before table.");
        assert_eq!(after, "After table.");
        assert_eq!(
            alignment,
            &[Alignment::Left, Alignment::Center, Alignment::Right]
        );
        let values = |cells: &[Text]| {
            cells
                .iter()
                .map(|cell| cell.value.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(serde_json::json!(values(header)), fixture["header"]);
        assert_eq!(
            serde_json::json!(rows.iter().map(|row| values(row)).collect::<Vec<_>>()),
            fixture["rows"]
        );
        assert!(header.iter().all(|cell| cell.spans[0].1.strong));
        let proof = &rows[0][1];
        assert_eq!(proof.links.len(), 1);
        assert_eq!(
            Some(proof.links[0].target.display_key().as_str()),
            fixture["href"].as_str()
        );
        assert_eq!(&proof.value[proof.links[0].range.clone()], "🧪 proof");
        assert!(rows[0][2].spans[0].1.monospace);
        assert!(rows[1][1].spans[0].1.struck);
        assert!(rows[1][2].spans.is_empty());
    }

    #[test]
    fn block_sources_slice_the_original_markdown_for_canonical_copy() {
        let input = "# Title\n\n- one **bold**\n- two\n\n> quoted\n> again\n\n```rust\nfn main() {}\n```\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n";
        let blocks = parse(input);
        let sources = blocks
            .iter()
            .map(|block| match block {
                Block::Text {
                    source,
                    quote_depth,
                    text,
                    ..
                } => canonical_source(input, source, *quote_depth, text),
                Block::Code { source, .. } | Block::Table { source, .. } => {
                    canonical_source(input, source, 0, "")
                }
                Block::Rule { .. } => String::new(),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            sources,
            [
                "# Title",
                "- one **bold**",
                "- two",
                "> quoted\n> again",
                "```rust\nfn main() {}\n```",
                "| A | B |\n| --- | --- |\n| 1 | 2 |",
            ]
        );
    }

    #[test]
    fn reasoning_quote_scope_covers_each_paragraph_and_nested_quote() {
        let blocks =
            parse("> First\n>\n> [🧪 proof](https://example.test/a)\n>\n>> Nested\n\n---\n\nAfter");
        let summary = blocks
            .iter()
            .map(|block| match block {
                Block::Text {
                    text, quote_depth, ..
                } => (*quote_depth, text.as_str()),
                Block::Rule { quote_depth } => (*quote_depth, "<rule>"),
                _ => panic!("expected quoted text or rule"),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            [
                (1, "First"),
                (1, "🧪 proof"),
                (2, "Nested"),
                (0, "<rule>"),
                (0, "After"),
            ]
        );
        for block in &blocks {
            if let Block::Text { text, .. } = block {
                assert!(!text.contains('│'));
                assert!(!text.contains("────"));
            }
        }
        let Block::Text { text, links, .. } = &blocks[1] else {
            unreachable!()
        };
        assert_eq!(&text[links[0].range.clone()], "🧪 proof");
        assert!(parse(">\n").is_empty());
    }

    #[test]
    fn nested_quote_preserves_fences_and_table_cells_without_changing_copy_text() {
        let blocks = parse(
            ">> ```js\n>>   const x = 1;\n>> \n>> ```\n>\n> | Left | Right |\n> | --- | --- |\n> | 1 | 2 |\n\nAfter",
        );
        let [
            Block::Code {
                quote_depth: 2,
                language,
                text,
                ..
            },
            Block::Table {
                quote_depth: 1,
                header,
                rows,
                ..
            },
            Block::Text { text: after, .. },
        ] = blocks.as_slice()
        else {
            panic!("unexpected reasoning blocks {blocks:?}");
        };
        assert_eq!(language, "js");
        assert_eq!(text, "  const x = 1;\n");
        assert_eq!(header[0].value, "Left");
        assert_eq!(rows[0][1].value, "2");
        assert_eq!(after, "After");
    }

    #[test]
    fn fenced_code_keyboard_scroll_stays_in_the_measured_range() {
        assert_eq!(code_scroll_target("right", 0., 100.), Some(-40.));
        assert_eq!(code_scroll_target("right", -90., 100.), Some(-100.));
        assert_eq!(code_scroll_target("left", -20., 100.), Some(0.));
        assert_eq!(code_scroll_target("end", 0., 100.), Some(-100.));
        assert_eq!(code_scroll_target("home", -100., 100.), Some(0.));
        assert_eq!(code_scroll_target("right", 0., 0.), Some(0.));
        assert_eq!(code_scroll_target("tab", 0., 100.), None);
    }

    #[test]
    fn json_fence_matches_bun_roles_and_preserves_all_source_bytes() {
        use JsonSyntax::*;
        let text = r#"// note
{"naïve":"🧪\"","n":-1.25e+3,"ok":true,"none":null}
/* tail"#;
        let spans = json_fence_spans(text);
        assert_eq!(
            spans
                .iter()
                .map(|(range, _)| &text[range.clone()])
                .collect::<std::string::String>(),
            text
        );
        assert_eq!(
            spans
                .into_iter()
                .filter_map(|(range, role)| Some((&text[range], role?)))
                .collect::<Vec<_>>(),
            [
                ("// note", Comment),
                (r#""naïve""#, Property),
                (r#""🧪\"""#, String),
                (r#""n""#, Property),
                ("-1.25e+3", Number),
                (r#""ok""#, Property),
                ("true", Literal),
                (r#""none""#, Property),
                ("null", Literal),
                ("/* tail", Comment),
            ]
        );
    }

    #[test]
    fn reasoning_fence_language_labels_match_bun_aliases() {
        for (language, label) in [
            ("TS", "TypeScript"),
            ("tsx", "TypeScript"),
            ("mjs", "JavaScript"),
            ("rs", "Rust"),
            ("PY", "Python"),
            ("jsonc", "JSON"),
            ("zsh", "Bash"),
            ("md", "Markdown"),
            ("unknown", "Code"),
            ("text", "Code"),
            ("", "Code"),
        ] {
            assert_eq!(language_label(language), label);
        }
    }

    #[test]
    fn keyboard_labels_preserve_unicode_and_exclude_unsafe_link_targets() {
        let blocks = parse(
            "[🧪 source](https://example.test/a) [unsafe](javascript:alert) [✉ mail](mailto:user@example.test)",
        );
        let [Block::Text { text, links, .. }] = blocks.as_slice() else {
            panic!("expected one reasoning paragraph");
        };
        assert_eq!(
            links
                .iter()
                .filter_map(|link| link.label(text))
                .collect::<Vec<_>>(),
            ["🧪 source", "✉ mail"]
        );
        assert_eq!(links[0].label("short"), None);
    }

    #[test]
    fn reasoning_links_keep_selectable_labels_and_support_web_mail_and_file_targets() {
        let blocks = parse(
            "[**🧪 docs**](https://example.test/a) [mail](mailto:user@example.test) [blocked](javascript:alert) [local](file:///etc/hosts)",
        );
        let [
            Block::Text {
                text, spans, links, ..
            },
        ] = blocks.as_slice()
        else {
            panic!("unexpected blocks {blocks:?}");
        };
        assert_eq!(text, "🧪 docs mail blocked local");
        assert_eq!(links.len(), 3);
        assert_eq!(&text[links[0].range.clone()], "🧪 docs");
        assert_eq!(links[0].target.display_key(), "https://example.test/a");
        assert_eq!(links[1].target.display_key(), "mailto:user@example.test");
        assert_eq!(
            links[2].target,
            LinkTarget::File {
                path: "/etc/hosts".into(),
                line: None,
                column: None,
            }
        );
        assert!(spans.iter().any(|(range, style)| {
            style.link && style.strong && &text[range.clone()] == "🧪 docs"
        }));
    }

    #[test]
    fn a_link_to_a_bare_file_name_is_a_file_link() {
        let blocks = parse("[note](release-note.md) and release-note.md in prose");
        let [Block::Text { links, .. }] = blocks.as_slice() else {
            panic!("unexpected blocks {blocks:?}");
        };
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target.display_key(), "release-note.md");
    }

    #[test]
    fn a_bare_file_name_link_needs_a_file_inside_the_session_folder() {
        let root = std::env::temp_dir().join(format!("ycoding-bare-link-{}", std::process::id()));
        let folder = root.join("project");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("release-note.md"), "note").unwrap();
        std::fs::write(root.join("outside.md"), "outside").unwrap();
        std::os::unix::fs::symlink(root.join("outside.md"), folder.join("escape.md")).unwrap();
        let target = |name: &str| LinkTarget::File {
            path: name.into(),
            line: None,
            column: None,
        };
        let directory = folder.to_str();
        assert!(target("release-note.md").present_in(directory));
        assert!(!target("absent.md").present_in(directory));
        assert!(!target("escape.md").present_in(directory));
        assert!(!target("release-note.md").present_in(None));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn bare_uris_file_urls_and_relative_paths_with_line_col_are_detected() {
        let blocks = parse(
            "See https://example.test/a, file:///tmp/demo.rs:12:4, `apps/desktop/src/ui.rs:1021:5`, and ./README.md:3.",
        );
        let [
            Block::Text {
                text, spans, links, ..
            },
        ] = blocks.as_slice()
        else {
            panic!("unexpected blocks {blocks:?}");
        };
        let actual: Vec<(&str, LinkTarget)> = links
            .iter()
            .map(|link| (&text[link.range.clone()], link.target.clone()))
            .collect();
        assert_eq!(
            actual,
            vec![
                (
                    "https://example.test/a",
                    LinkTarget::Url(url::Url::parse("https://example.test/a").unwrap())
                ),
                (
                    "file:///tmp/demo.rs:12:4",
                    LinkTarget::File {
                        path: "/tmp/demo.rs".into(),
                        line: Some(12),
                        column: Some(4),
                    }
                ),
                (
                    "apps/desktop/src/ui.rs:1021:5",
                    LinkTarget::File {
                        path: "apps/desktop/src/ui.rs".into(),
                        line: Some(1021),
                        column: Some(5),
                    }
                ),
                (
                    "./README.md:3",
                    LinkTarget::File {
                        path: "./README.md".into(),
                        line: Some(3),
                        column: None,
                    }
                ),
            ]
        );
        assert!(spans.iter().any(|(range, style)| {
            style.link && style.monospace && &text[range.clone()] == "apps/desktop/src/ui.rs:1021:5"
        }));
    }

    #[test]
    fn reasoning_markdown_keeps_selectable_text_and_exact_fenced_code() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/reasoning-markdown-journey.json"
        ))
        .unwrap();
        let blocks = parse(fixture["source"].as_str().unwrap());
        let [
            Block::Text {
                text: heading,
                spans: heading_spans,
                ..
            },
            Block::Text { text, spans, .. },
            Block::Text { text: first, .. },
            Block::Text { text: second, .. },
            Block::Code {
                language,
                text: code,
                quote_depth: 0,
                ..
            },
            Block::Text { text: html, .. },
        ] = blocks.as_slice()
        else {
            panic!("unexpected Markdown blocks: {blocks:?}");
        };
        assert_eq!(heading, "Plan");
        assert!(heading_spans[0].1.strong);
        assert_eq!(text, "Bold 🧪 and emphasis with --dry-run; gone.");
        assert!(
            spans
                .iter()
                .any(|(range, style)| style.strong && &text[range.clone()] == "Bold 🧪")
        );
        assert!(
            spans
                .iter()
                .any(|(range, style)| style.italic && &text[range.clone()] == "emphasis")
        );
        assert!(
            spans
                .iter()
                .any(|(range, style)| style.monospace && &text[range.clone()] == "--dry-run")
        );
        assert!(
            spans
                .iter()
                .any(|(range, style)| style.struck && &text[range.clone()] == "gone")
        );
        assert_eq!((first.as_str(), second.as_str()), ("1. First", "2. Second"));
        assert_eq!(Some(language.as_str()), fixture["language"].as_str());
        assert_eq!(Some(code.as_str()), fixture["code"].as_str());
        assert_eq!(html.trim(), "<span>literal</span>");
    }

    #[test]
    fn transcript_links_preserve_evidence_directories_and_percent_encoded_paths() {
        let (_, links) = plain_text_links(
            "Inspect ~/.ycoding/data/tasks/ses_abc/evidence-run4-xyz/ and ./evidence-run4/ now.",
        );
        assert_eq!(
            links
                .into_iter()
                .map(|link| link.target)
                .collect::<Vec<_>>(),
            vec![
                LinkTarget::File {
                    path: "~/.ycoding/data/tasks/ses_abc/evidence-run4-xyz/".into(),
                    line: None,
                    column: None,
                },
                LinkTarget::File {
                    path: "./evidence-run4/".into(),
                    line: None,
                    column: None,
                },
            ]
        );
        let (_, encoded) =
            plain_text_links("Open ~/.ycoding/data/tasks/ses_abc/evidence%20run4%20%E2%9C%93/");
        assert_eq!(
            encoded
                .into_iter()
                .map(|link| link.target)
                .collect::<Vec<_>>(),
            vec![LinkTarget::File {
                path: "~/.ycoding/data/tasks/ses_abc/evidence run4 ✓/".into(),
                line: None,
                column: None,
            }]
        );
    }
}
