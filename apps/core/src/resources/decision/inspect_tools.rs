use crate::process::guardrails::redact_value;
use std::{
    fs,
    path::{Component, Path, PathBuf},
};
use ycoding_ai::llm::{ToolCall, ToolDefinition, ToolResult, ToolResultValue};
use ycoding_schema::{JsonValue, ObjectEncoder};

const MAX_READ_BYTES: usize = 8192;
const MAX_READ_LINES: usize = 400;
const DEFAULT_READ_LINES: usize = 200;
const MAX_LIST_ENTRIES: usize = 100;
const MAX_SEARCH_MATCHES: usize = 40;
const MAX_SEARCH_FILES: usize = 2000;
const MAX_SEARCH_FILE_BYTES: u64 = 512 * 1024;
const MAX_MATCH_LINE_CHARS: usize = 240;

pub fn definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "inspect_read".into(),
            description: "Read a text file inside the session workspace (read-only, capped at 8 KiB)."
                .into(),
            input_schema: ObjectEncoder::new()
                .field("type", "object")
                .field(
                    "properties",
                    &ObjectEncoder::new()
                        .field(
                            "path",
                            &ObjectEncoder::new()
                                .field("type", "string")
                                .field(
                                    "description",
                                    "Workspace-relative file path to inspect.",
                                )
                                .finish(),
                        )
                        .field(
                            "offset",
                            &ObjectEncoder::new()
                                .field("type", "integer")
                                .field("minimum", &1.0)
                                .finish(),
                        )
                        .field(
                            "limit",
                            &ObjectEncoder::new()
                                .field("type", "integer")
                                .field("minimum", &1.0)
                                .field("maximum", &(MAX_READ_LINES as f64))
                                .finish(),
                        )
                        .finish(),
                )
                .field("required", &vec![JsonValue::String("path".into())])
                .field("additionalProperties", &false)
                .finish(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "inspect_list".into(),
            description:
                "List directory entries inside the session workspace (read-only, capped at 100 entries)."
                    .into(),
            input_schema: ObjectEncoder::new()
                .field("type", "object")
                .field(
                    "properties",
                    &ObjectEncoder::new()
                        .field(
                            "path",
                            &ObjectEncoder::new()
                                .field("type", "string")
                                .field(
                                    "description",
                                    "Optional workspace-relative directory path (defaults to '.').",
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .field("additionalProperties", &false)
                .finish(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
        ToolDefinition {
            name: "inspect_search".into(),
            description:
                "Search for a literal substring in text files inside the session workspace (read-only, capped at 40 matches)."
                    .into(),
            input_schema: ObjectEncoder::new()
                .field("type", "object")
                .field(
                    "properties",
                    &ObjectEncoder::new()
                        .field(
                            "query",
                            &ObjectEncoder::new()
                                .field("type", "string")
                                .field("minLength", &1.0)
                                .finish(),
                        )
                        .field(
                            "path",
                            &ObjectEncoder::new()
                                .field("type", "string")
                                .field(
                                    "description",
                                    "Optional workspace-relative file or directory path (defaults to '.').",
                                )
                                .finish(),
                        )
                        .finish(),
                )
                .field("required", &vec![JsonValue::String("query".into())])
                .field("additionalProperties", &false)
                .finish(),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        },
    ]
}

pub fn execute(workspace: &Path, call: &ToolCall) -> ToolResult {
    let outcome = match call.name.as_str() {
        Some("inspect_read") => inspect_read(workspace, &call.input),
        Some("inspect_list") => inspect_list(workspace, &call.input),
        Some("inspect_search") => inspect_search(workspace, &call.input),
        _ => Err("Unknown read-only inspection tool".to_owned()),
    };
    let result = match outcome {
        Ok(text) => ToolResultValue::Text(redact_value(&JsonValue::String(text.into()))),
        Err(message) => ToolResultValue::Error(JsonValue::String(message.into())),
    };
    ToolResult {
        id: call.id.clone(),
        name: call.name.clone(),
        result,
        cache: None,
        provider_executed: None,
        provider_metadata: None,
        output: None,
    }
}

fn canonical_workspace(workspace: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(workspace).map_err(|_| "Workspace directory is unavailable".to_owned())
}

fn resolve_jailed(root: &Path, raw: &str) -> Result<PathBuf, String> {
    if raw.contains('\0') {
        return Err("Path contains invalid NUL byte".to_owned());
    }
    let trimmed = raw.trim();
    let candidate = if trimmed.is_empty() || trimmed == "." {
        root.to_path_buf()
    } else {
        let rel = Path::new(trimmed);
        if rel.is_absolute() {
            if !rel.starts_with(root) {
                return Err("Path escapes workspace root".to_owned());
            }
            rel.to_path_buf()
        } else {
            let mut normalized = root.to_path_buf();
            for component in rel.components() {
                match component {
                    Component::CurDir => {}
                    Component::Normal(part) => normalized.push(part),
                    Component::ParentDir => {
                        if !normalized.pop() || !normalized.starts_with(root) {
                            return Err("Path escapes workspace root".to_owned());
                        }
                    }
                    Component::RootDir | Component::Prefix(_) => {
                        return Err("Path escapes workspace root".to_owned());
                    }
                }
            }
            normalized
        }
    };
    let canonical = fs::canonicalize(&candidate).map_err(|_| "Path does not exist".to_owned())?;
    if !canonical.starts_with(root) {
        return Err("Path escapes workspace root".to_owned());
    }
    Ok(canonical)
}

fn string_arg(input: &JsonValue, key: &str) -> Option<String> {
    let JsonValue::Object(map) = input else {
        return None;
    };
    match map.get(&key.into()) {
        Some(JsonValue::String(value)) => value.to_utf8().ok(),
        _ => None,
    }
}

fn usize_arg(input: &JsonValue, key: &str) -> Option<usize> {
    let JsonValue::Object(map) = input else {
        return None;
    };
    match map.get(&key.into()) {
        Some(JsonValue::Number(value)) if value.is_finite() && *value >= 1.0 => {
            Some(*value as usize)
        }
        _ => None,
    }
}

fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

fn inspect_read(workspace: &Path, input: &JsonValue) -> Result<String, String> {
    let root = canonical_workspace(workspace)?;
    let raw_path = string_arg(input, "path")
        .filter(|path| !path.trim().is_empty())
        .ok_or_else(|| "Missing required path".to_owned())?;
    let target = resolve_jailed(&root, &raw_path)?;
    let meta = fs::metadata(&target).map_err(|_| "Unable to inspect path".to_owned())?;
    if !meta.is_file() {
        return Err("Target path is not a regular file".to_owned());
    }
    let bytes = fs::read(&target).map_err(|_| "Unable to read file".to_owned())?;
    if bytes.iter().take(1024).any(|byte| *byte == 0) {
        return Err("Target file appears to be binary".to_owned());
    }
    let content = String::from_utf8_lossy(&bytes);
    let offset = usize_arg(input, "offset").unwrap_or(1).max(1);
    let limit = usize_arg(input, "limit")
        .unwrap_or(DEFAULT_READ_LINES)
        .clamp(1, MAX_READ_LINES);
    let mut out = String::new();
    let mut truncated = false;
    for (idx, line) in content.lines().enumerate().skip(offset - 1).take(limit) {
        let entry = format!("{}: {line}\n", idx + 1);
        if out.len() + entry.len() > MAX_READ_BYTES {
            let remaining = MAX_READ_BYTES.saturating_sub(out.len());
            let (slice, _) = truncate_utf8_bytes(&entry, remaining);
            out.push_str(&slice);
            truncated = true;
            break;
        }
        out.push_str(&entry);
    }
    if truncated {
        out.push_str("\n[truncated at 8192 bytes]");
    }
    Ok(out)
}

fn inspect_list(workspace: &Path, input: &JsonValue) -> Result<String, String> {
    let root = canonical_workspace(workspace)?;
    let raw_path = string_arg(input, "path").unwrap_or_else(|| ".".to_owned());
    let target = resolve_jailed(&root, &raw_path)?;
    let meta = fs::metadata(&target).map_err(|_| "Unable to inspect directory".to_owned())?;
    if !meta.is_dir() {
        return Err("Target path is not a directory".to_owned());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(&target).map_err(|_| "Unable to read directory".to_owned())? {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        let Ok(canonical) = fs::canonicalize(&path) else {
            continue;
        };
        if !canonical.starts_with(&root) {
            continue;
        }
        let mut name = entry.file_name().to_string_lossy().into_owned();
        if canonical.is_dir() {
            name.push('/');
        }
        names.push(name);
    }
    names.sort();
    let truncated = names.len() > MAX_LIST_ENTRIES;
    names.truncate(MAX_LIST_ENTRIES);
    let mut out = names.join("\n");
    if truncated {
        out.push_str("\n[truncated at 100 entries]");
    }
    Ok(out)
}

fn inspect_search(workspace: &Path, input: &JsonValue) -> Result<String, String> {
    let root = canonical_workspace(workspace)?;
    let query = string_arg(input, "query")
        .filter(|q| !q.is_empty())
        .ok_or_else(|| "Missing required query".to_owned())?;
    let raw_path = string_arg(input, "path").unwrap_or_else(|| ".".to_owned());
    let target = resolve_jailed(&root, &raw_path)?;
    let mut stack = vec![target];
    let mut visited_files = 0usize;
    let mut matches = Vec::new();
    while let Some(current) = stack.pop() {
        if matches.len() >= MAX_SEARCH_MATCHES || visited_files >= MAX_SEARCH_FILES {
            break;
        }
        let Ok(meta) = fs::symlink_metadata(&current) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            let name = current
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or_default();
            if current != root && matches!(name, ".git" | "target" | "node_modules") {
                continue;
            }
            let Ok(entries) = fs::read_dir(&current) else {
                continue;
            };
            let mut children = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect::<Vec<_>>();
            children.sort();
            for child in children.into_iter().rev() {
                stack.push(child);
            }
            continue;
        }
        if !meta.is_file() || meta.len() > MAX_SEARCH_FILE_BYTES {
            continue;
        }
        visited_files += 1;
        let Ok(bytes) = fs::read(&current) else {
            continue;
        };
        if bytes.iter().take(1024).any(|byte| *byte == 0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let display = current
            .strip_prefix(&root)
            .unwrap_or(&current)
            .to_string_lossy();
        for (line_no, line) in text.lines().enumerate() {
            if line.contains(&query) {
                let clipped: String = line.chars().take(MAX_MATCH_LINE_CHARS).collect();
                matches.push(format!("{display}:{}: {clipped}", line_no + 1));
                if matches.len() >= MAX_SEARCH_MATCHES {
                    break;
                }
            }
        }
    }
    if matches.is_empty() {
        Ok("No matches found.".to_owned())
    } else {
        Ok(matches.join("\n"))
    }
}
