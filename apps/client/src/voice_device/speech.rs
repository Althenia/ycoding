use super::{
    FRAME_SAMPLES,
    live::{
        self, Hypothesis, LiveCommand, LiveControl, LiveVoiceEvent, LiveVoiceSettings, Recognizer,
        Rendered, SpeechInput, SpeechOutput, Synth,
    },
    macos,
};
use async_channel::Receiver;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::NonNull,
    sync::{Arc, OnceLock},
};

const TEXT_BYTES: usize = 2048;
const APPLE_SPEECH_MACOS: i32 = 26;
const RTLD_NOW: c_int = 0x2;
const RTLD_LOCAL: c_int = 0x4;
const RTLD_FIRST: c_int = 0x100;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn yc_speech_os_at_least(major: i32) -> bool;
    fn yc_apple_speech_status(
        locale: *const c_char,
        install: bool,
        error: *mut c_char,
        length: usize,
    ) -> i32;
    fn yc_apple_speech_open(
        locale: *const c_char,
        error: *mut c_char,
        length: usize,
    ) -> *mut c_void;
    fn yc_apple_speech_accept(handle: *mut c_void, samples: *const i16, count: u32) -> bool;
    fn yc_apple_speech_poll(handle: *mut c_void, text: *mut c_char, length: usize) -> i32;
    #[cfg(test)]
    fn yc_apple_speech_finish(handle: *mut c_void);
    fn yc_apple_speech_close(handle: *mut c_void);
    fn yc_sherpa_open(
        library: *const c_char,
        encoder: *const c_char,
        decoder: *const c_char,
        joiner: *const c_char,
        tokens: *const c_char,
        error: *mut c_char,
        length: usize,
    ) -> *mut c_void;
    fn yc_sherpa_accept(handle: *mut c_void, samples: *const i16, count: u32) -> bool;
    fn yc_sherpa_poll(handle: *mut c_void, text: *mut c_char, length: usize) -> i32;
    fn yc_sherpa_close(handle: *mut c_void);
    fn yc_tts_open(
        voice: *const c_char,
        language: *const c_char,
        error: *mut c_char,
        length: usize,
    ) -> *mut c_void;
    fn yc_tts_rate(handle: *mut c_void, rate: f32);
    fn yc_tts_speak(handle: *mut c_void, text: *const c_char) -> bool;
    fn yc_tts_read(handle: *mut c_void, samples: *mut i16) -> i32;
    fn yc_tts_cancel(handle: *mut c_void);
    fn yc_tts_close(handle: *mut c_void);
}

fn c_string(value: impl AsRef<[u8]>) -> Result<CString, String> {
    CString::new(value.as_ref())
        .map_err(|_| "A live-control speech setting contains a NUL byte.".to_owned())
}

fn path_string(path: &Path) -> Result<CString, String> {
    c_string(path.as_os_str().as_bytes())
}

