#[cfg(any(target_os = "macos", test))]
use super::{
    DEVICE_BUFFERS, DEVICE_LOST, Device,
    envelope::{Envelope, SpeechEnvelope},
};
#[cfg(any(target_os = "macos", test))]
use async_channel::{Receiver, Sender};
use std::path::PathBuf;
#[cfg(any(target_os = "macos", test))]
use std::{collections::VecDeque, path::Path, time::Duration};
#[cfg(any(target_os = "macos", test))]
use ycoding_schema::voice::FRAME_SAMPLES;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeechInput {
    System,
    Local { model: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeechOutput {
    System { voice: Option<String> },
    Silent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveVoiceSettings {
    pub input: SpeechInput,
    pub output: SpeechOutput,
    pub language: String,
    pub stop_phrases: Vec<String>,
}

pub trait LiveControl: Send + Sync {
    fn inhibit(&self);
    fn stop_control(&self);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveVoiceEvent {
    Level(u8),
    Listening,
    Speaking,
    Muted,
    Onset,
    AudioClear,
    Partial { utterance: u64, text: String },
    Instruction { utterance: u64, text: String },
    StopPhrase,
    SpeechFailed(String),
    Failed(String),
    Ended,
}

#[cfg(any(target_os = "macos", test))]
pub(super) struct Hypothesis {
    pub(super) text: String,
    pub(super) stable: bool,
}

#[cfg(any(target_os = "macos", test))]
pub(super) trait Recognizer {
    fn accept(&mut self, pcm: &[i16; FRAME_SAMPLES]) -> Result<(), String>;
    fn poll(&mut self) -> Result<Option<Hypothesis>, String>;
}

#[cfg(any(target_os = "macos", test))]
pub(super) enum Rendered {
    Frame,
    Waiting,
    Done,
    Stalled,
    Failed(String),
}

#[cfg(any(target_os = "macos", test))]
pub(super) trait Synth {
    fn speak(&mut self, text: &str) -> Result<(), String>;
    fn speak_live(&mut self, text: &str, _generation: &str, _intent: u64) -> Result<(), String> {
        self.speak(text)
    }
    fn interrupted(&mut self) -> bool {
        false
    }
    fn read(&mut self, frame: &mut [i16; FRAME_SAMPLES]) -> Rendered;
    fn cancel(&mut self);
}

#[cfg(any(target_os = "macos", test))]
pub(super) enum LiveCommand {
    Say(String),
    Speak {
        text: String,
        generation: String,
        intent: u64,
    },
    Cut,
    Mute(bool),
}

#[cfg(any(target_os = "macos", test))]
const VOICE_STALLED: &str = "The system voice produced no audio. Spoken output needs an app that runs the macOS main event loop; choose silent output here.";
#[cfg(any(target_os = "macos", test))]
const ECHO_FRAMES: u64 = 100;
#[cfg(any(target_os = "macos", test))]
const ECHO_RETURN_LOSS_DB: f32 = 20.0;
#[cfg(any(target_os = "macos", test))]
const REFERENCE_DECAY_DB: f32 = 1.0;
#[cfg(any(target_os = "macos", test))]
const ECHO_IGNORED_DBFS: f32 = -120.0;
#[cfg(any(target_os = "macos", test))]
const ECHO_TEXTS: usize = 8;

#[cfg(any(target_os = "macos", test))]
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[cfg(any(target_os = "macos", test))]
fn contains(haystack: &[String], needle: &[String]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

#[cfg(any(target_os = "macos", test))]
pub(super) struct Listener {
    stop_phrases: Vec<Vec<String>>,
    muted: bool,
    clock: u64,
    envelope: SpeechEnvelope,
    reference_dbfs: f32,
    queued: VecDeque<(u64, f32)>,
    user_heard: bool,
    echo_utterance: bool,
    utterance: u64,
    partial: String,
    stopped: bool,
    voice_pending: bool,
    submitted: u64,
    echo: VecDeque<Vec<String>>,
    echo_until: Option<u64>,
    reported: LiveVoiceEvent,
    peak: u16,
    failure: Option<String>,
    cleared: bool,
}

#[cfg(any(target_os = "macos", test))]
impl Listener {
    pub(super) fn new(stop_phrases: &[String]) -> Self {
        Self {
            stop_phrases: stop_phrases
                .iter()
                .map(|phrase| words(phrase))
                .filter(|phrase| !phrase.is_empty())
                .collect(),
            muted: false,
            clock: 0,
            envelope: SpeechEnvelope::new(),
            reference_dbfs: ECHO_IGNORED_DBFS,
            queued: VecDeque::new(),
            user_heard: false,
            echo_utterance: false,
            utterance: 0,
            partial: String::new(),
            stopped: false,
            voice_pending: false,
            submitted: 0,
            echo: VecDeque::new(),
            echo_until: None,
            reported: LiveVoiceEvent::Listening,
            peak: 0,
            failure: None,
            cleared: false,
        }
    }

    fn playing(&self, device: &impl Device) -> bool {
        self.voice_pending || device.played() < self.submitted
    }

    pub(super) fn report(
        &mut self,
        device: &impl Device,
        emit: &mut impl FnMut(LiveVoiceEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        let state = self.state(device);
        if state == self.reported {
            return Ok(());
        }
        self.reported = state.clone();
        emit(state)
    }

    fn state(&self, device: &impl Device) -> LiveVoiceEvent {
        if self.muted {
            LiveVoiceEvent::Muted
        } else if self.playing(device) {
            LiveVoiceEvent::Speaking
        } else {
            LiveVoiceEvent::Listening
        }
    }

    pub(super) fn say(&mut self, synth: &mut Option<impl Synth>, text: &str) -> Result<(), String> {
        let Some(synth) = synth else {
            return Ok(());
        };
        synth.speak(text)?;
        self.pending(text);
        Ok(())
    }

    pub(super) fn say_live(
        &mut self,
        synth: &mut Option<impl Synth>,
        text: &str,
        generation: &str,
        intent: u64,
    ) -> Result<(), String> {
        let Some(synth) = synth else {
            return Ok(());
        };
        synth.speak_live(text, generation, intent)?;
        self.pending(text);
        Ok(())
    }

    fn pending(&mut self, text: &str) {
        if self.echo.len() == ECHO_TEXTS {
            self.echo.pop_front();
        }
        self.echo.push_back(words(text));
        self.voice_pending = true;
    }

    pub(super) fn mute(&mut self, device: &mut impl Device, muted: bool) {
        device.mute(muted);
        self.muted = muted;
    }

    pub(super) fn cut(&mut self, device: &mut impl Device, synth: &mut Option<impl Synth>) -> bool {
        if let Some(synth) = synth {
            synth.cancel();
        }
        let playing = self.playing(device);
        if playing {
            device.interrupt();
            self.echo_until = Some(self.clock + ECHO_FRAMES);
        }
        self.voice_pending = false;
        self.submitted = 0;
        self.settle(u64::MAX);
        playing
    }

    fn settle(&mut self, played: u64) {
        while let Some(&(end, level)) = self.queued.front()
            && end <= played
        {
            self.queued.pop_front();
            self.reference_dbfs = self.reference_dbfs.max(level);
        }
    }

    fn fill(
        &mut self,
        device: &mut impl Device,
        synth: &mut Option<impl Synth>,
    ) -> Result<(), String> {
        if synth.as_mut().is_some_and(Synth::interrupted) {
            self.cleared |= self.cut(device, synth);
            return Ok(());
        }
        let Some(voice) = synth else {
            return Ok(());
        };
        let capacity = (DEVICE_BUFFERS * FRAME_SAMPLES) as u64;
        self.settle(device.played());
        let mut frame = [0; FRAME_SAMPLES];
        while self.voice_pending && self.submitted.saturating_sub(device.played()) < capacity {
            match voice.read(&mut frame) {
                Rendered::Frame => {
                    if !device.play(&frame) {
                        return Err(DEVICE_LOST.into());
                    }
                    self.meter(&frame);
                    self.submitted += FRAME_SAMPLES as u64;
                    let [speech, fricative] = self.envelope.levels(&frame);
                    self.queued
                        .push_back((self.submitted, speech.max(fricative)));
                }
                Rendered::Waiting => break,
                Rendered::Done => self.voice_pending = false,
                Rendered::Stalled => return Err(VOICE_STALLED.into()),
                Rendered::Failed(reason) => {
                    self.voice_pending = false;
                    self.failure = Some(reason);
                }
            }
        }
        if self.playing(device) {
            self.echo_until = Some(self.clock + ECHO_FRAMES);
        }
        Ok(())
    }

    pub(super) fn tick(
        &mut self,
        device: &mut impl Device,
        recognizer: &mut impl Recognizer,
        synth: &mut Option<impl Synth>,
        control: &(impl LiveControl + ?Sized),
        emit: &mut impl FnMut(LiveVoiceEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        if !device.running() {
            return Err(DEVICE_LOST.into());
        }
        self.fill(device, synth)?;
        if std::mem::take(&mut self.cleared) {
            emit(LiveVoiceEvent::AudioClear)?;
        }
        if let Some(reason) = self.failure.take() {
            emit(LiveVoiceEvent::SpeechFailed(reason))?;
        }
        if !self.muted {
            for _ in 0..4 {
                let Some(frame) = device.read() else {
                    break;
                };
                self.clock += 1;
                if !self.playing(device) {
                    self.meter(&frame);
                }
                self.detect(&frame, device, synth, control, emit)?;
                recognizer.accept(&frame)?;
            }
            while let Some(hypothesis) = recognizer.poll()? {
                self.hear(hypothesis, device, synth, control, emit)?;
            }
        }
        self.report(device, emit)
    }

    fn meter(&mut self, frame: &[i16; FRAME_SAMPLES]) {
        let peak = frame
            .iter()
            .map(|sample| sample.unsigned_abs())
            .max()
            .unwrap_or_default();
        self.peak = self.peak.max(peak);
    }

    fn detect(
        &mut self,
        frame: &[i16; FRAME_SAMPLES],
        device: &mut impl Device,
        synth: &mut Option<impl Synth>,
        control: &(impl LiveControl + ?Sized),
        emit: &mut impl FnMut(LiveVoiceEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        self.settle(device.played());
        self.reference_dbfs -= REFERENCE_DECAY_DB;
        let reference = self
            .queued
            .front()
            .map_or(self.reference_dbfs, |(_, level)| {
                self.reference_dbfs.max(*level)
            });
        let gate = if self.playing(device) || reference > ECHO_IGNORED_DBFS {
            reference - ECHO_RETURN_LOSS_DB
        } else {
            f32::NEG_INFINITY
        };
        if self.envelope.frame(frame, gate) != Envelope::Onset {
            return Ok(());
        }
        self.user_heard = true;
        let cleared = self.cut(device, synth);
        control.inhibit();
        emit(LiveVoiceEvent::Onset)?;
        if cleared {
            emit(LiveVoiceEvent::AudioClear)?;
        }
        Ok(())
    }

    fn own_voice(&self, heard: &[String]) -> bool {
        if self.user_heard || self.echo_until.is_none_or(|until| self.clock > until) {
            return false;
        }
        let matching = heard
            .iter()
            .filter(|word| {
                self.echo
                    .iter()
                    .any(|spoken| spoken.iter().any(|said| said.starts_with(word.as_str())))
            })
            .count();
        matching * 5 >= heard.len() * 3
    }

    fn hear(
        &mut self,
        hypothesis: Hypothesis,
        device: &mut impl Device,
        synth: &mut Option<impl Synth>,
        control: &(impl LiveControl + ?Sized),
        emit: &mut impl FnMut(LiveVoiceEvent) -> Result<(), String>,
    ) -> Result<(), String> {
        let heard = words(&hypothesis.text);
        let own = !heard.is_empty() && (self.echo_utterance || self.own_voice(&heard));
        self.echo_utterance = own && !hypothesis.stable;
        if !self.stopped
            && !own
            && self
                .stop_phrases
                .iter()
                .any(|phrase| contains(&heard, phrase))
        {
            self.stopped = true;
            control.stop_control();
            let cleared = self.cut(device, synth);
            emit(LiveVoiceEvent::StopPhrase)?;
            if cleared {
                emit(LiveVoiceEvent::AudioClear)?;
            }
        }
        let utterance = self.utterance;
        let text = hypothesis.text.trim();
        if hypothesis.stable {
            let instruction = !self.stopped && !own && !heard.is_empty();
            self.utterance += 1;
            self.partial.clear();
            self.stopped = false;
            self.user_heard = false;
            if instruction {
                emit(LiveVoiceEvent::Instruction {
                    utterance,
                    text: text.into(),
                })?;
            }
        } else if !self.stopped && !own && !heard.is_empty() && text != self.partial {
            self.partial = text.into();
            emit(LiveVoiceEvent::Partial {
                utterance,
                text: text.into(),
            })?;
        }
        Ok(())
    }
}

#[cfg(any(target_os = "macos", test))]
fn publish(events: &Sender<LiveVoiceEvent>, event: LiveVoiceEvent) -> Result<(), String> {
    match events.try_send(event) {
        Ok(()) | Err(async_channel::TrySendError::Closed(_)) => Ok(()),
        Err(async_channel::TrySendError::Full(LiveVoiceEvent::Partial { .. })) => Ok(()),
        Err(async_channel::TrySendError::Full(_)) => {
            Err("Live voice updates are not being read. Start voice again.".into())
        }
    }
}

#[cfg(any(target_os = "macos", test))]
#[allow(clippy::too_many_arguments)]
pub(super) async fn run(
    device: &mut impl Device,
    recognizer: &mut impl Recognizer,
    synth: &mut Option<impl Synth>,
    control: &(impl LiveControl + ?Sized),
    stop_phrases: &[String],
    commands: Receiver<LiveCommand>,
    ended: &Receiver<()>,
    events: &Sender<LiveVoiceEvent>,
) -> Result<(), String> {
    use futures_util::{FutureExt, select_biased};
    enum Wake {
        Command(Result<LiveCommand, async_channel::RecvError>),
        Tick,
        End,
    }
    let mut listener = Listener::new(stop_phrases);
    publish(events, LiveVoiceEvent::Listening)?;
    let cadence = Duration::from_millis(8);
    let mut next = std::time::Instant::now();
    let mut meter = next;
    loop {
        let wake = select_biased! {
            _ = ended.recv().fuse() => Wake::End,
            command = commands.recv().fuse() => Wake::Command(command),
            _ = compio::time::sleep(next.saturating_duration_since(std::time::Instant::now())).fuse() => Wake::Tick,
        };
        match wake {
            Wake::Command(Ok(LiveCommand::Say(text))) => listener.say(synth, &text)?,
            Wake::Command(Ok(LiveCommand::Speak {
                text,
                generation,
                intent,
            })) => listener.say_live(synth, &text, &generation, intent)?,
            Wake::Command(Ok(LiveCommand::Cut)) => {
                if listener.cut(device, synth) {
                    publish(events, LiveVoiceEvent::AudioClear)?;
                }
            }
            Wake::Command(Ok(LiveCommand::Mute(muted))) => listener.mute(device, muted),
            Wake::Tick => {
                listener.tick(device, recognizer, synth, control, &mut |event| {
                    publish(events, event)
                })?;
                next = std::time::Instant::now() + cadence;
                if next >= meter {
                    let level = (std::mem::take(&mut listener.peak) / 128).min(255) as u8;
                    meter = next + Duration::from_millis(100);
                    if events.is_empty() && !listener.muted && level > 0 {
                        let _ = events.try_send(LiveVoiceEvent::Level(level));
                    }
                }
                continue;
            }
            Wake::Command(Err(_)) | Wake::End => {
                listener.cut(device, synth);
                return Ok(());
            }
        }
        listener.report(device, &mut |event| publish(events, event))?;
    }
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn finish(result: Result<(), String>, events: &Sender<LiveVoiceEvent>) {
    let _ = events.try_send(match result {
        Ok(()) => LiveVoiceEvent::Ended,
        Err(reason) => LiveVoiceEvent::Failed(reason),
    });
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug)]
pub(super) struct SherpaModel {
    pub(super) encoder: PathBuf,
    pub(super) decoder: PathBuf,
    pub(super) joiner: PathBuf,
    pub(super) tokens: PathBuf,
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn sherpa_model(dir: &Path) -> Result<SherpaModel, String> {
    let names: Vec<String> = std::fs::read_dir(dir)
        .map_err(|_| format!("The sherpa-onnx model folder {} cannot be read. Check live_control.speech.local_model.", dir.display()))?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    let tokens = dir.join("tokens.txt");
    if !names.iter().any(|name| name == "tokens.txt") {
        return Err(format!(
            "The sherpa-onnx model folder {} has no tokens.txt. Point live_control.speech.local_model at a sherpa-onnx streaming transducer model.",
            dir.display()
        ));
    }
    let part = |role: &str| {
        let mut found: Vec<&String> = names
            .iter()
            .filter(|name| name.starts_with(role) && name.ends_with(".onnx"))
            .collect();
        found.sort_by_key(|name| (!name.ends_with(".int8.onnx"), name.as_str()));
        found
            .first()
            .map(|name| dir.join(name))
            .ok_or_else(|| format!("The sherpa-onnx model folder {} has no {role} ONNX file. Point live_control.speech.local_model at a sherpa-onnx streaming transducer model.", dir.display()))
    };
    Ok(SherpaModel {
        encoder: part("encoder")?,
        decoder: part("decoder")?,
        joiner: part("joiner")?,
        tokens,
    })
}
