use std::{collections::HashMap, ops::Range, sync::OnceLock};

use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};

use crate::{
    presentation::ShellPalette,
    reasoning_markdown::{JsonSyntax, Style, json_fence_spans},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Role {
    Comment,
    Function,
    Keyword,
    Meta,
    Number,
    Property,
    String,
    Type,
}

fn scope_role(scope: Scope) -> Option<Role> {
    let name = scope.to_string();
    let is = |prefix: &str| {
        name.strip_prefix(prefix)
            .is_some_and(|tail| tail.is_empty() || tail.starts_with('.'))
    };
    Some(if is("comment") || is("markup.quote") {
        Role::Comment
    } else if is("entity.name.function") || is("support.function") || is("markup.heading") {
        Role::Function
    } else if is("entity.name.type")
        || is("support.type")
        || is("support.class")
        || is("markup.bold")
        || is("markup.italic")
        || is("variable.other.readwrite.shell")
    {
        Role::Type
    } else if is("keyword.operator") {
        return None;
    } else if is("keyword")
        || is("storage.type")
        || is("storage.modifier")
        || is("markup.list")
        || is("punctuation.definition.list")
    {
        Role::Keyword
    } else if is("meta.annotation")
        || is("meta.attribute")
        || is("meta.decorator")
        || is("punctuation.definition.fenced")
    {
        Role::Meta
    } else if is("constant.numeric") || is("constant.language") {
        Role::Number
    } else if is("variable.other.property")
        || is("markup.underline.link")
        || is("meta.link")
        || is("variable.parameter.option")
    {
        Role::Property
    } else if is("string") || is("markup.raw") {
        Role::String
    } else {
        return None;
    })
}

fn grammar_spans(language: &str, text: &str) -> Option<Vec<(Range<usize>, Role)>> {
    let name = match language {
        "Markdown" => "Markdown",
        "TypeScript" => "TypeScript",
        "JavaScript" => "JavaScript",
        "Rust" => "Rust",
        "Python" => "Python",
        "Bash" => "Bourne Again Shell (bash)",
        _ => return None,
    };
    // Use the same newline-aware grammar bundle as the Ratatui highlighter.
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    let syntaxes = SYNTAXES.get_or_init(two_face::syntax::extra_newlines);
    let syntax = syntaxes.find_syntax_by_name(name)?;
    let mut parser = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut roles = HashMap::new();
    let mut spans: Vec<(Range<usize>, Role)> = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let mut start = 0;
        let ops = parser.parse_line(line, syntaxes).ok()?;
        for (end, op) in ops
            .into_iter()
            .map(|(end, op)| (end, Some(op)))
            .chain([(line.len(), None)])
        {
            if end > start
                && let Some(role) = stack
                    .as_slice()
                    .iter()
                    .rev()
                    .find_map(|&scope| *roles.entry(scope).or_insert_with(|| scope_role(scope)))
            {
                let range = offset + start..offset + end;
                if let Some((previous, previous_role)) = spans.last_mut()
                    && *previous_role == role
                    && previous.end == range.start
                {
                    previous.end = range.end;
                } else {
                    spans.push((range, role));
                }
            }
            if let Some(op) = op {
                stack.apply(&op).ok()?;
            }
            start = end;
        }
        offset += line.len();
    }
    Some(spans)
}

pub(crate) fn styled_spans(
    language: &str,
    text: &str,
    palette: &ShellPalette,
) -> Vec<(Range<usize>, Style)> {
    let spans = if language == "JSON" {
        json_fence_spans(text)
            .into_iter()
            .filter_map(|(range, role)| {
                Some((
                    range,
                    match role? {
                        JsonSyntax::Comment => Role::Comment,
                        JsonSyntax::Property => Role::Property,
                        JsonSyntax::String => Role::String,
                        JsonSyntax::Number | JsonSyntax::Literal => Role::Number,
                    },
                ))
            })
            .collect()
    } else {
        grammar_spans(language, text).unwrap_or_default()
    };
    if spans.is_empty() {
        return Vec::new();
    }

    // TranscriptText splits selection colors within style spans, including plain ink.
    let mut styled = Vec::new();
    let mut end = 0;
    for (range, role) in spans {
        if end < range.start {
            styled.push((end..range.start, Style::default()));
        }
        end = range.end;
        let color = match role {
            Role::Comment => palette.code_comment,
            Role::Function => palette.code_function,
            Role::Keyword => palette.code_keyword,
            Role::Meta => palette.code_meta,
            Role::Number => palette.code_number,
            Role::Property => palette.code_property,
            Role::String => palette.code_string,
            Role::Type => palette.code_type,
        };
        styled.push((
            range,
            Style {
                color: Some(color),
                italic: role == Role::Comment,
                ..Default::default()
            },
        ));
    }
    if end < text.len() {
        styled.push((end..text.len(), Style::default()));
    }
    styled
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{presentation::shell_palette, reasoning_markdown::language_label};

    #[test]
    fn all_bun_fence_aliases_select_their_grammar_and_keep_utf8_ranges() {
        let palette = shell_palette("dark", true);
        let cases = [
            (
                &["md", "markdown"][..],
                "# Título\n\nUse `code`.",
                "Título",
                palette.code_function,
            ),
            (
                &["ts", "tsx", "typescript"],
                "const title = \"é😀\"\n",
                "const",
                palette.code_keyword,
            ),
            (
                &["js", "jsx", "javascript", "mjs", "cjs"],
                "const title = \"é😀\"\n",
                "const",
                palette.code_keyword,
            ),
            (
                &["rs", "rust"],
                "fn main() { let title = \"é😀\"; }\n",
                "\"é😀\"",
                palette.code_string,
            ),
            (
                &["py", "python"],
                "def title():\n    return \"é😀\"\n",
                "return",
                palette.code_keyword,
            ),
            (
                &["json", "jsonc"],
                "{\"title\": \"é😀\"}\n",
                "\"title\"",
                palette.code_property,
            ),
            (
                &["sh", "bash", "shell", "zsh"],
                "# é😀\nif true; then echo hi; fi\n",
                "then",
                palette.code_keyword,
            ),
        ];
        for (aliases, text, token, color) in cases {
            let at = text.find(token).unwrap();
            for alias in aliases {
                let label = language_label(&format!(" {} title=fixture ", alias.to_uppercase()));
                let spans = styled_spans(label, text, &palette);
                assert!(
                    spans.iter().any(|(range, style)| range.start <= at
                        && range.end >= at + token.len()
                        && style.color == Some(color)),
                    "{alias} {spans:?}"
                );
                for candidate in [
                    text,
                    &text[..text.char_indices().nth(2).unwrap().0],
                    "\"é😀",
                    "/* é😀",
                    "",
                ] {
                    let mut end = 0;
                    let spans = styled_spans(label, candidate, &palette);
                    for (range, _) in &spans {
                        assert!(range.start == end && range.start < range.end, "{alias}");
                        assert!(candidate.get(range.clone()).is_some(), "{alias}: {range:?}");
                        end = range.end;
                    }
                    if !spans.is_empty() {
                        assert_eq!(end, candidate.len(), "{alias}");
                    }
                }
            }
        }
    }

    #[test]
    fn unsupported_fences_stay_plain_even_when_the_grammar_bundle_supports_them() {
        let palette = shell_palette("dark", true);
        for info in [
            "",
            "text",
            "brainfuck",
            "cobol",
            "html",
            "css",
            "sql",
            "diff",
        ] {
            assert!(
                styled_spans(language_label(info), "const title = \"é😀\"\n", &palette).is_empty(),
                "{info}"
            );
        }
    }
}
