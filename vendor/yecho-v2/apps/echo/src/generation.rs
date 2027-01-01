use crate::playback::Authorization;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_CANCEL_HISTORY: usize = 64;

#[derive(
    Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize,
)]
pub struct GenerationId(pub u64);

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Reasoning,
    Synthesis,
    QueuedAudio,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelReason {
    Interrupt,
    Leave,
    Pause,
    ProfileChange,
    Revoked,
    Superseded,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CancelReceipt {
    pub cancelled: GenerationId,
    pub next: GenerationId,
    pub reason: CancelReason,
    pub stopped_reasoning: bool,
    pub stopped_synthesis: bool,
    pub dropped_audio_frames: u64,
    pub cancelled_at_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct GenerationTracker {
    current: GenerationId,
    active_reasoning: bool,
    active_synthesis: bool,
    queued_audio_frames: u64,
    cancelled_reasons: BTreeMap<u64, CancelReason>,
    cancel_timestamps: BTreeMap<u64, u64>,
}

impl GenerationTracker {
    pub fn current(&self) -> GenerationId {
        self.current
    }

    pub fn begin(&mut self, now_ms: u64) -> GenerationId {
        if self.current.0 > 0
            && (self.active_reasoning || self.active_synthesis || self.queued_audio_frames > 0)
        {
            self.record_cancellation(self.current.0, CancelReason::Superseded, now_ms);
        }
        self.current = GenerationId(self.current.0.saturating_add(1));
        self.active_reasoning = false;
        self.active_synthesis = false;
        self.queued_audio_frames = 0;
        self.current
    }

    pub fn register_reasoning(&mut self, id: GenerationId) -> bool {
        if id.0 == 0 || id != self.current {
            return false;
        }
        self.active_reasoning = true;
        true
    }

    pub fn register_synthesis(&mut self, id: GenerationId) -> bool {
        if id.0 == 0 || id != self.current {
            return false;
        }
        self.active_synthesis = true;
        true
    }

    pub fn enqueue_audio(&mut self, id: GenerationId, frames: u64) -> bool {
        if id.0 == 0 || id != self.current {
            return false;
        }
        self.queued_audio_frames = self.queued_audio_frames.saturating_add(frames);
        true
    }

    pub fn is_current(&self, id: GenerationId, stage: Stage) -> bool {
        if id.0 == 0 || id != self.current {
            return false;
        }
        match stage {
            Stage::Reasoning => self.active_reasoning,
            Stage::Synthesis => self.active_synthesis,
            Stage::QueuedAudio => self.queued_audio_frames > 0,
        }
    }

    pub fn admit_output(&self, id: GenerationId, stage: Stage) -> Result<(), CancelReason> {
        if self.is_current(id, stage) {
            return Ok(());
        }
        Err(self
            .cancelled_reasons
            .get(&id.0)
            .copied()
            .unwrap_or(CancelReason::Superseded))
    }

    pub fn cancel(&mut self, reason: CancelReason, now_ms: u64) -> CancelReceipt {
        let cancelled = self.current;
        let stopped_reasoning = self.active_reasoning;
        let stopped_synthesis = self.active_synthesis;
        let dropped_audio_frames = self.queued_audio_frames;

        self.active_reasoning = false;
        self.active_synthesis = false;
        self.queued_audio_frames = 0;
        self.record_cancellation(cancelled.0, reason, now_ms);
        self.current = GenerationId(self.current.0.saturating_add(1));

        CancelReceipt {
            cancelled,
            next: self.current,
            reason,
            stopped_reasoning,
            stopped_synthesis,
            dropped_audio_frames,
            cancelled_at_ms: now_ms,
        }
    }

    pub fn record_local_silence(
        &self,
        cancelled_id: GenerationId,
        silenced_at_ms: u64,
    ) -> Option<u64> {
        let cancelled_at_ms = *self.cancel_timestamps.get(&cancelled_id.0)?;
        silenced_at_ms.checked_sub(cancelled_at_ms)
    }

    pub fn enforce_authorization(
        &mut self,
        auth: &Authorization,
        expires_at_ms: Option<u64>,
        now_ms: u64,
    ) -> Option<CancelReceipt> {
        if auth.valid(expires_at_ms, now_ms) {
            return None;
        }
        Some(self.cancel(CancelReason::Revoked, now_ms))
    }

    fn record_cancellation(&mut self, id: u64, reason: CancelReason, now_ms: u64) {
        if !self.cancelled_reasons.contains_key(&id)
            && self.cancelled_reasons.len() >= MAX_CANCEL_HISTORY
            && let Some(oldest) = self.cancelled_reasons.keys().next().copied()
        {
            self.cancelled_reasons.remove(&oldest);
            self.cancel_timestamps.remove(&oldest);
        }
        self.cancelled_reasons.insert(id, reason);
        self.cancel_timestamps.insert(id, now_ms);
    }
}
