use crate::Client;
use async_channel::Receiver;
#[cfg(any(target_os = "macos", test))]
use async_channel::Sender;
#[cfg(any(target_os = "macos", test))]
use std::time::Duration;

#[cfg(any(target_os = "macos", test))]
use std::collections::{HashMap, VecDeque};
#[cfg(any(target_os = "macos", test))]
use ycoding_schema::voice::{FRAME_BYTES, FRAME_SAMPLES, VoiceCommand, VoiceEvent, VoiceStatus};

pub use ycoding_schema::voice::VoiceProvider as Provider;
pub use ycoding_schema::voice::{VoiceOptions, VoicePersona};

mod output;
pub use output::{OutputDevice, output_devices, parse_outputs, prefer_output, preferred_output};
mod cue;
#[cfg(any(target_os = "macos", test))]
mod envelope;
#[cfg(test)]
mod envelope_tests;
mod live;
#[cfg(test)]
mod live_tests;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub fn microphone_granted() -> bool {
    macos::microphone_granted()
}
#[cfg(target_os = "macos")]
pub fn request_microphone() {
    macos::request_microphone();
}
#[cfg(any(target_os = "macos", test))]
mod neural;
#[cfg(target_os = "macos")]
mod speech;
#[cfg(test)]
mod tests;

pub use cue::{CUE_RATE, Cue, CueGate, CueKind, cue_samples, wav};
pub use live::{LiveControl, LiveVoiceEvent, LiveVoiceSettings, SpeechInput, SpeechOutput};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    Listening,
    Speaking,
    Muted,
    Failed(String),
    Ended,
}

pub struct Conversation {
    #[cfg(target_os = "macos")]
    controls: Sender<Control>,
    #[cfg(target_os = "macos")]
    cancel: Sender<()>,
    states: Receiver<State>,
}

#[cfg(any(target_os = "macos", test))]
enum Control {
    Mute(bool),
    Interrupt,
}

#[cfg(not(target_os = "macos"))]
const UNSUPPORTED: &str = "Microphone and speaker access for voice is supported on macOS.";

impl Conversation {
    pub fn start(
        client: &Client,
        session_id: &str,
        provider: Provider,
        options: VoiceOptions,
    ) -> Result<Self, String> {
        if options.preview {
            return Err("A voice preview cannot start a conversation.".into());
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (client, session_id, provider);
            Err(UNSUPPORTED.into())
        }
        #[cfg(target_os = "macos")]
        {
            if session_id.is_empty() {
                return Err("Open a Session before starting voice.".into());
            }
            let lease = macos::reserve()?;
            let (controls, input) = async_channel::bounded(8);
            let (cancel, stopped) = async_channel::bounded(1);
            let (states, updates) = async_channel::bounded(8);
            let publisher = Publish {
                states,
                drain: updates.clone(),
            };
            let client = client.clone();
            let session = session_id.to_owned();
            std::thread::Builder::new()
                .name("ycoding-voice-device".into())
                .spawn(move || {
                    publisher.state(State::Connecting);
                    let result = compio::runtime::Runtime::new()
                        .map_err(|_| "Could not start the voice device worker.".to_owned())
                        .and_then(|runtime| {
                            runtime.block_on(macos::conversation(
                                client, session, provider, options, input, stopped, &publisher,
                            ))
                        });
                    drop(lease);
                    publisher.state(match result {
                        Ok(()) => State::Ended,
                        Err(reason) => State::Failed(reason),
                    });
                })
                .map_err(|_| "Could not start the voice device worker.".to_owned())?;
            Ok(Self {
                controls,
                cancel,
                states: updates,
            })
        }
    }

    pub async fn recv(&self) -> Option<State> {
        self.states.recv().await.ok()
    }

    pub fn events(&self) -> Receiver<State> {
        self.states.clone()
    }

