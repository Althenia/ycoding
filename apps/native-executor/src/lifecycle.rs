mod catalog;
mod inventory;
mod lineage;

pub(crate) use lineage::authorized_activity_path;

use crate::{Fault, Runtime, projection};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};
use ycoding_client::{Location, Scope};

const THREAD_SOURCE: &str = "appServer";

pub(crate) fn subagent_path<'a>(ids: impl IntoIterator<Item = &'a str>) -> String {
    use std::fmt::Write;

    let mut path = String::from("/root");
    for id in ids {
        path.push('/');
        if !id.is_empty()
            && id != "root"
            && !id.starts_with("id_")
            && id
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        {
            path.push_str(id);
        } else {
            path.push_str("id_");
            for byte in id.bytes() {
                let _ = write!(path, "{byte:02x}");
            }
        }
    }
    path
}

pub async fn handle<R: Runtime>(
    runtime: &R,
    workspace: &Path,
    method: &str,
    params: &Value,
) -> Result<Value, Fault> {
    handle_with_resident(runtime, workspace, method, params, false).await
}

pub(crate) async fn handle_with_resident<R: Runtime>(
    runtime: &R,
    workspace: &Path,
    method: &str,
    params: &Value,
    resident_turns: bool,
) -> Result<Value, Fault> {
    let empty = json!({});
    let params = if params.is_null() { &empty } else { params };
    let directory = workspace
        .to_str()
        .filter(|_| workspace.is_absolute())
        .ok_or_else(|| Fault::internal("Workspace is not an absolute UTF-8 path"))?;
    match method {
        "model/list" => catalog::list(runtime, directory, params).await,
        "thread/list" => inventory::list(runtime, directory, params).await,
        "thread/start" => {
            check_fields(params, &["cwd", "model", "modelProvider", "ephemeral"])?;
            check_directory(params, directory)?;
            if flag(params, "ephemeral")? {
                return Err(Fault::unsupported("YCoding Sessions are durable"));
            }
            let selection = catalog::selection(runtime, directory, params).await?;
            let info = runtime
                .call(
                    "session.create",
                    location(directory),
                    json!({"payload":{"location":{"directory":directory},"model":selection}}),
                )
                .await?;
            let thread = thread(&info, directory, &json!({}), Vec::new())?;
            settings(runtime, thread).await
        }
        "thread/read" | "thread/resume" => {
            let resume = method == "thread/resume";
            let include_turns = if resume {
                check_fields(
                    params,
                    &["threadId", "excludeTurns", "cwd", "model", "modelProvider"],
                )?;
                check_directory(params, directory)?;
                !flag(params, "excludeTurns")?
            } else {
                check_fields(params, &["threadId", "includeTurns"])?;
                flag(params, "includeTurns")?
            };
            let id = required(params, "threadId")?;
            let (mut info, turns) = if include_turns && !resident_turns {
                history(runtime, id).await?
            } else {
                (session_read(runtime, "session.get", id).await?, Vec::new())
            };
            if info["id"] != id {
                return Err(Fault::internal("Runtime returned the wrong Session"));
            }
            let ancestry = lineage::ancestry(runtime, directory, &info).await?;
            populate_model(runtime, directory, &mut info).await?;
            if resume
                && (optional(params, "model")?.is_some_and(|model| info["model"]["id"] != model)
                    || optional(params, "modelProvider")?
                        .is_some_and(|provider| info["model"]["providerID"] != provider))
            {
                return Err(Fault::unsupported(
                    "Resuming a thread does not change its model",
                ));
            }
            let active = runtime
                .call("session.active", Scope::Machine, json!({}))
                .await?;
            let thread = ancestry
                .project(runtime, &info, thread(&info, directory, &active, turns)?)
                .await?;
            if !resume {
                return Ok(json!({"thread":thread}));
            }
            settings(runtime, thread).await
        }
        "thread/name/set" | "thread/archive" | "thread/unarchive" => {
            let id = required(params, "threadId")?;
            let (operation, request) = match method {
                "thread/name/set" => {
                    check_fields(params, &["threadId", "name"])?;
                    (
                        "session.rename",
                        json!({"params":{"sessionID":id},"payload":{"title":required(params, "name")?}}),
                    )
                }
                "thread/archive" => {
                    check_fields(params, &["threadId"])?;
                    ("session.archive", json!({"params":{"sessionID":id}}))
                }
                _ => {
                    check_fields(params, &["threadId"])?;
                    ("session.unarchive", json!({"params":{"sessionID":id}}))
                }
            };
            if operation != "session.unarchive" {
                runtime
                    .call(operation, Scope::Session(id.into()), request)
                    .await?;
                return Ok(json!({}));
            }
            let mut info = session_read(runtime, "session.get", id).await?;
            if info["id"] != id {
                return Err(Fault::internal("Runtime returned the wrong Session"));
            }
            let ancestry = lineage::ancestry(runtime, directory, &info).await?;
            let pinned_model = !info["model"].is_null();
            populate_model(runtime, directory, &mut info).await?;
            runtime
                .call(operation, Scope::Session(id.into()), request)
                .await?;
            let mut refreshed = session_read(runtime, "session.get", id).await?;
            if refreshed["id"] != id || refreshed["parentID"] != info["parentID"] {
                return Err(Fault::internal(
                    "Runtime changed the Session during unarchive",
                ));
            }
            check_workspace(&refreshed, directory)?;
            if refreshed["model"].is_null() && !pinned_model {
                refreshed["model"] = info["model"].take();
            }
            populate_model(runtime, directory, &mut refreshed).await?;
            let active = runtime
                .call("session.active", Scope::Machine, json!({}))
                .await?;
            let thread = ancestry
                .project(
                    runtime,
                    &refreshed,
                    thread(&refreshed, directory, &active, Vec::new())?,
                )
                .await?;
            Ok(json!({"thread":thread}))
        }
        "turn/start" | "turn/steer" | "turn/interrupt" => {
            turn(runtime, directory, method, params).await
        }
        _ => Err(Fault::unsupported("Unknown lifecycle method")),
    }
}

