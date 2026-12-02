use crossterm::style::Color;
use std::sync::OnceLock;
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};
use tree_sitter::{Node, Parser, Query, QueryCursor, StreamingIterator as _, Tree};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Tone {
    Text,
    Warning,
    Error,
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
    (
        &["comment", "comment.documentation"],
        plain(COMMENT).italic(),
    ),
    (&["string", "character", "character.special"], plain(STRING)),
    (&["number", "boolean"], plain(NUMBER)),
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
    (&["keyword.function"], plain(FUNCTION)),
    (&["keyword"], plain(KEYWORD).italic()),
    (&["keyword.import"], plain(KEYWORD)),
    (
        &["operator", "keyword.operator", "punctuation.delimiter"],
        plain(OPERATOR),
    ),
    (
        &["variable", "variable.parameter", "function.call"],
        plain(VARIABLE),
    ),
    (&["variable.member", "function"], plain(FUNCTION)),
    (&["type", "module"], plain(TYPE)),
    (&["constant"], plain(NUMBER)),
    (&["punctuation", "punctuation.bracket"], plain(PUNCTUATION)),
    (
        &["variable.builtin", "type.builtin", "constant.builtin"],
        plain(Tone::Error),
    ),
    (&["string.escape", "string.regexp"], plain(KEYWORD)),
    (
        &["keyword.directive", "keyword.modifier", "keyword.exception"],
        plain(KEYWORD).italic(),
    ),
    (&["punctuation.special"], plain(OPERATOR)),
    (&["label"], plain(LINK_TEXT)),
    (&["spell"], plain(Tone::Text)),
    (&["attribute"], plain(Tone::Warning)),
];

struct Capture {
    start: usize,
    end: usize,
    name: &'static str,
}

type Span = (usize, usize, Style);

fn tone(tone: Tone) -> Color {
    let rgb = |value: u32| Color::Rgb {
        r: (value >> 16) as u8,
        g: (value >> 8) as u8,
        b: value as u8,
    };
    match tone {
        Tone::Text => rgb(0xf2f4f7),
        Tone::Warning => rgb(0xf0be62),
        Tone::Error => rgb(0xef7d84),
        Tone::Syntax(index) => crate::theme::semantic(index as u8),
    }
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

fn parse_rust(text: &str) -> Option<Parsed> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .ok()?;
    let units = text.encode_utf16().collect::<Vec<_>>();
    let tree = parser.parse_utf16_le(&units, None)?;
    let offsets = text
        .char_indices()
        .flat_map(|(at, ch)| std::iter::repeat_n(at, ch.len_utf16()))
        .chain([text.len()])
        .collect();
    Some(Parsed { tree, offsets })
}

fn matches(query: &'static Query, parsed: &Parsed, text: &str) -> Vec<Capture> {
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
            start,
            end,
            name: query.capture_names()[capture.index as usize],
        });
    }
    found
}

fn spans(text: &str, captures: &[Capture]) -> Vec<Span> {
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
            spans.push((at, offset, merge(captures, &active)));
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

fn merge(captures: &[Capture], active: &[usize]) -> Style {
    let mut groups = active
        .iter()
        .map(|index| (*index, &captures[*index]))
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

fn rust_lines(text: &str) -> Option<Lines> {
    static QUERY: OnceLock<Option<Query>> = OnceLock::new();
    let query = QUERY
        .get_or_init(|| {
            Query::new(
                &tree_sitter_rust::LANGUAGE.into(),
                include_str!("../queries/rust.scm"),
            )
            .ok()
        })
        .as_ref()?;
    let parsed = parse_rust(text)?;
    let captures = matches(query, &parsed, text);
    let mut lines = vec![Vec::new()];
    for (start, end, style) in spans(text, &captures) {
        for (index, piece) in text[start..end].split('\n').enumerate() {
            if index > 0 {
                lines.push(Vec::new());
            }
            if !piece.is_empty() {
                lines.last_mut()?.push((
                    piece.to_owned(),
                    Ink {
                        fg: tone(style.fg),
                        bg: style.bg.map(tone),
                        bold: style.bold,
                        italic: style.italic,
                        underline: style.underline,
                    },
                ));
            }
        }
    }
    Some(lines)
}

fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(two_face::syntax::extra_newlines)
}

fn syntax(filetype: &str) -> Option<&'static SyntaxReference> {
    let name = match filetype {
        "javascript" => "JavaScript",
        "typescript" | "typescriptreact" => "TypeScript",
        "python" => "Python",
        "rust" => "Rust",
        "bash" => "Bourne Again Shell (bash)",
        "json" => "JSON",
        "markdown" => "Markdown",
        other => other,
    };
    syntaxes()
        .find_syntax_by_name(name)
        .or_else(|| syntaxes().find_syntax_by_token(name))
}

