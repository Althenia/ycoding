use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

#[derive(Clone, Debug)]
pub struct Fence {
    epoch: Arc<AtomicU64>,
    generation: u64,
}

impl Fence {
    pub fn new(epoch: &Arc<AtomicU64>, generation: u64) -> Self {
        Self {
            epoch: epoch.clone(),
            generation,
        }
    }

    pub fn holds(&self) -> bool {
        self.epoch.load(Ordering::Acquire) == self.generation
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Operation {
    Save {
        label: String,
        revision: u64,
        content: Value,
    },
    Branch {
        action: Action,
        from: String,
        label: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub connection: u64,
    pub epoch: u64,
    pub session: String,
    pub key: Key,
    pub operation: Operation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Save,
    Fork,
    Restore,
}

impl Action {
    fn wire(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::Fork => "fork",
            Self::Restore => "restore",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Save, Self::Fork, Self::Restore]
            .into_iter()
            .find(|action| action.wire() == text)
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Key {
    pub message: String,
    pub part: u64,
    pub block: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    pub action: Action,
    pub from: Option<String>,
    pub label: String,
    pub revision: u64,
    pub content: Value,
    pub created: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub head: u64,
    pub current: Option<String>,
    pub entries: Vec<Entry>,
}

pub struct Save<'a> {
    pub id: &'a str,
    pub action: Action,
    pub from: Option<&'a str>,
    pub label: &'a str,
    pub revision: u64,
    pub content: Option<&'a Value>,
    pub expected_head: Option<u64>,
}

#[derive(Clone, Default)]
pub struct Store(Arc<Mutex<BTreeMap<(String, Key), Block>>>);

impl Store {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<(String, Key), Block>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn block(&self, session: &str, key: &Key) -> Block {
        self.lock()
            .get(&(session.to_owned(), key.clone()))
            .cloned()
            .unwrap_or_default()
    }

    pub fn entries(&self, session: &str, key: &Key) -> Vec<Entry> {
        self.block(session, key).entries
    }

    pub fn session(&self, session: &str) -> BTreeMap<Key, Block> {
        self.lock()
            .iter()
            .filter(|((owner, _), _)| owner == session)
            .map(|((_, key), block)| (key.clone(), block.clone()))
            .collect()
    }

    pub fn head(&self, session: &str, key: &Key) -> u64 {
        self.block(session, key).head
    }

    pub fn record(
        &self,
        session: &str,
        key: &Key,
        entry: Entry,
        head: u64,
        current: Option<String>,
    ) -> bool {
        let mut blocks = self.lock();
        let block = blocks.entry((session.to_owned(), key.clone())).or_default();
        if block.entries.iter().any(|known| known.id == entry.id) {
            return false;
        }
        if head >= block.head {
            block.current = current;
        }
        block.head = block.head.max(head);
        block.entries.push(entry);
        true
    }

    pub fn replace(&self, session: &str, message: Option<&str>, blocks: Vec<(Key, Block)>) {
        let mut stored = self.lock();
        for (key, block) in blocks {
            if message.is_some_and(|message| key.message != message) {
                continue;
            }
            let slot = stored.entry((session.to_owned(), key)).or_default();
            let newer = block.head >= slot.head;
            slot.head = slot.head.max(block.head);
            if newer {
                let mut merged = block.entries;
                for known in std::mem::take(&mut slot.entries) {
                    if !merged.iter().any(|entry| entry.id == known.id) {
                        merged.push(known);
                    }
                }
                slot.entries = merged;
                slot.current = block.current;
            } else {
                for entry in block.entries {
                    if !slot.entries.iter().any(|known| known.id == entry.id) {
                        slot.entries.push(entry);
                    }
                }
            }
        }
    }

    pub fn observe(&self, event: &Value) -> bool {
        let event = event.get("event").unwrap_or(event);
        if event["type"].as_str() != Some("session.scenario.saved") {
            return false;
        }
        let data = &event["data"];
        let (Some(session), Some(key), Some(entry), Some(head)) = (
            data["sessionID"].as_str(),
            key_of(data),
            parse_entry(&data["entry"]),
            data["head"].as_u64(),
        ) else {
            return false;
        };
        self.record(
            session,
            &key,
            entry,
            head,
            data["current"].as_str().map(str::to_owned),
        )
    }
}

fn key_of(value: &Value) -> Option<Key> {
    Some(Key {
        message: value["messageID"].as_str()?.to_owned(),
        part: value["part"].as_u64()?,
        block: value["blockID"].as_str()?.to_owned(),
    })
}

pub fn parse_entry(value: &Value) -> Option<Entry> {
    Some(Entry {
        id: value["id"].as_str()?.to_owned(),
        action: Action::parse(value["action"].as_str()?)?,
        from: value["from"].as_str().map(str::to_owned),
        label: value["label"].as_str()?.to_owned(),
        revision: value["revision"].as_u64()?,
        content: serde_json::from_str(value["content"].as_str()?).ok()?,
        created: value["created"].as_u64()?,
    })
}

pub fn parse_blocks(data: &Value) -> Vec<(Key, Block)> {
    data["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| {
            let entries = block["entries"]
                .as_array()?
                .iter()
                .map(parse_entry)
                .collect::<Option<Vec<_>>>()?;
            Some((
                key_of(block)?,
                Block {
                    head: block["head"].as_u64()?,
                    current: block["current"].as_str().map(str::to_owned),
                    entries,
                },
            ))
        })
        .collect()
}

pub fn acknowledged(change: &Save<'_>, data: &Value) -> Option<(Entry, u64)> {
    let entry = parse_entry(&data["entry"])?;
    let head = data["head"].as_u64()?;
    (entry.id == change.id && entry.action == change.action && entry.from.as_deref() == change.from)
        .then_some((entry, head))
}

pub fn save_payload(key: &Key, save: &Save<'_>) -> Value {
    let mut payload = json!({
        "messageID": key.message,
        "part": key.part,
        "blockID": key.block,
        "scenarioID": save.id,
        "action": save.action.wire(),
        "label": save.label,
        "revision": save.revision,
    });
    if let Some(from) = save.from {
        payload["from"] = json!(from);
    }
    if let Some(content) = save.content {
        payload["content"] = json!(content.to_string());
    }
    if let Some(head) = save.expected_head {
        payload["expectedHead"] = json!(head);
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Key {
        Key {
            message: "msg_reply".into(),
            part: 0,
            block: "lens".into(),
        }
    }

    fn event(id: &str, head: u64) -> Value {
        json!({"type":"session.scenario.saved","data":{
            "sessionID":"ses_a","messageID":"msg_reply","part":0,"blockID":"lens",
            "entry":{"id":id,"action":"save","label":id,"revision":1,
                "content":"{\"values\":{\"aperture\":4}}","created":5},
            "head":head,"current":id}})
    }

    #[test]
    fn a_delivered_event_adds_one_entry_however_often_it_arrives() {
        let store = Store::default();
        assert!(store.observe(&event("scn_a", 1)));
        assert!(!store.observe(&event("scn_a", 1)));
        assert_eq!(store.entries("ses_a", &key()).len(), 1);
        assert_eq!(
            store.block("ses_a", &key()).current.as_deref(),
            Some("scn_a")
        );
    }

    #[test]
    fn an_acknowledgement_and_its_event_converge_on_one_entry() {
        let store = Store::default();
        let entry = parse_entry(&event("scn_a", 1)["data"]["entry"]).unwrap();
        assert!(store.record("ses_a", &key(), entry, 1, Some("scn_a".into())));
        assert!(!store.observe(&event("scn_a", 1)));
        assert_eq!(store.head("ses_a", &key()), 1);
    }

    #[test]
    fn a_stale_head_never_rolls_the_block_back() {
        let store = Store::default();
        store.observe(&event("scn_a", 1));
        store.observe(&event("scn_b", 2));
        store.replace(
            "ses_a",
            None,
            vec![(
                key(),
                Block {
                    head: 1,
                    current: Some("scn_a".into()),
                    entries: Vec::new(),
                },
            )],
        );
        assert_eq!(store.head("ses_a", &key()), 2);
        assert_eq!(store.entries("ses_a", &key()).len(), 2);
    }

    #[test]
    fn a_late_list_never_removes_a_block_that_arrived_after_it_was_read() {
        let store = Store::default();
        store.observe(&event("scn_a", 1));
        let other = Key {
            message: "msg_other".into(),
            part: 0,
            block: "lens".into(),
        };
        store.replace(
            "ses_a",
            None,
            vec![(
                other.clone(),
                Block {
                    head: 1,
                    current: None,
                    entries: Vec::new(),
                },
            )],
        );
        assert_eq!(store.entries("ses_a", &key()).len(), 1);
        assert_eq!(store.head("ses_a", &other), 1);
    }

    #[test]
    fn other_sessions_and_unrelated_events_are_ignored() {
        let store = Store::default();
        assert!(!store.observe(&json!({"type":"session.message.rated","data":{}})));
        store.observe(&event("scn_a", 1));
        assert!(store.entries("ses_other", &key()).is_empty());
    }

    #[test]
    fn requests_carry_content_as_text_and_the_expected_head_only_when_given() {
        let content = json!({"values":{"aperture":4}});
        let payload = save_payload(
            &key(),
            &Save {
                id: "scn_a",
                action: Action::Restore,
                from: Some("scn_b"),
                label: "Restored",
                revision: 1,
                content: None,
                expected_head: Some(3),
            },
        );
        assert_eq!(payload["expectedHead"], 3);
        assert_eq!(payload["from"], "scn_b");
        assert!(payload.get("content").is_none());
        let saved = save_payload(
            &key(),
            &Save {
                id: "scn_c",
                action: Action::Save,
                from: None,
                label: "f/4",
                revision: 1,
                content: Some(&content),
                expected_head: None,
            },
        );
        assert_eq!(saved["content"], content.to_string());
        assert!(saved.get("expectedHead").is_none());
    }

    #[test]
    fn a_fence_fails_once_the_selection_epoch_moves_even_if_it_returns_to_the_same_session() {
        let epoch = Arc::new(AtomicU64::new(1));
        let fence = Fence::new(&epoch, 1);
        assert!(fence.holds());
        epoch.fetch_add(1, Ordering::AcqRel);
        epoch.fetch_add(1, Ordering::AcqRel);
        assert!(!fence.holds(), "A to B to A is a new generation");
    }

    #[test]
    fn a_session_view_holds_only_that_sessions_blocks() {
        let store = Store::default();
        let entry = |id: &str| {
            parse_entry(&json!({"id": id, "action": "save", "label": "x", "revision": 1, "content": "{}", "created": 1})).unwrap()
        };
        store.record("ses_a", &key(), entry("scn_a"), 1, None);
        store.record("ses_b", &key(), entry("scn_b"), 1, None);
        let view = store.session("ses_a");
        assert_eq!(view.len(), 1);
        assert_eq!(view[&key()].entries[0].id, "scn_a");
    }

    #[test]
    fn a_full_list_at_the_same_head_completes_a_partial_event_record_in_order() {
        let store = Store::default();
        let entry = |id: &str, created: u64| {
            parse_entry(&json!({"id": id, "action": "save", "label": id, "revision": 1, "content": "{}", "created": created})).unwrap()
        };
        store.record("ses_a", &key(), entry("scn_2", 20), 2, Some("scn_2".into()));
        let full = Block {
            head: 2,
            current: Some("scn_2".into()),
            entries: vec![entry("scn_1", 10), entry("scn_2", 20)],
        };
        store.replace("ses_a", None, vec![(key(), full)]);
        let ids: Vec<_> = store
            .entries("ses_a", &key())
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, ["scn_1", "scn_2"]);
        let stale = Block {
            head: 1,
            current: Some("scn_1".into()),
            entries: vec![entry("scn_1", 10)],
        };
        store.replace("ses_a", None, vec![(key(), stale)]);
        assert_eq!(
            store.head("ses_a", &key()),
            2,
            "an older list never rolls the head back"
        );
        assert_eq!(
            store.block("ses_a", &key()).current.as_deref(),
            Some("scn_2")
        );
        assert_eq!(store.entries("ses_a", &key()).len(), 2);
    }

    #[test]
    fn only_the_acknowledgement_of_this_exact_operation_counts() {
        let change = Save {
            id: "scn_mine",
            action: Action::Fork,
            from: Some("scn_src"),
            label: "Fork",
            revision: 1,
            content: None,
            expected_head: Some(1),
        };
        let reply = |id: &str, action: &str, from: Option<&str>, head: Value| json!({"entry": {"id": id, "action": action, "from": from, "label": "x", "revision": 1, "content": "{}", "created": 5}, "head": head});
        assert!(
            acknowledged(
                &change,
                &reply("scn_mine", "fork", Some("scn_src"), json!(2))
            )
            .is_some()
        );
        for wrong in [
            reply("scn_other", "fork", Some("scn_src"), json!(2)),
            reply("scn_mine", "restore", Some("scn_src"), json!(2)),
            reply("scn_mine", "fork", Some("scn_else"), json!(2)),
            reply("scn_mine", "fork", None, json!(2)),
            reply("scn_mine", "fork", Some("scn_src"), json!("two")),
            json!({}),
        ] {
            assert!(acknowledged(&change, &wrong).is_none(), "{wrong}");
        }
    }

    #[test]
    fn equal_heads_keep_the_server_list_order_even_with_tied_timestamps() {
        let store = Store::default();
        let entry = |id: &str| {
            parse_entry(&json!({"id": id, "action": "save", "label": id, "revision": 1, "content": "{}", "created": 7})).unwrap()
        };
        store.record("ses_a", &key(), entry("scn_b"), 2, Some("scn_b".into()));
        let list = Block {
            head: 2,
            current: Some("scn_b".into()),
            entries: vec![entry("scn_a"), entry("scn_b")],
        };
        store.replace("ses_a", None, vec![(key(), list)]);
        let ids: Vec<_> = store
            .entries("ses_a", &key())
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, ["scn_a", "scn_b"]);
        let reversed = Block {
            head: 2,
            current: Some("scn_b".into()),
            entries: vec![entry("scn_b"), entry("scn_a")],
        };
        store.replace("ses_a", None, vec![(key(), reversed)]);
        let ids: Vec<_> = store
            .entries("ses_a", &key())
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, ["scn_b", "scn_a"], "the server's order is canonical");
    }
}
