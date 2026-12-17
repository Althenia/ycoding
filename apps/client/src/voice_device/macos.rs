use super::{Control, Device, FRAME_SAMPLES, Link, Provider, Publish, Transport, drive};
use crate::Client;
use async_channel::Receiver;
use futures_util::{FutureExt, select_biased};
use std::{
    ffi::c_void,
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use ycoding_schema::voice::VoiceStart;

static DEVICE_LEASE: AtomicBool = AtomicBool::new(false);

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
    fn yc_voice_request_permission();
    fn yc_voice_open() -> *mut c_void;
    fn yc_voice_open_live() -> *mut c_void;
    fn yc_voice_running(handle: *mut c_void) -> bool;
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
        Self::from(unsafe { yc_voice_open() })
    }

    pub(super) fn open_live() -> Result<Self, String> {
        Self::from(unsafe { yc_voice_open_live() })
    }

    fn from(handle: *mut c_void) -> Result<Self, String> {
        NonNull::new(handle).map(Self).ok_or_else(|| {
            "Could not open the macOS microphone and speaker for voice. Check the default audio devices, then start voice again.".into()
        })
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        unsafe { yc_voice_close(self.0.as_ptr()) };
    }
}

impl Device for Audio {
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

fn epoch() -> String {
    let mut value = 0_u128;
    unsafe { arc4random_buf((&raw mut value).cast(), size_of::<u128>()) };
    format!("{value:032x}")
}

pub(super) async fn permission(stopped: &Receiver<()>) -> Result<bool, String> {
    match unsafe { yc_voice_permission() } {
        1 => return Ok(!stopped.is_closed()),
        0 => {}
        _ => return Err(super::MICROPHONE_DENIED.into()),
    }
    if stopped.is_closed() {
        return Ok(false);
    }
    unsafe { yc_voice_request_permission() };
    loop {
        select_biased! {
            _ = stopped.recv().fuse() => return Ok(false),
            _ = compio::time::sleep(Duration::from_millis(75)).fuse() => {},
        }
        match unsafe { yc_voice_permission() } {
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
    controls: Receiver<Control>,
    stopped: Receiver<()>,
    publisher: &Publish,
) -> Result<(), String> {
    if !permission(&stopped).await? {
        return Ok(());
    }
    let start = VoiceStart {
        session_id,
        provider,
        client_epoch: epoch(),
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
