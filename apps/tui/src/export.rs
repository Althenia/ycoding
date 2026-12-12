use serde_json::Value;

pub(crate) fn markdown(info: &Value, messages: &[Value], thinking: bool, offset: i64) -> String {
    let body = messages
        .iter()
        .filter_map(|message| section(message, thinking))
        .collect::<Vec<_>>();
    let time = |key: &str| {
        info["time"][key]
            .as_i64()
            .map(|ms| locale(ms, offset))
            .unwrap_or_default()
    };
    format!(
        "# {}\n\n**Session ID:** {}\n**Created:** {}\n**Updated:** {}\n\n---\n\n{}\n",
        text(&info["title"]),
        text(&info["id"]),
        time("created"),
        time("updated"),
        body.join("\n\n---\n\n")
    )
}

pub(crate) fn json(info: &Value, messages: &[Value]) -> String {
    let value = serde_json::json!({"info": info, "messages": messages});
    serde_json::to_string_pretty(&value).unwrap_or_default() + "\n"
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
        return Some(format!(
            "## Compaction checkpoint\n\n{}",
            checkpoint(message["text"].as_str().unwrap_or_default())
        ));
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

fn checkpoint(text: &str) -> &str {
    let Some(start) = text.find("<summary>\n") else {
        return text;
    };
    let rest = &text[start + "<summary>\n".len()..];
    let Some(end) = rest.rfind("\n</summary>") else {
        return text;
    };
    let tail = rest[end + "\n</summary>".len()..].trim_start();
    if !tail.starts_with("</conversation-checkpoint>") {
        return text;
    }
    &rest[..end]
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
            markdown(&info, &messages, true, 0),
            "# Plan\n\n**Session ID:** ses_1\n**Created:** 11/14/2023, 10:13:20 PM\n**Updated:** 11/14/2023, 11:13:20 PM\n\n---\n\n## User\n\nHi\n\n---\n\n## Assistant\n\n_Thinking:_\n\nThink\n\nHello\n\n**Tool: bash**\n\n**Input:**\n```json\n{\n  \"command\": \"ls\"\n}\n```\n\na\nfile:///b\n\n**Tool: lint**\n\n**Input:**\n```json\nraw\n```\n\nboom\n\n---\n\n## Shell\n\n```\n$ pwd\n/tmp\n```\n\n---\n\n## Compaction checkpoint\n\nDone so far\n"
        );
        assert!(!markdown(&info, &messages, false, 0).contains("Thinking"));
        assert_eq!(locale(0, 0), "1/1/1970, 12:00:00 AM");
        assert!(json(&info, &messages).starts_with("{\n  \"info\": {"));
    }
}
