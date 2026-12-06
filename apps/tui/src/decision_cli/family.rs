use super::{
    Result,
    command::MAX_SEQ,
    error,
    native::{self, Readers},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use ycoding_client::Client;

const LIMIT: usize = 64;
pub(super) const AHEAD: &str = "Checkpoint cursor is ahead of current Session history; restart without --checkpoint and its --after cursor";

#[derive(Clone)]
pub(super) struct Checkpoint {
    pub epoch: String,
    pub cursors: Cursors,
}
pub(super) type Cursors = BTreeMap<String, Option<u64>>;

impl Checkpoint {
    pub fn decode(value: &str, root: &str, after: Option<u64>) -> Result<Self> {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        if value.is_empty() || value.len() > 64 * 1024 {
            return Err(error("Invalid checkpoint encoding or size"));
        }
        let mut bits = 0_u32;
        let mut count = 0;
        let mut decoded = Vec::with_capacity(value.len() * 3 / 4);
        for byte in value.bytes() {
            let chunk = ALPHABET
                .iter()
                .position(|c| *c == byte)
                .ok_or_else(|| error("Invalid checkpoint encoding or size"))?;
            bits = (bits << 6) | chunk as u32;
            count += 6;
            if count >= 8 {
                count -= 8;
                decoded.push((bits >> count) as u8);
            }
        }
        let data: Value =
            serde_json::from_slice(&decoded).map_err(|_| error("Invalid checkpoint JSON"))?;
        keys(
            &data,
            &["version", "rootSessionID", "sourceEpoch", "cursors"],
        )?;
        if data["version"] != 1 {
            return Err(error("Unsupported checkpoint version"));
        }
        if data["rootSessionID"] != root {
            return Err(error("Mismatched checkpoint root"));
        }
        let epoch = data["sourceEpoch"]
            .as_str()
            .filter(|value| !value.trim().is_empty() && value.encode_utf16().count() <= 256)
            .ok_or_else(|| error("Invalid checkpoint epoch"))?;
        let list = data["cursors"]
            .as_array()
            .filter(|list| !list.is_empty() && list.len() <= LIMIT)
            .ok_or_else(|| error("Invalid checkpoint Session IDs"))?;
        let mut cursors = Cursors::new();
        for entry in list {
            keys(entry, &["sessionID", "after"])?;
            let id = entry["sessionID"]
                .as_str()
                .filter(|id| id.starts_with("ses") && id.encode_utf16().count() <= 256)
                .ok_or_else(|| error("Invalid checkpoint Session IDs"))?;
            let cursor = entry
                .get("after")
                .map(|seq| {
                    seq.as_u64()
                        .filter(|seq| *seq <= MAX_SEQ)
                        .ok_or_else(|| error("Invalid checkpoint cursor"))
                })
                .transpose()?;
            if cursors.insert(id.into(), cursor).is_some() {
                return Err(error("Invalid checkpoint Session IDs"));
            }
        }
        let cursor = cursors
            .get(root)
            .ok_or_else(|| error("Missing checkpoint root cursor"))?;
        if after.is_some() && after != *cursor {
            return Err(error("--after conflicts with checkpoint"));
        }
        Ok(Self {
            epoch: epoch.into(),
            cursors,
        })
    }

    fn encode(&self, root: &str) -> String {
        let data = json!({"version":1,"rootSessionID":root,"sourceEpoch":self.epoch,"cursors":cursor_values(&self.cursors)});
        crate::terminal::base64(data.to_string().as_bytes())
            .trim_end_matches('=')
            .replace('+', "-")
            .replace('/', "_")
    }
}

fn keys(value: &Value, allowed: &[&str]) -> Result<()> {
    if value
        .as_object()
        .is_some_and(|values| values.keys().all(|key| allowed.contains(&key.as_str())))
    {
        Ok(())
    } else {
        Err(error("Invalid checkpoint fields"))
    }
}

pub(super) fn cursor_values(cursors: &Cursors) -> Vec<Value> {
    cursors
        .iter()
        .map(|(id, after)| record_cursor(id, *after))
        .collect()
}

fn record_cursor(id: &str, after: Option<u64>) -> Value {
    let mut cursor = json!({"sessionID":id});
    if let Some(after) = after {
        cursor["after"] = json!(after);
    }
    cursor
}

pub(super) struct Members {
    pub ids: Vec<String>,
    pub compactions: BTreeSet<String>,
}

pub(super) async fn discover(
    client: &Client,
    root: &str,
    follow_pages: Option<usize>,
) -> Result<Members> {
    let limit = if follow_pages.is_some() { 8192 } else { LIMIT };
    let mut ids = vec![root.to_owned()];
    let mut matched = BTreeSet::from([root.to_owned()]);
    let mut compactions = BTreeSet::new();
    let mut queue = VecDeque::from([root.to_owned()]);
    let mut pages = 0;
    let max_pages = follow_pages.unwrap_or(LIMIT * 2);
    while let Some(parent) = queue.pop_front() {
        let mut visited = BTreeSet::new();
        let mut query = json!({"parentID":parent,"limit":200});
        loop {
            pages += 1;
            if pages > max_pages {
                return Err(if follow_pages.is_some() {
                    super::follow_state::page_budget("discovery", max_pages)
                } else {
                    error(format!("Family discovery exceeds {max_pages} pages"))
                });
            }
            let page = native::machine(client, "session.list", json!({"query":query})).await?;
            for child in native::array(&page["data"], "data")? {
                let id = native::string(child, "id")?;
                if follow_pages.is_some() && child["parentID"] != parent {
                    continue;
                }
                if !matched.insert(id.into()) {
                    continue;
                }
                if matched.len() > limit {
                    return Err(if follow_pages.is_some() {
                        super::follow_state::failure("budget-exhausted")
                    } else {
                        error(format!("Family exceeds {limit} Sessions"))
                    });
                }
                if follow_pages.is_some() && !super::command::session_id(id) {
                    return Err(super::follow_state::failure("invalid-native-data"));
                }
                if child["agent"] == "compaction" {
                    compactions.insert(id.into());
                }
                ids.push(id.into());
                queue.push_back(id.into());
            }
            let Some(cursor) = page["data"]["cursor"]["next"].as_str() else {
                break;
            };
            if !visited.insert(cursor.to_owned()) {
                return Err(error("Family discovery repeated a page cursor"));
            }
            query["cursor"] = json!(cursor);
        }
    }
    Ok(Members { ids, compactions })
}

struct Entry {
    epoch: String,
    after: Option<u64>,
    change: Option<Value>,
    before: Option<u64>,
    ready: bool,
    attempts: usize,
    reading: bool,
}

#[derive(Default)]
pub(super) struct Watch {
    entries: BTreeMap<String, Entry>,
    saved: Cursors,
    pub scope: Vec<String>,
    epoch: Option<String>,
    baseline: bool,
    pub readers: Readers,
    pub revision: u64,
}

impl Watch {
    pub fn new(root: &str, checkpoint: Option<Checkpoint>) -> Self {
        let mut watch = Self {
            scope: vec![root.into()],
            ..Self::default()
        };
        if let Some(checkpoint) = checkpoint {
            watch.scope = checkpoint.cursors.keys().cloned().collect();
            watch.epoch = Some(checkpoint.epoch);
            watch.saved = checkpoint.cursors;
            watch.baseline = true;
        }
        watch
    }

    pub async fn sync(
        &mut self,
        client: &Client,
        root: &str,
        root_after: Option<u64>,
        reset: bool,
    ) -> Result<()> {
        let ids = discover(client, root, None).await?.ids;
        let retiring: Vec<_> = self
            .entries
            .keys()
            .filter(|id| !ids.contains(id))
            .cloned()
            .collect();
        self.scope = ids;
        if reset {
            self.readers = Readers::default();
            for entry in self.entries.values_mut() {
                entry.reading = false;
            }
        }
        for id in retiring {
            self.entries.remove(&id);
            self.readers.remove(&id);
        }
        for id in &self.scope {
            if self.entries.get(id).is_some_and(|entry| entry.reading) {
                continue;
            }
            let snapshot = native::snapshot(client, id, 1).await?;
            let epoch = native::string(&snapshot, "sourceEpoch")?;
            let watermark = snapshot["watermark"]["seq"].as_u64();
            if id == root {
                self.epoch = Some(epoch.to_owned());
            }
            if self.epoch.as_deref() != Some(epoch) || epoch != client.source_epoch() {
                return Err(error("Family snapshot changed server epoch"));
            }
            let saved = self.saved.get(id).copied();
            if !self.entries.contains_key(id)
                && saved.flatten().is_some_and(|seq| Some(seq) > watermark)
            {
                return Err(error(AHEAD));
            }
            let entry = self.entries.entry(id.clone()).or_insert_with(|| Entry {
                epoch: epoch.into(),
                after: saved.unwrap_or_else(|| {
                    if id == root && root_after.is_some() {
                        root_after
                    } else if self.baseline {
                        None
                    } else {
                        watermark
                    }
                }),
                change: None,
                before: None,
                ready: false,
                attempts: 0,
                reading: false,
            });
            if entry.epoch != epoch {
                if entry.change.take().is_some() {
                    entry.after = entry.before.take();
                }
                entry.ready = false;
                entry.epoch = epoch.into();
            }
            entry.attempts += 1;
            if entry.attempts > 10 {
                return Err(error(format!("Family log keeps closing for {id}")));
            }
            let wire_after = if entry.after > watermark {
                watermark
            } else {
                entry.after
            };
            let stream = native::log(client, id, wire_after, true).await?;
            entry.reading = true;
            self.readers.add(id.clone(), stream);
        }
        self.baseline = true;
        Ok(())
    }

    pub fn log(&mut self, root: &str, (id, event, stream): native::Read) -> Result<bool> {
        let Some(entry) = self.entries.get_mut(&id) else {
            return Ok(false);
        };
        let value = match event {
            Ok(Some(value)) => value,
            Ok(None) => {
                entry.reading = false;
                return Ok(true);
            }
            Err(failure) if native::retryable(&failure) => {
                entry.reading = false;
                return Ok(true);
            }
            Err(failure) => return Err(failure),
        };
        self.readers.add(id.clone(), stream);
        if value["sourceEpoch"] != entry.epoch {
            return Ok(false);
        }
        let kind = native::kind(&value);
        if kind == "log.synced" {
            if value["aggregateID"] == id {
                entry.after = entry.after.max(value["seq"].as_u64());
            }
            return Ok(false);
        }
        let seq = native::sequence(&value);
        if value["durable"]["aggregateID"] != id || seq <= entry.after {
            return Ok(false);
        }
        let before = entry.after;
        entry.after = seq;
        if native::terminal(kind) || id == root && kind == "session.work.completed" {
            entry.before = before;
            entry.change = Some(json!({"sessionID":id,"type":kind,"id":value["id"],"seq":seq}));
            entry.ready = false;
            self.revision += 1;
            return Ok(true);
        }
        if kind == "session.execution.started" && entry.change.is_some() {
            entry.ready = true;
            self.revision += 1;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn notice(&mut self, event: &Value) {
        if event["sourceEpoch"]
            .as_str()
            .is_some_and(|epoch| self.epoch.as_deref() != Some(epoch))
            || native::kind(event) != "session.status"
        {
            return;
        }
        let Some(id) = native::owner(event) else {
            return;
        };
        let Some(entry) = self.entries.get_mut(id) else {
            return;
        };
        if entry.change.is_some() {
            entry.ready = true;
        } else if event["data"]["status"]["type"] == "idle" {
            entry.before = entry.after;
            entry.change = Some(json!({"sessionID":id,"type":"session.status","id":event["id"]}));
            entry.ready = true;
        }
        self.revision += 1;
    }

    pub fn changes(&self, active: &BTreeSet<String>) -> Vec<Value> {
        self.scope
            .iter()
            .filter_map(|id| {
                let entry = self.entries.get(id)?;
                (entry.ready || !active.contains(id))
                    .then_some(entry.change.as_ref())
                    .flatten()
                    .cloned()
            })
            .collect()
    }

    pub fn needs_readers(&self) -> bool {
        self.entries.values().any(|entry| !entry.reading)
    }

    pub fn checkpoint(
        &self,
        root: &str,
        after: Option<u64>,
        delivered: &[Value],
    ) -> Option<String> {
        let epoch = self.epoch.clone()?;
        let cursors = self
            .scope
            .iter()
            .map(|id| {
                let seq = if id == root {
                    after
                } else if let Some(entry) = self.entries.get(id) {
                    if entry
                        .change
                        .as_ref()
                        .is_some_and(|change| !delivered.contains(change))
                    {
                        entry.before
                    } else {
                        entry.after
                    }
                } else {
                    self.saved.get(id).copied().flatten()
                };
                (id.clone(), seq)
            })
            .collect();
        Some(Checkpoint { epoch, cursors }.encode(root))
    }
}
