use super::audio::AudioInput;
use super::pcm::AudioSource;
use super::runtime::{MeetingRuntime, NativeAudioOutcome};
use crate::exec::TaskHandle;
use futures_util::FutureExt;
use see::sync as watch;
use std::sync::Arc;
use std::time::Duration;

const POLL_INTERVAL: Duration = Duration::from_millis(50);

pub trait TapSource: Send + 'static {
    fn sample_rate(&self) -> u32;
    fn drain(&mut self, out: &mut [f32]) -> usize;
    fn dropped(&self) -> u64;
}

pub fn native_capture_supported() -> bool {
    cfg!(target_os = "macos")
}

pub fn native_failure_reason(message: &str) -> &'static str {
    if message.starts_with("System audio capture could not start") {
        "native_permission_denied"
    } else if message.starts_with("Native system audio capture requires") {
        "native_unsupported"
    } else {
        "native_failed"
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::TapSource;
    use std::ffi::{CStr, c_char, c_void};
    use std::ptr::NonNull;

    unsafe extern "C" {
        fn yc_meeting_audio_start(
            out_sample_rate: *mut u32,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> *mut c_void;
        fn yc_meeting_audio_drain(
            handle: *mut c_void,
            out_samples: *mut f32,
            max_samples: usize,
        ) -> usize;
        fn yc_meeting_audio_dropped(handle: *mut c_void) -> u64;
        fn yc_meeting_audio_stop(handle: *mut c_void);
    }

    pub struct SystemAudioTap {
        handle: NonNull<c_void>,
        sample_rate: u32,
    }

    unsafe impl Send for SystemAudioTap {}

    impl SystemAudioTap {
        pub fn start() -> Result<Self, String> {
            let mut sample_rate = 0u32;
            let mut err_buf = [0u8; 512];
            let ptr = unsafe {
                yc_meeting_audio_start(
                    &mut sample_rate,
                    err_buf.as_mut_ptr().cast::<c_char>(),
                    err_buf.len(),
                )
            };
            let Some(handle) = NonNull::new(ptr) else {
                let message = CStr::from_bytes_until_nul(&err_buf)
                    .ok()
                    .and_then(|value| value.to_str().ok())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or("Unable to start native macOS system audio capture");
                return Err(message.to_owned());
            };
            if !(8000..=192_000).contains(&sample_rate) {
                unsafe { yc_meeting_audio_stop(handle.as_ptr()) };
                return Err("Unsupported system audio tap sample rate".into());
            }
            Ok(Self {
                handle,
                sample_rate,
            })
        }
    }

    impl TapSource for SystemAudioTap {
        fn sample_rate(&self) -> u32 {
            self.sample_rate
        }

        fn drain(&mut self, out: &mut [f32]) -> usize {
            if out.is_empty() {
                return 0;
            }
            unsafe { yc_meeting_audio_drain(self.handle.as_ptr(), out.as_mut_ptr(), out.len()) }
        }

        fn dropped(&self) -> u64 {
            unsafe { yc_meeting_audio_dropped(self.handle.as_ptr()) }
        }
    }

    impl Drop for SystemAudioTap {
        fn drop(&mut self) {
            unsafe { yc_meeting_audio_stop(self.handle.as_ptr()) };
        }
    }

    #[cfg(test)]
    pub(super) fn verify_null_ffi_safety() {
        let mut buf = [0.0f32; 4];
        assert_eq!(
            unsafe { yc_meeting_audio_drain(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len()) },
            0
        );
        assert_eq!(unsafe { yc_meeting_audio_dropped(std::ptr::null_mut()) }, 0);
        unsafe { yc_meeting_audio_stop(std::ptr::null_mut()) };
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::TapSource;

    pub struct SystemAudioTap {
        _private: (),
    }

    impl SystemAudioTap {
        pub fn start() -> Result<Self, String> {
            Err(
                "Native system audio capture requires macOS 14.2 or newer; use the live Meeting page for tab audio capture."
                    .into(),
            )
        }
    }

    impl TapSource for SystemAudioTap {
        fn sample_rate(&self) -> u32 {
            0
        }

        fn drain(&mut self, _out: &mut [f32]) -> usize {
            0
        }

        fn dropped(&self) -> u64 {
            0
        }
    }
}

pub use platform::SystemAudioTap;

pub(crate) struct NativeCapture {
    stop: watch::Sender<bool>,
    task: Option<TaskHandle<()>>,
}

impl NativeCapture {
    pub(crate) fn spawn(
        runtime: Arc<MeetingRuntime>,
        meeting_id: String,
        capture_id: String,
        mut tap: Box<dyn TapSource>,
    ) -> Self {
        let (stop, mut stopped) = watch::channel(false);
        let task = crate::exec::spawn(async move {
            let sample_rate = tap.sample_rate();
            let mut sequence = 0u64;
            let mut start_ms = 0.0f64;
            let mut scratch = vec![0.0f32; sample_rate.clamp(8000, 192_000) as usize];
            let mut pending: Option<Vec<f32>> = None;
            let mut dropped_total = 0u64;
            loop {
                if *stopped.borrow() {
                    break;
                }
                let dropped = tap.dropped();
                if dropped > dropped_total {
                    dropped_total = dropped;
                    tracing::warn!(dropped, "CoreAudio process tap ring buffer dropped samples");
                }
                let mut exit = false;
                loop {
                    let samples = match pending.take() {
                        Some(samples) => samples,
                        None => {
                            let count = tap.drain(&mut scratch);
                            if count == 0 {
                                break;
                            }
                            scratch[..count]
                                .iter()
                                .map(|sample| {
                                    if sample.is_finite() {
                                        sample.clamp(-1.0, 1.0)
                                    } else {
                                        0.0
                                    }
                                })
                                .collect()
                        }
                    };
                    let duration_ms = (samples.len() as f64 * 1000.0) / f64::from(sample_rate);
                    let input = AudioInput {
                        capture_id: capture_id.clone(),
                        source: AudioSource::Remote,
                        sequence,
                        start_ms,
                        sample_rate,
                        samples: samples.clone(),
                    };
                    match runtime.accept_native_audio(&meeting_id, input).await {
                        Ok(NativeAudioOutcome::Accepted) => {
                            sequence += 1;
                            start_ms += duration_ms;
                        }
                        Ok(NativeAudioOutcome::Backpressure) => {
                            pending = Some(samples);
                            break;
                        }
                        Ok(NativeAudioOutcome::Stopped) | Err(_) => {
                            exit = true;
                            break;
                        }
                    }
                }
                if exit {
                    break;
                }
                let stop_wait = stopped.wait_for(|flag| *flag).fuse();
                let tick = crate::exec::sleep(POLL_INTERVAL).fuse();
                futures_util::pin_mut!(stop_wait, tick);
                let should_stop = futures_util::select_biased! {
                    _ = stop_wait => true,
                    _ = tick => false,
                };
                if should_stop {
                    break;
                }
            }
            drop(tap);
        });
        Self {
            stop,
            task: Some(task),
        }
    }

    pub(crate) async fn stop(mut self) {
        let _ = self.stop.send(true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for NativeCapture {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_capture_platform_contract() {
        assert_eq!(native_capture_supported(), cfg!(target_os = "macos"));
        #[cfg(target_os = "macos")]
        platform::verify_null_ffi_safety();
        #[cfg(not(target_os = "macos"))]
        assert!(SystemAudioTap::start().is_err());
    }
}
