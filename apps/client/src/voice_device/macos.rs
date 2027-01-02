use super::{
    AuditionEvent, Control, Device, FRAME_SAMPLES, Link, LiveCapture, MicrophoneAccess, Provider,
    Publish, Transport, drive,
};
use crate::Client;
use async_channel::Receiver;
use futures_util::{FutureExt, select_biased};
use std::{
    ffi::{CStr, c_char, c_void},
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use ycoding_schema::voice::{VoiceEvent, VoiceOptions, VoiceStart};

static DEVICE_LEASE: AtomicBool = AtomicBool::new(false);
const MICROPHONE_REQUIRED: &str = "Microphone access is not granted. Check System Settings → Privacy & Security → Microphone, then start voice again.";

pub(super) struct Lease;

pub(super) fn reserve() -> Result<Lease, String> {
    DEVICE_LEASE.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
        .map(|_| Lease)
        .map_err(|_| "The previous voice device is still in use. Stop it before starting another conversation.".into())
}

impl Drop for Lease {
    fn drop(&mut self) {
        DEVICE_LEASE.store(false, Ordering::Release);
    }
}

unsafe extern "C" {
    fn arc4random_buf(buffer: *mut c_void, size: usize);
    fn yc_voice_permission() -> i32;
    fn yc_voice_output_name(buffer: *mut c_char, size: u32) -> bool;
    fn yc_voice_request_permission();
    fn yc_voice_open(issue: *mut i32) -> *mut c_void;
    fn yc_voice_open_live(issue: *mut i32) -> *mut c_void;
    fn yc_voice_open_output() -> *mut c_void;
    fn yc_voice_running(handle: *mut c_void) -> bool;
    fn yc_voice_route_changed(handle: *mut c_void) -> bool;
    fn yc_voice_retire(handle: *mut c_void);
    fn yc_voice_mute(handle: *mut c_void, muted: bool);
    fn yc_voice_read(handle: *mut c_void, samples: *mut i16) -> bool;
    fn yc_voice_played(handle: *mut c_void) -> u64;
    fn yc_voice_play(handle: *mut c_void, samples: *const i16, count: u32) -> bool;
    fn yc_voice_interrupt(handle: *mut c_void) -> u64;
    fn yc_voice_close(handle: *mut c_void);
}

pub(super) struct Audio(NonNull<c_void>);

impl Audio {
    fn open() -> Result<Self, String> {
        Self::from(yc_voice_open)
    }

    fn open_output() -> Result<Self, String> {
        NonNull::new(unsafe { yc_voice_open_output() })
            .map(Self)
            .ok_or_else(|| {
                "Could not open the macOS speaker for the voice preview. Check the output device, then play the preview again.".into()
            })
    }

    pub(super) async fn open_live(
        capture: &LiveCapture,
        stopped: &Receiver<()>,
    ) -> Result<Option<Self>, String> {
        #[cfg(test)]
        let mic = capture.synthetic.as_ref();
        let status = || {
            #[cfg(test)]
            if let Some(mic) = mic {
                return mic.status();
            }
            unsafe { yc_voice_permission() }
        };
        let request = || {
            #[cfg(test)]
            if let Some(mic) = mic {
                return mic.request();
            }
            request_microphone();
        };
        if !permission_with(stopped, capture.access, status, request).await? || stopped.is_closed()
        {
            return Ok(None);
        }
        #[cfg(test)]
        if let Some(mic) = mic {
            mic.open();
            return Ok(None);
        }
        Self::from(yc_voice_open_live).map(Some)
    }

    fn from(open: unsafe extern "C" fn(*mut i32) -> *mut c_void) -> Result<Self, String> {
        let mut issue = 0;
        if let Some(handle) = NonNull::new(unsafe { open(&mut issue) }) {
            return Ok(Self(handle));
        }
        let message = match issue {
            1 => {
                "No usable microphone input. Select a working input in macOS Sound settings, then start voice again."
            }
            2 => {
                "The selected speaker is unavailable. Reconnect it or select an available output in Voice & audio."
            }
            3 => {
                "Cannot convert the microphone format. Try the built-in mic or select 48 kHz in Audio MIDI Setup."
            }
            4 => {
                "Cannot start microphone capture. Check the input in macOS Sound settings and restart voice."
            }
            6 => MICROPHONE_REQUIRED,
            _ => {
                "macOS could not start duplex audio. Try the built-in microphone and speakers in Sound settings, then restart voice."
            }
        };
        Err(message.into())
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        unsafe { yc_voice_close(self.0.as_ptr()) };
    }
}

impl Device for Audio {
    fn route_changed(&self) -> bool {
        unsafe { yc_voice_route_changed(self.0.as_ptr()) }
    }

    fn recover_route(&mut self, muted: bool) -> Result<(), String> {
        unsafe { yc_voice_retire(self.0.as_ptr()) };
        if !microphone_granted() {
            return Err(MICROPHONE_REQUIRED.into());
        }
        let mut next = Self::open()?;
        next.mute(muted);
        *self = next;
        Ok(())
    }

    fn mute(&mut self, muted: bool) {
        unsafe { yc_voice_mute(self.0.as_ptr(), muted) };
    }

    fn read(&mut self) -> Option<[i16; FRAME_SAMPLES]> {
        let mut samples = [0; FRAME_SAMPLES];
        unsafe { yc_voice_read(self.0.as_ptr(), samples.as_mut_ptr()) }.then_some(samples)
    }

    fn play(&mut self, samples: &[i16]) -> bool {
        unsafe { yc_voice_play(self.0.as_ptr(), samples.as_ptr(), samples.len() as u32) }
    }

    fn played(&self) -> u64 {
        unsafe { yc_voice_played(self.0.as_ptr()) }
    }

    fn interrupt(&mut self) -> u64 {
        unsafe { yc_voice_interrupt(self.0.as_ptr()) }
    }

    fn running(&self) -> bool {
        unsafe { yc_voice_running(self.0.as_ptr()) }
    }
}

pub(super) fn epoch() -> String {
    let mut value = 0_u128;
    unsafe { arc4random_buf((&raw mut value).cast(), size_of::<u128>()) };
    format!("{value:032x}")
}

pub(super) fn microphone_granted() -> bool {
    unsafe { yc_voice_permission() == 1 }
}

pub(super) fn request_microphone() {
    unsafe { yc_voice_request_permission() }
}

async fn permission(stopped: &Receiver<()>) -> Result<bool, String> {
    permission_with(
        stopped,
        MicrophoneAccess::RequestIfNeeded,
        || unsafe { yc_voice_permission() },
        request_microphone,
    )
    .await
}

async fn permission_with(
    stopped: &Receiver<()>,
    access: MicrophoneAccess,
    status: impl Fn() -> i32,
    request: impl FnOnce(),
) -> Result<bool, String> {
    match status() {
        1 => return Ok(!stopped.is_closed()),
        _ if access == MicrophoneAccess::GrantedOnly => return Err(MICROPHONE_REQUIRED.into()),
        0 => {}
        _ => return Err(super::MICROPHONE_DENIED.into()),
    }
    if stopped.is_closed() {
        return Ok(false);
    }
    request();
    loop {
        select_biased! {
            _ = stopped.recv().fuse() => return Ok(false),
            _ = compio::time::sleep(Duration::from_millis(75)).fuse() => {},
        }
        match status() {
            1 => return Ok(true),
            0 => {}
            _ => return Err(super::MICROPHONE_DENIED.into()),
        }
    }
}

pub(super) async fn conversation(
    client: Client,
    session_id: String,
    provider: Provider,
    options: VoiceOptions,
    controls: Receiver<Control>,
    stopped: Receiver<()>,
    publisher: &Publish,
) -> Result<(), String> {
    let check = VoiceStart {
        session_id: session_id.clone(),
        provider,
        client_epoch: epoch(),
        options: options.clone(),
    };
    let checking = compio::time::timeout(Duration::from_secs(15), client.check_voice(check)).fuse();
    futures_util::pin_mut!(checking);
    select_biased! {
        _ = stopped.recv().fuse() => return Ok(()),
        result = checking => match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error.to_string()),
            Err(_) => return Err("The voice service did not confirm the route. Start voice again to retry.".into()),
        },
    }
    if !permission(&stopped).await? || stopped.is_closed() {
        return Ok(());
    }
    let start = VoiceStart {
        session_id,
        provider,
        client_epoch: epoch(),
        options,
    };
    let opening = compio::time::timeout(Duration::from_secs(15), client.start_voice(start)).fuse();
    futures_util::pin_mut!(opening);
    let mut link = select_biased! {
        _ = stopped.recv().fuse() => return Ok(()),
        result = opening => match result {
            Ok(Ok(stream)) => Transport(stream),
            Ok(Err(error)) => return Err(error.to_string()),
            Err(_) => return Err("The voice service did not confirm the start. Start voice again to retry.".into()),
        },
    };
    let result = if stopped.is_closed() {
        Ok(())
    } else {
        match Audio::open() {
            Ok(mut audio) => drive(&mut audio, &mut link, controls, &stopped, publisher).await,
            Err(error) => Err(error),
        }
    };
    let _ = link.send(ycoding_schema::voice::VoiceCommand::Stop);
    result
}

