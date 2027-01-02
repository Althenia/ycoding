use crate::style::Color;
use crate::{
    chrome,
    dialog::style,
    session::App,
    terminal::{self, Hit, Ink, Line, Node},
    wire::field,
};
use serde_json::Value;
use std::{borrow::Cow, collections::BTreeSet, sync::Arc};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb { r, g, b }
}

const BACKGROUND: Color = crate::chrome::BACKGROUND;
const SURFACE: Color = crate::dialog::PANEL;
const PROMPT: Color = chrome::PROMPT;
const TEXT: Color = chrome::BACKGROUND_TEXT;
const SUBDUED: Color = crate::chrome::SUBDUED;
const INFO: Color = crate::chrome::INFO;
const SUCCESS: Color = crate::chrome::SUCCESS;
const ERROR: Color = crate::chrome::ERROR;
const WARNING: Color = crate::chrome::WARNING;
const BORDER: Color = crate::chrome::BORDER;
const HEADING: Color = crate::theme::semantic(9);
const STRONG: Color = crate::theme::semantic(10);
const CODE: Color = crate::theme::semantic(14);
const LIST: Color = crate::theme::semantic(12);
const EMPHASIS: Color = crate::theme::semantic(11);
const LINK: Color = crate::theme::semantic(16);
const URL: Color = crate::theme::semantic(15);
const CODE_BLOCK: Color = crate::theme::semantic(17);
const RULE: Color = crate::theme::semantic(18);

pub(crate) fn activity_border(width: usize, closing: bool) -> Line {
    let mut canvas = Canvas::new(width);
    canvas.put(
        0,
        &well_edge(width.saturating_sub(ORIGIN + 2), closing),
        BORDER,
        false,
    );
    canvas.line()
}

fn well_edge(width: usize, closing: bool) -> String {
    let (left, right) = if closing {
        ("╰", "╯")
    } else {
        ("╭", "╮")
    };
    match width {
        0 => String::new(),
        1 => left.into(),
        _ => format!("{left}{}{right}", "─".repeat(width - 2)),
    }
}

type Glyph = (String, Color, bool);
type LinkedGlyph = (Glyph, Option<Arc<str>>);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MarkdownRow {
    pub glyphs: Vec<Glyph>,
    pub links: Vec<terminal::LinkSpan>,
    pub image: Option<ImageTarget>,
    pub table: Option<usize>,
    pub block: Option<Arc<str>>,
    explore: bool,
    pub copy: terminal::CopyMeta,
    pub decoration: bool,
}

impl MarkdownRow {
    fn plain(glyphs: Vec<Glyph>) -> Self {
        Self {
            glyphs,
            links: Vec::new(),
            image: None,
            table: None,
            block: None,
            explore: false,
            copy: terminal::CopyMeta::Normal,
            decoration: false,
        }
    }
}

#[derive(Default)]
pub(crate) struct MarkdownCache {
    width: usize,
    theme: String,
    parts: Vec<Option<(String, bool, Vec<MarkdownRow>)>>,
    #[cfg(test)]
    rebuilds: usize,
}

impl MarkdownCache {
    pub(crate) fn heap_bytes(&self, shared: &mut terminal::SharedBytes) -> usize {
        let mut bytes = self.theme.capacity()
            + self.parts.capacity() * size_of::<Option<(String, bool, Vec<MarkdownRow>)>>();
        for (text, _, rows) in self.parts.iter().flatten() {
            bytes += text.capacity() + rows.capacity() * size_of::<MarkdownRow>();
            for row in rows {
                bytes += row.glyphs.capacity() * size_of::<Glyph>()
                    + row
                        .glyphs
                        .iter()
                        .map(|glyph| glyph.0.capacity())
                        .sum::<usize>()
                    + row.links.capacity() * size_of::<terminal::LinkSpan>()
                    + row
                        .links
                        .iter()
                        .map(|link| link.url.capacity())
                        .sum::<usize>()
                    + row.block.as_ref().map_or(0, |block| block.len())
                    + row.copy.heap_bytes(shared)
                    + match &row.image {
                        Some(ImageTarget::Url(url) | ImageTarget::Attachment(url)) => {
                            url.capacity()
                        }
                        Some(ImageTarget::Data(image)) => shared.charge(image.bytes()),
                        None => 0,
                    };
            }
        }
        bytes
    }

    fn rows(
        &mut self,
        index: usize,
        text: &str,
        live: bool,
        width: usize,
        theme: &str,
    ) -> &[MarkdownRow] {
        if self.width != width || self.theme != theme {
            self.parts.clear();
            self.width = width;
            self.theme = theme.to_owned();
        }
        if self.parts.len() <= index {
            self.parts.resize_with(index + 1, || None);
        }
        if self.parts[index]
            .as_ref()
            .is_none_or(|(source, was_live, _)| source != text || *was_live != live)
        {
            self.parts[index] = Some((
                text.to_owned(),
                live,
                layout_markdown(text, width, theme, true, live),
            ));
            #[cfg(test)]
            {
                self.rebuilds += 1;
            }
        }
        &self.parts[index].as_ref().unwrap().2
    }

    #[cfg(test)]
    pub(crate) fn glyph_storage(&self) -> usize {
        self.parts
            .iter()
            .flatten()
            .flat_map(|(_, _, rows)| rows)
            .map(|row| std::mem::size_of_val(row.glyphs.as_slice()))
            .sum()
    }

    #[cfg(test)]
    pub(crate) fn rebuilds(&self) -> usize {
        self.rebuilds
    }
}

const ORIGIN: usize = 3;
const SPINNER: [&str; 6] = ["⠋", "⠙", "⠸", "⠴", "⠦", "⠇"];
const WHITE: Color = rgb(255, 255, 255);
const ADDED: Color = crate::chrome::SUCCESS;
const HINT: Color = chrome::LABEL;
const GUTTER: Color = crate::chrome::CHROME;
const ADDED_ROW: Color = chrome::GOOD;
pub(crate) const ADDED_GUTTER: Color = chrome::GOOD;
const REMOVED_ROW: Color = chrome::BAD;
pub(crate) const REMOVED_GUTTER: Color = chrome::BAD;

struct Canvas {
    cells: Vec<(Cow<'static, str>, Color, Color, bool)>,
    links: Vec<terminal::LinkSpan>,
}

impl Canvas {
    fn new(width: usize) -> Self {
        Self {
            cells: vec![(Cow::Borrowed(" "), TEXT, BACKGROUND, false); width],
            links: Vec::new(),
        }
    }

    fn fill(&mut self, from: usize, to: usize, bg: Color) {
        self.paint(from + ORIGIN, to + ORIGIN, bg);
    }

    fn paint(&mut self, from: usize, to: usize, bg: Color) {
        for cell in self.cells.iter_mut().take(to).skip(from) {
            cell.2 = bg;
        }
    }

    fn put(&mut self, x: usize, text: &str, fg: Color, bold: bool) -> usize {
        let glyphs = glyphs(text, fg, bold);
        self.glyphs(x, &glyphs)
    }

    fn glyphs(&mut self, x: usize, glyphs: &[Glyph]) -> usize {
        self.at(x + ORIGIN, glyphs) - ORIGIN
    }

    fn at(&mut self, mut x: usize, glyphs: &[Glyph]) -> usize {
        for (text, fg, bold) in glyphs {
            let cells = text.width();
            if cells == 0 {
                continue;
            }
            if x + cells > self.cells.len() {
                break;
            }
            let bg = self.cells[x].2;
            self.cells[x] = (Cow::Owned(text.clone()), *fg, bg, *bold);
            for offset in 1..cells {
                self.cells[x + offset].0 = Cow::Borrowed("");
            }
            x += cells;
        }
        x
    }

    fn add_links(&mut self, x: usize, links: &[terminal::LinkSpan]) {
        for link in links {
            let start = (link.cols.start + x + ORIGIN).min(self.cells.len());
            let end = (link.cols.end + x + ORIGIN).min(self.cells.len());
            if start < end {
                self.links.push(terminal::LinkSpan {
                    cols: start..end,
                    url: link.url.clone(),
                });
            }
        }
    }

    fn line(self) -> Line {
        let mut cell_bytes = Vec::with_capacity(self.cells.len());
        let mut byte_offset = 0;
        for (text, _, _, _) in &self.cells {
            let start = byte_offset;
            byte_offset += text.len();
            cell_bytes.push(start..byte_offset);
        }
        let mut links = self.links;
        let mut spans: Vec<(crate::style::ContentStyle, String)> = Vec::new();
        let mut last = None;
        for (text, fg, bg, bold) in self.cells {
            let key = (fg, bg, bold);
            match spans.last_mut() {
                Some((_, current)) if last == Some(key) => current.push_str(&text),
                _ => {
                    spans.push((
                        crate::theme::semantic_style(style(fg, bg, bold)),
                        text.into_owned(),
                    ));
                    last = Some(key);
                }
            }
        }
        let text = spans
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<String>();
        for (range, url) in terminal::scan_uris(&text) {
            let Some(col_start) = cell_bytes
                .iter()
                .position(|bytes| bytes.end > range.start && bytes.start < bytes.end)
            else {
                continue;
            };
            let col_end = cell_bytes
                .iter()
                .rposition(|bytes| bytes.start < range.end && bytes.start < bytes.end)
                .map_or(col_start + 1, |col| col + 1);
            let overlaps = links
                .iter()
                .any(|existing| existing.cols.start < col_end && col_start < existing.cols.end);
            if !overlaps && col_start < col_end {
                links.push(terminal::LinkSpan {
                    cols: col_start..col_end,
                    url,
                });
            }
        }
        let mut line = Line::new(text, Ink::Normal);
        line.spans = spans;
        line.links = links;
        line
    }
}

fn glyphs(text: &str, fg: Color, bold: bool) -> Vec<Glyph> {
    terminal::safe(text)
        .graphemes(true)
        .map(|part| (part.to_owned(), fg, bold))
        .collect()
}

fn glyph_width(glyphs: &[Glyph]) -> usize {
    glyphs.iter().map(|(text, _, _)| text.width()).sum()
}

fn wrap(glyphs: &[Glyph], width: usize) -> Vec<Vec<Glyph>> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current: Vec<Glyph> = Vec::new();
    let mut words: Vec<(usize, Vec<Glyph>)> = Vec::new();
    let mut gap = 0;
    let mut word = Vec::new();
    for glyph in glyphs {
        if glyph.0 == " " {
            if !word.is_empty() {
                words.push((gap, std::mem::take(&mut word)));
                gap = 0;
            }
            gap += 1;
        } else {
            word.push(glyph.clone());
        }
    }
    if !word.is_empty() {
        words.push((gap, word));
    }
    let mut used = 0;
    for (gap, word) in words {
        let size = glyph_width(&word);
        if !current.is_empty() && used + gap + size <= width {
            let space = (" ".to_owned(), word[0].1, false);
            current.extend(std::iter::repeat_n(space, gap));
            current.extend(word);
            used += gap + size;
            continue;
        }
        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            used = 0;
        } else if lines.is_empty() && gap + size <= width {
            current.extend(std::iter::repeat_n((" ".to_owned(), word[0].1, false), gap));
            used += gap;
        }
        for glyph in word {
            let cells = glyph.0.width();
            if used + cells > width {
                lines.push(std::mem::take(&mut current));
                used = 0;
            }
            current.push(glyph);
            used += cells;
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

fn plain_linked(glyphs: Vec<Glyph>) -> Vec<LinkedGlyph> {
    glyphs.into_iter().map(|glyph| (glyph, None)).collect()
}

fn text_linked(text: &str, fg: Color, bold: bool) -> Vec<LinkedGlyph> {
    let uris = terminal::scan_uris(text);
    if uris.is_empty() {
        return plain_linked(glyphs(text, fg, bold));
    }
    let mut result = Vec::new();
    let mut cursor = 0;
    for (range, url) in uris {
        if cursor < range.start {
            result.extend(plain_linked(glyphs(&text[cursor..range.start], fg, bold)));
        }
        let target: Arc<str> = Arc::from(url);
        for glyph in glyphs(&text[range.start..range.end], fg, bold) {
            result.push((glyph, Some(target.clone())));
        }
        cursor = range.end;
    }
    if cursor < text.len() {
        result.extend(plain_linked(glyphs(&text[cursor..], fg, bold)));
    }
    result
}

fn wrap_linked(glyphs: &[LinkedGlyph], width: usize) -> Vec<MarkdownRow> {
    let width = width.max(1);
    let mut lines: Vec<(Vec<LinkedGlyph>, terminal::CopyMeta)> = Vec::new();
    let mut current: Vec<LinkedGlyph> = Vec::new();
    let mut meta = terminal::CopyMeta::Normal;
    let mut words: Vec<(usize, Vec<LinkedGlyph>)> = Vec::new();
    let mut gap = 0;
    let mut word = Vec::new();
    for item in glyphs {
        if item.0.0 == " " {
            if !word.is_empty() {
                words.push((gap, std::mem::take(&mut word)));
                gap = 0;
            }
            gap += 1;
        } else {
            word.push(item.clone());
        }
    }
    if !word.is_empty() {
        words.push((gap, word));
    }
    let mut used = 0;
    for (gap, word) in words {
        let size: usize = word.iter().map(|(g, _)| g.0.width()).sum();
        if !current.is_empty() && used + gap + size <= width {
            let space = ((" ".to_owned(), word[0].0.1, false), None);
            current.extend(std::iter::repeat_n(space, gap));
            current.extend(word);
            used += gap + size;
            continue;
        }
        if !current.is_empty() {
            let next = terminal::CopyMeta::SoftWrap { space: gap > 0 };
            lines.push((
                std::mem::take(&mut current),
                std::mem::replace(&mut meta, next),
            ));
            used = 0;
        } else if lines.is_empty() && gap + size <= width {
            current.extend(std::iter::repeat_n(
                ((" ".to_owned(), word[0].0.1, false), None),
                gap,
            ));
            used += gap;
        }
        for item in word {
            let cells = item.0.0.width();
            if used + cells > width {
                let next = terminal::CopyMeta::SoftWrap { space: false };
                lines.push((
                    std::mem::take(&mut current),
                    std::mem::replace(&mut meta, next),
                ));
                used = 0;
            }
            current.push(item);
            used += cells;
        }
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push((current, meta));
    }
    lines
        .into_iter()
        .map(|(row, copy)| {
            let mut row_glyphs = Vec::with_capacity(row.len());
            let mut links: Vec<terminal::LinkSpan> = Vec::new();
            let mut col = 0;
            let mut active: Option<(usize, Arc<str>)> = None;
            for (glyph, link) in row {
                let w = glyph.0.width();
                row_glyphs.push(glyph);
                if w == 0 {
                    continue;
                }
                match (&active, link) {
                    (Some((start, current_url)), Some(url))
                        if Arc::ptr_eq(current_url, &url)
                            || current_url.as_ref() == url.as_ref() => {}
                    (Some((start, current_url)), next) => {
                        if *start < col {
                            links.push(terminal::LinkSpan {
                                cols: *start..col,
                                url: current_url.to_string(),
                            });
                        }
                        active = next.map(|url| (col, url));
                    }
                    (None, Some(url)) => {
                        active = Some((col, url));
                    }
                    (None, None) => {}
                }
                col += w;
            }
            if let Some((start, url)) = active
                && start < col
            {
                links.push(terminal::LinkSpan {
                    cols: start..col,
                    url: url.to_string(),
                });
            }
            MarkdownRow {
                glyphs: row_glyphs,
                links,
                image: None,
                table: None,
                block: None,
                explore: false,
                copy,
                decoration: false,
            }
        })
        .collect()
}

fn wrap_text_linked(text: &str, fg: Color, bold: bool, width: usize) -> Vec<MarkdownRow> {
    text.split('\n')
        .flat_map(|line| wrap_linked(&text_linked(line, fg, bold), width))
        .collect()
}

fn wrap_text(text: &str, fg: Color, bold: bool, width: usize) -> Vec<Vec<Glyph>> {
    text.split('\n')
        .flat_map(|line| wrap(&glyphs(line, fg, bold), width))
        .collect()
}

fn inline_linked(text: &str, base: Color) -> Vec<LinkedGlyph> {
    let mut result = Vec::new();
    for (index, row) in inline_rows_linked(text, base).into_iter().enumerate() {
        if index > 0 {
            result.push(((" ".to_owned(), base, false), None));
        }
        result.extend(row);
    }
    result
}

fn inline_rows_linked(text: &str, base: Color) -> Vec<Vec<LinkedGlyph>> {
    inline_events_linked(pulldown_cmark::Parser::new(text), base)
}

fn attach_bare_links(row: &mut [LinkedGlyph]) {
    let mut text = String::new();
    let mut glyph_bytes = Vec::with_capacity(row.len());
    for ((part, _, _), _) in row.iter() {
        let start = text.len();
        text.push_str(part);
        glyph_bytes.push(start..text.len());
    }
    for (range, url) in terminal::scan_uris(&text) {
        let target: Arc<str> = Arc::from(url);
        let mut indices = Vec::new();
        let mut blocked = false;
        for (index, bytes) in glyph_bytes.iter().enumerate() {
            if bytes.end > range.start && bytes.start < range.end {
                if row[index].1.is_some() || row[index].0.1 == CODE {
                    blocked = true;
                    break;
                }
                indices.push(index);
            }
        }
        if !blocked {
            for index in indices {
                row[index].1 = Some(target.clone());
            }
        }
    }
}

fn inline_events_linked<'a>(
    events: impl IntoIterator<Item = pulldown_cmark::Event<'a>>,
    base: Color,
) -> Vec<Vec<LinkedGlyph>> {
    use pulldown_cmark::{Event, Tag, TagEnd};
    let mut result = vec![Vec::new()];
    let mut styles = Vec::new();
    let mut links: Vec<(String, Option<Arc<str>>)> = Vec::new();
    for event in events {
        match event {
            Event::Start(Tag::Strong) => styles.push((STRONG, true)),
            Event::Start(Tag::Emphasis) => styles.push((EMPHASIS, false)),
            Event::Start(Tag::Link { dest_url, .. }) => {
                styles.push((LINK, false));
                let raw = dest_url.into_string();
                let target = terminal::allowed_uri(&raw).map(Arc::<str>::from);
                links.push((raw, target));
            }
            Event::End(TagEnd::Strong | TagEnd::Emphasis) => {
                styles.pop();
            }
            Event::End(TagEnd::Link) => {
                styles.pop();
                if let Some((raw, target)) = links.pop() {
                    let row = result.last_mut().unwrap();
                    for glyph in glyphs(&format!(" ({raw})"), URL, false) {
                        row.push((glyph, target.clone()));
                    }
                }
            }
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                let (fg, bold) = styles.last().copied().unwrap_or((base, false));
                let bold = bold || styles.iter().any(|(_, bold)| *bold);
                let row = result.last_mut().unwrap();
                let target = links.last().and_then(|(_, target)| target.clone());
                for glyph in glyphs(&text, fg, bold) {
                    row.push((glyph, target.clone()));
                }
            }
            Event::Code(text) => {
                let row = result.last_mut().unwrap();
                let target = links.last().and_then(|(_, target)| target.clone());
                for glyph in glyphs(&text, CODE, false) {
                    row.push((glyph, target.clone()));
                }
            }
            Event::SoftBreak | Event::HardBreak => result.push(Vec::new()),
            _ => {}
        }
    }
    for row in &mut result {
        attach_bare_links(row);
    }
    result
}

enum Block {
    Heading(String),
    Paragraph(String),
    List(Vec<(String, String)>),
    Code(String, Vec<String>),
    Quote(String),
    Rule,
    Table(Table),
    Image {
        alt: String,
        target: Option<ImageTarget>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ImageTarget {
    Url(String),
    Data(crate::graphics::store::Image),
    Attachment(String),
}

impl ImageTarget {
    fn picture(&self) -> Option<crate::graphics::Picture> {
        match self {
            Self::Url(_) => None,
            Self::Data(image) => Some(crate::graphics::Picture::Ready(image.clone())),
            Self::Attachment(digest) => Some(crate::graphics::Picture::Attachment(digest.clone())),
        }
    }
}

const PICTURE_COLS: usize = 48;
const PICTURE_ROWS: usize = 16;
const ATTACHMENT_ROWS: usize = 10;

fn picture_box(picture: &crate::graphics::Picture, room: usize) -> (usize, usize) {
    use crate::graphics::decode;
    let cols = room.clamp(1, PICTURE_COLS);
    let crate::graphics::Picture::Ready(image) = picture else {
        return (cols, ATTACHMENT_ROWS);
    };
    let Ok((_, width, height)) = decode::probe(image.bytes(), &decode::Limits::DEFAULT) else {
        return (cols, 1);
    };
    let (cell_width, cell_height) = decode::cell_px(decode::DEFAULT_CELL);
    let (fit_width, fit_height) = decode::fit(
        (width, height),
        (cols as u32 * cell_width, PICTURE_ROWS as u32 * cell_height),
        false,
    );
    (
        (fit_width.div_ceil(cell_width) as usize).clamp(1, cols),
        (fit_height.div_ceil(cell_height) as usize).clamp(1, PICTURE_ROWS),
    )
}

pub(crate) fn rgb_of(color: Color) -> [u8; 3] {
    match color {
        Color::Rgb { r, g, b } => [r, g, b],
        _ => [0, 0, 0],
    }
}

const IMAGE_DATA_LIMIT: usize = 20 * 1024 * 1024;
const IMAGE_DATA_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
const ATTACHMENT_PREFIX: &str = "ycoding-attachment://sha256/";

fn image_target(raw: &str) -> Option<ImageTarget> {
    if raw
        .chars()
        .any(|ch| ch.is_control() || crate::terminal_text::BIDI.contains(&ch))
    {
        return None;
    }
    if let Some(rest) = raw.strip_prefix("data:") {
        let (kind, payload) = rest.split_once(";base64,")?;
        if !IMAGE_DATA_TYPES.contains(&kind) {
            return None;
        }
        return decode_base64(payload)
            .map(|bytes| ImageTarget::Data(crate::graphics::store::Image::new(Arc::from(bytes))));
    }
    if let Some(digest) = raw.strip_prefix(ATTACHMENT_PREFIX) {
        let valid = digest.len() == 64
            && digest
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        return valid.then(|| ImageTarget::Attachment(digest.to_owned()));
    }
    let url = url::Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host().is_some())
        .then(|| ImageTarget::Url(url.into()))
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let padding = bytes.iter().rev().take_while(|byte| **byte == b'=').count();
    if padding > 2 || bytes.len() / 4 * 3 - padding > IMAGE_DATA_LIMIT {
        return None;
    }
    let mut output = Vec::with_capacity(bytes.len() / 4 * 3 - padding);
    let mut buffer = 0u32;
    let mut bits = 0;
    for byte in &bytes[..bytes.len() - padding] {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = buffer << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    (buffer == 0).then_some(output)
}

struct Table {
    alignments: Vec<pulldown_cmark::Alignment>,
    rows: Vec<Vec<TableCell>>,
}

struct TableCell {
    glyphs: Vec<Glyph>,
    plain: String,
    source: String,
}

impl Table {
    fn cells<'a>(&'a self, row: &'a [TableCell], pick: fn(&TableCell) -> &str) -> Vec<&'a str> {
        (0..self.alignments.len())
            .map(|index| row.get(index).map_or("", pick))
            .collect()
    }

    fn tsv(&self) -> String {
        self.rows
            .iter()
            .map(|row| self.cells(row, |cell| &cell.plain).join("\t"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn markdown(&self) -> String {
        use pulldown_cmark::Alignment;
        let line = |cells: Vec<&str>| format!("| {} |", cells.join(" | "));
        let mut lines = Vec::new();
        for (index, row) in self.rows.iter().enumerate() {
            lines.push(line(self.cells(row, |cell| &cell.source)));
            if index == 0 {
                lines.push(line(
                    self.alignments
                        .iter()
                        .map(|alignment| match alignment {
                            Alignment::None => "---",
                            Alignment::Left => ":---",
                            Alignment::Center => ":---:",
                            Alignment::Right => "---:",
                        })
                        .collect(),
                ));
            }
        }
        lines.join("\n")
    }
}

fn read_table<'a>(
    alignments: Vec<pulldown_cmark::Alignment>,
    text: &str,
    events: &mut impl Iterator<Item = (pulldown_cmark::Event<'a>, std::ops::Range<usize>)>,
) -> Table {
    use pulldown_cmark::{Event, Tag, TagEnd};
    let mut rows: Vec<Vec<TableCell>> = Vec::new();
    let mut header = false;
    while let Some((event, range)) = events.next() {
        match event {
            Event::Start(Tag::TableHead) => {
                header = true;
                rows.push(Vec::new());
            }
            Event::Start(Tag::TableRow) => rows.push(Vec::new()),
            Event::Start(Tag::TableCell) => {
                let content = events
                    .by_ref()
                    .map(|(event, _)| event)
                    .take_while(|event| !matches!(event, Event::End(TagEnd::TableCell)))
                    .collect::<Vec<_>>();
                let plain = content
                    .iter()
                    .filter_map(|event| match event {
                        Event::Text(text)
                        | Event::Code(text)
                        | Event::Html(text)
                        | Event::InlineHtml(text) => Some(text.as_ref()),
                        Event::SoftBreak | Event::HardBreak => Some(" "),
                        _ => None,
                    })
                    .collect::<String>()
                    .replace(['\t', '\n', '\r'], " ");
                let glyphs = inline_events_linked(content, TEXT)
                    .into_iter()
                    .flatten()
                    .map(|((text, color, bold), _)| (text, color, bold || header))
                    .collect();
                rows.last_mut().unwrap().push(TableCell {
                    glyphs,
                    plain,
                    source: {
                        let cell = text[range].trim();
                        let cell = cell.strip_prefix('|').unwrap_or(cell);
                        match cell.strip_suffix('|') {
                            Some(rest) if !rest.ends_with('\\') => rest,
                            _ => cell,
                        }
                        .trim()
                        .to_owned()
                    },
                });
            }
            Event::End(TagEnd::TableHead) => header = false,
            Event::End(TagEnd::Table) => break,
            _ => {}
        }
    }
    Table { alignments, rows }
}

enum QuotePart<'a> {
    Text(&'a str),
    Table(usize, Table),
}

fn quote_parts(text: &str) -> Vec<QuotePart<'_>> {
    use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
    let mut parts = Vec::new();
    let mut cursor = 0;
    let mut depth = 0;
    let mut events = Parser::new_ext(text, Options::ENABLE_TABLES).into_offset_iter();
    while let Some((event, range)) = events.next() {
        match event {
            Event::Start(Tag::BlockQuote(_)) => depth += 1,
            Event::End(TagEnd::BlockQuote(_)) => depth -= 1,
            Event::Start(Tag::Table(alignments)) => {
                let start = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
                parts.push(QuotePart::Text(&text[cursor..start]));
                cursor = range.end;
                parts.push(QuotePart::Table(
                    depth,
                    read_table(alignments, text, &mut events),
                ));
            }
            _ => {}
        }
    }
    parts.push(QuotePart::Text(&text[cursor..]));
    parts
}

fn render_quote(
    text: &str,
    width: usize,
    tables: &mut usize,
    expand_tables: bool,
) -> Vec<MarkdownRow> {
    let mut rows = Vec::new();
    for part in quote_parts(text) {
        match part {
            QuotePart::Text(segment) => rows.extend(
                render_quote_segment(segment, width)
                    .into_iter()
                    .map(MarkdownRow::plain),
            ),
            QuotePart::Table(depth, table) => {
                let prefix = glyphs(&"│ ".repeat(depth), TEXT, false);
                let shift = glyph_width(&prefix);
                for row in render_table(&table, width.saturating_sub(shift), expand_tables) {
                    rows.push(MarkdownRow {
                        glyphs: [prefix.as_slice(), row.glyphs.as_slice()].concat(),
                        table: Some(*tables),
                        copy: row.copy.shifted(shift),
                        ..row
                    });
                }
                *tables += 1;
            }
        }
    }
    rows
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum QuoteInk {
    Code,
    Link,
    Other,
}

#[derive(Clone, Copy, Debug, Default)]
struct QuoteStyle {
    ink: Option<QuoteInk>,
    bold: bool,
}

impl QuoteStyle {
    const PLAIN: Self = Self {
        ink: None,
        bold: false,
    };
    const BOLD: Self = Self {
        ink: None,
        bold: true,
    };
    const CODE: Self = Self {
        ink: Some(QuoteInk::Code),
        bold: false,
    };
    const LINK: Self = Self {
        ink: Some(QuoteInk::Link),
        bold: false,
    };
    const OTHER: Self = Self {
        ink: Some(QuoteInk::Other),
        bold: false,
    };

    fn patch(self, other: Self) -> Self {
        Self {
            ink: other.ink.or(self.ink),
            bold: self.bold || other.bold,
        }
    }
}

type QuoteSpan = (String, QuoteStyle);

#[derive(Default)]
struct QuoteWriter {
    lines: Vec<Vec<QuoteSpan>>,
    inline: Vec<QuoteStyle>,
    prefixes: usize,
    needs_newline: bool,
    code_line: Option<String>,
    heading_suffix: Option<String>,
    link: Option<String>,
    images: Vec<(String, QuoteStyle, Vec<QuoteSpan>)>,
    lists: Vec<Option<u64>>,
    items: Vec<(usize, usize)>,
    in_footnote: bool,
    in_description: bool,
}

impl QuoteWriter {
    fn run(mut self, text: &str) -> Vec<Vec<QuoteSpan>> {
        use pulldown_cmark::{Event, Options, Parser};
        let options = Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_HEADING_ATTRIBUTES
            | Options::ENABLE_SUPERSCRIPT
            | Options::ENABLE_SUBSCRIPT
            | Options::ENABLE_MATH
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_DEFINITION_LIST
            | Options::ENABLE_GFM
            | Options::ENABLE_TABLES;
        for event in Parser::new_ext(text, options) {
            match event {
                Event::Start(tag) => self.start(tag),
                Event::End(tag) => self.end(tag),
                Event::Text(text) => self.text(&text),
                Event::Code(code) => {
                    let style = if self.images.is_empty() {
                        QuoteStyle::CODE
                    } else {
                        self.style().patch(QuoteStyle::CODE)
                    };
                    self.push_span(code.into_string(), style);
                }
                Event::Html(html) => self.html_block(&html),
                Event::InlineHtml(html) => self.push_span(html.into_string(), self.style()),
                Event::FootnoteReference(label) => {
                    self.push_span(format!("[{label}]"), self.style());
                }
                Event::SoftBreak if self.images.is_empty() => {
                    self.push_span(" ".into(), QuoteStyle::PLAIN);
                }
                Event::HardBreak if self.images.is_empty() => self.push_line(Vec::new()),
                Event::SoftBreak | Event::HardBreak => self.push_span(" ".into(), self.style()),
                Event::Rule => {
                    if self.needs_newline {
                        self.push_line(Vec::new());
                    }
                    self.push_line(vec![("---".into(), QuoteStyle::PLAIN)]);
                    self.needs_newline = true;
                }
                Event::TaskListMarker(checked) => self.task_marker(checked),
                Event::InlineMath(math) => {
                    self.push_span(format!("${math}$"), self.style().patch(QuoteStyle::OTHER));
                }
                Event::DisplayMath(math) => {
                    if self.needs_newline {
                        self.push_line(Vec::new());
                    }
                    for (index, line) in format!("$${math}$$").lines().enumerate() {
                        if index > 0 {
                            self.push_line(Vec::new());
                        }
                        self.push_span(line.to_owned(), QuoteStyle::OTHER);
                    }
                    self.needs_newline = true;
                }
            }
        }
        self.lines
    }

    fn style(&self) -> QuoteStyle {
        self.inline.last().copied().unwrap_or_default()
    }

    fn push_style(&mut self, style: QuoteStyle) {
        self.inline.push(self.style().patch(style));
    }

    fn push_line(&mut self, mut line: Vec<QuoteSpan>) {
        if self.prefixes > 0 {
            let mut prefixed = vec![(">".to_owned(), QuoteStyle::PLAIN); self.prefixes];
            prefixed.push((" ".into(), QuoteStyle::PLAIN));
            prefixed.append(&mut line);
            line = prefixed;
        }
        self.lines.push(line);
    }

    fn push_span(&mut self, text: String, style: QuoteStyle) {
        if let Some((_, _, description)) = self.images.last_mut() {
            description.push((text, style));
        } else if let Some(line) = self.lines.last_mut() {
            line.push((text, style));
        } else {
            self.push_line(vec![(text, style)]);
        }
    }

    fn start(&mut self, tag: pulldown_cmark::Tag<'_>) {
        use pulldown_cmark::Tag;
        match tag {
            Tag::Paragraph => self.start_paragraph(),
            Tag::Heading {
                id, classes, attrs, ..
            } => {
                if self.needs_newline {
                    self.push_line(Vec::new());
                }
                self.push_line(Vec::new());
                let parts = id
                    .map(|id| format!("#{id}"))
                    .into_iter()
                    .chain(classes.iter().map(|class| format!(".{class}")))
                    .chain(attrs.iter().map(|(key, value)| match value {
                        Some(value) => format!("{key}={value}"),
                        None => key.to_string(),
                    }))
                    .collect::<Vec<_>>();
                self.heading_suffix =
                    (!parts.is_empty()).then(|| format!(" {{{}}}", parts.join(" ")));
                self.needs_newline = false;
            }
            Tag::BlockQuote(kind) => {
                if self.needs_newline {
                    self.push_line(Vec::new());
                    self.needs_newline = false;
                }
                self.prefixes += 1;
                if let Some(kind) = kind {
                    use pulldown_cmark::BlockQuoteKind;
                    let heading = match kind {
                        BlockQuoteKind::Note => "\u{2139}\u{FE0F} Note",
                        BlockQuoteKind::Tip => "\u{1F4A1} Tip",
                        BlockQuoteKind::Important => "\u{2757} Important",
                        BlockQuoteKind::Warning => "\u{26A0}\u{FE0F} Warning",
                        BlockQuoteKind::Caution => "\u{1F534} Caution",
                    };
                    self.push_line(Vec::new());
                    self.push_span(heading.into(), QuoteStyle::OTHER.patch(QuoteStyle::BOLD));
                    self.needs_newline = false;
                }
            }
            Tag::CodeBlock(_) => {
                if !self.lines.is_empty() {
                    self.push_line(Vec::new());
                }
                self.needs_newline = true;
                self.code_line = Some(String::new());
            }
            Tag::HtmlBlock => {
                if self.needs_newline {
                    self.push_line(Vec::new());
                }
                self.push_line(Vec::new());
                self.needs_newline = false;
            }
            Tag::List(start) => {
                if self.lists.is_empty() && self.needs_newline {
                    self.push_line(Vec::new());
                }
                self.lists.push(start);
            }
            Tag::Item => self.start_item(),
            Tag::FootnoteDefinition(label) => {
                if self.needs_newline {
                    self.push_line(Vec::new());
                }
                self.push_line(Vec::new());
                self.push_span(format!("[{label}]: "), QuoteStyle::PLAIN);
                self.in_footnote = true;
                self.needs_newline = false;
            }
            Tag::Emphasis | Tag::Strikethrough | Tag::Subscript | Tag::Superscript => {
                self.push_style(QuoteStyle::PLAIN);
            }
            Tag::Strong => self.push_style(QuoteStyle::BOLD),
            Tag::Link { dest_url, .. } => {
                self.link = Some(dest_url.into_string());
                self.push_style(QuoteStyle::LINK);
            }
            Tag::Image { dest_url, .. } => {
                self.push_style(QuoteStyle::PLAIN);
                self.images
                    .push((dest_url.into_string(), self.style(), Vec::new()));
            }
            Tag::DefinitionList => {
                if self.needs_newline {
                    self.push_line(Vec::new());
                }
                self.needs_newline = false;
            }
            Tag::DefinitionListTitle => {
                self.push_line(Vec::new());
                self.push_style(QuoteStyle::BOLD);
                self.needs_newline = false;
            }
            Tag::DefinitionListDefinition => {
                self.push_line(Vec::new());
                self.push_span(": ".into(), QuoteStyle::PLAIN);
                self.push_style(QuoteStyle::PLAIN);
                self.in_description = true;
                self.needs_newline = false;
            }
            Tag::Table(_)
            | Tag::TableHead
            | Tag::TableRow
            | Tag::TableCell
            | Tag::MetadataBlock(_) => {}
        }
    }

    fn end(&mut self, tag: pulldown_cmark::TagEnd) {
        use pulldown_cmark::TagEnd;
        match tag {
            TagEnd::Paragraph | TagEnd::HtmlBlock | TagEnd::DefinitionList => {
                self.needs_newline = true;
            }
            TagEnd::Heading(_) => {
                if let Some(suffix) = self.heading_suffix.take() {
                    self.push_span(suffix, QuoteStyle::PLAIN);
                }
                self.needs_newline = true;
            }
            TagEnd::BlockQuote(_) => {
                self.prefixes = self.prefixes.saturating_sub(1);
                self.needs_newline = true;
            }
            TagEnd::CodeBlock => {
                if let Some(line) = self.code_line.take().filter(|line| !line.is_empty()) {
                    self.code_row(&line);
                }
                self.needs_newline = true;
            }
            TagEnd::List(_) => {
                self.lists.pop();
                self.needs_newline = true;
            }
            TagEnd::Item => {
                self.items.pop();
            }
            TagEnd::FootnoteDefinition => {
                self.in_footnote = false;
                self.needs_newline = true;
            }
            TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Subscript
            | TagEnd::Superscript => {
                self.inline.pop();
            }
            TagEnd::Link => {
                self.inline.pop();
                if let Some(link) = self.link.take() {
                    self.push_span(" (".into(), QuoteStyle::PLAIN);
                    self.push_span(link, QuoteStyle::LINK);
                    self.push_span(")".into(), QuoteStyle::PLAIN);
                }
            }
            TagEnd::Image => {
                self.inline.pop();
                if let Some((destination, style, description)) = self.images.pop() {
                    let content = if !description.is_empty() {
                        description
                    } else if destination.is_empty() {
                        Vec::new()
                    } else {
                        vec![(destination, style)]
                    };
                    let indicator = if content.is_empty() {
                        "[img]"
                    } else {
                        "[img] "
                    };
                    self.push_span(indicator.into(), style);
                    for (text, style) in content {
                        self.push_span(text, style);
                    }
                }
            }
            TagEnd::DefinitionListTitle => {
                self.inline.pop();
                self.needs_newline = false;
            }
            TagEnd::DefinitionListDefinition => {
                self.inline.pop();
                self.in_description = false;
                self.needs_newline = false;
            }
            TagEnd::Table
            | TagEnd::TableHead
            | TagEnd::TableRow
            | TagEnd::TableCell
            | TagEnd::MetadataBlock(_) => {}
        }
    }

    fn start_paragraph(&mut self) {
        let marker_open = self.items.last().is_some_and(|&(line, spans)| {
            !self.needs_newline && self.lines.len() == line + 1 && self.lines[line].len() == spans
        });
        if marker_open || ((self.in_footnote || self.in_description) && !self.needs_newline) {
            return;
        }
        if self.needs_newline {
            self.push_line(Vec::new());
        }
        self.push_line(Vec::new());
        self.needs_newline = false;
    }

    fn start_item(&mut self) {
        let line = self.lines.len();
        self.push_line(Vec::new());
        let depth = self.lists.len();
        if let Some(index) = self.lists.last_mut() {
            let width = depth * 4 - 3;
            let marker = match index {
                None => " ".repeat(width - 1) + "- ",
                Some(index) => {
                    *index += 1;
                    format!("{:width$}. ", *index - 1)
                }
            };
            self.push_span(marker, QuoteStyle::PLAIN);
            let spans = self.lines[line].len();
            self.items.push((line, spans));
        }
        self.needs_newline = false;
    }

    fn task_marker(&mut self, checked: bool) {
        let marker = if checked { 'x' } else { ' ' };
        let Some(line) = self.lines.last_mut() else {
            self.push_span(format!("[{marker}] "), QuoteStyle::PLAIN);
            return;
        };
        if let Some((first, _)) = line.first_mut()
            && first.ends_with("- ")
        {
            first.truncate(first.len() - 2);
            first.push_str(&format!("- [{marker}] "));
            return;
        }
        let index = line.len().min(1);
        line.insert(index, (format!("[{marker}] "), QuoteStyle::PLAIN));
    }

    fn text(&mut self, text: &str) {
        if let Some(mut line) = self.code_line.take() {
            for part in text.split_inclusive('\n') {
                line.push_str(part);
                if part.ends_with('\n') {
                    self.code_row(&line);
                    line.clear();
                }
            }
            self.code_line = Some(line);
            return;
        }
        for (index, line) in text.lines().enumerate() {
            if self.needs_newline {
                self.push_line(Vec::new());
                self.needs_newline = false;
            }
            if index > 0 {
                self.push_line(Vec::new());
            }
            if !line.is_empty() || self.lines.last().is_none_or(Vec::is_empty) {
                self.push_span(line.to_owned(), self.style());
            }
        }
        self.needs_newline = false;
    }

    fn code_row(&mut self, line: &str) {
        let content = line.strip_suffix('\n').unwrap_or(line);
        let content = content.strip_suffix('\r').unwrap_or(content);
        self.push_line(vec![(content.to_owned(), self.style())]);
        self.needs_newline = false;
    }

    fn html_block(&mut self, html: &str) {
        for part in html.split_inclusive('\n') {
            if self.needs_newline {
                self.push_line(Vec::new());
                self.needs_newline = false;
            }
            let content = part.strip_suffix('\n').unwrap_or(part);
            let content = content.strip_suffix('\r').unwrap_or(content);
            if !content.is_empty() || self.lines.last().is_none_or(Vec::is_empty) {
                self.push_span(content.to_owned(), QuoteStyle::PLAIN);
            }
            self.needs_newline = part.ends_with('\n');
        }
    }
}

fn render_quote_segment(text: &str, width: usize) -> Vec<Vec<Glyph>> {
    QuoteWriter::default()
        .run(text)
        .into_iter()
        .flat_map(|line| {
            let mut output = Vec::new();
            let mut prefix = true;
            for (content, style) in line {
                let fg = match style.ink {
                    Some(QuoteInk::Code) => CODE,
                    Some(QuoteInk::Link) => LINK,
                    _ => TEXT,
                };
                if prefix && content == ">" {
                    if !output.is_empty() {
                        output.extend(glyphs(" ", fg, style.bold));
                    }
                    output.extend(glyphs("│", fg, style.bold));
                } else {
                    prefix = false;
                    output.extend(glyphs(&content, fg, style.bold));
                }
            }
            if glyph_width(&output) > width {
                wrap(&output, width)
            } else {
                vec![output]
            }
        })
        .collect()
}

fn render_table(table: &Table, width: usize, expand: bool) -> Vec<MarkdownRow> {
    use pulldown_cmark::Alignment;
    let alignments = &table.alignments;
    let rows = &table.rows;
    let columns = alignments.len();
    if columns == 0 || rows.is_empty() {
        return Vec::new();
    }
    let cell = |row: &[TableCell], index: usize| -> Vec<Glyph> {
        row.get(index)
            .map(|cell| cell.glyphs.clone())
            .unwrap_or_default()
    };
    if width < columns * 5 + 1 {
        let mut output = Vec::new();
        for row in rows.iter().skip(1) {
            for (index, body) in row.iter().enumerate() {
                let mut line = cell(&rows[0], index);
                line.extend(glyphs(": ", TEXT, false));
                line.extend(body.glyphs.clone());
                output.extend(wrap(&line, width));
            }
        }
        if rows.len() == 1 {
            for header in &rows[0] {
                output.extend(wrap(&header.glyphs, width));
            }
        }
        return output.into_iter().map(MarkdownRow::plain).collect();
    }
    let mut widths = (0..columns)
        .map(|index| {
            rows.iter()
                .filter_map(|row| row.get(index))
                .map(|cell| glyph_width(&cell.glyphs))
                .max()
                .unwrap_or(0)
                .max(2)
        })
        .collect::<Vec<_>>();
    let available = width - (columns * 3 + 1);
    while widths.iter().sum::<usize>() > available {
        let index = widths
            .iter()
            .enumerate()
            .max_by_key(|(_, value)| *value)
            .unwrap()
            .0;
        widths[index] -= 1;
    }
    if expand {
        let spare = available - widths.iter().sum::<usize>();
        for (index, width) in widths.iter_mut().enumerate() {
            *width += spare / columns + usize::from(index < spare % columns);
        }
    }
    let border = |left: &str, middle: &str, right: &str| {
        glyphs(
            &format!(
                "{left}{}{right}",
                widths
                    .iter()
                    .map(|width| "─".repeat(width + 2))
                    .collect::<Vec<_>>()
                    .join(middle)
            ),
            RULE,
            false,
        )
    };
    let decoration = |glyphs| MarkdownRow {
        decoration: true,
        ..MarkdownRow::plain(glyphs)
    };
    let markdown: Arc<str> = Arc::from(table.markdown());
    let id = {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        markdown.hash(&mut hasher);
        hasher.finish()
    };
    let mut cell_ranges = Vec::with_capacity(columns);
    let mut column = 1;
    for width in &widths {
        cell_ranges.push(column..column + width + 2);
        column += width + 3;
    }
    let mut output = vec![decoration(border("┌", "┬", "┐"))];
    for (row_index, row) in rows.iter().enumerate() {
        let cells = (0..columns)
            .map(|index| wrap(&cell(row, index), widths[index]))
            .collect::<Vec<_>>();
        let height = cells.iter().map(Vec::len).max().unwrap_or(1);
        for line_index in 0..height {
            let mut line = glyphs("│", RULE, false);
            for index in 0..columns {
                let cell = cells[index]
                    .get(line_index)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let extra = widths[index].saturating_sub(glyph_width(cell));
                let left = match alignments[index] {
                    Alignment::Right => extra,
                    Alignment::Center => extra / 2,
                    _ => 0,
                };
                line.extend(glyphs(&" ".repeat(left + 1), TEXT, false));
                line.extend_from_slice(cell);
                line.extend(glyphs(&" ".repeat(extra - left + 1), TEXT, false));
                line.extend(glyphs("│", RULE, false));
            }
            output.push(MarkdownRow {
                copy: terminal::CopyMeta::TableRow {
                    table: id,
                    markdown: markdown.clone(),
                    row: row_index,
                    rows: rows.len(),
                    cells: cell_ranges.clone(),
                    continuation: line_index > 0,
                },
                ..MarkdownRow::plain(line)
            });
        }
        if row_index + 1 < rows.len() {
            output.push(decoration(border("├", "┼", "┤")));
        }
    }
    output.push(decoration(border("└", "┴", "┘")));
    output
}

fn paragraph_blocks<'a>(
    text: &str,
    range: std::ops::Range<usize>,
    events: &mut impl Iterator<Item = (pulldown_cmark::Event<'a>, std::ops::Range<usize>)>,
    blocks: &mut Vec<Block>,
) {
    use pulldown_cmark::{Event, Tag, TagEnd};
    let mut cursor = range.start;
    let mut depth = 0usize;
    let push_text = |blocks: &mut Vec<Block>, source: &str| {
        let source = source.trim();
        if !source.is_empty() {
            blocks.push(Block::Paragraph(source.to_owned()));
        }
    };
    while let Some((event, inner)) = events.next() {
        match event {
            Event::End(TagEnd::Paragraph) => break,
            Event::Start(Tag::Image { dest_url, .. }) if depth == 0 => {
                let mut alt = String::new();
                let mut nested = 0usize;
                for (event, _) in events.by_ref() {
                    match event {
                        Event::Start(Tag::Image { .. }) => nested += 1,
                        Event::End(TagEnd::Image) if nested == 0 => break,
                        Event::End(TagEnd::Image) => nested -= 1,
                        Event::Text(text)
                        | Event::Code(text)
                        | Event::Html(text)
                        | Event::InlineHtml(text)
                        | Event::InlineMath(text)
                        | Event::DisplayMath(text) => alt.push_str(&text),
                        Event::SoftBreak | Event::HardBreak => alt.push(' '),
                        _ => {}
                    }
                }
                push_text(blocks, &text[cursor..inner.start]);
                blocks.push(Block::Image {
                    alt,
                    target: image_target(&dest_url),
                });
                cursor = inner.end;
            }
            Event::Start(_) => depth += 1,
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    push_text(blocks, &text[cursor..range.end]);
}

fn blocks(text: &str) -> Vec<Block> {
    use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
    let mut blocks = Vec::new();
    let mut events = Parser::new_ext(text, Options::ENABLE_TABLES).into_offset_iter();
    let mut lists: Vec<(Option<u64>, usize)> = Vec::new();
    let mut items = Vec::new();
    let mut item_tables = Vec::new();
    while let Some((event, range)) = events.next() {
        match event {
            Event::Start(Tag::Table(alignments)) => {
                if let Some(seen) = item_tables.last_mut() {
                    *seen = true;
                }
                if !items.is_empty() {
                    blocks.push(Block::List(std::mem::take(&mut items)));
                }
                blocks.push(Block::Table(read_table(alignments, text, &mut events)));
            }
            Event::Start(Tag::Heading { .. }) if lists.is_empty() => {
                let source = &text[range];
                let heading = source.lines().next().unwrap_or_default().trim();
                let heading = heading.trim_start_matches('#').trim();
                blocks.push(Block::Heading(heading.to_owned()));
            }
            Event::Start(Tag::Paragraph)
                if lists.is_empty() || item_tables.last() == Some(&true) =>
            {
                paragraph_blocks(text, range, &mut events, &mut blocks);
            }
            Event::Start(Tag::BlockQuote(_)) if lists.is_empty() => {
                blocks.push(Block::Quote(text[range].to_owned()));
                let mut depth = 1;
                for (event, _) in events.by_ref() {
                    match event {
                        Event::Start(Tag::BlockQuote(_)) => depth += 1,
                        Event::End(TagEnd::BlockQuote(_)) => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                if !items.is_empty() {
                    blocks.push(Block::List(std::mem::take(&mut items)));
                }
                let info = match kind {
                    CodeBlockKind::Fenced(info) => info.into_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                let mut content = String::new();
                for (event, _) in events.by_ref() {
                    match event {
                        Event::Text(text) => content.push_str(&text),
                        Event::End(TagEnd::CodeBlock) => break,
                        _ => {}
                    }
                }
                blocks.push(Block::Code(
                    info,
                    content.lines().map(str::to_owned).collect(),
                ));
            }
            Event::Rule if lists.is_empty() => blocks.push(Block::Rule),
            Event::Start(Tag::List(start)) => lists.push((start, 0)),
            Event::End(TagEnd::List(_)) => {
                lists.pop();
                if lists.is_empty() && !items.is_empty() {
                    blocks.push(Block::List(std::mem::take(&mut items)));
                }
            }
            Event::Start(Tag::Item) => {
                item_tables.push(false);
                let item = &text[range];
                let table_start = Parser::new_ext(item, Options::ENABLE_TABLES)
                    .into_offset_iter()
                    .find_map(|(event, range)| {
                        matches!(event, Event::Start(Tag::Table(_))).then_some(range.start)
                    })
                    .unwrap_or(item.len());
                let mut source_lines = item[..table_start].lines();
                let source = source_lines.next().unwrap_or_default().trim_start();
                let (start, count) = lists.last_mut().expect("list item");
                let marker = if let Some(start) = start {
                    let marker = format!("{}.", *start + *count as u64);
                    *count += 1;
                    marker
                } else {
                    source.chars().next().unwrap_or('-').to_string()
                };
                let mut body = source
                    .split_once(' ')
                    .map_or("", |(_, body)| body)
                    .trim()
                    .to_owned();
                for continuation in source_lines {
                    let continuation = continuation.trim();
                    if continuation.is_empty()
                        || continuation.starts_with("```")
                        || continuation.starts_with("~~~")
                        || continuation.starts_with("- ")
                        || continuation.starts_with("* ")
                        || continuation.starts_with("+ ")
                    {
                        break;
                    }
                    body.push(' ');
                    body.push_str(continuation);
                }
                items.push((
                    format!("{}{}", "  ".repeat(lists.len().saturating_sub(1)), marker),
                    body,
                ));
            }
            Event::End(TagEnd::Item) => {
                item_tables.pop();
            }
            _ => {}
        }
    }
    blocks
}

fn markdown_rows(text: &str, width: usize, theme: &str) -> Vec<MarkdownRow> {
    layout_markdown(text, width, theme, false, false)
}

fn answer_row(spans: &[crate::answer::Span]) -> Vec<Glyph> {
    spans
        .iter()
        .flat_map(|(text, fg, bold)| glyphs(text, *fg, *bold))
        .collect()
}

fn layout_markdown(
    text: &str,
    width: usize,
    theme: &str,
    expand_tables: bool,
    live: bool,
) -> Vec<MarkdownRow> {
    use ycoding_schema::atelier::Segment;
    let Some(compiled) = crate::answer::compiled(text, live) else {
        return layout_plain(text, width, theme, expand_tables);
    };
    let mut rows = Vec::new();
    let mut tables = 0;
    for segment in &compiled.segments {
        if matches!(segment, Segment::Text(text) if text.trim().is_empty()) {
            continue;
        }
        if !rows.is_empty() {
            rows.push(MarkdownRow::plain(Vec::new()));
        }
        let spans = match segment {
            Segment::Text(text) => {
                let mut seen = 0;
                for mut row in layout_plain(text, width, theme, expand_tables) {
                    if let Some(table) = row.table {
                        seen = seen.max(table + 1);
                        row.table = Some(tables + table);
                    }
                    rows.push(row);
                }
                tables += seen;
                continue;
            }
            Segment::Block(id) => {
                let Some(block) = compiled.block(id) else {
                    continue;
                };
                let id: Arc<str> = Arc::from(id.as_str());
                for (index, spans) in
                    crate::answer::summary(block, crate::answer::rejected(&compiled, block), width)
                        .into_iter()
                        .enumerate()
                {
                    for mut row in wrap_linked(&plain_linked(answer_row(&spans)), width) {
                        row.block = Some(id.clone());
                        rows.push(row);
                    }
                    if index == 0
                        && let Some(title) = rows.last_mut()
                    {
                        title.explore = true;
                    }
                }
                continue;
            }
            Segment::Legacy(index) => compiled
                .legacy
                .get(*index)
                .map(crate::answer::legacy)
                .unwrap_or_default(),
            Segment::Issue(index) => compiled
                .issues
                .get(*index)
                .map(|issue| {
                    let message = if issue.code == ycoding_client::atelier::spec::IssueCode::Partial
                    {
                        ycoding_client::wording::INTERRUPTED_VIEW
                    } else {
                        issue.code.message()
                    };
                    vec![vec![(format!("⚠ {message}"), WARNING, false)]]
                })
                .unwrap_or_default(),
            Segment::Pending => vec![vec![(
                "Preparing interactive answer…".to_owned(),
                SUBDUED,
                false,
            )]],
        };
        for row in spans {
            rows.extend(
                wrap(&answer_row(&row), width)
                    .into_iter()
                    .map(MarkdownRow::plain),
            );
        }
    }
    rows
}

fn layout_plain(text: &str, width: usize, theme: &str, expand_tables: bool) -> Vec<MarkdownRow> {
    let mut rows = Vec::new();
    let plain_row = MarkdownRow::plain;
    let mut tables = 0;
    for (index, block) in blocks(text).into_iter().enumerate() {
        if index > 0 {
            rows.push(plain_row(Vec::new()));
        }
        match block {
            Block::Heading(text) => rows.extend(wrap_linked(
                &inline_linked(&text, HEADING)
                    .into_iter()
                    .map(|((text, fg, _), link)| ((text, fg, true), link))
                    .collect::<Vec<_>>(),
                width,
            )),
            Block::Paragraph(text) => {
                for line in inline_rows_linked(&text, TEXT) {
                    rows.extend(wrap_linked(&line, width));
                }
            }
            Block::Quote(quote) => {
                rows.extend(render_quote(&quote, width, &mut tables, expand_tables))
            }
            Block::Rule => rows.push(MarkdownRow {
                decoration: true,
                ..plain_row(glyphs(&"─".repeat(width), RULE, false))
            }),
            Block::Table(table) => {
                rows.extend(
                    render_table(&table, width, expand_tables)
                        .into_iter()
                        .map(|row| MarkdownRow {
                            table: Some(tables),
                            ..row
                        }),
                );
                tables += 1;
            }
            Block::Image { alt, target } => rows.extend(image_rows(&alt, target, width)),
            Block::List(items) => {
                for (marker, text) in items {
                    let mut item = plain_linked(glyphs(&marker, LIST, false));
                    item.push(((" ".into(), TEXT, false), None));
                    item.extend(inline_linked(&text, TEXT));
                    rows.extend(wrap_linked(&item, width));
                }
            }
            Block::Code(info, lines) => {
                let styled = crate::highlight::fence(&info).and_then(|filetype| {
                    crate::highlight::lines(filetype, &lines.join("\n"), theme)
                });
                let lines = match styled {
                    Some(styled) => styled
                        .iter()
                        .map(|runs| {
                            runs.iter()
                                .flat_map(|(text, ink)| glyphs(text, ink.fg, ink.bold))
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>(),
                    None => lines
                        .iter()
                        .map(|line| glyphs(line, CODE_BLOCK, false))
                        .collect(),
                };
                for code in lines {
                    let mut row = plain_row(Vec::new());
                    let mut used = 0;
                    for glyph in code {
                        let cells = glyph.0.width();
                        if used > 0 && used + cells > width {
                            rows.push(row);
                            row = plain_row(Vec::new());
                            row.copy = terminal::CopyMeta::SoftWrap { space: false };
                            used = 0;
                        }
                        row.glyphs.push(glyph);
                        used += cells;
                    }
                    rows.push(row);
                }
            }
        }
    }
    rows
}

fn image_rows(alt: &str, target: Option<ImageTarget>, width: usize) -> Vec<MarkdownRow> {
    let Some(target) = target else {
        return wrap(&glyphs(&format!("[image: {alt}]"), TEXT, false), width)
            .into_iter()
            .map(MarkdownRow::plain)
            .collect();
    };
    let width = width.max(1);
    let mut label = glyphs("▣", LIST, false);
    if !alt.is_empty() {
        let fg = if matches!(target, ImageTarget::Url(_)) {
            LINK
        } else {
            TEXT
        };
        label.push((" ".into(), TEXT, false));
        label.extend(glyphs(alt, fg, false));
    }
    if glyph_width(&label) > width {
        let mut kept = Vec::new();
        let mut used = 0;
        for glyph in label {
            let cells = glyph.0.width();
            if used + cells + 1 > width {
                break;
            }
            used += cells;
            kept.push(glyph);
        }
        kept.push(("…".into(), TEXT, false));
        label = kept;
    }
    let links = match &target {
        ImageTarget::Url(url) => vec![terminal::LinkSpan {
            cols: 0..glyph_width(&label),
            url: url.clone(),
        }],
        _ => Vec::new(),
    };
    vec![MarkdownRow {
        links,
        image: Some(target),
        ..MarkdownRow::plain(label)
    }]
}

#[cfg(test)]
pub(crate) fn markdown_images(text: &str) -> Vec<(String, ImageTarget)> {
    blocks(text)
        .into_iter()
        .filter_map(|block| match block {
            Block::Image {
                alt,
                target: Some(target),
            } => Some((alt, target)),
            _ => None,
        })
        .collect()
}

pub(crate) fn transcript_table(
    messages: &[Value],
    message: &str,
    part: &str,
    table: usize,
) -> Option<(String, String)> {
    let index = part.strip_prefix("text:")?.parse::<usize>().ok()?;
    let text = messages
        .iter()
        .find(|item| field(item, "id") == Some(message))?["content"]
        .as_array()?
        .iter()
        .filter(|part| field(part, "type") == Some("text"))
        .nth(index)?["text"]
        .as_str()?;
    table_copy_text(text, table)
}

pub(crate) fn table_copy_text(text: &str, index: usize) -> Option<(String, String)> {
    blocks(text)
        .into_iter()
        .flat_map(|block| match block {
            Block::Table(table) => vec![table],
            Block::Quote(quote) => quote_parts(&quote)
                .into_iter()
                .filter_map(|part| match part {
                    QuotePart::Table(_, table) => Some(table),
                    QuotePart::Text(_) => None,
                })
                .collect(),
            _ => Vec::new(),
        })
        .nth(index)
        .map(|table| (table.tsv(), table.markdown()))
}

#[cfg(test)]
pub(crate) fn markdown_table_rows(
    text: &str,
    width: usize,
    theme: &str,
) -> Vec<std::ops::Range<usize>> {
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    for (row, line) in markdown_rows(text, width, theme).iter().enumerate() {
        match line.table {
            Some(table) if table == ranges.len() => ranges.push(row..row + 1),
            Some(table) => ranges[table].end = row + 1,
            None => {}
        }
    }
    ranges
}

#[cfg(test)]
fn markdown(text: &str, width: usize, theme: &str) -> Vec<Vec<Glyph>> {
    markdown_rows(text, width, theme)
        .into_iter()
        .map(|row| row.glyphs)
        .collect()
}

fn concealed(text: &str, width: usize) -> Vec<MarkdownRow> {
    text.split('\n')
        .flat_map(|line| wrap_linked(&inline_linked(line, TEXT), width))
        .collect()
}

pub(crate) fn highlight_find(lines: &mut [Line], query: &str, mut nth: usize) {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return;
    }
    let mut text = String::new();
    for group in
        lines.chunk_by_mut(|_, line| matches!(line.copy, terminal::CopyMeta::SoftWrap { .. }))
    {
        text.clear();
        for line in group.iter() {
            if matches!(line.selectable, terminal::SelectionArea::None) {
                continue;
            }
            if matches!(line.copy, terminal::CopyMeta::SoftWrap { space: true }) {
                text.push(' ');
            }
            text.push_str(line.text.trim());
        }
        let lower = text.to_lowercase();
        for (at, _) in lower.match_indices(&query) {
            if nth != 0 {
                nth -= 1;
                continue;
            }
            let end = at + query.len();
            let mut offset = 0;
            for line in group {
                if matches!(line.selectable, terminal::SelectionArea::None) {
                    continue;
                }
                offset += usize::from(matches!(
                    line.copy,
                    terminal::CopyMeta::SoftWrap { space: true }
                ));
                let body = line.text.trim();
                let mut col = terminal::cell_width(
                    &line.text[..line.text.len() - line.text.trim_start().len()],
                );
                let mut start = None;
                for glyph in body.graphemes(true) {
                    offset += glyph
                        .chars()
                        .flat_map(char::to_lowercase)
                        .map(char::len_utf8)
                        .sum::<usize>();
                    if offset > at {
                        start.get_or_insert(col);
                    }
                    col += glyph.width();
                    if offset >= end {
                        break;
                    }
                }
                if let Some(start) = start {
                    let mut cells = terminal::cells(line, terminal::cell_width(&line.text));
                    for (ink, _) in cells.iter_mut().take(col).skip(start) {
                        ink.foreground_color = Some(chrome::ON_ACCENT);
                        ink.background_color = Some(chrome::ACTIVE);
                        ink.underline_color = None;
                    }
                    line.spans = cells;
                }
                if offset >= end {
                    break;
                }
            }
            return;
        }
    }
}

struct Frame<'a> {
    width: usize,
    lines: Vec<Line>,
    now: u64,
    still: bool,
    message: &'a str,
    toggled: &'a BTreeSet<Hit>,
    shells: &'a [crate::shell::Shell],
    find: Option<(&'a crate::find::Match, &'a App)>,
    clipped: bool,
    diff_preference: Option<bool>,
    compact: bool,
}

impl Frame<'_> {
    fn hit(&self, part: &str, target: &str) -> Hit {
        Hit::Toggle {
            message: self.message.to_owned(),
            part: part.to_owned(),
            target: target.to_owned(),
        }
    }

    fn toggled(&self, part: &str, target: &str) -> bool {
        self.toggled.contains(&self.hit(part, target))
    }

    fn push(&mut self, canvas: Canvas, hit: Option<Hit>) {
        let mut line = canvas.line();
        line.hit = hit;
        self.lines.push(line);
    }

    fn canvas(&self) -> Canvas {
        Canvas::new(self.width + 4)
    }

    fn highlight(&mut self, start: usize, part: &str) {
        if let Some((found, app)) = self.find
            && found.message == self.message
            && found.part == part
        {
            highlight_find(
                &mut self.lines[start..],
                &crate::find::query(app),
                found.nth,
            );
        }
    }

    fn span(&self) -> usize {
        self.width.saturating_sub(1)
    }

    fn blank(&mut self) {
        let doubled = self
            .lines
            .last()
            .is_some_and(|line| line.text.trim().is_empty());
        if self.compact && doubled {
            return;
        }
        let canvas = self.canvas();
        self.lines.push(canvas.line());
    }

    fn row(&mut self, x: usize, glyphs: &[Glyph]) {
        let mut canvas = self.canvas();
        canvas.glyphs(x, glyphs);
        self.lines.push(canvas.line());
    }

    fn picture(&mut self, x: usize, picture: crate::graphics::Picture, label: &str) {
        let (cols, rows) = picture_box(&picture, self.span().saturating_sub(x));
        let background = rgb_of(BACKGROUND);
        for slice in crate::graphics::Slice::rows(
            picture,
            label,
            (x + ORIGIN) as u16,
            cols as u16,
            rows as u16,
            background,
        ) {
            let mut line = self
                .canvas()
                .line()
                .with_images(self.width + 4, vec![slice]);
            line.selectable = terminal::SelectionArea::None;
            self.lines.push(line);
        }
    }

    fn linked_row(&mut self, x: usize, row: &MarkdownRow) {
        if let Some(picture) = row.image.as_ref().and_then(ImageTarget::picture) {
            let label = row
                .glyphs
                .iter()
                .map(|(text, _, _)| text.as_str())
                .collect::<String>();
            let label = label.trim_start_matches('▣').trim();
            self.picture(x, picture, if label.is_empty() { "image" } else { label });
        }
        let mut canvas = self.canvas();
        canvas.glyphs(x, &row.glyphs);
        canvas.add_links(x, &row.links);
        let mut line = canvas.line();
        line.copy = row.copy.shifted(x + ORIGIN);
        line.selectable = if row.decoration {
            terminal::SelectionArea::None
        } else {
            terminal::SelectionArea::Text(x + ORIGIN..self.width + 4)
        };
        self.lines.push(line);
    }

    fn text(&mut self, x: usize, text: &str, fg: Color) {
        for row in wrap_text_linked(text, fg, false, self.span().saturating_sub(x)) {
            self.linked_row(x, &row);
        }
    }

    fn activity(&mut self, marker: (&str, Color), label: &[Glyph], status: &[Glyph]) {
        let mut row = self.canvas();
        row.put(
            0,
            if marker.0 == "ok" { "✓" } else { marker.0 },
            marker.1,
            false,
        );
        if marker.0 == ".." {
            let frame = if self.still {
                "⋯"
            } else {
                SPINNER[crate::ink::step(self.now) % SPINNER.len()]
            };
            row.put(2, frame, marker.1, false);
        }
        let mut extra = Vec::new();
        let label = match label.iter().position(|glyph| glyph.0 == "\n") {
            Some(split) => {
                let mut rest = &label[split + 1..];
                while let Some(next) = rest.iter().position(|glyph| glyph.0 == "\n") {
                    extra.push(rest[..next].to_vec());
                    rest = &rest[next + 1..];
                }
                extra.push(rest.to_vec());
                &label[..split]
            }
            None => label,
        };
        let status_width = glyph_width(status);
        let room = self
            .width
            .saturating_sub(7 + status_width)
            .max(1)
            .min(self.span().saturating_sub(6 + status_width));
        let label = if glyph_width(label) > room {
            let mut kept = Vec::new();
            for glyph in label {
                if glyph_width(&kept) + glyph.0.width() + 1 > room {
                    break;
                }
                kept.push(glyph.clone());
            }
            kept.push(("…".into(), label[0].1, false));
            kept
        } else {
            label.to_vec()
        };
        row.glyphs(4, &label);
        let ink = status.first().map_or(SUBDUED, |glyph| glyph.1);
        let status = [(" ".to_owned(), ink, false)]
            .into_iter()
            .chain(status.iter().cloned())
            .chain([(" ".to_owned(), ink, false)])
            .collect::<Vec<_>>();
        let start = self.span().saturating_sub(status_width + 2);
        row.glyphs(start, &status);
        self.lines.push(row.line());
        for line in extra {
            let mut row = self.canvas();
            row.glyphs(4, &line);
            self.lines.push(row.line());
        }
    }
}

pub(crate) const DOT_SPINNER: [&str; 3] = ["..●", ".●.", "●.."];

pub(crate) fn sending_spinner(now: u64, still: bool) -> &'static str {
    if still {
        "⋯"
    } else {
        DOT_SPINNER[crate::ink::step(now) % DOT_SPINNER.len()]
    }
}

pub(crate) struct Receipt {
    pub label: String,
    pub color: Color,
    pub retry: bool,
}

pub(crate) fn receipt(app: &App, message: &Value, now: u64, still: bool) -> Receipt {
    let id = field(message, "id");
    if let Some(receipt) = id.and_then(|id| app.submission(id))
        && message["time"]["consumed"].is_null()
    {
        use crate::session::{Delivery, SendState};
        if app.send_refused(receipt) {
            return Receipt {
                label: "Not sent".into(),
                color: SUBDUED,
                retry: app.can_retry_send(),
            };
        }
        let label = match receipt.state {
            SendState::Sent if receipt.delivery() == Delivery::Queue => "✓ Queued",
            SendState::Sent => "✓",
            _ => sending_spinner(now, still),
        };
        return Receipt {
            label: label.into(),
            color: SUBDUED,
            retry: false,
        };
    }
    if message["time"]["consumed"].is_number() {
        return Receipt {
            label: "✓✓".into(),
            color: INFO,
            retry: false,
        };
    }
    if message["delivery"] == "queue" {
        return Receipt {
            label: "✓ Queued".into(),
            color: SUBDUED,
            retry: false,
        };
    }
    Receipt {
        label: "✓".into(),
        color: SUBDUED,
        retry: false,
    }
}

pub(crate) fn dot_assistant(
    text: &str,
    footer: Option<&str>,
    width: usize,
    theme: &str,
) -> Vec<Line> {
    let none = BTreeSet::new();
    let mut frame = Frame {
        width,
        lines: Vec::new(),
        now: 0,
        still: true,
        message: "",
        toggled: &none,
        shells: &[],
        find: None,
        clipped: false,
        diff_preference: None,
        compact: false,
    };
    if text.trim().is_empty() {
        return frame.lines;
    }
    frame.blank();
    frame.row(0, &glyphs("DOT", SUCCESS, true));
    frame.blank();
    for row in markdown_rows(text, frame.span(), theme) {
        frame.linked_row(0, &row);
    }
    if let Some(meta) = footer.filter(|meta| !meta.trim().is_empty()) {
        frame.blank();
        frame.row(0, &glyphs(meta, SUBDUED, false));
    }
    frame.lines
}

pub(crate) fn dot_activity(
    marker: (&str, Color),
    label: &str,
    detail: &str,
    status: (&str, Color),
    width: usize,
    now: u64,
    still: bool,
) -> Vec<Line> {
    let none = BTreeSet::new();
    let mut frame = Frame {
        width,
        lines: Vec::new(),
        now,
        still,
        message: "",
        toggled: &none,
        shells: &[],
        find: None,
        clipped: false,
        diff_preference: None,
        compact: false,
    };
    let mut text = glyphs(label, TEXT, false);
    if !detail.is_empty() {
        text.extend(glyphs("  ", SUBDUED, false));
        text.extend(glyphs(detail, SUBDUED, false));
    }
    let status = glyphs(status.0, status.1, false);
    frame.activity(marker, &text, &status);
    frame.lines
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn user(
    text: &str,
    files: &[Value],
    skills: &[Value],
    receipt: &Receipt,
    width: usize,
    theme: &str,
    now: u64,
    still: bool,
) -> Vec<Line> {
    user_as(None, text, files, skills, receipt, width, theme, now, still)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Prompt {
    pub continuation: bool,
    pub position: Option<(usize, usize)>,
    pub selected: bool,
    pub feedback: Option<bool>,
    pub minute: Option<i64>,
    pub speaker: Option<&'static str>,
}

pub(crate) fn displayed_minute(app: &App, message: &Value) -> Option<i64> {
    let ms = message["time"]["created"].as_i64()?;
    let offset = app
        .transcript
        .zone
        .unwrap_or_else(|| crate::fork::local_offset(ms));
    Some((ms.div_euclid(1_000) + offset).div_euclid(60))
}

pub(crate) fn clock(minute: i64) -> String {
    let minutes = minute.rem_euclid(1440);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

const TWIG_MIN_WIDTH: usize = 90;

#[allow(clippy::too_many_arguments)]
pub(crate) fn user_as(
    prompt: Option<Prompt>,
    text: &str,
    files: &[Value],
    skills: &[Value],
    receipt: &Receipt,
    width: usize,
    theme: &str,
    now: u64,
    still: bool,
) -> Vec<Line> {
    let none = BTreeSet::new();
    let mut frame = Frame {
        width,
        lines: Vec::new(),
        now,
        still,
        message: "",
        toggled: &none,
        shells: &[],
        find: None,
        clipped: false,
        diff_preference: None,
        compact: false,
    };
    if text.trim().is_empty() && files.is_empty() {
        return frame.lines;
    }
    let focus = prompt.is_some();
    let group = prompt.unwrap_or_default();
    if !focus {
        frame.blank();
    }
    let cap = if focus {
        width.saturating_sub(2).max(1)
    } else {
        ((width * 6 / 10).saturating_sub(4)).max(20)
    };
    let chips = files
        .iter()
        .map(|file| {
            let name = field(file, "name")
                .map(str::to_owned)
                .or_else(|| field(file, "uri").map(str::to_owned))
                .or_else(|| {
                    field(&file["content"], "digest")
                        .map(|digest| format!("ycoding-attachment://sha256/{digest}"))
                })
                .unwrap_or_default();
            let kind = if file["mime"] == "application/x-directory" {
                "dir"
            } else {
                "file"
            };
            (format!(" {kind} "), format!(" {name} "))
        })
        .collect::<Vec<_>>();
    let longest = text
        .split('\n')
        .map(|line| terminal::cell_width(&terminal::safe(line)).min(cap))
        .chain(std::iter::once(
            chips
                .iter()
                .map(|(kind, name)| {
                    terminal::cell_width(&terminal::safe(kind))
                        + terminal::cell_width(&terminal::safe(name))
                })
                .sum::<usize>()
                .saturating_add(chips.len().saturating_sub(1))
                .min(cap),
        ))
        .max()
        .unwrap_or(1)
        .max(1);
    let pictures = files
        .iter()
        .filter(|file| field(file, "mime").is_some_and(|mime| mime.starts_with("image/")))
        .filter_map(|file| {
            let digest = field(&file["content"], "digest")?;
            Some((
                crate::graphics::Picture::Attachment(digest.to_owned()),
                field(file, "name").unwrap_or(digest).to_owned(),
            ))
        })
        .collect::<Vec<_>>();
    let inner = if pictures.is_empty() {
        longest.min(cap)
    } else {
        longest.max(crate::pictures::THUMB_COLS).min(cap)
    };
    let mut source = text.to_owned();
    let mut mentions = Vec::new();
    for file in files {
        let mention = &file["mention"];
        let (Some(start), Some(end), Some(label)) = (
            mention["start"].as_u64(),
            mention["end"].as_u64(),
            mention["text"].as_str(),
        ) else {
            continue;
        };
        let byte = |offset| {
            text.char_indices()
                .map(|(index, _)| index)
                .chain([text.len()])
                .find(|&index| text[..index].encode_utf16().count() == offset)
        };
        let (Some(start), Some(end)) = (byte(start as usize), byte(end as usize)) else {
            continue;
        };
        if start >= end || text.get(start..end) != Some(label) {
            continue;
        }
        mentions.push((start, end, label.to_owned(), false));
    }
    for range in crate::completion::skill_ranges(text, skills) {
        if !mentions
            .iter()
            .any(|(start, end, _, _)| range.start < *end && range.end > *start)
        {
            mentions.push((range.start, range.end, text[range].to_owned(), true));
        }
    }
    mentions.sort_by_key(|item| item.0);
    mentions.dedup_by(|a, b| a.0 < b.1);
    let mut markers = Vec::new();
    for (start, end, label, skill) in mentions.into_iter().rev() {
        let Some(marker) = ('\u{e000}'..='\u{f8ff}').find(|ch| {
            !source.contains(*ch) && !markers.iter().any(|(existing, _, _)| existing == ch)
        }) else {
            continue;
        };
        source.replace_range(start..end, &marker.to_string());
        markers.push((marker, label, skill));
    }
    let rows = markdown_rows(&source, inner, theme)
        .into_iter()
        .flat_map(|row| {
            if markers.is_empty() {
                return vec![row];
            }
            let mut per_col: Vec<Option<Arc<str>>> = vec![None; glyph_width(&row.glyphs)];
            for link in &row.links {
                let target: Arc<str> = Arc::from(link.url.as_str());
                for slot in per_col.iter_mut().take(link.cols.end).skip(link.cols.start) {
                    *slot = Some(target.clone());
                }
            }
            let mut expanded = Vec::new();
            let mut col = 0;
            for glyph in row.glyphs {
                let w = glyph.0.width();
                let link = per_col.get(col).cloned().flatten();
                col += w;
                if let Some((_, label, skill)) = markers
                    .iter()
                    .find(|(marker, _, _)| glyph.0 == marker.to_string())
                {
                    if *skill {
                        expanded.push((("\u{200b}\u{200b}".into(), INFO, false), None));
                    }
                    for part in glyphs(label, INFO, false) {
                        expanded.push((part, None));
                    }
                    if *skill {
                        expanded.push((("\u{200b}\u{200b}\u{200b}".into(), INFO, false), None));
                    }
                } else {
                    expanded.push((glyph, link));
                }
            }
            wrap_linked(&expanded, inner)
        })
        .collect::<Vec<_>>();
    let right = frame.span().saturating_sub(1);
    let left = if focus {
        0
    } else {
        frame.span().saturating_sub(inner + 4)
    };
    let inset = if focus { 0 } else { left + 2 };
    let edge = |canvas: &mut Canvas, open: &str, close: &str| {
        if focus {
            let fill = if group.selected {
                chrome::PROMPT_SELECTED
            } else {
                PROMPT
            };
            canvas.paint(0, width + 4, fill);
            canvas.at(0, &glyphs("▏", chrome::PROMPT_EDGE, false));
            return;
        }
        canvas.fill(left, right + 1, SURFACE);
        canvas.put(left, open, SURFACE, false);
        canvas.put(right, close, SURFACE, false);
    };
    let mut top = frame.canvas();
    edge(&mut top, "╭", "╮");
    if focus {
        top.paint(0, width + 4, PROMPT);
        top.at(1, &glyphs("♙", chrome::PROMPT_LABEL, false));
        let mut end = top.put(
            0,
            group.speaker.unwrap_or("You"),
            chrome::PROMPT_LABEL,
            true,
        );
        if let Some(minute) = group.minute {
            end = top.put(end + 2, &clock(minute), chrome::PROMPT_TIME, false);
        }
        if let Some((index, count)) = group.position {
            let end = top.put(
                end + 2,
                &format!("{index} / {count}"),
                chrome::PROMPT_LABEL,
                true,
            );
            if end + 14 < right {
                top.put(right - 10, "Esc  Clear", HINT, false);
            }
        } else {
            end = top.put(
                end + 2,
                &receipt.label,
                if receipt.label == "✓✓" {
                    chrome::PROMPT_LABEL
                } else {
                    receipt.color
                },
                false,
            );
            if receipt.retry {
                top.put(end + 1, "· Retry send", INFO, false);
            }
        }
    } else {
        top.put(left + 1, &"─".repeat(inner + 2), SURFACE, false);
    }
    let mut top = top.line();
    top.selectable = terminal::SelectionArea::None;
    if !group.continuation {
        frame.lines.push(top);
        if focus && width >= 80 {
            let mut gap = frame.canvas();
            edge(&mut gap, "", "");
            gap.paint(0, width + 4, PROMPT);
            let mut line = gap.line();
            line.selectable = terminal::SelectionArea::None;
            frame.lines.push(line);
        }
    }
    let first_body = frame.lines.len();
    let action = if receipt.retry { " · Retry send" } else { "" };
    let action_start = (right + 1).saturating_sub(terminal::cell_width(action));
    let label = terminal::trim_cells(&terminal::safe(&receipt.label), action_start);
    let label_start = action_start.saturating_sub(terminal::cell_width(&label));
    let status = |canvas: &mut Canvas| {
        canvas.put(label_start, &label, receipt.color, false);
        if receipt.retry {
            canvas.put(action_start, action, INFO, false);
        }
    };
    let mut in_skill = false;
    for row in rows {
        let mut canvas = frame.canvas();
        edge(&mut canvas, "│", "│");
        let mut x = inset + ORIGIN;
        let mut ranges = Vec::new();
        let mut visible = Vec::new();
        for (text, color, bold) in row.glyphs {
            if text == "\u{200b}\u{200b}" {
                in_skill = true;
                continue;
            }
            if text == "\u{200b}\u{200b}\u{200b}" {
                in_skill = false;
                continue;
            }
            let end = x + terminal::cell_width(&text);
            if in_skill {
                canvas.paint(x, end, if focus { chrome::INFO_TONE } else { BACKGROUND });
                if text == "$" {
                    ranges.push((x..end, true));
                }
            }
            x = end;
            visible.push((
                text,
                if focus && color == TEXT {
                    chrome::PROMPT_TEXT
                } else {
                    color
                },
                bold,
            ));
        }
        canvas.glyphs(inset, &visible);
        canvas.add_links(inset, &row.links);
        let mut line = canvas.line();
        let start = inset + ORIGIN;
        line.selectable = if row.decoration {
            terminal::SelectionArea::None
        } else {
            terminal::SelectionArea::Text(start..start + glyph_width(&visible))
        };
        line.copy = row.copy.shifted(start);
        terminal::highlight_skills(&mut line, ranges, 0, width + 4);
        frame.lines.push(line);
    }
    if !pictures.is_empty() {
        let mut blank = frame.canvas();
        edge(&mut blank, "│", "│");
        let mut blank = blank.line();
        blank.selectable = terminal::SelectionArea::None;
        frame.lines.push(blank);
        let step = crate::pictures::THUMB_COLS + crate::pictures::THUMB_GAP;
        let fitting = (inner + crate::pictures::THUMB_GAP) / step;
        for row in 0..crate::pictures::THUMB_ROWS {
            let mut canvas = frame.canvas();
            edge(&mut canvas, "│", "│");
            let slices = pictures
                .iter()
                .take(fitting.max(1))
                .enumerate()
                .map(|(index, (picture, name))| crate::graphics::Slice {
                    picture: picture.clone(),
                    generated: None,
                    label: Arc::from(terminal::safe(name).as_str()),
                    col: (inset + ORIGIN + index * step) as u16,
                    row: row as u16,
                    cols: crate::pictures::THUMB_COLS as u16,
                    rows: crate::pictures::THUMB_ROWS as u16,
                    crop: None,
                    background: rgb_of(SURFACE),
                })
                .collect();
            let mut line = canvas.line().with_images(width + 4, slices);
            line.selectable = terminal::SelectionArea::None;
            frame.lines.push(line);
        }
    }
    if !chips.is_empty() {
        let mut blank = frame.canvas();
        edge(&mut blank, "│", "│");
        let mut blank = blank.line();
        blank.selectable = terminal::SelectionArea::None;
        frame.lines.push(blank);
        let mut canvas = frame.canvas();
        edge(&mut canvas, "│", "│");
        let mut x = 0;
        for (kind, name) in chips {
            let chip_width = terminal::cell_width(&terminal::safe(&kind))
                + terminal::cell_width(&terminal::safe(&name));
            if x > 0 && x + 1 + chip_width > inner {
                let mut chip = canvas.line();
                chip.selectable = terminal::SelectionArea::None;
                frame.lines.push(chip);
                canvas = frame.canvas();
                edge(&mut canvas, "│", "│");
                x = 0;
            } else if x > 0 {
                x += 1;
            }
            let kind_width =
                terminal::cell_width(&terminal::safe(&kind)).min(inner.saturating_sub(x));
            canvas.put(inset + x, &kind, INFO, true);
            x += kind_width;
            let name_width =
                terminal::cell_width(&terminal::safe(&name)).min(inner.saturating_sub(x));
            let available = name_width;
            let name = terminal::safe(&name)
                .graphemes(true)
                .scan(0, |used, glyph| {
                    let next = *used + glyph.width();
                    if next > available {
                        return None;
                    }
                    *used = next;
                    Some(glyph)
                })
                .collect::<String>();
            canvas.put(inset + x, &name, SUBDUED, false);
            x += name_width;
        }
        let mut chip = canvas.line();
        chip.selectable = terminal::SelectionArea::None;
        frame.lines.push(chip);
    }
    if !focus {
        let mut bottom = frame.canvas();
        edge(&mut bottom, "╰", "╯");
        bottom.put(left + 1, &"─".repeat(inner + 2), SURFACE, false);
        let mut bottom = bottom.line();
        bottom.selectable = terminal::SelectionArea::None;
        frame.lines.push(bottom);
    }
    if !focus {
        let mut canvas = frame.canvas();
        status(&mut canvas);
        let mut line = canvas.line();
        line.selectable = terminal::SelectionArea::None;
        frame.lines.push(line);
        return frame.lines;
    }
    if let Some(line) = frame.lines.get_mut(first_body) {
        let (dot, ink, fill) = if group.selected {
            ("›", chrome::PROMPT_LABEL, chrome::PROMPT_SELECTED)
        } else {
            ("·", chrome::PROMPT_DOT, PROMPT)
        };
        *line = crate::atelier::overlay(line, width + 4, 1, dot, style(ink, fill, true));
    }
    if group.selected && !text.trim().is_empty() {
        let (label, ink) = match group.feedback {
            Some(true) => ("Copied", SUCCESS),
            Some(false) => ("Copy failed", ERROR),
            None => ("Copy", chrome::PROMPT_LABEL),
        };
        let mut details = group
            .minute
            .map_or_else(String::new, |when| format!("{}  ", clock(when)));
        details.push_str(&receipt.label);
        details.push_str(action);
        let copy_col = width.saturating_sub(label.len());
        let detail_col = copy_col.saturating_sub(3 + terminal::cell_width(&details));
        if detail_col >= ORIGIN {
            let line = if frame.lines.get(first_body).is_some_and(|line| {
                line.images.is_empty()
                    && terminal::cell_width(line.text.trim_end()) + 2 <= detail_col
            }) {
                &mut frame.lines[first_body]
            } else {
                let mut canvas = frame.canvas();
                edge(&mut canvas, "", "");
                let mut line = canvas.line();
                line.selectable = terminal::SelectionArea::None;
                frame.lines.push(line);
                frame.lines.last_mut().unwrap()
            };
            *line = crate::atelier::overlay(
                line,
                width + 4,
                detail_col,
                &details,
                style(chrome::PROMPT_TIME, chrome::PROMPT_SELECTED, false),
            );
            *line = crate::atelier::overlay(
                line,
                width + 4,
                copy_col,
                label,
                style(ink, chrome::PROMPT_SELECTED, true),
            );
            line.hit = Some(Hit::Toggle {
                message: String::new(),
                part: label.into(),
                target: "prompt-copy".into(),
            });
        }
    }
    frame.lines
}

pub(crate) fn duration(ms: u64) -> String {
    match ms {
        0..1_000 => format!("{ms}ms"),
        1_000..60_000 => format!("{}s", ms / 1_000),
        60_000..3_600_000 => format!("{}m{:02}s", ms / 60_000, ms % 60_000 / 1_000),
        3_600_000..86_400_000 => format!("{}h {}m", ms / 3_600_000, ms % 3_600_000 / 60_000),
        _ => format!("{}d {}h", ms / 86_400_000, ms % 86_400_000 / 3_600_000),
    }
}

fn words(key: &str) -> Vec<String> {
    let mut spaced = String::new();
    let mut previous = None::<char>;
    for ch in key.chars() {
        if previous.is_some_and(|p| p.is_ascii_lowercase()) && ch.is_ascii_uppercase() {
            spaced.push('_');
        }
        spaced.push(ch);
        previous = Some(ch);
    }
    spaced
        .to_lowercase()
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn omitted(key: &str) -> bool {
    let words = words(key);
    let has = |word: &str| words.iter().any(|item| item == word);
    has("headers")
        || has("header")
        || has("raw")
        || (has("request") && has("id"))
        || [
            "key",
            "token",
            "secret",
            "password",
            "authorization",
            "cookie",
            "credential",
        ]
        .into_iter()
        .any(has)
}

fn sensitive(text: &str) -> bool {
    let lower = text.to_lowercase();
    let compact = |value: &str| {
        lower
            .replace(['_', '-', ' '], "")
            .contains(&value.replace(['_', '-', ' '], ""))
    };
    compact("requestid")
        || compact("apikey")
        || lower.contains("authorization")
        || lower.contains("credential")
        || lower.contains("password")
        || lower.contains("cookie")
        || lower.contains("secret")
        || lower
            .split_whitespace()
            .collect::<Vec<_>>()
            .windows(2)
            .any(|pair| pair[0] == "bearer" || (pair[0] == "invalid" && pair[1] == "x-api-key"))
}

fn safe_detail(text: &str) -> String {
    let text = text.trim();
    if sensitive(text) {
        return "Sensitive response detail omitted.".into();
    }
    text.to_owned()
}

fn count_label(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

fn tool_text(text: &str) -> String {
    if text.contains("://") && text.contains(['@', '?', '#']) {
        return "URL omitted".into();
    }
    if text
        .split(['=', ':'])
        .next()
        .is_some_and(|key| key.len() <= 128 && omitted(key) && key.len() < text.len())
    {
        return "Sensitive response detail omitted.".into();
    }
    safe_detail(text)
}

fn argument_value(value: &Value) -> String {
    match value {
        Value::Object(fields) => count_label(fields.len(), "field"),
        Value::Array(items) => count_label(items.len(), "item"),
        Value::String(text) => {
            terminal::trim_cells(&terminal::safe_multiline(&tool_text(text)), 256)
        }
        scalar => scalar.to_string(),
    }
}

fn summary(input: &Value) -> String {
    let entries = input
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| key.len() <= 128 && !omitted(key))
        .take(12)
        .map(|(key, value)| format!("{}={}", terminal::safe(key), argument_value(value)))
        .collect::<Vec<_>>();
    if entries.is_empty() {
        String::new()
    } else {
        format!("[{}]", entries.join(", "))
    }
}

fn interaction_target(label: &str, target: Option<&str>) -> String {
    match target.filter(|text| !sensitive(text)) {
        Some(text) => format!("{label} · {}", terminal::trim_cells(text, 48)),
        None => label.into(),
    }
}

fn interaction_host(value: &Value) -> Option<String> {
    let raw = field(value, "url")?;
    if raw.len() > 2048 || crate::terminal_text::needs_escape(raw) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.host_str().map(str::to_owned)
}

fn interaction_label(input: &Value) -> String {
    let selection = &input["selection"];
    let action = &input["action"];
    let operation = match field(input, "operation") {
        Some("request") => match field(selection, "platform") {
            Some("macos") => {
                let label = if selection["launch"] == true {
                    "Launch macOS"
                } else if field(selection, "targetID").is_some() {
                    "Request macOS window"
                } else {
                    "Request macOS"
                };
                let bundle = field(selection, "bundleID").filter(|id| {
                    id.len() <= 256
                        && id.contains('.')
                        && id.split('.').all(|word| {
                            !word.is_empty()
                                && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                        })
                });
                interaction_target(label, bundle)
            }
            Some("chrome") if selection["mode"] == "owned" => interaction_target(
                "Request Chrome owned",
                interaction_host(selection).as_deref(),
            ),
            Some("chrome") => "Request Chrome tab".into(),
            _ => "Request".into(),
        },
        Some(op @ ("perform" | "confirm")) => {
            let verb = if op == "confirm" {
                "Confirm"
            } else {
                "Perform"
            };
            let platform = match field(action, "platform") {
                Some("macos") => "macOS",
                Some("chrome") => "Chrome",
                _ => return format!("Interaction · {verb}"),
            };
            let kind = match field(action, "type") {
                Some("setValue") => "set value",
                Some(
                    kind @ ("click" | "press" | "drag" | "key" | "fill" | "navigate" | "scroll"),
                ) => kind,
                _ => "action",
            };
            let label = format!("{verb} · {platform} {kind}");
            if kind == "navigate" {
                interaction_target(&label, interaction_host(action).as_deref())
            } else {
                label
            }
        }
        Some("run") => match field(&input["script"], "mode") {
            Some("code") => "Run code".into(),
            Some("script") => "Run script".into(),
            _ => "Run".into(),
        },
        Some("highlight") => match field(&input["overlay"], "kind") {
            Some(
                kind @ ("pointer" | "spotlight" | "label" | "arrow" | "rectangle" | "circle"
                | "underline" | "freehand" | "clear"),
            ) => format!("Highlight {kind}"),
            _ => "Highlight".into(),
        },
        Some("observe") => "Observe".into(),
        Some("status") => "Status".into(),
        Some("stop") => "Stop".into(),
        _ => return "Interaction".into(),
    };
    format!("Interaction · {operation}")
}

fn interaction_outcome(reply: &Value) -> Option<(&'static str, Color)> {
    Some(match field(reply, "type")? {
        "status" => {
            let status = &reply["status"];
            match field(status, "state")? {
                "pending" => ("grant pending", WARNING),
                "active" => ("active", SUCCESS),
                "paused" => ("paused", WARNING),
                "unavailable" => ("unavailable", WARNING),
                "stopped" => match field(status, "cleanup") {
                    Some("failed") => ("cleanup failed", ERROR),
                    Some("pending") => ("cleanup pending", WARNING),
                    Some("complete") => ("stopped", SUCCESS),
                    _ => ("stopped", WARNING),
                },
                _ => return None,
            }
        }
        "observation" => {
            let observation = &reply["observation"];
            match field(observation, "postcondition") {
                Some("verified") => ("verified", SUCCESS),
                Some("unverified") => ("unverified", WARNING),
                _ if observation["elements"].as_array()?.is_empty() => ("no elements", WARNING),
                _ => ("done", SUCCESS),
            }
        }
        "windows" if reply["windows"].as_array()?.is_empty() => ("no windows", WARNING),
        "windows" => ("done", SUCCESS),
        "confirmed" => ("confirmed", SUCCESS),
        kind @ ("result" | "script" | "highlight") => {
            match (kind, field(&reply["result"], "outcome")?) {
                ("result", "applied") => ("applied", SUCCESS),
                ("result", "uncertain") => ("uncertain", WARNING),
                ("script", "completed") => ("done", SUCCESS),
                ("script", "stopped") => ("stopped", WARNING),
                ("script", "timeout") => ("timed out", ERROR),
                ("script", "error") => ("failed", ERROR),
                ("highlight", "shown") => ("shown", SUCCESS),
                (_, "paused") => ("paused", WARNING),
                (_, "refused") => ("refused", WARNING),
                _ => return None,
            }
        }
        _ => return None,
    })
}

fn interaction_response(reply: &Value) -> Option<String> {
    let (outcome, _) = interaction_outcome(reply)?;
    let mut details = vec![outcome.to_owned()];
    let result = match field(reply, "type")? {
        "windows" => return Some(count_label(reply["windows"].as_array()?.len(), "window")),
        "observation" => {
            let count = count_label(
                reply["observation"]["elements"].as_array()?.len(),
                "element",
            );
            return Some(if matches!(outcome, "verified" | "unverified") {
                format!("{count} · {outcome}")
            } else {
                count
            });
        }
        "status" => &reply["status"],
        _ => &reply["result"],
    };
    if let Some(reason) = field(result, "reason")
        && matches!(
            (outcome, reason),
            (
                "paused",
                "foreground_required"
                    | "file_chooser"
                    | "dialog"
                    | "captcha"
                    | "sensitive"
                    | "user_takeover"
                    | "protected"
                    | "planner_offline"
            ) | (
                "refused" | "unavailable",
                "unsupported"
                    | "stale"
                    | "stale_input"
                    | "sensitive"
                    | "captcha"
                    | "policy"
                    | "permission"
                    | "target_lost"
                    | "confirmation_required"
                    | "busy"
            ) | (
                "stopped" | "cleanup pending" | "cleanup failed",
                "rejected"
                    | "expired"
                    | "disconnected"
                    | "target_lost"
                    | "uncertain"
                    | "permission"
                    | "shutdown"
            )
        )
    {
        details.push(reason.replace('_', " "));
    }
    if result["state"] == "stopped" && result["cleanup"] == "complete" {
        details.push("cleanup complete".into());
    }
    Some(details.join(" · "))
}

pub(crate) fn protected_tool(part: &Value) -> bool {
    match field(part, "name") {
        Some("interaction" | "decision") => true,
        Some("execute") => part["state"]["structured"]["toolCalls"]
            .as_array()
            .is_some_and(|calls| {
                calls.iter().any(|call| {
                    matches!(
                        field(call, "name").or_else(|| field(call, "tool")),
                        Some("interaction" | "decision")
                    )
                })
            }),
        _ => false,
    }
}

pub(crate) fn tool_status(part: &Value) -> &str {
    let state = &part["state"];
    let status = field(state, "status").unwrap_or("status not reported");
    if part["name"] == "interaction" && status == "completed" {
        return interaction_outcome(&state["structured"]).map_or(status, |(label, _)| label);
    }
    if part["name"] == "execute" && state["structured"]["error"] == true {
        return "failed";
    }
    status
}

struct Lifecycle {
    label: &'static str,
    color: Color,
    status: String,
}

impl Lifecycle {
    fn marker(&self) -> &'static str {
        match self.label {
            _ if self.errored() => "!!",
            "pending" | "running" => "..",
            _ => "ok",
        }
    }

    fn errored(&self) -> bool {
        matches!(self.color, ERROR | WARNING)
    }

    fn status(&self) -> Vec<Glyph> {
        glyphs(
            &self.status,
            if self.errored() {
                self.color
            } else {
                crate::chrome::LABEL
            },
            false,
        )
    }
}

fn lifecycle(
    status: &str,
    time: (Option<u64>, Option<u64>, Option<u64>),
    error: &Value,
    summary: Option<&str>,
    settled: Option<(&'static str, Color)>,
    now: u64,
) -> Lifecycle {
    let cancelled = error["type"] == "aborted";
    let (label, color) = match status {
        "streaming" => ("pending", INFO),
        "running" => ("running", INFO),
        _ if cancelled => ("cancelled", WARNING),
        "error" => ("failed", ERROR),
        _ => settled.unwrap_or(("done", SUCCESS)),
    };
    let (created, ran, completed) = time;
    let start = if status == "streaming" {
        created
    } else {
        ran.or(created)
    };
    let end = if matches!(status, "completed" | "error") {
        completed
    } else {
        Some(now)
    };
    let mut text = label.to_owned();
    if let Some(summary) = summary
        .map(str::trim)
        .filter(|summary| !summary.is_empty() && *summary != label)
    {
        text.push_str(&format!(" · {summary}"));
    }
    if let (Some(start), Some(end)) = (start, end)
        && end >= start
    {
        text.push_str(&format!(" · {}", duration(end - start)));
    }
    Lifecycle {
        label,
        color,
        status: text,
    }
}

fn part_lifecycle(part: &Value, summary: Option<&str>, now: u64) -> Lifecycle {
    tool_lifecycle(part, summary, false, now)
}

fn tool_lifecycle(part: &Value, summary: Option<&str>, failed: bool, now: u64) -> Lifecycle {
    let time = &part["time"];
    let settled = if failed {
        Some(("failed", ERROR))
    } else if part["name"] == "interaction" && part["state"]["status"] == "completed" {
        interaction_outcome(&part["state"]["structured"])
    } else {
        None
    };
    lifecycle(
        field(&part["state"], "status").unwrap_or("completed"),
        (
            time["created"].as_u64(),
            time["ran"].as_u64(),
            time["completed"].as_u64(),
        ),
        &part["state"]["error"],
        summary,
        settled,
        now,
    )
}

fn group_lifecycle(parts: &[&Value], now: u64) -> Lifecycle {
    let status = |kind: &str| parts.iter().any(|part| part["state"]["status"] == kind);
    let state = if status("running") {
        "running"
    } else if status("streaming") {
        "streaming"
    } else if status("error") {
        "error"
    } else {
        "completed"
    };
    let created = parts
        .iter()
        .filter_map(|part| part["time"]["created"].as_u64())
        .min();
    let ran = parts
        .iter()
        .filter_map(|part| {
            part["time"]["ran"]
                .as_u64()
                .or(part["time"]["created"].as_u64())
        })
        .min();
    let completions = parts
        .iter()
        .filter_map(|part| part["time"]["completed"].as_u64())
        .collect::<Vec<_>>();
    let completed = (completions.len() == parts.len())
        .then(|| completions.iter().copied().max())
        .flatten();
    let error = parts
        .iter()
        .find(|part| part["state"]["status"] == "error")
        .map_or(&Value::Null, |part| &part["state"]["error"]);
    lifecycle(state, (created, ran, completed), error, None, None, now)
}

fn lines_glyphs(text: &str, fg: Color) -> Vec<Glyph> {
    let mut result = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            result.push(("\n".into(), fg, false));
        }
        result.extend(glyphs(line, fg, false));
    }
    result
}

fn input_of(part: &Value) -> Value {
    if part["state"]["input"].is_object() {
        part["state"]["input"].clone()
    } else {
        Value::Object(Default::default())
    }
}

pub(crate) fn output_of(part: &Value) -> Option<String> {
    if let Some(summary) = crate::attachment::media_summary(part) {
        return Some(summary);
    }
    let state = &part["state"];
    if part["name"] == "decision" {
        return None;
    }
    match field(state, "status") {
        Some("streaming") => None,
        Some("error") if protected_tool(part) => field(&state["error"], "message")
            .map(|text| terminal::trim_cells(&terminal::safe(&tool_text(text)), 256)),
        Some("error") => Some(
            field(&state["error"], "message")
                .unwrap_or_default()
                .to_owned(),
        ),
        _ if part["name"] == "interaction" => interaction_response(&state["structured"]),
        _ if protected_tool(part) => None,
        _ => Some(
            state["content"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| {
                    if item["type"] == "text" {
                        field(item, "text").unwrap_or_default()
                    } else {
                        field(item, "name")
                            .or(field(item, "uri"))
                            .unwrap_or_default()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
        ),
    }
}

struct PatchLine {
    kind: char,
    text: String,
    old: usize,
    new: usize,
    starts_hunk: bool,
}

struct Patch {
    path: String,
    additions: usize,
    deletions: usize,
    status: &'static str,
    lines: Vec<PatchLine>,
}

fn patch(diff: &str, path: Option<&str>, status: Option<&str>) -> Option<Patch> {
    let diff = diff.replace("\r\n", "\n");
    let lines = diff.split('\n').collect::<Vec<_>>();
    let (mut old_path, mut new_path) = (None::<String>, None::<String>);
    let (mut hunk, mut found) = (false, false);
    let mut starts_hunk = false;
    let (mut old_expected, mut new_expected, mut old_used, mut new_used) = (0, 0, 0, 0);
    let (mut additions, mut deletions) = (0, 0);
    let (mut first, mut old_line, mut new_line, mut rows) = (true, 0, 0, Vec::new());
    let header = |line: &str| -> Option<(usize, usize, usize, usize)> {
        let rest = line.strip_prefix("@@ -")?;
        let (ranges, _) = rest.split_once(" @@")?;
        let (old, new) = ranges.split_once(" +")?;
        let range = |range: &str| -> Option<(usize, usize)> {
            let mut parts = range.split(',');
            let start = parts.next()?.parse::<usize>().ok()?;
            Some((
                start,
                parts.next().map_or(Some(1), |count| count.parse().ok())?,
            ))
        };
        let (old_start, old) = range(old)?;
        let (new_start, new) = range(new)?;
        Some((old_start, old, new_start, new))
    };
    for (index, line) in lines.iter().enumerate() {
        if !hunk && let Some(path) = line.strip_prefix("--- ") {
            old_path = path.split('\t').next().map(str::to_owned);
            continue;
        }
        if !hunk && let Some(path) = line.strip_prefix("+++ ") {
            new_path = path.split('\t').next().map(str::to_owned);
            continue;
        }
        if line.starts_with("@@") {
            let (old_start, old, new_start, new) = header(line)?;
            if hunk && (old_used != old_expected || new_used != new_expected) {
                return None;
            }
            (old_expected, new_expected, old_used, new_used) = (old, new, 0, 0);
            (old_line, new_line) = (old_start, new_start);
            hunk = true;
            found = true;
            starts_hunk = true;
            continue;
        }
        if hunk
            && old_used == old_expected
            && new_used == new_expected
            && (line.starts_with("diff --git ")
                || line.starts_with("Index: ")
                || line.starts_with("--- "))
        {
            hunk = false;
            first = false;
            if let Some(path) = line.strip_prefix("--- ") {
                old_path = path.split('\t').next().map(str::to_owned);
            }
            continue;
        }
        if !hunk
            || *line == "\\ No newline at end of file"
            || (line.is_empty() && index == lines.len() - 1)
        {
            continue;
        }
        let kind = line
            .chars()
            .next()
            .filter(|kind| matches!(kind, ' ' | '-' | '+'))?;
        if first {
            rows.push(PatchLine {
                kind,
                // Match the Bun diff renderer before measuring or styling the display row.
                text: line[1..].replace('\t', "  "),
                old: old_line,
                new: new_line,
                starts_hunk,
            });
        }
        starts_hunk = false;
        if kind != '+' {
            old_used += 1;
            old_line += 1;
        }
        if kind != '-' {
            new_used += 1;
            new_line += 1;
        }
        match kind {
            '-' => deletions += 1,
            '+' => additions += 1,
            _ => {}
        }
    }
    if !found || (hunk && (old_used != old_expected || new_used != new_expected)) {
        return None;
    }
    let path = path.map(str::to_owned).unwrap_or_else(|| {
        [new_path.as_deref(), old_path.as_deref()]
            .into_iter()
            .flatten()
            .find(|path| *path != "/dev/null")
            .map(|path| {
                path.strip_prefix("a/")
                    .or(path.strip_prefix("b/"))
                    .unwrap_or(path)
                    .to_owned()
            })
            .unwrap_or_else(|| "unknown".into())
    });
    let status = if matches!(status, Some("added" | "created"))
        || old_path.as_deref() == Some("/dev/null")
    {
        "created"
    } else if matches!(status, Some("deleted" | "removed"))
        || new_path.as_deref() == Some("/dev/null")
    {
        "deleted"
    } else {
        "modified"
    };
    Some(Patch {
        path,
        additions,
        deletions,
        status,
        lines: rows,
    })
}

fn structured_patches(part: &Value) -> Vec<Patch> {
    part["state"]["structured"]["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| {
            patch(
                field(file, "patch")?,
                field(file, "file"),
                field(file, "status"),
            )
        })
        .collect()
}

const WORKTREE_MARKER: &str = "/worktrees/repo_";

fn worktree_name(after_marker: &str) -> Option<&str> {
    let (key, tail) = after_marker.split_once('/')?;
    if key.len() != 64
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return None;
    }
    let end = tail
        .bytes()
        .take_while(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        .count();
    (matches!(end, 1..=63) && tail.as_bytes().first() != Some(&b'-')).then(|| &tail[..end])
}

pub(crate) fn worktree_summary(text: &str) -> String {
    let mut result = String::new();
    let mut cursor = 0;
    let boundary = |ch: char| {
        ch.is_whitespace()
            || matches!(
                ch,
                '\'' | '"' | '=' | '(' | ')' | '[' | ']' | ',' | ';' | '&' | '|' | '<' | '>'
            )
    };
    while let Some(relative) = text[cursor..].find(WORKTREE_MARKER) {
        let marker = cursor + relative;
        let after = marker + WORKTREE_MARKER.len();
        let before = &text[cursor..marker];
        let quote = before
            .char_indices()
            .fold(None, |open, (index, ch)| match (open, ch) {
                (None, '\'' | '"') => Some((index, ch)),
                (Some((_, quote)), ch) if ch == quote => None,
                _ => open,
            });
        let start = cursor
            + quote
                .map(|(index, _)| index + 1)
                .filter(|&index| before[index..].starts_with('/'))
                .unwrap_or_else(|| {
                    before
                        .char_indices()
                        .rev()
                        .find(|(_, ch)| boundary(*ch))
                        .map_or(0, |(index, ch)| index + ch.len_utf8())
                });
        let prefix = &text[start..marker];
        if (prefix.is_empty() || prefix.starts_with('/'))
            && let Some(name) = worktree_name(&text[after..])
        {
            let end = after + 65 + name.len();
            if text[end..]
                .chars()
                .next()
                .is_none_or(|ch| ch == '/' || boundary(ch))
            {
                result.push_str(&text[cursor..start]);
                result.push_str("worktree ");
                result.push_str(name);
                cursor = end;
                continue;
            }
        }
        result.push_str(&text[cursor..after]);
        cursor = after;
    }
    result.push_str(&text[cursor..]);
    result
}

fn format_path(input: &str, base: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let absolute = if input.starts_with('/') {
        input.to_owned()
    } else {
        format!("{}/{input}", base.trim_end_matches('/'))
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in absolute.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let absolute = format!("/{}", parts.join("/"));
    let base = base.trim_end_matches('/');
    if absolute == base {
        return ".".into();
    }
    let relative = absolute.strip_prefix(&format!("{base}/"));
    if let Some(relative) = relative
        && !relative.contains("worktrees/repo_")
    {
        return relative.to_owned();
    }
    if let Some((_, tail)) = absolute.split_once(WORKTREE_MARKER)
        && let Some((_, path)) = tail.split_once('/')
        && worktree_name(tail)
            .is_some_and(|name| path == name || path[name.len()..].starts_with('/'))
    {
        return format!("worktree {path}");
    }
    if let Some(relative) = relative {
        return relative.to_owned();
    }
    if let Ok(home) = std::env::var("HOME")
        && let Some(rest) = absolute.strip_prefix(&format!("{}/", home.trim_end_matches('/')))
    {
        return format!("~/{rest}");
    }
    absolute
}

pub(crate) fn display(name: &str) -> &'static str {
    match name {
        "bash" | "shell" => "shell",
        "task" | "subagent" => "subagent",
        "apply_patch" | "patch" => "patch",
        "glob" => "glob",
        "read" => "read",
        "grep" => "grep",
        "webfetch" => "webfetch",
        "websearch" => "websearch",
        "write" => "write",
        "edit" => "edit",
        "execute" => "execute",
        "interaction" => "interaction",
        "question" => "question",
        "decision" => "decision",
        "todowrite" => "todowrite",
        "skill" => "skill",
        "lsp" => "lsp",
        _ => "generic",
    }
}

fn exploration(name: &str) -> bool {
    matches!(name.to_lowercase().as_str(), "read" | "glob" | "grep")
}

enum Outcome {
    Tests(u64, u64),
    Errors(u64),
}

impl Outcome {
    fn failed(&self) -> bool {
        match self {
            Self::Tests(_, fail) => *fail > 0,
            Self::Errors(errors) => *errors > 0,
        }
    }

    fn status(&self) -> String {
        match self {
            Self::Tests(pass, fail) => format!("{pass} pass · {fail} fail"),
            Self::Errors(1) => "1 error".into(),
            Self::Errors(errors) => format!("{errors} errors"),
        }
    }
}

fn word(ch: Option<char>) -> bool {
    ch.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn digits_before(text: &str, end: usize) -> Option<(usize, u64)> {
    let start = text[..end]
        .char_indices()
        .rev()
        .take_while(|(_, ch)| ch.is_ascii_digit())
        .last()
        .map(|(index, _)| index)?;
    Some((start, text[start..end].parse().ok()?))
}

fn outcome(output: &str) -> Option<Outcome> {
    let tests = output.match_indices(" pass").find_map(|(index, _)| {
        let (_, pass) = digits_before(output, index)?;
        let rest = &output[index + 5..];
        let trimmed = rest.trim_start();
        let after = match trimmed.strip_prefix('·') {
            Some(dot) => dot.trim_start(),
            None if trimmed.len() < rest.len() => trimmed,
            None => return None,
        };
        let count = after.chars().take_while(char::is_ascii_digit).count();
        let tail = after[count..].strip_prefix(" fail")?;
        (count > 0 && !word(tail.chars().next()))
            .then(|| Some(Outcome::Tests(pass, after[..count].parse().ok()?)))
            .flatten()
    });
    tests.or_else(|| {
        output.match_indices(" error").find_map(|(index, _)| {
            let (start, errors) = digits_before(output, index)?;
            let tail = &output[index + 6..];
            let tail = tail
                .strip_prefix('s')
                .filter(|rest| !word(rest.chars().next()))
                .unwrap_or(tail);
            (!word(output[..start].chars().next_back()) && !word(tail.chars().next()))
                .then_some(Outcome::Errors(errors))
        })
    })
}

fn activity_tool(frame: &mut Frame, part: &Value) {
    let name = field(part, "name").unwrap_or("tool");
    let kind = display(name);
    if matches!(kind, "interaction" | "decision" | "generic") {
        let lifecycle = part_lifecycle(part, None, frame.now);
        return frame.activity(
            (lifecycle.marker(), lifecycle.color),
            &lines_glyphs(&tool_label(part), TEXT),
            &lifecycle.status(),
        );
    }
    let input = input_of(part);
    let status = field(&part["state"], "status").unwrap_or("completed");
    let command = field(&input, "command").filter(|_| kind == "shell");
    let result = command
        .filter(|_| !matches!(status, "error" | "streaming"))
        .and_then(|_| output_of(part))
        .and_then(|output| outcome(&output));
    let (tool, detail) = if kind == "shell" {
        (
            match (&result, command) {
                (Some(_), Some(command)) => command.to_owned(),
                _ => safe_detail(command.unwrap_or("shell")),
            },
            String::new(),
        )
    } else if kind == "skill" {
        let name = field(&input, "name")
            .filter(|name| !name.is_empty())
            .or_else(|| field(&input, "id").filter(|name| !name.is_empty()))
            .or_else(|| {
                field(&part["state"]["structured"], "name").filter(|name| !name.is_empty())
            });
        (
            name.map_or_else(
                || "Skill (name unavailable)".to_owned(),
                |name| format!("Skill \"{}\"", safe_detail(name)),
            ),
            String::new(),
        )
    } else if kind == "subagent" {
        (
            "subagent".to_owned(),
            [
                field(&input, "agent").or(field(&input, "subagent_type")),
                field(&input, "description"),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · "),
        )
    } else {
        (name.to_owned(), summary(&input))
    };
    let text = if detail.is_empty() {
        tool
    } else {
        format!("{tool} {detail}")
    };
    let text = worktree_summary(&text);
    let summary = if kind == "skill" && status == "completed" {
        Some(
            if field(&input, "resource").is_some() {
                "Resource read"
            } else if part["state"]["structured"]["alreadyActive"] == true {
                "Already present"
            } else {
                "Loaded"
            }
            .to_owned(),
        )
    } else {
        result.as_ref().map(Outcome::status)
    };
    let lifecycle = if let Some(shell) = background_shell(part, kind, status, frame.shells) {
        let running = shell.status() == "running";
        let mut status = format!("{} · background", terminal::safe(&shell.state()));
        let elapsed = crate::shell::elapsed(&shell.info, frame.now);
        if !elapsed.is_empty() && (running || shell.info["time"]["completed"].is_number()) {
            status.push_str(" · ");
            status.push_str(&elapsed);
        }
        let (label, color) = if running {
            ("running", INFO)
        } else if shell.tone() == ERROR {
            ("failed", ERROR)
        } else {
            ("done", SUCCESS)
        };
        Lifecycle {
            label,
            color,
            status,
        }
    } else {
        tool_lifecycle(
            part,
            summary.as_deref(),
            result.as_ref().is_some_and(Outcome::failed),
            frame.now,
        )
    };
    frame.activity(
        (lifecycle.marker(), lifecycle.color),
        &lines_glyphs(&text, TEXT),
        &lifecycle.status(),
    );
}

fn background_shell<'a>(
    part: &Value,
    kind: &str,
    status: &str,
    shells: &'a [crate::shell::Shell],
) -> Option<&'a crate::shell::Shell> {
    if kind != "shell" || matches!(status, "streaming" | "error") {
        return None;
    }
    let id = field(&part["state"]["structured"], "shellID")?;
    shells.iter().find(|shell| shell.id == id)
}

fn decision_label(input: &Value) -> String {
    let provider = field(input, "provider")
        .filter(|name| *name == "agent")
        .unwrap_or("unknown provider");
    let questions = input["request"]["questions"].as_array().map_or(0, Vec::len);
    format!(
        "Decision · {provider} · {}",
        count_label(questions, "question")
    )
}

fn inline_tool(frame: &mut Frame, part: &Value, complete: bool, pending: &str, label: &str) {
    let lifecycle = part_lifecycle(part, None, frame.now);
    let running = !complete
        || part["state"]["status"] == "running"
            && display(field(part, "name").unwrap_or_default()) == "read";
    let (marker, color) = if running {
        ("..", INFO)
    } else {
        ("ok", SUCCESS)
    };
    frame.activity(
        (marker, color),
        &glyphs(if running { pending } else { label }, SUBDUED, false),
        &lifecycle.status(),
    );
}

fn file_changes(frame: &mut Frame, patches: Vec<Patch>, base: &str, part: &str) {
    let mut files: Vec<Patch> = Vec::new();
    for patch in patches {
        if let Some(group) = files.iter_mut().find(|file| file.path == patch.path) {
            group.additions += patch.additions;
            group.deletions += patch.deletions;
            group.lines.extend(patch.lines);
            if group.status != patch.status {
                group.status = "modified";
            }
            continue;
        }
        files.push(patch);
    }
    let expanded = !frame.toggled(part, "changes");
    let summary = format!(
        "Edited {} {}",
        files.len(),
        if files.len() == 1 { "file" } else { "files" }
    );
    let breakdown = ["created", "modified", "deleted"]
        .into_iter()
        .filter_map(|status| {
            let count = files.iter().filter(|file| file.status == status).count();
            (count > 0).then(|| format!("{count} {status}"))
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let right = frame.span();
    let mut row = frame.canvas();
    row.put(5, if expanded { "-" } else { "+" }, SUBDUED, false);
    row.put(7, &summary, SUBDUED, false);
    row.put(
        right - terminal::cell_width(&breakdown),
        &breakdown,
        SUBDUED,
        false,
    );
    let hit = frame.hit(part, "changes");
    frame.push(row, Some(hit));
    if !expanded {
        return;
    }
    for file in files {
        let target = format!("file:{}", file.path);
        let open = frame.toggled(part, &target);
        let mut row = frame.canvas();
        row.put(7, if open { "-" } else { "+" }, SUBDUED, false);
        row.put(9, &format_path(&file.path, base), TEXT, false);
        let deletions = format!("−{}", file.deletions);
        let removed = if file.deletions > 0 {
            terminal::cell_width(&deletions)
        } else {
            0
        };
        if file.deletions > 0 {
            row.put(right - removed, &deletions, ERROR, true);
        }
        if file.additions > 0 {
            let additions = format!("+{}", file.additions);
            row.put(
                right - removed - 3 - additions.len(),
                &additions,
                ADDED,
                true,
            );
        }
        let hit = frame.hit(part, &target);
        frame.push(row, Some(hit));
        if open {
            if uses_inline_split(frame.width, frame.diff_preference) {
                frame.blank();
                frame.blank();
                frame.lines.extend(split_patch_lines(
                    &file.lines,
                    &file.path,
                    frame.width,
                    !frame.clipped,
                ));
                frame.blank();
                frame.blank();
            } else {
                inline_diff(frame, &file.lines);
            }
        }
    }
}

fn inline_diff(frame: &mut Frame, lines: &[PatchLine]) {
    let (left, right) = (1, frame.span().saturating_sub(2));
    frame.blank();
    frame.blank();
    for line in lines {
        let text = &line.text;
        let number = if line.kind == '-' { line.old } else { line.new };
        let (fg, row_bg, gutter_bg, body) = match line.kind {
            '+' => (
                ADDED,
                Some(ADDED_ROW),
                ADDED_GUTTER,
                format!("+ {}", text.trim_start()),
            ),
            '-' => (
                ERROR,
                Some(REMOVED_ROW),
                REMOVED_GUTTER,
                format!("- {}", text.trim_start()),
            ),
            _ => (SUBDUED, None, GUTTER, text.clone()),
        };
        let gutter = format!("{number}    ").chars().take(6).collect::<String>();
        let mut content = glyphs(" ", fg, false);
        content.extend(glyphs(&gutter, HINT, false));
        content.extend(glyphs(&format!("  {body}"), fg, false));
        let rows = if frame.clipped { 1 } else { usize::MAX };
        for (index, row) in wrap(&content, right - left)
            .into_iter()
            .take(rows)
            .enumerate()
        {
            let mut canvas = frame.canvas();
            if let Some(bg) = row_bg {
                canvas.fill(left, right, bg);
            }
            if index == 0 {
                canvas.fill(left + 1, left + 1 + gutter.len(), gutter_bg);
            }
            canvas.glyphs(left, &row);
            frame.lines.push(canvas.line());
        }
    }
    frame.blank();
    frame.blank();
}

type CapturedSide<'a> = (&'a PatchLine, usize);

fn captured_side(
    (line, number): CapturedSide<'_>,
    width: usize,
    word_wrap: bool,
) -> (Vec<Vec<Glyph>>, Color, Color) {
    let (foreground, fill, gutter) = match line.kind {
        '+' => (ADDED, ADDED_ROW, ADDED_GUTTER),
        '-' => (ERROR, REMOVED_ROW, REMOVED_GUTTER),
        _ => (SUBDUED, BACKGROUND, GUTTER),
    };
    let contents = &line.text;
    let heading = format!(" {number:<6} {} ", line.kind);
    let body_width = width.saturating_sub(terminal::cell_width(&heading));
    let mut rows = if body_width == 0 {
        vec![Vec::new()]
    } else if word_wrap {
        wrap(&glyphs(contents, foreground, false), body_width)
    } else {
        vec![glyphs(
            &terminal::trim_cells(&terminal::safe(contents), body_width),
            foreground,
            false,
        )]
    };
    if let Some(first) = rows.first_mut() {
        let mut prefix = glyphs(&heading, HINT, false);
        prefix.append(first);
        *first = prefix;
    }
    (rows, fill, gutter)
}

fn paint_captured_row(
    output: &mut Vec<Line>,
    width: usize,
    left: Option<CapturedSide<'_>>,
    right: Option<CapturedSide<'_>>,
    split: bool,
    word_wrap: bool,
) {
    let inner = width.saturating_sub(17);
    let start = 6;
    let middle = if split { inner / 2 } else { inner };
    let left = left.map(|side| captured_side(side, middle, word_wrap));
    let right = right.map(|side| captured_side(side, inner - middle, word_wrap));
    let rows = left
        .as_ref()
        .map_or(0, |(rows, _, _)| rows.len())
        .max(right.as_ref().map_or(0, |(rows, _, _)| rows.len()));
    for index in 0..rows {
        let mut canvas = Canvas::new(width);
        for (side, start, end) in [
            (left.as_ref(), start, start + middle),
            (right.as_ref(), start + middle, start + inner),
        ] {
            if let Some((rows, fill, gutter)) = side
                && let Some(row) = rows.get(index)
            {
                canvas.paint(start, end, *fill);
                if index == 0 {
                    canvas.paint(start + 1, (start + 7).min(end), *gutter);
                }
                let mut room = end - start;
                let count = row
                    .iter()
                    .take_while(|(text, _, _)| {
                        let cells = terminal::cell_width(text);
                        if cells > room {
                            return false;
                        }
                        room -= cells;
                        true
                    })
                    .count();
                canvas.at(start, &row[..count]);
            }
        }
        output.push(canvas.line());
    }
}

type StyledCells = Vec<(crate::style::ContentStyle, String)>;
type SplitSide<'a> = (&'a PatchLine, usize, Option<&'a [crate::highlight::Run]>);

fn split_side(
    (line, number, syntax): SplitSide<'_>,
    width: usize,
    word_wrap: bool,
) -> Vec<StyledCells> {
    let (fill, gutter, sign) = match line.kind {
        '+' => (ADDED_ROW, ADDED_GUTTER, chrome::SUCCESS),
        '-' => (REMOVED_ROW, REMOVED_GUTTER, chrome::ERROR),
        _ => (BACKGROUND, BACKGROUND, HINT),
    };
    let source = terminal::safe(&line.text);
    let number = number.to_string();
    let body_width = width.saturating_sub(number.len() + 4);
    let rows = if word_wrap {
        wrap(&glyphs(&source, TEXT, false), body_width)
            .into_iter()
            .map(|row| row.into_iter().map(|(text, _, _)| text).collect::<String>())
            .collect()
    } else {
        vec![terminal::trim_cells(&source, body_width)]
    };
    let mut offset = 0;
    rows.into_iter()
        .enumerate()
        .map(|(index, row)| {
            let mut cells = if index == 0 {
                vec![
                    (style(WHITE, gutter, false), " ".into()),
                    (style(HINT, gutter, false), number.clone()),
                    (style(sign, gutter, false), format!(" {}", line.kind)),
                    (style(WHITE, gutter, false), " ".into()),
                ]
            } else {
                vec![(style(WHITE, gutter, false), " ".repeat(number.len() + 4))]
            };
            let clipped = !word_wrap && terminal::cell_width(&source) > body_width;
            let content = if clipped {
                row.strip_suffix('…').unwrap_or(&row)
            } else {
                &row
            };
            if let Some(runs) = syntax
                && let Some(at) = source[offset..].find(content).map(|at| at + offset)
            {
                let end = at + content.len();
                let mut start = 0;
                for (text, ink) in runs {
                    let next = start + text.len();
                    let first = start.max(at);
                    let last = next.min(end);
                    if first < last
                        && let Some(piece) = source.get(first..last)
                    {
                        let mut style = crate::theme::semantic_style(style(
                            ink.fg,
                            ink.bg.unwrap_or(fill),
                            ink.bold,
                        ));
                        if ink.italic {
                            style.attributes.set(crate::style::Attribute::Italic);
                        }
                        if ink.underline {
                            style.attributes.set(crate::style::Attribute::Underlined);
                        }
                        cells.push((style, piece.to_owned()));
                    }
                    start = next;
                    if start >= end {
                        break;
                    }
                }
                if clipped {
                    cells.push((style(TEXT, fill, false), "…".into()));
                }
                offset = end;
            } else {
                cells.push((style(TEXT, fill, false), row.clone()));
            }
            let used = number.len() + 4 + terminal::cell_width(&row);
            cells.push((
                style(WHITE, fill, false),
                " ".repeat(width.saturating_sub(used)),
            ));
            cells
        })
        .collect()
}

fn paint_split_row(
    output: &mut Vec<Line>,
    width: usize,
    left: Option<SplitSide<'_>>,
    right: Option<SplitSide<'_>>,
    word_wrap: bool,
) {
    let inner = width - 17;
    // The transcript split widget has a five-cell inset before the patch panes.
    let start = 6;
    let left_width = inner / 2;
    let right_width = inner - left_width;
    let mut left = left
        .map_or_else(Vec::new, |side| split_side(side, left_width, word_wrap))
        .into_iter();
    let mut right = right
        .map_or_else(Vec::new, |side| split_side(side, right_width, word_wrap))
        .into_iter();
    let rows = left.len().max(right.len());
    let blank = |width| (style(WHITE, BACKGROUND, false), " ".repeat(width));
    for _ in 0..rows {
        let mut spans = vec![blank(start)];
        spans.extend(left.next().unwrap_or_else(|| vec![blank(left_width)]));
        spans.extend(right.next().unwrap_or_else(|| vec![blank(right_width)]));
        spans.push(blank(width - start - inner));
        let mut line = Line::new(
            spans
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<String>(),
            Ink::Normal,
        );
        line.spans = spans;
        output.push(line);
    }
}

fn captured_split_syntax(
    path: &str,
    patch: &[PatchLine],
    old: bool,
) -> Option<crate::highlight::Lines> {
    let filetype = crate::highlight::path(path)?;
    let source = patch
        .iter()
        .filter(|line| line.kind != if old { '+' } else { '-' })
        .map(|line| terminal::safe(&line.text))
        .collect::<Vec<_>>()
        .join("\n");
    let mut lines = crate::highlight::lines(filetype, &source, "ycoding")?;
    if filetype == "typescript" {
        // OpenTUI's TypeScript query uses the declaration capture for this storage keyword.
        for (text, ink) in lines.iter_mut().flatten() {
            if text == "const" && ink.fg == crate::theme::semantic(1) {
                ink.italic = true;
            }
        }
    }
    Some(lines)
}

fn uses_inline_split(width: usize, preference: Option<bool>) -> bool {
    width.saturating_sub(17) >= 100 && preference != Some(false)
}

pub(crate) fn captured_diff(
    text: &str,
    path: &str,
    width: usize,
    preference: Option<bool>,
    word_wrap: bool,
) -> Vec<Line> {
    let Some(patch) = patch(text, None, None) else {
        return Vec::new();
    };
    if width.saturating_sub(17) < 11 {
        return Vec::new();
    }
    if uses_inline_split(width, preference) {
        return split_patch_lines(&patch.lines, path, width, word_wrap);
    }
    let mut output = Vec::new();
    for line in &patch.lines {
        let number = if line.kind == '-' { line.old } else { line.new };
        paint_captured_row(
            &mut output,
            width,
            Some((line, number)),
            None,
            false,
            word_wrap,
        );
    }
    output
}

fn split_patch_lines(patch: &[PatchLine], path: &str, width: usize, word_wrap: bool) -> Vec<Line> {
    let mut output = Vec::new();
    let old_syntax = captured_split_syntax(path, patch, true);
    let new_syntax = captured_split_syntax(path, patch, false);
    let mut previous = old_syntax.as_ref().into_iter().flatten().map(Vec::as_slice);
    let mut next = new_syntax.as_ref().into_iter().flatten().map(Vec::as_slice);
    let mut old = Vec::new();
    let mut new = Vec::new();
    let flush =
        |output: &mut Vec<Line>, old: &mut Vec<SplitSide<'_>>, new: &mut Vec<SplitSide<'_>>| {
            let count = old.len().max(new.len());
            let mut old = old.drain(..);
            let mut new = new.drain(..);
            for _ in 0..count {
                paint_split_row(output, width, old.next(), new.next(), word_wrap);
            }
        };
    for line in patch {
        if line.starts_hunk || line.kind == ' ' {
            flush(&mut output, &mut old, &mut new);
        }
        match line.kind {
            '-' => old.push((line, line.old, previous.next())),
            '+' => new.push((line, line.new, next.next())),
            _ => paint_split_row(
                &mut output,
                width,
                Some((line, line.old, previous.next())),
                Some((line, line.new, next.next())),
                word_wrap,
            ),
        }
    }
    flush(&mut output, &mut old, &mut new);
    output
}

fn block_tool(frame: &mut Frame, label: &str, path: &str, part: &Value, body: &[Vec<Glyph>]) {
    let lifecycle = part_lifecycle(part, None, frame.now);
    let right = frame.span();
    let block = |frame: &Frame| {
        let mut canvas = frame.canvas();
        canvas.paint(2, ORIGIN + right, SURFACE);
        canvas.at(2, &glyphs("┃", SURFACE, false));
        canvas
    };
    let cap = |frame: &Frame, below: bool| {
        let mut canvas = frame.canvas();
        canvas.at(
            2,
            &glyphs(
                &crate::atelier::edge((ORIGIN + right).saturating_sub(2), below),
                SURFACE,
                false,
            ),
        );
        canvas.line()
    };
    frame.lines.push(cap(frame, false));
    let mut header = block(frame);
    let next = header.put(2, label, SUBDUED, false);
    header.put(next + 1, path, SUBDUED, false);
    let status = lifecycle.status();
    header.glyphs(right - glyph_width(&status), &status);
    frame.lines.push(header.line());
    if !body.is_empty() {
        frame.lines.push(block(frame).line());
    }
    for line in body {
        let mut row = block(frame);
        row.glyphs(2, line);
        frame.lines.push(row.line());
    }
    if part["state"]["status"] == "error" {
        let message = safe_detail(field(&part["state"]["error"], "message").unwrap_or_default());
        frame.lines.push(block(frame).line());
        let mut row = block(frame);
        row.put(2, &message, ERROR, false);
        frame.lines.push(row.line());
    }
    frame.lines.push(cap(frame, true));
}

fn tool_output(frame: &mut Frame, output: &str, error: bool, part: &str) {
    if output.trim().is_empty() {
        return;
    }
    let max_chars = 4 * frame.width.saturating_sub(6).max(20);
    let lines = output.split('\n').collect::<Vec<_>>();
    let chars = output.chars().count();
    let (preview, expandable) = if lines.len() <= 4 && chars <= max_chars {
        (output.to_owned(), false)
    } else {
        let mut visible = lines
            .iter()
            .take(4)
            .map(|line| (*line).to_owned())
            .collect::<Vec<_>>();
        if lines.len() > 4
            && let Some(last) = visible.last_mut()
        {
            last.push('…');
        }
        let preview = visible.join("\n");
        if preview.chars().count() > max_chars {
            let kept = preview
                .graphemes(true)
                .take(max_chars.saturating_sub(1))
                .collect::<String>();
            (format!("{kept}…"), true)
        } else {
            (preview, true)
        }
    };
    let expandable = expandable || preview != output;
    let expanded = expandable && frame.toggled(part, "output");
    let shown = if expanded { output } else { preview.as_str() };
    let hit = expandable.then(|| frame.hit(part, "output"));
    let color = if error { ERROR } else { SUBDUED };
    for (index, line) in shown.split('\n').enumerate() {
        let prefix = match (index, expandable, expanded) {
            (0, true, true) => "- ",
            (0, true, false) => "+ ",
            (0, false, _) => "↳ ",
            _ => "  ",
        };
        for row in wrap_text_linked(
            &format!("{prefix}{line}"),
            color,
            false,
            frame.span().saturating_sub(2),
        ) {
            let mut canvas = frame.canvas();
            canvas.glyphs(2, &row.glyphs);
            canvas.add_links(2, &row.links);
            frame.push(canvas, hit.clone());
        }
    }
}

const TOOL_IMAGES: usize = 4;

fn image_activity(frame: &mut Frame, part: &Value, session: &str) {
    let nested = part["name"] == "execute";
    if nested {
        let life = tool_lifecycle(
            part,
            None,
            part["state"]["structured"]["error"] == true,
            frame.now,
        );
        let label = crate::attachment::image_route(&part["state"]).map_or_else(
            || "Code Mode".into(),
            |route| format!("Code Mode · {route}"),
        );
        frame.activity(
            (life.marker(), life.color),
            &glyphs(&label, TEXT, false),
            &life.status(),
        );
    }
    let mut shown = 0;
    let message = frame.message;
    for call in crate::attachment::image_calls(part, session, message) {
        let status = field(call.state, "status").unwrap_or("streaming");
        let failed = call.failed();
        let life = if nested {
            lifecycle(
                status,
                (None, None, None),
                &call.state["error"],
                None,
                failed.then_some(("failed", ERROR)),
                frame.now,
            )
        } else {
            tool_lifecycle(part, None, failed, frame.now)
        };
        frame.activity(
            (life.marker(), life.color),
            &glyphs(&call.label(), TEXT, false),
            &life.status(),
        );
        if let Some(detail) = call.detail() {
            let tone = if life.errored() || call.state["structured"]["export"] == "failed" {
                WARNING
            } else {
                SUBDUED
            };
            frame.text(4, &detail, tone);
        }
        let Some(image) = call
            .original
            .filter(|_| !session.is_empty() && shown < TOOL_IMAGES)
        else {
            continue;
        };
        shown += 1;
        let image = Arc::new(image);
        let cols = frame.span().saturating_sub(4).clamp(1, 20);
        for mut slice in crate::graphics::Slice::rows(
            crate::graphics::Picture::Attachment(image.digest.clone()),
            &image.name,
            (ORIGIN + 4) as u16,
            cols as u16,
            crate::pictures::THUMB_ROWS as u16,
            rgb_of(BACKGROUND),
        ) {
            slice.generated = Some(Arc::clone(&image));
            let mut line = frame
                .canvas()
                .line()
                .with_images(frame.width + 4, vec![slice]);
            line.selectable = terminal::SelectionArea::None;
            frame.lines.push(line);
        }
    }
}

fn video_activity(frame: &mut Frame, part: &Value, cards: &[crate::video::Card]) {
    for card in crate::video::inline(part, cards) {
        let from = frame.lines.len();
        for (index, (label, tone)) in card.lines.iter().enumerate() {
            if index == 0 && card.poster {
                let cols = frame.span().saturating_sub(4).clamp(1, 28);
                for slice in crate::graphics::Slice::rows(
                    crate::graphics::Picture::Missing("Loading…".into()),
                    "Video poster",
                    (ORIGIN + 4) as u16,
                    cols as u16,
                    4,
                    rgb_of(BACKGROUND),
                ) {
                    let mut line = frame
                        .canvas()
                        .line()
                        .with_images(frame.width + 4, vec![slice]);
                    line.selectable = terminal::SelectionArea::None;
                    frame.lines.push(line);
                }
            }
            for text in label.lines() {
                frame.text(if index == 0 { 2 } else { 4 }, text, *tone);
            }
        }
        if let Some(id) = card.id {
            let hit = frame.hit(
                field(part, "id").unwrap_or_default(),
                &format!("video:{id}"),
            );
            for line in &mut frame.lines[from..] {
                line.hit = Some(hit.clone());
            }
        }
    }
}

fn tool_images(frame: &mut Frame, part: &Value) {
    if protected_tool(part) {
        return;
    }
    let images = part["state"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            field(item, "type") == Some("file")
                && field(item, "mime").is_some_and(|mime| mime.starts_with("image/"))
        })
        .filter_map(|item| {
            let picture = image_target(field(item, "uri")?)?.picture()?;
            Some((
                picture,
                field(item, "name").unwrap_or("tool image").to_owned(),
            ))
        })
        .take(TOOL_IMAGES)
        .collect::<Vec<_>>();
    for (picture, name) in images {
        frame.blank();
        frame.picture(2, picture, &name);
    }
}

fn tool(frame: &mut Frame, part: &Value, base: &str) {
    let name = field(part, "name").unwrap_or("tool");
    let kind = display(name);
    let state = &part["state"];
    let status = field(state, "status").unwrap_or("completed");
    if matches!(kind, "interaction" | "decision") {
        return activity_tool(frame, part);
    }
    if kind == "execute" && (status == "error" || protected_tool(part)) {
        return execute(frame, part);
    }
    let output = output_of(part);
    let input = input_of(part);
    let patches = if status == "error" {
        Vec::new()
    } else {
        let structured = structured_patches(part);
        if structured.is_empty() {
            output
                .as_deref()
                .and_then(|output| patch(output, None, None))
                .into_iter()
                .collect()
        } else {
            structured
        }
    };
    let id = field(part, "id").unwrap_or_default();
    if status == "completed" && !patches.is_empty() {
        return file_changes(frame, patches, base, id);
    }
    if status == "error" || matches!(kind, "generic" | "shell" | "subagent" | "skill") {
        return activity_tool(frame, part);
    }
    let path = format_path(field(&input, "path").unwrap_or_default(), base);
    match kind {
        "write" => inline_tool(
            frame,
            part,
            field(&input, "path").is_some(),
            "Preparing write...",
            &format!("Write {path}"),
        ),
        "edit" if matches!(status, "streaming" | "running") => {
            let lifecycle = part_lifecycle(part, None, frame.now);
            let detail = if path.is_empty() {
                "Preparing edit...".to_owned()
            } else {
                path
            };
            frame.activity(
                (lifecycle.marker(), lifecycle.color),
                &glyphs(&format!("Edit {detail}"), TEXT, false),
                &lifecycle.status(),
            );
        }
        "edit" if path.is_empty() => {
            let lifecycle = part_lifecycle(part, None, frame.now);
            frame.activity(
                (lifecycle.marker(), lifecycle.color),
                &glyphs("Preparing edit…", TEXT, false),
                &lifecycle.status(),
            );
        }
        "edit" => block_tool(frame, "← Edit", &path, part, &[]),
        "patch" => {
            let applied = state["structured"]["applied"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| Some((field(item, "type")?, field(item, "resource")?)))
                .collect::<Vec<_>>();
            if applied.is_empty() {
                let targets = field(&input, "patchText")
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|line| {
                        ["*** Add File: ", "*** Update File: ", "*** Delete File: "]
                            .into_iter()
                            .find_map(|prefix| line.strip_prefix(prefix))
                    })
                    .map(str::trim)
                    .collect::<Vec<_>>();
                let lifecycle = part_lifecycle(part, None, frame.now);
                let detail = if targets.len() == 1 {
                    format_path(targets[0], base)
                } else {
                    String::new()
                };
                let label = if detail.is_empty() {
                    "Patching".to_owned()
                } else {
                    format!("Patching {detail}")
                };
                frame.activity(
                    (lifecycle.marker(), lifecycle.color),
                    &glyphs(&label, TEXT, false),
                    &lifecycle.status(),
                );
                return;
            }
            for (index, (kind, resource)) in applied.into_iter().enumerate() {
                if index > 0 {
                    frame.blank();
                }
                let label = match kind {
                    "add" => "# Created",
                    "delete" => "# Deleted",
                    _ => "← Patched",
                };
                let color = if kind == "delete" { ERROR } else { SUBDUED };
                block_tool(
                    frame,
                    label,
                    &format_path(resource, base),
                    part,
                    &[glyphs(resource, color, false)],
                );
            }
        }
        "webfetch" => {
            let url = field(&input, "url");
            inline_tool(
                frame,
                part,
                url.is_some(),
                "Fetching from the web...",
                &format!("WebFetch {}", url.unwrap_or_default()),
            );
        }
        "websearch" => {
            let query = field(&input, "query");
            let provider = match field(&state["structured"], "provider") {
                Some("parallel") => "Parallel Web Search",
                Some("exa") => "Exa Web Search",
                _ => "Web Search",
            };
            let results = state["structured"]["numResults"]
                .as_f64()
                .map_or(String::new(), |count| format!("({count} results)"));
            inline_tool(
                frame,
                part,
                query.is_some(),
                "Searching web...",
                format!("{provider} \"{}\" {results}", query.unwrap_or_default()).trim_end(),
            );
        }
        "read" => inline_tool(
            frame,
            part,
            field(&input, "path").is_some(),
            "Reading file...",
            &format!("Read {path}"),
        ),
        "glob" | "grep" => {
            let pattern = field(&input, "pattern");
            let (title, pending, key) = if kind == "glob" {
                ("Glob", "Finding files...", "count")
            } else {
                ("Grep", "Searching content...", "matches")
            };
            let scope = if path.is_empty() {
                String::new()
            } else {
                format!("in {path} ")
            };
            let count = state["structured"][key]
                .as_u64()
                .map_or(String::new(), |count| {
                    format!("({count} {})", if count == 1 { "match" } else { "matches" })
                });
            inline_tool(
                frame,
                part,
                pattern.is_some(),
                pending,
                format!("{title} \"{}\" {scope}{count}", pattern.unwrap_or_default()).trim_end(),
            );
        }
        "lsp" => {
            let action = field(&input, "action");
            let position = match (
                state["input"]["line"].as_u64(),
                state["input"]["column"].as_u64(),
            ) {
                (Some(line), Some(column)) => format!(":{line}:{column}"),
                (Some(line), None) => format!(":{line}"),
                _ => String::new(),
            };
            let target = if path.is_empty() {
                String::new()
            } else {
                format!("{path}{position} ")
            };
            let structured = &state["structured"];
            let count = if structured["available"] == false {
                "(unavailable)".to_owned()
            } else {
                structured["result"]["items"]
                    .as_array()
                    .map(Vec::len)
                    .or_else(|| structured["changes"].as_array().map(Vec::len))
                    .map_or(String::new(), |count| {
                        let noun = if structured["changes"].is_array() {
                            "file"
                        } else {
                            "result"
                        };
                        format!("({count} {noun}{})", if count == 1 { "" } else { "s" })
                    })
            };
            inline_tool(
                frame,
                part,
                action.is_some(),
                "Querying language server...",
                format!("LSP {} {target}{count}", action.unwrap_or_default()).trim_end(),
            );
        }
        "question" => question(frame, part),
        "todowrite" if matches!(status, "streaming" | "running") => {
            let lifecycle = part_lifecycle(part, None, frame.now);
            frame.activity(
                (lifecycle.marker(), lifecycle.color),
                &glyphs(&format!("◆ {name}"), TEXT, false),
                &lifecycle.status(),
            );
        }
        "todowrite" => {
            let mut body = Vec::new();
            for item in state["structured"]["todos"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let (marker, color) = match field(item, "status") {
                    Some("completed") => ("ok", SUCCESS),
                    Some("in_progress") => ("..", WARNING),
                    Some("cancelled") => ("xx", ERROR),
                    _ => ("--", SUBDUED),
                };
                let text = field(item, "content").unwrap_or_default();
                for (index, line) in wrap_text(
                    text,
                    if marker == "ok" { SUBDUED } else { color },
                    false,
                    frame.span().saturating_sub(8),
                )
                .into_iter()
                .enumerate()
                {
                    let mut row = glyphs(if index == 0 { marker } else { "  " }, color, false);
                    row.extend(glyphs("  ", SUBDUED, false));
                    row.extend(line);
                    body.push(row);
                }
            }
            block_tool(frame, &format!("◆ {name}"), "", part, &body)
        }
        "execute" => execute(frame, part),
        _ => activity_tool(frame, part),
    }
    if !matches!(
        kind,
        "shell"
            | "write"
            | "edit"
            | "patch"
            | "question"
            | "subagent"
            | "skill"
            | "todowrite"
            | "decision"
    ) {
        let output = output.unwrap_or_default();
        let output = if kind == "execute" {
            crate::shell::EscapeState::default().plain(&output)
        } else {
            output
        };
        let error = kind == "execute" && state["structured"]["error"] == true;
        tool_output(frame, &output, error, id);
    }
}

fn tool_details(frame: &mut Frame, part: &Value, start: usize) {
    if let Some(id) = field(part, "id") {
        frame.highlight(start, id);
    }
    let Some(output) = output_of(part).filter(|output| !output.trim().is_empty()) else {
        return;
    };
    let Some(id) = field(part, "id") else { return };
    let Some(row) = frame.lines.get(start).filter(|row| {
        let text = row.text.trim_start();
        ["✓", "!!", ".."]
            .iter()
            .any(|marker| text.starts_with(marker))
    }) else {
        return;
    };
    if row.hit.is_some() {
        return;
    }
    let expanded = frame.toggled(id, "tool-detail");
    let hit = frame.hit(id, "tool-detail");
    let row = &mut frame.lines[start];
    if expanded || field(part, "name") == Some("skill") {
        let mut cells = terminal::cells(row, terminal::cell_width(&row.text));
        if let Some(cell) = cells.get_mut(ORIGIN + 2) {
            cell.1 = if expanded { "-" } else { "+" }.into();
        }
        row.text = cells.iter().map(|(_, text)| text.as_str()).collect();
        row.spans = cells;
    }
    row.hit = Some(hit);
    if expanded {
        frame.blank();
        let width = frame.span().saturating_sub(4);
        let name = field(part, "name").unwrap_or("tool");
        let output = if matches!(display(name), "generic" | "interaction") {
            let request = tool_label(part);
            let response = tool_text(&output);
            let mut lines = response.lines();
            let mut response = lines
                .by_ref()
                .take(8)
                .map(|line| terminal::trim_cells(&terminal::safe(line), width * 2))
                .collect::<Vec<_>>()
                .join("\n");
            if lines.next().is_some() {
                response.push('…');
            }
            format!(
                "Request · {}\nResponse · {response}",
                terminal::trim_cells(&terminal::safe(&request), width * 2)
            )
        } else {
            output
        };
        for row in wrap_text(&output, SUBDUED, false, width) {
            frame.row(4, &row);
        }
    }
}

fn question(frame: &mut Frame, part: &Value) {
    let input = input_of(part);
    let metadata = metadata(part);
    let questions = input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| field(item, "question"))
        .collect::<Vec<_>>();
    let Some(answers) = metadata["answers"].as_array() else {
        let count = questions.len();
        return inline_tool(
            frame,
            part,
            count > 0,
            "Asking questions...",
            &format!(
                "Asked {count} question{}",
                if count == 1 { "" } else { "s" }
            ),
        );
    };
    let answers = answers
        .iter()
        .map(|answer| {
            answer
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let timed_out = metadata["timedOutAfterSeconds"].is_number();
    let width = frame.span().saturating_sub(2);
    let mut body = Vec::new();
    for (index, question) in questions.into_iter().enumerate() {
        if index > 0 {
            body.push(Vec::new());
        }
        let answer = answers.get(index).filter(|answer| !answer.is_empty());
        let text = if timed_out {
            "(timed out)".to_owned()
        } else if !metadata["deferredItemID"].is_null() {
            "(awaiting review)".to_owned()
        } else if metadata["reviewFull"] == true {
            "(review box full)".to_owned()
        } else {
            answer.map_or("(no answer)".into(), |answer| answer.join(", "))
        };
        body.extend(wrap_text(question, SUBDUED, false, width));
        body.extend(wrap_text(
            &text,
            if timed_out { WARNING } else { TEXT },
            false,
            width,
        ));
        if answer.is_none() && !metadata["source"].is_null() {
            body.extend(wrap_text(
                "awaiting an authorized client decision",
                WARNING,
                false,
                width,
            ));
        }
    }
    block_tool(frame, "# Questions", "", part, &body);
}

fn execute(frame: &mut Frame, part: &Value) {
    let state = &part["state"];
    let failed = state["status"] == "error" || state["structured"]["error"] == true;
    let lifecycle = tool_lifecycle(part, None, failed, frame.now);
    let label = execute_label(part, frame.span());
    frame.activity(
        (lifecycle.marker(), lifecycle.color),
        &lines_glyphs(&label, if failed { ERROR } else { SUBDUED }),
        &lifecycle.status(),
    );
}

fn execute_label(part: &Value, width: usize) -> String {
    let metadata = &part["state"]["structured"];
    let status = field(&part["state"], "status").unwrap_or("completed");
    let mut lines = vec!["execute".to_owned()];
    for call in metadata["toolCalls"]
        .as_array()
        .filter(|_| status != "streaming")
        .into_iter()
        .flatten()
    {
        let (Some(tool), Some(state)) = (field(call, "tool"), field(call, "status")) else {
            continue;
        };
        let state = match state {
            "running" => "running",
            "completed" => "done",
            "error" => "failed",
            _ => continue,
        };
        let input = &call["input"];
        let name = field(call, "name").unwrap_or(tool);
        let label = match name {
            "session_control" | "tools.session_control"
                if crate::session::recorded_history::history_input(input) =>
            {
                "Session history".to_owned()
            }
            "interaction" => interaction_label(input),
            "decision" if state == "failed" => "Decision".into(),
            "decision" => decision_label(input),
            _ => {
                let args = worktree_summary(&summary(input));
                if args.is_empty() {
                    tool.to_owned()
                } else {
                    format!("{tool} {args}")
                }
            }
        };
        let state = if name == "interaction" && state == "done" {
            interaction_outcome(&call["structured"]).map_or(state, |(outcome, _)| outcome)
        } else {
            state
        };
        let width = width.saturating_sub(9 + state.len());
        let label = terminal::trim_cells(&terminal::safe(&label), width);
        lines.push(format!("↳ {label} · {state}"));
    }
    lines.join("\n")
}

fn metadata(part: &Value) -> Value {
    let structured = &part["state"]["structured"];
    if part["state"]["status"] == "streaming" || !structured.is_object() {
        return Value::Object(Default::default());
    }
    structured.clone()
}

pub(crate) fn tool_label(part: &Value) -> String {
    if let Some(summary) = crate::attachment::media_summary(part) {
        return summary;
    }
    let name = field(part, "name").unwrap_or("tool");
    let state = &part["state"];
    let input = &state["input"];
    match name {
        "interaction" => interaction_label(input),
        "decision" if state["status"] == "error" => {
            let message = tool_text(field(&state["error"], "message").unwrap_or_default());
            let reason = terminal::safe(message.lines().next().unwrap_or("failed"));
            format!("Decision {}", terminal::trim_cells(&reason, 256))
        }
        "decision" => decision_label(input),
        "execute" => execute_label(part, 256),
        _ => {
            let args = summary(input);
            let name = terminal::safe(name);
            if args.is_empty() {
                name
            } else {
                worktree_summary(&format!("{name} {args}"))
            }
        }
    }
}

fn explored(frame: &mut Frame, parts: &[&Value], completed: bool, ungrouped: Option<&str>) {
    if let [part] = parts
        && completed
        && field(part, "name").is_some_and(|name| name.eq_ignore_ascii_case("grep"))
        && part["state"]["status"] == "completed"
        && let Some(pattern) = field(&part["state"]["input"], "pattern")
        && let Some(matches) = part["state"]["structured"]["matches"].as_u64()
    {
        let summary = format!(
            "{matches} {}",
            if matches == 1 { "match" } else { "matches" }
        );
        let lifecycle = part_lifecycle(part, Some(&summary), frame.now);
        let start = frame.lines.len();
        frame.activity(
            (lifecycle.marker(), lifecycle.color),
            &glyphs(&format!("grep \"{pattern}\""), TEXT, false),
            &lifecycle.status(),
        );
        tool_details(frame, part, start);
        return;
    }
    if let Some(base) = ungrouped {
        for part in parts {
            let start = frame.lines.len();
            tool(frame, part, base);
            tool_details(frame, part, start);
        }
        return;
    }
    let lifecycle = group_lifecycle(parts, frame.now);
    let active = matches!(lifecycle.label, "pending" | "running");
    let id = field(parts[0], "id").unwrap_or("explore");
    let expanded = frame.toggled(id, "explore");
    let label = format!(
        "{} {} — {} {}",
        if expanded { "-" } else { "+" },
        if active { "Exploring" } else { "Explored" },
        parts.len(),
        if parts.len() == 1 {
            "search"
        } else {
            "searches"
        }
    );
    let (marker, color, fg) = match lifecycle.label {
        "failed" => ("!!", ERROR, TEXT),
        "cancelled" => ("!!", WARNING, SUBDUED),
        "pending" | "running" => ("..", INFO, SUBDUED),
        _ => ("ok", SUCCESS, SUBDUED),
    };
    frame.activity(
        (marker, color),
        &glyphs(&label, fg, false),
        &lifecycle.status(),
    );
    if let Some(row) = frame.lines.last_mut() {
        row.hit = Some(Hit::Toggle {
            message: frame.message.into(),
            part: id.into(),
            target: "explore".into(),
        });
    }
    if expanded {
        for part in parts {
            let start = frame.lines.len();
            tool(frame, part, ungrouped.unwrap_or(""));
            tool_details(frame, part, start);
        }
    }
}

fn reasoning(frame: &mut Frame, part: &Value, message: &Value) {
    let content = field(part, "text")
        .unwrap_or_default()
        .replace("[REDACTED]", "");
    let content = content.trim();
    let done = part["time"]["completed"].is_number() || message["time"]["completed"].is_number();
    let end = part["time"]["completed"]
        .as_u64()
        .or_else(|| message["time"]["completed"].as_u64());
    let start = part["time"]["created"]
        .as_u64()
        .or_else(|| message["time"]["created"].as_u64());
    let elapsed = match (start, end) {
        (Some(start), Some(end)) => end.saturating_sub(start),
        _ => 0,
    };
    let title = content
        .strip_prefix("**")
        .and_then(|rest| rest.split_once("**"))
        .filter(|(title, rest)| {
            !title.contains('\n')
                && !title.trim().is_empty()
                && (rest.is_empty() || rest.starts_with("\n\n") || rest.starts_with("\r\n\r\n"))
        })
        .map(|(title, _)| title.trim().to_owned());
    let label = if done {
        "Thought".to_owned()
    } else {
        title.map_or("Thinking".into(), |title| format!("Thinking: {title}"))
    };
    let status = if done && elapsed > 0 {
        glyphs(&duration(elapsed), SUBDUED, false)
    } else {
        Vec::new()
    };
    let marker = if done { ("ok", SUCCESS) } else { ("..", INFO) };
    frame.activity(marker, &glyphs(&label, SUBDUED, false), &status);
    frame.blank();
    for row in concealed(content, frame.span().saturating_sub(9)) {
        let mut canvas = frame.canvas();
        canvas.put(7, "┃", SURFACE, false);
        canvas.glyphs(9, &row.glyphs);
        canvas.add_links(9, &row.links);
        frame.lines.push(canvas.line());
    }
}

fn reasoning_title(part: &Value) -> Option<String> {
    let content = field(part, "text")
        .unwrap_or_default()
        .replace("[REDACTED]", "");
    content
        .trim()
        .strip_prefix("**")
        .and_then(|rest| rest.split_once("**"))
        .filter(|(title, rest)| {
            !title.contains('\n')
                && !title.trim().is_empty()
                && (rest.is_empty() || rest.starts_with("\n\n") || rest.starts_with("\r\n\r\n"))
        })
        .map(|(title, _)| title.trim().to_owned())
}

fn thought(frame: &mut Frame, parts: &[&Value], message: &Value, key: &str) {
    let done = |part: &Value| {
        part["time"]["completed"].is_number() || message["time"]["completed"].is_number()
    };
    let completed = parts.iter().all(|part| done(part));
    let latest = parts.iter().fold(None, |previous, part| {
        reasoning_title(part).or(if done(part) { None } else { previous })
    });
    let elapsed = parts
        .iter()
        .filter_map(|part| {
            let start = part["time"]["created"].as_u64()?;
            let end = part["time"]["completed"].as_u64()?;
            Some(end.saturating_sub(start))
        })
        .sum::<u64>();
    let label = if completed {
        let mut label = "Thought".to_owned();
        if let Some(title) = &latest {
            label.push_str(": ");
            label.push_str(title);
        }
        if parts.len() > 1 {
            label.push_str(&format!(" · {} steps", parts.len()));
        }
        label
    } else {
        latest.map_or("Thinking".into(), |title| format!("Thinking: {title}"))
    };
    let status = if completed && elapsed > 0 {
        glyphs(&duration(elapsed), SUBDUED, false)
    } else {
        Vec::new()
    };
    let marker = if completed {
        ("ok", SUCCESS)
    } else {
        ("..", INFO)
    };
    let contents = parts
        .iter()
        .filter_map(|part| field(part, "text"))
        .map(|text| text.replace("[REDACTED]", ""))
        .filter(|text| !text.trim().is_empty())
        .collect::<Vec<_>>();
    let expanded = frame.toggled(key, "thought");
    let label = if contents.is_empty() || !expanded {
        label
    } else {
        format!("- {label}")
    };
    frame.activity(marker, &glyphs(&label, SUBDUED, false), &status);
    if !contents.is_empty() {
        if let Some(row) = frame.lines.last_mut() {
            row.hit = Some(Hit::Toggle {
                message: frame.message.into(),
                part: key.into(),
                target: "thought".into(),
            });
        }
        if expanded {
            for content in contents {
                frame.blank();
                for row in concealed(&content, frame.span().saturating_sub(9)) {
                    frame.linked_row(9, &row);
                }
            }
        }
    }
}

fn model_name(app: &App, model: &Value) -> String {
    chrome::model_label(model, &app.models, &app.providers).unwrap_or_default()
}

fn provider_error(error: &Value) -> String {
    let message = safe_detail(field(error, "message").unwrap_or_default());
    if !message.is_empty() && message != "Sensitive response detail omitted." {
        return message;
    }
    match field(error, "type") {
        Some("provider.auth") => "Provider authentication failed. Check the provider connection.",
        Some("provider.internal") => {
            "The provider encountered an internal error. Retry the request."
        }
        Some("provider.transport") => "The provider connection was interrupted. Retry the request.",
        Some("provider.rate-limit") => "The provider rate limit was reached. Try again later.",
        Some("provider.quota") => "The provider quota was exhausted. Check the provider account.",
        Some("provider.content-filter") => "The provider blocked the response.",
        Some("provider.invalid-request") => {
            "The provider rejected the request. Sensitive details omitted."
        }
        Some("provider.invalid-output") => {
            "The provider returned a response that could not be read. Retry the request."
        }
        _ => "Provider request failed. Sensitive details omitted.",
    }
    .into()
}

fn footer(frame: &mut Frame, app: &App, message: &Value, headed: bool) {
    let agent = chrome::titlecase(field(message, "agent").unwrap_or_default());
    let mut model = model_name(app, &message["model"]);
    if message["model"]["providerID"] == "grok"
        && let Some(variant) = field(&message["model"], "variant")
    {
        model.push_str(&format!(" ({variant})"));
    }
    let time = &message["time"];
    let elapsed = match (time["created"].as_u64(), time["completed"].as_u64()) {
        (Some(start), Some(end)) if end > start => Some(duration(end - start)),
        _ => None,
    };
    let error = &message["error"];
    let interrupted = field(error, "message") == Some("Step interrupted");
    let failed = !error.is_null() && !interrupted;
    if failed && headed {
        frame.text(0, &provider_error(error), ERROR);
    } else if failed {
        frame.text(2, &agent, ERROR);
        frame.text(2, &provider_error(error), ERROR);
    }
    for reroute in message["reroutes"].as_array().into_iter().flatten() {
        frame.blank();
        let text = format!(
            "↪ Switched from {} to {}: {}",
            model_name(app, &reroute["from"]),
            model_name(app, &reroute["model"]),
            provider_error(&reroute["error"])
        );
        frame.text(2, &text, WARNING);
    }
    if failed {
        frame.blank();
    }
    let agent_color = if interrupted {
        SUBDUED
    } else {
        chrome::agent_color(&app.agents, field(message, "agent").unwrap_or_default())
    };
    let width = frame.span().saturating_sub(2).max(1);
    let mut row = Vec::new();
    for (value, ink) in [
        ((!failed).then_some(agent.as_str()), agent_color),
        (Some(model.as_str()), SUBDUED),
        (elapsed.as_deref(), SUBDUED),
        (interrupted.then_some("interrupted"), SUBDUED),
    ] {
        let Some(text) = value.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let part = glyphs(text, ink, false);
        let cells = glyph_width(&part);
        if !row.is_empty() {
            if glyph_width(&row) + 3 + cells <= width {
                row.extend(glyphs(" · ", SUBDUED, false));
            } else {
                frame.row(2, &row);
                row.clear();
            }
        }
        if cells > width {
            for line in wrap(&part, width) {
                frame.row(2, &line);
            }
        } else {
            row.extend(part);
        }
    }
    if !row.is_empty() {
        frame.row(2, &row);
    }
}

/// A root subagent call shows as a side twig on the Focus spine once the Session has a child,
/// from the width where the spine is drawn.
fn twig(part: &Value, width: usize, root: bool) -> bool {
    root && width >= TWIG_MIN_WIDTH
        && display(field(part, "name").unwrap_or_default()) == "subagent"
        && field(&part["state"]["structured"], "sessionID").is_some()
}

pub(crate) fn tool_visible(part: &Value, root: bool) -> bool {
    let name = field(part, "name").unwrap_or_default();
    if root && display(name) == "subagent" {
        return false;
    }
    if name == "goal" || (name != "execute" && !structured_patches_completed(part).is_empty()) {
        return false;
    }
    if name == "skill" && part["state"]["structured"]["alreadyActive"] == true {
        return false;
    }
    true
}

pub(crate) fn completed_todo(part: &Value) -> bool {
    field(part, "type") == Some("tool")
        && field(part, "name") == Some("todowrite")
        && part["state"]["status"] == "completed"
}

pub(crate) fn latest_todo(messages: &[Value]) -> Option<(&str, &str)> {
    messages.iter().rev().find_map(|message| {
        let message_id = field(message, "id")?;
        message["content"]
            .as_array()?
            .iter()
            .rev()
            .find_map(|part| {
                completed_todo(part)
                    .then(|| Some((message_id, field(part, "id")?)))
                    .flatten()
            })
    })
}

fn structured_patches_completed(part: &Value) -> Vec<Patch> {
    if part["state"]["status"] == "completed"
        && matches!(
            field(part, "name"),
            Some("edit" | "write" | "patch" | "apply_patch")
        )
    {
        structured_patches(part)
    } else {
        Vec::new()
    }
}

pub(crate) struct Assistant<'a> {
    pub app: &'a App,
    pub videos: &'a [crate::video::Card],
    pub active_find: Option<&'a crate::find::Match>,
    pub markdown_cache: &'a mut MarkdownCache,
    pub root: bool,
    pub latest_todo: Option<(&'a str, &'a str)>,
    pub closing: bool,
    pub waiting: bool,
    pub now: u64,
    pub still: bool,
}

pub(crate) fn clock_sample(
    message: &Value,
    still: bool,
    shells: &[crate::shell::Shell],
    sending: bool,
    now: u64,
) -> Option<u64> {
    let mut sample = crate::ink::sample(now);
    let animated = match field(message, "type") {
        Some("user") => !still && sending,
        Some("shell") => {
            return (field(message, "status").unwrap_or("running") == "running").then_some(now);
        }
        Some("assistant") => message["content"].as_array().is_some_and(|parts| {
            let mut motion = false;
            for part in parts {
                motion |= match field(part, "type") {
                    Some("reasoning") => {
                        !still
                            && !part["time"]["completed"].is_number()
                            && !message["time"]["completed"].is_number()
                    }
                    Some("tool") => {
                        let status = field(&part["state"], "status").unwrap_or("completed");
                        let name = display(field(part, "name").unwrap_or_default());
                        if background_shell(part, name, status, shells)
                            .map_or(!matches!(status, "completed" | "error"), |shell| {
                                shell.status() == "running"
                            })
                        {
                            sample = now;
                            return true;
                        }
                        if still || status == "error" {
                            continue;
                        }
                        let input = &part["state"]["input"];
                        match name {
                            "write" | "read" => field(input, "path").is_none(),
                            "glob" | "grep" => field(input, "pattern").is_none(),
                            "lsp" => field(input, "action").is_none(),
                            "webfetch" => field(input, "url").is_none(),
                            "websearch" => field(input, "query").is_none(),
                            "question" => input["questions"].as_array().is_none_or(|questions| {
                                !questions
                                    .iter()
                                    .any(|question| field(question, "question").is_some())
                            }),
                            _ => false,
                        }
                    }
                    _ => false,
                };
            }
            motion
        }),
        _ => false,
    };
    animated.then_some(sample)
}

enum Row<'a> {
    History(&'a Value, &'a crate::session::recorded_history::Summary),
    Text(Cow<'a, str>, usize),
    Reasoning(Vec<&'a Value>),
    Explore(Vec<&'a Value>, bool),
    Tool(&'a Value),
}

fn complete(rows: &mut [Row]) {
    if let Some(Row::Explore(_, completed)) = rows.last_mut() {
        *completed = true;
    }
}

const NO_ANSWER: &str = "The model finished without writing an answer.";

fn answer_heading(frame: &mut Frame, app: &App, root: bool, message: &Value) {
    let (label, color) = if root {
        ("✦  YCoding".to_owned(), chrome::ACTIVE)
    } else {
        (
            format!(
                "{} SUBAGENT",
                field(&app.transcript.info, "title")
                    .unwrap_or("Subagent")
                    .to_uppercase()
            ),
            INFO,
        )
    };
    let mut heading = frame.canvas();
    let end = heading.at(0, &glyphs(&label, color, true));
    if root && let Some(agent) = field(message, "agent").filter(|agent| !agent.is_empty()) {
        heading.at(
            end,
            &glyphs(
                &format!("   {}", terminal::safe(agent)),
                chrome::LABEL,
                false,
            ),
        );
    }
    let mut line = heading.line();
    line.node = Some(Node::Reply);
    line.selectable = terminal::SelectionArea::None;
    frame.lines.push(line);
}

fn finished_without_text(context: &Assistant, message: &Value) -> bool {
    let error = &message["error"];
    if field(error, "message") == Some("Step interrupted") {
        return false;
    }
    let settled = message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .all(|part| {
            field(part, "type") != Some("tool")
                || matches!(field(&part["state"], "status"), Some("completed" | "error"))
        });
    let failed = !error.is_null() || field(message, "finish") == Some("error");
    let finished = matches!(
        field(message, "finish"),
        Some("stop" | "length" | "content-filter")
    );
    settled && (failed || (finished && context.closing && !context.waiting))
}

#[cfg(test)]
fn assistant(context: &mut Assistant, message: &Value, width: usize) -> Vec<Line> {
    let rows =
        crate::session::recorded_history::project(&[message], context.app.settings.grouping());
    assistant_rows(context, message, width, rows[0].as_deref())
}

pub(crate) fn assistant_rows(
    context: &mut Assistant,
    message: &Value,
    width: usize,
    history: Option<&crate::session::recorded_history::Rows>,
) -> Vec<Line> {
    let mut frame = Frame {
        width,
        lines: Vec::new(),
        now: context.now,
        still: context.still,
        message: field(message, "id").unwrap_or_default(),
        toggled: &context.app.expanded_changes,
        shells: &context.app.shells,
        find: context.active_find.map(|found| (found, context.app)),
        clipped: !context.app.settings.diff_wrap(),
        diff_preference: context.app.settings.diff_viewer().2,
        compact: context.app.settings.compact(),
    };
    let mut rows: Vec<Row> = Vec::new();
    let mut texts = 0;
    for (position, part) in message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if let Some(summaries) = history.and_then(|rows| rows.at(position)) {
            complete(&mut rows);
            rows.extend(summaries.iter().map(|summary| Row::History(part, summary)));
            continue;
        }
        match field(part, "type").unwrap_or_default() {
            "text" => {
                let index = texts;
                texts += 1;
                let text = crate::answer::prose(message, field(part, "text").unwrap_or_default());
                if text.trim().is_empty() {
                    if let Some(entry) = context.markdown_cache.parts.get_mut(index) {
                        *entry = None;
                    }
                    continue;
                }
                complete(&mut rows);
                rows.push(Row::Text(text, index));
            }
            "reasoning" => {
                if part["hidden"] == true
                    || field(part, "text").unwrap_or_default().trim().is_empty()
                {
                    continue;
                }
                if let Some(Row::Reasoning(parts)) = rows.last_mut() {
                    parts.push(part);
                    continue;
                }
                complete(&mut rows);
                rows.push(Row::Reasoning(vec![part]));
            }
            "tool" if exploration(field(part, "name").unwrap_or_default()) => {
                if let Some(Row::Explore(parts, _)) = rows.last_mut() {
                    parts.push(part);
                    continue;
                }
                complete(&mut rows);
                rows.push(Row::Explore(vec![part], false));
            }
            "tool" => {
                complete(&mut rows);
                rows.push(Row::Tool(part));
            }
            _ => {}
        }
    }
    context.markdown_cache.parts.truncate(texts);
    let footer_row = field(message, "finish")
        .is_some_and(|finish| !matches!(finish, "tool-calls" | "unknown"))
        || !message["error"].is_null()
        || !message["retry"].is_null()
        || message["reroutes"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        || context.closing;
    if footer_row {
        complete(&mut rows);
    }
    let base = context.app.location.directory.as_str();
    let mut headed = false;
    for (row_index, row) in rows.into_iter().enumerate() {
        let before = frame.lines.len();
        let node = match &row {
            Row::Text(..) | Row::Reasoning(_) => None,
            Row::Explore(..) => Some(Node::Tool),
            Row::History(part, _) => Some(tool_node(part)),
            Row::Tool(part) => Some(tool_node(part)),
        };
        match row {
            Row::History(part, summary) => {
                frame.blank();
                let (label, status, ink) = summary.text();
                let marker = if ink == ERROR { "!!" } else { "›" };
                let start = frame.lines.len();
                frame.activity(
                    (marker, ink),
                    &glyphs(
                        &label,
                        if ink == ERROR { ERROR } else { chrome::BODY },
                        false,
                    ),
                    &glyphs(&status, ink, false),
                );
                if let Some(id) = field(part, "id") {
                    let nested = summary.nested.map(|n| n.to_string()).unwrap_or_default();
                    let hit = frame.hit(id, &format!("history:{nested}"));
                    frame.lines[start].hit = Some(hit);
                    frame.highlight(start, id);
                }
            }
            Row::Text(text, index) => {
                frame.blank();
                if !headed {
                    headed = true;
                    answer_heading(&mut frame, context.app, context.root, message);
                    if width >= 80 {
                        frame.blank();
                    }
                }
                let start = frame.lines.len();
                let room = frame.width.saturating_sub(2).max(1);
                for row in context.markdown_cache.rows(
                    index,
                    &text,
                    crate::answer::live(message),
                    room,
                    crate::history::theme(context.app),
                ) {
                    let first = frame.lines.len();
                    frame.linked_row(0, row);
                    for line in &mut frame.lines[first..] {
                        for (style, _) in &mut line.spans {
                            if style.foreground_color == Some(TEXT)
                                && !style.attributes.has(crate::style::Attribute::Bold)
                            {
                                style.foreground_color = Some(chrome::BODY);
                            }
                        }
                    }
                    if let Some(block) = &row.block {
                        if row.explore {
                            for line in wrap(&answer_row(&crate::answer::hint(context.app)), room) {
                                frame.linked_row(
                                    0,
                                    &MarkdownRow {
                                        decoration: true,
                                        ..MarkdownRow::plain(line)
                                    },
                                );
                            }
                        }
                        for line in &mut frame.lines[first..] {
                            line.hit = Some(Hit::Toggle {
                                message: frame.message.to_owned(),
                                part: format!("text:{index}"),
                                target: format!("block:{block}"),
                            });
                        }
                    }
                    if let Some(table) = row.table
                        && let Some(line) = frame.lines.last_mut()
                    {
                        line.hit = Some(Hit::Toggle {
                            message: frame.message.to_owned(),
                            part: format!("text:{index}"),
                            target: format!("table:{table}"),
                        });
                    }
                }
                if frame.find.is_some() {
                    frame.highlight(start, &format!("text:{index}"));
                }
            }
            Row::Reasoning(parts) => {
                frame.blank();
                if context.app.settings.thinking_hidden() {
                    thought(
                        &mut frame,
                        &parts,
                        message,
                        &format!("reasoning:{row_index}"),
                    );
                    continue;
                }
                for part in parts {
                    reasoning(&mut frame, part, message);
                }
            }
            Row::Explore(parts, completed) => {
                let visible = parts
                    .into_iter()
                    .filter(|part| tool_visible(part, context.root))
                    .collect::<Vec<_>>();
                if visible.is_empty() {
                    continue;
                }
                frame.blank();
                let ungrouped = (!context.app.settings.grouping()).then_some(base);
                explored(&mut frame, &visible, completed, ungrouped);
            }
            Row::Tool(part) => {
                if !tool_visible(part, context.root) && !twig(part, frame.width, context.root) {
                    continue;
                }
                if completed_todo(part)
                    && context.latest_todo.is_some_and(|latest| {
                        Some(latest.0) != field(message, "id")
                            || Some(latest.1) != field(part, "id")
                    })
                {
                    continue;
                }
                frame.blank();
                let start = frame.lines.len();
                let video = crate::video::tool(part);
                if video {
                    video_activity(&mut frame, part, context.videos);
                }
                let image = crate::attachment::image_tool(part);
                if image {
                    let owner =
                        context.app.id.as_deref().filter(|&session| {
                            message.get("sessionID").is_none_or(|id| id == session)
                        });
                    image_activity(&mut frame, part, owner.unwrap_or_default());
                }
                if image || video {
                    if let Some(id) = field(part, "id") {
                        frame.highlight(start, id);
                    }
                } else {
                    tool(&mut frame, part, base);
                    tool_details(&mut frame, part, start);
                    tool_images(&mut frame, part);
                }
            }
        }
        if let Some(node) = node {
            terminal::mark(&mut frame.lines, before, node);
        }
    }
    let preview = crate::answer::shortened(message);
    if preview
        && message["content"].as_array().is_some_and(Vec::is_empty)
        && message["error"].is_null()
        && message["retry"].is_null()
        && field(message, "finish") != Some("error")
    {
        return frame.lines;
    }
    if preview {
        let start = frame.lines.len();
        frame.text(0, "Preview · Export for the full message", SUBDUED);
        for line in &mut frame.lines[start..] {
            line.selectable = terminal::SelectionArea::None;
        }
    }
    if frame.lines.is_empty()
        && field(message, "finish") == Some("stop")
        && message["error"].is_null()
        && message["retry"].is_null()
        && message["content"].as_array().is_none_or(|parts| {
            parts
                .iter()
                .all(|part| field(part, "text").is_some_and(|text| text.trim().is_empty()))
        })
        && !finished_without_text(context, message)
    {
        return frame.lines;
    }
    if footer_row {
        let answered = !preview && !headed && finished_without_text(context, message);
        if answered {
            frame.blank();
            answer_heading(&mut frame, context.app, context.root, message);
            if width >= 80 {
                frame.blank();
            }
            if message["error"].is_null() {
                frame.text(0, NO_ANSWER, SUBDUED);
                if width >= 80 {
                    frame.blank();
                }
            }
        } else {
            frame.blank();
        }
        if answered {
            for part in message["content"].as_array().into_iter().flatten() {
                let written = structured_patches_completed(part);
                if field(part, "name") == Some("write") && !written.is_empty() {
                    file_changes(
                        &mut frame,
                        written,
                        base,
                        field(part, "id").unwrap_or_default(),
                    );
                    frame.blank();
                }
            }
        }
        let before = frame.lines.len();
        footer(&mut frame, context.app, message, answered);
        if !message["error"].is_null()
            && field(&message["error"], "message") != Some("Step interrupted")
        {
            terminal::mark(&mut frame.lines, before, Node::Error);
        }
    }
    frame.lines
}

fn tool_node(part: &Value) -> Node {
    let status = field(&part["state"], "status").unwrap_or("completed");
    match display(field(part, "name").unwrap_or_default()) {
        _ if status == "error" => Node::Error,
        "subagent" => Node::Subagent(
            field(&part["state"]["structured"], "sessionID")
                .map_or(0, |session| crate::ink::hue_index(session) as u8),
        ),
        "question" if !matches!(status, "completed" | "error") => Node::Gate,
        _ => Node::Tool,
    }
}

pub(crate) fn history(label: &str, width: usize) -> Line {
    let mut canvas = Canvas::new(width + 4);
    canvas.put(0, label, SUBDUED, false);
    canvas.line()
}

pub(crate) fn internal(message: &Value) -> bool {
    let metadata = &message["metadata"];
    if matches!(
        field(metadata, "contextSource"),
        Some("session-state" | "team-view")
    ) || !metadata["compactionCheckpoint"].is_null()
        || !metadata["decisionInputID"].is_null()
    {
        return true;
    }
    let text = field(message, "text").unwrap_or_default().trim_start();
    let guardrail = text
        .trim_start_matches('#')
        .trim_start()
        .strip_prefix("Guardrail decision history")
        .is_some_and(|rest| {
            rest.trim_start_matches([' ', '\t', '\r']).starts_with('\n')
                && rest.trim_start().starts_with("Family root:")
        });
    [
        "Authoritative current Session state (JSON):",
        "Internal orchestration context (JSON).",
        "<system-update>",
        "<conversation-checkpoint>",
        "Instructions from: ",
    ]
    .into_iter()
    .any(|prefix| text.starts_with(prefix))
        || guardrail
}

pub(crate) fn other(context: &Assistant, message: &Value, width: usize) -> Vec<Line> {
    let mut frame = Frame {
        width,
        lines: Vec::new(),
        now: context.now,
        still: context.still,
        message: field(message, "id").unwrap_or_default(),
        toggled: &context.app.expanded_changes,
        shells: &context.app.shells,
        find: context.active_find.map(|found| (found, context.app)),
        clipped: !context.app.settings.diff_wrap(),
        diff_preference: context.app.settings.diff_viewer().2,
        compact: context.app.settings.compact(),
    };
    let kind = field(message, "type").unwrap_or_default();
    if matches!(kind, "system" | "synthetic") && internal(message) {
        return frame.lines;
    }
    match kind {
        "system" | "synthetic" => {
            let metadata = &message["metadata"];
            let text = if kind == "system" {
                field(message, "text").unwrap_or_default()
            } else {
                field(message, "description").unwrap_or_default()
            };
            if kind == "synthetic"
                && (frame.message.starts_with("msg_goal_") || metadata["autonomy"]["goal"] == true)
            {
                frame.blank();
                let label = if metadata["autonomy"]["restart"] == true || text == "Goal · restart"
                {
                    "Goal · resumed after restart"
                } else if !text.trim().is_empty() {
                    text
                } else {
                    "Goal · continuation"
                };
                frame.activity(("↻", INFO), &glyphs(label, INFO, false), &[]);
                let body = field(message, "text").unwrap_or_default();
                if !body.trim().is_empty() && body != label {
                    frame.blank();
                    for row in markdown_rows(
                        body,
                        frame.span().saturating_sub(2),
                        crate::history::theme(context.app),
                    ) {
                        frame.linked_row(2, &row);
                    }
                }
                return frame.lines;
            }
            let source = field(metadata, "source");
            if source == Some("subagent_notification") {
                frame.blank();
                subagent_notification_row(&mut frame, context, metadata, width);
                return frame.lines;
            }
            if matches!(source, Some("project_notification" | "project_escalation")) {
                frame.blank();
                project_notification_row(&mut frame, source.unwrap_or_default(), metadata, width);
                return frame.lines;
            }
            if kind == "synthetic" && !metadata["liveControl"].is_null() {
                if let Some((status, color, summary)) = crate::interaction::fact_row(metadata) {
                    frame.blank();
                    compact_status_row(
                        &mut frame,
                        width,
                        "◆",
                        "Live control",
                        &status,
                        color,
                        summary.as_deref(),
                    );
                }
                return frame.lines;
            }
            if kind == "synthetic" && text.trim().is_empty() {
                return frame.lines;
            }
            frame.blank();
            if matches!(source, Some("subagent" | "shell")) {
                let state = field(metadata, "state");
                let actor = if source == Some("shell") {
                    "Shell".to_owned()
                } else {
                    crate::terminal_text::safe(&chrome::titlecase(
                        field(metadata, "agent").unwrap_or("Subagent"),
                    ))
                };
                let status = match state {
                    Some("completed") | None => "finished",
                    Some("error") => "failed",
                    Some(other) => other,
                };
                let glyph = if state == Some("completed") {
                    "↳"
                } else {
                    "!"
                };
                let color = match state {
                    Some("error") => ERROR,
                    Some("cancelled") => WARNING,
                    _ => INFO,
                };
                let description = if source == Some("shell") {
                    collapse_safe(text)
                } else {
                    crate::terminal_text::safe(text)
                };
                compact_status_row(
                    &mut frame,
                    width,
                    glyph,
                    &actor,
                    status,
                    color,
                    (!description.is_empty()).then_some(description.as_str()),
                );
                return frame.lines;
            }
            frame.activity(("ok", SUCCESS), &glyphs("Notice", SUBDUED, false), &[]);
            frame.blank();
            for row in markdown_rows(
                text,
                frame.span().saturating_sub(2),
                crate::history::theme(context.app),
            ) {
                frame.linked_row(2, &row);
            }
        }
        "skill" => {
            frame.blank();
            let mut detail = String::new();
            if let Some(directory) = field(message, "directory") {
                detail.push_str(&format!("Directory: {}\n", safe_detail(directory)));
            }
            for (key, label) in [
                ("skills", "Conflicting skills"),
                ("instructions", "Conflicting instructions"),
            ] {
                let values = message["conflicts"][key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(safe_detail)
                    .collect::<Vec<_>>();
                if !values.is_empty() {
                    detail.push_str(&format!("{label}: {}\n", values.join(", ")));
                }
            }
            detail.push_str(field(message, "text").unwrap_or_default());
            let name = field(message, "name")
                .filter(|name| !name.is_empty())
                .or_else(|| field(message, "skill"))
                .unwrap_or_default();
            let part = serde_json::json!({"id":field(message, "id").unwrap_or_default(), "name":"skill", "state":{"status":"completed", "input":{"name":name}, "content":[{"type":"text", "text":detail}]}});
            let start = frame.lines.len();
            tool(&mut frame, &part, "");
            tool_details(&mut frame, &part, start);
        }
        "agent-switched" => {
            frame.blank();
            frame.text(
                2,
                &format!(
                    "Switched agent to {}",
                    field(message, "agent").unwrap_or_default()
                ),
                SUBDUED,
            );
        }
        "model-switched" => {
            frame.blank();
            let model = &message["model"];
            let previous = &message["previous"];
            let variant = field(model, "variant");
            let same = !previous.is_null()
                && previous["providerID"] == model["providerID"]
                && previous["id"] == model["id"];
            let text = if same && previous["profile"] != model["profile"] {
                let change = if previous["variant"] == model["variant"] {
                    String::new()
                } else {
                    variant.map_or(" (variant cleared)".into(), |variant| {
                        format!(" (variant {variant})")
                    })
                };
                format!(
                    "Switched profile to {}{change}",
                    field(model, "profile").unwrap_or("provider default")
                )
            } else if same {
                variant.map_or("Cleared variant selection".into(), |variant| {
                    format!("Switched variant to {variant}")
                })
            } else {
                format!(
                    "Switched model to {}{}",
                    model_name(context.app, model),
                    variant.map_or(String::new(), |variant| format!(" ({variant})"))
                )
            };
            frame.text(2, &text, SUBDUED);
        }
        "shell" => {
            frame.blank();
            let status = field(message, "status").unwrap_or("running");
            let exit = message["exit"].as_i64();
            let state = match status {
                "running" => "running",
                "exited" => "completed",
                _ => "error",
            };
            let failed = status == "exited" && exit.is_some_and(|exit| exit != 0);
            let summary = match (status, exit) {
                ("exited", Some(exit)) => Some(format!("exit {exit}")),
                ("running", _) => None,
                (other, _) => Some(other.to_owned()),
            };
            let error = if status == "killed" {
                serde_json::json!({"type": "aborted"})
            } else {
                Value::Null
            };
            let lifecycle = lifecycle(
                state,
                (
                    message["time"]["created"].as_u64(),
                    None,
                    message["time"]["completed"].as_u64(),
                ),
                &error,
                summary.as_deref(),
                failed.then_some(("failed", ERROR)),
                frame.now,
            );
            frame.activity(
                (lifecycle.marker(), lifecycle.color),
                &glyphs(
                    &worktree_summary(&format!(
                        "$ {}",
                        field(message, "command").unwrap_or_default()
                    )),
                    TEXT,
                    false,
                ),
                &lifecycle.status(),
            );
            let output = crate::shell::EscapeState::default().plain(
                field(&message["output"], "output")
                    .unwrap_or_default()
                    .trim(),
            );
            tool_output(
                &mut frame,
                &output,
                matches!(status, "timeout" | "memory-limit") || failed,
                field(message, "id").unwrap_or_default(),
            );
            frame.highlight(0, "message");
        }
        _ => {}
    }
    frame.lines
}

fn collapse_safe(text: &str) -> String {
    crate::terminal_text::safe(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn compact_status_row(
    frame: &mut Frame,
    width: usize,
    glyph: &str,
    actor: &str,
    status: &str,
    color: Color,
    detail: Option<&str>,
) {
    let heading = format!("{glyph} {actor} {}", collapse_safe(status));
    let mut row = glyphs(&heading, color, false);
    if let Some(detail) = detail.filter(|detail| !detail.is_empty()) {
        let suffix = terminal::trim_cells(
            &format!(" · {detail}"),
            width.saturating_sub(3 + terminal::cell_width(&heading)),
        );
        row.extend(glyphs(&suffix, SUBDUED, false));
    }
    frame.row(2, &row);
}

fn subagent_notification_row(
    frame: &mut Frame,
    context: &Assistant,
    metadata: &Value,
    width: usize,
) {
    let child_id = field(metadata, "childID")
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let agent = field(metadata, "agent")
        .map(str::trim)
        .filter(|agent| !agent.is_empty())
        .or_else(|| {
            let child_id = child_id?;
            context
                .app
                .composer
                .page
                .as_ref()?
                .tasks
                .iter()
                .find_map(|task| {
                    (field(task, "sessionID") == Some(child_id))
                        .then(|| {
                            field(task, "agent")
                                .map(str::trim)
                                .filter(|agent| !agent.is_empty())
                        })
                        .flatten()
                })
        });
    let actor = match agent {
        Some(agent) => crate::terminal_text::safe(&chrome::titlecase(agent)),
        None => child_id
            .map(|id| crate::terminal_text::safe(&safe_detail(id)))
            .unwrap_or_else(|| "Subagent".to_owned()),
    };
    let (glyph, status, color) = match field(metadata, "type")
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
    {
        Some("completed") => ("↳", "completed", INFO),
        Some("handback") => ("↳", "reported back", INFO),
        Some("progress") => ("↳", "reported progress", INFO),
        Some("resumed") => ("↳", "resumed", INFO),
        Some("question") => ("?", "asked a question", WARNING),
        Some("failed") => ("!", "failed", ERROR),
        Some("cancelled") => ("!", "cancelled", WARNING),
        Some("lost") => ("!", "lost", ERROR),
        Some(other) => ("↳", other, INFO),
        None => ("↳", "updated", INFO),
    };
    let excerpt = field(metadata, "excerpt")
        .map(collapse_safe)
        .filter(|excerpt| !excerpt.is_empty());
    compact_status_row(
        frame,
        width,
        glyph,
        &actor,
        status,
        color,
        excerpt.as_deref(),
    );
}

fn project_notification_row(frame: &mut Frame, source: &str, metadata: &Value, width: usize) {
    let actor = field(metadata, "title")
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .or_else(|| {
            field(metadata, "memberSessionID")
                .map(str::trim)
                .filter(|id| !id.is_empty())
        })
        .map(crate::terminal_text::safe)
        .unwrap_or_else(|| "Member".to_owned());
    let (glyph, status, color) = if source == "project_escalation" {
        ("!", "escalated", WARNING)
    } else {
        match field(metadata, "event")
            .map(str::trim)
            .filter(|event| !event.is_empty())
        {
            Some("completed") => ("↳", "completed", INFO),
            Some("failed") => ("!", "failed", ERROR),
            Some("cancelled") => ("!", "cancelled", WARNING),
            Some(event @ ("waiting" | "question" | "permission" | "guardrail" | "form")) => {
                ("?", event, WARNING)
            }
            Some("escalated") => ("!", "escalated", WARNING),
            Some(other) => ("↳", other, INFO),
            None => ("↳", "updated", INFO),
        }
    };
    let excerpt = field(metadata, "excerpt")
        .map(collapse_safe)
        .filter(|excerpt| !excerpt.is_empty())
        .or_else(|| {
            (source == "project_escalation")
                .then(|| {
                    field(metadata, "reason")
                        .map(collapse_safe)
                        .filter(|reason| !reason.is_empty())
                })
                .flatten()
        });
    compact_status_row(
        frame,
        width,
        glyph,
        &actor,
        status,
        color,
        excerpt.as_deref(),
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_wrapped_answer_title_keeps_its_hint_and_disclosures_intact() {
        let lens = include_str!("../../schema/tests/fixtures/ui-v2/lens.md").replace(
            "50 mm ƒ/1.8 lens and aperture",
            "50 mm ƒ/1.8 lens and aperture with adjustable focus and a detailed optical cross-section",
        );
        let mut app = app(json!([{
            "id":"msg_lens", "type":"assistant", "finish":"stop",
            "content":[{"type":"text", "text":lens}]
        }]));
        app.sheets.view = crate::sheet::View::Focus;
        for width in [80, 120, 210] {
            let frame = view::session_frame(&app, (width, 160), "local", None, 0);
            let rows = &frame.lines;
            let at = |text: &str| {
                rows.iter()
                    .position(|line| line.text.contains(text))
                    .unwrap_or_else(|| panic!("missing {text} at {width}"))
            };
            let title = at("◇ 50 mm");
            let hint = at("explore · values");
            let source = at("Generated by the assistant · illustrative");
            let disclaimer = at("Illustration, not a photograph.");
            assert_eq!(hint, at("cross-section") + 1);
            assert!(source >= title && source < at("Preset Everyday"));
            assert!(disclaimer >= at("62%"));
            for line in [&rows[title], &rows[hint], &rows[source], &rows[disclaimer]] {
                assert!(
                    matches!(&line.hit, Some(super::Hit::Toggle { message, part, target }) if message == "msg_lens" && part == "text:0" && target == "block:lens")
                );
            }
            assert!(!rows.iter().any(|line| line.text.contains("ycoding-ui")));
        }
    }

    #[test]
    fn find_follows_a_styled_wide_phrase_across_a_wrap_and_between_parts() {
        let mut app = app(json!([{
            "id":"msg_find", "type":"assistant", "agent":"build", "finish":"stop",
            "content":[
                {"type":"text", "text":""},
                {"type":"text", "text":format!("{} **Mix界 edge** here\n\nmiX界 edge again", "x".repeat(64))},
                {"type":"text", "text":"İ next MIX界 edge"}
            ]
        }]));
        app.sheets.view = crate::sheet::View::Focus;
        app.draft.insert("unsent");
        crate::find::open(&mut app);
        let size = (80, 40);
        let selected = |app: &App| {
            let frame = view::session_frame(app, size, "local", None, 0);
            let mut marked = Vec::new();
            for line in &frame.lines {
                if ![
                    "YCoding   build",
                    "Mix界",
                    "edge here",
                    "edge again",
                    "İ next",
                ]
                .iter()
                .any(|text| line.text.contains(text))
                {
                    continue;
                }
                let mut run = String::new();
                super::terminal::visit_cells(line, frame.width, |_, ink, glyph| {
                    if ink.background_color == Some(crate::chrome::ACTIVE) {
                        assert_eq!(ink.foreground_color, Some(crate::chrome::ON_ACCENT));
                        run.push_str(glyph);
                    }
                });
                if !run.is_empty() {
                    marked.push(run);
                }
            }
            marked
        };
        app.press(Key::Paste("mix界 edge".into()), size);
        assert_eq!(selected(&app), ["Mix界", "edge"]);
        app.press(Key::Down, size);
        assert_eq!(selected(&app), ["miX界 edge"]);
        app.press(Key::Down, size);
        assert_eq!(selected(&app), ["MIX界 edge"]);
        app.press(Key::Up, size);
        assert_eq!(selected(&app), ["miX界 edge"]);
        app.press(Key::Char('!'), size);
        assert!(selected(&app).is_empty());
        assert_eq!(app.draft.text(), "unsent");
    }

    #[test]
    fn user_skill_styling_requires_metadata_and_preserves_literal_copy() {
        let text = "$review $reviewer $20 $HOME";
        let receipt = super::Receipt {
            label: "✓".into(),
            color: super::INFO,
            retry: false,
        };
        let skills = [json!({"id":"review","name":"Review"})];
        let rows = super::user(text, &[], &skills, &receipt, 100, "ycoding", 0, true);
        let (row, line) = rows
            .iter()
            .enumerate()
            .find(|(_, line)| !line.skill_dollars.is_empty())
            .unwrap();
        let cells = super::terminal::cells(line, 100);
        let rendered = cells.iter().map(|cell| cell.1.as_str()).collect::<String>();
        assert!(
            rendered.contains("★review $reviewer $20 $HOME"),
            "{rendered}"
        );
        let col = line.skill_dollars[0];
        assert!(
            cells[col..col + 7]
                .iter()
                .all(|cell| cell.0.foreground_color == Some(super::INFO))
        );
        let frame = super::terminal::Frame {
            width: 100,
            lines: rows,
            cursor: None,
        };
        let mut selected = crate::text_selection::Selection::new(frame, row, col, false);
        selected.update(row, col + 6);
        assert_eq!(selected.text(), "$review");
        let plain = super::user(text, &[], &[], &receipt, 100, "ycoding", 0, true);
        assert!(plain.iter().all(|line| line.skill_dollars.is_empty()));
    }

    #[test]
    fn wrapped_skill_background_stays_on_token() {
        let background =
            crate::theme::semantic_style(super::style(super::INFO, super::BACKGROUND, false))
                .background_color;
        let surface =
            crate::theme::semantic_style(super::style(super::INFO, super::SURFACE, false))
                .background_color;
        for label in ["✓", "✓✓"] {
            let receipt = super::Receipt {
                label: label.into(),
                color: super::INFO,
                retry: false,
            };
            let rows = super::user(
                "Long wrapped message before the skill $daedalus and more text",
                &[],
                &[json!({"id":"daedalus", "name":"daedalus"})],
                &receipt,
                70,
                "ycoding",
                0,
                true,
            );
            let line = rows
                .iter()
                .find(|line| !line.skill_dollars.is_empty())
                .unwrap();
            let cells = super::terminal::cells(line, super::terminal::cell_width(&line.text));
            let col = line.skill_dollars[0];
            assert!(
                cells[col..col + 9]
                    .iter()
                    .all(|cell| cell.0.background_color == background
                        && cell.0.foreground_color == Some(super::INFO))
            );
            let left = cells.iter().position(|cell| cell.1 == "│").unwrap();
            let right = cells.iter().rposition(|cell| cell.1 == "│").unwrap();
            assert!(
                cells[left..col]
                    .iter()
                    .chain(&cells[col + 9..=right])
                    .all(|cell| cell.0.background_color == surface)
            );
        }
    }

    #[test]
    fn completed_skill_uses_recorded_output_name() {
        let message = json!({"id":"assistant", "type":"assistant", "content":[{"type":"tool", "id":"call", "name":"skill", "state":{"status":"completed", "input":{}, "structured":{"name":"daedalus"}, "content":[{"type":"text", "text":"Skill body"}]}}]});
        let app = app(json!([message]));
        let mut cache = super::MarkdownCache::default();
        let mut context = super::Assistant {
            app: &app,
            active_find: None,
            markdown_cache: &mut cache,
            videos: &[],
            root: true,
            latest_todo: None,
            closing: false,
            waiting: false,
            now: 100,
            still: true,
        };
        let lines = super::assistant(&mut context, &app.transcript.messages[0], 100);
        let text = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<String>();
        assert!(text.contains("Skill \"daedalus\""), "{text}");
        assert!(text.contains("Loaded"), "{text}");
        assert!(lines.iter().any(|line| line.hit.is_some()));
        let event = json!({"id":"activation", "type":"skill", "name":"", "skill":"daedalus", "text":"Skill body"});
        let lines = super::other(&context, &event, 100);
        let text = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<String>();
        assert!(text.contains("Skill \"daedalus\""), "{text}");
    }

    #[test]
    fn model_identity_uses_provider_and_catalog_name() {
        let model = json!({"providerID":"anthropic", "id":"claude-sonnet-5-5", "profile":"work", "variant":"high"});
        let messages = json!([
            {"id":"switch", "type":"model-switched", "model":model},
            {"id":"reply", "type":"assistant", "agent":"build", "model":model, "content":[], "finish":"stop"}
        ]);
        let mut app = app(messages);
        app.providers = vec![json!({"id":"anthropic", "name":"Claude"})];
        app.models = vec![
            json!({"providerID":"anthropic", "id":"claude-sonnet-5-5", "name":"Claude Sonnet 5.5"}),
        ];
        app.transcript.info["model"] = model.clone();
        let identity = crate::view::session_identity(&app);
        assert_eq!(
            identity.model.as_deref(),
            Some("Anthropic/Claude Sonnet 5.5")
        );
        assert_eq!(identity.variant, Some("high"));
        let mut cache = super::MarkdownCache::default();
        let mut context = super::Assistant {
            app: &app,
            active_find: None,
            markdown_cache: &mut cache,
            videos: &[],
            root: true,
            latest_todo: None,
            closing: true,
            waiting: false,
            now: 100,
            still: true,
        };
        let switch = super::other(&context, &app.transcript.messages[0], 100)
            .iter()
            .map(|line| line.text.as_str())
            .collect::<String>();
        assert!(
            switch.contains("Anthropic/Claude Sonnet 5.5 (high)"),
            "{switch}"
        );
        let footer = super::assistant(&mut context, &app.transcript.messages[1], 100)
            .iter()
            .map(|line| line.text.as_str())
            .collect::<String>();
        assert!(footer.contains("Anthropic/Claude Sonnet 5.5"), "{footer}");
    }

    #[test]
    fn user_markdown_and_attachment_mentions_are_rendered() {
        let text = "**bold** [Image 1] and [Image 1]";
        let files = [
            serde_json::json!({"name":"clipboard.png","mention":{"start":9,"end":18,"text":"[Image 1]"}}),
        ];
        let receipt = super::Receipt {
            label: "✓✓".into(),
            color: super::INFO,
            retry: false,
        };
        let rows = super::user(text, &files, &[], &receipt, 100, "ycoding", 0, true);
        let line = rows.iter().find(|line| line.text.contains("bold")).unwrap();
        assert!(!line.text.contains("**"));
        let highlights = line
            .spans
            .iter()
            .filter(|(style, text)| {
                style.foreground_color == Some(super::INFO) && text.contains("Image")
            })
            .count();
        assert_eq!(highlights, 1);
        let cells = super::terminal::cells(line, line.text.chars().count());
        let locations = cells
            .windows(9)
            .filter(|window| {
                window
                    .iter()
                    .map(|cell| cell.1.as_str())
                    .collect::<String>()
                    == "[Image 1]"
            })
            .collect::<Vec<_>>();
        assert_eq!(locations.len(), 2);
        assert!(
            locations[0]
                .iter()
                .all(|cell| cell.0.foreground_color == Some(super::INFO))
        );
        assert!(
            locations[1]
                .iter()
                .all(|cell| cell.0.foreground_color != Some(super::INFO))
        );
    }

    #[test]
    fn image_only_and_wrapped_unicode_mentions_keep_cell_ink() {
        for (text, start) in [
            ("[Image 1]", 0),
            ("😀 repeated wrapping text [Image 1] end", 26),
        ] {
            let files = [
                json!({"name":"clipboard.png","mention":{"start":start,"end":start+9,"text":"[Image 1]"}}),
            ];
            let receipt = super::Receipt {
                label: "✓✓".into(),
                color: super::INFO,
                retry: false,
            };
            let rows = super::user(text, &files, &[], &receipt, 50, "ycoding", 0, true);
            let highlighted = rows
                .iter()
                .flat_map(|line| super::terminal::cells(line, 80))
                .filter(|(style, _)| style.foreground_color == Some(super::INFO))
                .map(|(_, text)| text)
                .collect::<String>();
            assert!(highlighted.contains("[Image 1]"), "{highlighted:?}");
            assert!(rows.iter().any(|line| line.text.contains("clipboard.png")));
        }
    }

    #[test]
    fn user_receipts_are_not_copy_targets() {
        let receipt = super::Receipt {
            label: "✓".into(),
            color: super::INFO,
            retry: false,
        };
        for width in [1, 80] {
            let rows = super::user("hello", &[], &[], &receipt, width, "ycoding", 0, true);
            let receipt_row = rows.last().unwrap();
            assert!(receipt_row.hit.is_none());
            assert_eq!(receipt_row.selectable, super::terminal::SelectionArea::None);
        }
    }

    #[test]
    fn worktree_summary_tool_rows_keep_commands_and_details() {
        let root = format!(
            "/srv/data/ycoding/worktrees/repo_{}/feature-a",
            "a".repeat(64)
        );
        let command = format!("cd '{root}/src' && cargo check");
        let url = format!("https://example.test{root}/result");
        for status in ["streaming", "running", "completed", "error"] {
            let part = json!({"id":"call", "name":"shell", "state":{
                "status":status, "input":{"command":command},
                "error":{"message":format!("result {url}")},
                "content":[{"type":"text", "text":format!("result {url}")}]
            }});
            let mut toggled = std::collections::BTreeSet::new();
            toggled.insert(super::Hit::Toggle {
                message: "msg".into(),
                part: "call".into(),
                target: "tool-detail".into(),
            });
            let mut frame = super::Frame {
                width: 180,
                lines: vec![],
                now: 10,
                still: true,
                message: "msg",
                toggled: &toggled,
                shells: &[],
                find: None,
                clipped: false,
                diff_preference: None,
                compact: false,
            };
            super::tool(&mut frame, &part, "");
            super::tool_details(&mut frame, &part, 0);
            let text = frame
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<String>();
            assert!(
                text.contains("cd 'worktree feature-a/src' && cargo check"),
                "{text}"
            );
            assert_eq!(part["state"]["input"]["command"], command);
            if status != "streaming" {
                assert!(
                    frame
                        .lines
                        .iter()
                        .flat_map(|line| &line.links)
                        .any(|link| link.url == url)
                );
            }
        }
    }

    #[test]
    fn worktree_summary_grouped_and_file_paths_preserve_scope() {
        let root = format!(
            "/srv/data/ycoding/worktrees/repo_{}/branch-one",
            "b".repeat(64)
        );
        let path = format!("{root}/src/lib.rs");
        let plain = "/srv/other/worktrees/repo_not-managed/branch-one/src/lib.rs";
        let read = json!({"id":"read", "name":"read", "state":{"status":"completed", "input":{"path":path}}});
        let execute = json!({"id":"execute", "name":"execute", "state":{"status":"completed", "input":{}, "structured":{"toolCalls":[{"tool":"read", "status":"completed", "input":{"path":path}}]}}});
        let mut toggled = std::collections::BTreeSet::new();
        toggled.insert(super::Hit::Toggle {
            message: "msg".into(),
            part: "read".into(),
            target: "explore".into(),
        });
        let mut frame = super::Frame {
            width: 180,
            lines: vec![],
            now: 10,
            still: true,
            message: "msg",
            toggled: &toggled,
            shells: &[],
            find: None,
            clipped: false,
            diff_preference: None,
            compact: false,
        };
        super::explored(&mut frame, &[&read], false, None);
        super::tool(&mut frame, &execute, "");
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<String>();
        assert!(
            text.matches("worktree branch-one/src/lib.rs").count() >= 2,
            "{text}"
        );
        assert_eq!(super::worktree_summary(plain), plain);
        assert_eq!(super::format_path(&path, &root), "src/lib.rs");
        let invalid = format!(
            "/srv/data/ycoding/worktrees/repo_{}/branch_name/file",
            "b".repeat(64)
        );
        assert_eq!(super::worktree_summary(&invalid), invalid);
        let url = format!("https://example.test{path}");
        assert_eq!(super::worktree_summary(&url), url);
        let custom = format!(
            "/srv/custom data/worktrees/repo_{}/branch-one/src/lib.rs",
            "b".repeat(64)
        );
        assert_eq!(
            super::format_path(&custom, ""),
            "worktree branch-one/src/lib.rs"
        );
        assert_eq!(
            super::worktree_summary(&format!(
                "cat '/srv/my data/ycoding/worktrees/repo_{}/branch-one/src'",
                "b".repeat(64)
            )),
            "cat 'worktree branch-one/src'"
        );
    }

    #[test]
    fn activity_disclosures_keep_real_content_and_skill_status() {
        let message = json!({"id":"msg", "time":{"completed":10}});
        let reasoning = json!({"text":"**Inspecting view merge**\n\nThe real reasoning.","time":{"created":1,"completed":5}});
        let parts = vec![&reasoning];
        let mut toggled = std::collections::BTreeSet::new();
        toggled.insert(super::Hit::Toggle {
            message: "msg".into(),
            part: "r".into(),
            target: "thought".into(),
        });
        let mut frame = super::Frame {
            width: 80,
            lines: vec![],
            now: 10,
            still: true,
            message: "msg",
            toggled: &toggled,
            shells: &[],
            find: None,
            clipped: false,
            diff_preference: None,
            compact: false,
        };
        super::thought(&mut frame, &parts, &message, "r");
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("The real reasoning"))
        );
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.hit.is_some() && line.text.contains("Thought"))
        );
        for (status, expected) in [
            ("completed", "Loaded"),
            ("running", "running"),
            ("error", "failed"),
        ] {
            let part = json!({"id":"call", "name":"skill", "state":{"status":status,"input":{"id":"rust-developer"},"error":{"message":"denied"},"content":[{"type":"text","text":"Skill content"}]},"time":{"created":1,"completed":10}});
            let start = frame.lines.len();
            super::tool(&mut frame, &part, "");
            super::tool_details(&mut frame, &part, start);
            let text = frame.lines[start..]
                .iter()
                .map(|line| line.text.as_str())
                .collect::<String>();
            assert!(text.contains("Skill \"rust-developer\""), "{text}");
            assert!(text.contains(expected), "{text}");
            assert!(frame.lines[start..].iter().any(|line| line.hit.is_some()));
        }
        let first = json!({"id":"read-1","name":"read","state":{"status":"completed","input":{"path":"one.rs"},"content":[{"type":"text","text":"First result"}]}});
        let second = json!({"id":"grep-2","name":"grep","state":{"status":"completed","input":{"pattern":"needle"},"content":[{"type":"text","text":"Second result"}]}});
        let mut expanded = std::collections::BTreeSet::new();
        expanded.insert(super::Hit::Toggle {
            message: "msg".into(),
            part: "read-1".into(),
            target: "explore".into(),
        });
        let mut group = super::Frame {
            width: 80,
            lines: vec![],
            now: 10,
            still: true,
            message: "msg",
            toggled: &expanded,
            shells: &[],
            find: None,
            clipped: false,
            diff_preference: None,
            compact: false,
        };
        super::explored(&mut group, &[&first, &second], true, None);
        assert!(
            group
                .lines
                .iter()
                .any(|line| line.text.contains("Explored") && line.hit.is_some())
        );
        assert!(group.lines.iter().any(|line| line.text.contains("one.rs")));
        assert!(group.lines.iter().any(|line| line.text.contains("needle")));
    }

    #[test]
    fn transcript_todo_and_skill_rendering() {
        let todos = json!([{ "content":"Child work", "status":"in_progress", "priority":"high" }, { "content":"Finished work", "status":"completed", "priority":"medium" }]);
        let messages = json!([
            {"id":"old", "type":"assistant", "content":[{"id":"old-todo", "type":"tool", "name":"todowrite", "state":{"status":"completed", "input":{"todos":[{"content":"Stale work", "status":"pending"}]}, "structured":{"todos":[{"content":"Stale work", "status":"pending"}]}}}]},
            {"id":"new", "type":"assistant", "content":[{"id":"new-todo", "type":"tool", "name":"todowrite", "state":{"status":"completed", "input":{"todos":todos}, "structured":{"todos":todos}}}]},
            {"id":"skill-message", "type":"skill", "skill":"example", "name":"example", "text":"Real skill body", "time":{"created":10}}
        ]);
        let mut app = app(messages);
        app.todos = vec![json!({"content":"Parent work", "status":"pending"})];
        let mut cache = super::MarkdownCache::default();
        for root in [true, false] {
            let mut context = super::Assistant {
                app: &app,
                active_find: None,
                markdown_cache: &mut cache,
                videos: &[],
                root,
                latest_todo: super::latest_todo(&app.transcript.messages),
                closing: false,
                waiting: false,
                now: 100,
                still: true,
            };
            let old = super::assistant(&mut context, &app.transcript.messages[0], 100);
            let current = super::assistant(&mut context, &app.transcript.messages[1], 100);
            let text = current
                .iter()
                .map(|line| line.text.as_str())
                .collect::<String>();
            assert!(
                text.contains("Child work") && text.contains("Finished work"),
                "{text}"
            );
            assert!(!text.contains("Parent work"), "{text}");
            assert!(!old.iter().any(|line| line.text.contains("Stale work")));
            let skill = super::other(&context, &app.transcript.messages[2], 100);
            let text = skill
                .iter()
                .map(|line| line.text.as_str())
                .collect::<String>();
            assert!(
                text.contains("Skill \"example\"")
                    && text.contains("done")
                    && text.contains("Loaded"),
                "{text}"
            );
            assert!(skill.iter().any(|line| line.hit.is_some()));
            assert!(!text.contains("ms"));
        }
        app.expanded_changes.insert(super::Hit::Toggle {
            message: "skill-message".into(),
            part: "skill-message".into(),
            target: "tool-detail".into(),
        });
        let context = super::Assistant {
            app: &app,
            active_find: None,
            markdown_cache: &mut cache,
            videos: &[],
            root: false,
            latest_todo: super::latest_todo(&app.transcript.messages),
            closing: false,
            waiting: false,
            now: 100,
            still: true,
        };
        let expanded = super::other(&context, &app.transcript.messages[2], 100);
        assert!(
            expanded
                .iter()
                .any(|line| line.text.contains("Real skill body"))
        );
    }

    #[test]
    fn markdown_cache_reuses_unchanged_parts_and_invalidates_inputs() {
        let mut cache = super::MarkdownCache::default();
        let settled = cache.rows(0, "**settled**", false, 80, "ycoding").to_vec();
        let partial = cache.rows(1, "stream", false, 80, "ycoding").to_vec();
        assert_eq!(cache.rebuilds(), 2);
        assert_eq!(cache.rows(0, "**settled**", false, 80, "ycoding"), settled);
        assert_eq!(cache.rows(1, "stream", false, 80, "ycoding"), partial);
        assert_eq!(cache.rebuilds(), 2);
        assert_eq!(
            cache.rows(1, "streaming", false, 80, "ycoding"),
            super::markdown_rows("streaming", 80, "ycoding")
        );
        assert_eq!(cache.rebuilds(), 3);
        assert_eq!(
            cache.rows(0, "**settled**", false, 40, "ycoding"),
            super::markdown_rows("**settled**", 40, "ycoding")
        );
        assert_eq!(cache.rebuilds(), 4);
        assert_eq!(
            cache.rows(0, "**settled**", false, 40, "github"),
            super::markdown_rows("**settled**", 40, "github")
        );
        assert_eq!(cache.rebuilds(), 5);
    }

    #[test]
    fn assistant_table_streaming_and_snapshot_render() {
        let source = "# Heading\n\n- item\n\n| Host | Status |\n| :--- | ---: |\n| alpha | ready |\n\n```text\n| literal |\n```";
        let messages = json!([{"id":"msg_assistant_1","type":"assistant","agent":"build","model":model(),"content":[{"type":"text","text":source}],"time":{"created":1000}}]);
        let mut streaming = app(messages.clone());
        streaming.transcript.running = true;
        let settled = snapshot(messages);
        for app in [&streaming, &settled] {
            let frame = view::session_frame(app, (100, 40), "local", None, 0);
            let text = screen_text(&frame, 100, 40);
            assert!(
                text.contains("Heading")
                    && text.contains("item")
                    && text.contains('┼')
                    && text.contains("alpha")
                    && text.contains("ready")
                    && text.contains("| literal |"),
                "{text}"
            );
            assert!(!text.contains("| :--- | ---: |"), "{text}");
        }
    }

    #[test]
    fn assistant_list_table_followed_by_paragraph() {
        let source = "- Servers\n\n  | Host | State |\n  | --- | --- |\n  | alpha | ready |\n\n  After **table** paragraph.";
        let text = super::markdown(source, 60, "ycoding")
            .iter()
            .map(|row| row.iter().map(|g| g.0.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("alpha") && text.contains("After table paragraph."),
            "{text}"
        );
    }

    #[test]
    fn assistant_list_table_first_block() {
        let source = "- | Host | State |\n  | --- | --- |\n  | alpha | ready |";
        let text = super::markdown(source, 60, "ycoding")
            .iter()
            .map(|row| row.iter().map(|g| g.0.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains('┼') && text.contains("alpha") && !text.contains("| Host | State |"),
            "{text}"
        );
    }

    #[test]
    fn assistant_table_in_list_boundary() {
        let source = "- Servers\n  | Host | State |\n  | --- | --- |\n  | alpha | ready |";
        let rows = super::markdown(source, 60, "ycoding");
        let text = rows
            .iter()
            .map(|row| row.iter().map(|g| g.0.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Servers")
                && text.contains('┼')
                && text.contains("alpha")
                && text.contains("ready"),
            "{text}"
        );
        assert!(!text.contains("| --- |"), "{text}");
    }

    #[test]
    fn assistant_table_grid_boundary() {
        let source = "| Host | State |\n| :--- | ---: |\n| α | **ready** |";
        let app =
            app(json!([{"id":"a","type":"assistant","content":[{"type":"text","text":source}]}]));
        let mut cache = super::MarkdownCache::default();
        let mut context = super::Assistant {
            app: &app,
            active_find: None,
            markdown_cache: &mut cache,
            videos: &[],
            root: true,
            latest_todo: None,
            closing: false,
            waiting: false,
            now: 100,
            still: true,
        };
        let lines = super::assistant(&mut context, &app.transcript.messages[0], 80);
        let text = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains('┌') && text.contains('┼') && text.contains('└'),
            "{text}"
        );
        assert!(text.contains('α') && text.contains("ready"), "{text}");
        assert!(!text.contains(":---"), "{text}");
    }

    #[test]
    fn assistant_markdown_table_separates_and_wraps_rows() {
        let source = "| Scope | Agent and route | Check and stopping point |\n| --- | --- | --- |\n| App | `build` | Confirm the result and stop after checking the complete output. |\n| Data | `review` | Report the findings. |";
        let app =
            app(json!([{"id":"a","type":"assistant","content":[{"type":"text","text":source}]}]));
        let mut cache = super::MarkdownCache::default();
        let mut context = super::Assistant {
            app: &app,
            active_find: None,
            markdown_cache: &mut cache,
            videos: &[],
            root: true,
            latest_todo: None,
            closing: false,
            waiting: false,
            now: 100,
            still: true,
        };
        let lines = super::assistant(&mut context, &app.transcript.messages[0], 80);
        let text = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Scope")
                && text.contains("Agent and route")
                && text.contains("Check and stopping point"),
            "{text}"
        );
        assert!(
            text.contains('┌') && text.contains('┼') && text.contains('└'),
            "{text}"
        );
        assert!(
            text.contains("Confirm the result") && text.contains("complete output."),
            "{text}"
        );
        assert!(text.contains("Report the findings."), "{text}");
        let separators = lines.iter().filter(|line| line.text.contains('┼')).count();
        assert_eq!(separators, 2, "body row grid missing: {text}");
        assert!(
            lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|(style, text)| text.contains("build")
                    && style.foreground_color
                        == crate::theme::semantic_style(super::style(
                            super::CODE,
                            super::BACKGROUND,
                            false
                        ))
                        .foreground_color)
        );
        let narrow = super::markdown(source, 20, "ycoding");
        assert!(narrow.iter().all(|line| super::glyph_width(line) <= 20));
    }

    #[test]
    fn assistant_markdown_renders_nested_quotes_and_task_lists() {
        let source = "> outer\n>\n> > inner\n> >\n> > ```rust\n> > let value = 1;\n> > ```\n\n- [x] finished\n- [ ] pending";
        let app =
            app(json!([{"id":"a","type":"assistant","content":[{"type":"text","text":source}]}]));
        let mut cache = super::MarkdownCache::default();
        let mut context = super::Assistant {
            app: &app,
            active_find: None,
            markdown_cache: &mut cache,
            videos: &[],
            root: true,
            latest_todo: None,
            closing: false,
            waiting: false,
            now: 100,
            still: true,
        };
        let lines = super::assistant(&mut context, &app.transcript.messages[0], 80);
        let text = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("│ │ inner"), "{text}");
        assert!(text.contains("let value = 1;"), "{text}");
        assert!(!text.contains("```"), "{text}");
        assert!(
            text.contains("finished") && text.contains("pending"),
            "{text}"
        );
    }

    #[test]
    fn assistant_markdown_keeps_pipe_tables_inside_quotes() {
        let rows = super::markdown(
            "> Before.\n>\n> > | One | Two |\n> > |:-----|----:|\n> > | **yes** | no |\n>\n> After.",
            60,
            "ycoding",
        );
        let lines = rows
            .iter()
            .map(|row| row.iter().map(|glyph| glyph.0.as_str()).collect::<String>())
            .filter(|row| !row.trim_matches([' ', '│']).is_empty())
            .collect::<Vec<_>>();
        let text = lines.join("\n");
        assert!(
            text.contains("│ Before.") && text.contains("│ After."),
            "{text}"
        );
        assert!(text.contains("│ │ ┌") && text.contains('┼'), "{text}");
        assert!(
            text.contains("yes") && text.contains("no") && !text.contains(":-----"),
            "{text}"
        );
        let direct = super::markdown("> | A | B |\n> | --- | ---: |\n> | x | y |", 60, "ycoding");
        let text = direct
            .iter()
            .map(|row| row.iter().map(|glyph| glyph.0.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("│ ┌") && text.contains("│ │ x") && text.contains('┼'),
            "{text}"
        );
    }

    #[test]
    fn markdown_tables_render_in_assistant_messages() {
        let source = "Before prose.\n\n| Acceptance target | Result |\n| :--- | ---: |\n| **Done** | [pass](https://example.com) |\n| a\\|b | `x\\|y` |\n\nAfter prose.\n\n```text\n| literal | pipe |\n|---|---|\n```";
        let app =
            app(json!([{"id":"a","type":"assistant","content":[{"type":"text","text":source}]}]));
        let mut cache = super::MarkdownCache::default();
        let mut context = super::Assistant {
            app: &app,
            active_find: None,
            markdown_cache: &mut cache,
            videos: &[],
            root: true,
            latest_todo: None,
            closing: false,
            waiting: false,
            now: 100,
            still: true,
        };
        let rows = super::assistant(&mut context, &app.transcript.messages[0], 80);
        let lines = rows
            .iter()
            .map(|line| line.text.trim_end())
            .collect::<Vec<_>>();
        let rendered = lines.join("\n");
        assert!(rendered.contains("Before prose."));
        assert!(rendered.contains("After prose."));
        assert!(rendered.contains("Acceptance target"));
        assert!(rendered.contains("Done"));
        assert!(rendered.contains("pass (https://example.com)"));
        assert!(rendered.contains("a|b"));
        assert!(rendered.contains("x|y"));
        assert!(rendered.contains('┼') && !rendered.contains("| :--- | ---: |"));
        assert!(rendered.contains("|---|---|"));
        let mut selection = crate::text_selection::Selection::new(
            crate::terminal::Frame {
                width: 84,
                lines: rows.clone(),
                cursor: None,
            },
            0,
            0,
            false,
        );
        selection.update(rows.len() - 1, 83);
        let copied = selection.text();
        assert!(
            copied.contains(
                "| Acceptance target | Result |\n| :--- | ---: |\n| **Done** | [pass](https://example.com) |\n| a\\|b | `x\\|y` |"
            ),
            "{copied}"
        );
        assert!(!copied.contains('┼') && !copied.contains('│'), "{copied}");
        assert!(copied.contains("| literal | pipe |\n|---|---|"), "{copied}");
        assert!(
            rows.iter()
                .flat_map(|line| &line.spans)
                .any(|(style, text)| text.contains("Done")
                    && style.attributes.has(crate::style::Attribute::Bold))
        );
        let narrow = super::markdown(
            "| First column | Second column |\n|---|---|\n| longunbrokenword | short |",
            9,
            "ycoding",
        );
        assert!(narrow.iter().all(|row| super::glyph_width(row) <= 20));
        let joined = narrow
            .iter()
            .flatten()
            .map(|glyph| glyph.0.as_str())
            .collect::<String>();
        assert!(joined.replace(' ', "").contains("longunbrokenword"));
        assert!(joined.contains("short"));
    }

    #[test]
    fn nested_markdown_and_streaming_fences_keep_content() {
        let rows = super::markdown(
            "- parent\n  - child\n\n```unknown\nunfinished",
            80,
            "ycoding",
        );
        let text = rows
            .iter()
            .map(|row| row.iter().map(|glyph| glyph.0.as_str()).collect::<String>())
            .collect::<Vec<_>>();
        assert!(text.iter().any(|row| row == "- parent"));
        assert!(text.iter().any(|row| row == "  - child"));
        assert!(text.iter().any(|row| row == "unfinished"));
    }

    #[test]
    fn captured_unified_diff_preserves_source_indentation() {
        let patch = "--- a/app.ts\n+++ b/app.ts\n@@ -1,2 +1,2 @@\n-    const a = 1\n+    const a = 2\n     return a\n";
        for (width, preference) in [(70, None), (140, Some(false))] {
            for word_wrap in [false, true] {
                let lines = super::captured_diff(patch, "app.ts", width, preference, word_wrap);
                assert_eq!(lines.len(), 3);
                assert!(lines[0].text.contains("-     const a = 1"));
                assert!(lines[1].text.contains("+     const a = 2"));
                assert!(lines[2].text.contains("       return a"));
            }
        }
    }

    #[test]
    fn captured_split_typescript_extensions_preserve_styled_cells() {
        let frame = |extension| {
            let path = format!("src/parent.{extension}");
            let patch = format!(
                "--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-export const value = 'old'\n+export const value = 'new'"
            );
            let lines = super::captured_diff(&patch, &path, 144, Some(true), false);
            crate::terminal::cells(&lines[0], 144)
        };
        let expected = frame("ts");
        for extension in ["mtsx", "ctsx", "ets"] {
            assert_eq!(frame(extension), expected, "{extension}");
        }
    }

    #[test]
    fn captured_diff_uses_two_cells_per_tab() {
        let patch = "--- a/app.ts\n+++ b/app.ts\n@@ -1 +1 @@\n-\texport const value\t= 'old'\n+\texport const value\t= 'new'\n";
        for wrap in [false, true] {
            let split = super::captured_diff(patch, "app.ts", 140, None, wrap);
            assert!(split[0].text.contains("-   export const value  = 'old'"));
            assert!(split[0].text.contains("+   export const value  = 'new'"));
            let unified = super::captured_diff(patch, "app.ts", 90, None, wrap);
            assert!(unified[0].text.contains("-   export const value  = 'old'"));
            assert!(unified[1].text.contains("+   export const value  = 'new'"));
        }
    }

    #[test]
    fn captured_split_cells_match_the_bun_typescript_receipt() {
        use crate::style::Attribute;
        let lines = super::captured_diff(
            "--- a/src/parent.ts\n+++ b/src/parent.ts\n@@ -1 +1 @@\n-export const value = 'old'\n+export const value = 'new'",
            "src/parent.ts",
            144,
            Some(true),
            false,
        );
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        let cells = crate::terminal::cells(line, 144);
        let palette = super::rgb;
        for (start, sign, sign_ink, fill, string) in [
            (
                6,
                " -",
                palette(255, 180, 161),
                palette(56, 30, 27),
                "'old'",
            ),
            (
                69,
                " +",
                palette(115, 227, 189),
                palette(23, 48, 42),
                "'new'",
            ),
        ] {
            let assert_cell = |offset: usize, text: &str, foreground, italic| {
                let at = start + offset;
                let run = &cells[at..at + crate::terminal::cell_width(text)];
                assert_eq!(
                    run.iter().map(|(_, ch)| ch.as_str()).collect::<String>(),
                    text,
                    "column {at}"
                );
                for (style, _) in run {
                    assert_eq!(style.foreground_color, Some(foreground), "{text} at {at}");
                    assert_eq!(style.background_color, Some(fill), "{text} at {at}");
                    assert_eq!(
                        style.attributes.has(Attribute::Italic),
                        italic,
                        "{text} at {at}"
                    );
                }
            };
            assert_cell(1, "1", palette(152, 153, 172), false);
            assert_cell(2, sign, sign_ink, false);
            assert_cell(5, "export", palette(205, 181, 244), false);
            assert_cell(12, "const", palette(205, 181, 244), true);
            assert_cell(18, "value", palette(246, 195, 107), false);
            assert_cell(24, "=", palette(138, 218, 208), false);
            assert_cell(26, string, palette(115, 227, 189), false);
        }
    }

    #[test]
    fn markdown_keeps_multiline_list_content_and_nested_code() {
        let rows = super::markdown(
            "- parent\n  continued\n\n  ```rust\n  let x = 1;\n  ```\n\n- next",
            80,
            "ycoding",
        );
        let text = rows
            .iter()
            .map(|row| row.iter().map(|glyph| glyph.0.as_str()).collect::<String>())
            .collect::<Vec<_>>();
        assert!(text.iter().any(|row| row.contains("continued")));
        assert!(text.iter().any(|row| row.contains("let x = 1;")));
        let parent = text.iter().position(|row| row.contains("parent")).unwrap();
        let code = text
            .iter()
            .position(|row| row.contains("let x = 1;"))
            .unwrap();
        let next = text.iter().position(|row| row.contains("next")).unwrap();
        assert!(parent < code && code < next);
    }

    #[test]
    fn multiline_emphasis_preserves_text_and_style() {
        let rows = super::markdown("**first\nsecond**", 80, "ycoding");
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert!(
                row.iter()
                    .all(|(_, color, bold)| *color == super::STRONG && *bold)
            );
        }
    }

    use crate::{
        session::App,
        terminal::Key,
        testing::{encode, shell},
        view,
    };
    use serde_json::{Value, json};
    use ycoding_client::Location;

    fn screen_text(frame: &crate::terminal::Frame, width: usize, height: usize) -> String {
        frame
            .lines
            .iter()
            .take(height)
            .map(|line| {
                crate::terminal::cells(line, width)
                    .into_iter()
                    .map(|(_, symbol)| symbol)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn cell_symbol(frame: &crate::terminal::Frame, row: usize, col: usize) -> String {
        crate::terminal::cells(&frame.lines[row], frame.width)[col]
            .1
            .clone()
    }

    fn encode_glyph_rows(rows: &[Vec<super::Glyph>]) -> String {
        let mut out = String::new();
        for row in rows {
            let text = row.iter().map(|glyph| glyph.0.as_str()).collect::<String>();
            let mut runs: Vec<(char, usize)> = Vec::new();
            for (_, color, bold) in row {
                let tag = match *color {
                    color if color == super::CODE => 'c',
                    color if color == super::LINK => 'l',
                    color if color == super::TEXT => 't',
                    _ => '?',
                };
                let tag = if *bold { tag.to_ascii_uppercase() } else { tag };
                match runs.last_mut() {
                    Some((last, count)) if *last == tag => *count += 1,
                    _ => runs.push((tag, 1)),
                }
            }
            let runs = runs
                .iter()
                .map(|(tag, count)| format!("{tag}{count}"))
                .collect::<Vec<_>>()
                .join(" ");
            out.push_str(&format!("{text}|{runs}\n"));
        }
        out
    }

    const QUOTE_CASES: &[(&str, usize)] = &[
        (
            "> outer\n>\n> > inner\n> >\n> > ```rust\n> > let value = 1;\n> > ```",
            80,
        ),
        (
            "> # Title\n> body `code` and [link](https://example.com) **bold** *em*",
            80,
        ),
        (
            "> - one\n> - two\n>   - nested\n>\n> 1. first\n> 2. second",
            80,
        ),
        ("> - [x] done\n> - [ ] todo", 80),
        ("> Before.\n>\n", 80),
        ("\n>\n> After.", 80),
        ("> [!NOTE]\n> alert body", 80),
        ("> line one\n> line two  \n> hard break", 12),
        ("> ![alt](https://x/y.png) image", 80),
        ("> <b>html</b> inline\n>\n> <div>\n> block\n> </div>", 80),
        ("> ---\n> after rule", 80),
        ("> footnote[^1]\n>\n> [^1]: note", 80),
        ("> term\n> : definition", 80),
        ("> $x$ and $$y$$", 80),
        ("> ~~strike~~ ^sup^ ~sub~", 80),
        ("> ```\n> unterminated", 80),
        (
            "> a fairly long paragraph that has to wrap at a narrow width boundary",
            20,
        ),
        ("> **bold `code` [l](u)**", 80),
        ("> 10. ten\n> 11. eleven", 80),
        ("> ## Heading *em*\n>\n> > > deep `x`", 80),
        ("> ```text\n> one\n>\n> two\n> ```\n> after", 80),
        ("> * star\n>   continued\n>\n>   second para", 80),
        (
            "> [x]: https://example.com\n> see [x] and <https://auto.example>",
            80,
        ),
        ("> ![](https://empty.example)", 80),
        ("> - # heading item\n> - ```\n>   code item\n>   ```", 80),
        (">     indented code\n>     more", 80),
        ("> > \n> > text", 80),
        ("> a\\\n> b", 80),
    ];

    const QUOTE_RECORDED: &str = r##"=== "> outer\n>\n> > inner\n> >\n> > ```rust\n> > let value = 1;\n> > ```" 80
│ outer|t7
│ |t2
│ │ inner|t9
│ │ |t4
│ │ let value = 1;|t18
=== "> # Title\n> body `code` and [link](https://example.com) **bold** *em*" 80
│ Title|t7
│ |t2
│ body code and link (https://example.com) bold em|t7 c4 t5 l4 t2 l19 t2 T4 t3
=== "> - one\n> - two\n>   - nested\n>\n> 1. first\n> 2. second" 80
│ - one|t7
│ - two|t7
│     - nested|t14
│ |t2
│ 1. first|t10
│ 2. second|t11
=== "> - [x] done\n> - [ ] todo" 80
│[x]  - done|t12
│[ ]  - todo|t12
=== "> Before.\n>\n" 80
│ Before.|t9
=== "\n>\n> After." 80
│ After.|t8
=== "> [!NOTE]\n> alert body" 80
│ ℹ️ Note|t2 T6
│ alert body|t12
=== "> line one\n> line two  \n> hard break" 12
│ line one|t10
line two|t8
│ hard break|t12
=== "> ![alt](https://x/y.png) image" 80
│ [img] alt image|t17
=== "> <b>html</b> inline\n>\n> <div>\n> block\n> </div>" 80
│ <b>html</b> inline|t20
│ |t2
│ <div>|t7
│ block|t7
│ </div>|t8
=== "> ---\n> after rule" 80
│ ---|t5
│ |t2
│ after rule|t12
=== "> footnote[^1]\n>\n> [^1]: note" 80
│ footnote[1]|t13
│ |t2
│ [1]: note|t11
=== "> term\n> : definition" 80
│ term|t2 T4
│ : definition|t14
=== "> $x$ and $$y$$" 80
│ $x$ and $$y$$|t15
=== "> ~~strike~~ ^sup^ ~sub~" 80
│ strike sup sub|t16
=== "> ```\n> unterminated" 80
│ unterminated|t14
=== "> a fairly long paragraph that has to wrap at a narrow width boundary" 20
│ a fairly long|t15
paragraph that has|t18
to wrap at a narrow|t19
width boundary|t14
=== "> **bold `code` [l](u)**" 80
│ bold code l (u)|t2 T5 c4 T1 L1 t2 l1 t1
=== "> 10. ten\n> 11. eleven" 80
│ 10. ten|t9
│ 11. eleven|t12
=== "> ## Heading *em*\n>\n> > > deep `x`" 80
│ Heading em|t12
│ |t2
│ │ │ deep x|t11 c1
=== "> ```text\n> one\n>\n> two\n> ```\n> after" 80
│ one|t5
│ |t2
│ two|t5
│ |t2
│ after|t7
=== "> * star\n>   continued\n>\n>   second para" 80
│ - star continued|t18
│ |t2
│ second para|t13
=== "> [x]: https://example.com\n> see [x] and <https://auto.example>" 80
│ see x (https://example.com) and https://auto.example (https://auto.example)|t6 l1 t2 l19 t6 l20 t2 l20 t1
=== "> ![](https://empty.example)" 80
│ [img] https://empty.example|t29
=== "> - # heading item\n> - ```\n>   code item\n>   ```" 80
│ - |t4
│ heading item|t14
│ - |t4
│ |t2
│ code item|t11
=== ">     indented code\n>     more" 80
│ indented code|t15
│ more|t6
=== "> > \n> > text" 80
│ │ text|t8
=== "> a\\\n> b" 80
│ a|t3
│ b|t3
"##;

    #[test]
    fn quote_segments_match_recorded_tui_markdown_rows() {
        let mut actual = String::new();
        for (source, width) in QUOTE_CASES {
            actual.push_str(&format!("=== {source:?} {width}\n"));
            actual.push_str(&encode_glyph_rows(&super::render_quote_segment(
                source, *width,
            )));
        }
        for (expected, actual) in QUOTE_RECORDED.lines().zip(actual.lines()) {
            assert_eq!(expected, actual);
        }
        assert_eq!(QUOTE_RECORDED, actual);
    }

    fn row_text(row: &super::MarkdownRow) -> String {
        row.glyphs.iter().map(|glyph| glyph.0.as_str()).collect()
    }

    #[test]
    fn quote_blocks_render_heading_code_link_list_and_table() {
        let source = "> # Plan\n> Use `cargo` and [docs](https://example.com).\n>\n> - first\n> - second\n>\n> > nested **bold**\n>\n> ```sh\n> cargo test\n> ```\n>\n> | Key | Value |\n> | --- | --- |\n> | a | 1 |\n>\n> Done.";
        let rows = super::markdown_rows(source, 60, "ycoding");
        let text = rows.iter().map(row_text).collect::<Vec<_>>();
        for expected in [
            "│ Plan",
            "│ Use cargo and docs (https://example.com).",
            "│ - first",
            "│ - second",
            "│ │ nested bold",
            "│ cargo test",
            "│ Done.",
        ] {
            assert!(
                text.iter().any(|row| row == expected),
                "{expected}: {text:#?}"
            );
        }
        assert!(
            text.iter()
                .all(|row| !row.contains('#') && !row.contains("```"))
        );
        let cargo = rows
            .iter()
            .find(|row| row_text(row).starts_with("│ Use"))
            .unwrap();
        assert!(
            cargo.glyphs[6..11]
                .iter()
                .all(|glyph| glyph.1 == super::CODE)
        );
        assert!(
            cargo.glyphs[16..20]
                .iter()
                .all(|glyph| glyph.1 == super::LINK)
        );
        let nested = rows
            .iter()
            .find(|row| row_text(row) == "│ │ nested bold")
            .unwrap();
        assert!(nested.glyphs[11..].iter().all(|glyph| glyph.2));
        let table = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.table == Some(0))
            .map(|(index, row)| (index, row_text(row)))
            .collect::<Vec<_>>();
        assert_eq!(table.len(), 5, "{text:#?}");
        assert!(table[0].1.starts_with("│ ┌") && table[4].1.starts_with("│ └"));
        assert!(table.windows(2).all(|pair| pair[0].0 + 1 == pair[1].0));
        assert_eq!(
            super::markdown_table_rows(source, 60, "ycoding"),
            vec![table[0].0..table[4].0 + 1]
        );
        assert!(rows.iter().all(|row| super::glyph_width(&row.glyphs) <= 60));
        let narrow = super::markdown_rows(source, 12, "ycoding");
        assert!(
            narrow
                .iter()
                .all(|row| super::glyph_width(&row.glyphs) <= 12)
        );
    }

    #[test]
    fn markdown_image_targets_follow_the_safe_target_policy() {
        use super::{ImageTarget, image_target};
        let digest = "0123456789abcdef".repeat(4);
        assert_eq!(
            image_target("https://example.com/a.png?x=1"),
            Some(ImageTarget::Url("https://example.com/a.png?x=1".into()))
        );
        assert_eq!(
            image_target("http://example.com"),
            Some(ImageTarget::Url("http://example.com/".into()))
        );
        assert_eq!(
            image_target(&format!("ycoding-attachment://sha256/{digest}")),
            Some(ImageTarget::Attachment(digest.clone()))
        );
        for (kind, payload, bytes) in [
            ("png", "iVBORw==", &[0x89, b'P', b'N', b'G'][..]),
            ("jpeg", "/9g=", &[0xff, 0xd8][..]),
            ("webp", "UklGRg==", &b"RIFF"[..]),
            ("gif", "R0lGODlh", &b"GIF89a"[..]),
        ] {
            assert_eq!(
                image_target(&format!("data:image/{kind};base64,{payload}")),
                Some(ImageTarget::Data(crate::graphics::store::Image::new(
                    std::sync::Arc::from(bytes)
                ))),
                "{kind}"
            );
        }
        for rejected in [
            String::new(),
            "https://".into(),
            "ftp://example.com/a.png".into(),
            "file:///etc/passwd".into(),
            "/etc/passwd".into(),
            "./image.png".into(),
            "image.png".into(),
            "javascript:alert(1)".into(),
            "mailto:a@example.com".into(),
            "https://example.com/\u{7}.png".into(),
            "https://example.com/\u{1b}[31m.png".into(),
            "https://example.com/\u{202e}gnp.png".into(),
            "data:image/svg+xml;base64,PHN2Zz4=".into(),
            "data:text/html;base64,PGI+".into(),
            "data:image/png,raw".into(),
            "DATA:image/png;base64,iVBORw==".into(),
            "data:image/png;base64,".into(),
            "data:image/png;base64,iVBORw".into(),
            "data:image/png;base64,iVBO Rw==".into(),
            "data:image/png;base64,iVBORw=\n=".into(),
            "data:image/png;base64,iVBO*w==".into(),
            "data:image/png;base64,iVBORx==".into(),
            "data:image/png;base64,iV==BORw".into(),
            "data:image/png;base64,iVBORw===".into(),
            format!("ycoding-attachment://sha256/{}", digest.to_uppercase()),
            format!("ycoding-attachment://sha256/{}", &digest[1..]),
            format!("ycoding-attachment://sha256/{digest}0"),
            format!("ycoding-attachment://sha1/{digest}"),
            format!("YCODING-ATTACHMENT://sha256/{digest}"),
        ] {
            assert_eq!(image_target(&rejected), None, "{rejected:?}");
        }
        let limit = super::IMAGE_DATA_LIMIT;
        let largest = "AAAA".repeat(limit / 3);
        match image_target(&format!("data:image/png;base64,{largest}")) {
            Some(ImageTarget::Data(image)) => assert_eq!(image.bytes().len(), limit / 3 * 3),
            other => panic!("largest accepted payload: {:?}", other.map(|_| ())),
        }
        let oversized = "AAAA".repeat(limit / 3 + 1);
        assert_eq!(
            image_target(&format!("data:image/png;base64,{oversized}")),
            None
        );
    }

    #[test]
    fn markdown_images_render_placeholder_rows_with_target_metadata() {
        use super::ImageTarget;
        let digest = "ab".repeat(32);
        let source = format!(
            "Look: ![Build chart](https://example.com/chart.png) now.\n\n![](ycoding-attachment://sha256/{digest})\n\n![secret\u{7}](file:///etc/passwd)\n\n**![nested](https://example.com/n.png)**"
        );
        let rows = super::markdown_rows(&source, 40, "ycoding");
        let text = rows.iter().map(row_text).collect::<Vec<_>>();
        assert_eq!(
            text,
            [
                "Look:",
                "",
                "▣ Build chart",
                "",
                "now.",
                "",
                "▣",
                "",
                "[image: secret\\u{7}]",
                "",
                "nested",
            ]
        );
        let url = ImageTarget::Url("https://example.com/chart.png".into());
        assert_eq!(rows[2].image, Some(url.clone()));
        assert_eq!(rows[2].links.len(), 1);
        assert_eq!(rows[2].links[0].cols, 0..13);
        assert_eq!(rows[2].links[0].url, "https://example.com/chart.png");
        assert!(
            rows[2].glyphs[2..]
                .iter()
                .all(|glyph| glyph.1 == super::LINK)
        );
        assert_eq!(rows[6].image, Some(ImageTarget::Attachment(digest.clone())));
        assert!(rows[6].links.is_empty());
        assert!(rows[8].image.is_none() && rows[8].links.is_empty());
        assert!(
            rows.iter()
                .all(|row| row.glyphs.iter().all(|glyph| !glyph.0.contains('\u{7}')))
        );
        assert_eq!(
            super::markdown_images(&source),
            vec![
                ("Build chart".to_owned(), url),
                (String::new(), ImageTarget::Attachment(digest)),
            ]
        );
        let narrow = super::markdown_rows(
            "![A very long diagram caption](https://example.com/a.png)",
            8,
            "ycoding",
        );
        assert_eq!(narrow.len(), 1);
        assert_eq!(row_text(&narrow[0]), "▣ A ver…");
        assert_eq!(super::glyph_width(&narrow[0].glyphs), 8);
        assert_eq!(narrow[0].links[0].cols, 0..8);
    }

    #[test]
    fn streamed_partial_image_syntax_stays_text_until_closed() {
        let full = "Before\n\n![chart](https://example.com/chart.png)\n\nAfter";
        let close = full.find(".png)").unwrap() + ".png)".len();
        let mut cache = super::MarkdownCache::default();
        for end in (1..=full.len()).filter(|end| full.is_char_boundary(*end)) {
            let partial = &full[..end];
            let rows = cache.rows(0, partial, false, 80, "ycoding").to_vec();
            let images = rows.iter().filter(|row| row.image.is_some()).count();
            assert_eq!(images, usize::from(end >= close), "{partial:?}");
            assert_eq!(
                super::markdown_images(partial).len(),
                usize::from(end >= close)
            );
            let start = full.find("![").unwrap();
            if (start + 1..close).contains(&end) {
                assert_eq!(
                    rows.last().map(row_text).as_deref(),
                    Some(&partial[start..]),
                    "{partial:?}"
                );
            }
        }
        let open = "x ![a](data:image/png;base64,iVBO";
        assert!(super::markdown_images(open).is_empty());
        assert!(
            super::markdown_rows(open, 80, "ycoding")
                .iter()
                .all(|row| row.image.is_none())
        );
    }

    #[test]
    fn table_copy_text_returns_tsv_and_normalized_markdown() {
        let source = "Intro\n\n|Name|Note|\n|:---|---:|\n| **bold** `a\\|b` | [link](https://e.com) x\\|y |\n| tab\there | <br>line |\n| short |\n\n> | A | B |\n> | :-: | - |\n> | *1* | 2 |";
        let (tsv, markdown) = super::table_copy_text(source, 0).unwrap();
        assert_eq!(
            tsv,
            "Name\tNote\nbold a|b\tlink x|y\ntab here\t<br>line\nshort\t"
        );
        assert_eq!(
            markdown,
            "| Name | Note |\n| :--- | ---: |\n| **bold** `a\\|b` | [link](https://e.com) x\\|y |\n| tab\there | <br>line |\n| short |  |"
        );
        let (tsv, markdown) = super::table_copy_text(source, 1).unwrap();
        assert_eq!(tsv, "A\tB\n1\t2");
        assert_eq!(markdown, "| A | B |\n| :---: | --- |\n| *1* | 2 |");
        assert_eq!(super::table_copy_text(source, 2), None);
        let rows = super::markdown_rows(source, 60, "ycoding");
        let ranges = super::markdown_table_rows(source, 60, "ycoding");
        assert_eq!(ranges.len(), 2);
        for (index, range) in ranges.iter().enumerate() {
            let first = row_text(&rows[range.start]);
            let last = row_text(&rows[range.end - 1]);
            assert!(first.contains('┌') && last.contains('└'), "{first} {last}");
            assert!(
                rows[range.clone()]
                    .iter()
                    .all(|row| row.table == Some(index))
            );
        }
        assert!(row_text(&rows[ranges[1].start]).starts_with("│ ┌"));
        assert!(
            rows.iter()
                .enumerate()
                .all(|(row, line)| line.table.is_some()
                    == ranges.iter().any(|range| range.contains(&row)))
        );
    }

    fn app(messages: Value) -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/palette-keyboard".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_palette_keyboard".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = json!({
            "id": "ses_palette_keyboard",
            "title": "Palette keyboard",
            "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
        });
        app.transcript.messages = messages.as_array().cloned().unwrap_or_default();
        app.transcript.zone = Some(0);
        app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.branch = Some("main".into());
        app.autonomy = json!({
            "mode": "normal", "permissions": "manual", "guardrails": "manual", "answers": "manual",
            "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual",
                "inherited": {}, "deferred": false, "guardrailsEnabled": true},
        });
        app
    }

    fn model() -> Value {
        json!({"providerID": "test", "id": "test-model"})
    }

    fn chat() -> Value {
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Summarise the cache work in the provider layer", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [{"type": "text", "text": "Cache accounting is now normalised across every provider adapter, so the usage report reads the same fields whether the response came from a streaming or a buffered call."}],
                "finish": "stop", "time": {"created": 2000, "completed": 4000}},
            {"id": "msg_user_2", "type": "user", "text": "Thanks", "time": {"created": 5000, "consumed": 5001}},
        ])
    }

    fn tools() -> Value {
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Run the provider audit", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(), "content": [],
                "error": {"type": "provider.auth", "message": "Invalid API key"}, "finish": "error", "time": {"created": 1000, "completed": 2000}},
            {"id": "msg_user_2", "type": "user", "text": "Try again", "time": {"created": 2500, "consumed": 2501}},
            {"id": "msg_assistant_2", "type": "assistant", "agent": "build", "model": model(),
                "content": [
                    {"type": "text", "text": "Starting the provider audit."},
                    {"type": "tool", "id": "call_audit", "name": "project_audit", "state": {"status": "completed", "input": {"scope": "providers"}, "content": [{"type": "text", "text": "Audit finished."}], "structured": {}}, "time": {"created": 3000, "ran": 3000, "completed": 4000}},
                    {"type": "tool", "id": "call_lint", "name": "lint", "state": {"status": "error", "input": {"path": "src"}, "content": [], "structured": {}, "error": {"type": "tool.failed", "message": "Lint crashed"}}, "time": {"created": 4000, "ran": 4000, "completed": 4500}},
                    {"type": "tool", "id": "call_stop", "name": "deploy", "state": {"status": "error", "input": {}, "content": [], "structured": {}, "error": {"type": "aborted", "message": "Tool execution interrupted"}}, "time": {"created": 4500, "ran": 4500, "completed": 5000}},
                ],
                "error": {"type": "aborted", "message": "Step interrupted"}, "finish": "error", "time": {"created": 3000, "completed": 5000}},
        ])
    }

    fn reasoning() -> Value {
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Why is the cache cold?", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [
                    {"type": "reasoning", "text": "**Checking the cache layer**\n\nThe adapters skip the warm path.", "time": {"created": 1000, "completed": 3000}},
                    {"type": "text", "text": "The warm path is skipped by every adapter."},
                ],
                "finish": "stop", "time": {"created": 1000, "completed": 4000}},
        ])
    }

    fn markdown() -> Value {
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Explain the change", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [{"type": "text", "text": "## Summary\n\nThe cache now uses **normalised** fields and the `usage` report.\n\n- First change\n- Second change with `code`\n\n1. Ordered one\n2. Ordered two\n\nDone."}],
                "finish": "stop", "time": {"created": 2000, "completed": 4000}},
        ])
    }

    fn edges() -> Value {
        let other = json!({"providerID": "test", "id": "other-model"});
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Please review the provider adapters and explain why the warm cache path is skipped on every streaming call.\nAlso list the files.", "time": {"created": 1}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": other,
                "reroutes": [{"from": model(), "model": other, "error": {"type": "provider.quota", "message": "Quota exhausted for this billing period"}}],
                "content": [
                    {"type": "reasoning", "text": "First pass over adapters.", "time": {"created": 1000, "completed": 1500}},
                    {"type": "reasoning", "text": "Second pass with *emphasis* and `code`.", "time": {"created": 1500, "completed": 2500}},
                    {"type": "tool", "id": "call_ls", "name": "bash", "state": {"status": "completed", "input": {"command": "ls -la src"}, "content": [{"type": "text", "text": "total 0"}], "structured": {}}, "time": {"created": 2500, "ran": 2500, "completed": 2700}},
                    {"type": "text", "text": "# Findings\n\nThe *warm* path is skipped; see [the adapter](https://example.com/adapter) for details.\n\n- A long list item that keeps going well past the edge of a narrow terminal so that it has to wrap onto another line\n- Short"},
                ],
                "finish": "stop", "time": {"created": 1000, "completed": 65000}},
        ])
    }

    fn blocks() -> Value {
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Show blocks", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [{"type": "text", "text": "Intro line\nsecond source line\n\n```\nplain code\n  indented\n```\n\n> quoted text\n\n---\n\n### Third\n\nEnd."}],
                "finish": "stop", "time": {"created": 2000, "completed": 4000}},
        ])
    }

    fn fenced(user: &str, sections: &[(&str, &str, &[&str])]) -> Value {
        let text = sections
            .iter()
            .map(|(title, lang, lines)| format!("{title}\n\n```{lang}\n{}\n```", lines.join("\n")))
            .collect::<Vec<_>>()
            .join("\n\n");
        json!([
            {"id": "msg_user_1", "type": "user", "text": user, "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [{"type": "text", "text": text}],
                "finish": "stop", "time": {"created": 2000, "completed": 4000}},
        ])
    }

    fn code() -> Value {
        fenced(
            "Show the loaders",
            &[
                (
                    "TypeScript:",
                    "ts",
                    &[
                        "import { join } from \"node:path\"",
                        "export async function load(dir: string): Promise<number> {",
                        "  // read the cache",
                        "  const file = Bun.file(join(dir, \"cache.json\"))",
                        "  return (await file.json()).count ?? 0",
                        "}",
                    ],
                ),
                (
                    "Rust:",
                    "rust",
                    &[
                        "use std::collections::HashMap;",
                        "fn main() {",
                        "    let mut map: HashMap<&str, u32> = HashMap::new();",
                        "    map.insert(\"warm\", 1); // count",
                        "    println!(\"{}\", map.len());",
                        "}",
                    ],
                ),
                (
                    "Python:",
                    "python",
                    &[
                        "import os",
                        "def load(path: str) -> int:",
                        "    \"\"\"Read the cache.\"\"\"",
                        "    if not os.path.exists(path):",
                        "        return None",
                        "    return len(open(path).read()) + 1",
                    ],
                ),
            ],
        )
    }

    fn data() -> Value {
        fenced(
            "Show the data",
            &[
                (
                    "JSON:",
                    "json",
                    &["{\"name\": \"cache\", \"count\": 3, \"warm\": true, \"tags\": [null, 1.5]}"],
                ),
                (
                    "Shell:",
                    "bash",
                    &[
                        "#!/usr/bin/env bash",
                        "for file in src/*.ts; do",
                        "  echo \"checking $file\" | grep -c cache",
                        "done",
                        "export MODE=warm",
                    ],
                ),
                (
                    "Patch:",
                    "diff",
                    &[
                        "--- a/src/a.ts",
                        "+++ b/src/a.ts",
                        "@@ -1,2 +1,2 @@",
                        "-const stale = 1",
                        "+const fresh = 2",
                    ],
                ),
                ("Plain:", "text", &["plain words 42"]),
            ],
        )
    }

    fn provider() -> Value {
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Run the provider audit", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(), "content": [],
                "error": {"type": "provider.rate-limit", "message": ""}, "finish": "error", "time": {"created": 1000, "completed": 2000}},
        ])
    }

    fn tool(id: &str, name: &str, input: Value, extra: Value, at: u64) -> Value {
        let mut state =
            json!({"status": "completed", "input": input, "content": [], "structured": {}});
        for (key, value) in extra.as_object().into_iter().flatten() {
            state[key] = value.clone();
        }
        json!({"type": "tool", "id": id, "name": name, "state": state,
            "time": {"created": at, "ran": at, "completed": at + 300}})
    }

    fn exploring() -> Value {
        let root = "/tmp/ycoding/palette-keyboard";
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Find the cache code", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [
                    tool("call_read", "read", json!({"path": format!("{root}/src/cache.ts")}), json!({}), 2000),
                    tool("call_glob", "glob", json!({"pattern": "**/*.ts", "path": format!("{root}/src")}), json!({"structured": {"count": 12}}), 2400),
                    tool("call_grep", "grep", json!({"pattern": "warmPath"}), json!({"structured": {"matches": 3}}), 2800),
                    {"type": "text", "text": "Found it."},
                    tool("call_grep_2", "grep", json!({"pattern": "coldStart"}), json!({"structured": {"matches": 1}}), 3200),
                    {"type": "text", "text": "One more."},
                    tool("call_fetch", "webfetch", json!({"url": "https://example.com/docs"}), json!({"content": [{"type": "text", "text": "line one\nline two"}]}), 3600),
                    tool("call_custom", "project_audit", json!({"scope": "all"}), json!({"content": [{"type": "text", "text": "Audit output first\nsecond\nthird\nfourth\nfifth"}]}), 4000),
                    tool("call_fail", "read", json!({"path": format!("{root}/missing.ts")}), json!({"status": "error", "error": {"type": "tool.failed", "message": "File not found"}}), 4400),
                ],
                "finish": "stop", "time": {"created": 2000, "completed": 5000}},
        ])
    }

    fn editing() -> Value {
        let root = "/tmp/ycoding/palette-keyboard";
        let usage = [
            "--- a/src/usage.ts",
            "+++ b/src/usage.ts",
            "@@ -1,2 +1,3 @@",
            " const usage = normalize(raw)",
            "-const stale = usage.cached",
            "+const fresh = usage.cacheRead",
            "+const total = usage.input + fresh",
        ]
        .join("\n");
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Change the files", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [
                    tool("call_write", "write", json!({"path": format!("{root}/src/new.ts"), "content": "export {}"}), json!({}), 2000),
                    tool("call_patch", "apply_patch", json!({"patchText": "*** Begin Patch\n*** Update File: src/a.ts\n*** End Patch"}), json!({"status": "error", "error": {"type": "tool.failed", "message": "Patch did not apply"}}), 2400),
                    tool("call_diff", "edit", json!({"path": format!("{root}/src/usage.ts")}), json!({"content": [{"type": "text", "text": usage}]}), 2800),
                    tool("call_edit", "edit", json!({"path": format!("{root}/src/plain.ts")}), json!({}), 3200),
                ],
                "finish": "stop", "time": {"created": 2000, "completed": 5000}},
        ])
    }

    const CLOCK: u64 = 10_000_000_000;

    fn running() -> Value {
        let started = CLOCK - 9_020_000;
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Fix the cache", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [
                    {"type": "reasoning", "text": "**Planning the fix**\n\nLooking at the adapters.", "time": {"created": started}},
                    {"type": "tool", "id": "call_audit", "name": "project_audit", "state": {"status": "running", "input": {"scope": "all"}, "content": [], "structured": {}}, "time": {"created": started, "ran": started}},
                    {"type": "tool", "id": "call_read", "name": "read", "state": {"status": "running", "input": {"path": "/tmp/ycoding/palette-keyboard/src/a.ts"}, "content": [], "structured": {}}, "time": {"created": started, "ran": started}},
                ],
                "time": {"created": started}},
        ])
    }

    #[test]
    fn a_write_only_turn_shows_its_changed_file_and_a_refused_write_shows_none() {
        let files = json!({"files": [{"file": "src/new.ts", "patch": "@@ -0,0 +1 @@\n+export {}\n", "additions": 1, "deletions": 0, "status": "added"}]});
        let input = json!({"path": "src/new.ts", "content": "export {}"});
        let written = tool(
            "call_write",
            "write",
            input.clone(),
            json!({"structured": files.clone()}),
            2000,
        );
        let refused = tool(
            "call_write",
            "write",
            input,
            json!({"status": "error", "error": {"type": "permission.rejected", "message": "Denied"}}),
            2000,
        );
        assert_eq!(super::structured_patches_completed(&written).len(), 1);
        assert!(!super::tool_visible(&written, true));
        assert!(super::structured_patches_completed(&refused).is_empty());
        assert!(super::tool_visible(&refused, true));
        for (part, shown) in [(written, true), (refused, false)] {
            let app = app(json!([
                {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                    "content": [part], "finish": "stop", "time": {"created": 2000, "completed": 3000}},
            ]));
            let mut cache = super::MarkdownCache::default();
            let mut context = super::Assistant {
                app: &app,
                active_find: None,
                markdown_cache: &mut cache,
                videos: &[],
                root: true,
                latest_todo: None,
                closing: true,
                waiting: false,
                now: 3000,
                still: true,
            };
            let text = super::assistant(&mut context, &app.transcript.messages[0], 100)
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(
                text.contains("+1") && text.contains("new.ts"),
                shown,
                "{text}"
            );
        }
    }

    #[test]
    fn a_shortened_reply_keeps_markdown_and_distinguishes_a_preview_from_an_empty_answer() {
        for text in ["**Done** with `report.rs`.", ""] {
            let messages = json!([{
                "id": "msg_preview", "type": "assistant", "finish": "stop",
                "time": {"created":1,"completed":3}, "metadata":{"ycoding.shortened":true},
                "content":[{"type":"tool","name":"shell","id":"call_1","time":{"created":1,"completed":2},"state":{"status":"completed","input":{},"content":[],"structured":{}}},
                {"type":"text","phase":"final_answer","text":text}]
            }]);
            let app = snapshot(messages);
            for size in [(80, 24), (168, 48)] {
                let rows = crate::testing::grid(&view::frame(&app, size))
                    .rows()
                    .join("\n");
                assert_eq!(
                    rows.matches("Preview · Export for the full message")
                        .count(),
                    1,
                    "{rows}"
                );
                assert!(!rows.contains(super::NO_ANSWER), "{rows}");
                assert!(!rows.contains("**Done**"), "{rows}");
                assert_eq!(
                    rows.matches("Done with report.rs.").count(),
                    usize::from(!text.is_empty()),
                    "{rows}"
                );
                assert_eq!(
                    crate::message_menu::content(&app, "msg_preview").as_deref(),
                    (!text.is_empty()).then_some(text)
                );
            }
        }
    }

    #[test]
    fn snapshot_omission_notice_is_visible_in_the_transcript() {
        let text = "[assistant message omitted from snapshot: exceeds wire limits]";
        let app = app(json!([{
            "id": "msg_oversized", "type": "system", "text": text, "time": {"created": 42},
        }]));
        let mut cache = super::MarkdownCache::default();
        let context = super::Assistant {
            app: &app,
            active_find: None,
            markdown_cache: &mut cache,
            videos: &[],
            root: true,
            latest_todo: None,
            closing: false,
            waiting: false,
            now: 100,
            still: true,
        };
        let lines = super::other(&context, &app.transcript.messages[0], 100);
        assert!(lines.iter().any(|line| line.text.contains(text)));
    }

    #[test]
    fn failed_provider_answer_renders_its_cause_and_partial_text() {
        let cause = "The provider did not confirm that the answer was complete.";
        let partial = "The first finding is";
        let app = app(json!([
            {"id": "msg_user_1", "type": "user", "text": "Show the findings", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [{"type": "text", "text": partial}],
                "error": {"type": "provider.invalid-output", "message": cause}, "finish": "error", "time": {"created": 2, "completed": 3}},
        ]));
        let frame = view::session_frame(&app, (110, 50), "local", None, 0);
        assert!(frame.lines.iter().any(|line| line.text.contains(partial)));
        assert!(frame.lines.iter().any(|line| line.text.contains(cause)));
    }

    fn transcript_rows(messages: Value, running: bool) -> Vec<String> {
        let mut app = app(messages);
        app.transcript.running = running;
        rows_of(&app)
    }

    fn rows_of(app: &App) -> Vec<String> {
        view::session_frame(app, (110, 50), "local", None, 0)
            .lines
            .iter()
            .map(|line| line.text.trim_end().to_owned())
            .collect()
    }

    fn row(rows: &[String], needle: &str) -> Option<usize> {
        rows.iter().position(|row| row.contains(needle))
    }

    fn thought_and_tools(finish: Value) -> Value {
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Audit it", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [
                    {"type": "reasoning", "text": "**Checking the layer**\n\nNothing else to add.", "time": {"created": 1000, "completed": 2000}},
                    {"type": "tool", "id": "call_ls", "name": "bash", "state": {"status": "completed", "input": {"command": "ls"}, "content": [{"type": "text", "text": "a"}], "structured": {}}, "time": {"created": 2000, "ran": 2000, "completed": 2100}},
                ],
                "finish": finish, "time": {"created": 1000, "completed": 3000}},
        ])
    }

    #[test]
    fn reply_time_stays_on_the_byline_across_tools_and_continuations() {
        for size in [(80, 50), (110, 50), (209, 58)] {
            let mut messages = exploring();
            messages[1]["time"] = json!({"created": 7_500_000, "completed": 7_503_000});
            let app = app(messages);
            let rows = crate::testing::grid(&view::frame(&app, size)).rows();
            let header = row(&rows, "✦  YCoding   build  02:05").unwrap();
            assert!(header < row(&rows, "Found it.").unwrap());
            let last = row(&rows, "One more.").unwrap();
            assert!(row(&rows, "coldStart").unwrap() < last);
            assert_eq!(
                rows.iter().filter(|line| line.contains("02:05")).count(),
                1,
                "{}",
                rows[last]
            );
        }
    }

    #[test]
    fn reply_time_uses_only_a_reported_time_on_failed_and_empty_answers() {
        for mut messages in [provider(), thought_and_tools(json!("stop"))] {
            for (created, suffix) in [(Value::Null, ""), (json!(1_000), "  00:00")] {
                messages[1]["time"]["created"] = created;
                let rows = transcript_rows(messages.clone(), false);
                let headings = rows
                    .iter()
                    .filter(|line| line.contains("✦  YCoding"))
                    .collect::<Vec<_>>();
                assert_eq!(headings.len(), 1);
                assert_eq!(headings[0], &format!("  ✦  YCoding   build{suffix}"));
            }
        }
    }

    #[test]
    fn settled_reasoning_and_tools_only_response_ends_with_the_answer_header() {
        let rows = transcript_rows(thought_and_tools(json!("stop")), false);
        let header = row(&rows, "✦  YCoding   build").unwrap_or_else(|| panic!("{rows:#?}"));
        let body = row(&rows, super::NO_ANSWER).unwrap_or_else(|| panic!("{rows:#?}"));
        let footer = row(&rows, "Test Model").unwrap_or_else(|| panic!("{rows:#?}"));
        assert!(header < body && body < footer, "{rows:#?}");
        assert_eq!(
            rows.iter().filter(|row| row.contains("✦  YCoding")).count(),
            1
        );
        assert_eq!(
            rows.iter()
                .filter(|row| row.contains(super::NO_ANSWER))
                .count(),
            1
        );
    }

    #[test]
    fn textless_provider_failure_gets_the_header_and_shows_its_cause_once() {
        let cause = "The provider returned no answer after text-only recovery. Retry the request or choose another model.";
        let mut messages = thought_and_tools(json!("error"));
        messages[1]["error"] = json!({"type": "provider.invalid-output", "message": cause});
        for running in [false, true] {
            let rows = transcript_rows(messages.clone(), running);
            let header = row(&rows, "✦  YCoding   build").unwrap_or_else(|| panic!("{rows:#?}"));
            assert_eq!(
                rows.iter().filter(|row| row.contains("▏♙ You")).count(),
                1,
                "{rows:#?}"
            );
            assert_eq!(rows[5], "  ▏♙ You  00:00  ✓✓");
            assert_eq!(rows[7], "  ▏· Audit it");
            let body = row(&rows, cause).unwrap_or_else(|| panic!("{rows:#?}"));
            let footer = row(&rows, "Test Model").unwrap_or_else(|| panic!("{rows:#?}"));
            assert!(header < body && body < footer, "{rows:#?}");
            assert_eq!(rows.iter().filter(|row| row.contains(cause)).count(), 1);
            assert_eq!(
                rows.iter().filter(|row| row.contains("✦  YCoding")).count(),
                1
            );
            assert!(row(&rows, super::NO_ANSWER).is_none(), "{rows:#?}");
        }
    }

    #[test]
    fn answers_with_text_keep_one_header_and_no_placeholder() {
        let rows = transcript_rows(reasoning(), false);
        assert_eq!(
            rows.iter().filter(|row| row.contains("✦  YCoding")).count(),
            1
        );
        assert!(row(&rows, super::NO_ANSWER).is_none(), "{rows:#?}");
    }

    #[test]
    fn live_replies_only_separate_reported_footer_fields() {
        for (agent, model, time, expected) in [
            (Value::Null, Value::Null, json!({"completed": 2000}), None),
            (
                json!("build"),
                Value::Null,
                json!({"completed": 2000}),
                Some("Build"),
            ),
            (
                Value::Null,
                model(),
                json!({"completed": 2000}),
                Some("test/Test Model"),
            ),
            (
                json!(""),
                Value::Null,
                json!({"created": 1000, "completed": 3000}),
                Some("2s"),
            ),
            (
                json!("build"),
                model(),
                json!({"created": 1000, "completed": 3000}),
                Some("Build · test/Test Model · 2s"),
            ),
        ] {
            let messages = json!([{"type":"assistant","id":"msg_live","agent":agent,"model":model,
                "time":time,"content":[{"type":"text","text":"Literal punctuation follows.\n\n."}]}]);
            let rows = transcript_rows(messages, false);
            assert!(rows.iter().any(|row| row.trim() == "."), "{rows:#?}");
            assert!(
                !rows
                    .iter()
                    .any(|line| line.trim().starts_with('·') || line.trim().ends_with('·')),
                "{rows:#?}"
            );
            if let Some(expected) = expected {
                assert!(rows.iter().any(|line| line.trim() == expected), "{rows:#?}");
            }
        }
    }

    #[test]
    fn waiting_on_background_work_shows_no_empty_answer_until_it_finishes() {
        let cause = "The provider returned no answer after text-only recovery.";
        let shell = |status: &str| crate::shell::Shell {
            owner: "ses_palette_keyboard".into(),
            session: "Release plan".into(),
            label: "Main chat".into(),
            id: "sh_wait".into(),
            location: Some(Location {
                directory: "/tmp/ycoding/palette-keyboard".into(),
                workspace_id: None,
            }),
            info: json!({"command": "sleep 60", "status": status, "time": {"started": 0}}),
        };
        let mut quiet = app(thought_and_tools(json!("stop")));
        quiet.subagents = 2;
        let rows = rows_of(&quiet);
        assert!(row(&rows, "✦  YCoding").is_none(), "{rows:#?}");
        assert!(row(&rows, super::NO_ANSWER).is_none(), "{rows:#?}");
        assert!(row(&rows, "Test Model").is_some(), "{rows:#?}");
        quiet.subagents = 0;
        quiet.shells = vec![shell("running")];
        let rows = rows_of(&quiet);
        assert!(row(&rows, "✦  YCoding").is_none(), "{rows:#?}");
        assert!(row(&rows, super::NO_ANSWER).is_none(), "{rows:#?}");
        quiet.shells = vec![shell("exited")];
        let rows = rows_of(&quiet);
        assert!(row(&rows, super::NO_ANSWER).is_some(), "{rows:#?}");
        let mut failed = thought_and_tools(json!("error"));
        failed[1]["error"] = json!({"type": "provider.invalid-output", "message": cause});
        let mut waiting = app(failed);
        waiting.subagents = 1;
        let rows = rows_of(&waiting);
        assert!(
            row(&rows, "✦  YCoding").is_some() && row(&rows, cause).is_some(),
            "{rows:#?}"
        );
    }

    #[test]
    fn a_silent_wake_step_draws_no_row_while_work_runs() {
        let mut messages = thought_and_tools(json!("stop"));
        messages[1]["content"] = json!([]);
        let mut quiet = app(messages);
        quiet.subagents = 1;
        let rows = rows_of(&quiet);
        assert!(row(&rows, "✦  YCoding").is_none(), "{rows:#?}");
        assert!(row(&rows, "Build · test/Test Model").is_none(), "{rows:#?}");
        assert!(row(&rows, super::NO_ANSWER).is_none(), "{rows:#?}");
    }

    #[test]
    fn waiting_and_interrupted_responses_stay_quiet() {
        let live = transcript_rows(thought_and_tools(json!("stop")), true);
        assert!(row(&live, "✦  YCoding").is_none(), "{live:#?}");
        assert!(row(&live, super::NO_ANSWER).is_none(), "{live:#?}");

        let calling = transcript_rows(thought_and_tools(json!("tool-calls")), false);
        assert!(row(&calling, "✦  YCoding").is_none(), "{calling:#?}");

        let mut pending = thought_and_tools(json!("stop"));
        pending[1]["content"][1]["state"]["status"] = json!("running");
        let pending = transcript_rows(pending, false);
        assert!(row(&pending, "✦  YCoding").is_none(), "{pending:#?}");

        let mut interrupted = thought_and_tools(json!("error"));
        interrupted[1]["error"] = json!({"type": "aborted", "message": "Step interrupted"});
        let interrupted = transcript_rows(interrupted, false);
        assert!(
            row(&interrupted, "✦  YCoding").is_none(),
            "{interrupted:#?}"
        );
        assert!(
            row(&interrupted, "interrupted").is_some(),
            "{interrupted:#?}"
        );

        let mut earlier = thought_and_tools(json!("stop"));
        earlier.as_array_mut().unwrap().push(json!({"id": "msg_user_2", "type": "user", "text": "Go on", "time": {"created": 4000, "consumed": 4001}}));
        earlier.as_array_mut().unwrap().push(json!({"id": "msg_assistant_2", "type": "assistant", "agent": "build", "model": model(),
            "content": [{"type": "text", "text": "Continuing."}], "finish": "stop", "time": {"created": 4000, "completed": 5000}}));
        let earlier = transcript_rows(earlier, false);
        assert_eq!(
            earlier
                .iter()
                .filter(|row| row.contains("✦  YCoding"))
                .count(),
            1,
            "{earlier:#?}"
        );
        assert!(row(&earlier, super::NO_ANSWER).is_none(), "{earlier:#?}");
    }

    fn notices() -> Value {
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Show notices", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_system_1", "type": "system", "text": "Step limit reached for **build**.", "time": {"created": 10}},
            {"id": "msg_synthetic_1", "type": "synthetic", "text": "internal", "description": "Shell sh_1 completed with exit 0", "metadata": {"source": "shell", "state": "completed"}, "time": {"created": 20}},
            {"id": "msg_skill_1", "type": "skill", "skill": "release", "name": "release", "text": "Skill body", "time": {"created": 30}},
            {"id": "msg_agent_1", "type": "agent-switched", "agent": "plan", "time": {"created": 40}},
            {"id": "msg_model_1", "type": "model-switched", "model": {"providerID": "test", "id": "test-model"}, "time": {"created": 50}},
            {"id": "msg_shell_1", "type": "shell", "shellID": "sh_1", "command": "bun test", "status": "exited", "exit": 1, "output": {"output": "1 fail\nsee log", "cursor": 14, "size": 14, "truncated": false}, "time": {"created": 60, "completed": 1060}},
            {"id": "msg_user_2", "type": "user", "text": "Done", "time": {"created": 90, "consumed": 91}},
        ])
    }

    fn renderers() -> Value {
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Ask and run", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [
                    tool("call_question", "question", json!({"questions": [
                        {"question": "Which cache layer?", "header": "Cache", "options": [{"label": "Warm"}, {"label": "Cold"}]},
                        {"question": "Run the suite?", "header": "Tests", "options": [{"label": "Yes"}]},
                    ]}), json!({"structured": {"answers": [["Warm"], []]}}), 2000),
                    tool("call_ask", "question", json!({"questions": [{"question": "Retry?"}]}), json!({}), 2200),
                    tool("call_todo", "todowrite", json!({"todos": [{"content": "Normalise cache", "status": "completed"}]}), json!({}), 2400),
                    tool("call_exec", "execute", json!({"code": "await read()"}), json!({"structured": {"toolCalls": [
                        {"tool": "read", "status": "completed", "input": {"path": "src/a.ts"}},
                        {"tool": "grep", "status": "error", "input": {"pattern": "warm"}},
                    ]}, "content": [{"type": "text", "text": "Read 1 file"}]}), 2600),
                    tool("call_test", "bash", json!({"command": "bun test"}), json!({"content": [{"type": "text", "text": "12 pass 1 fail\nRan 13 tests"}]}), 2800),
                    tool("call_types", "bash", json!({"command": "bun typecheck"}), json!({"content": [{"type": "text", "text": "Found 2 errors"}]}), 3000),
                    tool("call_clean", "bash", json!({"command": "bun lint"}), json!({"content": [{"type": "text", "text": "0 errors"}]}), 3200),
                ],
                "finish": "stop", "time": {"created": 2000, "completed": 5000}},
        ])
    }

    fn expanding() -> Value {
        let usage = [
            "--- a/src/usage.ts",
            "+++ b/src/usage.ts",
            "@@ -1,2 +1,3 @@",
            " const usage = normalize(raw)",
            "-const stale = usage.cached",
            "+const fresh = usage.cacheRead",
            "+const total = usage.input + fresh",
        ]
        .join("\n");
        json!([
            {"id": "msg_user_1", "type": "user", "text": "Change usage", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [
                    tool("call_diff", "edit", json!({"path": "/tmp/ycoding/palette-keyboard/src/usage.ts"}), json!({"content": [{"type": "text", "text": usage}]}), 2000),
                    tool("call_fetch", "webfetch", json!({"url": "https://example.com/docs"}), json!({"content": [{"type": "text", "text": "Fetched first\nsecond\nthird\nfourth\nfifth"}]}), 2400),
                ],
                "finish": "stop", "time": {"created": 2000, "completed": 5000}},
        ])
    }

    fn snapshot(messages: Value) -> App {
        let mut app = app(json!([]));
        let info = app.transcript.info.clone();
        app.transcript
            .latest(
                "ses_palette_keyboard",
                "epoch",
                json!({"sourceEpoch": "epoch", "session": info, "messages": messages,
                    "watermark": {"aggregateID": "ses_palette_keyboard", "seq": 1}}),
            )
            .unwrap();
        app.transcript.clock = Some(CLOCK);
        app.transcript.zone = Some(0);
        app.transcript.still = true;
        app
    }

    fn tool_chat(part: Value) -> App {
        snapshot(json!([
            {"id":"msg_ask", "type":"user", "text":"Check the window", "time":{"created":1,"consumed":2}},
            {"id":"msg_work", "type":"assistant", "agent":"build", "model":model(),
                "content":[part], "time":{"created":3}}
        ]))
    }

    fn tool_screen(app: &App, size: (usize, usize)) -> String {
        crate::testing::grid(&view::session_frame(app, size, "local", None, 0))
            .rows()
            .join("\n")
    }

    #[test]
    fn tool_display_interaction_names_the_operation_and_only_the_public_target() {
        let id = "81234567-1234-4321-8456-123456789abc";
        for (input, expected) in [
            (
                json!({"operation":"request","selection":{"platform":"macos","bundleID":"org.test.Draw","launch":true}}),
                "Launch macOS · org.test.Draw",
            ),
            (
                json!({"operation":"request","selection":{"platform":"macos","bundleID":"org.test.Draw","targetID":id}}),
                "Request macOS window · org.test.Draw",
            ),
            (
                json!({"operation":"request","selection":{"platform":"macos","bundleID":"org.test.Draw"}}),
                "Request macOS · org.test.Draw",
            ),
            (
                json!({"operation":"request","selection":{"platform":"chrome"}}),
                "Request Chrome tab",
            ),
            (
                json!({"operation":"request","selection":{"platform":"chrome","mode":"owned","url":"https://example.test/hidden?code=hidden#hidden"}}),
                "Request Chrome owned · example.test",
            ),
            (json!({"operation":"observe","generation":id}), "Observe"),
            (json!({"operation":"status"}), "Status"),
            (
                json!({"operation":"perform","generation":id,"revision":3,"action":{"platform":"macos","type":"click","elementID":id},"intent":2,"expect":{"value":"hidden"}}),
                "Perform · macOS click",
            ),
            (
                json!({"operation":"confirm","generation":id,"revision":4,"action":{"platform":"chrome","type":"fill","elementID":id,"text":"hidden"}}),
                "Confirm · Chrome fill",
            ),
            (
                json!({"operation":"run","generation":id,"revision":5,"script":{"mode":"script","source":"return 'hidden'"}}),
                "Run script",
            ),
            (
                json!({"operation":"run","generation":id,"revision":6,"script":{"mode":"code","source":"hidden".repeat(5000)}}),
                "Run code",
            ),
            (
                json!({"operation":"highlight","generation":id,"revision":7,"overlay":{"kind":"label","label":"hidden","elementID":id}}),
                "Highlight label",
            ),
            (json!({"operation":"stop","generation":id}), "Stop"),
        ] {
            for size in [(80, 24), (110, 50)] {
                let mut app = tool_chat(tool("call_1", "interaction", input.clone(), json!({}), 4));
                if size.0 == 80 {
                    app.apply_settings(crate::settings::Settings::with(
                        json!({"appearance":{"density":"compact"}}),
                    ));
                }
                let screen = tool_screen(&app, size);
                let label = format!("Interaction · {expected}");
                assert!(
                    screen
                        .lines()
                        .any(|line| line.contains(&label) && line.contains("done · 300ms")),
                    "{size:?}: {label}\n{screen}"
                );
                assert_eq!(screen.matches("Interaction ·").count(), 1);
                for excluded in [
                    "[object Object]",
                    "hidden",
                    "81234567",
                    "generation=",
                    "revision=",
                    "?code=",
                    "{\"",
                ] {
                    assert!(!screen.contains(excluded), "{size:?}: {excluded}\n{screen}");
                }
                assert_eq!(
                    app.transcript.find("msg_work").unwrap()["content"][0]["state"]["input"],
                    input
                );
            }
        }
    }

    #[test]
    fn tool_display_live_and_reopened_pause_use_the_same_call_not_a_takeover() {
        let id = "81234567-1234-4321-8456-123456789abc";
        let input = json!({"operation":"perform","generation":id,"revision":8,
            "action":{"platform":"macos","type":"setValue","elementID":id,"text":"hidden"}});
        let result = json!({"type":"result","result":{"outcome":"paused","reason":"dialog"}});
        let content = json!([{"type":"text","text":result.to_string()}]);
        let mut live = tool_chat(json!({"type":"tool","id":"call_1","name":"interaction",
            "state":{"status":"streaming","input":"{\"hidden\":"},"time":{"created":3}}));
        let size = (80, 24);
        let pending = tool_screen(&live, size);
        assert!(pending.contains("pending") && !pending.contains("hidden"));
        for (seq, kind, mut data, status) in [
            (
                2,
                "session.tool.called",
                json!({"input":input,"executed":false}),
                "running",
            ),
            (
                3,
                "session.tool.success",
                json!({"structured":result,"content":content,"executed":false}),
                "paused",
            ),
        ] {
            data["assistantMessageID"] = json!("msg_work");
            data["sessionID"] = json!("ses_palette_keyboard");
            data["callID"] = json!("call_1");
            let event = json!({"type":kind,"sourceEpoch":"epoch","created":seq,
                "durable":{"aggregateID":"ses_palette_keyboard","seq":seq},"data":data});
            assert_eq!(
                live.transcript
                    .event("ses_palette_keyboard", "epoch", &event),
                crate::transcript::Event::Applied
            );
            let screen = tool_screen(&live, size);
            assert!(screen.lines().any(|line| line.contains("Perform · macOS set value") && line.contains(status)), "{screen}");
            assert!(!screen.contains("hidden") && !screen.contains("81234567"));
        }
        let mut replay = tool_chat(tool(
            "call_1",
            "interaction",
            input,
            json!({"structured":result,"content":content}),
            4,
        ));
        for app in [&mut live, &mut replay] {
            let rows = crate::testing::grid(&view::frame(app, size)).rows();
            let row = rows
                .iter()
                .position(|row| row.contains("Perform · macOS set value"))
                .unwrap();
            assert!(rows[row].contains("paused") && !rows[row].contains("done"));
            app.press(Key::Click { row, col: 12 }, size);
            let detail = tool_screen(app, size);
            assert!(
                detail.contains("Request")
                    && detail.contains("Response")
                    && detail.contains("dialog"),
                "{detail}"
            );
            for excluded in ["hidden", "81234567", "You took over", "Stepped back", "{\""] {
                assert!(!detail.contains(excluded), "{excluded}\n{detail}");
            }
        }
    }

    #[test]
    fn tool_display_nested_invocations_keep_targets_and_hide_payloads() {
        let input = json!({"operation":"perform","generation":"81234567-1234-4321-8456-123456789abc","revision":1,
            "action":{"platform":"chrome","type":"navigate","url":"https://example.test/hidden?q=hidden"}});
        let calls = json!([
            {"tool":"interaction","name":"interaction","status":"completed","input":input,
                "structured":{"type":"result","result":{"outcome":"refused","reason":"policy"}}},
            {"tool":"read","status":"completed","input":{"path":"src/a.rs"}}
        ]);
        let app = tool_chat(tool(
            "call_exec",
            "execute",
            json!({"code":"hidden"}),
            json!({"structured":{"toolCalls":calls}}),
            4,
        ));
        let screen = tool_screen(&app, (110, 50));
        assert!(
            screen
                .lines()
                .any(|row| row.contains("Perform · Chrome navigate")
                    && row.contains("refused")
                    && !row.contains("done")),
            "{screen}"
        );
        assert!(screen.contains("↳ read [path=src/a.rs] · done"));
        assert!(!screen.contains("hidden") && !screen.contains("81234567"));
    }

    #[test]
    fn tool_display_generic_objects_are_bounded_and_failures_still_expand() {
        let input = json!({"items":[{"text":"hidden"},{"url":"https://user:hidden@example.test/"}],
            "options":{"headers":{"x":"hidden"},"script":{"source":"hidden"}},"scope":"ui","token":"hidden"});
        let mut app = tool_chat(tool(
            "call_1",
            "inspect",
            input,
            json!({"status":"error",
            "error":{"type":"tool.failed","message":"Window no longer available"}}),
            4,
        ));
        let size = (110, 50);
        let rows = crate::testing::grid(&view::frame(&app, size)).rows();
        let row = rows
            .iter()
            .position(|row| row.contains("inspect ["))
            .unwrap();
        for shown in [
            "items=2 items",
            "options=2 fields",
            "scope=ui",
            "failed · 300ms",
        ] {
            assert!(rows[row].contains(shown), "{shown}: {}", rows[row]);
        }
        app.press(Key::Click { row, col: 12 }, size);
        let detail = tool_screen(&app, size);
        for shown in [
            "Request",
            "scope=ui",
            "Response",
            "Window no longer available",
            "failed · 300ms",
        ] {
            assert!(detail.contains(shown), "{shown}\n{detail}");
        }
        for excluded in ["[object Object]", "hidden", "https://", "token="] {
            assert!(!detail.contains(excluded), "{excluded}\n{detail}");
        }
    }

    #[test]
    fn tool_display_decision_never_discloses_a_result() {
        let mut app = tool_chat(tool(
            "call_1",
            "decision",
            json!({"provider":"agent","request":{"questions":[{"name":"hidden"}]}}),
            json!({"content":[{"type":"text","text":"hidden"}]}),
            4,
        ));
        let size = (80, 24);
        let rows = crate::testing::grid(&view::frame(&app, size)).rows();
        let row = rows
            .iter()
            .position(|row| row.contains("Decision · agent · 1 question"))
            .unwrap();
        app.press(Key::Click { row, col: 12 }, size);
        assert!(app.expanded_changes.is_empty());
        assert!(!tool_screen(&app, size).contains("hidden"));
    }

    #[test]
    fn tool_display_preserves_scalar_and_shell_rows() {
        for (part, expected) in [
            (
                tool(
                    "call_1",
                    "project_audit",
                    json!({"scope":"providers"}),
                    json!({}),
                    4,
                ),
                "project_audit [scope=providers]",
            ),
            (
                tool(
                    "call_1",
                    "shell",
                    json!({"command":"bun test"}),
                    json!({"content":[{"type":"text","text":"12 pass 1 fail"}]}),
                    4,
                ),
                "bun test",
            ),
        ] {
            let app = tool_chat(part);
            for size in [(80, 24), (110, 50)] {
                let screen = tool_screen(&app, size);
                let row = screen.lines().find(|line| line.contains(expected)).unwrap();
                let status = if expected == "bun test" {
                    "failed · 12 pass · 1 fail · 300ms"
                } else {
                    "done · 300ms"
                };
                assert!(row.contains(status), "{row}");
            }
        }
    }

    #[test]
    fn a_compaction_changes_nothing_in_any_view_of_the_chat() {
        let prompt = json!({"id": "msg_user_1", "type": "user", "text": "Long work", "time": {"created": 1, "consumed": 2}});
        let reply = json!({"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
            "content": [{"type": "text", "text": "Half way"}], "finish": "stop", "time": {"created": 3, "completed": 4}});
        let next = json!({"id": "msg_user_2", "type": "user", "text": "Go on", "time": {"created": 20, "consumed": 21}});
        let records = [
            json!({"type": "compaction", "jobID": "cmp_1", "trigger": "advised", "status": "pending", "time": {"created": 10}}),
            json!({"type": "compaction", "jobID": "cmp_1", "trigger": "advised", "status": "running", "time": {"created": 10}}),
            json!({"type": "compaction", "jobID": "cmp_1", "trigger": "manual", "status": "completed", "boundary": {"messageID": "msg_user_1", "seq": 1},
                "metrics": {"excludedMessages": 12, "inputTokens": 48000, "retainedTokens": 12000}, "time": {"created": 10}}),
            json!({"type": "compaction", "jobID": "cmp_1", "status": "failed", "code": "cancelled", "time": {"created": 10}}),
            json!({"type": "compaction", "reason": "manual", "status": "completed", "summary": "Summary", "messages": 12, "time": {"created": 10, "completed": 11}}),
            json!({"type": "compaction", "reason": "auto", "status": "failed", "error": {"type": "aborted", "message": "Compaction interrupted"}, "time": {"created": 10}}),
            json!({"type": "synthetic", "text": "<conversation-checkpoint>Raw checkpoint</conversation-checkpoint>", "metadata": {"compactionCheckpoint": {}}, "time": {"created": 10}}),
        ];
        let views = [
            crate::sheet::View::Focus,
            crate::sheet::View::Board,
            crate::sheet::View::Timeline,
        ];
        for view in views {
            for size in [(160, 50), (110, 50), (80, 24)] {
                let shown = |messages: Value| {
                    let mut app = snapshot(messages);
                    app.sheets.view = view;
                    view::session_frame(&app, size, "local", None, 0)
                        .lines
                        .into_iter()
                        .map(|line| line.text)
                        .collect::<Vec<_>>()
                };
                let plain = shown(json!([prompt, reply, next]));
                for record in &records {
                    for at in 0..=3 {
                        let mut messages = vec![prompt.clone(), reply.clone(), next.clone()];
                        let mut record = record.clone();
                        record["id"] = json!("msg_record");
                        messages.insert(at, record.clone());
                        assert_eq!(
                            shown(json!(messages)),
                            plain,
                            "{view:?} {size:?} at {at}: {record}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn clicked_edit_and_output_blocks_match_the_bun_oracle() {
        let mut failures = Vec::new();
        for (name, labels) in [
            ("expanded", ["+ src/usage.ts", "+ Fetched first"].as_slice()),
            ("collapsed", ["- Edited 1 file"].as_slice()),
        ] {
            for size in [(110, 50), (80, 24)] {
                let mut app = snapshot(expanding());
                for label in labels {
                    let mut wheeled = 0;
                    let row = loop {
                        if let Some(row) = view::frame(&app, size)
                            .lines
                            .iter()
                            .position(|line| line.text.contains(label))
                        {
                            break row;
                        }
                        assert!(wheeled < 24, "{name} {size:?}: {label}");
                        app.press(
                            Key::Wheel {
                                up: wheeled < 8,
                                row: 6,
                                col: 12,
                            },
                            size,
                        );
                        wheeled += 1;
                    };
                    app.press(Key::Click { row, col: 12 }, size);
                    if *label == "+ src/usage.ts" {
                        let rendered = crate::testing::grid(&view::frame(&app, size))
                            .rows()
                            .join("\n");
                        for fragment in ["const stale", "const fresh", "+ const total"] {
                            assert!(
                                rendered.contains(fragment),
                                "{size:?} {fragment}: {rendered}"
                            );
                        }
                    }
                    if *label == "+ Fetched first" {
                        let rows = crate::testing::grid(&view::frame(&app, size)).rows();
                        for output in ["- Fetched first", "second", "third", "fourth", "fifth"] {
                            assert!(
                                rows.iter().any(|row| row.trim() == output),
                                "{size:?} {output}:\n{}",
                                rows.join("\n")
                            );
                        }
                    }
                }
                let frame = view::session_frame(&app, size, "local", None, 0);
                let label = format!("transcript-{name}-{}x{}", size.0, size.1);
                failures.extend(shell::check(
                    &label,
                    &encode(&frame, (0, 0, size.0, size.1)),
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn completed_tool_diff_uses_split_and_refreshes_when_the_preference_changes() {
        let mut messages = expanding();
        messages[1]["content"][0]["name"] = json!("fixture_diff");
        let mut app = snapshot(messages);
        let wide = (180, 40);
        let narrow = (115, 40);
        let settings = |preference: &str| {
            crate::settings::Settings::with(
                json!({"session":{"sidebar":"hide"},"diffs":{"view":preference}}),
            )
        };
        app.apply_settings(settings("auto"));
        let frame = view::frame(&app, wide);
        let (row, col) = frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| {
                let (prefix, _) = line.text.split_once("+ src/usage.ts")?;
                Some((row, crate::terminal::cell_width(prefix)))
            })
            .expect("completed tool file stays independently expandable");
        assert!(col >= 40);
        app.press(Key::MouseDown { row, col }, wide);
        app.press(Key::Click { row, col }, wide);

        let paired = |app: &App, size| {
            let frame = view::frame(app, size);
            assert!(
                frame
                    .lines
                    .iter()
                    .any(|line| line.text.contains("const fresh"))
            );
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("const stale") && line.text.contains("const fresh"))
        };
        assert!(paired(&app, wide));
        app.apply_settings(settings("unified"));
        assert!(!paired(&app, wide));
        app.apply_settings(settings("split"));
        assert!(paired(&app, wide));
        assert!(!paired(&app, narrow));
        assert!(
            view::frame(&app, wide)
                .lines
                .iter()
                .any(|line| line.text.contains("- src/usage.ts"))
        );
    }

    #[test]
    fn expanded_blocks_collapse_on_a_second_click() {
        let size = (110, 50);
        let mut app = snapshot(expanding());
        let rows = |app: &App, label: &str| {
            view::frame(app, size)
                .lines
                .iter()
                .position(|line| line.text.contains(label))
        };
        for label in ["+ src/usage.ts", "- src/usage.ts"] {
            let row = rows(&app, label).unwrap();
            app.press(Key::Click { row, col: 12 }, size);
        }
        assert!(rows(&app, "+ src/usage.ts").is_some());
        assert!(rows(&app, "const fresh").is_none());
    }

    #[test]
    fn running_activity_spinner_keeps_steady_ink_across_rendered_frames() {
        let mut app = app(running());
        let mut symbols = Vec::new();
        for now in (0..2500).step_by(250) {
            app.transcript.clock = Some(now);
            let frame = view::session_frame(&app, (110, 50), "local", None, 0);
            let row = frame
                .lines
                .iter()
                .position(|line| line.text.contains("project_audit"))
                .unwrap();
            let symbol = cell_symbol(&frame, row, 7).chars().next().unwrap();
            assert_eq!(
                crate::terminal::cells(&frame.lines[row], 110)[7]
                    .0
                    .foreground_color,
                Some(super::rgb(156, 197, 232))
            );
            assert_eq!(((symbol as u32).saturating_sub(0x2800)).count_ones(), 3);
            symbols.push(symbol);
        }
        assert!(symbols.windows(2).all(|pair| pair[0] != pair[1]));
        app.transcript.still = true;
        let frame = view::session_frame(&app, (110, 50), "local", None, 0);
        let row = frame
            .lines
            .iter()
            .position(|line| line.text.contains("project_audit"))
            .unwrap();
        assert_eq!(cell_symbol(&frame, row, 7), "⋯");
        app.transcript.still = false;
        app.settings
            .update(&["animations"], serde_json::json!(false))
            .unwrap();
        app.transcript.clock = Some(250);
        let frame = view::session_frame(&app, (110, 50), "local", None, 1);
        let row = frame
            .lines
            .iter()
            .position(|line| line.text.contains("project_audit"))
            .unwrap();
        assert_eq!(cell_symbol(&frame, row, 7), "⋯");
    }

    #[test]
    fn spinner_frames_advance_with_the_wall_clock() {
        let mut app = app(running());
        app.transcript.clock = None;
        let spinner = |app: &App| {
            let frame = view::session_frame(app, (110, 50), "local", None, 0);
            let line = frame
                .lines
                .iter()
                .find(|line| line.text.contains("project_audit"))
                .unwrap()
                .text
                .clone();
            line.chars().nth(7).unwrap()
        };
        let first = spinner(&app);
        std::thread::sleep(std::time::Duration::from_millis(crate::ink::STEP_MS));
        let second = spinner(&app);
        assert!(super::SPINNER.contains(&first.to_string().as_str()));
        assert_ne!(first, second);
        app.transcript.still = true;
        assert_eq!(spinner(&app), '⋯');
    }

    #[test]
    fn shell_outcomes_follow_the_bun_command_patterns() {
        let status = |output: &str| super::outcome(output).map(|outcome| outcome.status());
        assert_eq!(
            status("12 pass 1 fail").as_deref(),
            Some("12 pass · 1 fail")
        );
        assert_eq!(
            status(" 3 pass · 0 fail\n").as_deref(),
            Some("3 pass · 0 fail")
        );
        assert_eq!(status("Found 1 error.").as_deref(), Some("1 error"));
        assert_eq!(status("x2 errors"), None);
        assert_eq!(status("2 errorsx"), None);
        assert_eq!(status("5 passed 3 failed"), None);
    }

    #[test]
    fn history_label_matches_the_bun_oracle() {
        let mut failures = Vec::new();
        for size in [(110, 50), (80, 24)] {
            let mut app = app(chat());
            app.transcript.before = Some("cursor_older".into());
            let frame = view::session_frame(&app, size, "local", None, 0);
            let label = format!("transcript-history-{}x{}", size.0, size.1);
            failures.extend(shell::check(
                &label,
                &encode(&frame, (0, 0, size.0, size.1)),
            ));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn running_rows_animate_with_the_injected_clock() {
        let mut app = app(running());
        app.transcript.clock = Some(CLOCK + 250);
        let frame = view::session_frame(&app, (110, 50), "local", None, 0);
        let row = frame
            .lines
            .iter()
            .find(|line| line.text.contains("project_audit"))
            .unwrap();
        assert!(row.text.starts_with("   ◦ ..⠇ project_audit"));
        assert!(row.text.trim_end().ends_with("running · 2h 30m"));
    }

    #[test]
    fn hidden_thinking_collapses_reasoning_like_the_bun_oracle() {
        let mut failures = Vec::new();
        for (name, messages) in [("reasoning-hidden", reasoning()), ("edges-hidden", edges())] {
            for size in [(110, 50), (80, 24)] {
                let mut app = app(messages.clone());
                app.settings
                    .update(&["session", "thinking"], serde_json::json!("hide"))
                    .unwrap();
                app.transcript.clock = Some(CLOCK);
                app.transcript.still = true;
                let frame = view::session_frame(&app, size, "local", None, 0);
                let label = format!("transcript-{name}-{}x{}", size.0, size.1);
                failures.extend(shell::check(
                    &label,
                    &encode(&frame, (0, 0, size.0, size.1)),
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn transcript_keeps_all_sixteen_intermediate_parts_across_twelve_steps() {
        let mut messages = vec![json!({"id":"u", "type":"user", "text":"Check the parser"})];
        for step in 1..=12 {
            let mut parts = Vec::new();
            if step <= 5 {
                parts.push(json!({"type":"reasoning", "text":format!("Check {step}.")}));
            }
            parts.push(json!({"type":"text", "text":format!("Result {step}.")}));
            messages.push(json!({"id":format!("a{step}"), "type":"assistant", "content":parts}));
        }
        let app = app(Value::Array(messages));
        let frame = view::session_frame(&app, (110, 120), "local", None, 0);
        let text = crate::testing::grid(&frame).rows().join("\n");
        assert!(!text.contains("Details ·"), "{text}");
        for step in 1..=12 {
            assert!(text.contains(&format!("Result {step}.")), "{text}");
            if step <= 5 {
                assert!(text.contains(&format!("Check {step}.")), "{text}");
            }
        }
    }

    #[test]
    fn transcript_cells_match_the_bun_oracle() {
        let mut failures = Vec::new();
        for (name, messages) in [
            ("chat", chat()),
            ("tools", tools()),
            ("reasoning", reasoning()),
            ("markdown", markdown()),
            ("edges", edges()),
            ("blocks", blocks()),
            ("code", code()),
            ("data", data()),
            ("provider", provider()),
            ("exploring", exploring()),
            ("editing", editing()),
            ("running", running()),
            ("notices", notices()),
            ("renderers", renderers()),
        ] {
            for size in [(110, 50), (80, 24)] {
                let mut app = app(messages.clone());
                app.transcript.clock = Some(CLOCK);
                app.transcript.still = true;
                let frame = view::session_frame(&app, size, "local", None, 0);
                let label = format!("transcript-{name}-{}x{}", size.0, size.1);
                failures.extend(shell::check(
                    &label,
                    &encode(&frame, (0, 0, size.0, size.1)),
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn ungrouped_tools_match_the_bun_oracle() {
        let mut app = app(exploring());
        app.apply_settings(crate::settings::Settings::with(
            json!({"session": {"grouping": "none"}}),
        ));
        app.transcript.clock = Some(CLOCK);
        app.transcript.still = true;
        let size = (110, 50);
        let frame = view::session_frame(&app, size, "local", None, 0);
        let label = "transcript-ungrouped-110x50";
        let failure = shell::check(label, &encode(&frame, (0, 0, size.0, size.1)));
        assert!(failure.is_none(), "{}", failure.unwrap_or_default());
    }

    #[test]
    fn timed_out_questions_read_timed_out_in_warning_ink_and_never_an_answer() {
        let messages = json!([
            {"id": "msg_user_1", "type": "user", "text": "Ask", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [tool("call_question", "question", json!({"questions": [
                    {"question": "Which cache layer?", "header": "Cache", "options": [{"label": "Warm"}, {"label": "Cold"}]},
                    {"question": "Which region?", "header": "Region", "options": [{"label": "East"}]},
                ]}), json!({"structured": {"answers": [["Warm"], []], "timedOutAfterSeconds": 300}}), 2000)],
                "finish": "stop", "time": {"created": 2000, "completed": 4000}},
        ]);
        for size in [(110, 50), (80, 24)] {
            let mut app = app(messages.clone());
            app.transcript.clock = Some(CLOCK);
            app.transcript.still = true;
            let frame = view::session_frame(&app, size, "local", None, 0);
            let text = frame
                .lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(!text.contains("(no answer)"), "{size:?}:\n{text}");
            assert!(
                !text.contains("Warm\n") && !text.contains("Warm, "),
                "{size:?}:\n{text}"
            );
            let lines = frame
                .lines
                .iter()
                .filter(|line| line.text.contains("(timed out)"))
                .collect::<Vec<_>>();
            assert_eq!(lines.len(), 2, "every question reads timed out:\n{text}");
            for line in lines {
                let at = crate::terminal::cell_width(
                    &line.text[..line.text.find("(timed out)").unwrap()],
                );
                assert_eq!(
                    crate::terminal::cells(line, size.0)[at].0.foreground_color,
                    Some(crate::chrome::WARNING)
                );
            }
        }
    }

    #[test]
    fn a_model_switch_reads_one_warning_line_above_the_agent_line() {
        let messages = json!([
            {"id": "msg_user_1", "type": "user", "text": "Ask", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "reroutes": [{"from": {"providerID": "test", "id": "first-model"}, "model": model(),
                    "error": {"type": "provider.rate-limit"}}],
                "content": [{"type": "text", "text": "Done"}],
                "finish": "stop", "time": {"created": 2000, "completed": 4000}},
        ]);
        for size in [(110, 50), (80, 24)] {
            let mut app = app(messages.clone());
            app.transcript.clock = Some(CLOCK);
            app.transcript.still = true;
            let frame = view::session_frame(&app, size, "local", None, 0);
            let switch = frame
                .lines
                .iter()
                .position(|line| line.text.contains("↪ Switched from"))
                .unwrap_or_else(|| panic!("{size:?}: no switch line"));
            let line = &frame.lines[switch];
            let entry = frame.lines[switch..switch + 2]
                .iter()
                .flat_map(|line| line.text.split_whitespace())
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                entry.starts_with(
                    "↪ Switched from test/First Model to test/Test Model: The provider rate limit was reached."
                ),
                "{entry}"
            );
            let at = crate::terminal::cell_width(&line.text[..line.text.find('↪').unwrap()]);
            assert_eq!(
                crate::terminal::cells(line, size.0)[at].0.foreground_color,
                Some(crate::chrome::WARNING)
            );
            let agent = frame
                .lines
                .iter()
                .position(|line| line.text.contains("Build · "))
                .unwrap_or_else(|| panic!("{size:?}: no agent line"));
            assert!(
                switch < agent,
                "{size:?}: the switch sits above the agent line"
            );
        }
    }

    #[test]
    fn settled_questions_show_question_and_answer_without_provenance() {
        let sources = [
            json!({"automatic": true}),
            json!({}),
            json!({"source": {"kind": "coordinator", "coordinatorSessionID": "ses_coord"}}),
            json!({"source": {"kind": "coordinator", "coordinatorSessionID": "ses_coord", "via": "goal"}}),
            json!({"source": {"kind": "coordinator", "coordinatorSessionID": "ses_coord", "via": "auto-answer"}}),
            json!({"source": {"kind": "coordinator", "coordinatorSessionID": "ses_coord", "via": "yolo"}}),
            json!({"source": {"kind": "dots-delegation", "delegationID": "dlg_1", "anchorSessionID": "ses_anchor"}}),
            json!({"source": {"kind": "dots-client", "delegationID": "dlg_1", "anchorSessionID": "ses_anchor"}}),
            json!({"source": {"kind": "dots-native", "rootSessionID": "ses_root"}}),
            json!({"source": {"kind": "unknown"}}),
        ];
        for (index, extra) in sources.into_iter().enumerate() {
            let mut metadata = extra;
            metadata["answers"] = json!([["Warm", "Cold"]]);
            let messages = json!([
                {"id": "msg_user_1", "type": "user", "text": "Ask", "time": {"created": 1, "consumed": 2}},
                {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                    "content": [tool("call_question", "question", json!({"questions": [
                        {"question": "Which cache layer?", "header": "Cache", "options": [{"label": "Warm"}, {"label": "Cold"}]},
                    ]}), json!({"structured": metadata}), 2000)],
                    "finish": "stop", "time": {"created": 2000, "completed": 4000}},
            ]);
            for size in [(110, 50), (80, 24)] {
                let mut app = app(messages.clone());
                app.transcript.clock = Some(CLOCK);
                app.transcript.still = true;
                let frame = view::session_frame(&app, size, "local", None, 0);
                let text = frame
                    .lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                let question = text.find("Which cache layer?").unwrap_or_else(|| {
                    panic!("source {index} at {size:?} lost the question:\n{text}")
                });
                let answer = text.find("Warm, Cold").unwrap_or_else(|| {
                    panic!("source {index} at {size:?} lost the answer:\n{text}")
                });
                assert!(question < answer, "source {index} at {size:?}");
                for provenance in [
                    "answered",
                    "automatic",
                    "coordinator",
                    "ses_coord",
                    "Dots",
                    "dlg_1",
                    "ses_anchor",
                    "ses_root",
                    "Answers",
                    "Goal agent",
                    "source unreported",
                    "awaiting",
                ] {
                    assert!(
                        !text.contains(provenance),
                        "source {index} at {size:?} shows {provenance:?}:\n{text}"
                    );
                }
            }
        }

        let messages = json!([
            {"id": "msg_user_1", "type": "user", "text": "Ask", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [tool("call_question", "question", json!({"questions": [
                    {"question": "Which cache layer?", "header": "Cache", "options": [{"label": "Warm"}]},
                ]}), json!({"structured": {"answers": [[]], "source": {"kind": "dots-native", "rootSessionID": "ses_root"}}}), 2000)],
                "finish": "stop", "time": {"created": 2000, "completed": 4000}},
        ]);
        let mut app = app(messages);
        app.transcript.clock = Some(CLOCK);
        app.transcript.still = true;
        let frame = view::session_frame(&app, (110, 50), "local", None, 0);
        let cue = frame
            .lines
            .iter()
            .find(|line| line.text.contains("awaiting an authorized client decision"))
            .expect("a waiting question keeps its cue");
        assert!(!cue.text.contains("ses_root"));
        assert!(
            crate::terminal::cells(cue, frame.width)
                .iter()
                .any(|(style, text)| text == "a" && style.foreground_color == Some(super::WARNING))
        );
    }

    #[test]
    fn lsp_calls_show_action_path_and_result_count() {
        let root = "/tmp/ycoding/palette-keyboard";
        let messages = json!([
            {"id": "msg_user_1", "type": "user", "text": "Find users", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_assistant_1", "type": "assistant", "agent": "build", "model": model(),
                "content": [
                    tool("call_refs", "lsp", json!({"action": "references", "path": format!("{root}/src/cache.rs"), "line": 12, "column": 5}),
                        json!({"structured": {"action": "references", "available": true, "result": {"items": [{}, {}, {}]}}}), 2000),
                    tool("call_rename", "lsp", json!({"action": "rename", "path": format!("{root}/src/cache.rs"), "line": 3, "column": 1, "new_name": "warm"}),
                        json!({"structured": {"action": "rename", "available": true, "changes": [{"file": "a.rs", "operation": "edit"}]}}), 2400),
                    tool("call_down", "lsp", json!({"action": "hover", "path": format!("{root}/src/cache.rs"), "line": 1, "column": 1}),
                        json!({"structured": {"action": "hover", "available": false}}), 2800),
                    tool("call_status", "lsp", json!({"action": "status"}), json!({"structured": {"action": "status", "available": true}}), 3200),
                ],
                "finish": "stop", "time": {"created": 2000, "completed": 4000}},
        ]);
        let mut app = app(messages);
        app.transcript.clock = Some(CLOCK);
        app.transcript.still = true;
        let frame = view::session_frame(&app, (110, 50), "local", None, 0);
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "LSP references src/cache.rs:12:5 (3 results)",
            "LSP rename src/cache.rs:3:1 (1 file)",
            "LSP hover src/cache.rs:1:1 (unavailable)",
            "LSP status",
        ] {
            assert!(text.contains(expected), "missing {expected:?}:\n{text}");
        }
    }

    #[test]
    fn project_work_review_shows_the_due_item_in_master_chat() {
        let app = app(json!([
            {"id":"msg_request", "type":"user", "text":"Review startup each morning", "time":{"created":1,"consumed":2}},
            {"id":"msg_review", "type":"synthetic", "text":"Private coordination details", "description":"Project work",
             "metadata":{"source":"project_notification","groupID":"cgrp_1","title":"Project work","event":"progress","excerpt":"Review due: startup"},
             "time":{"created":3}}
        ]));
        for size in [(80, 24), (110, 50)] {
            let frame = view::session_frame(&app, size, "local", None, 0);
            let rows: Vec<_> = frame.lines.iter().map(|line| line.text.as_str()).collect();
            assert!(
                rows.iter()
                    .any(|line| line.contains("Project work progress · Review due: startup")),
                "{rows:?}"
            );
            assert!(
                !rows
                    .iter()
                    .any(|line| line.contains("Private coordination details"))
            );
        }
    }

    #[test]
    fn subagent_and_project_notifications_render_compact_status_rows_instead_of_generic_notice() {
        let messages = json!([
            {"id": "msg_user_1", "type": "user", "text": "Track work", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_n1", "type": "synthetic", "text": "Subagent notification:\n{}", "description": "Subagent notification",
                "metadata": {"source": "subagent_notification", "childID": "ses_task_1", "agent": "zeus", "type": "handback", "revision": 2, "excerpt": "Core Policy checks passed"},
                "time": {"created": 10}},
            {"id": "msg_n2", "type": "synthetic", "text": "Subagent notification:\n{}", "description": "Subagent notification",
                "metadata": {"source": "subagent_notification", "childID": "ses_task_legacy", "type": "failed", "revision": 3, "excerpt": "GitLab token missing"},
                "time": {"created": 11}},
            {"id": "msg_n3", "type": "synthetic", "text": "Project notification:\n{}", "description": "Project notification",
                "metadata": {"source": "project_notification", "groupID": "cgrp_1", "memberSessionID": "ses_claim", "title": "Claim", "event": "completed", "excerpt": "unit tests exited 0"},
                "time": {"created": 12}},
        ]);
        let mut app = app(messages);
        crate::composer::apply(
            &mut app,
            crate::composer::Outcome::Tasks(
                "ses_palette_keyboard".into(),
                true,
                0,
                Ok((
                    json!({
                        "data": [{
                            "sessionID": "ses_task_legacy",
                            "agent": "occam",
                            "description": "Audit Claim"
                        }],
                        "summary": {"total": 1, "active": 0, "running": 0, "waiting": 0},
                        "cursor": {},
                    }),
                    std::collections::BTreeMap::new(),
                )),
            ),
        );
        let frame = view::session_frame(&app, (110, 50), "local", None, 0);
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !text.contains("Notice"),
            "subagent and project notifications must not fall back to generic Notice:\n{text}"
        );
        assert!(
            !text.contains("Subagent notification"),
            "generic placeholder description must not appear:\n{text}"
        );
        assert!(
            text.contains("Zeus reported back · Core Policy checks passed"),
            "expected compact handback notice:\n{text}"
        );
        assert!(
            text.contains("Occam failed · GitLab token missing"),
            "expected legacy child agent lookup and failed status:\n{text}"
        );
        assert!(
            text.contains("Claim completed · unit tests exited 0"),
            "expected compact project notification:\n{text}"
        );
    }

    #[test]
    fn live_control_facts_render_one_compact_row_each_and_distinguish_outcomes() {
        let fact = |id: &str, fact: Value| {
            json!({"id": id, "type": "synthetic", "text": "Live control update", "description": "Live control",
                "metadata": {"liveControl": fact}, "time": {"created": 10}})
        };
        let base = json!({"generation": "cf3aa01e-85ca-42fd-af3a-dd706075cb34", "intent": 2, "time": 10, "control": "attended", "summary": "Parallel jobs \u{1b}[31mslider"});
        let with = |extra: Value| {
            let mut value = base.clone();
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            value
        };
        let messages = json!([
            {"id": "msg_user_1", "type": "user", "text": "Find the build settings", "time": {"created": 1, "consumed": 2}},
            fact("msg_f1", with(json!({"kind": "correction", "source": "spoken"}))),
            fact("msg_f2", with(json!({"kind": "outcome", "outcome": "dispatched"}))),
            fact("msg_f3", with(json!({"kind": "outcome", "outcome": "verified"}))),
            fact("msg_f4", with(json!({"kind": "pause", "reason": "user_takeover"}))),
            fact("msg_f5", with(json!({"kind": "termination", "scope": "action", "reason": "stopped"}))),
            fact("msg_f6", with(json!({"kind": "replay"}))),
        ]);
        let app = app(messages);
        let frame = view::session_frame(&app, (110, 50), "local", None, 0);
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "Live control spoken correction · Parallel jobs \\u{1b}[31mslider",
            "Live control sent, not yet verified · Parallel jobs",
            "Live control verified · Parallel jobs",
            "Live control paused · Stepped back · Parallel jobs",
            "Live control stopped action · Parallel jobs",
        ] {
            assert!(text.contains(expected), "missing {expected}:\n{text}");
        }
        assert!(
            !text.contains("Notice") && !text.contains('\u{1b}'),
            "{text}"
        );
        assert_eq!(text.matches("Live control").count(), 5, "{text}");
    }

    #[test]
    fn subagent_and_project_notification_variants_cover_colors_fallbacks_and_sanitization() {
        let messages = json!([
            {"id": "msg_user_1", "type": "user", "text": "Track work", "time": {"created": 1, "consumed": 2}},
            {"id": "msg_sub_q", "type": "synthetic", "text": "",
                "metadata": {"source": "subagent_notification", "childID": "ses_unknown", "type": "question", "excerpt": "Choose\n  one\toption\x1b[31m"},
                "time": {"created": 10}},
            {"id": "msg_sub_c", "type": "synthetic", "text": "",
                "metadata": {"source": "subagent_notification", "type": "cancelled", "excerpt": "   "},
                "time": {"created": 11}},
            {"id": "msg_sub_l", "type": "synthetic", "text": "",
                "metadata": {"source": "subagent_notification", "agent": "zeus", "type": "lost"},
                "time": {"created": 12}},
            {"id": "msg_sub_p", "type": "synthetic", "text": "",
                "metadata": {"source": "subagent_notification", "agent": "zeus", "type": "progress", "excerpt": "step 2"},
                "time": {"created": 13}},
            {"id": "msg_proj_q", "type": "synthetic", "text": "",
                "metadata": {"source": "project_notification", "memberSessionID": "ses_worker_1", "event": "question", "excerpt": "Needs production credentials."},
                "time": {"created": 14}},
            {"id": "msg_proj_e", "type": "synthetic", "text": "",
                "metadata": {"source": "project_escalation", "memberSessionID": "ses_worker_2", "event": "permission", "reason": "Needs\ncoordinator\u{202e} input"},
                "time": {"created": 15}},
            {"id": "msg_proj_e2", "type": "synthetic", "text": "",
                "metadata": {"source": "project_escalation", "title": "Deploy", "reason": "Ignored reason", "excerpt": "Blocked on gate"},
                "time": {"created": 16}},
        ]);
        let app = app(messages);
        let frame = view::session_frame(&app, (110, 50), "local", None, 0);
        let text = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "? ses_unknown asked a question · Choose one option\\u{1b}[31m",
            "! Subagent cancelled",
            "! Zeus lost",
            "↳ Zeus reported progress · step 2",
            "? ses_worker_1 question · Needs production credentials.",
            "! ses_worker_2 escalated · Needs coordinator\\u{202e} input",
            "! Deploy escalated · Blocked on gate",
        ] {
            assert!(text.contains(expected), "missing {expected:?}:\n{text}");
        }
        assert!(!text.contains("! Subagent cancelled ·"), "{text}");
        assert!(!text.contains("! Zeus lost ·"), "{text}");
        assert!(!text.contains("Ignored reason"), "{text}");
        assert!(!text.contains('\x1b'), "{text}");
        assert!(!text.contains('\u{202e}'), "{text}");

        let color_of = |needle: &str, glyph: &str| {
            let line = frame
                .lines
                .iter()
                .find(|line| line.text.contains(needle))
                .expect("notification row exists");
            crate::terminal::cells(line, frame.width)
                .into_iter()
                .find(|(_, ch)| ch == glyph)
                .and_then(|(style, _)| style.foreground_color)
        };
        assert_eq!(
            color_of("ses_unknown asked a question", "?"),
            Some(super::WARNING)
        );
        assert_eq!(color_of("Subagent cancelled", "!"), Some(super::WARNING));
        assert_eq!(color_of("Zeus lost", "!"), Some(super::ERROR));
        assert_eq!(color_of("Zeus reported progress", "↳"), Some(super::INFO));
        assert_eq!(color_of("ses_worker_1 question", "?"), Some(super::WARNING));
        assert_eq!(
            color_of("ses_worker_2 escalated", "!"),
            Some(super::WARNING)
        );
    }
}
