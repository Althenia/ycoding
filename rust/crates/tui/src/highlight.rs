use crossterm::style::Color;
use std::{cell::RefCell, collections::HashMap, sync::OnceLock};
use tree_sitter::{Language, Node, Parser, Query, QueryCursor, StreamingIterator as _, Tree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ink {
    pub fg: Color,
    pub bg: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

pub(crate) type Run = (String, Ink);

pub(crate) type Lines = Vec<Vec<Run>>;

type Cache = HashMap<(String, String), Option<Vec<Span>>>;

struct Grammar {
    name: &'static str,
    aliases: &'static [&'static str],
    language: fn() -> Language,
    highlights: &'static str,
}

static GRAMMARS: [Grammar; 8] = [
    Grammar {
        name: "javascript",
        aliases: &["javascriptreact"],
        language: || tree_sitter_javascript::LANGUAGE.into(),
        highlights: include_str!("../queries/javascript.scm"),
    },
    Grammar {
        name: "typescript",
        aliases: &["typescriptreact"],
        language: || tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        highlights: include_str!("../queries/typescript.scm"),
    },
    Grammar {
        name: "markdown",
        aliases: &[],
        language: || tree_sitter_md::LANGUAGE.into(),
        highlights: include_str!("../queries/markdown.scm"),
    },
    Grammar {
        name: "markdown_inline",
        aliases: &[],
        language: || tree_sitter_md::INLINE_LANGUAGE.into(),
        highlights: include_str!("../queries/markdown_inline.scm"),
    },
    Grammar {
        name: "python",
        aliases: &[],
        language: || tree_sitter_python::LANGUAGE.into(),
        highlights: include_str!("../queries/python.scm"),
    },
    Grammar {
        name: "rust",
        aliases: &[],
        language: || tree_sitter_rust::LANGUAGE.into(),
        highlights: include_str!("../queries/rust.scm"),
    },
    Grammar {
        name: "bash",
        aliases: &[],
        language: || tree_sitter_bash::LANGUAGE.into(),
        highlights: include_str!("../queries/bash.scm"),
    },
    Grammar {
        name: "json",
        aliases: &[],
        language: || tree_sitter_json::LANGUAGE.into(),
        highlights: include_str!("../queries/json.scm"),
    },
];

const MARKDOWN_INJECTIONS: &str = include_str!("../queries/markdown-injections.scm");

const INFO_STRINGS: [(&str, &str); 10] = [
    ("javascript", "javascript"),
    ("js", "javascript"),
    ("jsx", "javascriptreact"),
    ("javascriptreact", "javascriptreact"),
    ("typescript", "typescript"),
    ("ts", "typescript"),
    ("tsx", "typescriptreact"),
    ("typescriptreact", "typescriptreact"),
    ("markdown", "markdown"),
    ("md", "markdown"),
];

const EXTENSIONS: [(&str, &str); 21] = [
    ("bash", "bash"),
    ("cjs", "javascript"),
    ("cts", "typescript"),
    ("ctsx", "typescriptreact"),
    ("js", "javascript"),
    ("json", "json"),
    ("jsx", "javascriptreact"),
    ("ksh", "bash"),
    ("markdown", "markdown"),
    ("md", "markdown"),
    ("mdown", "markdown"),
    ("mjs", "javascript"),
    ("mkd", "markdown"),
    ("mts", "typescript"),
    ("mtsx", "typescriptreact"),
    ("py", "python"),
    ("pyi", "python"),
    ("rs", "rust"),
    ("sh", "bash"),
    ("ts", "typescript"),
    ("tsx", "typescriptreact"),
];

const BASENAMES: [&str; 11] = [
    ".bash_aliases",
    ".bash_logout",
    ".bash_profile",
    ".bashrc",
    ".kshrc",
    ".profile",
    ".zlogin",
    ".zlogout",
    ".zprofile",
    ".zshenv",
    ".zshrc",
];

const PATHS: [(&str, &str); 16] = [
    (".cjs", "typescript"),
    (".ctsx", "typescript"),
    (".cts", "typescript"),
    (".ets", "typescript"),
    (".js", "typescript"),
    (".json", "json"),
    (".jsx", "typescript"),
    (".markdown", "markdown"),
    (".md", "markdown"),
    (".mjs", "typescript"),
    (".mts", "typescript"),
    (".mtsx", "typescript"),
    (".py", "python"),
    (".rs", "rust"),
    (".ts", "typescript"),
    (".tsx", "typescript"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Tone {
    Text,
    Accent,
    Warning,
    Agent,
    Error,
    Info,
    Success,
    Subdued,
    Background,
    Syntax(usize),
}

const COMMENT: Tone = Tone::Syntax(0);
const KEYWORD: Tone = Tone::Syntax(1);
const FUNCTION: Tone = Tone::Syntax(2);
const VARIABLE: Tone = Tone::Syntax(3);
const STRING: Tone = Tone::Syntax(4);
const NUMBER: Tone = Tone::Syntax(5);
const TYPE: Tone = Tone::Syntax(6);
const OPERATOR: Tone = Tone::Syntax(7);
const PUNCTUATION: Tone = Tone::Syntax(8);
const HEADING: Tone = Tone::Syntax(9);
const STRONG: Tone = Tone::Syntax(10);
const EMPHASIS: Tone = Tone::Syntax(11);
const LIST: Tone = Tone::Syntax(12);
const QUOTE: Tone = Tone::Syntax(13);
const CODE: Tone = Tone::Syntax(14);
const LINK: Tone = Tone::Syntax(15);
const LINK_TEXT: Tone = Tone::Syntax(16);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Style {
    fg: Tone,
    bg: Option<Tone>,
    bold: bool,
    italic: bool,
    underline: bool,
}

impl Style {
    const fn italic(self) -> Self {
        Self {
            italic: true,
            ..self
        }
    }

    const fn underline(self) -> Self {
        Self {
            underline: true,
            ..self
        }
    }
}

const fn plain(fg: Tone) -> Style {
    Style {
        fg,
        bg: None,
        bold: false,
        italic: false,
        underline: false,
    }
}

const fn bold(fg: Tone) -> Style {
    Style {
        bold: true,
        ..plain(fg)
    }
}

const DEFAULT: Style = plain(Tone::Text);

const RULES: &[(&[&str], Style)] = &[
    (&["default"], DEFAULT),
    (&["prompt"], plain(Tone::Accent)),
    (&["extmark.file"], bold(Tone::Warning)),
    (&["extmark.agent"], bold(Tone::Agent)),
    (&["extmark.skill"], bold(Tone::Accent)),
    (&["comment"], plain(COMMENT).italic()),
    (&["comment.documentation"], plain(COMMENT).italic()),
    (&["string", "symbol"], plain(STRING)),
    (&["number", "boolean"], plain(NUMBER)),
    (&["character.special"], plain(STRING)),
    (
        &[
            "keyword.return",
            "keyword.conditional",
            "keyword.repeat",
            "keyword.coroutine",
        ],
        plain(KEYWORD).italic(),
    ),
    (&["keyword.type"], bold(TYPE).italic()),
    (&["keyword.function", "function.method"], plain(FUNCTION)),
    (&["keyword"], plain(KEYWORD).italic()),
    (&["keyword.import"], plain(KEYWORD)),
    (
        &["operator", "keyword.operator", "punctuation.delimiter"],
        plain(OPERATOR),
    ),
    (&["keyword.conditional.ternary"], plain(OPERATOR)),
    (
        &[
            "variable",
            "variable.parameter",
            "function.method.call",
            "function.call",
        ],
        plain(VARIABLE),
    ),
    (
        &["variable.member", "function", "constructor"],
        plain(FUNCTION),
    ),
    (&["type", "module"], plain(TYPE)),
    (&["constant"], plain(NUMBER)),
    (&["property"], plain(VARIABLE)),
    (&["class"], plain(TYPE)),
    (&["parameter"], plain(VARIABLE)),
    (&["punctuation", "punctuation.bracket"], plain(PUNCTUATION)),
    (
        &[
            "variable.builtin",
            "type.builtin",
            "function.builtin",
            "module.builtin",
            "constant.builtin",
        ],
        plain(Tone::Error),
    ),
    (&["variable.super"], plain(Tone::Error)),
    (&["string.escape", "string.regexp"], plain(KEYWORD)),
    (&["keyword.directive"], plain(KEYWORD).italic()),
    (&["punctuation.special"], plain(OPERATOR)),
    (&["keyword.modifier"], plain(KEYWORD).italic()),
    (&["keyword.exception"], plain(KEYWORD).italic()),
    (&["markup.heading"], bold(HEADING)),
    (&["markup.heading.1"], bold(HEADING).underline()),
    (
        &[
            "markup.heading.2",
            "markup.heading.3",
            "markup.heading.4",
            "markup.heading.5",
            "markup.heading.6",
        ],
        bold(HEADING),
    ),
    (&["markup.bold", "markup.strong"], bold(STRONG)),
    (&["markup.italic"], plain(EMPHASIS).italic()),
    (&["markup.list"], plain(LIST)),
    (&["markup.quote"], plain(QUOTE).italic()),
    (&["markup.raw", "markup.raw.block"], plain(CODE)),
    (
        &["markup.raw.inline"],
        Style {
            bg: Some(Tone::Background),
            ..plain(CODE)
        },
    ),
    (&["markup.link"], plain(LINK).underline()),
    (&["markup.link.label"], plain(LINK_TEXT).underline()),
    (&["markup.link.url"], plain(LINK).underline()),
    (&["label"], plain(LINK_TEXT)),
    (&["spell", "nospell"], plain(Tone::Text)),
    (
        &["string.special", "string.special.url"],
        plain(LINK).underline(),
    ),
    (&["character"], plain(STRING)),
    (&["float"], plain(NUMBER)),
    (&["comment.error"], bold(Tone::Error).italic()),
    (&["comment.warning"], bold(Tone::Warning).italic()),
    (&["comment.todo", "comment.note"], bold(Tone::Info).italic()),
    (&["namespace"], plain(TYPE)),
    (&["field"], plain(VARIABLE)),
    (&["type.definition"], bold(TYPE)),
    (&["keyword.export"], plain(KEYWORD)),
    (&["attribute", "annotation"], plain(Tone::Warning)),
    (&["tag"], plain(Tone::Error)),
    (&["tag.attribute"], plain(KEYWORD)),
    (&["tag.delimiter"], plain(OPERATOR)),
    (&["markup.strikethrough"], plain(Tone::Subdued)),
    (&["markup.underline"], plain(Tone::Text).underline()),
    (&["markup.list.checked"], plain(Tone::Success)),
    (&["markup.list.unchecked"], plain(Tone::Subdued)),
    (&["error"], bold(Tone::Error)),
    (&["warning"], bold(Tone::Warning)),
    (&["info"], plain(Tone::Info)),
    (&["debug"], plain(Tone::Subdued)),
];

struct Capture {
    start: usize,
    end: usize,
    name: &'static str,
    injection: bool,
    container: bool,
}

type Span = (usize, usize, Style);

pub(crate) fn fence(info: &str) -> Option<&'static str> {
    let token = info.split_whitespace().next()?;
    let lower = token.to_lowercase();
    if BASENAMES.contains(&lower.as_str()) {
        return grammar("bash").map(|grammar| grammar.name);
    }
    let normalized = token
        .trim()
        .strip_prefix('.')
        .unwrap_or(token.trim())
        .to_lowercase();
    if normalized.is_empty() {
        return None;
    }
    let base = normalized
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_owned();
    let filetype = if BASENAMES.contains(&base.as_str()) {
        "bash".to_owned()
    } else {
        base.rsplit_once('.')
            .and_then(|(_, extension)| extension_filetype(extension))
            .or_else(|| extension_filetype(&normalized))
            .map_or(normalized, str::to_owned)
    };
    grammar(&filetype).map(|grammar| grammar.name)
}

pub(crate) fn path(path: &str) -> Option<&'static str> {
    let base = path.rsplit('/').next().unwrap_or_default();
    let extension = base.rfind('.').filter(|at| *at > 0).map(|at| &base[at..])?;
    PATHS
        .iter()
        .find(|(item, _)| *item == extension)
        .map(|(_, filetype)| *filetype)
}

pub(crate) fn lines(filetype: &str, text: &str, theme: &str) -> Option<Lines> {
    let spans = cached(filetype, text)?;
    let palette = crate::theme::syntax(theme);
    let ink = |style: Style| Ink {
        fg: tone(style.fg, theme, &palette),
        bg: style.bg.map(|bg| tone(bg, theme, &palette)),
        bold: style.bold,
        italic: style.italic,
        underline: style.underline,
    };
    let mut lines = vec![Vec::new()];
    for (start, end, style) in spans {
        for (index, piece) in text[start..end].split('\n').enumerate() {
            if index > 0 {
                lines.push(Vec::new());
            }
            if !piece.is_empty()
                && let Some(line) = lines.last_mut()
            {
                line.push((piece.to_owned(), ink(style)));
            }
        }
    }
    Some(lines)
}

fn cached(filetype: &str, text: &str) -> Option<Vec<Span>> {
    thread_local! {
        static CACHE: RefCell<Cache> = RefCell::new(HashMap::new());
    }
    let key = (filetype.to_owned(), text.to_owned());
    if let Some(hit) = CACHE.with(|cache| cache.borrow().get(&key).cloned()) {
        return hit;
    }
    let spans = grammar(filetype).and_then(|grammar| {
        let captures = captures(grammar, text);
        (!captures.is_empty()).then(|| spans(text, &captures))
    });
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(key, spans.clone());
    });
    spans
}

