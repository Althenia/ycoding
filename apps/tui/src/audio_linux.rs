use std::io::{self, Cursor};
#[cfg(any(target_os = "linux", test))]
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    sync::mpsc::{self, Sender, TryRecvError},
};
use symphonia::core::{
    audio::SampleBuffer, codecs::DecoderOptions, formats::FormatOptions, io::MediaSourceStream,
    meta::MetadataOptions, probe::Hint,
};

#[cfg(any(target_os = "linux", test))]
enum Request {
    Play(&'static [u8], f64),
    Stop,
}

#[cfg(any(target_os = "linux", test))]
pub(crate) struct Player {
    sender: Sender<Request>,
}

#[cfg(any(target_os = "linux", test))]
impl Default for Player {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let Some(pulse) = Pulse::load() else {
                return;
            };
            let mut next = None;
            while let Some(request) = next.take().or_else(|| receiver.recv().ok()) {
                let Request::Play(bytes, volume) = request else {
                    continue;
                };
                let Ok(wav) = decode(bytes, volume) else {
                    continue;
                };
                let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap());
                let channels = u16::from_le_bytes(wav[22..24].try_into().unwrap()) as u8;
                let spec = SampleSpec {
                    format: 3,
                    rate,
                    channels,
                };
                let mut error = 0;
                let stream = unsafe {
                    (pulse.new)(
                        std::ptr::null(),
                        c"YCoding".as_ptr(),
                        1,
                        std::ptr::null(),
                        c"Attention".as_ptr(),
                        &spec,
                        std::ptr::null(),
                        std::ptr::null(),
                        &mut error,
                    )
                };
                if stream.is_null() {
                    continue;
                }
                for chunk in wav[44..].chunks((rate as usize * channels as usize * 2 / 20).max(2)) {
                    match receiver.try_recv() {
                        Ok(request) => {
                            next = Some(request);
                            unsafe {
                                (pulse.flush)(stream, &mut error);
                            };
                            break;
                        }
                        Err(TryRecvError::Disconnected) => {
                            unsafe {
                                (pulse.flush)(stream, &mut error);
                            };
                            break;
                        }
                        Err(TryRecvError::Empty) => {}
                    }
                    if unsafe {
                        (pulse.write)(stream, chunk.as_ptr().cast(), chunk.len(), &mut error)
                    } < 0
                    {
                        break;
                    }
                }
                if next.is_none() {
                    unsafe {
                        (pulse.drain)(stream, &mut error);
                    }
                }
                unsafe {
                    (pulse.free)(stream);
                }
            }
        });
        Self { sender }
    }
}
#[cfg(any(target_os = "linux", test))]
impl Player {
    pub(crate) fn play(&self, bytes: &'static [u8], volume: f64) -> bool {
        self.sender.send(Request::Play(bytes, volume)).is_ok()
    }
    pub(crate) fn stop(&self) {
        let _ = self.sender.send(Request::Stop);
    }
}

#[cfg(any(target_os = "linux", test))]
#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}
#[cfg(any(target_os = "linux", test))]
type PulseNew = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    c_int,
    *const c_char,
    *const c_char,
    *const SampleSpec,
    *const c_void,
    *const c_void,
    *mut c_int,
) -> *mut c_void;
#[cfg(any(target_os = "linux", test))]
type PulseWrite = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
#[cfg(any(target_os = "linux", test))]
type PulseControl = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;
#[cfg(any(target_os = "linux", test))]
type PulseFree = unsafe extern "C" fn(*mut c_void);
#[cfg(any(target_os = "linux", test))]
struct Pulse {
    handle: *mut c_void,
    new: unsafe extern "C" fn(
        *const c_char,
        *const c_char,
        c_int,
        *const c_char,
        *const c_char,
        *const SampleSpec,
        *const c_void,
        *const c_void,
        *mut c_int,
    ) -> *mut c_void,
    write: unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int,
    drain: unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int,
    flush: unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int,
    free: unsafe extern "C" fn(*mut c_void),
}
#[cfg(any(target_os = "linux", test))]
impl Pulse {
    fn load() -> Option<Self> {
        unsafe fn symbol(handle: *mut c_void, name: &CStr) -> Option<*mut c_void> {
            let value = unsafe { libc::dlsym(handle, name.as_ptr()) };
            (!value.is_null()).then_some(value)
        }
        unsafe {
            let handle = libc::dlopen(c"libpulse-simple.so.0".as_ptr(), libc::RTLD_NOW);
            if handle.is_null() {
                return None;
            }
            let values = (|| {
                Some((
                    symbol(handle, c"pa_simple_new")?,
                    symbol(handle, c"pa_simple_write")?,
                    symbol(handle, c"pa_simple_drain")?,
                    symbol(handle, c"pa_simple_flush")?,
                    symbol(handle, c"pa_simple_free")?,
                ))
            })();
            let Some((new, write, drain, flush, free)) = values else {
                libc::dlclose(handle);
                return None;
            };
            Some(Self {
                handle,
                new: std::mem::transmute::<*mut c_void, PulseNew>(new),
                write: std::mem::transmute::<*mut c_void, PulseWrite>(write),
                drain: std::mem::transmute::<*mut c_void, PulseControl>(drain),
                flush: std::mem::transmute::<*mut c_void, PulseControl>(flush),
                free: std::mem::transmute::<*mut c_void, PulseFree>(free),
            })
        }
    }
}
#[cfg(any(target_os = "linux", test))]
impl Drop for Pulse {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.handle);
        }
    }
}

fn decode(bytes: &'static [u8], volume: f64) -> io::Result<Vec<u8>> {
    let source = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");
    let mut format = symphonia::default::get_probe()
        .format(
            &hint,
            source,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(io::Error::other)?
        .format;
    let track = format
        .default_track()
        .ok_or_else(|| io::Error::other("No audio track"))?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(io::Error::other)?;
    let mut pcm = Vec::new();
    let mut rate = 0u32;
    let mut channels = 0u16;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(symphonia::core::errors::Error::IoError(error))
                if error.kind() == io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(error) => return Err(io::Error::other(error)),
        };
        if packet.track_id() != id {
            continue;
        }
        let decoded = decoder.decode(&packet).map_err(io::Error::other)?;
        rate = decoded.spec().rate;
        channels = decoded.spec().channels.count() as u16;
        let mut samples = SampleBuffer::<f32>::new(decoded.capacity() as u64, *decoded.spec());
        samples.copy_interleaved_ref(decoded);
        for sample in samples.samples() {
            let sample =
                ((*sample as f64 * volume).clamp(-1.0, 1.0) * i16::MAX as f64).round() as i16;
            pcm.extend_from_slice(&sample.to_le_bytes());
        }
    }
    if rate == 0 || channels == 0 {
        return Err(io::Error::other("Empty audio"));
    }
    let len = u32::try_from(pcm.len()).map_err(io::Error::other)?;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&pcm);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_mp3_decodes_to_scaled_wave_without_player() {
        let bytes = include_bytes!("../../../../packages/tui/src/assets/audio/bip-bop-01.mp3");
        let silent = decode(bytes, 0.0).unwrap();
        let audible = decode(bytes, 1.0).unwrap();
        assert_eq!(&audible[..4], b"RIFF");
        assert_eq!(&audible[8..12], b"WAVE");
        assert!(silent[44..].iter().all(|v| *v == 0));
        assert!(audible[44..].iter().any(|v| *v != 0));
        let player = Player::default();
        player.stop();
        let _play = Player::play;
    }
}