    pub fn mute(&self, muted: bool) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        return self.send(Control::Mute(muted));
        #[cfg(not(target_os = "macos"))]
        {
            let _ = muted;
            Err(UNSUPPORTED.into())
        }
    }

    pub fn interrupt(&self) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        return self.send(Control::Interrupt);
        #[cfg(not(target_os = "macos"))]
        Err(UNSUPPORTED.into())
    }

    pub fn stop(&self) {
        #[cfg(target_os = "macos")]
        self.cancel.close();
    }

    #[cfg(target_os = "macos")]
    fn send(&self, command: Control) -> Result<(), String> {
        if self.cancel.is_closed() {
            return Err("This voice conversation has stopped.".into());
        }
        self.controls
            .try_send(command)
            .map_err(|error| match error {
                async_channel::TrySendError::Closed(_) => {
                    "This voice conversation has stopped.".into()
                }
                async_channel::TrySendError::Full(_) => {
                    "Voice controls are busy; try again.".into()
                }
            })
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        self.stop();
    }
}

pub const DEFAULT_STOP_PHRASES: [&str; 2] = ["stop control", "stop everything"];

pub struct LiveCloud {
    pub client: Client,
    pub session_id: String,
    pub provider: Provider,
    pub options: VoiceOptions,
}

pub fn output_device_name() -> Option<String> {
    #[cfg(target_os = "macos")]
    return macos::output_device_name();
    #[cfg(not(target_os = "macos"))]
    None
}

pub struct LiveVoice {
    #[cfg(target_os = "macos")]
    commands: Sender<live::LiveCommand>,
    #[cfg(target_os = "macos")]
    end: Sender<()>,
    events: Receiver<LiveVoiceEvent>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MicrophoneAccess {
    RequestIfNeeded,
    GrantedOnly,
}

#[cfg(target_os = "macos")]
struct LiveCapture {
    rate: u16,
    access: MicrophoneAccess,
    #[cfg(test)]
    synthetic: Option<std::sync::Arc<live_tests::microphone::Input>>,
}

impl LiveVoice {
    pub fn readiness(settings: &LiveVoiceSettings) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        return speech::readiness(settings);
        #[cfg(not(target_os = "macos"))]
        {
            let _ = settings;
            Err(UNSUPPORTED.into())
        }
    }

