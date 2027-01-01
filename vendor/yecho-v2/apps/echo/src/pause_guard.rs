use crate::speakers::is_valid_speaker_handle;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const THAI_COMPLETE_PARTICLES: &[&str] = &[
    "นะครับ",
    "นะคะ",
    "ครับ",
    "ค่ะ",
    "คะ",
    "จ้า",
    "จ้ะ",
    "หรือยัง",
    "ไหม",
    "มั้ย",
    "แล้ว",
];

const THAI_INCOMPLETE_ENDINGS: &[&str] = &[
    "ขอเช็ก",
    "ขอเช็ค",
    "ขอดู",
    "ขอถาม",
    "ขอตรวจ",
    "ขอสรุป",
    "ช่วยเช็ก",
    "ช่วยเช็ค",
    "ช่วยดู",
    "แล้วก็",
    "ก่อนที่",
    "เกี่ยวกับ",
    "สำหรับ",
    "เดี๋ยวผม",
    "เดี๋ยวเรา",
    "เดี๋ยว",
    "กำลัง",
    "เพราะ",
    "เรื่อง",
    "และ",
    "หรือ",
    "แต่",
    "กับ",
    "ของ",
    "ที่",
    "ว่า",
    "ถ้า",
    "คือ",
    "เป็น",
    "จะ",
    "ให้",
    "ใน",
    "จาก",
    "ถึง",
    "ตอน",
    "พอ",
    "เมื่อ",
];

const ENGLISH_INCOMPLETE_ENDINGS: &[&str] = &[
    "the", "a", "an", "to", "of", "in", "on", "at", "for", "with", "from", "by", "about", "and",
    "or", "but", "if", "that", "which", "because", "so", "is", "are", "was", "were", "will",
    "would", "can", "could", "should", "let", "check",
];

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PauseGuardConfig {
    pub complete_pause_ms: u64,
    pub incomplete_pause_ms: u64,
    pub ellipsis_pause_ms: u64,
    pub max_hold_ms: u64,
    pub max_buffer_bytes: usize,
    pub max_speakers: usize,
}

