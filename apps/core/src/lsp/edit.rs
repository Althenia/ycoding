use super::position::{Encoding, line_text, offset, to_lsp_column};
use super::uri::uri_to_path;
use serde_json::Value;
use std::{fmt, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub start: (u32, u32),
    pub end: (u32, u32),
    pub new_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Edits {
        path: PathBuf,
        version: Option<i64>,
        edits: Vec<TextEdit>,
    },
    Create {
        path: PathBuf,
        overwrite: bool,
        ignore_if_exists: bool,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
        overwrite: bool,
        ignore_if_exists: bool,
    },
    Delete {
        path: PathBuf,
        recursive: bool,
        ignore_if_not_exists: bool,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_operations: usize,
    pub max_edits: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EditError {
    Malformed(String),
    TooLarge,
    Overlap,
    OutOfRange,
    UnsupportedScheme(String),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(reason) => write!(f, "malformed workspace edit: {reason}"),
            Self::TooLarge => f.write_str("workspace edit exceeds the operation or edit limit"),
            Self::Overlap => f.write_str("workspace edit contains overlapping text edits"),
            Self::OutOfRange => f.write_str("workspace edit range lies outside the document"),
            Self::UnsupportedScheme(uri) => write!(f, "unsupported uri scheme: {uri}"),
        }
    }
}

impl std::error::Error for EditError {}

fn malformed(reason: &str) -> EditError {
    EditError::Malformed(reason.to_string())
}

fn file_path(uri: &str, windows: bool) -> Result<PathBuf, EditError> {
    if !uri
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))
    {
        return Err(EditError::UnsupportedScheme(uri.to_string()));
    }
    uri_to_path(uri, windows).ok_or_else(|| EditError::Malformed(format!("invalid file uri {uri}")))
}

fn uri_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, EditError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| EditError::Malformed(format!("missing {key}")))
}

fn position(value: Option<&Value>) -> Result<(u32, u32), EditError> {
    let value = value.ok_or_else(|| malformed("missing position"))?;
    let part = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| malformed("invalid position"))
    };
    Ok((part("line")?, part("character")?))
}

fn parse_edits(value: &Value, budget: &mut usize) -> Result<Vec<TextEdit>, EditError> {
    let array = value
        .as_array()
        .ok_or_else(|| malformed("edits is not an array"))?;
    if array.len() > *budget {
        return Err(EditError::TooLarge);
    }
    *budget -= array.len();
    array
        .iter()
        .map(|edit| {
            let range = edit
                .get("range")
                .ok_or_else(|| malformed("missing range"))?;
            let start = position(range.get("start"))?;
            let end = position(range.get("end"))?;
            if end < start {
                return Err(malformed("range end precedes start"));
            }
            Ok(TextEdit {
                start,
                end,
                new_text: uri_field(edit, "newText")?.to_string(),
            })
        })
        .collect()
}

