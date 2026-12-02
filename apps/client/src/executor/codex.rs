use super::{
    Decision, DecisionTarget, Error, Event, EventKind, Model, Operation, PromptDelivery,
    SessionRead, Workspace, native,
};
use serde_json::{Map, Value};
use std::path::Path;

pub fn decode(method: &str, params: Value) -> Result<Operation, Error> {
    let fields = object(&params)?;
    match method {
        "thread/start" => {
            only(fields, &["cwd", "model", "modelProvider"])?;
            let directory = required(fields, "cwd")?;
            if !Path::new(&directory).is_absolute() {
                return Err(Error::InvalidRequest("cwd must be absolute"));
            }
            let model = match (text(fields, "modelProvider")?, text(fields, "model")?) {
                (Some(provider), Some(id)) => Some(Model {
                    provider,
                    id,
                    profile: None,
                    variant: None,
                }),
                (None, None) => None,
                _ => {
                    return Err(Error::Unsupported(
                        "an explicit model needs both model and modelProvider",
                    ));
                }
            };
            Ok(Operation::CreateSession {
                id: None,
                workspace: Workspace {
                    directory,
                    id: None,
                },
                title: None,
                model,
            })
        }
        "thread/list" => {
            only(
                fields,
                &["cwd", "cursor", "limit", "searchTerm", "sortDirection"],
            )?;
            if fields.get("cwd").is_some_and(Value::is_array) {
                return Err(Error::Unsupported("the native list takes only one cwd"));
            }
            let oldest_first = match text(fields, "sortDirection")?.as_deref() {
                None | Some("desc") => false,
                Some("asc") => true,
                _ => return Err(Error::InvalidRequest("invalid sortDirection")),
            };
            Ok(Operation::ListSessions {
                directory: text(fields, "cwd")?,
                project: None,
                parent: None,
                cursor: text(fields, "cursor")?,
                limit: limit(fields, 100)?,
                search: text(fields, "searchTerm")?,
                oldest_first,
            })
        }
        "thread/read" => {
            only(fields, &["threadId", "includeTurns"])?;
            let session_id = required(fields, "threadId")?;
            if flag(fields, "includeTurns")? {
                return Err(Error::Unsupported(
                    "native history does not have Codex turn boundaries",
                ));
            }
            Ok(Operation::ReadSession {
                session_id,
                read: SessionRead::Info,
            })
        }
        "thread/resume" => {
            only(fields, &["threadId", "excludeTurns"])?;
            let session_id = required(fields, "threadId")?;
            if !flag(fields, "excludeTurns")? {
                return Err(Error::Unsupported(
                    "native history does not have Codex turn boundaries",
                ));
            }
            Ok(Operation::ReadSession {
                session_id,
                read: SessionRead::Info,
            })
        }
        "turn/start" => {
            only(fields, &["threadId", "clientUserMessageId", "input"])?;
            let session_id = required(fields, "threadId")?;
            let input_id = text(fields, "clientUserMessageId")?.ok_or(Error::Unsupported(
                "native admission needs a stable clientUserMessageId",
            ))?;
            let input = fields
                .get("input")
                .and_then(Value::as_array)
                .ok_or(Error::InvalidRequest("input must be an array"))?;
            let [input] = input.as_slice() else {
                return Err(Error::Unsupported(
                    "native admission maps one plain-text input",
                ));
            };
            let input = object(input)?;
            if required(input, "type")? != "text" {
                return Err(Error::Unsupported("this mapping accepts only text input"));
            }
            only(input, &["type", "text", "text_elements"])?;
            if let Some(elements) = input.get("text_elements") {
                match elements.as_array() {
                    Some(elements) if elements.is_empty() => (),
                    Some(_) => {
                        return Err(Error::Unsupported(
                            "text elements require a native attachment mapping",
                        ));
                    }
                    None => return Err(Error::InvalidRequest("text_elements must be an array")),
                }
            }
            Ok(Operation::Prompt {
                session_id,
                input_id,
                text: required(input, "text")?,
                delivery: PromptDelivery::Continue,
            })
        }
        "turn/steer" | "turn/interrupt" => Err(Error::Unsupported(
            "native operations cannot atomically compare a Codex turn ID",
        )),
        "thread/settings/update" | "turn/settings/update" => Err(Error::Unsupported(
            "native model selection does not share Codex settings semantics",
        )),
        "thread/turns/list" | "thread/items/list" | "thread/items/read" => Err(Error::Unsupported(
            "native history has no Codex turn or item coordinates",
        )),
        "model/list" => Err(Error::Unsupported(
            "bind an explicit workspace with decode_model_list",
        )),
        _ => Err(Error::Unsupported("Codex method has no native mapping")),
    }
}

pub fn decode_model_list(workspace: Workspace, params: Value) -> Result<Operation, Error> {
    let fields = if params.is_null() {
        return Ok(Operation::ListModels { workspace });
    } else {
        object(&params)?
    };
    only(fields, &["includeHidden"])?;
    if flag(fields, "includeHidden")? {
        return Err(Error::Unsupported(
            "native catalog does not expose hidden models",
        ));
    }
    Ok(Operation::ListModels { workspace })
}