impl Default for PauseGuardConfig {
    fn default() -> Self {
        Self {
            complete_pause_ms: 600,
            incomplete_pause_ms: 1_800,
            ellipsis_pause_ms: 2_200,
            max_hold_ms: 5_000,
            max_buffer_bytes: 2_048,
            max_speakers: 32,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum PauseDecision {
    Hold {
        speaker: String,
        wait_until_ms: u64,
        incomplete: bool,
    },
    Ready {
        speaker: String,
        text: String,
        held_ms: u64,
        was_incomplete: bool,
    },
    Empty,
}

#[derive(Clone, Debug)]
struct SpeakerBuffer {
    text: String,
    started_at_ms: u64,
    wait_until_ms: u64,
    ever_incomplete: bool,
    current_incomplete: bool,
}

#[derive(Clone, Debug)]
pub struct PauseGuard {
    config: PauseGuardConfig,
    buffers: BTreeMap<String, SpeakerBuffer>,
}

impl Default for PauseGuard {
    fn default() -> Self {
        Self::new(PauseGuardConfig::default())
    }
}

impl PauseGuard {
    pub fn new(config: PauseGuardConfig) -> Self {
        Self {
            config,
            buffers: BTreeMap::new(),
        }
    }

    pub fn push_fragment(&mut self, speaker: &str, fragment: &str, now_ms: u64) -> PauseDecision {
        if !is_valid_speaker_handle(speaker) {
            return PauseDecision::Empty;
        }
        let trimmed = fragment.trim();
        if trimmed.is_empty() {
            return self.poll(speaker, now_ms);
        }
        if !self.buffers.contains_key(speaker) && self.buffers.len() >= self.config.max_speakers {
            return PauseDecision::Empty;
        }

        let has_ellipsis = ends_with_ellipsis(trimmed);
        let incomplete = is_incomplete_utterance(trimmed);
        let cleaned = strip_trailing_ellipsis(trimmed);
        let pause_ms = if has_ellipsis {
            self.config.ellipsis_pause_ms
        } else if incomplete {
            self.config.incomplete_pause_ms
        } else {
            self.config.complete_pause_ms
        };

        let buf = self
            .buffers
            .entry(speaker.to_owned())
            .or_insert_with(|| SpeakerBuffer {
                text: String::new(),
                started_at_ms: now_ms,
                wait_until_ms: now_ms.saturating_add(pause_ms),
                ever_incomplete: false,
                current_incomplete: false,
            });

        append_fragment(&mut buf.text, cleaned, self.config.max_buffer_bytes);
        buf.ever_incomplete |= incomplete;
        buf.current_incomplete = incomplete;
        let max_deadline = buf.started_at_ms.saturating_add(self.config.max_hold_ms);
        buf.wait_until_ms = now_ms.saturating_add(pause_ms).min(max_deadline);

        PauseDecision::Hold {
            speaker: speaker.to_owned(),
            wait_until_ms: buf.wait_until_ms,
            incomplete: buf.current_incomplete,
        }
    }

    pub fn poll(&mut self, speaker: &str, now_ms: u64) -> PauseDecision {
        let Some(buf) = self.buffers.get(speaker) else {
            return PauseDecision::Empty;
        };
        if now_ms < buf.wait_until_ms {
            return PauseDecision::Hold {
                speaker: speaker.to_owned(),
                wait_until_ms: buf.wait_until_ms,
                incomplete: buf.current_incomplete,
            };
        }
        let Some(finished) = self.buffers.remove(speaker) else {
            return PauseDecision::Empty;
        };
        PauseDecision::Ready {
            speaker: speaker.to_owned(),
            text: finished.text,
            held_ms: now_ms.saturating_sub(finished.started_at_ms),
            was_incomplete: finished.ever_incomplete,
        }
    }

    pub fn reset_speaker(&mut self, speaker: &str) {
        self.buffers.remove(speaker);
    }

    pub fn reset(&mut self) {
        self.buffers.clear();
    }
}

pub fn is_incomplete_utterance(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if ends_with_ellipsis(trimmed)
        || trimmed.ends_with(['-', '\u{2014}', '\u{2013}', ',', ':', ';'])
    {
        return true;
    }
    if trimmed.ends_with(['?', '!', '.']) {
        return false;
    }
    if THAI_COMPLETE_PARTICLES
        .iter()
        .any(|ending| trimmed.ends_with(ending))
    {
        return false;
    }
    if THAI_INCOMPLETE_ENDINGS
        .iter()
        .any(|ending| trimmed.ends_with(ending))
    {
        return true;
    }
    if let Some(last_word) = trimmed.split_whitespace().next_back() {
        let lower = last_word.to_ascii_lowercase();
        if ENGLISH_INCOMPLETE_ENDINGS.contains(&lower.as_str()) {
            return true;
        }
    }
    false
}

fn ends_with_ellipsis(text: &str) -> bool {
    text.ends_with('\u{2026}') || text.ends_with("..")
}

fn strip_trailing_ellipsis(text: &str) -> &str {
    text.trim_end_matches(|c: char| c == '\u{2026}' || c == '.' || c.is_whitespace())
}

fn append_fragment(target: &mut String, fragment: &str, max_bytes: usize) {
    if fragment.is_empty() {
        return;
    }
    let sep = if !target.is_empty() && !target.ends_with(char::is_whitespace) {
        " "
    } else {
        ""
    };
    let available = max_bytes.saturating_sub(target.len());
    if available <= sep.len() {
        return;
    }
    if !sep.is_empty() {
        target.push_str(sep);
    }
    let remaining = max_bytes.saturating_sub(target.len());
    if fragment.len() <= remaining {
        target.push_str(fragment);
        return;
    }
    let mut end = remaining;
    while end > 0 && !fragment.is_char_boundary(end) {
        end -= 1;
    }
    target.push_str(&fragment[..end]);
}