async fn turn<R: Runtime>(
    runtime: &R,
    directory: &str,
    method: &str,
    params: &Value,
) -> Result<Value, Fault> {
    let id = required(params, "threadId")?;
    let mut payload = json!({"directory":directory});
    let operation = match method {
        "turn/start" => {
            check_fields(params, &["threadId", "input", "cwd", "clientUserMessageId"])?;
            check_directory(params, directory)?;
            "session.turn.start"
        }
        "turn/steer" => {
            check_fields(
                params,
                &["threadId", "input", "expectedTurnId", "clientUserMessageId"],
            )?;
            payload["turnID"] = json!(required(params, "expectedTurnId")?);
            "session.turn.steer"
        }
        _ => {
            check_fields(params, &["threadId", "turnId"])?;
            payload["turnID"] = json!(required(params, "turnId")?);
            "session.turn.interrupt"
        }
    };
    if operation != "session.turn.interrupt" {
        let input = params["input"]
            .as_array()
            .ok_or_else(|| Fault::invalid("input must be an array"))?;
        let mut fragments = Vec::new();
        for item in input {
            if required(item, "type")? != "text" {
                return Err(Fault::unsupported(
                    "This turn endpoint accepts only text input",
                ));
            }
            check_fields(item, &["type", "text", "text_elements"])?;
            if let Some(elements) = item.get("text_elements") {
                let elements = elements
                    .as_array()
                    .ok_or_else(|| Fault::invalid("text_elements must be an array"))?;
                if !elements.is_empty() {
                    return Err(Fault::unsupported("Text elements are not supported"));
                }
            }
            fragments.push(
                item["text"]
                    .as_str()
                    .ok_or_else(|| Fault::invalid("Text input requires text"))?,
            );
        }
        let text = fragments.join("\n");
        if text.trim().is_empty() {
            return Err(Fault::invalid("Turn input cannot be empty"));
        }
        payload["text"] = json!(text);
        if let Some(client) = optional(params, "clientUserMessageId")? {
            if client.len() > 200 || client.chars().any(char::is_control) {
                return Err(Fault::invalid("Invalid client user message ID"));
            }
            payload["id"] = json!(format!("msg_{client}"));
        }
    }
    let expected = payload.get("turnID").and_then(Value::as_str);
    let result = runtime
        .call(
            operation,
            Scope::Session(id.into()),
            json!({"params":{"sessionID":id},"payload":payload}),
        )
        .await?;
    if operation == "session.turn.interrupt" {
        return Ok(json!({}));
    }
    let turn_id = native_string(&result, "turnID")?;
    if expected.is_some_and(|expected| expected != turn_id) {
        return Err(Fault::internal("Runtime returned the wrong turn ID"));
    }
    if operation == "session.turn.steer" {
        return Ok(json!({"turnId":turn_id}));
    }
    let status = native_string(&result, "status")?;
    if !matches!(
        status,
        "inProgress" | "completed" | "failed" | "interrupted"
    ) {
        return Err(Fault::internal(
            "Runtime returned an unsupported turn status",
        ));
    }
    Ok(json!({"turn":{"id":turn_id,"status":status,"items":[],"itemsView":"notLoaded"}}))
}

