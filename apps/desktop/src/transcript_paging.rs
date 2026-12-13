use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use super::{INVALID_DATA, WorkspaceError, array, field, text};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Page {
    pub session: String,
    pub epoch: String,
    pub watermark: Option<u64>,
    pub before: Option<String>,
    pub messages: Arc<Vec<Value>>,
    pub head: Option<Head>,
    pub recovered: bool,
    pub older_rows: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Head {
    pub token: String,
    pub origin: Option<url::Url>,
    pub unchanged: bool,
}

impl Page {
    pub fn parse(value: &Value, session: &str) -> Result<Self, WorkspaceError> {
        if text(field(value, "session")?, "id")? != session
            || text(field(value, "watermark")?, "aggregateID")? != session
        {
            return Err(INVALID_DATA);
        }
        let epoch = text(value, "sourceEpoch")?;
        if epoch.is_empty() {
            return Err(INVALID_DATA);
        }
        let watermark = value["watermark"]
            .get("seq")
            .map(|seq| seq.as_u64().ok_or(INVALID_DATA))
            .transpose()?;
        let before = value
            .get("before")
            .map(|before| {
                before
                    .as_str()
                    .filter(|before| !before.is_empty())
                    .map(str::to_owned)
                    .ok_or(INVALID_DATA)
            })
            .transpose()?;
        let mut messages = Vec::new();
        let mut seen = HashMap::new();
        for message in array(field(value, "messages")?)? {
            let id = text(message, "id")?;
            if let Some(index) = seen.get(id).copied() {
                messages[index] = message.clone();
            } else {
                seen.insert(id.to_owned(), messages.len());
                messages.push(message.clone());
            }
        }
        let unchanged = value["headUnchanged"].as_bool() == Some(true);
        let head = value["headToken"]
            .as_str()
            .filter(|token| !token.is_empty())
            .map(|token| Head {
                token: token.into(),
                origin: None,
                unchanged,
            });
        if unchanged && (head.is_none() || before.is_some() || !messages.is_empty()) {
            return Err(INVALID_DATA);
        }
        Ok(Self {
            session: session.into(),
            epoch: epoch.into(),
            watermark,
            before,
            messages: Arc::new(messages),
            head,
            recovered: false,
            older_rows: 0,
        })
    }

    pub fn coverage(&self, epoch: &str) -> Option<ycoding_client::transcript::Coverage> {
        if self.epoch != epoch || self.older_rows == 0 {
            return None;
        }
        Some(ycoding_client::transcript::Coverage {
            oldest: self.messages.first()?.get("id")?.as_str()?.to_owned(),
            before: self.before.clone(),
            older_rows: self.older_rows,
        })
    }

    pub fn known_head(&self, session: &str, origin: &url::Url, epoch: &str) -> Option<&str> {
        let head = self.head.as_ref()?;
        (self.session == session
            && self.epoch == epoch
            && head.origin.as_ref() == Some(origin)
            && !head.unchanged)
            .then_some(head.token.as_str())
    }

    pub fn is_unchanged(&self) -> bool {
        self.head.as_ref().is_some_and(|head| head.unchanged)
    }

    pub fn accepts_head(&self, next: &Self) -> bool {
        next.head.as_ref().is_some_and(|head| {
            head.unchanged
                && next.watermark >= self.watermark
                && head.origin.as_ref().is_some_and(|origin| {
                    self.known_head(&next.session, origin, &next.epoch) == Some(head.token.as_str())
                })
        })
    }

    pub fn apply_head(&mut self, next: &Self) -> Result<(), WorkspaceError> {
        if !self.accepts_head(next) {
            return Err(INVALID_DATA);
        }
        self.watermark = next.watermark;
        Ok(())
    }

    fn settle(&mut self) {
        let boundary = self
            .messages
            .iter()
            .filter(|message| message["type"] == "compaction" && message["status"] == "completed")
            .filter_map(|message| message["boundary"]["messageID"].as_str())
            .filter_map(|id| self.messages.iter().position(|message| message["id"] == id))
            .max();
        if let Some(boundary) = boundary {
            self.head = None;
            let mut index = 0;
            Arc::make_mut(&mut self.messages).retain(|message| {
                let keep = index > boundary || message["type"] == "compaction";
                index += 1;
                keep
            });
        }
        if self.messages.iter().any(|message| {
            (message["type"] == "compaction" && message["status"] == "completed")
                || (message["type"] == "synthetic"
                    && message["metadata"].get("compactionCheckpoint").is_some())
        }) {
            self.before = None;
        }
    }

    pub fn refresh(current: Option<&Self>, mut next: Self) -> Result<Self, WorkspaceError> {
        if next.is_unchanged() {
            return Err(INVALID_DATA);
        }
        if let Some(current) =
            current.filter(|current| current.session == next.session && current.epoch == next.epoch)
        {
            if current.watermark.is_some() && next.watermark < current.watermark {
                return Err(WorkspaceError::Read(
                    "The Session snapshot is older than the resident history. Refresh history.",
                ));
            }
            let checkpoint = next.messages.iter().any(|message| {
                (message["type"] == "compaction" && message["status"] == "completed")
                    || (message["type"] == "synthetic"
                        && message["metadata"].get("compactionCheckpoint").is_some())
            });
            if !next.recovered
                && next.before.is_some()
                && !checkpoint
                && let Some(first) = next.messages.first()
                && let Some(index) = current
                    .messages
                    .iter()
                    .position(|message| message["id"] == first["id"])
                && index > 0
            {
                let ids: HashSet<_> = next
                    .messages
                    .iter()
                    .filter_map(|message| message["id"].as_str())
                    .collect();
                let mut prefix: Vec<_> = current.messages[..index]
                    .iter()
                    .filter(|message| message["id"].as_str().is_some_and(|id| !ids.contains(id)))
                    .cloned()
                    .collect();
                next.older_rows = prefix.len();
                prefix.append(Arc::make_mut(&mut next.messages));
                next.messages = Arc::new(prefix);
                next.before = current.before.clone();
            }
        }
        next.settle();
        Ok(next)
    }

    pub fn older(&self, mut older: Self) -> Result<Self, WorkspaceError> {
        if self.session != older.session
            || self.epoch != older.epoch
            || self.before.is_none()
            || older.is_unchanged()
        {
            return Err(WorkspaceError::Read(
                "The older history page does not belong to the resident Session. Refresh history.",
            ));
        }
        if older.before.is_some() && older.before == self.before {
            return Err(WorkspaceError::Read(
                "The older history cursor did not advance. Refresh history.",
            ));
        }
        let current: HashMap<_, _> = self
            .messages
            .iter()
            .filter_map(|message| message["id"].as_str().map(|id| (id, message)))
            .collect();
        for message in Arc::make_mut(&mut older.messages) {
            if let Some(found) = message["id"].as_str().and_then(|id| current.get(id)) {
                *message = (*found).clone();
            }
        }
        let ids: HashSet<_> = older
            .messages
            .iter()
            .filter_map(|message| message["id"].as_str().map(str::to_owned))
            .collect();
        older.older_rows = self.older_rows
            + ids
                .iter()
                .filter(|id| !current.contains_key(id.as_str()))
                .count();
        Arc::make_mut(&mut older.messages).extend(
            self.messages
                .iter()
                .filter(|message| message["id"].as_str().is_some_and(|id| !ids.contains(id)))
                .cloned(),
        );
        older.head = (older.watermark == self.watermark)
            .then(|| self.head.clone())
            .flatten();
        older.watermark = self.watermark;
        older.settle();
        Ok(older)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn page(ids: &[&str], before: Option<&str>, watermark: u64) -> Page {
        Page {
            session: "session".into(),
            epoch: "epoch".into(),
            watermark: Some(watermark),
            before: before.map(str::to_owned),
            messages: Arc::new(
                ids.iter()
                    .map(|id| json!({"id":id,"type":"user","text":id}))
                    .collect(),
            ),
            head: None,
            recovered: false,
            older_rows: 0,
        }
    }

    #[test]
    fn older_and_refresh_keep_resident_history_and_reject_stale_pages() {
        let current = page(&["m3", "m4"], Some("c3"), 10);
        let loaded = current
            .older(page(&["m1", "m2", "m3"], Some("c1"), 4))
            .unwrap();
        let refreshed =
            Page::refresh(Some(&loaded), page(&["m3", "m4", "m5"], Some("c3b"), 12)).unwrap();
        assert_eq!(
            refreshed
                .messages
                .iter()
                .map(|message| message["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["m1", "m2", "m3", "m4", "m5"]
        );
        assert_eq!(refreshed.before.as_deref(), Some("c1"));
        assert!(Page::refresh(Some(&loaded), page(&["m3"], None, 9)).is_err());
        assert!(current.older(page(&["m1"], Some("c3"), 4)).is_err());
        let mut foreign = page(&["m1"], None, 4);
        foreign.epoch = "other".into();
        assert!(current.older(foreign).is_err());
    }

    #[test]
    fn recovered_coverage_does_not_merge_a_stale_prefix() {
        let current = page(&["m3", "m4"], Some("c3"), 10);
        let loaded = current
            .older(page(&["removed", "m2"], Some("c1"), 10))
            .unwrap();
        assert_eq!(loaded.coverage("epoch").unwrap().oldest, "removed");
        let mut recovered = page(&["m2", "m3", "m4"], Some("c1"), 11);
        recovered.recovered = true;
        recovered.older_rows = 1;
        Arc::make_mut(&mut recovered.messages)[0]["text"] = json!("new content");
        let refreshed = Page::refresh(Some(&loaded), recovered).unwrap();
        assert_eq!(refreshed.messages.len(), 3);
        assert_eq!(refreshed.messages[0]["text"], "new content");
        assert_eq!(refreshed.coverage("epoch").unwrap().oldest, "m2");
    }

    #[test]
    fn duplicate_messages_keep_the_resident_version_and_compaction_stops_paging() {
        let current = page(&["m3", "m4"], Some("c3"), 10);
        let mut prior = page(&["m1", "m3"], Some("c1"), 4);
        Arc::make_mut(&mut prior.messages)[1]["text"] = json!("stale");
        let loaded = current.older(prior).unwrap();
        assert_eq!(loaded.messages[1]["text"], "m3");
        assert_eq!(loaded.watermark, Some(10));
        let mut next = page(&["m3", "m4", "m5"], Some("ignored"), 12);
        Arc::make_mut(&mut next.messages).insert(2, json!({"id":"cmp","type":"compaction","status":"completed","boundary":{"messageID":"m3"}}));
        let compacted = Page::refresh(Some(&loaded), next).unwrap();
        assert_eq!(
            compacted
                .messages
                .iter()
                .map(|message| message["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["m4", "cmp", "m5"]
        );
        assert!(compacted.before.is_none());
        assert!(compacted.older(page(&["m0"], None, 1)).is_err());
    }
}
