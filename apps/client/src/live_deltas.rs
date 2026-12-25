use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::Duration,
};

use serde_json::Value;

const MAX_SETTLED_MESSAGES_PER_SESSION: usize = 256;
const MAX_SETTLED_PARTS_PER_SESSION: usize = 1024;
const MAX_ACTIVE_DELTA_BYTES: usize = 8 * 1024 * 1024;
const MAX_PART_DELTA_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeltaPart {
    Text(usize),
    Reasoning(usize),
    ToolInput(String),
    ToolProgress(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeltaKey {
    pub session_id: String,
    pub message_id: String,
    pub part: DeltaPart,
}

impl DeltaKey {
    pub fn new(
        session_id: impl Into<String>,
        message_id: impl Into<String>,
        part: DeltaPart,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            message_id: message_id.into(),
            part,
        }
    }
}

pub const LIVE_METADATA: &str = "ycoding.live";
pub const OFFSET_METADATA: &str = "ycoding.offset";
pub const REREAD_EVERY: Duration = Duration::from_secs(2);

/// Where a fragment fell against the text already held. Positions count UTF-16 code units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Grown,
    Known,
    Gap,
    Settled,
}

/// The position a delta event names, absent on an older service.
pub fn delta_offset(event: &Value) -> Option<usize> {
    event["metadata"][OFFSET_METADATA]
        .as_f64()
        .map(|offset| offset as usize)
}

