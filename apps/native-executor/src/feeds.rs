use crate::{
    Fault, Runtime,
    decisions::Decisions,
    native::{self, Native},
    projection::Projection,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use tokio::{sync::mpsc, task::JoinHandle};
use ycoding_client::Scope;

pub struct Update {
    thread: String,
    generation: u64,
    event: Result<Value, Fault>,
}
struct Watch {
    generation: u64,
    cursor: Option<u64>,
    roots: BTreeSet<String>,
    parent: Option<String>,
    task: JoinHandle<()>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct Feeds {
    pub projection: Projection,
    pub decisions: Decisions,
    watches: BTreeMap<String, Watch>,
    opened: BTreeSet<String>,
    send: mpsc::Sender<Update>,
    pub receive: mpsc::Receiver<Update>,
    generation: u64,
}

impl Default for Feeds {
    fn default() -> Self {
        let (send, receive) = mpsc::channel(128);
        Self {
            projection: Projection::default(),
            decisions: Decisions::default(),
            watches: BTreeMap::new(),
            opened: BTreeSet::new(),
            send,
            receive,
            generation: 0,
        }
    }
}

impl Feeds {
    pub fn subscribed(&self, id: &str) -> bool {
        self.opened.contains(id)
    }
    pub fn loaded(&self) -> impl Iterator<Item = &String> {
        self.opened.iter()
    }
    pub fn close(&mut self, id: &str) -> bool {
        let existed = self.opened.remove(id);
        let mut removed = Vec::new();
        self.watches.retain(|thread, watch| {
            watch.roots.remove(id);
            if watch.roots.is_empty() {
                removed.push(thread.clone());
                false
            } else {
                true
            }
        });
        for key in removed {
            self.decisions.close(&key);
            self.projection.forget(&key);
        }
        existed
    }
    pub async fn open(&mut self, native: &Native, id: &str) -> Result<Vec<Value>, Fault> {
        let notices = self
            .expand(native, id, BTreeSet::from([id.to_owned()]))
            .await?;
        self.opened.insert(id.to_owned());
        Ok(notices)
    }
    async fn expand(
        &mut self,
        native: &Native,
        start: &str,
        roots: BTreeSet<String>,
    ) -> Result<Vec<Value>, Fault> {
        let mut frames = Vec::new();
        let mut queue = VecDeque::from([start.to_owned()]);
        let mut visited = BTreeSet::new();
        let mut attached = Vec::new();
        while let Some(thread) = queue.pop_front() {
            if !visited.insert(thread.clone()) {
                continue;
            }
            if let Some(watch) = self.watches.get_mut(&thread) {
                watch.roots.extend(roots.iter().cloned());
            } else {
                if thread != start && native.workspace_session(&thread).await?.is_none() {
                    continue;
                }
                frames.extend(self.attach(native, &thread, roots.clone()).await?);
            }
            queue.extend(children(native, &thread).await?);
            attached.push(thread);
        }
        for thread in attached {
            frames.extend(self.refresh_decisions(native, &thread).await?);
        }
        Ok(frames)
    }
    async fn attach(
        &mut self,
        native: &Native,
        id: &str,
        roots: BTreeSet<String>,
    ) -> Result<Vec<Value>, Fault> {
        let info = native.authorize(id).await?;
        let directory = info["location"]["directory"]
            .as_str()
            .ok_or_else(|| Fault::internal("Native thread has no workspace directory"))?;
        let agent_path =
            crate::lifecycle::authorized_activity_path(native, directory, &info).await?;
        let mut live = native.stream(id, false).await?;
        let snapshot = crate::lifecycle::snapshot(native, id).await?;
        let watermark = &snapshot["watermark"];
        if snapshot["session"]["id"] != id
            || watermark["aggregateID"] != id
            || watermark["type"] != "log.synced"
            || snapshot["sourceEpoch"] != native.client().await?.source_epoch()
        {
            return Err(Fault::internal(
                "Thread snapshot source or watermark mismatch",
            ));
        }
        let after = match watermark.get("seq") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_u64()
                    .ok_or_else(|| Fault::internal("Invalid snapshot sequence"))?,
            ),
        };
        let mut log = native.stream(id, true).await?;
        self.projection.set_agent_path(id, agent_path);
        let mut frames = Vec::new();
        let mut synced = false;
        while let Some(row) = log.next().await.map_err(native::fault)? {
            let event = native::value(row)?;
            if event["type"] == "log.synced" {
                synced = true;
                break;
            }
            if event["type"] == "server.connected" {
                continue;
            }
            if event["durable"]["seq"]
                .as_u64()
                .is_some_and(|seq| Some(seq) <= after)
            {
                if event["sourceEpoch"] != snapshot["sourceEpoch"] {
                    return Err(Fault::internal("Durable history source mismatch"));
                }
                frames.extend(self.projection.event(id, &event)?.into_iter().filter(|f| {
                    f["params"]["threadId"]
                        .as_str()
                        .is_some_and(|thread| thread != id && self.opened.contains(thread))
                }));
                frames.extend(self.decisions.observe_settlement(&event)?);
            }
        }
        if !synced {
            return Err(Fault::internal("Durable history did not synchronize"));
        }
        self.projection.prime(id, &snapshot)?;
        self.generation += 1;
        let generation = self.generation;
        let thread = id.to_owned();
        let send = self.send.clone();
        let task = tokio::spawn(async move {
            loop {
                let event = match live.next().await {
                    Ok(Some(row)) => native::value(row),
                    Ok(None) => Err(Fault::internal("Native event stream closed")),
                    Err(e) => Err(native::fault(e)),
                };
                let stop = event.is_err();
                if send
                    .send(Update {
                        thread: thread.clone(),
                        generation,
                        event,
                    })
                    .await
                    .is_err()
                    || stop
                {
                    break;
                }
            }
        });
        self.watches.insert(
            id.into(),
            Watch {
                generation,
                cursor: after,
                roots,
                parent: snapshot["session"]["parentID"].as_str().map(str::to_owned),
                task,
            },
        );
        Ok(frames)
    }
    pub async fn update(&mut self, native: &Native, update: Update) -> Result<Vec<Value>, Fault> {
        let id = update.thread;
        let Some(watch) = self
            .watches
            .get_mut(&id)
            .filter(|w| w.generation == update.generation)
        else {
            return Ok(Vec::new());
        };
        let event = update.event?;
        let kind = event["type"]
            .as_str()
            .ok_or_else(|| Fault::internal("Native event type missing"))?;
        if kind == "server.connected" {
            return Ok(Vec::new());
        }
        if !event["durable"].is_null() {
            let seq = event["durable"]["seq"]
                .as_u64()
                .ok_or_else(|| Fault::internal("Missing durable event sequence"))?;
            if event["durable"]["aggregateID"] != id {
                return Err(Fault::internal("Event owner mismatch"));
            }
            if Some(seq) <= watch.cursor {
                return Ok(Vec::new());
            }
            watch.cursor = Some(seq);
        }
        let roots = watch.roots.clone();
        let parent = watch.parent.clone();
        if matches!(
            kind,
            "session.moved" | "session.location.changed" | "session.updated"
        ) {
            native.authorize(&id).await?;
        }
        let mut frames = self.projection.event(&id, &event)?;
        frames.extend(self.decisions.observe_settlement(&event)?);
        if kind == "session.tool.success" {
            for child in children(native, &id).await? {
                if !self.watches.contains_key(&child)
                    && native.workspace_session(&child).await?.is_some()
                {
                    frames.extend(self.expand(native, &child, roots.clone()).await?);
                }
            }
        }
        if [
            "session.task.",
            "session.permission.",
            "permission.",
            "session.guardrail.",
            "guardrail.",
            "session.question.",
            "question.",
            "session.form.",
            "form.",
            "session.review.",
        ]
        .iter()
        .any(|p| kind.starts_with(p))
        {
            let mut owners = roots;
            owners.insert(id.clone());
            if kind.starts_with("session.task.")
                && let Some(parent) = parent
                && self.watches.contains_key(&parent)
            {
                owners.insert(parent);
            }
            for owner in owners {
                frames.extend(self.refresh_decisions(native, &owner).await?);
            }
        } else if self.decisions.has_live_input(&id)
            && matches!(
                kind,
                "session.execution.started"
                    | "session.execution.succeeded"
                    | "session.execution.failed"
                    | "session.execution.interrupted"
                    | "session.input.promoted"
                    | "session.input.consumed"
                    | "session.step.started"
                    | "session.step.ended"
                    | "session.step.failed"
                    | "session.tool.called"
                    | "session.tool.success"
                    | "session.tool.failed"
            )
        {
            frames.extend(self.refresh_decisions(native, &id).await?);
        }
        frames.retain(|f| {
            f["params"]["threadId"]
                .as_str()
                .is_some_and(|id| self.watches.contains_key(id))
        });
        Ok(frames)
    }

    async fn refresh_decisions(
        &mut self,
        native: &Native,
        thread: &str,
    ) -> Result<Vec<Value>, Fault> {
        self.decisions
            .refresh(native, &self.projection, thread, thread)
            .await
    }
}

