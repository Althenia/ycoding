use crate::{
    dialog::{self, PANEL, Panel, SUBDUED, TEXT, row, style},
    terminal::Key,
};
use serde_json::Value;

const VISITS: usize = 50_000;
const MAX_DEPTH: usize = 32;
const CLOSE_HINT: &str = "esc";
const CLOSE_ROW: usize = 1;
const CLOSE_RIGHT_INSET: usize = 4;
const BODY_ROWS: usize = LABELS.len() + 8;
const LABELS: [&str; 9] = [
    "Message / text + reasoning",
    "Tool input",
    "Tool output",
    "Tool structured",
    "Tool result",
    "Tool attachments",
    "User files",
    "Shell output",
    "Skill / synthetic / other",
];

pub(crate) struct Memory {
    rss: Option<usize>,
    messages: usize,
    bytes: [usize; LABELS.len()],
    remaining: usize,
    truncated: bool,
    scroll: usize,
}

impl Memory {
    pub(crate) fn capture(messages: &[Value]) -> Self {
        let mut sample = Self {
            rss: process_rss(),
            messages: messages.len(),
            bytes: [0; LABELS.len()],
            remaining: VISITS,
            truncated: false,
            scroll: 0,
        };
        for message in messages {
            if !sample.visit() {
                break;
            }
            sample.message(message);
        }
        sample
    }

    fn visit(&mut self) -> bool {
        if self.remaining == 0 {
            self.truncated = true;
            return false;
        }
        self.remaining -= 1;
        true
    }

    fn add(&mut self, category: usize, value: &Value, depth: usize) {
        if !self.visit() {
            return;
        }
        if depth == MAX_DEPTH {
            self.truncated = true;
            return;
        }
        let bytes: usize = match value {
            Value::String(text) => text.len(),
            Value::Bool(_) => 1,
            Value::Number(_) => 8,
            Value::Null => 0,
            Value::Array(items) => {
                for item in items {
                    self.add(category, item, depth + 1);
                    if self.remaining == 0 {
                        self.truncated = true;
                        break;
                    }
                }
                return;
            }
            Value::Object(fields) => {
                for value in fields.values() {
                    self.add(category, value, depth + 1);
                    if self.remaining == 0 {
                        self.truncated = true;
                        break;
                    }
                }
                return;
            }
        };
        self.bytes[category] = self.bytes[category].saturating_add(bytes);
    }

    fn message(&mut self, message: &Value) {
        let kind = message["type"].as_str();
        if let Some(fields) = message.as_object() {
            for (key, value) in fields {
                let category = match (kind, key.as_str()) {
                    (Some("assistant"), "content") => {
                        for item in value.as_array().into_iter().flatten() {
                            if !self.visit() {
                                break;
                            }
                            if item["type"] == "tool" {
                                self.tool(item);
                            } else {
                                self.add(0, item, 0);
                            }
                        }
                        continue;
                    }
                    (Some("user"), "files") => 6,
                    (Some("shell"), "output") => 7,
                    (Some("assistant" | "user"), _) => 0,
                    _ => 8,
                };
                self.add(category, value, 0);
                if self.remaining == 0 {
                    return;
                }
            }
        }
    }

    fn tool(&mut self, tool: &Value) {
        if let Some(fields) = tool.as_object() {
            for (key, value) in fields {
                if key != "state" {
                    self.add(4, value, 0);
                }
                if self.remaining == 0 {
                    self.truncated = true;
                    return;
                }
            }
        }
        let Some(state) = tool["state"].as_object() else {
            return;
        };
        for (key, value) in state {
            match key.as_str() {
                "input" => self.add(1, value, 0),
                "structured" => self.add(3, value, 0),
                "content" => {
                    for item in value.as_array().into_iter().flatten() {
                        self.add(if item["type"] == "file" { 5 } else { 2 }, item, 0);
                        if self.remaining == 0 {
                            self.truncated = true;
                            break;
                        }
                    }
                }
                _ => self.add(4, value, 0),
            }
            if self.remaining == 0 {
                break;
            }
        }
    }

    fn body(&self) -> Vec<String> {
        let rss = self.rss.map_or_else(|| "unavailable".into(), format_bytes);
        let total = self
            .bytes
            .iter()
            .copied()
            .fold(0usize, usize::saturating_add);
        let mut rows = vec![
            "Global process metrics (direct)".into(),
            "heapUsed  unavailable in the native TUI".into(),
            "heapTotal unavailable in the native TUI".into(),
            format!("rss       {rss}"),
            "Estimated resident payload (approximate)".into(),
            format!("{:<30}{}", "Total", format_bytes(total)),
        ];
        rows.extend(
            LABELS
                .into_iter()
                .zip(self.bytes)
                .map(|(label, bytes)| format!("{label:<30}{}", format_bytes(bytes))),
        );
        rows.push(format!("Messages {} · Resident sessions 1", self.messages));
        rows.push(if self.truncated {
            "Estimate truncated at the traversal limit; object overhead is excluded.".into()
        } else {
            "Estimate excludes object overhead and shared backing stores.".into()
        });
        rows
    }