    pub fn install_speech_assets(language: &str) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        return speech::install(language);
        #[cfg(not(target_os = "macos"))]
        {
            let _ = language;
            Err(UNSUPPORTED.into())
        }
    }

    pub fn start(
        settings: LiveVoiceSettings,
        control: std::sync::Arc<dyn LiveControl>,
    ) -> Result<Self, String> {
        Self::start_at_rate(settings, 100, control)
    }

    pub fn start_at_rate(
        settings: LiveVoiceSettings,
        rate: u16,
        control: std::sync::Arc<dyn LiveControl>,
    ) -> Result<Self, String> {
        Self::start_speaking(
            settings,
            rate,
            None,
            control,
            MicrophoneAccess::RequestIfNeeded,
        )
    }

    pub fn start_granted_at_rate(
        settings: LiveVoiceSettings,
        rate: u16,
        control: std::sync::Arc<dyn LiveControl>,
    ) -> Result<Self, String> {
        Self::start_speaking(settings, rate, None, control, MicrophoneAccess::GrantedOnly)
    }

    pub fn start_with_cloud(
        settings: LiveVoiceSettings,
        cloud: LiveCloud,
        control: std::sync::Arc<dyn LiveControl>,
    ) -> Result<Self, String> {
        if settings.output == SpeechOutput::Silent {
            return Err("Spoken output is silent (live_control.speech.output), so the cloud voice is not used. Choose spoken output or turn off cloud summaries in Voice & audio.".into());
        }
        if cloud.session_id.is_empty() {
            return Err("Open a Session before starting voice.".into());
        }
        if cloud.options.preview
            || cloud.options.live_generation.is_some()
            || cloud.options.live_intent.is_some()
        {
            return Err("The cloud voice for Live control takes its task from the runtime, not from saved settings.".into());
        }
        cloud
            .options
            .check(cloud.provider)
            .map_err(|error| voice_error(error).to_owned())?;
        Self::start_speaking(
            settings,
            100,
            Some(cloud),
            control,
            MicrophoneAccess::RequestIfNeeded,
        )
    }

    fn start_speaking(
        settings: LiveVoiceSettings,
        rate: u16,
        cloud: Option<LiveCloud>,
        control: std::sync::Arc<dyn LiveControl>,
        access: MicrophoneAccess,
    ) -> Result<Self, String> {
        if !(75..=130).contains(&rate) || !rate.is_multiple_of(5) {
            return Err("Choose a speech speed from 0.75× to 1.30× in steps of 0.05×.".into());
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (settings, cloud, control, access);
            Err(UNSUPPORTED.into())
        }
        #[cfg(target_os = "macos")]
        {
            let capture = LiveCapture {
                rate,
                access,
                #[cfg(test)]
                synthetic: live_tests::microphone::NEXT.take(),
            };
            #[cfg(test)]
            let lease = capture
                .synthetic
                .is_none()
                .then(macos::reserve)
                .transpose()?;
            #[cfg(not(test))]
            let lease = macos::reserve()?;
            let (commands, input) = async_channel::bounded(8);
            let (end, ended) = async_channel::bounded(1);
            let (events, updates) = async_channel::bounded(128);
            std::thread::Builder::new()
                .name("ycoding-live-voice".into())
                .spawn(move || {
                    let result = compio::runtime::Runtime::new()
                        .map_err(|_| "Could not start the live voice worker.".to_owned())
                        .and_then(|runtime| {
                            runtime.block_on(speech::conversation(
                                settings, capture, cloud, control, input, ended, &events,
                            ))
                        });
                    drop(lease);
                    live::finish(result, &events);
                })
                .map_err(|_| "Could not start the live voice worker.".to_owned())?;
            Ok(Self {
                commands,
                end,
                events: updates,
            })
        }
    }

    pub fn events(&self) -> Receiver<LiveVoiceEvent> {
        self.events.clone()
    }

    pub fn say(&self, text: &str) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        return self.send(live::LiveCommand::Say(text.to_owned()));
        #[cfg(not(target_os = "macos"))]
        {
            let _ = text;
            Err(UNSUPPORTED.into())
        }
    }

    pub fn say_live(&self, text: &str, generation: &str, intent: u64) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        return self.send(live::LiveCommand::Speak {
            text: text.to_owned(),
            generation: generation.to_owned(),
            intent,
        });
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (text, generation, intent);
            Err(UNSUPPORTED.into())
        }
    }

    pub fn cut(&self) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        return self.send(live::LiveCommand::Cut);
        #[cfg(not(target_os = "macos"))]
        Err(UNSUPPORTED.into())
    }

    pub fn mute(&self, muted: bool) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        return self.send(live::LiveCommand::Mute(muted));
        #[cfg(not(target_os = "macos"))]
        {
            let _ = muted;
            Err(UNSUPPORTED.into())
        }
    }

    pub fn stop(&self) {
        #[cfg(target_os = "macos")]
        self.end.close();
    }

    #[cfg(target_os = "macos")]
    fn send(&self, command: live::LiveCommand) -> Result<(), String> {
        if self.end.is_closed() {
            return Err("Live voice has ended.".into());
        }
        self.commands
            .try_send(command)
            .map_err(|error| match error {
                async_channel::TrySendError::Closed(_) => "Live voice has ended.".into(),
                async_channel::TrySendError::Full(_) => "Live voice is busy; try again.".into(),
            })
    }
}

impl Drop for LiveVoice {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(any(target_os = "macos", test))]
struct Publish {
    states: Sender<State>,
    drain: Receiver<State>,
}

