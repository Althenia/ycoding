use super::position::{Encoding, from_lsp_column};
use super::uri::uri_to_path;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

const MAX_TEXT: usize = 64 * 1024;
const MAX_MESSAGE: usize = 400;
const MAX_DEPTH: usize = 64;

const SYMBOL_KINDS: [&str; 26] = [
    "File",
    "Module",
    "Namespace",
    "Package",
    "Class",
    "Method",
    "Property",
    "Field",
    "Constructor",
    "Enum",
    "Interface",
    "Function",
    "Variable",
    "Constant",
    "String",
    "Number",
    "Boolean",
    "Array",
    "Object",
    "Key",
    "Null",
    "EnumMember",
    "Struct",
    "Event",
    "Operator",
    "TypeParameter",
];

const SEVERITIES: [&str; 4] = ["error", "warning", "info", "hint"];

pub trait Source {
    fn line(&self, path: &Path, line: u32) -> Option<String>;
    fn display(&self, path: &Path) -> String;
}

#[derive(Clone, Debug)]
pub struct Rendered {
    pub text: String,
    pub structured: Value,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub encoding: Encoding,
    pub limit: usize,
    pub windows: bool,
}

type Pos = (u32, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Span {
    line: u32,
    column: u32,
    end_line: u32,
    end_column: u32,
}

fn num(value: &Value, key: &str) -> Option<u32> {
    value.get(key)?.as_u64().and_then(|n| u32::try_from(n).ok())
}

fn range(value: &Value) -> Option<(Pos, Pos)> {
    let pos = |key: &str| {
        let p = value.get(key)?;
        Some((num(p, "line")?, num(p, "character")?))
    };
    Some((pos("start")?, pos("end")?))
}

fn span(source: &dyn Source, path: Option<&Path>, r: (Pos, Pos), enc: Encoding) -> Span {
    let column = |(line, col): Pos| {
        path.and_then(|p| source.line(p, line))
            .map_or(col, |text| from_lsp_column(&text, col, enc))
            .saturating_add(1)
    };
    Span {
        line: r.0.0.saturating_add(1),
        column: column(r.0),
        end_line: r.1.0.saturating_add(1),
        end_column: column(r.1),
    }
}

fn span_json(path: Option<String>, s: Span) -> Map<String, Value> {
    let mut map = Map::new();
    if let Some(path) = path {
        map.insert("path".into(), json!(path));
    }
    map.insert("line".into(), json!(s.line));
    map.insert("column".into(), json!(s.column));
    map.insert("endLine".into(), json!(s.end_line));
    map.insert("endColumn".into(), json!(s.end_column));
    map
}

fn as_items(result: &Value) -> Vec<&Value> {
    match result {
        Value::Null => Vec::new(),
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    }
}

fn kind_name(kind: u32) -> &'static str {
    kind.checked_sub(1)
        .and_then(|i| SYMBOL_KINDS.get(i as usize))
        .copied()
        .unwrap_or("Unknown")
}

