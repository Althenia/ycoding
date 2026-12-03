use super::{check_workspace, native_string, session_read, subagent_path};
use crate::{Fault, Runtime};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use ycoding_client::Scope;

pub(super) struct Ancestry {
    pub root: String,
    pub children: Vec<String>,
}

impl Ancestry {
    async fn role<R: Runtime>(&self, runtime: &R) -> Result<Option<String>, Fault> {
        let Some((id, ancestors)) = self.children.split_last() else {
            return Ok(None);
        };
        let parent = ancestors.last().unwrap_or(&self.root);
        let mut pages = TaskPages::default();
        while let Some(tasks) = pages.next(runtime, parent).await? {
            if let Some(task) = tasks.iter().find(|task| task["sessionID"] == id.as_str()) {
                return Ok(Some(native_string(task, "agent")?.to_owned()));
            }
        }
        Ok(None)
    }

    pub(super) async fn project<R: Runtime>(
        &self,
        runtime: &R,
        info: &Value,
        mut thread: Value,
    ) -> Result<Value, Fault> {
        thread["sessionId"] = json!(self.root);
        if let Some(role) = self.role(runtime).await? {
            self.project_managed(info, &role, &mut thread)?;
        }
        Ok(thread)
    }

    pub(super) fn project_managed(
        &self,
        info: &Value,
        role: &str,
        thread: &mut Value,
    ) -> Result<(), Fault> {
        let nickname = native_string(info, "title")?;
        let path = self.path();
        thread["sessionId"] = json!(self.root);
        thread["threadSource"] = json!("subagent");
        thread["agentNickname"] = json!(nickname);
        thread["agentRole"] = json!(role);
        thread["source"] = json!({"subAgent":{"thread_spawn":{
            "parent_thread_id":info["parentID"],"depth":self.children.len(),"agent_path":path,
            "agent_nickname":nickname,"agent_role":role
        }}});
        Ok(())
    }

    fn path(&self) -> String {
        subagent_path(self.children.iter().map(String::as_str))
    }
}

pub(crate) async fn authorized_subagent_path<R: Runtime>(
    runtime: &R,
    directory: &str,
    id: &str,
) -> Result<Option<String>, Fault> {
    let info = session_read(runtime, "session.get", id).await?;
    if info["id"] != id {
        return Err(Fault::internal("Runtime returned the wrong Session"));
    }
    let ancestry = ancestry(runtime, directory, &info).await?;
    Ok(ancestry.role(runtime).await?.map(|_| ancestry.path()))
}

pub(super) async fn ancestry<R: Runtime>(
    runtime: &R,
    directory: &str,
    info: &Value,
) -> Result<Ancestry, Fault> {
    check_workspace(info, directory)?;
    let mut id = native_string(info, "id")?.to_owned();
    let mut parent = parent_id(info)?;
    let mut seen = BTreeSet::from([id.clone()]);
    let mut children = Vec::new();
    while let Some(next) = parent {
        if !seen.insert(next.clone()) {
            return Err(Fault::internal("Session ancestry contains a cycle"));
        }
        let info = session_read(runtime, "session.get", &next).await?;
        if info["id"] != next {
            return Err(Fault::internal("Runtime returned the wrong parent Session"));
        }
        check_workspace(&info, directory)?;
        children.push(id);
        id = next;
        parent = parent_id(&info)?;
    }
    children.reverse();
    Ok(Ancestry { root: id, children })
}

fn parent_id(info: &Value) -> Result<Option<String>, Fault> {
    if info["parentID"].is_null() {
        return Ok(None);
    }
    Ok(Some(native_string(info, "parentID")?.to_owned()))
}

#[derive(Default)]
pub(super) struct TaskPages {
    seen: BTreeSet<String>,
    cursor: Option<String>,
    complete: bool,
}

impl TaskPages {
    pub(super) async fn next<R: Runtime>(
        &mut self,
        runtime: &R,
        parent: &str,
    ) -> Result<Option<Vec<Value>>, Fault> {
        if self.complete {
            return Ok(None);
        }
        let mut query = json!({"limit":10});
        if let Some(cursor) = &self.cursor {
            query["cursor"] = json!(cursor);
        }
        let mut page = runtime
            .call(
                "session.subagent.list",
                Scope::Session(parent.into()),
                json!({"params":{"parentID":parent},"query":query}),
            )
            .await?;
        let tasks = page["data"]
            .as_array_mut()
            .map(std::mem::take)
            .ok_or_else(|| Fault::internal("Runtime returned invalid subagent inventory"))?;
        if tasks.iter().any(|task| task["parentID"] != parent) {
            return Err(Fault::internal("Subagent inventory owner mismatch"));
        }
        if page["cursor"]["next"].is_null() {
            self.complete = true;
        } else {
            let cursor = native_string(&page["cursor"], "next")?.to_owned();
            if !self.seen.insert(cursor.clone()) {
                return Err(Fault::internal(
                    "Runtime repeated a subagent inventory cursor",
                ));
            }
            self.cursor = Some(cursor);
        }
        Ok(Some(tasks))
    }
}