    pub(crate) fn key(&mut self, key: Key, messages: &[Value], size: (usize, usize)) -> bool {
        let key = match key {
            Key::Wheel { row, col, .. } | Key::Click { row, col } => {
                let panel = self.panel(size);
                let inside = (panel.x..panel.x + panel.width).contains(&col)
                    && (panel.y..panel.y + panel.lines.len()).contains(&row);
                match key {
                    Key::Wheel { up, .. } if inside => {
                        if up {
                            Key::Up
                        } else {
                            Key::Down
                        }
                    }
                    Key::Click { .. } => {
                        let hint = panel.x + close_column(panel.width);
                        return inside
                            && !(row == panel.y + CLOSE_ROW
                                && (hint..hint + CLOSE_HINT.len()).contains(&col));
                    }
                    _ => return true,
                }
            }
            key => key,
        };
        let viewport = viewport(size);
        let max = BODY_ROWS.saturating_sub(viewport);
        self.scroll = match key {
            Key::Escape | Key::Char('q') => return false,
            Key::Char('r') => {
                let scroll = self.scroll.min(max);
                *self = Self::capture(messages);
                scroll
            }
            Key::Up => self.scroll.saturating_sub(1),
            Key::Down => self.scroll.saturating_add(1).min(max),
            Key::PageUp => self.scroll.saturating_sub(viewport),
            Key::PageDown => self.scroll.saturating_add(viewport).min(max),
            _ => self.scroll,
        };
        true
    }

    pub(crate) fn panel(&self, size: (usize, usize)) -> Panel {
        let (x, _, width, _) = dialog::page_geometry(size);
        let body = self.body();
        let viewport = viewport(size);
        let scroll = self.scroll.min(body.len().saturating_sub(viewport));
        let mut lines = vec![
            row(width, Vec::new()),
            row(
                width,
                vec![
                    (3, "Session memory".into(), style(TEXT, PANEL, true)),
                    (
                        close_column(width),
                        CLOSE_HINT.into(),
                        style(SUBDUED, PANEL, false),
                    ),
                ],
            ),
            row(width, Vec::new()),
        ];
        lines.extend(
            body.into_iter()
                .enumerate()
                .skip(scroll)
                .take(viewport)
                .map(|(index, text)| {
                    let bold = index == 0 || index == 4;
                    row(
                        width,
                        vec![(
                            4,
                            text,
                            style(if bold { TEXT } else { SUBDUED }, PANEL, bold),
                        )],
                    )
                }),
        );
        lines.push(row(
            width,
            vec![(
                4,
                "r refresh · q close".into(),
                style(SUBDUED, PANEL, false),
            )],
        ));
        lines.push(row(width, Vec::new()));
        lines.truncate(dialog::page_geometry(size).3);
        Panel {
            x,
            y: 0,
            width,
            lines,
            cursor: None,
        }
        .paged(size)
    }
}

fn close_column(width: usize) -> usize {
    width.saturating_sub(CLOSE_RIGHT_INSET + CLOSE_HINT.len())
}

/// The body rows the page sheet shows under its title rows, above the key hint.
fn viewport(size: (usize, usize)) -> usize {
    dialog::page_geometry(size).3.saturating_sub(4).min(20)
}

fn format_bytes(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    }
}

#[cfg(target_os = "linux")]
fn process_rss() -> Option<usize> {
    use std::io::Read;
    let mut status = String::new();
    std::fs::File::open("/proc/self/status")
        .ok()?
        .take(65_536)
        .read_to_string(&mut status)
        .ok()?;
    let mut fields = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .split_whitespace();
    let kib = fields.next()?.parse::<usize>().ok()?;
    (fields.next()? == "kB" && kib > 0).then(|| kib.saturating_mul(1024))
}

#[cfg(not(target_os = "linux"))]
fn process_rss() -> Option<usize> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn estimates_resident_payload_by_category_with_a_hard_depth_limit() {
        let sample = Memory::capture(&[
            json!({"type":"user", "text":"é", "files":[{"name":"sample"}]}),
            json!({"type":"assistant", "content":[{"type":"tool","state":{
                "input":"run", "structured":"shape", "result":"ok",
                "content":[{"type":"text","text":"out"},{"type":"file","name":"image"}]
            }}]}),
        ]);
        assert_eq!(sample.messages, 2);
        assert_eq!(&sample.bytes[1..7], &[3, 7, 5, 6, 9, 6]);
        assert!(!sample.truncated);

        let nested = (0..MAX_DEPTH + 3).fold(json!("leaf"), |value, _| json!([value]));
        assert!(Memory::capture(&[json!({"type":"user","text":nested})]).truncated);
    }
}