async fn populate_model<R: Runtime>(
    runtime: &R,
    directory: &str,
    info: &mut Value,
) -> Result<(), Fault> {
    if info["model"].is_null() {
        info["model"] = catalog::default_selection(runtime, directory).await?;
    }
    if info["model"].is_null() {
        return Err(Fault::unsupported(
            "Thread has no configured model or workspace default",
        ));
    }
    Ok(())
}

async fn settings<R: Runtime>(runtime: &R, thread: Value) -> Result<Value, Fault> {
    let id = native_string(&thread, "id")?;
    let autonomy = session_read(runtime, "session.autonomy.get", id).await?;
    let effective = &autonomy["effective"];
    let mode = |key| match effective[key].as_str() {
        Some(mode @ ("manual" | "auto")) => Ok(mode),
        _ => Err(Fault::internal("Runtime did not report effective autonomy")),
    };
    let guardrails_enabled = effective["guardrailsEnabled"]
        .as_bool()
        .ok_or_else(|| Fault::internal("Runtime did not report effective guardrails"))?;
    let approvals = if mode("permissions")? == "auto"
        && (!guardrails_enabled || mode("guardrails")? == "auto")
        && mode("answers")? == "auto"
    {
        "never"
    } else {
        "on-request"
    };
    Ok(json!({
        "model":thread["model"],"modelProvider":thread["modelProvider"],"cwd":thread["cwd"],"thread":thread,
        "reasoningEffort":thread["reasoningEffort"],"approvalPolicy":approvals,"approvalsReviewer":"user",
        "sandbox":{"type":"dangerFullAccess"}
    }))
}

async fn history<R: Runtime>(runtime: &R, id: &str) -> Result<(Value, Vec<Value>), Fault> {
    let mut snapshot = snapshot(runtime, id).await?;
    let turns = projection::history(&snapshot)?;
    Ok((snapshot["session"].take(), turns))
}

pub(crate) async fn snapshot<R: Runtime>(runtime: &R, id: &str) -> Result<Value, Fault> {
    let fetch = |query| {
        runtime.call(
            "session.snapshot",
            Scope::Session(id.into()),
            json!({"params":{"sessionID":id},"query":query}),
        )
    };
    let mut snapshot = fetch(json!({})).await?;
    let mut seen = BTreeSet::new();
    let mut before = snapshot["before"].as_str().map(str::to_owned);
    if before.is_some() {
        let mut chunks = vec![take_messages(&mut snapshot)?];
        while let Some(cursor) = before {
            if !seen.insert(cursor.clone()) {
                return Err(Fault::internal("Runtime repeated a history cursor"));
            }
            let mut page = fetch(json!({"before":cursor,"limit":100})).await?;
            if page["session"]["id"] != id || page["sourceEpoch"] != snapshot["sourceEpoch"] {
                return Err(Fault::internal("Runtime changed during history recovery"));
            }
            before = page["before"].as_str().map(str::to_owned);
            chunks.push(take_messages(&mut page)?);
        }
        snapshot["messages"] = Value::Array(chunks.into_iter().rev().flatten().collect());
        snapshot
            .as_object_mut()
            .ok_or_else(|| Fault::internal("Runtime returned invalid history"))?
            .remove("before");
    }
    Ok(snapshot)
}