fn tone(tone: Tone, theme: &str, palette: &[Color; 17]) -> Color {
    let rgb = |value: u32| Color::Rgb {
        r: (value >> 16) as u8,
        g: (value >> 8) as u8,
        b: value as u8,
    };
    match tone {
        Tone::Text => rgb(0xf2f4f7),
        Tone::Accent | Tone::Success => rgb(0x67d7a4),
        Tone::Warning => rgb(0xf0be62),
        Tone::Agent => rgb(0x5c9cf5),
        Tone::Error => rgb(0xef7d84),
        Tone::Info => rgb(0x79b8ff),
        Tone::Subdued => rgb(0x98a2b3),
        Tone::Background => rgb(0x15181d),
        Tone::Syntax(index) => crate::theme::source(theme, palette[index]),
    }
}

fn extension_filetype(extension: &str) -> Option<&'static str> {
    EXTENSIONS
        .iter()
        .find(|(item, _)| *item == extension)
        .map(|(_, filetype)| *filetype)
}

fn grammar(filetype: &str) -> Option<&'static Grammar> {
    GRAMMARS
        .iter()
        .find(|grammar| grammar.name == filetype || grammar.aliases.contains(&filetype))
}

fn query(grammar: &'static Grammar) -> Option<&'static Query> {
    static QUERIES: [OnceLock<Option<Query>>; GRAMMARS.len()] =
        [const { OnceLock::new() }; GRAMMARS.len()];
    let index = GRAMMARS
        .iter()
        .position(|item| std::ptr::eq(item, grammar))?;
    QUERIES[index]
        .get_or_init(|| Query::new(&(grammar.language)(), grammar.highlights).ok())
        .as_ref()
}

fn injections(grammar: &Grammar) -> Option<&'static Query> {
    static QUERY: OnceLock<Option<Query>> = OnceLock::new();
    if grammar.name != "markdown" {
        return None;
    }
    QUERY
        .get_or_init(|| Query::new(&(grammar.language)(), MARKDOWN_INJECTIONS).ok())
        .as_ref()
}