#[cfg(any(target_os = "macos", test))]
impl Publish {
    fn state(&self, state: State) {
        if let Err(async_channel::TrySendError::Full(state)) = self.states.try_send(state) {
            let _ = self.drain.try_recv();
            let _ = self.states.try_send(state);
        }
    }
}

#[cfg(any(target_os = "macos", test))]
const MICROPHONE_DENIED: &str = "Microphone access was denied by macOS. Grant access to the app or terminal, then start voice again.";
#[cfg(any(target_os = "macos", test))]
const DEVICE_LOST: &str = "The voice audio device stopped, changed, or could not keep up. Check the input and output devices, then start voice again.";
#[cfg(any(target_os = "macos", test))]
const PLAYBACK_FULL: &str =
    "Voice playback could not keep up with the response. Start voice again to retry.";
#[cfg(any(target_os = "macos", test))]
const DEVICE_BUFFERS: usize = 16;
#[cfg(any(target_os = "macos", test))]
const PLAYBACK_FRAMES: usize = 500;
#[cfg(any(target_os = "macos", test))]
const MAX_OUTPUT_IDS: usize = 4096;

#[cfg(any(target_os = "macos", test))]
trait Device {
    fn route_changed(&self) -> bool {
        false
    }
    fn recover_route(&mut self, _muted: bool) -> Result<(), String> {
        Err(DEVICE_LOST.into())
    }
    fn mute(&mut self, muted: bool);
    fn read(&mut self) -> Option<[i16; FRAME_SAMPLES]>;
    fn play(&mut self, samples: &[i16]) -> bool;
    fn played(&self) -> u64;
    fn interrupt(&mut self) -> u64;
    fn running(&self) -> bool;
}

#[cfg(any(target_os = "macos", test))]
trait Link {
    fn send(&self, command: VoiceCommand) -> Result<(), String>;
    async fn recv(&mut self) -> Result<Option<VoiceEvent>, String>;
}

#[cfg(any(target_os = "macos", test))]
struct Transport(crate::voice::VoiceStream);

#[cfg(any(target_os = "macos", test))]
impl Link for Transport {
    fn send(&self, command: VoiceCommand) -> Result<(), String> {
        let result = match command {
            VoiceCommand::Audio(pcm) => self.0.send_audio(&pcm),
            VoiceCommand::Mute(muted) => self.0.mute(muted),
            VoiceCommand::Interrupt {
                output_id,
                played_samples,
            } => self.0.interrupt(&output_id, played_samples),
            VoiceCommand::Stop => self.0.stop(),
        };
        result.map_err(|error| error.to_string())
    }