fn cap(mut text: String) -> (String, bool) {
    if text.len() <= MAX_TEXT {
        return (text, false);
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    if let Some(newline) = text.rfind('\n') {
        text.truncate(newline);
    }
    text.push_str("\n[truncated]");
    (text, true)
}

fn build(
    header: Option<String>,
    entries: Vec<(String, Value)>,
    skipped: usize,
    limit: usize,
    extra: Vec<(&str, Value)>,
    empty: &str,
) -> Rendered {
    let mut truncated = entries.len() > limit;
    let mut text = header.unwrap_or_default();
    let mut shown = Vec::new();
    for (line, value) in entries.into_iter().take(limit) {
        if text.len() + line.len() + 1 > MAX_TEXT {
            truncated = true;
            break;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line);
        shown.push(value);
    }
    if shown.is_empty() && !truncated {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(empty);
    }
    if truncated {
        text.push_str(&format!("\n[truncated: showing {} items]", shown.len()));
    }
    let mut structured = Map::new();
    structured.insert("items".into(), Value::Array(shown));
    structured.insert("skipped".into(), json!(skipped));
    structured.insert("truncated".into(), json!(truncated));
    for (key, value) in extra {
        structured.insert(key.into(), value);
    }
    Rendered {
        text,
        structured: Value::Object(structured),
        truncated,
    }
}

/// Items: `{path, line, column, endLine, endColumn}` (1-based, character columns),
/// deduplicated and sorted by path then position. Extra fields: `skipped`, `truncated`.
pub fn locations(result: &Value, source: &dyn Source, options: &Options) -> Rendered {
    let mut skipped = 0;
    let mut found: Vec<(PathBuf, Span)> = Vec::new();
    for item in as_items(result) {
        let parsed = (|| {
            let (uri, r) = match item.get("targetUri") {
                Some(uri) => (
                    uri,
                    item.get("targetSelectionRange")
                        .or_else(|| item.get("targetRange"))?,
                ),
                None => (item.get("uri")?, item.get("range")?),
            };
            let path = uri_to_path(uri.as_str()?, options.windows)?;
            let s = span(source, Some(&path), range(r)?, options.encoding);
            Some((path, s))
        })();
        match parsed {
            Some(found_item) => found.push(found_item),
            None => skipped += 1,
        }
    }
    found.sort();
    found.dedup();
    let entries = found
        .iter()
        .map(|(path, s)| {
            let display = source.display(path);
            (
                format!("{display}:{}:{}", s.line, s.column),
                Value::Object(span_json(Some(display), *s)),
            )
        })
        .collect();
    build(
        None,
        entries,
        skipped,
        options.limit,
        vec![],
        "No locations found.",
    )
}

fn marked(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Object(map) => {
            let text = map.get("value")?.as_str()?;
            match map.get("language").and_then(Value::as_str) {
                Some(language) => Some(format!("```{language}\n{text}\n```")),
                None => Some(text.to_string()),
            }
        }
        _ => None,
    }
}

/// Structured: `{contents: string}`. Markdown is passed through unchanged.
pub fn hover(result: &Value) -> Rendered {
    let contents = result.get("contents").unwrap_or(&Value::Null);
    let parts: Vec<String> = as_items(contents)
        .into_iter()
        .filter_map(marked)
        .filter(|text| !text.trim().is_empty())
        .collect();
    let (text, truncated) = if parts.is_empty() {
        ("No hover information.".to_string(), false)
    } else {
        cap(parts.join("\n\n"))
    };
    Rendered {
        structured: json!({"contents": text, "truncated": truncated}),
        text,
        truncated,
    }
}

fn symbol_entry(
    node: &Value,
    depth: usize,
    default_path: Option<&Path>,
    source: &dyn Source,
    options: &Options,
) -> Option<(String, Value)> {
    let name = node.get("name")?.as_str()?;
    let kind = kind_name(num(node, "kind")?);
    let (path, found) = match node.get("location") {
        Some(location) => {
            let path = uri_to_path(location.get("uri")?.as_str()?, options.windows)?;
            let found = location
                .get("range")
                .and_then(range)
                .map(|r| span(source, Some(&path), r, options.encoding));
            (path, found)
        }
        None => {
            let path = default_path?.to_path_buf();
            let r = node
                .get("selectionRange")
                .or_else(|| node.get("range"))
                .and_then(range)?;
            let found = span(source, Some(&path), r, options.encoding);
            (path, Some(found))
        }
    };
    let display = source.display(&path);
    let detail = node.get("detail").and_then(Value::as_str);
    let container = node.get("containerName").and_then(Value::as_str);
    let place = match (default_path.is_none(), found) {
        (true, Some(s)) => format!(" {display}:{}:{}", s.line, s.column),
        (true, None) => format!(" {display}"),
        (false, Some(s)) => format!(" {}:{}", s.line, s.column),
        (false, None) => String::new(),
    };
    let text = format!(
        "{}{kind} {name}{}{}{place}",
        "  ".repeat(depth),
        detail.map(|d| format!(" — {d}")).unwrap_or_default(),
        container.map(|c| format!(" (in {c})")).unwrap_or_default(),
    );
    let mut map = found.map_or_else(Map::new, |s| span_json(None, s));
    map.insert("path".into(), json!(display));
    map.insert("name".into(), json!(name));
    map.insert("kind".into(), json!(kind));
    map.insert("detail".into(), json!(detail));
    map.insert("containerName".into(), json!(container));
    map.insert("depth".into(), json!(depth));
    Some((text, Value::Object(map)))
}