pub(crate) fn fence(info: &str) -> Option<&'static str> {
    let token = info
        .split_whitespace()
        .next()?
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let token = token.rsplit('/').next().unwrap_or_default();
    let token = token.rsplit('.').next().unwrap_or_default();
    let name = match token {
        "ts" | "tsx" | "typescript" => "typescript",
        "js" | "jsx" | "javascript" => "javascript",
        "py" | "python" => "python",
        "rs" | "rust" => "rust",
        "sh" | "bash" | "bashrc" => "bash",
        "json" => "json",
        "md" | "markdown" => "markdown",
        "diff" | "text" | "" => return None,
        _ => {
            return syntaxes()
                .find_syntax_by_token(token)
                .map(|s| s.name.as_str());
        }
    };
    syntax(name).map(|_| name)
}

pub(crate) fn path(path: &str) -> Option<&'static str> {
    let base = path.rsplit('/').next().unwrap_or_default();
    let (_, ext) = base.rsplit_once('.')?;
    match ext {
        "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" | "mtsx" | "ctsx" | "ets" => {
            Some("typescript")
        }
        "rs" => Some("rust"),
        "py" => Some("python"),
        "json" => Some("json"),
        "md" | "markdown" => Some("markdown"),
        "sh" => None,
        _ => syntaxes()
            .find_syntax_by_extension(ext)
            .map(|s| s.name.as_str()),
    }
}

fn ink(stack: &ScopeStack, text: &str) -> Ink {
    let mut index = None;
    let mut italic = false;
    let mut bold = false;
    let json_key = stack
        .as_slice()
        .iter()
        .any(|scope| scope.to_string().starts_with("meta.mapping.key.json"));
    let numeric = stack
        .as_slice()
        .iter()
        .any(|scope| scope.to_string().starts_with("constant.numeric"));
    let json_constant = stack
        .as_slice()
        .iter()
        .any(|scope| scope.to_string() == "constant.language.json");
    let shell_for = stack
        .as_slice()
        .iter()
        .any(|scope| scope.to_string() == "meta.group.for.shell");
    let ts_call = stack
        .as_slice()
        .iter()
        .any(|scope| scope.to_string() == "meta.function-call.ts");
    let builtin_type = stack.as_slice().iter().any(|scope| {
        let name = scope.to_string();
        name.starts_with("support.type.primitive")
            || name == "storage.type.rust"
            || (name.starts_with("support.function.") && name.ends_with(".shell"))
    });
    for scope in stack.as_slice() {
        let name = scope.to_string();
        let candidate = if shell_for
            && (name == "meta.group.for.shell"
                || name == "keyword.operator.regexp.quantifier.shell")
        {
            Some(5)
        } else if json_key
            && (name.starts_with("string") || name.starts_with("punctuation.definition.string"))
        {
            Some(3)
        } else if name.starts_with("punctuation.definition.string")
            || name.starts_with("punctuation.definition.comment")
            || name == "punctuation.definition.parameter.shell"
            || (numeric && name.starts_with("punctuation.separator.decimal"))
        {
            None
        } else if name == "comment.block.documentation.python" {
            Some(4)
        } else if name.starts_with("comment") {
            italic = true;
            Some(0)
        } else if name.starts_with("storage.type.function") {
            Some(2)
        } else if name.starts_with("keyword.operator") {
            Some(7)
        } else if name.starts_with("keyword") || name.starts_with("storage") {
            Some(1)
        } else if (ts_call && (name == "entity.name.function.ts" || name == "support.function.ts"))
            || (name == "meta.generic-name.python" && index.is_none())
        {
            Some(3)
        } else if name.starts_with("entity.name.function")
            || name.starts_with("support.function")
            || name == "variable.other.property.ts"
            || name == "variable.function.python"
        {
            Some(2)
        } else if name.starts_with("variable.other.readwrite.alias")
            || name == "variable.other.readwrite.ts"
            || name == "variable.other.readwrite.shell"
            || name == "variable.other.readwrite.assignment.shell"
            || name == "string.unquoted.shell"
            || name == "variable.other.constant.ts"
            || name == "variable.other.object.ts"
        {
            Some(5)
        } else if name == "meta.function-call.arguments.shell" || name.starts_with("variable") {
            Some(3)
        } else if name.starts_with("string") {
            Some(4)
        } else if name.starts_with("constant.numeric") || name.starts_with("constant.language") {
            Some(5)
        } else if name.starts_with("entity.name.type")
            || name.starts_with("support.type")
            || name.starts_with("storage.type")
        {
            Some(6)
        } else if name == "punctuation.separator.annotation.return.python" {
            Some(7)
        } else if name.starts_with("punctuation.section.") && name.ends_with(".python")
            || name == "punctuation.separator.annotation.parameter.python"
            || name == "punctuation.accessor.dot.python"
        {
            None
        } else if name == "punctuation.definition.variable.shell"
            || name.starts_with("punctuation.separator")
            || name.starts_with("punctuation.accessor")
        {
            Some(7)
        } else if index == Some(9)
            && name.starts_with("punctuation")
            && text.bytes().all(|byte| byte == b'#')
        {
            // Markdown heading markers share the heading capture in the Bun renderer.
            None
        } else if name.starts_with("punctuation") || name == "meta.brace.round.ts" {
            Some(8)
        } else if name.starts_with("markup.heading") {
            bold = true;
            Some(9)
        } else if name.starts_with("markup.bold") {
            bold = true;
            Some(10)
        } else if name.starts_with("markup.italic") {
            italic = true;
            Some(11)
        } else if name.starts_with("markup.list") {
            Some(12)
        } else if name.starts_with("markup.quote") {
            Some(13)
        } else if name.starts_with("markup.raw") {
            Some(14)
        } else if name.starts_with("markup.underline.link") {
            Some(15)
        } else {
            None
        };
        if candidate.is_some() {
            index = candidate;
        }
    }
    Ink {
        fg: if builtin_type
            || (json_constant && text == "null")
            || stack.as_slice().iter().any(|scope| {
                let name = scope.to_string();
                name == "support.function.builtin.python"
                    || (name == "constant.language.python" && text == "None")
            }) {
            Color::Rgb {
                r: 239,
                g: 125,
                b: 132,
            }
        } else {
            index.map(crate::theme::semantic).unwrap_or(Color::Rgb {
                r: 242,
                g: 244,
                b: 247,
            })
        },
        bg: None,
        bold,
        italic,
        underline: false,
    }
}