async fn children(native: &Native, id: &str) -> Result<Vec<String>, Fault> {
    let mut result = Vec::new();
    let mut cursor = Value::Null;
    let mut seen = BTreeSet::new();
    loop {
        let mut query = json!({"limit":10});
        if !cursor.is_null() {
            query["cursor"] = cursor;
        }
        let page = native
            .call(
                "session.subagent.list",
                Scope::Session(id.into()),
                json!({"params":{"parentID":id},"query":query}),
            )
            .await?;
        for child in page["data"]
            .as_array()
            .ok_or_else(|| Fault::internal("Invalid child inventory"))?
        {
            if child["parentID"] != id {
                return Err(Fault::internal("Child inventory owner mismatch"));
            }
            result.push(
                child["sessionID"]
                    .as_str()
                    .ok_or_else(|| Fault::internal("Missing child identity"))?
                    .into(),
            );
        }
        cursor = page["cursor"]["next"].clone();
        if cursor.is_null() {
            return Ok(result);
        }
        if !cursor.is_string() || !seen.insert(cursor.clone().to_string()) {
            return Err(Fault::internal("Invalid child inventory cursor"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "ses_attach";

    struct PendingInventory;

    impl Runtime for PendingInventory {
        async fn call(
            &self,
            operation: &'static str,
            scope: Scope,
            body: Value,
        ) -> Result<Value, Fault> {
            if operation == "session.subagent.list" {
                assert_eq!(scope, Scope::Session(SESSION.into()));
                assert_eq!(
                    body,
                    json!({"params":{"parentID":SESSION},"query":{"limit":10}})
                );
                return Ok(json!({"data":[],"cursor":{}}));
            }
            assert_eq!(
                scope,
                if operation == "session.form.list" {
                    Scope::Form(SESSION.into())
                } else {
                    Scope::Session(SESSION.into())
                }
            );
            assert_eq!(body, json!({"params":{"sessionID":SESSION}}));
            Ok(match operation {
                "session.get" => {
                    json!({"id":SESSION,"projectID":"proj_attach","time":{},"location":{"directory":"/fixture"}})
                }
                "session.permission.list" => {
                    json!([{"id":"per_attach","sessionID":SESSION,"action":"edit","resources":["/fixture/a"]}])
                }
                "session.guardrail.request.list"
                | "session.question.list"
                | "session.form.list"
                | "session.review.list" => json!([]),
                _ => panic!("unexpected native operation {operation}"),
            })
        }
    }

    #[tokio::test]
    async fn live_settlement_covered_by_attach_snapshot_closes_the_exact_request_once() {
        let mut feeds = Feeds::default();
        feeds.projection.prime(SESSION, &json!({"session":{"id":SESSION},"sourceEpoch":"fixture","watermark":{"aggregateID":SESSION,"type":"log.synced","seq":7},"messages":[]})).unwrap();
        feeds.watches.insert(
            SESSION.into(),
            Watch {
                generation: 1,
                cursor: Some(7),
                roots: BTreeSet::from([SESSION.into()]),
                parent: None,
                task: tokio::spawn(std::future::pending()),
            },
        );
        let requests = feeds
            .decisions
            .refresh(&PendingInventory, &feeds.projection, SESSION, SESSION)
            .await
            .unwrap();
        let id = &requests[0]["id"];
        let native = Native::new("unused-registration".into(), "/fixture".into());
        let update = |generation, epoch| Update {
            thread: SESSION.into(),
            generation,
            event: Ok(
                json!({"id":"evt_attach","type":"session.dots.decision.settled","created":7,"sourceEpoch":epoch,"durable":{"aggregateID":SESSION,"seq":7},"data":{"sessionID":SESSION,"target":{"kind":"permission","requestID":"per_attach"}}}),
            ),
        };
        assert!(
            feeds
                .update(&native, update(0, "fixture"))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            feeds.update(&native, update(1, "fixture")).await.unwrap(),
            vec![
                json!({"method":"serverRequest/resolved","params":{"threadId":SESSION,"requestId":id}})
            ]
        );
        assert!(
            feeds
                .update(&native, update(1, "fixture"))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            feeds
                .update(&native, update(1, "wrong-epoch"))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn unsubscribing_an_unopened_child_keeps_the_parent_activity_feed() {
        let mut feeds = Feeds::default();
        feeds.opened.insert("parent".into());
        feeds.watches.insert(
            "child".into(),
            Watch {
                generation: 1,
                cursor: None,
                roots: BTreeSet::from(["parent".into()]),
                parent: Some("parent".into()),
                task: tokio::spawn(std::future::pending()),
            },
        );
        assert!(!feeds.close("child"));
        assert!(feeds.watches.contains_key("child"));
        assert!(feeds.close("parent"));
        assert!(feeds.watches.is_empty());
    }
}