struct Parsed {
    tree: Tree,
    offsets: Vec<usize>,
}

impl Parsed {
    fn range(&self, node: Node) -> (usize, usize) {
        (
            self.offsets[node.start_byte() / 2],
            self.offsets[node.end_byte() / 2],
        )
    }
}

fn parse(grammar: &Grammar, text: &str) -> Option<Parsed> {
    let mut parser = Parser::new();
    parser.set_language(&(grammar.language)()).ok()?;
    let units = text.encode_utf16().collect::<Vec<_>>();
    let tree = parser.parse_utf16_le(&units, None)?;
    let offsets = text
        .char_indices()
        .flat_map(|(at, ch)| std::iter::repeat_n(at, ch.len_utf16()))
        .chain([text.len()])
        .collect();
    Some(Parsed { tree, offsets })
}

fn captures(grammar: &'static Grammar, text: &str) -> Vec<Capture> {
    let (Some(query), Some(parsed)) = (query(grammar), parse(grammar, text)) else {
        return Vec::new();
    };
    let mut found = matches(query, &parsed, text, 0);
    let ranges = injected(grammar, &parsed, text, &mut found);
    for capture in &mut found {
        for (start, end) in &ranges {
            if capture.start >= *start && capture.end <= *end {
                capture.injection = true;
                break;
            }
            if capture.start <= *start && capture.end >= *end {
                capture.container = true;
                break;
            }
        }
    }
    found.sort_by_key(|capture| capture.start);
    found
}