pub(crate) fn lines(filetype: &str, text: &str, _theme: &str) -> Option<Lines> {
    if filetype == "rust" {
        return rust_lines(text);
    }
    let syntax = syntax(filetype)?;
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut output = Vec::new();
    for line in text.split_inclusive('\n') {
        let ops = state.parse_line(line, syntaxes()).ok()?;
        let mut row = Vec::new();
        let shebang = filetype == "bash" && output.is_empty() && line.starts_with("#!");
        let push = |row: &mut Vec<Run>, part: &str, stack: &ScopeStack| {
            if part.is_empty() {
                return;
            }
            let mut color = ink(stack, part);
            if shebang {
                color.fg = crate::theme::semantic(1);
                color.italic = false;
            }
            row.push((part.to_owned(), color));
        };
        let mut start = 0;
        for (at, op) in ops {
            if at > start {
                let part = line[start..at].trim_end_matches('\n');
                if !part.is_empty() {
                    push(&mut row, part, &stack);
                }
            }
            stack.apply(&op).ok()?;
            start = at;
        }
        let part = line[start..].trim_end_matches('\n');
        if !part.is_empty() {
            push(&mut row, part, &stack);
        }
        output.push(row);
    }
    if text.is_empty() || text.ends_with('\n') {
        output.push(Vec::new());
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_import_and_docstring_use_semantic_colors() {
        let rows = lines(
            "python",
            "import os\ndef load(path):\n    \"\"\"Read it.\"\"\"\n",
            "ycoding",
        )
        .unwrap();
        let ink =
            |row: usize, needle: &str| rows[row].iter().find(|(text, _)| text == needle).unwrap().1;
        assert_eq!(ink(0, "os").fg, crate::theme::semantic(3));
        assert_eq!(
            ink(1, "(").fg,
            Color::Rgb {
                r: 242,
                g: 244,
                b: 247
            }
        );
        assert_eq!(ink(2, "Read it.").fg, crate::theme::semantic(4));
    }

    #[test]
    fn multiline_syntax_and_unknown_language_preserve_text() {
        let source = "let value = \"first\nsecond\";\n";
        let lines = lines("rust", source, "ycoding").unwrap();
        assert_eq!(
            lines
                .iter()
                .map(|row| row.iter().map(|run| run.0.as_str()).collect::<String>())
                .collect::<Vec<_>>(),
            vec!["let value = \"first", "second\";", ""]
        );
        assert!(
            lines[1]
                .iter()
                .any(|(_, ink)| ink.fg == crate::theme::semantic(4))
        );
        assert!(fence("not-a-language").is_none());
    }

    #[test]
    fn json_boolean_null_and_decimal_keep_semantic_colors() {
        let source = "[true, null, 1.5]";
        let runs = lines("json", source, "ycoding").unwrap().remove(0);
        let cells = runs
            .iter()
            .flat_map(|(text, ink)| text.chars().map(move |ch| (ch, ink.fg)))
            .collect::<Vec<_>>();
        let colors = |start: usize, end: usize| {
            cells[start..end]
                .iter()
                .map(|(_, color)| *color)
                .collect::<Vec<_>>()
        };
        assert_eq!(colors(1, 5), vec![crate::theme::semantic(5); 4]);
        assert_eq!(
            colors(7, 11),
            vec![
                Color::Rgb {
                    r: 239,
                    g: 125,
                    b: 132
                };
                4
            ]
        );
        assert_eq!(colors(13, 16), vec![crate::theme::semantic(5); 3]);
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
            ("src/app.mtsx", Some("typescript")),
            ("src/app.ctsx", Some("typescript")),
            ("src/app.ets", Some("typescript")),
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
