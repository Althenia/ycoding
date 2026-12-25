use super::{
    native::definition,
    session_action::{authorize_control, decode, invalid, output},
};
use crate::{
    session::{
        history::Earlier,
        key,
        lifecycle::{self, Change},
        store,
    },
    tools::{
        context::{Context, policy::LeafPolicy},
        registry::{ExternalSupport, Failure, Tool, ToolFuture},
    },
};
use std::sync::Arc;
use ycoding_ai::llm::ToolDefinition;
use ycoding_schema::{
    JsonValue, LosslessString, ObjectDecoder, ObjectEncoder, schema::NonNegativeInt,
    session_message, stringify_json,
};

pub struct SessionControl {
    pub sessions: store::Service,
    pub policy: Arc<LeafPolicy>,
}

impl Tool for SessionControl {
    fn external_support(&self) -> ExternalSupport {
        ExternalSupport::Unsupported
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        definition(name, include_str!("session-control.tool.json"))
    }
    fn permission(&self) -> Option<&str> {
        Some("session_control")
    }
    fn settle(&self, value: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let input = decode(&value)?;
            let action = input
                .tag(
                    "action",
                    &["get", "todos", "history", "rename", "pin", "unpin"],
                )
                .map_err(invalid)?;
            let action = action.as_str().unwrap_or_default();
            if let JsonValue::Object(fields) = &value
                && fields.iter().any(|(key, _)| {
                    let fields: &[&str] = match action {
                        "rename" => &["title", "expectedTitle"],
                        "history" => &["search", "before", "messageID", "offset"],
                        _ => &[],
                    };
                    !key.as_str()
                        .is_some_and(|key| key == "action" || fields.contains(&key))
                })
            {
                return Err(Failure::message("Unexpected Session control field"));
            }
            let (change, expected) = match action {
                "rename" => {
                    let title: LosslessString = input.field("title").map_err(invalid)?;
                    if !lifecycle::valid_title(&title) {
                        return Err(Failure::message(
                            "Supply a trimmed, control-free title of 1–120 characters",
                        ));
                    }
                    (
                        Some(Change::Rename(title)),
                        Some(input.field("expectedTitle").map_err(invalid)?),
                    )
                }
                "pin" => (Some(Change::Pin), None),
                "unpin" => (Some(Change::Unpin), None),
                _ => (None, None),
            };
            let earlier = (action == "history").then(|| earlier(&input)).transpose()?;
            if context.cancellation.is_cancelled() {
                return Err(Failure::Cancelled);
            }
            let id = &context.session_id;
            let read = || async {
                self.sessions
                    .get_async(id)
                    .await
                    .map_err(defect)?
                    .ok_or_else(|| Failure::message("Session not found"))
            };
            let pin = if change.is_some() {
                let before = read().await?;
                if before.parent_id.is_some() || before.time.archived.is_some() {
                    return Err(Failure::message(
                        "Only an unarchived root Session can change its metadata",
                    ));
                }
                before.time.pinned.map(|time| time.epoch_millis())
            } else {
                None
            };
            let _reservation =
                authorize_control(&self.policy, &context, "session_control", action, &value)
                    .await?;
            let response = ObjectEncoder::new()
                .field("action", action)
                .field("sessionID", id);
            let result = if action == "todos" {
                let todos = self.sessions.todos_shared(id).await.map_err(defect)?;
                let items = todos
                    .iter()
                    .map(|todo| {
                        ObjectEncoder::new()
                            .field("content", &todo.content)
                            .field("status", &todo.status)
                            .field("priority", &todo.priority)
                            .finish()
                    })
                    .collect::<Vec<_>>();
                response.field("todos", &items).finish()
            } else if let Some(earlier) = earlier {
                let until = context.source.assistant();
                let until = until.map(|source| source.message_id.clone());
                let excerpt = self
                    .sessions
                    .earlier_async(id, until, earlier)
                    .await
                    .map_err(|error| match error {
                        ycoding_store::Error::Domain { message, .. } => Failure::message(message),
                        error => defect(error),
                    })?;
                let response = response
                    .field("found", &excerpt.piece.is_some())
                    .optional("before", &excerpt.before);
                match excerpt.piece {
                    None => response.finish(),
                    Some(piece) => response
                        .field("messageID", &piece.message)
                        .field("role", &piece.role)
                        .field("created", &(piece.created as f64))
                        .optional("match", &piece.found.map(|at| at as f64))
                        .field("offset", &(piece.part.offset() as f64))
                        .optional("next", &piece.part.next().map(|at| at as f64))
                        .field("total", &(piece.part.total as f64))
                        .field("text", &LosslessString::from(piece.part.text))
                        .finish(),
                }
            } else if let Some(change) = change {
                let committed = self
                    .sessions
                    .change_current(id, change, expected, pin, context.cancellation.clone())
                    .await
                    .map_err(defect)?;
                if !committed {
                    if context.cancellation.is_cancelled() {
                        return Err(Failure::Cancelled);
                    }
                    return Err(Failure::message(
                        "Session changed; read it again before choosing a change",
                    ));
                }
                let current = read().await?;
                response
                    .field("title", &current.title)
                    .field("pinned", &current.time.pinned.is_some())
                    .finish()
            } else {
                let client = self.sessions.client.clone();
                let target = id.clone();
                crate::exec::spawn_read_blocking(move || {
                    let snapshot = client.snapshot().map_err(defect)?;
                    let row = snapshot
                        .get::<ycoding_store::session::SessionTable>(&key(target.as_lossless()))
                        .map_err(defect)?
                        .ok_or_else(|| Failure::message("Session not found"))?;
                    let model = row
                        .model
                        .as_ref()
                        .map(ycoding_store::session::Document::domain)
                        .transpose()
                        .map_err(defect)?;
                    Ok::<_, Failure>(
                        lifecycle::control_fields(&snapshot, &target, &row)
                            .map_err(defect)?
                            .field("action", "get")
                            .optional("model", &model)
                            .finish(),
                    )
                })
                .await
                .map_err(defect)??
            };
            let message = stringify_json(&result);
            Ok(output(result, message))
        })
    }
}

fn earlier(input: &ObjectDecoder<'_>) -> Result<Earlier, Failure> {
    let search: Option<LosslessString> = input.optional("search").map_err(invalid)?;
    let message: Option<session_message::Id> = input.optional("messageID").map_err(invalid)?;
    let before: Option<LosslessString> = input.optional("before").map_err(invalid)?;
    let offset: Option<NonNegativeInt> = input.optional("offset").map_err(invalid)?;
    match (search, message) {
        (Some(search), None) if offset.is_none() && (1..=200).contains(&search.len()) => {
            Ok(Earlier::Search(
                search.to_utf8().unwrap_or_default(),
                before.map(|before| before.to_utf8().unwrap_or_default()),
            ))
        }
        (None, Some(message)) if before.is_none() => Ok(Earlier::At(
            message,
            offset.map_or(0, |offset| offset.get() as u64),
        )),
        _ => Err(Failure::message(
            "Use search (1–200 characters, optionally with before) or messageID (optionally with offset)",
        )),
    }
}

fn defect(error: impl std::fmt::Display) -> Failure {
    Failure::Defect(error.to_string())
}