fn take_messages(snapshot: &mut Value) -> Result<Vec<Value>, Fault> {
    snapshot["messages"]
        .as_array_mut()
        .map(std::mem::take)
        .ok_or_else(|| Fault::internal("Runtime returned invalid history"))
}

async fn session_read<R: Runtime>(
    runtime: &R,
    operation: &'static str,
    id: &str,
) -> Result<Value, Fault> {
    runtime
        .call(
            operation,
            Scope::Session(id.into()),
            json!({"params":{"sessionID":id}}),
        )
        .await
}

fn check_workspace(info: &Value, directory: &str) -> Result<(), Fault> {
    if info["location"]["directory"] != directory
        || !info["location"]["workspaceID"].is_null()
        || info["scope"] != "bound"
    {
        return Err(Fault::invalid("Thread does not belong to this workspace"));
    }
    Ok(())
}

fn thread(
    info: &Value,
    directory: &str,
    active: &Value,
    turns: Vec<Value>,
) -> Result<Value, Fault> {
    let id = native_string(info, "id")?;
    check_workspace(info, directory)?;
    let activity = active
        .as_object()
        .ok_or_else(|| Fault::internal("Runtime returned invalid Session activity"))?;
    let status = if activity
        .get(id)
        .is_some_and(|status| status["type"] == "running")
    {
        json!({"type":"active","activeFlags":[]})
    } else {
        json!({"type":"idle"})
    };
    let time = &info["time"];
    let model = &info["model"];
    if model.is_null() {
        return Err(Fault::unsupported(
            "Thread has no configured model or workspace default",
        ));
    }
    let mut thread = json!({
        "id":id,"sessionId":id,"cwd":directory,"name":native_string(info,"title")?,
        "parentThreadId":null,
        "projectId":native_string(info,"projectID")?,"forkedFromId":info["fork"]["sessionID"],
        "model":native_string(model,"id")?,"modelProvider":native_string(model,"providerID")?,
        "reasoningEffort":model["variant"],"createdAt":seconds(&time["created"])?,
        "updatedAt":seconds(&time["updated"])?,"preview":"","cliVersion":env!("CARGO_PKG_VERSION"),
        "source":THREAD_SOURCE,"ephemeral":false,"status":status,"turns":[]
    });
    set_turns(&mut thread, turns);
    Ok(thread)
}

pub(crate) fn set_turns(thread: &mut Value, turns: Vec<Value>) {
    let preview = turns
        .iter()
        .filter_map(|turn| turn["items"].as_array())
        .flatten()
        .find(|item| item["type"] == "userMessage")
        .and_then(|item| item["content"].as_array())
        .and_then(|content| content.iter().find_map(|part| part["text"].as_str()))
        .unwrap_or_default()
        .to_owned();
    thread["preview"] = json!(preview);
    thread["turns"] = json!(turns);
}

fn seconds(value: &Value) -> Result<i64, Fault> {
    value
        .as_f64()
        .filter(|value| value.abs() <= 8.64e15)
        .map(|value| (value / 1000.0).floor() as i64)
        .ok_or_else(|| Fault::internal("Runtime returned an invalid timestamp"))
}

fn location(directory: &str) -> Scope {
    Scope::Location(Location {
        directory: directory.into(),
        workspace_id: None,
    })
}

fn check_directory(params: &Value, directory: &str) -> Result<(), Fault> {
    if optional(params, "cwd")?.is_some_and(|cwd| cwd != directory) {
        return Err(Fault::invalid("cwd must match the attached workspace"));
    }
    Ok(())
}

fn check_fields(params: &Value, supported: &[&str]) -> Result<(), Fault> {
    let params = params
        .as_object()
        .ok_or_else(|| Fault::invalid("Expected an object"))?;
    if let Some((key, _)) = params
        .iter()
        .find(|(key, value)| !value.is_null() && !supported.contains(&key.as_str()))
    {
        return Err(Fault::unsupported(&format!("Unsupported setting: {key}")));
    }
    Ok(())
}

