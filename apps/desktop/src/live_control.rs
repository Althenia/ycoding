use crate::interaction::{Command, Generation, Owner};
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use ycoding_client::voice_device::{
    DEFAULT_STOP_PHRASES, LiveVoiceEvent, LiveVoiceSettings, SpeechInput, SpeechOutput,
};

pub const ENTRY_LABEL: &str = "Live control";
pub const DOUBLE_ESCAPE: Duration = Duration::from_secs(1);
pub const MAX_INSTRUCTION: usize = 4096;

pub trait Listening {
    fn say(&self, text: &str, generation: &Generation, intent: u64) -> Result<(), String>;
    fn cut(&self);
    fn events(&self) -> async_channel::Receiver<LiveVoiceEvent>;
    fn end(&self);
}

impl Listening for crate::voice::LiveVoice {
    fn say(&self, text: &str, generation: &Generation, intent: u64) -> Result<(), String> {
        let generation = generation
            .0
            .as_str()
            .ok_or("Live control reported an unreadable task generation.")?;
        self.say_live(text, generation, intent)
    }

    fn cut(&self) {
        let _ = crate::voice::LiveVoice::cut(self);
    }
    fn events(&self) -> async_channel::Receiver<LiveVoiceEvent> {
        crate::voice::LiveVoice::events(self)
    }

    fn end(&self) {
        self.stop();
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Mode {
    #[default]
    WorkWithMe,
    Background,
    ShowMe,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::WorkWithMe, Self::Background, Self::ShowMe];

    pub fn label(self) -> &'static str {
        match self {
            Self::WorkWithMe => "Work with me",
            Self::Background => "Work in background",
            Self::ShowMe => "Show me",
        }
    }