fn message(buffer: &[u8]) -> String {
    CStr::from_bytes_until_nul(buffer)
        .map(|text| text.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn hypothesis(status: i32, buffer: &[u8], route: &str) -> Result<Option<Hypothesis>, String> {
    match status {
        0 => Ok(None),
        1 | 2 => Ok(Some(Hypothesis {
            text: message(buffer),
            stable: status == 2,
        })),
        _ => Err(format!("{route}: {}", message(buffer))),
    }
}

pub(super) struct Sherpa(NonNull<c_void>);

impl Sherpa {
    pub(super) fn open(library: &Path, model: &Path) -> Result<Self, String> {
        let files = live::sherpa_model(model)?;
        let paths = [
            path_string(library)?,
            path_string(&files.encoder)?,
            path_string(&files.decoder)?,
            path_string(&files.joiner)?,
            path_string(&files.tokens)?,
        ];
        let mut error = [0_u8; TEXT_BYTES];
        let handle = unsafe {
            yc_sherpa_open(
                paths[0].as_ptr(),
                paths[1].as_ptr(),
                paths[2].as_ptr(),
                paths[3].as_ptr(),
                paths[4].as_ptr(),
                error.as_mut_ptr().cast(),
                error.len(),
            )
        };
        NonNull::new(handle)
            .map(Self)
            .ok_or_else(|| message(&error))
    }
}

impl Recognizer for Sherpa {
    fn accept(&mut self, pcm: &[i16; FRAME_SAMPLES]) -> Result<(), String> {
        unsafe { yc_sherpa_accept(self.0.as_ptr(), pcm.as_ptr(), FRAME_SAMPLES as u32) }
            .then_some(())
            .ok_or_else(|| "sherpa-onnx rejected an audio frame.".into())
    }

    fn poll(&mut self) -> Result<Option<Hypothesis>, String> {
        let mut text = [0_u8; TEXT_BYTES];
        let status =
            unsafe { yc_sherpa_poll(self.0.as_ptr(), text.as_mut_ptr().cast(), text.len()) };
        hypothesis(status, &text, "sherpa-onnx")
    }
}

impl Drop for Sherpa {
    fn drop(&mut self) {
        unsafe { yc_sherpa_close(self.0.as_ptr()) };
    }
}

type Status = unsafe extern "C" fn(*const c_char, bool, *mut c_char, usize) -> i32;
type Open = unsafe extern "C" fn(*const c_char, *mut c_char, usize) -> *mut c_void;
type Accept = unsafe extern "C" fn(*mut c_void, *const i16, u32) -> bool;
type Poll = unsafe extern "C" fn(*mut c_void, *mut c_char, usize) -> i32;
type Close = unsafe extern "C" fn(*mut c_void);

struct AppleApi {
    status: Status,
    open: Open,
    accept: Accept,
    poll: Poll,
    #[cfg(test)]
    finish: Close,
    close: Close,
}

fn apple() -> Result<&'static AppleApi, String> {
    static API: OnceLock<Result<AppleApi, String>> = OnceLock::new();
    API.get_or_init(|| {
        if !unsafe { yc_speech_os_at_least(APPLE_SPEECH_MACOS) } {
            return Err("On-device SpeechAnalyzer transcription requires macOS 26 or later. Choose the sherpa-onnx speech route.".into());
        }
        let exe = std::env::current_exe()
            .and_then(|path| path.canonicalize())
            .map_err(|_| "Could not locate the YCoding executable. Reinstall YCoding.")?;
        let desktop = exe.ends_with("Contents/MacOS/ycoding-desktop")
            && exe.ancestors().nth(3).and_then(Path::extension).is_some_and(|ext| ext == "app");
        if !desktop {
            return Ok(AppleApi {
                status: yc_apple_speech_status,
                open: yc_apple_speech_open,
                accept: yc_apple_speech_accept,
                poll: yc_apple_speech_poll,
                #[cfg(test)]
                finish: yc_apple_speech_finish,
                close: yc_apple_speech_close,
            });
        }
        let missing = || "The on-device speech component (libycoding_speech.dylib) is missing or invalid. Reinstall YCoding Desktop or choose the sherpa-onnx speech route.".to_owned();
        let dir = exe.parent().ok_or_else(missing)?;
        let library = dir.join("../Frameworks/libycoding_speech.dylib");
        if !dir.join("../Frameworks").symlink_metadata().is_ok_and(|info| info.is_dir())
            || !library.symlink_metadata().is_ok_and(|info| info.is_file() && info.len() > 0)
        {
            return Err(missing());
        }
        let path = path_string(&library)?;
        let handle = unsafe { dlopen(path.as_ptr(), RTLD_NOW | RTLD_LOCAL | RTLD_FIRST) };
        if handle.is_null() {
            return Err(missing());
        }
        let symbol = |name: &CStr| {
            let found = unsafe { dlsym(handle, name.as_ptr()) };
            (!found.is_null()).then_some(found).ok_or_else(missing)
        };
        unsafe {
            Ok(AppleApi {
                status: std::mem::transmute::<*mut c_void, Status>(symbol(c"yc_apple_speech_status")?),
                open: std::mem::transmute::<*mut c_void, Open>(symbol(c"yc_apple_speech_open")?),
                accept: std::mem::transmute::<*mut c_void, Accept>(symbol(c"yc_apple_speech_accept")?),
                poll: std::mem::transmute::<*mut c_void, Poll>(symbol(c"yc_apple_speech_poll")?),
                #[cfg(test)]
                finish: std::mem::transmute::<*mut c_void, Close>(symbol(c"yc_apple_speech_finish")?),
                close: std::mem::transmute::<*mut c_void, Close>(symbol(c"yc_apple_speech_close")?),
            })
        }
    })
    .as_ref()
    .map_err(Clone::clone)
}

fn apple_status(language: &str, install: bool) -> Result<(), String> {
    let api = apple()?;
    let locale = c_string(language)?;
    let mut error = [0_u8; TEXT_BYTES];
    let ready = unsafe {
        (api.status)(
            locale.as_ptr(),
            install,
            error.as_mut_ptr().cast(),
            error.len(),
        )
    };
    (ready == 1).then_some(()).ok_or_else(|| message(&error))
}

pub(super) struct Apple {
    api: &'static AppleApi,
    handle: NonNull<c_void>,
}

impl Apple {
    pub(super) fn open(language: &str) -> Result<Self, String> {
        let api = apple()?;
        let locale = c_string(language)?;
        let mut error = [0_u8; TEXT_BYTES];
        let handle = unsafe { (api.open)(locale.as_ptr(), error.as_mut_ptr().cast(), error.len()) };
        NonNull::new(handle)
            .map(|handle| Self { api, handle })
            .ok_or_else(|| message(&error))
    }

    #[cfg(test)]
    pub(super) fn finish(&mut self) {
        unsafe { (self.api.finish)(self.handle.as_ptr()) };
    }
}

impl Recognizer for Apple {
    fn accept(&mut self, pcm: &[i16; FRAME_SAMPLES]) -> Result<(), String> {
        unsafe { (self.api.accept)(self.handle.as_ptr(), pcm.as_ptr(), FRAME_SAMPLES as u32) }
            .then_some(())
            .ok_or_else(|| "On-device transcription rejected an audio frame.".into())
    }

    fn poll(&mut self) -> Result<Option<Hypothesis>, String> {
        let mut text = [0_u8; TEXT_BYTES];
        let status =
            unsafe { (self.api.poll)(self.handle.as_ptr(), text.as_mut_ptr().cast(), text.len()) };
        hypothesis(status, &text, "On-device transcription")
    }
}

impl Drop for Apple {
    fn drop(&mut self) {
        unsafe { (self.api.close)(self.handle.as_ptr()) };
    }
}

pub(super) enum Engine {
    Apple(Apple),
    Sherpa(Sherpa),
}

impl Engine {
    pub(super) fn open(input: &SpeechInput, language: &str) -> Result<Self, String> {
        match input {
            SpeechInput::System => Apple::open(language).map(Self::Apple),
            SpeechInput::Local { model } => {
                live::sherpa_model(model)?;
                Sherpa::open(&sherpa_library(model)?, model).map(Self::Sherpa)
            }
        }
    }
}

impl Recognizer for Engine {
    fn accept(&mut self, pcm: &[i16; FRAME_SAMPLES]) -> Result<(), String> {
        match self {
            Self::Apple(engine) => engine.accept(pcm),
            Self::Sherpa(engine) => engine.accept(pcm),
        }
    }

    fn poll(&mut self) -> Result<Option<Hypothesis>, String> {
        match self {
            Self::Apple(engine) => engine.poll(),
            Self::Sherpa(engine) => engine.poll(),
        }
    }
}

pub(super) struct SystemVoice(NonNull<c_void>);

impl SystemVoice {
    pub(super) fn open(output: &SpeechOutput, language: &str) -> Result<Option<Self>, String> {
        let SpeechOutput::System { voice } = output else {
            return Ok(None);
        };
        let voice = voice.as_deref().map(c_string).transpose()?;
        let language = c_string(language)?;
        let mut error = [0_u8; TEXT_BYTES];
        let handle = unsafe {
            yc_tts_open(
                voice
                    .as_ref()
                    .map_or(std::ptr::null(), |voice| voice.as_ptr()),
                language.as_ptr(),
                error.as_mut_ptr().cast(),
                error.len(),
            )
        };
        NonNull::new(handle)
            .map(|handle| Some(Self(handle)))
            .ok_or_else(|| message(&error))
    }
}

impl Synth for SystemVoice {
    fn speak(&mut self, text: &str) -> Result<(), String> {
        let text = c_string(text)?;
        unsafe { yc_tts_speak(self.0.as_ptr(), text.as_ptr()) }
            .then_some(())
            .ok_or_else(|| "The system voice could not speak.".into())
    }

    fn read(&mut self, frame: &mut [i16; FRAME_SAMPLES]) -> Rendered {
        match unsafe { yc_tts_read(self.0.as_ptr(), frame.as_mut_ptr()) } {
            1 => Rendered::Frame,
            0 => Rendered::Waiting,
            -1 => Rendered::Done,
            _ => Rendered::Stalled,
        }
    }

    fn cancel(&mut self) {
        unsafe { yc_tts_cancel(self.0.as_ptr()) };
    }
}

impl Drop for SystemVoice {
    fn drop(&mut self) {
        unsafe { yc_tts_close(self.0.as_ptr()) };
    }
}

const SHERPA_LIBRARY: &str = "libsherpa-onnx-c-api.dylib";

fn sherpa_library(model: &Path) -> Result<PathBuf, String> {
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("../Frameworks").join(SHERPA_LIBRARY)));
    [Some(model.join(SHERPA_LIBRARY)), Some(model.join("lib").join(SHERPA_LIBRARY)), bundled]
        .into_iter()
        .flatten()
        .find(|path| path.is_file())
        .ok_or_else(|| format!("No sherpa-onnx 2.0.x {SHERPA_LIBRARY} was found in {} or its lib folder, or in the app. Place the library beside the live_control.speech.local_model model.", model.display()))
}