fn walk(
    node: &Value,
    depth: usize,
    path: &Path,
    source: &dyn Source,
    options: &Options,
    out: &mut Vec<(String, Value)>,
    skipped: &mut usize,
) {
    if depth > MAX_DEPTH {
        *skipped += 1;
        return;
    }
    match symbol_entry(node, depth, Some(path), source, options) {
        Some(entry) => out.push(entry),
        None => {
            *skipped += 1;
            return;
        }
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            walk(child, depth + 1, path, source, options, out, skipped);
        }
    }
}

/// Flattened pre-order items: `{path, name, kind, detail, containerName, depth, line, column, endLine, endColumn}`.
pub fn document_symbols(
    result: &Value,
    source: &dyn Source,
    path: &Path,
    options: &Options,
) -> Rendered {
    let mut entries = Vec::new();
    let mut skipped = 0;
    for node in as_items(result) {
        walk(node, 0, path, source, options, &mut entries, &mut skipped);
    }
    build(
        None,
        entries,
        skipped,
        options.limit,
        vec![],
        "No symbols found.",
    )
}

/// Items: `{path, name, kind, detail, containerName, depth, line?, column?, endLine?, endColumn?}`; position fields are absent when the server gave no range.
pub fn workspace_symbols(result: &Value, source: &dyn Source, options: &Options) -> Rendered {
    let mut entries = Vec::new();
    let mut skipped = 0;
    for node in as_items(result) {
        match symbol_entry(node, 0, None, source, options) {
            Some(entry) => entries.push(entry),
            None => skipped += 1,
        }
    }
    build(
        None,
        entries,
        skipped,
        options.limit,
        vec![],
        "No symbols found.",
    )
}

/// Items: `{name, kind, detail, path, line, column, endLine, endColumn, calls: [{line, column, endLine, endColumn}]}`.
/// Outgoing call-site columns are raw server units plus one because the calling file is not known.
pub fn call_items(
    result: &Value,
    outgoing: bool,
    source: &dyn Source,
    options: &Options,
) -> Rendered {
    let mut entries = Vec::new();
    let mut skipped = 0;
    for call in as_items(result) {
        let parsed = (|| {
            let item = call.get(if outgoing { "to" } else { "from" })?;
            let name = item.get("name")?.as_str()?;
            let kind = kind_name(num(item, "kind")?);
            let path = uri_to_path(item.get("uri")?.as_str()?, options.windows)?;
            let r = item
                .get("selectionRange")
                .or_else(|| item.get("range"))
                .and_then(range)?;
            let s = span(source, Some(&path), r, options.encoding);
            let call_path = (!outgoing).then_some(path.as_path());
            let calls: Vec<Span> = call
                .get("fromRanges")
                .and_then(Value::as_array)
                .map(|ranges| {
                    ranges
                        .iter()
                        .filter_map(range)
                        .map(|r| span(source, call_path, r, options.encoding))
                        .collect()
                })
                .unwrap_or_default();
            Some((
                name,
                kind,
                item.get("detail").and_then(Value::as_str),
                path,
                s,
                calls,
            ))
        })();
        let Some((name, kind, detail, path, s, calls)) = parsed else {
            skipped += 1;
            continue;
        };
        let display = source.display(&path);
        let mut text = format!("{name} ({kind}) {display}:{}:{}", s.line, s.column);
        for c in &calls {
            text.push_str(&format!("\n  call at {}:{}", c.line, c.column));
        }
        let mut map = span_json(Some(display), s);
        map.insert("name".into(), json!(name));
        map.insert("kind".into(), json!(kind));
        map.insert("detail".into(), json!(detail));
        map.insert(
            "calls".into(),
            Value::Array(
                calls
                    .into_iter()
                    .map(|c| Value::Object(span_json(None, c)))
                    .collect(),
            ),
        );
        entries.push((text, Value::Object(map)));
    }
    build(
        None,
        entries,
        skipped,
        options.limit,
        vec![],
        "No calls found.",
    )
}