pub fn command_approval(
    session_id: &str,
    request_id: &str,
    response: Value,
) -> Result<Operation, Error> {
    let fields = object(&response)?;
    only(fields, &["decision"])?;
    let decision = match required(fields, "decision")?.as_str() {
        "accept" => Decision::AllowOnce,
        "decline" => Decision::Reject,
        _ => {
            return Err(Error::Unsupported(
                "command approval only maps one-time accept or decline",
            ));
        }
    };
    if session_id.is_empty() || request_id.is_empty() {
        return Err(Error::InvalidRequest(
            "native approval coordinates are empty",
        ));
    }
    Ok(Operation::Decide {
        session_id: session_id.into(),
        target: DecisionTarget::Permission {
            id: request_id.into(),
        },
        decision,
    })
}

pub fn decode_event(method: &str, params: Value) -> Result<Event, Error> {
    let fields = object(&params)?;
    let session_id = required(fields, "threadId")?;
    let (kind, turn_id, item_id) = match method {
        "item/agentMessage/delta"
        | "item/commandExecution/outputDelta"
        | "item/fileChange/outputDelta" => {
            let kind = if method == "item/agentMessage/delta" {
                EventKind::MessageDelta
            } else {
                EventKind::Output
            };
            if fields.get("delta").and_then(Value::as_str).is_none() {
                return Err(Error::InvalidRequest("delta must be a string"));
            }
            (
                kind,
                Some(required(fields, "turnId")?),
                Some(required(fields, "itemId")?),
            )
        }
        "turn/diff/updated" => {
            if fields.get("diff").and_then(Value::as_str).is_none() {
                return Err(Error::InvalidRequest("diff must be a string"));
            }
            (EventKind::Diff, Some(required(fields, "turnId")?), None)
        }
        "turn/started" | "turn/completed" => {
            let turn = object(
                fields
                    .get("turn")
                    .ok_or(Error::InvalidRequest("missing turn"))?,
            )?;
            let kind = if required(turn, "status")? == "failed" {
                EventKind::Error
            } else {
                EventKind::Execution
            };
            (kind, Some(required(turn, "id")?), None)
        }
        "item/started" | "item/completed" => {
            let item = object(
                fields
                    .get("item")
                    .ok_or(Error::InvalidRequest("missing item"))?,
            )?;
            let kind = match required(item, "type")?.as_str() {
                "agentMessage" | "userMessage" | "reasoning" => EventKind::Message,
                "commandExecution" | "mcpToolCall" | "dynamicToolCall" => EventKind::Command,
                "fileChange" => EventKind::Diff,
                "collabAgentToolCall" => EventKind::Subagent,
                _ => EventKind::Other,
            };
            (
                kind,
                Some(required(fields, "turnId")?),
                Some(required(item, "id")?),
            )
        }
        "item/commandExecution/requestApproval"
        | "item/fileChange/requestApproval"
        | "item/permissions/requestApproval"
        | "item/tool/requestUserInput" => (
            EventKind::Decision,
            Some(required(fields, "turnId")?),
            Some(required(fields, "itemId")?),
        ),
        "serverRequest/resolved" => (EventKind::Decision, None, None),
        "error" => (EventKind::Error, text(fields, "turnId")?, None),
        _ => {
            return Err(Error::Unsupported(
                "Codex notification has no event mapping",
            ));
        }
    };
    Ok(Event {
        kind,
        name: method.into(),
        session_id,
        turn_id,
        item_id,
        detail: None,
        payload: native::domain(&params)?,
        checkpoint: None,
    })
}

fn object(value: &Value) -> Result<&Map<String, Value>, Error> {
    value
        .as_object()
        .ok_or(Error::InvalidRequest("expected an object"))
}

fn only(fields: &Map<String, Value>, allowed: &[&str]) -> Result<(), Error> {
    if fields.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(Error::Unsupported(
            "parameters have no exact native mapping",
        ));
    }
    Ok(())
}

fn required(fields: &Map<String, Value>, name: &'static str) -> Result<String, Error> {
    text(fields, name)?.ok_or(Error::InvalidRequest(name))
}

fn text(fields: &Map<String, Value>, name: &'static str) -> Result<Option<String>, Error> {
    match fields.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.is_empty() => Ok(Some(value.clone())),
        _ => Err(Error::InvalidRequest(name)),
    }
}

fn flag(fields: &Map<String, Value>, name: &'static str) -> Result<bool, Error> {
    match fields.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err(Error::InvalidRequest(name)),
    }
}

fn limit(fields: &Map<String, Value>, max: u32) -> Result<Option<u32>, Error> {
    match fields.get("limit") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .filter(|value| (1..=u64::from(max)).contains(value))
            .map(|value| Some(value as u32))
            .ok_or(Error::InvalidRequest("limit out of range")),
    }
}