pub(super) fn readiness(settings: &LiveVoiceSettings) -> Result<(), String> {
    match &settings.input {
        SpeechInput::System => apple_status(&settings.language, false)?,
        SpeechInput::Local { model } => {
            live::sherpa_model(model)?;
            sherpa_library(model)?;
        }
    }
    SystemVoice::open(&settings.output, &settings.language).map(drop)
}

pub(super) fn install(language: &str) -> Result<(), String> {
    apple_status(language, true)
}

enum Output {
    System(SystemVoice),
    Cloud(Box<super::neural::Neural<super::neural::Cloud>>),
}

impl Synth for Output {
    fn speak(&mut self, text: &str) -> Result<(), String> {
        match self {
            Self::System(voice) => voice.speak(text),
            Self::Cloud(voice) => voice.speak(text),
        }
    }

    fn speak_live(&mut self, text: &str, generation: &str, intent: u64) -> Result<(), String> {
        match self {
            Self::System(voice) => voice.speak_live(text, generation, intent),
            Self::Cloud(voice) => voice.speak_live(text, generation, intent),
        }
    }

    fn read(&mut self, frame: &mut [i16; FRAME_SAMPLES]) -> Rendered {
        match self {
            Self::System(voice) => voice.read(frame),
            Self::Cloud(voice) => voice.read(frame),
        }
    }