fn matches(query: &'static Query, parsed: &Parsed, text: &str, offset: usize) -> Vec<Capture> {
    let mut cursor = QueryCursor::new();
    let source = |node: Node| {
        let (start, end) = parsed.range(node);
        std::iter::once(&text.as_bytes()[start..end])
    };
    let mut items = cursor.captures(query, parsed.tree.root_node(), source);
    let mut found = Vec::new();
    while let Some((item, index)) = items.next() {
        let capture = item.captures[*index];
        let (start, end) = parsed.range(capture.node);
        found.push(Capture {
            start: start + offset,
            end: end + offset,
            name: query.capture_names()[capture.index as usize],
            injection: false,
            container: false,
        });
    }
    found
}

fn injected(
    grammar: &Grammar,
    parsed: &Parsed,
    text: &str,
    found: &mut Vec<Capture>,
) -> Vec<(usize, usize)> {
    let Some(query) = injections(grammar) else {
        return Vec::new();
    };
    let mut groups: Vec<(String, Vec<(usize, usize)>)> = Vec::new();
    let mut cursor = QueryCursor::new();
    let source = |node: Node| {
        let (start, end) = parsed.range(node);
        std::iter::once(&text.as_bytes()[start..end])
    };
    let mut items = cursor.captures(query, parsed.tree.root_node(), source);
    while let Some((item, index)) = items.next() {
        let capture = item.captures[*index];
        if !query.capture_names()[capture.index as usize].contains("injection") {
            continue;
        }
        let Some(target) = target(capture.node, parsed, text) else {
            continue;
        };
        let range = parsed.range(capture.node);
        match groups.iter_mut().find(|(language, _)| *language == target) {
            Some((_, ranges)) => ranges.push(range),
            None => groups.push((target, vec![range])),
        }
    }
    let mut ranges = Vec::new();
    for (language, nodes) in groups {
        let Some(injected) = self::grammar(&language) else {
            continue;
        };
        let Some(query) = self::query(injected) else {
            continue;
        };
        for (start, end) in nodes {
            ranges.push((start, end));
            let source = &text[start..end];
            if let Some(parsed) = parse(injected, source) {
                found.extend(matches(query, &parsed, source, start));
            }
        }
    }
    ranges
}

