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
                if let Err(err) = check_active() {
                    sink.cancel();
                    local.cancelled = true;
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

#[cfg(target_os = "macos")]
mod platform {
    use super::{PRIVATE_READ_CHUNK, PrivateAudioSink};
    use std::ffi::{c_char, c_int, c_void};
    use std::ptr::NonNull;
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant};
    use yecho_sdk::{Cancellation, Error, Result};

    const STALL_TIMEOUT: Duration = Duration::from_secs(2);

    unsafe extern "C" {
        fn yc_meeting_output_open(err_buf: *mut c_char, err_cap: usize) -> *mut c_void;
        fn yc_meeting_output_write(
            handle: *mut c_void,
            samples: *const i16,
            count: usize,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> c_int;
        fn yc_meeting_output_finish(
            handle: *mut c_void,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> c_int;
        fn yc_meeting_output_cancel(handle: *mut c_void);
        fn yc_meeting_output_close(handle: *mut c_void);
    }

    struct OutputQueue(NonNull<c_void>);

    unsafe impl Send for OutputQueue {}
    unsafe impl Sync for OutputQueue {}

    impl OutputQueue {
        fn open() -> Result<Self> {
            let mut err_buf = [0u8; 512];
            let ptr = unsafe {
                yc_meeting_output_open(err_buf.as_mut_ptr().cast::<c_char>(), err_buf.len())
            };
            NonNull::new(ptr).map(Self).ok_or_else(|| {
                Error::new(
                    "host_unavailable",
                    "Unable to open private meeting audio output.",
                )
            })
        }

        fn write_chunk(&self, pcm: &[i16], cancel: &Cancellation) -> Result<()> {
            let deadline = Instant::now() + STALL_TIMEOUT;
            loop {
                if let Err(err) = cancel.check() {
                    self.cancel();
                    return Err(err);
                }
                let mut err_buf = [0u8; 512];
                let rc = unsafe {
                    yc_meeting_output_write(
                        self.0.as_ptr(),
                        pcm.as_ptr(),
                        pcm.len(),
                        err_buf.as_mut_ptr().cast::<c_char>(),
                        err_buf.len(),
                    )
                };
                match rc {
                    0 => return Ok(()),
                    1 => {
                        return Err(Error::new(
                            "cancelled",
                            "Private meeting audio playback was cancelled.",
                        ));
                    }
                    3 => {
                        if Instant::now() >= deadline {
                            self.cancel();
                            return Err(Error::new(
                                "host_unavailable",
                                "Private meeting audio output stalled waiting for the device.",
                            ));
                        }
                    }
                    _ => {
                        self.cancel();
                        return Err(Error::new(
                            "host_unavailable",
                            "Private meeting audio output failed to write.",
                        ));
                    }
                }
                if let Err(err) = cancel.check() {
                    self.cancel();
                    return Err(err);
                }
            }
        }

        fn finish(&self) -> Result<()> {
            let deadline = Instant::now() + STALL_TIMEOUT;
            loop {
                let mut err_buf = [0u8; 512];
                let rc = unsafe {
                    yc_meeting_output_finish(
                        self.0.as_ptr(),
                        err_buf.as_mut_ptr().cast::<c_char>(),
                        err_buf.len(),
                    )
                };
                match rc {
                    0 => return Ok(()),
                    1 => {
                        return Err(Error::new(
                            "cancelled",
                            "Private meeting audio playback was cancelled.",
                        ));
                    }
                    3 => {
                        if Instant::now() >= deadline {
                            self.cancel();
                            return Err(Error::new(
                                "host_unavailable",
                                "Private meeting audio output stalled while draining.",
                            ));
                        }
                    }
                    _ => {
                        self.cancel();
                        return Err(Error::new(
                            "host_unavailable",
                            "Private meeting audio output failed to drain.",
                        ));
                    }
                }
            }
        }

        fn cancel(&self) {
            unsafe { yc_meeting_output_cancel(self.0.as_ptr()) };
        }
    }

    impl Drop for OutputQueue {
        fn drop(&mut self) {
            unsafe { yc_meeting_output_close(self.0.as_ptr()) };
        }
    }

    /// Lazy macOS AudioQueue output for 24 kHz mono signed 16-bit private audio.
    pub struct MacPrivateAudioSink {
        queue: Mutex<Option<Arc<OutputQueue>>>,
    }

    impl MacPrivateAudioSink {
        pub fn new() -> Self {
            Self {
                queue: Mutex::new(None),
            }
        }

        fn queue(&self) -> Result<Arc<OutputQueue>> {
            let mut guard = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = guard.as_ref() {
                return Ok(existing.clone());
            }
            let opened = Arc::new(OutputQueue::open()?);
            *guard = Some(opened.clone());
            Ok(opened)
        }

        fn take_queue(&self) -> Option<Arc<OutputQueue>> {
            self.queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        }
    }

    impl Default for MacPrivateAudioSink {
        fn default() -> Self {
            Self::new()
        }
    }

    impl PrivateAudioSink for MacPrivateAudioSink {
        fn write(&self, pcm: &[i16], cancel: &Cancellation) -> Result<()> {
            cancel.check()?;
            if pcm.is_empty() {
                return Ok(());
            }
            let queue = self.queue()?;
            for chunk in pcm.chunks(PRIVATE_READ_CHUNK) {
                if let Err(err) = queue.write_chunk(chunk, cancel) {
                    let mut guard = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
                    if guard.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &queue)) {
                        guard.take();
                    }
                    return Err(err);
                }
            }
            Ok(())
        }

        fn finish(&self) -> Result<()> {
            let Some(queue) = self.take_queue() else {
                return Ok(());
            };
            queue.finish()
        }

        fn cancel(&self) {
            if let Some(queue) = self.take_queue() {
                queue.cancel();
            }
        }
    }

    pub fn default_private_audio_sink() -> Option<std::sync::Arc<dyn PrivateAudioSink>> {
        Some(Arc::new(MacPrivateAudioSink::new()))
    }

    #[cfg(test)]
    pub(crate) fn verify_null_output_ffi_safety() {
        let mut err = [0u8; 64];
        let sample = [0i16; 1];
        assert_eq!(
            unsafe {
                yc_meeting_output_write(
                    std::ptr::null_mut(),
                    sample.as_ptr(),
                    sample.len(),
                    err.as_mut_ptr().cast::<c_char>(),
                    err.len(),
                )
            },
            2
        );
        assert_eq!(
            unsafe {
                yc_meeting_output_finish(
                    std::ptr::null_mut(),
                    err.as_mut_ptr().cast::<c_char>(),
                    err.len(),
                )
            },
            0
        );
        unsafe { yc_meeting_output_cancel(std::ptr::null_mut()) };
        unsafe { yc_meeting_output_close(std::ptr::null_mut()) };
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::PrivateAudioSink;
    use std::sync::Arc;

    pub fn default_private_audio_sink() -> Option<Arc<dyn PrivateAudioSink>> {
        None
    }
}

pub use platform::default_private_audio_sink;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use platform::verify_null_output_ffi_safety;