fn optional<'a>(params: &'a Value, key: &str) -> Result<Option<&'a str>, Fault> {
    params
        .get(key)
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_str()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| Fault::invalid(&format!("{key} must be a nonempty string")))
        })
        .transpose()
}

fn required<'a>(params: &'a Value, key: &str) -> Result<&'a str, Fault> {
    optional(params, key)?.ok_or_else(|| Fault::invalid(&format!("Missing {key}")))
}

fn flag(params: &Value, key: &str) -> Result<bool, Fault> {
    params
        .get(key)
        .filter(|value| !value.is_null())
        .map_or(Ok(false), |value| {
            value
                .as_bool()
                .ok_or_else(|| Fault::invalid(&format!("{key} must be a boolean")))
        })
}

fn limit(params: &Value) -> Result<usize, Fault> {
    const DEFAULT: usize = 50;
    params
        .get("limit")
        .filter(|value| !value.is_null())
        .map_or(Ok(DEFAULT), |value| {
            value
                .as_u64()
                .filter(|limit| (1..=200).contains(limit))
                .map(|limit| limit as usize)
                .ok_or_else(|| Fault::invalid("limit must be between 1 and 200"))
        })
}

fn native_string<'a>(value: &'a Value, key: &str) -> Result<&'a str, Fault> {
    value[key]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Fault::internal(&format!("Runtime did not report {key}")))
}

#[cfg(test)]
mod resident_tests {
    use super::*;
    use std::sync::Mutex;

    struct Fixture(Mutex<Vec<&'static str>>);

    impl Runtime for Fixture {
        async fn call(
            &self,
            operation: &'static str,
            scope: Scope,
            body: Value,
        ) -> Result<Value, Fault> {
            self.0.lock().unwrap().push(operation);
            match operation {
                "session.get" => {
                    assert_eq!(scope, Scope::Session("ses_one".into()));
                    assert_eq!(body, json!({"params":{"sessionID":"ses_one"}}));
                    Ok(
                        json!({"id":"ses_one","title":"Example","projectID":"prj_one","scope":"bound","location":{"directory":"/fixture"},"time":{"created":1000,"updated":2000},"model":{"id":"model","providerID":"provider"}}),
                    )
                }
                "session.active" => {
                    assert_eq!(scope, Scope::Machine);
                    assert_eq!(body, json!({}));
                    Ok(json!({}))
                }
                "session.autonomy.get" => {
                    assert_eq!(scope, Scope::Session("ses_one".into()));
                    assert_eq!(body, json!({"params":{"sessionID":"ses_one"}}));
                    Ok(
                        json!({"effective":{"permissions":"manual","guardrails":"manual","answers":"manual","guardrailsEnabled":true}}),
                    )
                }
                _ => panic!("unexpected operation {operation}"),
            }
        }
    }

    #[compio::test]
    async fn resident_turns_skip_history_and_keep_preview() {
        for method in ["thread/resume", "thread/read"] {
            let runtime = Fixture(Mutex::new(Vec::new()));
            let params = if method == "thread/read" {
                json!({"threadId":"ses_one","includeTurns":true})
            } else {
                json!({"threadId":"ses_one"})
            };
            let mut response =
                handle_with_resident(&runtime, Path::new("/fixture"), method, &params, true)
                    .await
                    .unwrap();
            let turns = vec![
                json!({"id":"turn_one","items":[{"type":"userMessage","content":[{"type":"inputText","text":"First input"}]}]}),
            ];
            set_turns(&mut response["thread"], turns.clone());
            assert_eq!(response["thread"]["turns"], json!(turns));
            assert_eq!(response["thread"]["preview"], "First input");
            let calls = runtime.0.lock().unwrap();
            assert_eq!(
                calls.as_slice(),
                if method == "thread/read" {
                    &["session.get", "session.active"][..]
                } else {
                    &["session.get", "session.active", "session.autonomy.get"][..]
                }
            );
        }
    }
}