fn target(node: Node, parsed: &Parsed, text: &str) -> Option<String> {
    match node.kind() {
        "inline" | "pipe_table_cell" => Some("markdown_inline".to_owned()),
        "code_fence_content" => {
            let parent = node.parent()?;
            let mut cursor = parent.walk();
            let info = parent
                .children(&mut cursor)
                .find(|child| child.kind() == "info_string")?;
            let mut cursor = info.walk();
            let language = info
                .children(&mut cursor)
                .find(|child| child.kind() == "language")?;
            let (start, end) = parsed.range(language);
            let name = &text[start..end];
            Some(
                INFO_STRINGS
                    .iter()
                    .find(|(item, _)| *item == name)
                    .map_or(name, |(_, filetype)| *filetype)
                    .to_owned(),
            )
        }
        _ => None,
    }
}

fn spans(text: &str, captures: &[Capture]) -> Vec<Span> {
    let containers = captures
        .iter()
        .filter(|capture| capture.container && capture.start != capture.end)
        .map(|capture| (capture.start, capture.end))
        .collect::<Vec<_>>();
    let mut bounds = captures
        .iter()
        .enumerate()
        .filter(|(_, capture)| capture.start != capture.end)
        .flat_map(|(index, capture)| [(capture.start, true, index), (capture.end, false, index)])
        .collect::<Vec<_>>();
    bounds.sort_by_key(|(offset, start, _)| (*offset, *start));
    let mut spans = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    let mut at = 0;
    for (offset, start, index) in bounds {
        if at < offset {
            let inside = containers.iter().any(|(from, to)| at >= *from && at < *to);
            spans.push((at, offset, merge(captures, &active, inside)));
        }
        if start {
            active.push(index);
        } else {
            active.retain(|item| *item != index);
        }
        at = offset;
    }
    if at < text.len() {
        spans.push((at, text.len(), DEFAULT));
    }
    spans
}

