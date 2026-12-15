use super::{
    native::definition,
    session_action::{authorize_control, decode, invalid, output},
};
use crate::{
    session::{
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
use ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, stringify_json};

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
                .tag("action", &["get", "todos", "rename", "pin", "unpin"])
                .map_err(invalid)?;
            let action = action.as_str().unwrap_or_default();
            if let JsonValue::Object(fields) = &value
                && fields.iter().any(|(key, _)| {
                    key.as_str() != Some("action")
                        && !(action == "rename"
                            && matches!(key.as_str(), Some("title" | "expectedTitle")))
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

fn defect(error: impl std::fmt::Display) -> Failure {
    Failure::Defect(error.to_string())
}
