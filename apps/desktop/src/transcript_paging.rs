use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

use super::{INVALID_DATA, WorkspaceError, array, field, text};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Page {
    pub session: String,
    pub epoch: String,
    pub origin: Option<url::Url>,
    pub revert: Option<String>,
    pub watermark: Option<u64>,
    pub before: Option<String>,
    pub messages: Arc<Vec<Value>>,
    pub head: Option<Head>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Head {
    pub token: String,
    pub unchanged: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Coverage {
    origin: url::Url,
    session: String,
    epoch: String,
    watermark: Option<u64>,
    oldest: Option<String>,
    before: Option<String>,
    rows: usize,
}

#[derive(Default)]
pub(crate) struct Windows(VecDeque<Coverage>);

impl Windows {
    pub fn remember(&mut self, page: &Page) {
        let Some(window) = page.coverage() else {
            return;
        };
        self.0
            .retain(|prior| !prior.matches(&window.origin, &window.session, &window.epoch));
        self.0.push_front(window);
        self.0.truncate(64);
    }

    pub fn get(&self, origin: &url::Url, session: &str, epoch: &str) -> Option<Coverage> {
        self.0
            .iter()
            .find(|entry| entry.matches(origin, session, epoch))
            .cloned()
    }
}

impl Coverage {
    pub fn matches(&self, origin: &url::Url, session: &str, epoch: &str) -> bool {
        &self.origin == origin && self.session == session && self.epoch == epoch
    }

    pub async fn recover<Fut>(
        &self,
        head: &mut Value,
        fetch: impl FnMut(String) -> Fut,
    ) -> Result<(), WorkspaceError>
    where
        Fut: std::future::Future<Output = Result<Value, WorkspaceError>>,
    {
        if head["sourceEpoch"] != self.epoch
            || head["session"]["id"] != self.session
            || head["watermark"]["aggregateID"] != self.session
        {
            return Err(INVALID_DATA);
        }
        check_watermark(self.watermark, head["watermark"]["seq"].as_u64())?;
        let Some(oldest) = self.oldest.as_deref() else {
            return Ok(());
        };
        if head["headUnchanged"] == true || floor(array(field(head, "messages")?)?).is_some() {
            return Ok(());
        }
        ycoding_client::transcript::Coverage {
            oldest: oldest.to_owned(),
            before: self.before.clone(),
            older_rows: self.rows,
        }
        .refresh(head, fetch, || INVALID_DATA)
        .await?;
        Ok(())
    }
}

fn check_watermark(current: Option<u64>, next: Option<u64>) -> Result<(), WorkspaceError> {
    if next < current {
        return Err(WorkspaceError::Read(
            "The Session snapshot is older than the resident history. Refresh history.",
        ));
    }
    Ok(())
}

fn completed_boundary(message: &Value) -> Option<&str> {
    if message["type"] == "compaction" && message["status"] == "completed" {
        return message["boundary"]["messageID"].as_str();
    }
    None
}

fn checkpoint(message: &Value) -> bool {
    (message["type"] == "synthetic" && message["metadata"]["compactionCheckpoint"].is_object())
        || (message["type"] == "compaction"
            && message["status"] == "completed"
            && message["reason"].is_string()
            && message["summary"].is_string())
}

fn floor(messages: &[Value]) -> Option<usize> {
    let boundaries = messages
        .iter()
        .filter_map(completed_boundary)
        .collect::<HashSet<_>>();
    messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| {
            if message["id"]
                .as_str()
                .is_some_and(|id| boundaries.contains(id))
            {
                Some(index + 1)
            } else {
                checkpoint(message).then_some(index)
            }
        })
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
                unchanged,
            });
        if unchanged && (head.is_none() || before.is_some() || !messages.is_empty()) {
            return Err(INVALID_DATA);
        }
        Ok(Self {
            session: session.into(),
            epoch: epoch.into(),
            origin: None,
            revert: value["session"]
                .get("revert")
                .map(|revert| text(revert, "messageID").map(str::to_owned))
                .transpose()?,
            watermark,
            before,
            messages: Arc::new(messages),
            head,
        })
    }

    pub fn coverage(&self) -> Option<Coverage> {
        Some(Coverage {
            origin: self.origin.clone()?,
            session: self.session.clone(),
            epoch: self.epoch.clone(),
            watermark: self.watermark,
            oldest: self
                .messages
                .first()
                .and_then(|row| row["id"].as_str())
                .map(str::to_owned),
            before: self.before.clone(),
            rows: self.messages.len(),
        })
    }

    pub fn matches_source(&self, session: &str, source: Option<(&url::Url, &str)>) -> bool {
        self.session == session
            && self.origin.as_ref() == source.map(|(origin, _)| origin)
            && source.is_none_or(|(_, epoch)| self.epoch == epoch)
    }

    pub fn known_head(&self, session: &str, origin: &url::Url, epoch: &str) -> Option<&str> {
        let head = self.head.as_ref()?;
        (self.matches_source(session, Some((origin, epoch))) && !head.unchanged)
            .then_some(head.token.as_str())
    }

    pub fn is_unchanged(&self) -> bool {
        self.head.as_ref().is_some_and(|head| head.unchanged)
    }

    pub fn accepts_head(&self, next: &Self) -> bool {
        next.head.as_ref().is_some_and(|head| {
            head.unchanged
                && next.watermark >= self.watermark
                && self.revert == next.revert
                && next.origin.as_ref().is_some_and(|origin| {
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
        if let Some(floor) = floor(&self.messages) {
            self.before = None;
            if floor == 0 {
                return;
            }
            self.head = None;
            let mut index = 0;
            Arc::make_mut(&mut self.messages).retain(|message| {
                let keep = index >= floor || message["type"] == "compaction";
                index += 1;
                keep
            });
        }
    }

    pub fn refresh(current: Option<&Self>, mut next: Self) -> Result<Self, WorkspaceError> {
        if next.is_unchanged() {
            return Err(INVALID_DATA);
        }
        if let Some(current) = current.filter(|current| {
            current.session == next.session
                && current.epoch == next.epoch
                && current.origin == next.origin
        }) {
            check_watermark(current.watermark, next.watermark)?;
            if next.origin.is_none()
                && next.before.is_some()
                && current.revert == next.revert
                && !next
                    .messages
                    .iter()
                    .any(|message| checkpoint(message) || completed_boundary(message).is_some())
                && let Some(first) = next.messages.first()
                && let Some(index) = current
                    .messages
                    .iter()
                    .position(|message| message["id"] == first["id"])
                && index > 0
                && next.messages.len() >= current.messages.len() - index
                && current.messages[index..]
                    .iter()
                    .zip(next.messages.iter())
                    .all(|(left, right)| left["id"] == right["id"])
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
            || self.origin != older.origin
            || self.revert != older.revert
            || (self.origin.is_some() && older.watermark < self.watermark)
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
            origin: None,
            revert: None,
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
        let mut loaded = current
            .older(page(&["removed", "m2"], Some("c1"), 10))
            .unwrap();
        loaded.origin = Some(url::Url::parse("https://example.test").unwrap());
        assert_eq!(
            loaded.coverage().unwrap().oldest.as_deref(),
            Some("removed")
        );
        let mut recovered = page(&["m2", "m3", "m4"], Some("c1"), 11);
        recovered.origin.clone_from(&loaded.origin);
        Arc::make_mut(&mut recovered.messages)[0]["text"] = json!("new content");
        let refreshed = Page::refresh(Some(&loaded), recovered).unwrap();
        assert_eq!(refreshed.messages.len(), 3);
        assert_eq!(refreshed.messages[0]["text"], "new content");
        assert_eq!(refreshed.coverage().unwrap().oldest.as_deref(), Some("m2"));
    }

    fn snapshot(messages: Value, before: &str) -> Value {
        json!({"session":{"id":"session"},"sourceEpoch":"epoch","watermark":{"aggregateID":"session","seq":11},"before":before,"messages":messages})
    }

    #[compio::test]
    async fn shrinking_tool_windows_revalidate_all_loaded_pages_to_the_checkpoint() {
        let tools = |range: std::ops::Range<usize>| {
            range.map(|i| json!({
            "id":format!("m{i}"), "type":"assistant",
            "content":[{"id":format!("tool{i}"),"type":"tool","state":{"status":"completed"}}]
        })).collect::<Vec<_>>()
        };
        let mut resident = page(&["prompt"], Some("c0"), 10);
        Arc::make_mut(&mut resident.messages).extend(tools(0..3));
        resident.origin = Some(url::Url::parse("https://example.test").unwrap());
        let mut head = snapshot(json!(tools(201..202)), "c201");
        let mut pages = [
            ("c201", snapshot(json!(tools(101..201)), "c101")),
            ("c101", snapshot(json!(tools(1..101)), "c1")),
            ("c1", snapshot(json!([
                {"id":"floor","type":"synthetic","metadata":{"compactionCheckpoint":{"through":7}}},
                {"id":"prompt","type":"user"}, tools(0..1)[0]
            ]), "ineligible")),
        ].into_iter();
        resident
            .coverage()
            .unwrap()
            .recover(&mut head, |cursor| {
                let (expected, reply) = pages.next().expect("Read past checkpoint");
                assert_eq!(cursor, expected);
                std::future::ready(Ok(reply))
            })
            .await
            .unwrap();
        assert!(pages.next().is_none());
        let active = Page::refresh(None, Page::parse(&head, "session").unwrap()).unwrap();
        assert_eq!(active.messages.len(), 204);
        assert_eq!(active.messages[1]["id"], "prompt");
        assert_eq!(active.messages[203]["id"], "m201");
        assert!(active.before.is_none());
    }

    #[compio::test]
    async fn recovery_rejects_foreign_stale_reverted_and_repeated_cursor_pages() {
        let mut resident = page(&["prompt", "m1"], None, 10);
        resident.origin = Some(url::Url::parse("https://example.test").unwrap());
        let coverage = resident.coverage().unwrap();
        let mut stale = snapshot(json!([{"id":"m2"}]), "c2");
        stale["watermark"]["seq"] = json!(9);
        assert!(
            coverage
                .recover(&mut stale, async |_| panic!("stale head requested history"))
                .await
                .is_err()
        );
        for (field, value) in [
            ("sourceEpoch", json!("elsewhere")),
            ("session", json!({"id":"other"})),
            (
                "session",
                json!({"id":"session","revert":{"messageID":"m1"}}),
            ),
            ("watermark", json!({"aggregateID":"session","seq":10})),
            ("watermark", json!({"aggregateID":"other","seq":11})),
            ("before", json!("c2")),
            ("headUnchanged", json!(true)),
            ("messages", json!([{"id":"m2"}])),
            ("messages", json!([])),
        ] {
            let mut head = snapshot(json!([{"id":"m2"}]), "c2");
            let mut older = snapshot(json!([{"id":"prompt"},{"id":"m1"}]), "c1");
            older[field] = value;
            let result = coverage
                .recover(&mut head, async |cursor| {
                    assert_eq!(cursor, "c2");
                    Ok(older.clone())
                })
                .await;
            assert!(result.is_err(), "accepted invalid {field}");
        }
        let mut older = resident.clone();
        resident.before = Some("c1".into());
        older.revert = Some("m1".into());
        assert!(resident.older(older).is_err());
    }

    #[compio::test]
    async fn compaction_replay_preserves_post_boundary_rows_and_valid_older_access() {
        let mut resident = page(&["prompt", "m1"], Some("c1"), 10);
        resident.origin = Some(url::Url::parse("https://example.test").unwrap());
        for status in ["pending", "running", "failed", "completed", "completed"] {
            let mut head = snapshot(
                json!([
                    {"id":"cmp","type":"compaction","status":status,"jobID":"cmp_1","boundary":{"messageID":"old"}},
                    {"id":"m2","type":"assistant"}
                ]),
                "c2",
            );
            resident
                .coverage()
                .unwrap()
                .recover(&mut head, async |cursor| {
                    assert_eq!(cursor, "c2");
                    Ok(snapshot(
                        json!([{"id":"prompt","type":"user"}, {"id":"m1","type":"assistant"}]),
                        "c1",
                    ))
                })
                .await
                .unwrap();
            let mut next = Page::parse(&head, "session").unwrap();
            next.origin.clone_from(&resident.origin);
            resident = Page::refresh(Some(&resident), next).unwrap();
            assert_eq!(resident.messages.len(), 4);
            assert_eq!(resident.messages[0]["id"], "prompt");
            assert_eq!(resident.before.as_deref(), Some("c1"));
        }
        let mut previous = page(&["covered", "old", "retained"], Some("earlier"), 11);
        previous.origin.clone_from(&resident.origin);
        let active = resident.older(previous).unwrap();
        assert_eq!(active.messages[0]["id"], "retained");
        assert_eq!(active.messages.len(), 5);
        assert!(active.before.is_none());
    }

    #[test]
    fn session_window_claims_are_bounded_and_source_scoped() {
        let origin = url::Url::parse("https://example.test").unwrap();
        let mut resident = page(&["prompt"], None, 10);
        resident.origin = Some(origin.clone());
        let mut windows = Windows::default();
        windows.remember(&resident);
        assert_eq!(
            windows.get(&origin, "session", "epoch"),
            resident.coverage()
        );
        assert!(windows.get(&origin, "session", "other").is_none());
        assert!(windows.get(&origin, "other", "epoch").is_none());
        assert!(
            windows
                .get(
                    &url::Url::parse("https://other.test").unwrap(),
                    "session",
                    "epoch"
                )
                .is_none()
        );
        for i in 0..64 {
            resident.session = format!("other-{i}");
            windows.remember(&resident);
        }
        assert!(windows.get(&origin, "session", "epoch").is_none());
        assert_eq!(
            windows.get(&origin, "other-63", "epoch"),
            resident.coverage()
        );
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
