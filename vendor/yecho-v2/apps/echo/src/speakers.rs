use crate::text::{has_disallowed_control, has_secret_pattern};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

const MAX_SPEAKER_BYTES: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RoomConfig {
    pub max_speakers: usize,
    pub max_packets_per_speaker: usize,
    pub max_room_packets: usize,
    pub max_stale_ms: u64,
    pub max_packet_bytes: usize,
}

impl Default for RoomConfig {
    fn default() -> Self {
        Self {
            max_speakers: 32,
            max_packets_per_speaker: 16,
            max_room_packets: 128,
            max_stale_ms: 1_500,
            max_packet_bytes: 1_024,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SpeakerPacket {
    pub speaker: String,
    pub is_self: bool,
    pub is_bot: bool,
    pub seq: u64,
    pub timestamp_ms: u64,
    pub duration_ms: u32,
    pub text: String,
    pub is_final: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropReason {
    SelfSpeaker,
    OtherBot,
    InvalidSpeaker,
    SpeakerLimitReached,
    Stale,
    Duplicate,
    TooLarge,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IngestOutcome {
    Accepted { speaker: String, evicted: usize },
    Dropped(DropReason),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QueueStats {
    pub room_queued: usize,
    pub speaker_count: usize,
    pub oldest_age_ms: Option<u64>,
    pub dropped_packets: u64,
    pub stale_packets: u64,
    pub self_dropped: u64,
    pub bot_dropped: u64,
    pub reconnect_count: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct BufferedEntry {
    packet: SpeakerPacket,
    enqueued_ms: u64,
}

#[derive(Clone, Debug, Default)]
struct SpeakerState {
    queue: VecDeque<BufferedEntry>,
    last_emitted_seq: Option<u64>,
    last_timestamp_ms: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct MultiSpeakerTracker {
    config: RoomConfig,
    speakers: BTreeMap<String, SpeakerState>,
    room_queued: usize,
    active_speaker: Option<String>,
    dropped_packets: u64,
    stale_packets: u64,
    self_dropped: u64,
    bot_dropped: u64,
    reconnect_count: u64,
}

impl Default for MultiSpeakerTracker {
    fn default() -> Self {
        Self::new(RoomConfig::default())
    }
}

impl MultiSpeakerTracker {
    pub fn new(config: RoomConfig) -> Self {
        Self {
            config,
            speakers: BTreeMap::new(),
            room_queued: 0,
            active_speaker: None,
            dropped_packets: 0,
            stale_packets: 0,
            self_dropped: 0,
            bot_dropped: 0,
            reconnect_count: 0,
        }
    }

    pub fn ingest(&mut self, packet: SpeakerPacket, now_ms: u64) -> IngestOutcome {
        if packet.is_self {
            self.self_dropped = self.self_dropped.saturating_add(1);
            return IngestOutcome::Dropped(DropReason::SelfSpeaker);
        }
        if packet.is_bot {
            self.bot_dropped = self.bot_dropped.saturating_add(1);
            return IngestOutcome::Dropped(DropReason::OtherBot);
        }
        if !is_valid_speaker_handle(&packet.speaker) {
            self.dropped_packets = self.dropped_packets.saturating_add(1);
            return IngestOutcome::Dropped(DropReason::InvalidSpeaker);
        }
        if packet.text.len() > self.config.max_packet_bytes {
            self.dropped_packets = self.dropped_packets.saturating_add(1);
            return IngestOutcome::Dropped(DropReason::TooLarge);
        }
        if now_ms.saturating_sub(packet.timestamp_ms) > self.config.max_stale_ms {
            self.stale_packets = self.stale_packets.saturating_add(1);
            self.dropped_packets = self.dropped_packets.saturating_add(1);
            return IngestOutcome::Dropped(DropReason::Stale);
        }
        if !self.speakers.contains_key(&packet.speaker)
            && self.speakers.len() >= self.config.max_speakers
        {
            self.dropped_packets = self.dropped_packets.saturating_add(1);
            return IngestOutcome::Dropped(DropReason::SpeakerLimitReached);
        }
        if self.config.max_packets_per_speaker == 0 || self.config.max_room_packets == 0 {
            self.dropped_packets = self.dropped_packets.saturating_add(1);
            return IngestOutcome::Dropped(DropReason::SpeakerLimitReached);
        }

        let speaker_key = packet.speaker.clone();
        if let Some(state) = self.speakers.get(&speaker_key) {
            if state
                .last_emitted_seq
                .is_some_and(|emitted| packet.seq <= emitted)
            {
                self.stale_packets = self.stale_packets.saturating_add(1);
                self.dropped_packets = self.dropped_packets.saturating_add(1);
                return IngestOutcome::Dropped(DropReason::Stale);
            }
            if state.last_timestamp_ms.is_some_and(|last_ts| {
                packet.timestamp_ms.saturating_add(self.config.max_stale_ms) < last_ts
            }) {
                self.stale_packets = self.stale_packets.saturating_add(1);
                self.dropped_packets = self.dropped_packets.saturating_add(1);
                return IngestOutcome::Dropped(DropReason::Stale);
            }
            if state
                .queue
                .iter()
                .any(|entry| entry.packet.seq == packet.seq)
            {
                self.dropped_packets = self.dropped_packets.saturating_add(1);
                return IngestOutcome::Dropped(DropReason::Duplicate);
            }
        }

        let mut evicted = 0usize;
        {
            let state = self.speakers.entry(speaker_key.clone()).or_default();
            if state.queue.len() >= self.config.max_packets_per_speaker
                && state.queue.pop_front().is_some()
            {
                self.room_queued = self.room_queued.saturating_sub(1);
                self.dropped_packets = self.dropped_packets.saturating_add(1);
                evicted = evicted.saturating_add(1);
            }
        }

        while self.room_queued >= self.config.max_room_packets {
            if !self.evict_oldest_room_packet() {
                break;
            }
            self.dropped_packets = self.dropped_packets.saturating_add(1);
            evicted = evicted.saturating_add(1);
        }

        let state = self.speakers.entry(speaker_key.clone()).or_default();
        let ts = packet.timestamp_ms;
        let seq = packet.seq;
        let insert_at = state
            .queue
            .iter()
            .position(|entry| (entry.packet.timestamp_ms, entry.packet.seq) > (ts, seq))
            .unwrap_or(state.queue.len());
        state.queue.insert(
            insert_at,
            BufferedEntry {
                packet,
                enqueued_ms: now_ms,
            },
        );
        state.last_timestamp_ms = Some(state.last_timestamp_ms.map_or(ts, |prev| prev.max(ts)));
        self.room_queued = self.room_queued.saturating_add(1);

        IngestOutcome::Accepted {
            speaker: speaker_key,
            evicted,
        }
    }

    pub fn pop_next(&mut self, speaker: &str) -> Option<SpeakerPacket> {
        let state = self.speakers.get_mut(speaker)?;
        let entry = state.queue.pop_front()?;
        self.room_queued = self.room_queued.saturating_sub(1);
        state.last_emitted_seq = Some(
            state
                .last_emitted_seq
                .map_or(entry.packet.seq, |prev| prev.max(entry.packet.seq)),
        );
        self.active_speaker = Some(speaker.to_owned());
        Some(entry.packet)
    }

    pub fn active_speaker(&self) -> Option<&str> {
        self.active_speaker.as_deref()
    }

    pub fn on_speaker_change(&mut self, next_speaker: &str) {
        if self.active_speaker.as_deref() != Some(next_speaker) {
            self.active_speaker = Some(next_speaker.to_owned());
        }
    }

    pub fn reset_speaker(&mut self, speaker: &str) {
        if let Some(removed) = self.speakers.remove(speaker) {
            self.room_queued = self.room_queued.saturating_sub(removed.queue.len());
        }
        if self.active_speaker.as_deref() == Some(speaker) {
            self.active_speaker = None;
        }
    }

    pub fn reset_on_reconnect(&mut self) {
        self.speakers.clear();
        self.room_queued = 0;
        self.active_speaker = None;
        self.reconnect_count = self.reconnect_count.saturating_add(1);
    }

    pub fn queue_stats(&self, now_ms: u64) -> QueueStats {
        let oldest_enqueued = self
            .speakers
            .values()
            .filter_map(|state| state.queue.front().map(|entry| entry.enqueued_ms))
            .min();
        QueueStats {
            room_queued: self.room_queued,
            speaker_count: self.speakers.len(),
            oldest_age_ms: oldest_enqueued.map(|ts| now_ms.saturating_sub(ts)),
            dropped_packets: self.dropped_packets,
            stale_packets: self.stale_packets,
            self_dropped: self.self_dropped,
            bot_dropped: self.bot_dropped,
            reconnect_count: self.reconnect_count,
        }
    }

    fn evict_oldest_room_packet(&mut self) -> bool {
        let oldest_key = self
            .speakers
            .iter()
            .filter_map(|(key, state)| {
                state
                    .queue
                    .front()
                    .map(|entry| (entry.enqueued_ms, entry.packet.timestamp_ms, key.clone()))
            })
            .min()
            .map(|(_, _, key)| key);
        let Some(key) = oldest_key else {
            return false;
        };
        if let Some(state) = self.speakers.get_mut(&key)
            && state.queue.pop_front().is_some()
        {
            self.room_queued = self.room_queued.saturating_sub(1);
            return true;
        }
        false
    }
}

pub(crate) fn is_valid_speaker_handle(speaker: &str) -> bool {
    !speaker.trim().is_empty()
        && speaker.len() <= MAX_SPEAKER_BYTES
        && !speaker.contains('@')
        && !has_disallowed_control(speaker, false)
        && !has_secret_pattern(speaker, true)
}