fn merge(captures: &[Capture], active: &[usize], inside: bool) -> Style {
    let mut groups = active
        .iter()
        .map(|index| (*index, &captures[*index]))
        .filter(|(_, capture)| {
            !(inside && !capture.injection && capture.name == "markup.raw.block")
        })
        .collect::<Vec<_>>();
    groups.sort_by_key(|(index, capture)| (capture.name.split('.').count(), *index));
    let styles = groups
        .iter()
        .filter_map(|(_, capture)| {
            rule(capture.name).or_else(|| {
                capture
                    .name
                    .split_once('.')
                    .and_then(|(base, _)| rule(base))
            })
        })
        .collect::<Vec<_>>();
    if styles.is_empty() {
        return DEFAULT;
    }
    styles.iter().fold(DEFAULT, |merged, style| Style {
        fg: style.fg,
        bg: style.bg.or(merged.bg),
        bold: merged.bold || style.bold,
        italic: merged.italic || style.italic,
        underline: merged.underline || style.underline,
    })
}

fn rule(name: &str) -> Option<Style> {
    RULES
        .iter()
        .rev()
        .find(|(scopes, _)| scopes.contains(&name))
        .map(|(_, style)| *style)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_query_compiles_against_its_grammar() {
        for grammar in &GRAMMARS {
            assert!(query(grammar).is_some(), "{}", grammar.name);
        }
        assert!(injections(&GRAMMARS[2]).is_some());
    }

    #[test]
    fn fences_and_paths_resolve_like_bun() {
        for (info, expected) in [
            ("ts", Some("typescript")),
            ("tsx", Some("typescript")),
            ("TypeScript", Some("typescript")),
            ("js title=x", Some("javascript")),
            ("rust", Some("rust")),
            ("rs", Some("rust")),
            ("py", Some("python")),
            ("python", Some("python")),
            ("sh", Some("bash")),
            (".bashrc", Some("bash")),
            ("src/main.rs", Some("rust")),
            ("json", Some("json")),
            ("md", Some("markdown")),
            ("diff", None),
            ("text", None),
            ("", None),
        ] {
            assert_eq!(fence(info), expected, "{info}");
        }
        for (file, expected) in [
            ("src/app.ts", Some("typescript")),
            ("src/app.jsx", Some("typescript")),
            ("README.md", Some("markdown")),
            ("tools/load.py", Some("python")),
            ("src/cache.rs", Some("rust")),
            ("run.sh", None),
            (".bashrc", None),
            ("Makefile", None),
        ] {
            assert_eq!(path(file), expected, "{file}");
        }
    }
}