/// Items sorted by file, severity, line, column: `{path, line, column, endLine, endColumn, severity, code, source, message}`.
/// Extra field `counts: {errors, warnings, info, hints}` covers all diagnostics before truncation.
pub fn diagnostics(
    items: &[(PathBuf, Vec<Value>)],
    source: &dyn Source,
    options: &Options,
) -> Rendered {
    let mut skipped = 0;
    let mut found = Vec::new();
    let mut counts = [0usize; 4];
    for (path, list) in items {
        let display = source.display(path);
        for diagnostic in list {
            let parsed = (|| {
                let r = range(diagnostic.get("range")?)?;
                let message = diagnostic.get("message")?.as_str()?;
                Some((span(source, Some(path), r, options.encoding), message))
            })();
            let Some((s, message)) = parsed else {
                skipped += 1;
                continue;
            };
            let severity = num(diagnostic, "severity")
                .filter(|n| (1..=4).contains(n))
                .map_or(0, |n| n as usize - 1);
            counts[severity] += 1;
            let code = match diagnostic.get("code") {
                Some(Value::String(code)) => Some(code.clone()),
                Some(Value::Number(code)) => Some(code.to_string()),
                _ => None,
            };
            let origin = diagnostic.get("source").and_then(Value::as_str);
            let first: String = message
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(MAX_MESSAGE)
                .collect();
            found.push((display.clone(), severity, s, code, origin, first));
        }
    }
    found.sort_by(|a, b| (&a.0, a.1, a.2).cmp(&(&b.0, b.1, b.2)));
    let entries = found
        .into_iter()
        .map(|(display, severity, s, code, origin, message)| {
            let text = format!(
                "{display}:{}:{} {}{}{}: {message}",
                s.line,
                s.column,
                SEVERITIES[severity],
                code.as_ref().map(|c| format!("[{c}]")).unwrap_or_default(),
                origin.map(|o| format!(" ({o})")).unwrap_or_default(),
            );
            let mut map = span_json(Some(display), s);
            map.insert("severity".into(), json!(SEVERITIES[severity]));
            map.insert("code".into(), json!(code));
            map.insert("source".into(), json!(origin));
            map.insert("message".into(), json!(message));
            (text, Value::Object(map))
        })
        .collect();
    build(
        Some(format!("{} errors, {} warnings", counts[0], counts[1])),
        entries,
        skipped,
        options.limit,
        vec![(
            "counts",
            json!({"errors": counts[0], "warnings": counts[1], "info": counts[2], "hints": counts[3]}),
        )],
        "No diagnostics.",
    )
}

/// Items: `{index, kind, title, preferred, disabled}` where `index` is the 1-based position in the server array
/// and `disabled` is the reason string or null. A bare Command has kind `command`.
pub fn code_actions(result: &Value) -> Rendered {
    let mut entries = Vec::new();
    let mut skipped = 0;
    for (position, action) in as_items(result).into_iter().enumerate() {
        let Some(title) = action.get("title").and_then(Value::as_str) else {
            skipped += 1;
            continue;
        };
        let index = position + 1;
        let bare = action.get("command").is_some_and(Value::is_string);
        let kind = if bare {
            "command"
        } else {
            action
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("action")
        };
        let preferred = action
            .get("isPreferred")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let disabled = action.get("disabled").map(|d| {
            d.get("reason")
                .and_then(Value::as_str)
                .unwrap_or("disabled")
        });
        let text = format!(
            "{index}. [{kind}] {title}{}{}",
            if preferred { " (preferred)" } else { "" },
            disabled
                .map(|r| format!(" (disabled: {r})"))
                .unwrap_or_default(),
        );
        entries.push((
            text,
            json!({"index": index, "kind": kind, "title": title, "preferred": preferred, "disabled": disabled}),
        ));
    }
    build(
        None,
        entries,
        skipped,
        usize::MAX,
        vec![],
        "No code actions available.",
    )
}

