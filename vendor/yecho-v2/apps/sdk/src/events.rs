use crate::{Mode, Outcome, Segment, State};
use serde::Serialize;
use std::collections::VecDeque;

#[derive(Clone, Serialize)]
pub struct Event {
    pub sequence: u64,
    pub generation: u64,
    pub call_id: Option<String>,
    pub kind: EventKind,
}

#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    State {
        state: State,
        destination: Option<&'static str>,
        mode: Mode,
    },
    Controls {
        listening: bool,
        muted: bool,
        takeover: bool,
        host_muted: bool,
    },
    Health {
        media: bool,
        encrypted: bool,
        stopping: bool,
        speaking: bool,
        previewing: bool,
        dropped_frames: u64,
    },
    Issue {
        code: &'static str,
        message: &'static str,
    },
    Transcript {
        segment: Segment,
    },
    Consent {
        speaker: String,
        granted: bool,
    },
    Review {
        review_id: u64,
        text: String,
    },
    Complete {
        outcome: Outcome,
        persisted: bool,
    },
    Forgotten {
        call_id: String,
    },
}

impl EventKind {
    fn content(&self) -> bool {
        matches!(
            self,
            Self::Transcript { .. } | Self::Review { .. } | Self::Consent { .. }
        )
    }
    fn durable(&self) -> bool {
        matches!(
            self,
            Self::Complete { .. }
                | Self::Transcript {
                    segment: Segment {
                        finalised: true,
                        ..
                    }
                }
        )
    }
}

#[derive(Serialize)]
pub struct Batch {
    pub items: Vec<Event>,
    pub cursor: u64,
    pub lagged: bool,
}

#[derive(Default)]
pub(crate) struct Delivery {
    recent: VecDeque<Event>,
    pending: VecDeque<Event>,
    acknowledged: u64,
}
impl Delivery {
    pub(crate) fn room(&self) -> bool {
        self.pending.len() < 512
    }
    pub(crate) fn push(&mut self, event: Event) {
        if event.kind.durable() {
            self.pending.push_back(event.clone());
        }
        if self.recent.len() == 128 {
            self.recent.pop_front();
        }
        self.recent.push_back(event);
    }
    pub(crate) fn forget(&mut self, call_id: &str) {
        for events in [&mut self.recent, &mut self.pending] {
            events.retain(|e| e.call_id.as_deref() != Some(call_id) || !e.kind.content());
        }
    }
    pub(crate) fn acknowledge(&mut self, seq: u64) {
        self.acknowledged = self.acknowledged.max(seq);
        while self.pending.front().is_some_and(|e| e.sequence <= seq) {
            self.pending.pop_front();
        }
    }
    pub(crate) fn read(&self, after: u64, limit: usize) -> Batch {
        let first = self.recent.front().map_or(1, |e| e.sequence);
        let after = after.max(self.acknowledged);
        let lagged = after.saturating_add(1) < first;
        let items: Vec<_> = self
            .pending
            .iter()
            .filter(|e| e.sequence > after && e.sequence < first)
            .chain(self.recent.iter().filter(|e| e.sequence > after))
            .take(limit.min(128))
            .cloned()
            .collect();
        let cursor = items.last().map_or(after, |e| e.sequence);
        Batch {
            items,
            cursor,
            lagged,
        }
    }
}
