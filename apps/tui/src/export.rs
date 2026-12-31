use crate::{
    whole::{self, Step},
    wire,
};
use serde_json::Value;
use std::{
    io::{self, Seek as _, Write as _},
    path::PathBuf,
};
use ycoding_client::{Client, JsonValue};
use ycoding_schema::{LosslessString, ObjectEncoder, stringify_json};

/// The most text a copy may put on the clipboard.
const CLIPBOARD_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Format {
    Json,
    Markdown { thinking: bool, offset: i64 },
}

/// The whole Session as text for the clipboard.
pub(crate) async fn copy(client: &Client, session: &str, format: Format) -> io::Result<String> {
    let mut text = String::new();
    write(client, session, format, |change| {
        match change {
            Change::Clear => text.clear(),
            Change::Add(added) if text.len() + added.len() > CLIPBOARD_BYTES => {
                return Err(io::Error::other(
                    "The Session is larger than 64 MiB. Export it to a file instead",
                ));
            }
            Change::Add(added) => text.push_str(added),
        }
        Ok(())
    })
    .await?;
    Ok(text)
}

/// Writes the whole Session to a new private file. The file gets its name when it is complete.
pub(crate) async fn save(client: &Client, session: &str, format: Format) -> io::Result<String> {
    let mut file = Partial::new(
        "session",
        match format {
            Format::Json => "json",
            Format::Markdown { .. } => "md",
        },
    )?;
    write(client, session, format, |change| match change {
        Change::Clear => {
            file.open.rewind()?;
            file.open.set_len(0)
        }
        Change::Add(added) => file.open.write_all(added.as_bytes()),
    })
    .await?;
    file.finish()
}

pub(crate) fn save_meeting(kind: &str, text: &str) -> io::Result<String> {
    let mut file = Partial::new(kind, "txt")?;
    file.open.write_all(text.as_bytes())?;
    file.finish()
}

enum Change<'a> {
    Clear,
    Add(&'a str),
}

async fn write(
    client: &Client,
    session: &str,
    format: Format,
    mut change: impl FnMut(Change<'_>) -> io::Result<()>,
) -> io::Result<()> {
    let mut count = 0;
    whole::read(client, session, |step| {
        let message = match step {
            Step::Start(info) => {
                count = 0;
                change(Change::Clear)?;
                return change(Change::Add(&head(&info, format)));
            }
            Step::Message(message) => message,
        };
        let Some(body) = body(message, format) else {
            return Ok(());
        };
        change(Change::Add(between(format, count)))?;
        count += 1;
        change(Change::Add(&body))
    })
    .await?;
    change(Change::Add(tail(format, count)))
}

fn head(info: &JsonValue, format: Format) -> String {
    let Format::Markdown { offset, .. } = format else {
        return format!("{{\n  \"info\": {},\n  \"messages\": [", pretty(info, 1));
    };
    let info = wire::readable(info);
    let time = |key: &str| {
        info["time"][key]
            .as_i64()
            .map(|ms| locale(ms, offset))
            .unwrap_or_default()
    };
    format!(
        "# {}\n\n**Session ID:** {}\n**Created:** {}\n**Updated:** {}\n\n---\n\n",
        text(&info["title"]),
        text(&info["id"]),
        time("created"),
        time("updated"),
    )
}

fn between(format: Format, count: usize) -> &'static str {
    match (format, count) {
        (Format::Json, 0) => "\n    ",
        (Format::Json, _) => ",\n    ",
        (Format::Markdown { .. }, 0) => "",
        (Format::Markdown { .. }, _) => "\n\n---\n\n",
    }
}