fn units(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

fn after_units(text: &str, skip: usize) -> &str {
    let mut passed = 0;
    for (index, character) in text.char_indices() {
        if passed >= skip {
            return &text[index..];
        }
        passed += character.len_utf16();
    }
    ""
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Held {
    text: String,
    units: usize,
    full: bool,
    ahead: BTreeMap<usize, String>,
}

impl Held {
    fn bytes(&self) -> usize {
        self.text.len() + self.ahead.values().map(String::len).sum::<usize>()
    }

    fn shown(&self) -> Option<&str> {
        (self.ahead.is_empty() || !self.text.is_empty()).then_some(self.text.as_str())
    }

    fn push(&mut self, delta: &str) {
        let kept = truncate_utf8(delta, MAX_PART_DELTA_BYTES.saturating_sub(self.text.len()));
        self.full |= kept.len() < delta.len();
        self.units += units(kept);
        self.text.push_str(kept);
    }

    fn drain_ahead(&mut self) {
        while let Some(piece) = self.ahead.first_entry() {
            if *piece.key() > self.units {
                break;
            }
            let (offset, delta) = piece.remove_entry();
            self.push(after_units(&delta, self.units - offset));
        }
        if self.full {
            self.ahead.clear();
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveOverlay {
    buffers: BTreeMap<DeltaKey, Held>,
    buffer_order: VecDeque<DeltaKey>,
    active_bytes: usize,
    settled_parts: BTreeSet<DeltaKey>,
    settled_messages: BTreeMap<String, BTreeSet<String>>,
    settled_message_order: BTreeMap<String, VecDeque<String>>,
    settled_part_order: BTreeMap<String, VecDeque<DeltaKey>>,
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl LiveOverlay {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn active_bytes(&self) -> usize {
        self.active_bytes
    }

    pub fn apply_delta(
        &mut self,
        session_id: impl Into<String>,
        message_id: impl Into<String>,
        part: DeltaPart,
        delta: &str,
        replace: bool,
    ) -> Option<&str> {
        let key = DeltaKey::new(session_id, message_id, part);
        if self.is_part_settled(&key) {
            return None;
        }
        self.change(&key, |held| {
            if replace {
                *held = Held::default();
            }
            held.push(delta);
        });
        self.buffers.get(&key).map(|held| held.text.as_str())
    }

    /// Adds a delta that names where it starts, so words already held are never added twice and
    /// words that arrive ahead of the held text wait for the ones before them.
    pub fn offer(
        &mut self,
        session_id: impl Into<String>,
        message_id: impl Into<String>,
        part: DeltaPart,
        offset: Option<usize>,
        delta: &str,
    ) -> Offer {
        let key = DeltaKey::new(session_id, message_id, part);
        if self.is_part_settled(&key) {
            return Offer::Settled;
        }
        let mut result = Offer::Known;
        self.change(&key, |held| {
            if held.full && offset.is_some() {
                return;
            }
            let start = offset.unwrap_or(held.units);
            if start > held.units {
                let waiting: usize = held.ahead.values().map(String::len).sum();
                if waiting + delta.len() <= MAX_PART_DELTA_BYTES {
                    held.ahead.insert(start, delta.to_owned());
                }
                result = Offer::Gap;
                return;
            }
            let before = held.units;
            held.push(after_units(delta, held.units - start));
            held.drain_ahead();
            if held.units > before {
                result = Offer::Grown;
            }
        });
        result
    }

    /// Takes the text a snapshot reports for a part still being written, when it has more than is
    /// held.
    pub fn resume(
        &mut self,
        session_id: impl Into<String>,
        message_id: impl Into<String>,
        part: DeltaPart,
        text: &str,
    ) {
        let key = DeltaKey::new(session_id, message_id, part);
        if text.is_empty() || self.is_part_settled(&key) {
            return;
        }
        self.change(&key, |held| {
            if units(text) > held.units {
                held.text.clear();
                held.units = 0;
                held.full = false;
                held.push(text);
                held.drain_ahead();
            }
        });
    }

    /// The text, thinking and tool input a snapshot message carries under its live metadata.
    pub fn resume_message(&mut self, session_id: &str, message_id: &str, message: &Value) {
        let live = &message["metadata"][LIVE_METADATA];
        let fragments = [
            ("text", DeltaPart::Text as fn(usize) -> DeltaPart),
            ("reasoning", DeltaPart::Reasoning as fn(usize) -> DeltaPart),
        ];
        for (kind, part) in fragments {
            for (ordinal, text) in live[kind].as_object().into_iter().flatten() {
                if let (Ok(ordinal), Some(text)) = (ordinal.parse(), text.as_str()) {
                    self.resume(session_id, message_id, part(ordinal), text);
                }
            }
        }
        for (call, tool) in live["tool"].as_object().into_iter().flatten() {
            if let Some(input) = tool["input"].as_str() {
                self.resume(
                    session_id,
                    message_id,
                    DeltaPart::ToolInput(call.clone()),
                    input,
                );
            }
        }
    }

    fn change(&mut self, key: &DeltaKey, edit: impl FnOnce(&mut Held)) {
        let is_new = !self.buffers.contains_key(key);
        let held = self.buffers.entry(key.clone()).or_default();
        let old_len = held.bytes();
        edit(held);
        let new_len = held.bytes();
        self.active_bytes = self
            .active_bytes
            .saturating_sub(old_len)
            .saturating_add(new_len);
        if is_new {
            self.buffer_order.push_back(key.clone());
        }
        while self.active_bytes > MAX_ACTIVE_DELTA_BYTES {
            let Some(oldest) = self.buffer_order.pop_front() else {
                break;
            };
            if &oldest == key {
                self.buffer_order.push_back(oldest);
                if self.buffer_order.len() <= 1 {
                    break;
                }
                continue;
            }
            if let Some(evicted) = self.buffers.remove(&oldest) {
                self.active_bytes = self.active_bytes.saturating_sub(evicted.bytes());
            }
        }
    }

    pub fn settle_part(
        &mut self,
        session_id: impl Into<String>,
        message_id: impl Into<String>,
        part: DeltaPart,
    ) -> Option<String> {
        let key = DeltaKey::new(session_id, message_id, part);
        let removed = self.buffers.remove(&key);
        if let Some(ref held) = removed {
            self.active_bytes = self.active_bytes.saturating_sub(held.bytes());
            self.buffer_order.retain(|existing| existing != &key);
        }
        let removed = removed.and_then(|held| held.shown().map(str::to_owned));
        if self.is_message_settled(&key.session_id, &key.message_id) {
            return removed;
        }
        if self.settled_parts.insert(key.clone()) {
            let order = self
                .settled_part_order
                .entry(key.session_id.clone())
                .or_default();
            order.push_back(key);
            while order.len() > MAX_SETTLED_PARTS_PER_SESSION {
                if let Some(oldest) = order.pop_front() {
                    self.settled_parts.remove(&oldest);
                }
            }
        }
        removed
    }

    pub fn settle_tool_input(
        &mut self,
        session_id: impl Into<String>,
        message_id: impl Into<String>,
        call_id: impl Into<String>,
    ) -> Option<String> {
        self.settle_part(session_id, message_id, DeltaPart::ToolInput(call_id.into()))
    }

    pub fn settle_tool(
        &mut self,
        session_id: impl Into<String>,
        message_id: impl Into<String>,
        call_id: impl Into<String>,
    ) {
        let session_id = session_id.into();
        let message_id = message_id.into();
        let call_id = call_id.into();
        self.settle_part(
            session_id.clone(),
            message_id.clone(),
            DeltaPart::ToolInput(call_id.clone()),
        );
        self.settle_part(session_id, message_id, DeltaPart::ToolProgress(call_id));
    }

    pub fn settle_message(&mut self, session_id: impl Into<String>, message_id: impl Into<String>) {
        let session_id = session_id.into();
        let message_id = message_id.into();
        self.buffers.retain(|key, value| {
            let keep = key.session_id != session_id || key.message_id != message_id;
            if !keep {
                self.active_bytes = self.active_bytes.saturating_sub(value.bytes());
            }
            keep
        });
        self.buffer_order
            .retain(|key| key.session_id != session_id || key.message_id != message_id);
        self.settled_parts
            .retain(|key| key.session_id != session_id || key.message_id != message_id);
        if let Some(order) = self.settled_part_order.get_mut(&session_id) {
            order.retain(|key| key.message_id != message_id);
            if order.is_empty() {
                self.settled_part_order.remove(&session_id);
            }
        }
        let inserted = self
            .settled_messages
            .entry(session_id.clone())
            .or_default()
            .insert(message_id.clone());
        if inserted {
            let order = self
                .settled_message_order
                .entry(session_id.clone())
                .or_default();
            order.push_back(message_id);
            while order.len() > MAX_SETTLED_MESSAGES_PER_SESSION {
                if let Some(oldest) = order.pop_front()
                    && let Some(messages) = self.settled_messages.get_mut(&session_id)
                {
                    messages.remove(&oldest);
                }
            }
        }
    }

    pub fn reconcile_snapshot_message(
        &mut self,
        session_id: &str,
        message_id: &str,
        completed: bool,
        settled_parts: impl IntoIterator<Item = DeltaPart>,
    ) {
        if completed {
            self.settle_message(session_id, message_id);
            return;
        }
        for part in settled_parts {
            self.settle_part(session_id, message_id, part);
        }
    }

    /// Whether anything is kept for a part, shown or still waiting for the words before it.
    pub fn holds(&self, key: &DeltaKey) -> bool {
        self.buffers.contains_key(key)
    }

    pub fn buffer(&self, key: &DeltaKey) -> Option<&str> {
        self.buffers.get(key).and_then(Held::shown)
    }

    pub fn message_buffers<'a>(
        &'a self,
        session_id: &'a str,
        message_id: &'a str,
    ) -> impl Iterator<Item = (&'a DeltaPart, &'a str)> {
        self.buffers.iter().filter_map(move |(key, value)| {
            (key.session_id == session_id && key.message_id == message_id)
                .then(|| value.shown().map(|text| (&key.part, text)))
                .flatten()
        })
    }

    pub fn is_part_settled(&self, key: &DeltaKey) -> bool {
        self.is_message_settled(&key.session_id, &key.message_id)
            || self.settled_parts.contains(key)
    }

    pub fn is_message_settled(&self, session_id: &str, message_id: &str) -> bool {
        self.settled_messages
            .get(session_id)
            .is_some_and(|messages| messages.contains(message_id))
    }

    pub fn clear_message(&mut self, session_id: &str, message_id: &str) {
        self.buffers.retain(|key, value| {
            let keep = key.session_id != session_id || key.message_id != message_id;
            if !keep {
                self.active_bytes = self.active_bytes.saturating_sub(value.bytes());
            }
            keep
        });
        self.buffer_order
            .retain(|key| key.session_id != session_id || key.message_id != message_id);
        self.settled_parts
            .retain(|key| key.session_id != session_id || key.message_id != message_id);
        if let Some(order) = self.settled_part_order.get_mut(session_id) {
            order.retain(|key| key.message_id != message_id);
            if order.is_empty() {
                self.settled_part_order.remove(session_id);
            }
        }
        if let Some(messages) = self.settled_messages.get_mut(session_id) {
            messages.remove(message_id);
            if messages.is_empty() {
                self.settled_messages.remove(session_id);
            }
        }
        if let Some(order) = self.settled_message_order.get_mut(session_id) {
            order.retain(|id| id != message_id);
            if order.is_empty() {
                self.settled_message_order.remove(session_id);
            }
        }
    }

    pub fn clear_session(&mut self, session_id: &str) {
        self.buffers.retain(|key, value| {
            let keep = key.session_id != session_id;
            if !keep {
                self.active_bytes = self.active_bytes.saturating_sub(value.bytes());
            }
            keep
        });
        self.buffer_order.retain(|key| key.session_id != session_id);
        self.settled_parts
            .retain(|key| key.session_id != session_id);
        self.settled_messages.remove(session_id);
        self.settled_message_order.remove(session_id);
        self.settled_part_order.remove(session_id);
    }

    pub fn clear_all(&mut self) {
        self.buffers.clear();
        self.buffer_order.clear();
        self.active_bytes = 0;
        self.settled_parts.clear();
        self.settled_messages.clear();
        self.settled_message_order.clear();
        self.settled_part_order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_deltas_buffer_before_started_and_attach_cleanly() {
        let mut overlay = LiveOverlay::new();
        let key = DeltaKey::new("ses_1", "msg_1", DeltaPart::Text(0));

        assert_eq!(
            overlay.apply_delta("ses_1", "msg_1", DeltaPart::Text(0), "hel", false),
            Some("hel")
        );
        assert_eq!(
            overlay.apply_delta("ses_1", "msg_1", DeltaPart::Text(0), "lo", false),
            Some("hello")
        );
        assert_eq!(overlay.buffer(&key), Some("hello"));
        assert!(!overlay.is_part_settled(&key));

        let progress_key =
            DeltaKey::new("ses_1", "msg_1", DeltaPart::ToolProgress("call_1".into()));
        assert_eq!(
            overlay.apply_delta(
                "ses_1",
                "msg_1",
                DeltaPart::ToolProgress("call_1".into()),
                "step 1",
                true,
            ),
            Some("step 1")
        );
        assert_eq!(
            overlay.apply_delta(
                "ses_1",
                "msg_1",
                DeltaPart::ToolProgress("call_1".into()),
                "step 2",
                true,
            ),
            Some("step 2")
        );
        assert_eq!(overlay.buffer(&progress_key), Some("step 2"));
    }

    #[test]
    fn late_deltas_after_part_settle_including_empty_text_are_ignored() {
        let mut overlay = LiveOverlay::new();
        let empty_key = DeltaKey::new("ses_1", "msg_1", DeltaPart::Text(0));
        let next_key = DeltaKey::new("ses_1", "msg_1", DeltaPart::Text(1));

        assert_eq!(
            overlay.settle_part("ses_1", "msg_1", DeltaPart::Text(0)),
            None
        );
        assert!(overlay.is_part_settled(&empty_key));
        assert_eq!(overlay.buffer(&empty_key), None);
        assert_eq!(
            overlay.apply_delta("ses_1", "msg_1", DeltaPart::Text(0), "late", false),
            None
        );
        assert_eq!(overlay.buffer(&empty_key), None);

        assert_eq!(
            overlay.apply_delta("ses_1", "msg_1", DeltaPart::Text(1), "active", false),
            Some("active")
        );
        assert_eq!(overlay.buffer(&next_key), Some("active"));
    }

    #[test]
    fn late_tool_input_and_progress_deltas_are_ignored_after_tool_settlement() {
        let mut overlay = LiveOverlay::new();
        let input_key = DeltaKey::new("ses_1", "msg_1", DeltaPart::ToolInput("call_1".into()));
        let progress_key =
            DeltaKey::new("ses_1", "msg_1", DeltaPart::ToolProgress("call_1".into()));

        assert_eq!(
            overlay.apply_delta(
                "ses_1",
                "msg_1",
                DeltaPart::ToolInput("call_1".into()),
                "{\"cmd\":",
                false,
            ),
            Some("{\"cmd\":")
        );
        assert_eq!(
            overlay
                .settle_tool_input("ses_1", "msg_1", "call_1")
                .as_deref(),
            Some("{\"cmd\":")
        );
        assert!(overlay.is_part_settled(&input_key));
        assert!(!overlay.is_part_settled(&progress_key));
        assert_eq!(
            overlay.apply_delta(
                "ses_1",
                "msg_1",
                DeltaPart::ToolInput("call_1".into()),
                "\"ls\"}",
                false,
            ),
            None
        );
        assert_eq!(
            overlay.apply_delta(
                "ses_1",
                "msg_1",
                DeltaPart::ToolProgress("call_1".into()),
                "running...",
                true,
            ),
            Some("running...")
        );

        overlay.settle_tool("ses_1", "msg_1", "call_1");
        assert!(overlay.is_part_settled(&progress_key));
        assert_eq!(overlay.buffer(&progress_key), None);
        assert_eq!(
            overlay.apply_delta(
                "ses_1",
                "msg_1",
                DeltaPart::ToolProgress("call_1".into()),
                "late progress",
                true,
            ),
            None
        );
    }

    #[test]
    fn settled_message_ignores_all_late_deltas_and_bounds_history_per_session() {
        let mut overlay = LiveOverlay::new();
        let text_key = DeltaKey::new("ses_1", "msg_1", DeltaPart::Text(0));
        let reasoning_key = DeltaKey::new("ses_1", "msg_1", DeltaPart::Reasoning(0));

        overlay.apply_delta("ses_1", "msg_1", DeltaPart::Text(0), "draft", false);
        overlay.apply_delta("ses_1", "msg_1", DeltaPart::Reasoning(0), "thought", false);
        overlay.settle_message("ses_1", "msg_1");

        assert!(overlay.is_message_settled("ses_1", "msg_1"));
        assert!(overlay.is_part_settled(&text_key));
        assert!(overlay.is_part_settled(&reasoning_key));
        assert_eq!(overlay.buffer(&text_key), None);
        assert_eq!(
            overlay.apply_delta("ses_1", "msg_1", DeltaPart::Text(0), "late", false),
            None
        );
        assert_eq!(
            overlay.apply_delta("ses_1", "msg_1", DeltaPart::Reasoning(0), "late", false),
            None
        );

        for index in 0..(MAX_SETTLED_MESSAGES_PER_SESSION + 10) {
            overlay.settle_message("ses_bound", format!("msg_{index}"));
        }
        assert!(!overlay.is_message_settled("ses_bound", "msg_0"));
        assert!(!overlay.is_message_settled("ses_bound", "msg_9"));
        assert!(overlay.is_message_settled("ses_bound", "msg_10"));
        assert!(overlay.is_message_settled(
            "ses_bound",
            &format!("msg_{}", MAX_SETTLED_MESSAGES_PER_SESSION + 9)
        ));
    }

    #[test]
    fn reconcile_snapshot_and_clear_session_preserve_unrelated_sessions() {
        let mut overlay = LiveOverlay::new();
        let ses1_text0 = DeltaKey::new("ses_1", "msg_1", DeltaPart::Text(0));
        let ses1_text1 = DeltaKey::new("ses_1", "msg_1", DeltaPart::Text(1));
        let ses2_text0 = DeltaKey::new("ses_2", "msg_1", DeltaPart::Text(0));

        overlay.apply_delta("ses_1", "msg_1", DeltaPart::Text(0), "done", false);
        overlay.apply_delta("ses_1", "msg_1", DeltaPart::Text(1), "streaming", false);
        overlay.apply_delta("ses_2", "msg_1", DeltaPart::Text(0), "other", false);

        overlay.reconcile_snapshot_message("ses_1", "msg_1", false, [DeltaPart::Text(0)]);
        assert!(overlay.is_part_settled(&ses1_text0));
        assert_eq!(overlay.buffer(&ses1_text0), None);
        assert_eq!(overlay.buffer(&ses1_text1), Some("streaming"));

        overlay.reconcile_snapshot_message("ses_1", "msg_1", true, []);
        assert!(overlay.is_part_settled(&ses1_text1));
        assert_eq!(overlay.buffer(&ses1_text1), None);
        assert_eq!(overlay.buffer(&ses2_text0), Some("other"));

        overlay.clear_session("ses_1");
        assert!(!overlay.is_message_settled("ses_1", "msg_1"));
        assert_eq!(overlay.buffer(&ses2_text0), Some("other"));

        overlay.clear_all();
        assert_eq!(overlay.buffer(&ses2_text0), None);
        assert_eq!(overlay.active_bytes(), 0);
    }

    #[test]
    fn active_deltas_enforce_per_part_cap_and_evict_oldest_on_total_cap() {
        let mut overlay = LiveOverlay::new();
        let half_meg = "a".repeat(512 * 1024);
        let one_meg_plus = "é".repeat(600 * 1024);

        let capped = overlay
            .apply_delta(
                "ses_cap",
                "msg_cap",
                DeltaPart::Text(0),
                &one_meg_plus,
                false,
            )
            .unwrap();
        let capped_len = capped.len();
        assert!(capped_len <= MAX_PART_DELTA_BYTES);
        assert!(capped.is_char_boundary(capped_len));
        assert_eq!(overlay.active_bytes(), capped_len);

        overlay.clear_all();
        let first_key = DeltaKey::new("ses_0", "msg_0", DeltaPart::Text(0));
        for idx in 0..18 {
            overlay.apply_delta(
                format!("ses_{idx}"),
                format!("msg_{idx}"),
                DeltaPart::Text(0),
                &half_meg,
                false,
            );
        }
        assert!(overlay.active_bytes() <= MAX_ACTIVE_DELTA_BYTES);
        assert_eq!(overlay.buffer(&first_key), None);
        let newest_key = DeltaKey::new("ses_17", "msg_17", DeltaPart::Text(0));
        assert_eq!(overlay.buffer(&newest_key).map(str::len), Some(512 * 1024));
    }

    fn text(overlay: &LiveOverlay) -> Option<&str> {
        overlay.buffer(&DeltaKey::new("ses_1", "msg_1", DeltaPart::Text(0)))
    }

    fn offer(overlay: &mut LiveOverlay, offset: usize, delta: &str) -> Offer {
        overlay.offer("ses_1", "msg_1", DeltaPart::Text(0), Some(offset), delta)
    }

    fn resume(overlay: &mut LiveOverlay, live: &str) {
        overlay.resume_message(
            "ses_1",
            "msg_1",
            &serde_json::json!({"metadata": {"ycoding.live": {"text": {"0": live}}}}),
        );
    }

    #[test]
    fn text_from_a_snapshot_and_positioned_deltas_show_every_word_once() {
        let mut overlay = LiveOverlay::new();
        resume(&mut overlay, "Hello wor");
        assert_eq!(offer(&mut overlay, 0, "Hello "), Offer::Known);
        assert_eq!(offer(&mut overlay, 6, "world"), Offer::Grown);
        assert_eq!(offer(&mut overlay, 11, "!"), Offer::Grown);
        assert_eq!(text(&overlay), Some("Hello world!"));
        resume(&mut overlay, "Hello");
        assert_eq!(text(&overlay), Some("Hello world!"));
    }

    #[test]
    fn deltas_ahead_of_the_held_text_wait_until_the_words_before_them_arrive() {
        let mut overlay = LiveOverlay::new();
        assert_eq!(offer(&mut overlay, 6, "wor"), Offer::Gap);
        assert_eq!(offer(&mut overlay, 9, "ld"), Offer::Gap);
        assert_eq!(text(&overlay), None);
        assert_eq!(overlay.message_buffers("ses_1", "msg_1").count(), 0);
        resume(&mut overlay, "Hello w");
        assert_eq!(text(&overlay), Some("Hello world"));

        assert_eq!(offer(&mut overlay, 14, "end"), Offer::Gap);
        assert_eq!(text(&overlay), Some("Hello world"));
        assert_eq!(offer(&mut overlay, 11, " to"), Offer::Grown);
        assert_eq!(text(&overlay), Some("Hello world toend"));
    }

    #[test]
    fn positions_count_utf16_units_and_never_split_a_character() {
        let mut overlay = LiveOverlay::new();
        resume(&mut overlay, "ไทย 🙂");
        assert_eq!(offer(&mut overlay, 4, "🙂 ดี"), Offer::Grown);
        assert_eq!(text(&overlay), Some("ไทย 🙂 ดี"));
        assert_eq!(offer(&mut overlay, 5, "x"), Offer::Known);
    }

    #[test]
    fn a_delta_without_a_position_is_appended_as_an_older_service_sends_it() {
        let mut overlay = LiveOverlay::new();
        for delta in ["ab", "ab"] {
            overlay.offer("ses_1", "msg_1", DeltaPart::Text(0), None, delta);
        }
        assert_eq!(text(&overlay), Some("abab"));
    }

    #[test]
    fn nothing_returns_once_a_part_has_finished() {
        let mut overlay = LiveOverlay::new();
        overlay.settle_part("ses_1", "msg_1", DeltaPart::Text(0));
        resume(&mut overlay, "late");
        assert_eq!(offer(&mut overlay, 0, "late"), Offer::Settled);
        assert_eq!(text(&overlay), None);
    }

    #[test]
    fn a_part_cut_at_the_size_limit_asks_for_nothing_more() {
        let mut overlay = LiveOverlay::new();
        let long = "a".repeat(MAX_PART_DELTA_BYTES);
        assert_eq!(offer(&mut overlay, 0, &long), Offer::Grown);
        assert_eq!(offer(&mut overlay, long.len(), "b"), Offer::Known);
        assert_eq!(offer(&mut overlay, long.len() + 1, "c"), Offer::Known);
        assert_eq!(overlay.active_bytes(), MAX_PART_DELTA_BYTES);
    }
}
