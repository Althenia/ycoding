use super::{millis, string};
use crate::Fault;
use serde_json::{Value, json};

pub(super) fn text_id(assistant: &str, ordinal: u64) -> String {
    format!("text:{}:{assistant}:{ordinal}", assistant.len())
}

pub(super) fn reasoning_id(assistant: &str, ordinal: u64) -> String {
    format!("reasoning:{}:{assistant}:{ordinal}", assistant.len())
}

pub(super) fn public_summary(fragment: &Value) -> Option<&str> {
    fragment["state"]["displaySummary"]
        .as_str()
        .filter(|text| !text.is_empty())
}

pub(super) fn reasoning(id: &str, summary: Option<&str>) -> Value {
    json!({"type":"reasoning","id":id,"summary":summary.into_iter().collect::<Vec<_>>(),"content":[]})
}

pub(super) fn tool_id(assistant: &str, call: &str) -> String {
    format!("tool:{}:{assistant}:{call}", assistant.len())
}

pub(super) fn user(id: &str, user: &Value) -> Result<Value, Fault> {
    let text = string(user, "text")?;
    let mut content = vec![json!({"type":"text","text":text,"text_elements":[]})];
    for file in user["files"].as_array().into_iter().flatten() {
        let Some(path) = file["content"]["path"].as_str() else {
            continue;
        };
        let kind = match file["mime"]
            .as_str()
            .and_then(|mime| mime.split_once('/'))
            .map(|(kind, _)| kind)
        {
            Some("image") => "localImage",
            Some("audio") => "localAudio",
            _ => "mention",
        };
        let mut attachment = json!({"type":kind,"path":path});
        if kind == "mention" {
            attachment["name"] = json!(file["name"].as_str().unwrap_or(path));
        }
        content.push(attachment);
    }
    Ok(json!({"type":"userMessage","id":id,"content":content}))
}

pub(super) fn text(id: String, text: &str, phase: &Value) -> Value {
    let mut item = json!({"type":"agentMessage","id":id,"text":text});
    if let Some(phase @ ("commentary" | "partial_answer" | "final_answer")) = phase.as_str() {
        item["phase"] = json!(phase);
    }
    item
}

pub(super) struct Tool {
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) progress: Value,
    pub(super) ran: Option<i64>,
    pub(super) completed: Option<i64>,
    pub(super) created: i64,
}

impl Tool {
    pub(super) fn new(name: &str, created: i64) -> Self {
        Self {
            name: name.to_owned(),
            input: Value::Null,
            progress: Value::Null,
            ran: None,
            completed: None,
            created,
        }
    }

    pub(super) fn wire(&self, id: &str, event: &str, data: &Value) -> Result<Value, Fault> {
        let (status, success, output) = match event {
            "session.tool.success" => {
                let contents = &data["content"];
                let structured = &data["structured"];
                let output =
                    if contents.as_array().is_some_and(Vec::is_empty) && structured.is_object() {
                        vec![json!({"type":"inputText","text":structured.to_string()})]
                    } else {
                        tool_content(contents)?
                    };
                ("completed", Some(true), output)
            }
            "session.tool.failed" => {
                let mut output = tool_content(&self.progress)?;
                output.push(json!({"type":"inputText","text":string(&data["error"], "message")?}));
                ("failed", Some(false), output)
            }
            _ => ("inProgress", None, tool_content(&self.progress)?),
        };
        let duration = duration(self.ran.unwrap_or(self.created), self.completed);
        Ok(
            json!({"type":"dynamicToolCall","id":id,"tool":self.name,"arguments":self.input,
            "status":status,"success":success,"contentItems":output,"durationMs":duration}),
        )
    }
}

fn tool_content(contents: &Value) -> Result<Vec<Value>, Fault> {
    contents
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|content| match content["type"].as_str() {
            Some("text") => {
                Some(string(content, "text").map(|text| json!({"type":"inputText","text":text})))
            }
            Some("file") => Some(string(content, "uri").map(|uri| {
                let mime = content["mime"].as_str().unwrap_or_default();
                match (
                    mime.split_once('/').map(|(kind, _)| kind),
                    uri.starts_with("data:") || uri.starts_with("file:"),
                ) {
                    (Some("image"), true) => json!({"type":"inputImage","imageUrl":uri}),
                    (Some("audio"), true) => json!({"type":"inputAudio","audioUrl":uri}),
                    _ => json!({"type":"inputText","text":uri}),
                }
            })),
            _ => None,
        })
        .collect()
}

pub(super) fn receipt(name: &str, structured: &Value) -> Result<Vec<Value>, Fault> {
    if !matches!(name, "edit" | "patch" | "write") {
        return Ok(Vec::new());
    }
    structured["files"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|change| {
            let kind = match string(change, "status")? {
                "added" => "add",
                "deleted" => "delete",
                "modified" => "update",
                _ => return Err(Fault::invalid("unknown native file receipt status")),
            };
            Ok(file_change(
                string(change, "file")?,
                string(change, "patch")?,
                kind,
            ))
        })
        .collect()
}

pub(super) fn file_change(path: &str, diff: &str, kind: &str) -> Value {
    json!({"path":path,"diff":diff,"kind":{"type":kind}})
}

pub(super) fn file_item(id: &str, changes: Vec<Value>) -> Value {
    json!({"type":"fileChange","id":id,"changes":changes,"status":"completed"})
}

pub(super) fn command(
    id: &str,
    shell: &Value,
    output: &Value,
    created: i64,
) -> Result<Value, Fault> {
    let turn_status = shell_turn_status(shell);
    let status = match turn_status {
        "completed" => "completed",
        "inProgress" => "inProgress",
        _ => "failed",
    };
    let command = string(shell, "command")?;
    let exit = millis(&shell["exit"]).and_then(|exit| i32::try_from(exit).ok());
    let completed = millis(&shell["time"]["completed"]);
    let output = output["output"].as_str();
    let cwd = shell["cwd"]
        .as_str()
        .or_else(|| shell["metadata"]["dots"]["cwd"].as_str());
    Ok(if let Some(cwd) = cwd {
        json!({"type":"commandExecution","id":id,"command":command,"cwd":cwd,"commandActions":[],
            "status":status,"aggregatedOutput":output,"exitCode":exit,"durationMs":duration(created, completed)})
    } else {
        let contents = output
            .map(|text| vec![json!({"type":"inputText","text":text})])
            .unwrap_or_default();
        let success = if status == "inProgress" {
            None
        } else {
            Some(status == "completed")
        };
        json!({"type":"dynamicToolCall","id":id,"tool":"shell","arguments":{"command":command},
            "status":status,"success":success,"contentItems":contents,"durationMs":duration(created, completed)})
    })
}

pub(super) fn shell_turn_status(shell: &Value) -> &'static str {
    match shell["status"].as_str() {
        Some("running") => "inProgress",
        Some("exited") if millis(&shell["exit"]) == Some(0) => "completed",
        Some("killed") => "interrupted",
        _ => "failed",
    }
}

fn duration(start: i64, end: Option<i64>) -> Option<i64> {
    end.and_then(|end| end.checked_sub(start))
        .filter(|d| *d >= 0)
}