fn body(mut message: JsonValue, format: Format) -> Option<String> {
    if let Format::Markdown { thinking, .. } = format {
        return section(&wire::readable(&message), thinking);
    }
    if let JsonValue::Object(fields) = &mut message
        && let Some(JsonValue::Array(parts)) = fields.get_mut(&"content".into())
    {
        for part in parts {
            if let JsonValue::Object(fields) = &*part
                && let Some(JsonValue::String(name)) = fields.get(&"name".into())
                && matches!(name.as_str(), Some("image_gen" | "video_gen" | "execute"))
                && fields.get(&"type".into()) == Some(&JsonValue::String("tool".into()))
                && let Some(summary) = crate::attachment::media_summary(&wire::readable(part))
            {
                let state = ObjectEncoder::new()
                    .field("output", summary.as_str())
                    .finish();
                *part = ObjectEncoder::new()
                    .field("type", "tool")
                    .field("name", name)
                    .field("state", &state)
                    .finish();
            }
        }
    }
    Some(pretty(&message, 2))
}

fn tail(format: Format, count: usize) -> &'static str {
    match (format, count) {
        (Format::Json, 0) => "]\n}\n",
        (Format::Json, _) => "\n  ]\n}\n",
        (Format::Markdown { .. }, _) => "\n",
    }
}

/// JSON over several lines, with unpaired surrogates kept as escapes.
fn pretty(value: &JsonValue, depth: usize) -> String {
    let mut out = String::new();
    lines(value, depth, &mut out);
    out
}

fn lines(value: &JsonValue, depth: usize, out: &mut String) {
    let mut rows =
        |open: char,
         close: char,
         items: &mut dyn Iterator<Item = (Option<&LosslessString>, &JsonValue)>| {
            out.push(open);
            for (index, (key, item)) in items.enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&"  ".repeat(depth + 1));
                if let Some(key) = key {
                    out.push_str(&stringify_json(&JsonValue::String(key.clone())));
                    out.push_str(": ");
                }
                lines(item, depth + 1, out);
            }
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
            out.push(close);
        };
    match value {
        JsonValue::Object(fields) if !fields.is_empty() => rows(
            '{',
            '}',
            &mut fields.iter().map(|(key, value)| (Some(key), value)),
        ),
        JsonValue::Array(items) if !items.is_empty() => {
            rows('[', ']', &mut items.iter().map(|value| (None, value)));
        }
        value => out.push_str(&stringify_json(value)),
    }
}

pub(crate) struct Partial {
    pub(crate) open: std::fs::File,
    part: PathBuf,
    path: PathBuf,
}

impl Partial {
    pub(crate) fn new(prefix: &str, extension: &str) -> io::Result<Self> {
        Self::in_folder(&std::env::temp_dir(), prefix, extension)
    }

    pub(crate) fn in_folder(
        folder: &std::path::Path,
        prefix: &str,
        extension: &str,
    ) -> io::Result<Self> {
        let random = crate::launch::random_hex()?;
        let name = format!(
            "{prefix}-{}-{}-{}-{}-{}.{extension}",
            &random[..8],
            &random[8..12],
            &random[12..16],
            &random[16..20],
            &random[20..32]
        );
        let part = folder.join(format!(".{name}.part"));
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        Ok(Self {
            open: options.open(&part)?,
            part,
            path: folder.join(name),
        })
    }

    pub(crate) fn finish(self) -> io::Result<String> {
        self.open.sync_all()?;
        Ok(self.publish()?.to_string_lossy().into_owned())
    }

    pub(crate) fn publish(self) -> io::Result<PathBuf> {
        std::fs::hard_link(&self.part, &self.path)?;
        Ok(self.path.clone())
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
    }
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "undefined".into(),
        other => other.to_string(),
    }
}

fn section(message: &Value, thinking: bool) -> Option<String> {
    let kind = message["type"].as_str().unwrap_or_default();
    if kind == "synthetic" && !message["metadata"]["compactionCheckpoint"].is_null() {
        return None;
    }
    match kind {
        "user" => Some(format!("## User\n\n{}", text(&message["text"]))),
        "shell" => Some(format!(
            "## Shell\n\n```\n$ {}\n{}\n```",
            text(&message["command"]),
            message["output"]["output"].as_str().unwrap_or_default()
        )),
        "assistant" => {
            let content = message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| part(item, thinking))
                .collect::<Vec<_>>();
            Some(format!("## Assistant\n\n{}", content.join("\n\n")))
        }
        _ => None,
    }
}

