use crate::metrics::{
    MAX_SAMPLES_PER_STAGE, MIN_P50_SAMPLES, MIN_P95_SAMPLES, MIN_P99_SAMPLES, audio_estimate,
    percentile,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryLayer {
    LocalPlayback,
    ConnectorSend,
    RemoteAudibility,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum TranslationStage {
    UploadQueue,
    FirstUpload,
    ProviderAudio,
    FirstAudio,
    LocalBuffer,
    FirstPlayback,
    Cleanup,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TranslationSnapshot {
    pub turns: u64,
    pub completed: u64,
    pub incomplete: u64,
    pub dropped_audio_ms: u64,
    pub upload_queue_ms: LatencySummary,
    pub first_upload_ms: LatencySummary,
    pub provider_audio_ms: LatencySummary,
    pub first_audio_ms: LatencySummary,
    pub local_buffer_ms: LatencySummary,
    pub first_playback_ms: LatencySummary,
    pub cleanup_ms: LatencySummary,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct LatencySummary {
    pub count: u64,
    pub window: usize,
    pub p50_ms: Option<u64>,
    pub p95_ms: Option<u64>,
    pub p99_ms: Option<u64>,
    pub max_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct LayerSnapshot {
    pub sent_count: u64,
    pub ack_count: u64,
    pub dropped_count: u64,
    pub latency_ms: LatencySummary,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderUsageSnapshot {
    pub events: u64,
    pub unpriced_events: u64,
    pub cost_incomplete: bool,
    pub priced_cost_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticsSnapshot {
    pub dropped_packets: u64,
    pub late_frames: u64,
    pub false_starts: u64,
    pub reconnect_count: u64,
    pub queue_age_ms: LatencySummary,
    pub time_to_first_audio_ms: LatencySummary,
    pub interrupt_to_local_silence_ms: LatencySummary,
    pub local_playback: LayerSnapshot,
    pub connector_send: LayerSnapshot,
    pub remote_audibility: LayerSnapshot,
    pub provider_usage: ProviderUsageSnapshot,
    pub live_translation: TranslationSnapshot,
}

#[derive(Clone, Debug)]
struct SampleWindow {
    samples: VecDeque<u64>,
    count: u64,
}

impl Default for SampleWindow {
    fn default() -> Self {
        Self {
            samples: VecDeque::with_capacity(MAX_SAMPLES_PER_STAGE),
            count: 0,
        }
    }
}

impl SampleWindow {
    fn push(&mut self, ms: u64) {
        if self.samples.len() >= MAX_SAMPLES_PER_STAGE {
            self.samples.pop_front();
        }
        self.samples.push_back(ms);
        self.count = self.count.saturating_add(1);
    }

    fn summarize(&self) -> LatencySummary {
        if self.samples.is_empty() {
            return LatencySummary {
                count: self.count,
                window: 0,
                p50_ms: None,
                p95_ms: None,
                p99_ms: None,
                max_ms: None,
            };
        }
        let mut sorted: Vec<u64> = self.samples.iter().copied().collect();
        sorted.sort_unstable();
        let n = sorted.len();
        LatencySummary {
            count: self.count,
            window: n,
            p50_ms: (n >= MIN_P50_SAMPLES).then(|| percentile(&sorted, 50)),
            p95_ms: (n >= MIN_P95_SAMPLES).then(|| percentile(&sorted, 95)),
            p99_ms: (n >= MIN_P99_SAMPLES).then(|| percentile(&sorted, 99)),
            max_ms: Some(sorted[n - 1]),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct LayerState {
    sent_count: u64,
    ack_count: u64,
    dropped_count: u64,
    latency: SampleWindow,
}

impl LayerState {
    fn snapshot(&self) -> LayerSnapshot {
        LayerSnapshot {
            sent_count: self.sent_count,
            ack_count: self.ack_count,
            dropped_count: self.dropped_count,
            latency_ms: self.latency.summarize(),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct TranslationState {
    turns: u64,
    completed: u64,
    incomplete: u64,
    dropped_audio_ms: u64,
    upload_queue: SampleWindow,
    first_upload: SampleWindow,
    provider_audio: SampleWindow,
    first_audio: SampleWindow,
    local_buffer: SampleWindow,
    first_playback: SampleWindow,
    cleanup: SampleWindow,
}

#[derive(Clone, Debug, Default)]
pub struct Diagnostics {
    dropped_packets: u64,
    late_frames: u64,
    false_starts: u64,
    reconnect_count: u64,
    queue_age: SampleWindow,
    time_to_first_audio: SampleWindow,
    interrupt_to_local_silence: SampleWindow,
    local_playback: LayerState,
    connector_send: LayerState,
    remote_audibility: LayerState,
    usage_events: u64,
    unpriced_events: u64,
    priced_cost_usd: Option<f64>,
    translation: TranslationState,
}

impl Diagnostics {
    pub fn record_dropped_packets(&mut self, count: u64) {
        self.dropped_packets = self.dropped_packets.saturating_add(count);
    }

    pub fn record_late_frames(&mut self, count: u64) {
        self.late_frames = self.late_frames.saturating_add(count);
    }

    pub fn record_false_start(&mut self) {
        self.false_starts = self.false_starts.saturating_add(1);
    }

    pub fn record_reconnect(&mut self) {
        self.reconnect_count = self.reconnect_count.saturating_add(1);
    }

    pub fn record_queue_age(&mut self, ms: u64) {
        self.queue_age.push(ms);
    }

    pub fn record_time_to_first_audio(&mut self, ms: u64) {
        self.time_to_first_audio.push(ms);
    }

    pub fn record_interrupt_to_local_silence(&mut self, ms: u64) {
        self.interrupt_to_local_silence.push(ms);
    }

    pub fn record_layer_send(&mut self, layer: DeliveryLayer, latency_ms: u64) {
        let state = self.layer_mut(layer);
        state.sent_count = state.sent_count.saturating_add(1);
        state.latency.push(latency_ms);
    }

    pub fn record_layer_ack(&mut self, layer: DeliveryLayer) {
        let state = self.layer_mut(layer);
        state.ack_count = state.ack_count.saturating_add(1);
    }

    pub fn record_layer_drop(&mut self, layer: DeliveryLayer, count: u64) {
        let state = self.layer_mut(layer);
        state.dropped_count = state.dropped_count.saturating_add(count);
    }

    pub fn record_translation(&mut self, stage: TranslationStage, ms: u64) {
        let state = &mut self.translation;
        match stage {
            TranslationStage::UploadQueue => &mut state.upload_queue,
            TranslationStage::FirstUpload => &mut state.first_upload,
            TranslationStage::ProviderAudio => &mut state.provider_audio,
            TranslationStage::FirstAudio => &mut state.first_audio,
            TranslationStage::LocalBuffer => &mut state.local_buffer,
            TranslationStage::FirstPlayback => &mut state.first_playback,
            TranslationStage::Cleanup => &mut state.cleanup,
        }
        .push(ms);
    }

    pub fn record_translation_turn(&mut self) {
        self.translation.turns = self.translation.turns.saturating_add(1);
    }

    pub fn record_translation_end(&mut self, complete: bool) {
        let count = if complete {
            &mut self.translation.completed
        } else {
            &mut self.translation.incomplete
        };
        *count = count.saturating_add(1);
    }

    pub fn record_translation_drop(&mut self, audio_ms: u64) {
        self.translation.dropped_audio_ms =
            self.translation.dropped_audio_ms.saturating_add(audio_ms);
    }

    pub fn record_provider_usage(
        &mut self,
        model: &str,
        output_ms: u32,
        elapsed_ms: u32,
        year: i32,
    ) {
        self.usage_events = self.usage_events.saturating_add(1);
        match audio_estimate(model, output_ms, elapsed_ms, year) {
            Some(cost) => {
                self.priced_cost_usd = Some(self.priced_cost_usd.unwrap_or(0.0) + cost);
            }
            None => {
                self.unpriced_events = self.unpriced_events.saturating_add(1);
            }
        }
    }

    pub fn snapshot(&self) -> DiagnosticsSnapshot {
        DiagnosticsSnapshot {
            dropped_packets: self.dropped_packets,
            late_frames: self.late_frames,
            false_starts: self.false_starts,
            reconnect_count: self.reconnect_count,
            queue_age_ms: self.queue_age.summarize(),
            time_to_first_audio_ms: self.time_to_first_audio.summarize(),
            interrupt_to_local_silence_ms: self.interrupt_to_local_silence.summarize(),
            local_playback: self.local_playback.snapshot(),
            connector_send: self.connector_send.snapshot(),
            remote_audibility: self.remote_audibility.snapshot(),
            provider_usage: ProviderUsageSnapshot {
                events: self.usage_events,
                unpriced_events: self.unpriced_events,
                cost_incomplete: self.unpriced_events > 0,
                priced_cost_usd: self.priced_cost_usd,
            },
            live_translation: TranslationSnapshot {
                turns: self.translation.turns,
                completed: self.translation.completed,
                incomplete: self.translation.incomplete,
                dropped_audio_ms: self.translation.dropped_audio_ms,
                upload_queue_ms: self.translation.upload_queue.summarize(),
                first_upload_ms: self.translation.first_upload.summarize(),
                provider_audio_ms: self.translation.provider_audio.summarize(),
                first_audio_ms: self.translation.first_audio.summarize(),
                local_buffer_ms: self.translation.local_buffer.summarize(),
                first_playback_ms: self.translation.first_playback.summarize(),
                cleanup_ms: self.translation.cleanup.summarize(),
            },
        }
    }

    fn layer_mut(&mut self, layer: DeliveryLayer) -> &mut LayerState {
        match layer {
            DeliveryLayer::LocalPlayback => &mut self.local_playback,
            DeliveryLayer::ConnectorSend => &mut self.connector_send,
            DeliveryLayer::RemoteAudibility => &mut self.remote_audibility,
        }
    }
}
