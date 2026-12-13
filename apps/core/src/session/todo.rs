use super::{key, prompt_cache::sha256, store::Service};
use std::ops::Bound;
use ycoding_schema::{
    DomainEncode, JsonValue, LosslessString, ObjectEncoder, session, session_todo, stringify_json,
};
use ycoding_store::{
    Error, KeyPart, TableSpec,
    session::{SessionTable, Todo as TodoRow, TodoState, TodoStateTable, TodoTable},
    tuple_key,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Todo {
    pub content: LosslessString,
    pub status: LosslessString,
    pub priority: LosslessString,
}

impl Service {
    pub fn todos(&self, id: &session::Id) -> Result<Vec<Todo>, Error> {
        self.pipeline.todos_now(&self.client, id)
    }

    pub async fn todos_staged_async(&self, id: &session::Id) -> Result<Vec<Todo>, Error> {
        Ok(std::sync::Arc::unwrap_or_clone(
            self.pipeline.todos(id).await?,
        ))
    }

    pub(super) fn todos_in(
        snapshot: &ycoding_store::Snapshot,
        id: &session::Id,
    ) -> Result<Vec<Todo>, Error> {
        let prefix = key(id.as_lossless());
        let end = super::usage_read::upper(&prefix);
        let mut after = None;
        let mut todos = Vec::new();
        loop {
            let rows = snapshot.scan::<TodoTable>(
                after
                    .as_deref()
                    .map_or(Bound::Included(prefix.as_slice()), Bound::Excluded),
                Bound::Excluded(&end),
                128,
            )?;
            let done = rows.len() < 128;
            after = rows.last().map(TodoTable::primary_key);
            todos.extend(rows.into_iter().map(|row| Todo {
                content: row.content,
                status: row.status,
                priority: row.priority,
            }));
            if done {
                return Ok(todos);
            }
        }
    }

    pub async fn update_todos(
        &self,
        id: &session::Id,
        todos: &[session_todo::Info],
    ) -> Result<(), Error> {
        let session_id = id.as_lossless().clone();
        let rows = todos
            .iter()
            .zip(0_i64..)
            .map(|(todo, position)| (todo.clone(), position))
            .collect::<Vec<_>>();
        let digest = sha256(&stringify_json(&JsonValue::Array(
            rows.iter()
                .map(|(todo, position)| {
                    ObjectEncoder::new()
                        .field("content", &todo.content)
                        .field("status", &todo.status)
                        .field("priority", &todo.priority)
                        .field("position", &(*position as f64))
                        .finish()
                })
                .collect(),
        )));
        let now = chrono::Utc::now().timestamp_millis();
        self.client
            .submit(move |tx| {
                let primary = key(&session_id);
                if tx.get::<SessionTable>(&primary)?.is_none() {
                    return Err(Error::Domain {
                        kind: "not_found",
                        message: "Session not found",
                    });
                }
                let position_key =
                    |position| tuple_key(&[KeyPart::String(&session_id), KeyPart::I64(position)]);
                let mut tail = rows.len() as i64;
                while tx.delete::<TodoTable>(&position_key(tail))? {
                    tail += 1;
                }
                let end = super::usage_read::upper(&primary);
                let first = position_key(0);
                let rest = position_key(tail);
                for (start, stop) in [(&primary, &first), (&rest, &end)] {
                    loop {
                        let stale = tx.scan::<TodoTable>(
                            Bound::Included(start),
                            Bound::Excluded(stop),
                            128,
                        )?;
                        let done = stale.len() < 128;
                        for row in stale {
                            tx.delete::<TodoTable>(&TodoTable::primary_key(&row))?;
                        }
                        if done {
                            break;
                        }
                    }
                }
                for (todo, position) in &rows {
                    TodoTable::put(
                        tx,
                        &TodoRow {
                            session_id: session_id.clone(),
                            content: todo.content.clone(),
                            status: literal(&todo.status)?,
                            priority: literal(&todo.priority)?,
                            position: *position,
                            time_created: now,
                            time_updated: now,
                        },
                    )?;
                }
                let revision = tx
                    .get::<TodoStateTable>(&primary)?
                    .map_or(1, |state| state.revision + 1);
                TodoStateTable::put(
                    tx,
                    &TodoState {
                        session_id,
                        revision,
                        digest: digest.into(),
                        time_updated: now,
                    },
                )
            })?
            .await
    }
}

fn literal(value: &impl DomainEncode) -> Result<LosslessString, Error> {
    match value.encode() {
        JsonValue::String(text) => Ok(text),
        _ => Err(Error::Rejected("Todo literal is not a string")),
    }
}