fn part(item: &Value, thinking: bool) -> Option<String> {
    if item["type"] == "tool"
        && let Some(summary) = crate::attachment::media_summary(item)
    {
        return Some(summary);
    }
    match item["type"].as_str().unwrap_or_default() {
        "text" => Some(text(&item["text"])),
        "reasoning" => thinking.then(|| format!("_Thinking:_\n\n{}", text(&item["text"]))),
        _ => {
            let state = &item["state"];
            let input = match &state["input"] {
                Value::String(input) => input.clone(),
                Value::Null => "undefined".into(),
                input => serde_json::to_string_pretty(input).unwrap_or_default(),
            };
            let output = match state["status"].as_str() {
                Some("error") => text(&state["error"]["message"]),
                Some("streaming") => String::new(),
                _ => state["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|entry| {
                        if entry["type"] == "text" {
                            return text(&entry["text"]);
                        }
                        entry["name"]
                            .as_str()
                            .map_or_else(|| text(&entry["uri"]), str::to_owned)
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            };
            Some(format!(
                "**Tool: {}**\n\n**Input:**\n```json\n{input}\n```\n\n{output}",
                text(&item["name"])
            ))
        }
    }
}

pub(crate) fn locale(ms: i64, offset: i64) -> String {
    let seconds = ms.div_euclid(1000) + offset;
    let days = seconds.div_euclid(86_400);
    let time = seconds.rem_euclid(86_400);
    let (year, month, day) = civil(days);
    let (hour, minute, second) = (time / 3600, time / 60 % 60, time % 60);
    let (hour, half) = match hour {
        0 => (12, "AM"),
        1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        _ => (hour - 12, "PM"),
    };
    format!("{month}/{day}/{year}, {hour}:{minute:02}:{second:02} {half}")
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn written(info: &Value, messages: &[Value], format: Format) -> String {
        let value = |value: &Value| ycoding_schema::parse_json(&value.to_string()).unwrap();
        let mut out = head(&value(info), format);
        let mut count = 0;
        for body in messages
            .iter()
            .filter_map(|message| body(value(message), format))
        {
            out += between(format, count);
            out += &body;
            count += 1;
        }
        out + tail(format, count)
    }

    #[test]
    fn markdown_matches_the_bun_transcript_format() {
        let info = json!({"id": "ses_1", "title": "Plan", "time": {"created": 1_700_000_000_000_i64, "updated": 1_700_003_600_000_i64}});
        let messages = vec![
            json!({"type": "user", "text": "Hi"}),
            json!({"type": "assistant", "content": [
                {"type": "reasoning", "text": "Think"},
                {"type": "text", "text": "Hello"},
                {"type": "tool", "name": "bash", "state": {"status": "completed", "input": {"command": "ls"}, "content": [{"type": "text", "text": "a"}, {"type": "file", "uri": "file:///b"}]}},
                {"type": "tool", "name": "lint", "state": {"status": "error", "input": "raw", "error": {"message": "boom"}}},
            ]}),
            json!({"type": "shell", "command": "pwd", "output": {"output": "/tmp"}}),
            json!({"type": "synthetic", "text": "<conversation-checkpoint>\n<summary>\nDone so far\n</summary>\n</conversation-checkpoint>", "metadata": {"compactionCheckpoint": {}}}),
            json!({"type": "compaction"}),
        ];
        assert_eq!(
            written(
                &info,
                &messages,
                Format::Markdown {
                    thinking: true,
                    offset: 0
                }
            ),
            "# Plan\n\n**Session ID:** ses_1\n**Created:** 11/14/2023, 10:13:20 PM\n**Updated:** 11/14/2023, 11:13:20 PM\n\n---\n\n## User\n\nHi\n\n---\n\n## Assistant\n\n_Thinking:_\n\nThink\n\nHello\n\n**Tool: bash**\n\n**Input:**\n```json\n{\n  \"command\": \"ls\"\n}\n```\n\na\nfile:///b\n\n**Tool: lint**\n\n**Input:**\n```json\nraw\n```\n\nboom\n\n---\n\n## Shell\n\n```\n$ pwd\n/tmp\n```\n"
        );
        let quiet = Format::Markdown {
            thinking: false,
            offset: 0,
        };
        assert!(!written(&info, &messages, quiet).contains("Thinking"));
        assert_eq!(locale(0, 0), "1/1/1970, 12:00:00 AM");
        for messages in [messages.as_slice(), &[]] {
            let text = written(&info, messages, Format::Json);
            let expected = json!({"info": info, "messages": messages});
            assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), expected);
            assert_eq!(
                text.lines().count(),
                serde_json::to_string_pretty(&expected)
                    .unwrap()
                    .lines()
                    .count()
            );
            assert!(text.starts_with("{\n  \"info\": {\n    \"") && text.ends_with("]\n}\n"));
        }
    }

    #[test]
    fn generated_video_exports_do_not_copy_private_inputs_payloads_or_nested_code() {
        let direct = json!({"type":"tool","name":"video_gen","id":"private-call","executed":false,
            "state":{"status":"error","input":{"prompt":"private-prompt"},
            "error":{"message":"private-signed-url"}}});
        let nested = json!({"type":"tool","name":"execute","id":"private-run","executed":false,
            "state":{"status":"running","input":{"code":"tools.video_gen(private-script)"},
            "content":[{"type":"text","text":"private-output"}],
            "structured":{"toolCalls":[{"name":"video_gen","tool":"video_gen","status":"running",
                "input":{"prompt":"private-script"}}]}}});
        let reply = json!({"id":"m","type":"assistant","content":[{"type":"text","text":"Your clip"},direct,nested]});
        for format in [
            Format::Markdown {
                thinking: false,
                offset: 0,
            },
            Format::Json,
        ] {
            let text = written(&json!({}), std::slice::from_ref(&reply), format);
            assert!(text.contains("Your clip") && text.contains("Video"));
            assert!(!text.contains("private-"));
        }
    }

    #[test]
    fn generated_image_exports_keep_unrelated_text_without_private_tool_payloads() {
        let direct = json!({"type":"tool","name":"image_gen","id":"private-call","executed":false,
            "state":{"status":"error","input":{"prompt":"private-input"},
            "error":{"message":"quota private-output"}}});
        let execute = json!({"type":"tool","name":"execute","id":"private-run","executed":false,
            "state":{"status":"running","input":{"code":"tools.image_gen(private-script)"},
            "structured":{"toolCalls":[{"name":"image_gen","tool":"image_gen","status":"running",
                "input":{"provider":"nano_banana","prompt":"private-nested"}}]}}});
        let reply = json!({"id":"a","type":"assistant","content":[{"type":"text","text":"Your drawing"},direct,execute]});
        for format in [
            Format::Markdown {
                thinking: false,
                offset: 0,
            },
            Format::Json,
        ] {
            let text = written(&json!({}), std::slice::from_ref(&reply), format);
            assert!(
                text.contains("Your drawing")
                    && text.contains("quota")
                    && text.contains("Nano Banana")
            );
            assert!(!text.contains("private-"));
            if matches!(format, Format::Json) {
                let message = &serde_json::from_str::<Value>(&text).unwrap()["messages"][0];
                assert_eq!(message["content"][0], reply["content"][0]);
            }
        }
    }

    #[test]
    fn json_keeps_text_that_is_not_valid_unicode() {
        let message = ycoding_schema::parse_json(r#"{"type":"user","text":"a \udfff b"}"#).unwrap();
        let text = body(message.clone(), Format::Json).unwrap();
        assert_eq!(ycoding_schema::parse_json(&text).unwrap(), message);
        let quiet = Format::Markdown {
            thinking: false,
            offset: 0,
        };
        assert_eq!(body(message, quiet).unwrap(), "## User\n\na \u{fffd} b");
    }
}