    async fn recv(&mut self) -> Result<Option<VoiceEvent>, String> {
        Ok(self.0.recv().await)
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
struct Live {
    muted: bool,
    speaking: bool,
    voice_frames: u8,
    queued: VecDeque<OutputFrame>,
    pending: VecDeque<PlayedSpan>,
    outputs: HashMap<String, OutputProgress>,
    tail: Option<PlayedSpan>,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
struct OutputProgress {
    submitted: u64,
    interrupted: bool,
}

#[cfg(any(target_os = "macos", test))]
struct OutputFrame {
    id: String,
    samples: Vec<i16>,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone)]
struct PlayedSpan {
    id: String,
    start: u64,
    end: u64,
    item_offset: u64,
}

#[cfg(any(target_os = "macos", test))]
impl Live {
    fn state(&self, device: &impl Device) -> State {
        if self.muted {
            State::Muted
        } else if self.playing(device) {
            State::Speaking
        } else {
            State::Listening
        }
    }

    fn playing(&self, device: &impl Device) -> bool {
        !self.queued.is_empty()
            || self
                .tail
                .as_ref()
                .is_some_and(|tail| device.played() < tail.end)
    }

    fn fill_device(&mut self, device: &mut impl Device) -> Result<(), String> {
        let played = device.played();
        while self.pending.front().is_some_and(|span| span.end <= played) {
            self.pending.pop_front();
        }
        while self.pending.len() < DEVICE_BUFFERS {
            let Some(OutputFrame { id, samples }) = self.queued.pop_front() else {
                break;
            };
            if !device.play(&samples) {
                return Err(DEVICE_LOST.into());
            }
            let start = self.tail.as_ref().map_or(0, |span| span.end);
            let progress = self.outputs.get_mut(&id).expect("registered voice output");
            let item_offset = progress.submitted;
            progress.submitted += samples.len() as u64;
            let span = PlayedSpan {
                id,
                start,
                end: start + samples.len() as u64,
                item_offset,
            };
            self.pending.push_back(span.clone());
            self.tail = Some(span);
        }
        Ok(())
    }

    fn mute(
        &mut self,
        device: &mut impl Device,
        link: &impl Link,
        muted: bool,
    ) -> Result<(), String> {
        if self.muted == muted {
            return Ok(());
        }
        device.mute(muted);
        self.muted = muted;
        self.voice_frames = 0;
        link.send(VoiceCommand::Mute(muted))
    }

    fn interrupt(&mut self, device: &mut impl Device, link: &impl Link) -> Result<(), String> {
        let current = device.played();
        let Some(audible) = self
            .pending
            .iter()
            .find(|span| span.end > current)
            .or_else(|| {
                self.tail
                    .as_ref()
                    .filter(|_| self.speaking || !self.queued.is_empty())
            })
            .cloned()
        else {
            return Ok(());
        };
        let played = device.interrupt();
        let confirmed = self
            .pending
            .iter()
            .rev()
            .find(|span| span.id == audible.id && span.start <= played)
            .unwrap_or(&audible);
        let played_samples =
            confirmed.item_offset + played.min(confirmed.end).saturating_sub(confirmed.start);
        for id in self
            .pending
            .drain(..)
            .map(|span| span.id)
            .chain(self.queued.drain(..).map(|frame| frame.id))
            .chain(std::iter::once(audible.id.clone()))
        {
            self.outputs
                .get_mut(&id)
                .expect("registered voice output")
                .interrupted = true;
        }
        self.tail = None;
        self.speaking = false;
        self.voice_frames = 0;
        link.send(VoiceCommand::Interrupt {
            output_id: audible.id,
            played_samples,
        })
    }

    fn tick(&mut self, device: &mut impl Device, link: &impl Link) -> Result<(), String> {
        if !device.running() {
            return Err(DEVICE_LOST.into());
        }
        self.fill_device(device)?;
        if !self.muted {
            for _ in 0..4 {
                let Some(frame) = device.read() else {
                    break;
                };
                let energy: u64 = frame
                    .iter()
                    .map(|&sample| {
                        let sample = i64::from(sample);
                        (sample * sample) as u64
                    })
                    .sum();
                if self.playing(device) && energy > 900 * 900 * FRAME_SAMPLES as u64 {
                    self.voice_frames += 1;
                    if self.voice_frames == 3 {
                        self.interrupt(device, link)?;
                    }
                } else {
                    self.voice_frames = 0;
                }
                link.send(VoiceCommand::Audio(
                    frame.into_iter().flat_map(i16::to_le_bytes).collect(),
                ))?;
            }
        }
        Ok(())
    }

    fn event(
        &mut self,
        device: &mut impl Device,
        link: &impl Link,
        event: VoiceEvent,
    ) -> Result<bool, String> {
        match event {
            VoiceEvent::Audio { output_id, pcm } => {
                if self
                    .outputs
                    .get(&output_id)
                    .is_some_and(|output| output.interrupted)
                {
                    return Ok(true);
                }
                if pcm.is_empty() || pcm.len() > FRAME_BYTES || !pcm.len().is_multiple_of(2) {
                    return Err("The voice service returned an invalid audio frame.".into());
                }
                if self.queued.len() + self.pending.len() >= PLAYBACK_FRAMES {
                    return Err(PLAYBACK_FULL.into());
                }
                if self.outputs.len() >= MAX_OUTPUT_IDS && !self.outputs.contains_key(&output_id) {
                    return Err("This voice conversation reached its playback history limit. Start voice again to continue.".into());
                }
                self.outputs.entry(output_id.clone()).or_default();
                self.queued.push_back(OutputFrame {
                    id: output_id,
                    samples: pcm
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&pair| i16::from_le_bytes(pair))
                        .collect(),
                });
                self.fill_device(device)?;
            }
            VoiceEvent::Status(VoiceStatus::Interrupted) => self.interrupt(device, link)?,
            VoiceEvent::Status(status) => self.speaking = status == VoiceStatus::Speaking,
            VoiceEvent::Error(error) => return Err(voice_error(error).into()),
            VoiceEvent::End => return Ok(false),
        }
        Ok(true)
    }
}

fn voice_error(error: ycoding_schema::voice::VoiceError) -> &'static str {
    use ycoding_schema::voice::VoiceError;
    match error {
        VoiceError::Unavailable => "Voice is not available on this runtime or provider.",
        VoiceError::Denied => "The voice service denied access to this Session or provider.",
        VoiceError::Invalid => "The voice service rejected this conversation.",
        VoiceError::Overloaded => "The voice service is busy. Start voice again to retry.",
        VoiceError::Provider => {
            "The selected realtime provider ended the voice conversation with an error."
        }
        VoiceError::Unsupported => {
            "The selected provider route cannot use these voice settings. Choose a listed voice, locale and speed for this provider."
        }
        VoiceError::ProfileRequired => {
            "Voice requires an API-key profile. Add one in Integrations, then set voice.openai.profile or voice.google.profile in ycoding.json."
        }
        VoiceError::Disabled => {
            "Voice is off. Set voice.enable to true and voice.<provider>.profile to an API-key profile in ycoding.json."
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum AuditionEvent {
    Connecting,
    Playing {
        played_samples: u64,
        received_samples: u64,
        level: f32,
    },
    Ended,
    Failed(String),
}

pub struct Audition {
    #[cfg(target_os = "macos")]
    cancel: Sender<()>,
    events: Receiver<AuditionEvent>,
}

#[cfg(target_os = "macos")]
static CURRENT_AUDITION: std::sync::Mutex<Option<Sender<()>>> = std::sync::Mutex::new(None);

pub const SESSIONLESS_PREVIEW_ID: &str = "__preview__";

impl Audition {
    pub fn start_sessionless(
        client: &Client,
        provider: Provider,
        options: VoiceOptions,
    ) -> Result<Self, String> {
        Self::start(client, SESSIONLESS_PREVIEW_ID, provider, options)
    }

    pub fn start(
        client: &Client,
        session_id: &str,
        provider: Provider,
        mut options: VoiceOptions,
    ) -> Result<Self, String> {
        options.preview = true;
        options
            .check(provider)
            .map_err(|error| voice_error(error).to_owned())?;
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (client, session_id);
            Err(UNSUPPORTED.into())
        }
        #[cfg(target_os = "macos")]
        {
            if session_id.is_empty() {
                return Err("Open a Session before playing a voice preview.".into());
            }
            let (cancel, stopped) = async_channel::bounded(1);
            if let Some(previous) = CURRENT_AUDITION
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .replace(cancel.clone())
            {
                previous.close();
            }
            let (events, updates) = async_channel::bounded(32);
            let client = client.clone();
            let start = ycoding_schema::voice::VoiceStart {
                session_id: session_id.to_owned(),
                provider,
                client_epoch: String::new(),
                options,
            };
            std::thread::Builder::new()
                .name("ycoding-voice-audition".into())
                .spawn(move || {
                    let _ = events.try_send(AuditionEvent::Connecting);
                    let lease = (0..50).find_map(|_| {
                        if stopped.is_closed() {
                            return None;
                        }
                        macos::reserve().ok().or_else(|| {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                            None
                        })
                    });
                    let result = match lease {
                        _ if stopped.is_closed() => Ok(()),
                        None => Err(
                            "Voice playback is in use. End voice before playing a preview."
                                .to_owned(),
                        ),
                        Some(lease) => {
                            let result = compio::runtime::Runtime::new()
                                .map_err(|_| "Could not start the voice preview worker.".to_owned())
                                .and_then(|runtime| {
                                    runtime
                                        .block_on(macos::audition(client, start, stopped, &events))
                                });
                            drop(lease);
                            result
                        }
                    };
                    let _ = events.force_send(match result {
                        Ok(()) => AuditionEvent::Ended,
                        Err(reason) => AuditionEvent::Failed(reason),
                    });
                })
                .map_err(|_| "Could not start the voice preview worker.".to_owned())?;
            Ok(Self {
                cancel,
                events: updates,
            })
        }
    }

    pub fn events(&self) -> Receiver<AuditionEvent> {
        self.events.clone()
    }

    pub fn stop(&self) {
        #[cfg(target_os = "macos")]
        self.cancel.close();
    }
}

impl Drop for Audition {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(any(target_os = "macos", test))]
fn envelope_level(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let energy = samples
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum::<f64>()
        / samples.len() as f64;
    (energy.sqrt() / f64::from(i16::MAX)).min(1.0) as f32
}

#[cfg(any(target_os = "macos", test))]
async fn drive(
    device: &mut impl Device,
    link: &mut impl Link,
    controls: Receiver<Control>,
    stopped: &Receiver<()>,
    publisher: &Publish,
) -> Result<(), String> {
    use futures_util::{FutureExt, select_biased};
    enum Wake {
        Control(Result<Control, async_channel::RecvError>),
        Event(Result<Option<VoiceEvent>, String>),
        Tick,
        Stop,
    }
    let mut session = Live::default();
    let mut state = State::Listening;
    publisher.state(state.clone());
    let cadence = Duration::from_millis(8);
    let mut tick = std::time::Instant::now();
    let mut recoveries = 0;
    loop {
        let wake = select_biased! {
            _ = stopped.recv().fuse() => Wake::Stop,
            command = controls.recv().fuse() => Wake::Control(command),
            _ = compio::time::sleep(tick.saturating_duration_since(std::time::Instant::now())).fuse() => Wake::Tick,
            event = link.recv().fuse() => Wake::Event(event),
        };
        if matches!(
            wake,
            Wake::Tick | Wake::Event(Ok(Some(VoiceEvent::Audio { .. })))
        ) && device.route_changed()
        {
            if recoveries >= 3 {
                return Err(DEVICE_LOST.into());
            }
            session.interrupt(device, link)?;
            session.pending.clear();
            session.tail = None;
            session.voice_frames = 0;
            if stopped.is_closed() {
                return Ok(());
            }
            device.recover_route(session.muted)?;
            recoveries += 1;
        }
        match wake {
            Wake::Control(Ok(Control::Mute(muted))) => session.mute(device, link, muted)?,
            Wake::Control(Ok(Control::Interrupt)) => session.interrupt(device, link)?,
            Wake::Tick => {
                session.tick(device, link)?;
                tick = std::time::Instant::now() + cadence;
            }
            Wake::Event(Ok(Some(event))) => {
                if !session.event(device, link, event)? {
                    return Ok(());
                }
            }
            Wake::Event(Ok(None)) => {
                return Err("The voice connection ended without a stop confirmation.".into());
            }
            Wake::Event(Err(error)) => return Err(error),
            Wake::Control(Err(_)) | Wake::Stop => return Ok(()),
        }
        let next = session.state(device);
        if next != state {
            publisher.state(next.clone());
            state = next;
        }
    }
}
