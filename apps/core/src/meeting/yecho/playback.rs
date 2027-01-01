use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;
use yecho_sdk::{Cancellation, Error, PrivateAudio, Result};

pub const PRIVATE_READ_CHUNK: usize = 960;
const EMPTY_WAIT: Duration = Duration::from_millis(5);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlaybackStats {
    pub samples: u64,
    pub chunks: u64,
    pub peak_level: f32,
    pub cancelled: bool,
    pub completed: bool,
}

pub trait PrivateAudioSink: Send + Sync {
    fn write(&self, pcm: &[i16], cancel: &Cancellation) -> Result<()>;
    fn finish(&self) -> Result<()> {
        Ok(())
    }
    /// Flush or silence buffered output immediately on interruption, detach, or failure.
    fn cancel(&self) {}
}

pub trait SystemVoice: Send + Sync {
    fn synthesize(&self, voice: &str, text: &str, cancel: &Cancellation) -> Result<Vec<i16>>;
}

pub fn rms_level(pcm: &[i16]) -> f32 {
    if pcm.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = pcm
        .iter()
        .map(|&sample| {
            let normalized = f64::from(sample) / f64::from(i16::MAX);
            normalized * normalized
        })
        .sum();
    (sum_sq / pcm.len() as f64).sqrt().clamp(0.0, 1.0) as f32
}

pub fn drive_private_audio_with_lease(
    audio: &PrivateAudio,
    sink: &dyn PrivateAudioSink,
    cancel: &Cancellation,
    lease_cancelled: &AtomicBool,
    level: &mut dyn FnMut(f32),
    recorded: &Mutex<PlaybackStats>,
) -> Result<()> {
    let mut local = PlaybackStats::default();
    let check_active = || -> Result<()> {
        cancel.check()?;
        if lease_cancelled.load(Ordering::Acquire) {
            return Err(Error::new(
                "host_unavailable",
                "The selected private audio output disconnected.",
            ));
        }
        Ok(())
    };
    loop {
        if let Err(err) = check_active() {
            sink.cancel();
            local.cancelled = true;
            merge_stats(recorded, local);
            return Err(err);
        }
        match audio.read(PRIVATE_READ_CHUNK) {
            None => {
                if let Err(err) = check_active() {
                    sink.cancel();
                    local.cancelled = true;
                    merge_stats(recorded, local);
                    return Err(err);
                }
                if let Err(err) = sink.finish() {
                    sink.cancel();
                    local.cancelled =
                        cancel.check().is_err() || lease_cancelled.load(Ordering::Acquire);
                    merge_stats(recorded, local);
                    return Err(err);
                }
                local.completed = true;
                merge_stats(recorded, local);
                return Ok(());
            }
            Some(chunk) if chunk.is_empty() => {
                thread::park_timeout(EMPTY_WAIT);
            }
            Some(chunk) => {
                if let Err(err) = check_active() {
                    sink.cancel();
                    local.cancelled = true;
                    merge_stats(recorded, local);
                    return Err(err);
                }
                let current_level = rms_level(&chunk);
                level(current_level);
                if let Err(err) = check_active() {
                    sink.cancel();
                    local.cancelled = true;
                    merge_stats(recorded, local);
                    return Err(err);
                }
                if let Err(err) = sink.write(&chunk, cancel) {
                    sink.cancel();
                    local.cancelled =
                        cancel.check().is_err() || lease_cancelled.load(Ordering::Acquire);
                    merge_stats(recorded, local);
                    return Err(err);
                }
                local.samples = local.samples.saturating_add(chunk.len() as u64);
                local.chunks = local.chunks.saturating_add(1);
                if current_level > local.peak_level {
                    local.peak_level = current_level;
                }
            }
        }
    }
}

fn merge_stats(target: &Mutex<PlaybackStats>, local: PlaybackStats) {
    let mut stats = target.lock().unwrap_or_else(|e| e.into_inner());
    stats.samples = stats.samples.saturating_add(local.samples);
    stats.chunks = stats.chunks.saturating_add(local.chunks);
    if local.peak_level > stats.peak_level {
        stats.peak_level = local.peak_level;
    }
    stats.cancelled |= local.cancelled;
    stats.completed |= local.completed;
}