pub fn prepare_rename_hint(result: &Value) -> Option<String> {
    result
        .get("placeholder")
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Files(HashMap<PathBuf, Vec<String>>);

    impl Files {
        fn new(entries: &[(&str, &[&str])]) -> Self {
            Self(
                entries
                    .iter()
                    .map(|(p, lines)| {
                        (
                            PathBuf::from(p),
                            lines.iter().map(|l| l.to_string()).collect(),
                        )
                    })
                    .collect(),
            )
        }
    }

    impl Source for Files {
        fn line(&self, path: &Path, line: u32) -> Option<String> {
            self.0.get(path)?.get(line as usize).cloned()
        }
        fn display(&self, path: &Path) -> String {
            path.strip_prefix("/w")
                .unwrap_or(path)
                .display()
                .to_string()
        }
    }

    fn opts(encoding: Encoding, limit: usize) -> Options {
        Options {
            encoding,
            limit,
            windows: false,
        }
    }

    fn r(sl: u32, sc: u32, el: u32, ec: u32) -> Value {
        json!({"start": {"line": sl, "character": sc}, "end": {"line": el, "character": ec}})
    }

    #[test]
    fn locations_handle_all_shapes_and_encodings() {
        let files = Files::new(&[("/w/a.rs", &["😀 foo", "bar"])]);
        let single = json!({"uri": "file:///w/a.rs", "range": r(0, 3, 0, 6)});
        for (enc, col) in [
            (Encoding::Utf8, 5),
            (Encoding::Utf16, 3),
            (Encoding::Utf32, 2),
        ] {
            let value = json!({"uri": "file:///w/a.rs", "range": r(0, col, 0, col + 3)});
            let out = locations(&value, &files, &opts(enc, 10));
            assert_eq!(out.text, "a.rs:1:3", "{enc:?}");
            assert_eq!(out.structured["items"][0]["endColumn"], 6);
        }
        assert_eq!(
            locations(&single, &files, &opts(Encoding::Utf16, 10)).text,
            "a.rs:1:3"
        );
        let links = json!([
            {"targetUri": "file:///w/b.rs", "targetRange": r(5, 0, 9, 1), "targetSelectionRange": r(5, 4, 5, 8), "originSelectionRange": r(0, 0, 0, 1)},
            {"uri": "file:///w/a.rs", "range": r(1, 0, 1, 3)},
            {"uri": "file:///w/a.rs", "range": r(1, 0, 1, 3)},
            {"uri": "http://x", "range": r(0, 0, 0, 0)},
            {"nonsense": true}
        ]);
        let out = locations(&links, &files, &opts(Encoding::Utf16, 10));
        assert_eq!(out.text, "a.rs:2:1\nb.rs:6:5");
        assert_eq!(out.structured["skipped"], 2);
        assert_eq!(out.structured["items"][1]["path"], "b.rs");
        assert_eq!(
            locations(&Value::Null, &files, &opts(Encoding::Utf16, 10)).text,
            "No locations found."
        );
    }

    #[test]
    fn locations_truncate_at_limit() {
        let files = Files::new(&[]);
        let many: Vec<Value> = (0..5)
            .map(|i| json!({"uri": "file:///w/a.rs", "range": r(i, 0, i, 1)}))
            .collect();
        let out = locations(&Value::Array(many), &files, &opts(Encoding::Utf16, 2));
        assert!(out.truncated);
        assert_eq!(out.structured["items"].as_array().unwrap().len(), 2);
        assert!(out.text.ends_with("[truncated: showing 2 items]"));
    }

    #[test]
    fn text_is_capped_at_64_kib() {
        let files = Files::new(&[]);
        let long = "x".repeat(900);
        let many: Vec<Value> = (0..200)
            .map(|i| json!({"name": format!("{long}{i}"), "kind": 12, "location": {"uri": "file:///w/a.rs"}}))
            .collect();
        let out = workspace_symbols(&Value::Array(many), &files, &opts(Encoding::Utf16, 1000));
        assert!(out.truncated);
        assert!(out.text.len() < MAX_TEXT + 100);
        let shown = out.structured["items"].as_array().unwrap().len();
        assert!(shown < 200 && out.text.contains(&format!("showing {shown} items")));
        let (big, truncated) = cap("y\n".repeat(MAX_TEXT));
        assert!(truncated && big.ends_with("\n[truncated]"));
    }

    #[test]
    fn hover_variants() {
        let markup =
            json!({"contents": {"kind": "markdown", "value": "```rust\nfn f()\n```\n\n**doc**"}});
        assert_eq!(hover(&markup).text, "```rust\nfn f()\n```\n\n**doc**");
        let array =
            json!({"contents": ["plain", {"language": "ts", "value": "let a: number"}, ""]});
        assert_eq!(hover(&array).text, "plain\n\n```ts\nlet a: number\n```");
        assert_eq!(
            hover(&json!({"contents": "one"})).structured["contents"],
            "one"
        );
        assert_eq!(hover(&Value::Null).text, "No hover information.");
        assert_eq!(
            hover(&json!({"contents": {"kind": "plaintext", "value": " "}})).text,
            "No hover information."
        );
    }

    #[test]
    fn document_symbol_tree() {
        let files = Files::new(&[("/w/a.rs", &["struct S {", "    x: i32,", "}"])]);
        let tree = json!([{
            "name": "S", "kind": 23, "detail": "pub", "range": r(0, 0, 2, 1), "selectionRange": r(0, 7, 0, 8),
            "children": [
                {"name": "x", "kind": 8, "range": r(1, 4, 1, 11), "selectionRange": r(1, 4, 1, 5), "children": []},
                {"name": 5}
            ]
        }]);
        let out = document_symbols(
            &tree,
            &files,
            Path::new("/w/a.rs"),
            &opts(Encoding::Utf16, 10),
        );
        assert_eq!(out.text, "Struct S — pub 1:8\n  Field x 2:5");
        assert_eq!(out.structured["items"][1]["depth"], 1);
        assert_eq!(out.structured["items"][1]["kind"], "Field");
        assert_eq!(out.structured["skipped"], 1);
        let flat = json!([{"name": "main", "kind": 12, "containerName": "m", "location": {"uri": "file:///w/a.rs", "range": r(1, 4, 1, 5)}}]);
        let out = document_symbols(
            &flat,
            &files,
            Path::new("/w/a.rs"),
            &opts(Encoding::Utf16, 10),
        );
        assert_eq!(out.text, "Function main (in m) 2:5");
        assert_eq!(
            document_symbols(
                &json!([]),
                &files,
                Path::new("/w/a.rs"),
                &opts(Encoding::Utf16, 10)
            )
            .text,
            "No symbols found."
        );
    }

    #[test]
    fn kind_table_bounds() {
        assert_eq!(kind_name(1), "File");
        assert_eq!(kind_name(26), "TypeParameter");
        assert_eq!(kind_name(0), "Unknown");
        assert_eq!(kind_name(27), "Unknown");
    }

    #[test]
    fn workspace_symbols_with_and_without_range() {
        let files = Files::new(&[]);
        let result = json!([
            {"name": "Foo", "kind": 5, "location": {"uri": "file:///w/src/foo.ts", "range": r(3, 2, 9, 1)}, "containerName": "ns"},
            {"name": "Bar", "kind": 11, "location": {"uri": "file:///w/src/bar.ts"}},
            {"kind": 1}
        ]);
        let out = workspace_symbols(&result, &files, &opts(Encoding::Utf16, 10));
        assert_eq!(
            out.text,
            "Class Foo (in ns) src/foo.ts:4:3\nInterface Bar src/bar.ts"
        );
        assert_eq!(out.structured["skipped"], 1);
        assert!(out.structured["items"][1].get("line").is_none());
    }

    #[test]
    fn call_hierarchy_items() {
        let files = Files::new(&[("/w/a.rs", &["fn caller() { callee(); }"])]);
        let incoming = json!([{
            "from": {"name": "caller", "kind": 12, "uri": "file:///w/a.rs", "range": r(0, 0, 0, 25), "selectionRange": r(0, 3, 0, 9), "detail": "fn()"},
            "fromRanges": [r(0, 12, 0, 18)]
        }, {"bad": 1}]);
        let out = call_items(&incoming, false, &files, &opts(Encoding::Utf16, 10));
        assert_eq!(out.text, "caller (Function) a.rs:1:4\n  call at 1:13");
        assert_eq!(out.structured["items"][0]["calls"][0]["endColumn"], 19);
        assert_eq!(out.structured["skipped"], 1);
        let outgoing = json!([{
            "to": {"name": "callee", "kind": 12, "uri": "file:///w/b.rs", "range": r(2, 0, 4, 1), "selectionRange": r(2, 3, 2, 9)},
            "fromRanges": [r(0, 12, 0, 18)]
        }]);
        let out = call_items(&outgoing, true, &files, &opts(Encoding::Utf16, 10));
        assert_eq!(out.text, "callee (Function) b.rs:3:4\n  call at 1:13");
        assert_eq!(
            call_items(&Value::Null, true, &files, &opts(Encoding::Utf16, 10)).text,
            "No calls found."
        );
    }

    #[test]
    fn diagnostics_group_sort_and_count() {
        let files = Files::new(&[]);
        let input = vec![
            (
                PathBuf::from("/w/b.rs"),
                vec![
                    json!({"range": r(0, 0, 0, 1), "severity": 2, "message": "unused\nsecond line", "source": "rustc", "code": "unused_variables"}),
                ],
            ),
            (
                PathBuf::from("/w/a.rs"),
                vec![
                    json!({"range": r(4, 2, 4, 3), "severity": 1, "message": "late error", "code": 308}),
                    json!({"range": r(1, 0, 1, 3), "severity": 1, "message": "early error", "source": "tsserver"}),
                    json!({"range": r(0, 0, 0, 0), "severity": 4, "message": "hint"}),
                    json!({"message": "no range"}),
                ],
            ),
        ];
        let out = diagnostics(&input, &files, &opts(Encoding::Utf16, 10));
        assert_eq!(
            out.text,
            "2 errors, 1 warnings\na.rs:2:1 error (tsserver): early error\na.rs:5:3 error[308]: late error\na.rs:1:1 hint: hint\nb.rs:1:1 warning[unused_variables] (rustc): unused"
        );
        assert_eq!(out.structured["counts"]["hints"], 1);
        assert_eq!(out.structured["skipped"], 1);
        assert_eq!(out.structured["items"][3]["message"], "unused");
        let out = diagnostics(&[], &files, &opts(Encoding::Utf16, 10));
        assert_eq!(out.text, "0 errors, 0 warnings\nNo diagnostics.");
        let long = vec![(
            PathBuf::from("/w/a.rs"),
            vec![json!({"range": r(0, 0, 0, 1), "message": "m".repeat(600)})],
        )];
        let out = diagnostics(&long, &files, &opts(Encoding::Utf16, 10));
        assert_eq!(
            out.structured["items"][0]["message"]
                .as_str()
                .unwrap()
                .len(),
            400
        );
        let out = diagnostics(&input, &files, &opts(Encoding::Utf16, 1));
        assert!(out.truncated);
        assert_eq!(out.structured["counts"]["errors"], 2);
    }

    #[test]
    fn code_action_list() {
        let result = json!([
            {"title": "Add import", "kind": "quickfix", "isPreferred": true, "edit": {}},
            {"title": "Extract", "kind": "refactor.extract", "disabled": {"reason": "no selection"}},
            {"title": "Run test", "command": "rust-analyzer.run", "arguments": []},
            {"title": "Organize", "command": {"title": "x", "command": "y"}},
            {"kind": "quickfix"}
        ]);
        let out = code_actions(&result);
        assert_eq!(
            out.text,
            "1. [quickfix] Add import (preferred)\n2. [refactor.extract] Extract (disabled: no selection)\n3. [command] Run test\n4. [action] Organize"
        );
        assert_eq!(out.structured["items"][1]["disabled"], "no selection");
        assert_eq!(out.structured["skipped"], 1);
        assert_eq!(
            code_actions(&Value::Null).text,
            "No code actions available."
        );
    }

    #[test]
    fn rename_hint() {
        assert_eq!(
            prepare_rename_hint(&json!({"range": r(0, 0, 0, 3), "placeholder": "foo"})),
            Some("foo".into())
        );
        assert_eq!(prepare_rename_hint(&r(0, 0, 0, 3)), None);
        assert_eq!(prepare_rename_hint(&Value::Null), None);
    }
}