fn flag(value: Option<&Value>, key: &str) -> bool {
    value
        .and_then(|options| options.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn parse_change(value: &Value, windows: bool, budget: &mut usize) -> Result<Operation, EditError> {
    let options = value.get("options");
    match value.get("kind").and_then(Value::as_str) {
        None => {
            let document = value
                .get("textDocument")
                .ok_or_else(|| malformed("missing textDocument"))?;
            Ok(Operation::Edits {
                path: file_path(uri_field(document, "uri")?, windows)?,
                version: document.get("version").and_then(Value::as_i64),
                edits: parse_edits(
                    value
                        .get("edits")
                        .ok_or_else(|| malformed("missing edits"))?,
                    budget,
                )?,
            })
        }
        Some("create") => Ok(Operation::Create {
            path: file_path(uri_field(value, "uri")?, windows)?,
            overwrite: flag(options, "overwrite"),
            ignore_if_exists: flag(options, "ignoreIfExists"),
        }),
        Some("rename") => Ok(Operation::Rename {
            from: file_path(uri_field(value, "oldUri")?, windows)?,
            to: file_path(uri_field(value, "newUri")?, windows)?,
            overwrite: flag(options, "overwrite"),
            ignore_if_exists: flag(options, "ignoreIfExists"),
        }),
        Some("delete") => Ok(Operation::Delete {
            path: file_path(uri_field(value, "uri")?, windows)?,
            recursive: flag(options, "recursive"),
            ignore_if_not_exists: flag(options, "ignoreIfNotExists"),
        }),
        Some(kind) => Err(EditError::Malformed(format!(
            "unknown resource operation {kind}"
        ))),
    }
}

pub fn parse_workspace_edit(
    value: &Value,
    windows: bool,
    limits: Limits,
) -> Result<Vec<Operation>, EditError> {
    let mut budget = limits.max_edits;
    let operations = if let Some(changes) = value.get("documentChanges") {
        changes
            .as_array()
            .ok_or_else(|| malformed("documentChanges is not an array"))?
            .iter()
            .map(|change| parse_change(change, windows, &mut budget))
            .collect::<Result<Vec<_>, _>>()?
    } else if let Some(changes) = value.get("changes") {
        changes
            .as_object()
            .ok_or_else(|| malformed("changes is not an object"))?
            .iter()
            .map(|(uri, edits)| {
                Ok(Operation::Edits {
                    path: file_path(uri, windows)?,
                    version: None,
                    edits: parse_edits(edits, &mut budget)?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    if operations.len() > limits.max_operations {
        return Err(EditError::TooLarge);
    }
    Ok(operations)
}

fn resolve(text: &str, (line, column): (u32, u32), enc: Encoding) -> Result<usize, EditError> {
    let content = line_text(text, line).ok_or(EditError::OutOfRange)?;
    let total = u32::try_from(content.chars().count())
        .ok()
        .and_then(|count| to_lsp_column(content, count, enc))
        .ok_or(EditError::OutOfRange)?;
    if column > total {
        return Err(EditError::OutOfRange);
    }
    offset(text, line, column, enc).ok_or(EditError::OutOfRange)
}

pub fn apply_text_edits(
    text: &str,
    edits: &[TextEdit],
    enc: Encoding,
) -> Result<String, EditError> {
    let mut resolved = edits
        .iter()
        .map(|edit| {
            let start = resolve(text, edit.start, enc)?;
            let end = resolve(text, edit.end, enc)?;
            if end < start {
                return Err(EditError::OutOfRange);
            }
            Ok((start, end, edit.new_text.as_str()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    resolved.sort_by_key(|edit| edit.0);
    if resolved.windows(2).any(|pair| pair[1].0 < pair[0].1) {
        return Err(EditError::Overlap);
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end, new_text) in resolved {
        out.push_str(&text[cursor..start]);
        out.push_str(new_text);
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LIMITS: Limits = Limits {
        max_operations: 500,
        max_edits: 20_000,
    };

    fn edit(sl: u32, sc: u32, el: u32, ec: u32, text: &str) -> TextEdit {
        TextEdit {
            start: (sl, sc),
            end: (el, ec),
            new_text: text.to_string(),
        }
    }

    fn range(sl: u32, sc: u32, el: u32, ec: u32) -> Value {
        json!({"start": {"line": sl, "character": sc}, "end": {"line": el, "character": ec}})
    }

    #[test]
    fn parses_document_changes_in_order() {
        let value = json!({
            "documentChanges": [
                {"kind": "create", "uri": "file:///w/new.rs", "options": {"ignoreIfExists": true}},
                {"textDocument": {"uri": "file:///w/a.rs", "version": 3},
                 "edits": [
                    {"range": range(0, 0, 0, 3), "newText": "foo"},
                    {"range": range(1, 0, 1, 0), "newText": "x", "annotationId": "a1"}]},
                {"kind": "rename", "oldUri": "file:///w/a.rs", "newUri": "file:///w/b.rs", "options": {"overwrite": true}},
                {"kind": "delete", "uri": "file:///w/c.rs", "options": {"recursive": true}}
            ],
            "changes": {"file:///w/ignored.rs": []}
        });
        let operations = parse_workspace_edit(&value, false, LIMITS).unwrap();
        assert_eq!(
            operations,
            vec![
                Operation::Create {
                    path: "/w/new.rs".into(),
                    overwrite: false,
                    ignore_if_exists: true
                },
                Operation::Edits {
                    path: "/w/a.rs".into(),
                    version: Some(3),
                    edits: vec![edit(0, 0, 0, 3, "foo"), edit(1, 0, 1, 0, "x")],
                },
                Operation::Rename {
                    from: "/w/a.rs".into(),
                    to: "/w/b.rs".into(),
                    overwrite: true,
                    ignore_if_exists: false
                },
                Operation::Delete {
                    path: "/w/c.rs".into(),
                    recursive: true,
                    ignore_if_not_exists: false
                },
            ]
        );
    }

    #[test]
    fn parses_changes_map_and_null_version() {
        let value = json!({"changes": {"file:///C:/w/a.rs": [{"range": range(0, 0, 0, 1), "newText": "y"}]}});
        let operations = parse_workspace_edit(&value, true, LIMITS).unwrap();
        assert_eq!(
            operations,
            vec![Operation::Edits {
                path: "C:\\w\\a.rs".into(),
                version: None,
                edits: vec![edit(0, 0, 0, 1, "y")],
            }]
        );
        let value = json!({"documentChanges": [{"textDocument": {"uri": "file:///a", "version": null}, "edits": []}]});
        assert!(matches!(
            parse_workspace_edit(&value, false, LIMITS).unwrap()[0],
            Operation::Edits { version: None, .. }
        ));
        assert_eq!(parse_workspace_edit(&json!({}), false, LIMITS), Ok(vec![]));
    }

    #[test]
    fn rejects_bad_input() {
        let bad_scheme = json!({"changes": {"untitled:x": []}});
        assert_eq!(
            parse_workspace_edit(&bad_scheme, false, LIMITS),
            Err(EditError::UnsupportedScheme("untitled:x".into()))
        );
        let inverted =
            json!({"changes": {"file:///a": [{"range": range(2, 0, 1, 0), "newText": ""}]}});
        assert!(matches!(
            parse_workspace_edit(&inverted, false, LIMITS),
            Err(EditError::Malformed(_))
        ));
        let missing = json!({"changes": {"file:///a": [{"newText": ""}]}});
        assert!(matches!(
            parse_workspace_edit(&missing, false, LIMITS),
            Err(EditError::Malformed(_))
        ));
        let unknown = json!({"documentChanges": [{"kind": "copy"}]});
        assert!(matches!(
            parse_workspace_edit(&unknown, false, LIMITS),
            Err(EditError::Malformed(_))
        ));
    }

    #[test]
    fn enforces_limits() {
        let edits: Vec<Value> = (0..3)
            .map(|_| json!({"range": range(0, 0, 0, 0), "newText": ""}))
            .collect();
        let value = json!({"changes": {"file:///a": edits, "file:///b": []}});
        let tight = Limits {
            max_operations: 5,
            max_edits: 2,
        };
        assert_eq!(
            parse_workspace_edit(&value, false, tight),
            Err(EditError::TooLarge)
        );
        let tight = Limits {
            max_operations: 1,
            max_edits: 10,
        };
        assert_eq!(
            parse_workspace_edit(&value, false, tight),
            Err(EditError::TooLarge)
        );
    }

    #[test]
    fn applies_edits_in_each_encoding() {
        let text = "😀a\r\nb";
        let cases = [
            (Encoding::Utf8, 4),
            (Encoding::Utf16, 2),
            (Encoding::Utf32, 1),
        ];
        for (enc, column) in cases {
            let edits = [edit(0, column, 0, column + 1, "Z"), edit(1, 0, 1, 1, "B")];
            assert_eq!(
                apply_text_edits(text, &edits, enc).unwrap(),
                "😀Z\r\nB",
                "{enc:?}"
            );
        }
    }

    #[test]
    fn inserts_keep_order_and_input_order_is_irrelevant() {
        let edits = [
            edit(0, 2, 0, 3, "!"),
            edit(0, 0, 0, 0, "a"),
            edit(0, 0, 0, 0, "b"),
        ];
        assert_eq!(
            apply_text_edits("xyz", &edits, Encoding::Utf16).unwrap(),
            "abxy!"
        );
        let adjacent = [edit(0, 0, 0, 1, "A"), edit(0, 1, 0, 2, "B")];
        assert_eq!(
            apply_text_edits("xy", &adjacent, Encoding::Utf16).unwrap(),
            "AB"
        );
    }

    #[test]
    fn rejects_overlap_and_out_of_range() {
        let overlap = [edit(0, 0, 0, 2, "a"), edit(0, 1, 0, 3, "b")];
        assert_eq!(
            apply_text_edits("xyz", &overlap, Encoding::Utf16),
            Err(EditError::Overlap)
        );
        let nested = [edit(0, 0, 0, 3, "a"), edit(0, 1, 0, 1, "b")];
        assert_eq!(
            apply_text_edits("xyz", &nested, Encoding::Utf16),
            Err(EditError::Overlap)
        );
        let column = [edit(0, 0, 0, 4, "a")];
        assert_eq!(
            apply_text_edits("xyz", &column, Encoding::Utf16),
            Err(EditError::OutOfRange)
        );
        let line = [edit(2, 0, 2, 0, "a")];
        assert_eq!(
            apply_text_edits("xyz", &line, Encoding::Utf16),
            Err(EditError::OutOfRange)
        );
        let inverted = [edit(0, 2, 0, 1, "a")];
        assert_eq!(
            apply_text_edits("xyz", &inverted, Encoding::Utf16),
            Err(EditError::OutOfRange)
        );
        assert!(EditError::Overlap.to_string().contains("overlapping"));
    }

    #[test]
    fn no_edits_returns_text() {
        assert_eq!(
            apply_text_edits("a\n", &[], Encoding::Utf16).unwrap(),
            "a\n"
        );
        assert_eq!(
            apply_text_edits("a\n", &[edit(1, 0, 1, 0, "b")], Encoding::Utf16).unwrap(),
            "a\nb"
        );
    }
}