    fn cancel(&mut self) {
        match self {
            Self::System(voice) => voice.cancel(),
            Self::Cloud(voice) => voice.cancel(),
        }
    }
}

pub(super) async fn conversation(
    settings: LiveVoiceSettings,
    capture: super::LiveCapture,
    cloud: Option<super::LiveCloud>,
    control: Arc<dyn LiveControl>,
    commands: Receiver<LiveCommand>,
    ended: Receiver<()>,
    events: &async_channel::Sender<LiveVoiceEvent>,
) -> Result<(), String> {
    let rate = capture.rate;
    #[cfg(test)]
    if let Some(mic) = &capture.synthetic {
        assert!(cloud.is_none());
        mic.recognize(&settings, rate);
        return macos::Audio::open_live(&capture, &ended).await.map(drop);
    }
    let mut recognizer = Engine::open(&settings.input, &settings.language)?;
    let mut voice = match cloud {
        Some(cloud) => Some(Output::Cloud(Box::new(super::neural::Neural::new(
            super::neural::Cloud {
                client: cloud.client,
                start: ycoding_schema::voice::VoiceStart {
                    session_id: cloud.session_id,
                    provider: cloud.provider,
                    client_epoch: String::new(),
                    options: cloud.options,
                },
            },
        )))),
        None => {
            let voice = SystemVoice::open(&settings.output, &settings.language)?;
            if let Some(synth) = &voice {
                unsafe { yc_tts_rate(synth.0.as_ptr(), f32::from(rate) / 100.) };
            }
            voice.map(Output::System)
        }
    };
    let Some(mut audio) = macos::Audio::open_live(&capture, &ended).await? else {
        return Ok(());
    };
    live::run(
        &mut audio,
        &mut recognizer,
        &mut voice,
        control.as_ref(),
        &settings.stop_phrases,
        commands,
        &ended,
        events,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_device::LiveVoice;
    use std::{env, fs, mem::MaybeUninit, process::Command};

    #[repr(C)]
    struct DlInfo {
        filename: *const c_char,
        base: *const c_void,
        symbol: *const c_char,
        address: *const c_void,
    }

    fn image(address: *const c_void) -> *const c_void {
        unsafe extern "C" {
            fn dladdr(address: *const c_void, info: *mut DlInfo) -> c_int;
        }
        let mut info = MaybeUninit::uninit();
        assert_ne!(unsafe { dladdr(address, info.as_mut_ptr()) }, 0);
        unsafe { info.assume_init().base }
    }

    fn readiness_failure() -> String {
        LiveVoice::readiness(&LiveVoiceSettings {
            input: SpeechInput::System,
            output: SpeechOutput::Silent,
            language: "en-US\0".into(),
            stop_phrases: Vec::new(),
        })
        .unwrap_err()
    }

    #[test]
    fn relocated_cli_resolves_system_speech_from_its_own_image() {
        if !unsafe { yc_speech_os_at_least(26) } {
            assert!(readiness_failure().contains("requires macOS 26 or later"));
            return;
        }
        assert_eq!(
            readiness_failure(),
            "A live-control speech setting contains a NUL byte."
        );
        let api = apple().unwrap();
        let executable = image(LiveVoice::readiness as *const c_void);
        for address in [
            api.status as *const c_void,
            api.open as *const c_void,
            api.accept as *const c_void,
            api.poll as *const c_void,
            api.finish as *const c_void,
            api.close as *const c_void,
        ] {
            assert_eq!(image(address), executable, "speech must ship in the CLI");
        }
    }

    #[test]
    fn desktop_without_framework_refuses_the_producer_library() {
        let exe = env::current_exe().unwrap();
        let relative = "YCoding Desktop.app/Contents/MacOS/ycoding-desktop";
        if exe.ends_with(relative) {
            let reason = readiness_failure();
            if unsafe { yc_speech_os_at_least(26) } {
                assert!(reason.contains("libycoding_speech.dylib"), "{reason}");
            } else {
                assert!(reason.contains("requires macOS 26 or later"), "{reason}");
            }
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let desktop = root.path().join(relative);
        fs::create_dir_all(desktop.parent().unwrap()).unwrap();
        fs::copy(exe, &desktop).unwrap();
        let result = Command::new(desktop)
            .args([
                "--exact",
                "voice_device::speech::tests::desktop_without_framework_refuses_the_producer_library",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