    pub fn control(self) -> &'static str {
        match self {
            Self::WorkWithMe => "attended",
            Self::Background => "background",
            Self::ShowMe => "show_me",
        }
    }

    fn parse(control: Option<&str>) -> Option<Self> {
        match control {
            None | Some("background") => Some(Self::Background),
            Some("attended") => Some(Self::WorkWithMe),
            Some("show_me") => Some(Self::ShowMe),
            Some(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Target {
    #[default]
    MacWindow,
    ChromeTab,
}

impl Target {
    pub const ALL: [Self; 2] = [Self::MacWindow, Self::ChromeTab];

    pub fn label(self) -> &'static str {
        match self {
            Self::MacWindow => "Mac window",
            Self::ChromeTab => "Chrome tab",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Offered,
    Dispatched,
    Verified,
    Unverified,
    Uncertain,
    Failed,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Offered => "Offered",
            Self::Dispatched => "Sent, not verified",
            Self::Verified => "Verified",
            Self::Unverified => "Not confirmed by the screen",
            Self::Uncertain => "Could not verify",
            Self::Failed => "Failed",
        }
    }

    fn parse(value: &Value) -> Option<Self> {
        Some(match value.as_str()? {
            "offered" => Self::Offered,
            "dispatched" => Self::Dispatched,
            "verified" => Self::Verified,
            "unverified" => Self::Unverified,
            "uncertain" => Self::Uncertain,
            "failed" => Self::Failed,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Task {
    pub intent: u64,
    pub step: Option<String>,
    pub outcome: Option<Phase>,
    pub summary: Option<String>,
    pub anchor: Option<String>,
    pub agent: Option<String>,
    pub decisions: u64,
    pub voice: Option<bool>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Live {
    pub mode: Mode,
    pub machine: Option<String>,
    pub task: Option<Task>,
    pub unsupported: bool,
}

pub fn live(status: &Value) -> Option<Live> {
    let text = |value: &Value, limit| {
        value
            .as_str()
            .map(|text| {
                bounded(
                    &crate::view::safe_text(&text.replace(char::is_control, " ")),
                    limit,
                )
            })
            .filter(|text| !text.is_empty())
    };
    let task = &status["task"];
    Some(Live {
        mode: Mode::parse(status["control"].as_str())?,
        machine: text(&status["machine"], 128),
        unsupported: status["reason"] == "unsupported",
        task: task.is_object().then(|| Task {
            intent: task["intent"].as_u64().unwrap_or(0),
            step: text(&task["step"], 128),
            outcome: Phase::parse(&task["outcome"]),
            summary: text(&task["summary"], 256),
            anchor: text(&task["anchor"]["messageID"], 128),
            agent: text(&task["anchor"]["agent"], 64),
            decisions: task["pendingDecisions"].as_u64().unwrap_or(0),
            voice: match task["voice"].as_str() {
                Some("requested") => Some(true),
                Some("off") => Some(false),
                _ => None,
            },
        }),
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Speech {
    Say {
        text: String,
        generation: Generation,
        intent: u64,
    },
    Cut,
}

#[derive(Clone, Debug, Default)]
pub struct Narrator {
    spoken: Option<(Generation, u64, String)>,
    queued: bool,
}

impl Narrator {
    pub fn next(
        &mut self,
        generation: Option<&Generation>,
        running: bool,
        task: Option<&Task>,
    ) -> Vec<Speech> {
        let speakable = generation
            .zip(task)
            .filter(|_| running)
            .and_then(|(generation, task)| {
                (task.voice != Some(false)
                    && task.decisions == 0
                    && !matches!(task.outcome, Some(Phase::Offered | Phase::Dispatched)))
                .then_some(())
                .and(task.summary.as_ref())
                .map(|text| (generation.clone(), task.intent, text.clone()))
            });
        let mut speech = Vec::new();
        match speakable {
            Some(summary) if self.spoken.as_ref() != Some(&summary) => {
                if self.queued {
                    speech.push(Speech::Cut);
                }
                speech.push(Speech::Say {
                    text: summary.2.clone(),
                    generation: summary.0.clone(),
                    intent: summary.1,
                });
                self.spoken = Some(summary);
                self.queued = true;
            }
            Some(_) => {}
            None if self.queued => {
                self.queued = false;
                speech.push(Speech::Cut);
            }
            None => {}
        }
        speech
    }

    pub fn after(generation: Option<&Generation>, task: Option<&Task>) -> Self {
        Self {
            spoken: generation.zip(task).and_then(|(generation, task)| {
                Some((generation.clone(), task.intent, task.summary.clone()?))
            }),
            queued: false,
        }
    }

    pub fn cut(&mut self) {
        self.queued = false;
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Transcript {
    listener: u64,
    utterance: u64,
    stable: String,
    partial: String,
}

impl Transcript {
    pub fn observe(&mut self, listener: u64, event: &LiveVoiceEvent) -> Option<String> {
        if listener < self.listener {
            return None;
        }
        if listener > self.listener {
            self.listener = listener;
            self.utterance = 0;
            self.partial.clear();
        }
        match event {
            LiveVoiceEvent::Partial { utterance, text } if *utterance >= self.utterance => {
                self.utterance = *utterance;
                self.partial = bounded(text, MAX_INSTRUCTION);
                None
            }
            LiveVoiceEvent::Instruction { utterance, text } if *utterance >= self.utterance => {
                self.utterance = utterance + 1;
                self.partial.clear();
                if text.chars().count() > MAX_INSTRUCTION {
                    return None;
                }
                let text = bounded(text, MAX_INSTRUCTION);
                if text.is_empty() {
                    return None;
                }
                self.stable = text.clone();
                Some(text)
            }
            LiveVoiceEvent::Ended | LiveVoiceEvent::Failed(_) => {
                self.partial.clear();
                None
            }
            _ => None,
        }
    }

    pub fn stable(&self) -> &str {
        &self.stable
    }

    pub fn partial(&self) -> &str {
        &self.partial
    }
}

fn bounded(text: &str, limit: usize) -> String {
    let text = text.trim();
    let mut chars = text
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch });
    let mut out = (&mut chars).take(limit).collect::<String>();
    if chars.next().is_some() {
        out.pop();
        out.push('…');
    }
    out
}

pub const STOPPING: &str = "Control is stopping. This was not sent.";
pub const STOP_UNCONFIRMED: &str = "Stop was not confirmed. Check the reported status.";
const LATCHED: usize = 16;

#[derive(Clone, Debug, PartialEq)]
pub struct Urgent {
    pub owner: Owner,
    pub command: Command,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stopping {
    Sent,
    Failed,
    Confirmed,
}

type Settled = futures_channel::oneshot::Sender<Result<(), &'static str>>;

struct Latched {
    generation: Generation,
    state: Stopping,
    waiters: Vec<Settled>,
}

#[derive(Default)]
struct Lane {
    latched: VecDeque<Latched>,
    stops: VecDeque<Urgent>,
    inhibits: VecDeque<Urgent>,
    inhibiting: VecDeque<Generation>,
}

pub struct Safety {
    lane: Mutex<Lane>,
    wake: async_channel::Sender<()>,
}

impl Safety {
    pub fn new() -> (Arc<Self>, async_channel::Receiver<()>) {
        let (wake, woken) = async_channel::bounded(1);
        (
            Arc::new(Self {
                lane: Mutex::default(),
                wake,
            }),
            woken,
        )
    }

    pub fn stop(&self, owner: &Owner, generation: &Generation) {
        let mut lane = self.lock();
        if latch(&mut lane, generation, true) {
            queue(&mut lane.stops, owner, Command::Stop(generation.clone()));
            drop(lane);
            self.wake();
        }
    }

    pub fn settled(
        &self,
        owner: &Owner,
        generation: &Generation,
    ) -> futures_channel::oneshot::Receiver<Result<(), &'static str>> {
        let (settled, receiver) = futures_channel::oneshot::channel();
        let mut lane = self.lock();
        let dispatch = latch(&mut lane, generation, false);
        if let Some(entry) = lane
            .latched
            .iter_mut()
            .find(|entry| entry.generation == *generation)
        {
            match entry.state {
                Stopping::Sent => entry.waiters.push(settled),
                Stopping::Confirmed => drop(settled.send(Ok(()))),
                Stopping::Failed => drop(settled.send(Err(STOP_UNCONFIRMED))),
            }
        }
        if dispatch {
            queue(&mut lane.stops, owner, Command::Stop(generation.clone()));
            drop(lane);
            self.wake();
        }
        receiver
    }

    pub fn inhibit(&self, owner: &Owner, generation: &Generation) {
        let mut lane = self.lock();
        if lane
            .latched
            .iter()
            .any(|entry| entry.generation == *generation)
        {
            return;
        }
        queue(
            &mut lane.inhibits,
            owner,
            Command::Inhibit(generation.clone()),
        );
        drop(lane);
        self.wake();
    }

    pub fn stopped(&self, generation: &Generation) -> bool {
        self.lock()
            .latched
            .iter()
            .any(|entry| entry.generation == *generation)
    }

    pub fn take(&self) -> Vec<Urgent> {
        let mut guard = self.lock();
        let lane = &mut *guard;
        let mut ready: Vec<Urgent> = lane.stops.drain(..).collect();
        let (waiting, inhibits): (VecDeque<Urgent>, VecDeque<Urgent>) = std::mem::take(&mut lane.inhibits)
            .into_iter()
            .partition(|urgent| matches!(&urgent.command, Command::Inhibit(generation) if lane.inhibiting.contains(generation)));
        lane.inhibits = waiting;
        for urgent in inhibits {
            if let Command::Inhibit(generation) = &urgent.command {
                if lane.inhibiting.len() == LATCHED {
                    lane.inhibiting.pop_front();
                }
                lane.inhibiting.push_back(generation.clone());
            }
            ready.push(urgent);
        }
        ready
    }

    pub fn inhibited(&self, generation: &Generation) {
        let mut lane = self.lock();
        lane.inhibiting.retain(|current| current != generation);
        let again = lane.inhibits.iter().any(
            |urgent| matches!(&urgent.command, Command::Inhibit(current) if current == generation),
        );
        drop(lane);
        if again {
            self.wake();
        }
    }

    pub fn settle(&self, generation: &Generation, result: Result<(), &'static str>) {
        let mut lane = self.lock();
        if let Some(entry) = lane
            .latched
            .iter_mut()
            .find(|entry| entry.generation == *generation)
        {
            entry.state = if result.is_ok() {
                Stopping::Confirmed
            } else {
                Stopping::Failed
            };
            for waiter in entry.waiters.drain(..) {
                let _ = waiter.send(result);
            }
        }
    }

    fn wake(&self) {
        let _ = self.wake.try_send(());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Lane> {
        self.lane
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn latch(lane: &mut Lane, generation: &Generation, retry: bool) -> bool {
    lane.inhibits.retain(
        |urgent| !matches!(&urgent.command, Command::Inhibit(current) if current == generation),
    );
    match lane
        .latched
        .iter_mut()
        .find(|entry| entry.generation == *generation)
    {
        Some(entry) if retry && entry.state == Stopping::Failed => {
            entry.state = Stopping::Sent;
            true
        }
        Some(_) => false,
        None => {
            if lane.latched.len() == LATCHED {
                lane.latched.pop_front();
            }
            lane.latched.push_back(Latched {
                generation: generation.clone(),
                state: Stopping::Sent,
                waiters: Vec::new(),
            });
            true
        }
    }
}

fn queue(queue: &mut VecDeque<Urgent>, owner: &Owner, command: Command) {
    queue.retain(|urgent| urgent.command != command);
    if matches!(command, Command::Inhibit(_)) && queue.len() == LATCHED {
        queue.pop_front();
    }
    queue.push_back(Urgent {
        owner: owner.clone(),
        command,
    });
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Escapes {
    last: Option<Instant>,
}

impl Escapes {
    pub fn press(&mut self, now: Instant) -> bool {
        let double = self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) <= DOUBLE_ESCAPE);
        self.last = (!double).then_some(now);
        double
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability {
    Helper,
    Accessibility,
    ScreenRecording,
    ChromeExtension,
    Microphone,
}

impl Capability {
    fn key(self) -> &'static str {
        match self {
            Self::Helper => "helperAttended",
            Self::Accessibility => "accessibility",
            Self::ScreenRecording => "screenRecording",
            Self::ChromeExtension => "extensionAttended",
            Self::Microphone => "microphone",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Granted,
    Missing,
    Unsupported,
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub capabilities: serde_json::Map<String, Value>,
    pub destinations: serde_json::Map<String, Value>,
    pub machine: Option<String>,
    pub speech: Option<serde_json::Map<String, Value>>,
    pub pill: bool,
}

impl Report {
    pub fn parse(value: &Value) -> Self {
        Self {
            capabilities: value["capabilities"]
                .as_object()
                .cloned()
                .unwrap_or_default(),
            destinations: value["destinations"]
                .as_object()
                .cloned()
                .unwrap_or_default(),
            machine: value["machine"]
                .as_str()
                .map(|name| bounded(&crate::view::safe_text(name), 128))
                .filter(|name| !name.is_empty()),
            speech: value["speech"].as_object().cloned(),
            pill: value["pill"].as_bool().unwrap_or(false),
        }
    }

    pub fn speech_for(
        &self,
        prefs: &crate::voice_audio::Prefs,
    ) -> Result<LiveVoiceSettings, String> {
        let mut settings = self.speech()?;
        if prefs.source == crate::voice_audio::Source::Device {
            if settings.language.is_empty() {
                settings.language = prefs.locale.bcp47().into();
            }
            if let SpeechOutput::System { voice } = &mut settings.output
                && voice.is_none()
                && prefs.locale.matches(&settings.language)
            {
                voice.clone_from(&prefs.device_voice);
            }
        }
        Ok(settings)
    }

    pub fn speech(&self) -> Result<LiveVoiceSettings, String> {
        let empty = serde_json::Map::new();
        let speech = self.speech.as_ref().unwrap_or(&empty);
        let text = |key: &str, limit| {
            speech
                .get(key)
                .and_then(Value::as_str)
                .map(|text| bounded(text, limit))
                .filter(|text| !text.is_empty())
        };
        let choice = |key: &str| speech.get(key).and_then(Value::as_str);
        let unsupported = |key: &str, value: &str, choices: &str| {
            format!(
                "live_control.speech.{key} \"{}\" is not supported by this Desktop. Choose {choices}.",
                bounded(&crate::view::safe_text(value), 32)
            )
        };
        let input = match choice("input") {
            None | Some("system") => SpeechInput::System,
            Some("local") => SpeechInput::Local {
                model: text("local_model", 1024)
                    .ok_or("Local speech input needs live_control.speech.local_model, a sherpa-onnx streaming model folder. Set it or choose system input.")?
                    .into(),
            },
            Some("off") => {
                return Err("Speech input is off (live_control.speech.input). Type corrections instead, or turn speech input on.".into());
            }
            Some(other) => return Err(unsupported("input", other, "system, local or off")),
        };
        let output = match choice("output") {
            None | Some("system") => SpeechOutput::System {
                voice: text("voice", 128),
            },
            Some("silent") => SpeechOutput::Silent,
            Some(other) => return Err(unsupported("output", other, "system or silent")),
        };
        let stop_phrases = speech
            .get("stop_phrases")
            .and_then(Value::as_array)
            .map(|phrases| {
                phrases
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|phrase| bounded(phrase, 64))
                    .filter(|phrase| !phrase.is_empty())
                    .take(16)
                    .collect::<Vec<_>>()
            })
            .filter(|phrases| !phrases.is_empty())
            .unwrap_or_else(|| DEFAULT_STOP_PHRASES.map(String::from).to_vec());
        Ok(LiveVoiceSettings {
            input,
            output,
            language: text("language", 35).unwrap_or_default(),
            stop_phrases,
        })
    }

    pub fn access(&self, capability: Capability) -> Access {
        match self
            .capabilities
            .get(capability.key())
            .and_then(Value::as_str)
        {
            Some("granted") => Access::Granted,
            Some("missing") => Access::Missing,
            Some("unsupported") => Access::Unsupported,
            _ => Access::Unknown,
        }
    }

    pub fn routes(&self, voice: Option<&str>) -> Vec<String> {
        let place = |destination: Option<&Value>| match destination
            .and_then(|value| value["kind"].as_str())
        {
            Some("local") => "on this Mac".to_owned(),
            Some("remote") => format!(
                "sent to {}",
                destination
                    .and_then(|value| value["name"].as_str())
                    .map(|name| bounded(&crate::view::safe_text(name), 64))
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "a remote service".into())
            ),
            Some("off") => "off".to_owned(),
            _ => "not reported".to_owned(),
        };
        let mut routes = vec![
            format!("Planner · {}", place(self.destinations.get("planner"))),
            format!("Visual · {}", place(self.destinations.get("visual"))),
        ];
        routes.push(format!("Voice · {}", voice.unwrap_or("off")));
        routes
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Needs {
    pub target: Target,
    pub mode: Mode,
    pub voice: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Gap {
    pub capability: Capability,
    pub blocks_control: bool,
    pub message: String,
}

pub fn gaps(report: &Report, microphone: Access, needs: Needs) -> Vec<Gap> {
    let mut required = match needs.target {
        Target::MacWindow if needs.mode == Mode::Background => vec![Capability::Accessibility],
        Target::MacWindow => vec![Capability::Helper, Capability::Accessibility],
        Target::ChromeTab if needs.mode == Mode::Background => vec![],
        Target::ChromeTab => vec![Capability::ChromeExtension],
    };
    if needs.voice {
        required.push(Capability::Microphone);
    }
    required
        .into_iter()
        .filter_map(|capability| {
            let access = if capability == Capability::Microphone {
                microphone
            } else {
                report.access(capability)
            };
            (access != Access::Granted).then(|| Gap {
                capability,
                blocks_control: capability != Capability::Microphone,
                message: gap_message(capability, access),
            })
        })
        .collect()
}

fn gap_message(capability: Capability, access: Access) -> String {
    let (name, effect, remedy) = match capability {
        Capability::Accessibility => (
            "Accessibility permission",
            "YCoding cannot observe or operate the Mac window",
            "Allow YCoding Interaction in System Settings › Privacy & Security › Accessibility",
        ),
        Capability::ScreenRecording => (
            "Screen Recording permission",
            "visual context stays off; semantic control still works",
            "Allow YCoding Interaction in System Settings › Privacy & Security › Screen & System Audio Recording",
        ),
        Capability::Microphone => (
            "Microphone permission",
            "voice is off; typed steering still works",
            "Allow YCoding in System Settings › Privacy & Security › Microphone",
        ),
        Capability::Helper => (
            "Attended control in the YCoding Interaction helper",
            "Work with me and Show me are unavailable; Work in background still works",
            "Update YCoding so the signed helper reports attended control",
        ),
        Capability::ChromeExtension => (
            "Attended control in the YCoding Chrome extension",
            "Work with me and Show me are unavailable for tabs",
            "Update the YCoding Interaction extension and approve one tab",
        ),
    };
    let state = match access {
        Access::Granted => "is available",
        Access::Missing => "is missing",
        Access::Unsupported => "is not supported here",
        Access::Unknown => "could not be checked",
    };
    format!("{name} {state}: {effect}. {remedy}.")
}

pub fn fact(metadata: &Value) -> Option<(String, String)> {
    let fact = metadata.get("liveControl")?;
    let kind = match fact["kind"].as_str()? {
        "instruction" => "Instruction",
        "correction" => "Correction",
        "pause" => "Paused",
        "approval" => "Approval",
        "outcome" => Phase::parse(&fact["outcome"])?.label(),
        "termination" if fact["scope"] == "action" => "Action stopped",
        "termination" => "Control ended",
        _ => return None,
    };
    let summary = fact["summary"]
        .as_str()
        .map(|text| bounded(&crate::view::safe_text(text), 256))
        .unwrap_or_default();
    let reason = match fact["reason"].as_str() {
        Some("user_takeover") => Some("Stepped back"),
        Some("protected") => Some("Protected app needs you"),
        Some("planner_offline") => Some("Planner offline"),
        _ => None,
    };
    let line = [Some(summary.as_str()), reason]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    Some((format!("Live control · {kind}"), line))
}

#[derive(Default)]
pub struct Draft {
    sent: Option<String>,
    sending: bool,
}

impl Draft {
    pub fn submit(&mut self, text: &str) {
        self.sent = Some(text.trim().to_owned());
        self.sending = false;
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn observe(
        &mut self,
        busy: Option<crate::interaction::Mutation>,
        failed: bool,
        current: &str,
    ) -> bool {
        use crate::interaction::Mutation;
        let Some(sent) = &self.sent else {
            return false;
        };
        match busy {
            Some(Mutation::Steer) => {
                self.sending = true;
                false
            }
            Some(_) => {
                self.reset();
                false
            }
            None if self.sending => {
                let clear = !failed && current.trim() == sent;
                self.reset();
                clear
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests;