pub(super) async fn audition(
    client: Client,
    mut start: VoiceStart,
    stopped: Receiver<()>,
    events: &async_channel::Sender<AuditionEvent>,
) -> Result<(), String> {
    start.client_epoch = epoch();
    let opening = compio::time::timeout(Duration::from_secs(15), client.start_voice(start)).fuse();
    futures_util::pin_mut!(opening);
    let stream = select_biased! {
        _ = stopped.recv().fuse() => return Ok(()),
        result = opening => match result {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => return Err(error.to_string()),
            Err(_) => return Err("The voice service did not confirm the preview. Play it again to retry.".into()),
        },
    };
    let mut audio = Audio::open_output()?;
    let result = compio::time::timeout(
        Duration::from_secs(45),
        play(&mut audio, &stream, &stopped, events),
    )
    .await
    .unwrap_or_else(|_| Err("The voice preview stalled. Check the device and try again.".into()));
    if result.is_err() || stopped.is_closed() {
        audio.interrupt();
    }
    let _ = stream.stop();
    result
}

async fn play(
    audio: &mut Audio,
    stream: &crate::voice::VoiceStream,
    stopped: &Receiver<()>,
    events: &async_channel::Sender<AuditionEvent>,
) -> Result<(), String> {
    let mut pending = std::collections::VecDeque::<Vec<i16>>::new();
    let mut received = 0_u64;
    let mut level = 0_f32;
    let mut ended = false;
    loop {
        while let Some(frame) = pending.front() {
            if !audio.play(frame) {
                break;
            }
            pending.pop_front();
        }
        if !audio.running() {
            return Err(super::DEVICE_LOST.into());
        }
        let played = audio.played();
        let _ = events.try_send(AuditionEvent::Playing {
            played_samples: played,
            received_samples: received,
            level,
        });
        if ended {
            if received == 0 {
                return Err("No audio arrived. Choose another voice or try again.".into());
            }
            if pending.is_empty() && played >= received {
                return Ok(());
            }
            select_biased! {
                _ = stopped.recv().fuse() => return Ok(()),
                _ = compio::time::sleep(Duration::from_millis(20)).fuse() => continue,
            }
        }
        let event = select_biased! {
            _ = stopped.recv().fuse() => return Ok(()),
            event = stream.recv().fuse() => Some(event),
            _ = compio::time::sleep(Duration::from_millis(20)).fuse() => None,
        };
        match event {
            None | Some(Some(VoiceEvent::Status(_))) => {}
            Some(None | Some(VoiceEvent::End)) => ended = true,
            Some(Some(VoiceEvent::Error(error))) => return Err(super::voice_error(error).into()),
            Some(Some(VoiceEvent::Audio { pcm, .. })) => {
                if pending.len() >= super::PLAYBACK_FRAMES {
                    return Err(super::PLAYBACK_FULL.into());
                }
                let samples = pcm
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(i16::from_le_bytes)
                    .collect::<Vec<_>>();
                received += samples.len() as u64;
                if received > 30 * 24_000 {
                    return Err("The sample exceeded 30 seconds. Choose another voice.".into());
                }
                level = super::envelope_level(&samples);
                pending.push_back(samples);
            }
        }
    }
}

pub(super) fn output_device_name() -> Option<String> {
    let mut buffer = [0 as c_char; 256];
    if !unsafe { yc_voice_output_name(buffer.as_mut_ptr(), buffer.len() as u32) } {
        return None;
    }
    let name = unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy();
    (!name.trim().is_empty()).then(|| name.into_owned())
}
