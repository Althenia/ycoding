use crate::interaction::{Command, Generation, Owner};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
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
    pub decisions: u64,
    pub voice: Option<bool>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Live {
    pub mode: Mode,
    pub task: Option<Task>,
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
        task: task.is_object().then(|| Task {
            intent: task["intent"].as_u64().unwrap_or(0),
            step: text(&task["step"], 128),
            outcome: Phase::parse(&task["outcome"]),
            summary: text(&task["summary"], 256),
            anchor: text(&task["anchor"]["messageID"], 128),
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
    pub const ALL: [Self; 5] = [
        Self::Helper,
        Self::Accessibility,
        Self::ScreenRecording,
        Self::ChromeExtension,
        Self::Microphone,
    ];

    pub fn required_for(mac_control: bool, voice: bool, chrome: bool) -> Vec<Self> {
        let mut required = Vec::new();
        if mac_control {
            required.push(Self::Accessibility);
            required.push(Self::ScreenRecording);
        }
        if voice {
            required.push(Self::Microphone);
        }
        if chrome {
            required.push(Self::ChromeExtension);
        }
        required
    }

    fn key(self) -> &'static str {
        match self {
            Self::Helper => "helperAttended",
            Self::Accessibility => "accessibility",
            Self::ScreenRecording => "screenRecording",
            Self::ChromeExtension => "extensionAttended",
            Self::Microphone => "microphone",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Helper => "Mac helper",
            Self::Accessibility => "Accessibility",
            Self::ScreenRecording => "Screen Recording",
            Self::ChromeExtension => "Chrome extension",
            Self::Microphone => "Microphone",
        }
    }

    pub fn settings_url(self) -> Option<&'static str> {
        match self {
            Self::Accessibility => Some(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
            ),
            Self::ScreenRecording => Some(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
            ),
            Self::Microphone => {
                Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            }
            Self::Helper | Self::ChromeExtension => None,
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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Report {
    pub capabilities: serde_json::Map<String, Value>,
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

    pub fn missing_capabilities(&self) -> Vec<Capability> {
        Capability::ALL
            .into_iter()
            .filter(|capability| self.access(*capability) == Access::Missing)
            .collect()
    }

    pub fn rows_for(
        &self,
        mac_control: bool,
        voice: bool,
        chrome: bool,
    ) -> Vec<(Capability, Access)> {
        Capability::required_for(mac_control, voice, chrome)
            .into_iter()
            .map(|capability| (capability, self.access(capability)))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PillAnchor {
    pub x: f32,
    pub y: f32,
}

impl PillAnchor {
    pub fn from_point(left: f32, top: f32, viewport: (f32, f32)) -> Self {
        let width = viewport.0.max(1.0);
        let height = viewport.1.max(1.0);
        Self {
            x: (left / width).clamp(0.0, 1.0),
            y: (top / height).clamp(0.0, 1.0),
        }
    }
}

pub struct PillGeometry;

impl PillGeometry {
    pub const COMPACT: (f32, f32) = (302.0, 46.0);
    pub const OPEN: (f32, f32) = (444.0, 110.0);
    pub const INSET: f32 = 16.0;
    pub const GUTTER: f32 = 32.0;
    pub const EDGE: f32 = 12.0;
    pub const TOP: f32 = 7.0;
    pub const BOTTOM: f32 = 9.0;

    pub const V3_GUTTER: f32 = 24.0;
    pub const V3_EDGE: f32 = 12.0;
    pub const V3_TOP: f32 = 12.0;
    pub const V3_BOTTOM: f32 = 15.0;
    pub const V3_REVIEW_BAR: f32 = 46.0;
    pub const V3_NARROW_BREAKPOINT: f32 = 815.0;
    pub const V3_DEFAULT_Y_WIDE: f32 = 48.0;
    pub const V3_DEFAULT_Y_NARROW: f32 = 81.0;
    pub const DRAG_THRESHOLD: f32 = 4.0;

    pub fn size(open: bool, viewport_width: f32) -> (f32, f32) {
        let (width, height) = if open { Self::OPEN } else { Self::COMPACT };
        (width.min((viewport_width - Self::GUTTER).max(0.0)), height)
    }

    pub fn size_v3(open: bool, viewport_width: f32) -> (f32, f32) {
        let (width, height) = if open { Self::OPEN } else { Self::COMPACT };
        (
            width.min((viewport_width - Self::V3_GUTTER).max(0.0)),
            height,
        )
    }

    pub fn place(anchor: Option<PillAnchor>, viewport: (f32, f32), open: bool) -> (f32, f32) {
        let (width, height) = Self::size(open, viewport.0);
        let x = anchor.map_or(viewport.0 / 2.0, |a| a.x * viewport.0);
        let y = anchor.map_or(Self::INSET.min(viewport.1 * 0.04), |a| a.y * viewport.1);
        let min_x = width / 2.0 + Self::EDGE;
        let max_x = (viewport.0 - width / 2.0 - Self::EDGE).max(min_x);
        let max_y = (viewport.1 - height - Self::BOTTOM).max(Self::TOP);
        (x.clamp(min_x, max_x), y.clamp(Self::TOP, max_y))
    }

    pub fn place_v3(
        anchor: Option<PillAnchor>,
        viewport: (f32, f32),
        open: bool,
        review_bar_open: bool,
    ) -> (f32, f32) {
        let (width, height) = Self::size_v3(open, viewport.0);
        let default_y = if viewport.0 <= Self::V3_NARROW_BREAKPOINT {
            Self::V3_DEFAULT_Y_NARROW
        } else {
            Self::V3_DEFAULT_Y_WIDE
        };
        let x = anchor.map_or(viewport.0 / 2.0, |a| a.x * viewport.0);
        let y = anchor.map_or(default_y, |a| a.y * viewport.1);
        let min_x = width / 2.0 + Self::V3_EDGE;
        let max_x = (viewport.0 - width / 2.0 - Self::V3_EDGE).max(min_x);
        let bottom_reserve = if review_bar_open {
            Self::V3_BOTTOM + Self::V3_REVIEW_BAR
        } else {
            Self::V3_BOTTOM
        };
        let max_y = (viewport.1 - height - bottom_reserve).max(Self::V3_TOP);
        (x.clamp(min_x, max_x), y.clamp(Self::V3_TOP, max_y))
    }

    pub fn top_left_v3(
        anchor: Option<PillAnchor>,
        viewport: (f32, f32),
        open: bool,
        review_bar_open: bool,
    ) -> (f32, f32) {
        let (width, _) = Self::size_v3(open, viewport.0);
        let (center_x, top_y) = Self::place_v3(anchor, viewport, open, review_bar_open);
        ((center_x - width / 2.0).max(0.0), top_y)
    }

    pub fn drag_exceeds_threshold(start: (f32, f32), current: (f32, f32)) -> bool {
        (current.0 - start.0).hypot(current.1 - start.1) >= Self::DRAG_THRESHOLD
    }

    pub fn nudge(
        anchor: Option<PillAnchor>,
        dx: f32,
        dy: f32,
        viewport: (f32, f32),
        open: bool,
    ) -> Option<PillAnchor> {
        let (left, top) = Self::place(anchor, viewport, open);
        let (next_left, next_top) = Self::place(
            Some(PillAnchor::from_point(left + dx, top + dy, viewport)),
            viewport,
            open,
        );
        Some(PillAnchor::from_point(next_left, next_top, viewport))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnchorStore {
    entries: BTreeMap<String, Option<PillAnchor>>,
    highlights_off: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("The pill position could not be saved. It applies only until restart.")]
pub struct ControlSaveError;

#[derive(Default, serde::Deserialize, serde::Serialize)]
struct SavedControl {
    #[serde(default)]
    displays: BTreeMap<String, Option<PillAnchor>>,
    #[serde(default)]
    highlights_off: bool,
}

pub struct HighlightHelper(pub String);

impl HighlightHelper {
    pub const DOMAIN: &'static str = "app.ycoding.interaction";

    pub fn supports(&self) -> bool {
        std::process::Command::new("/usr/bin/defaults")
            .args(["read", &self.0, "ScreenHighlightsSupported"])
            .output()
            .is_ok_and(|output| output.status.success() && output.stdout.starts_with(b"1"))
    }

    pub fn apply(&self, on: bool) -> bool {
        std::process::Command::new("/usr/bin/defaults")
            .args(["write", &self.0, "ScreenHighlights", "-bool"])
            .arg(if on { "true" } else { "false" })
            .status()
            .is_ok_and(|status| status.success())
    }
}

impl AnchorStore {
    pub fn load(path: &std::path::Path) -> Self {
        let saved: SavedControl = crate::preferences::read_bounded(path)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            entries: saved.displays,
            highlights_off: saved.highlights_off,
        }
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), ControlSaveError> {
        let bytes = serde_json::to_vec(&SavedControl {
            displays: self.entries.clone(),
            highlights_off: self.highlights_off,
        })
        .map_err(|_| ControlSaveError)?;
        crate::preferences::write_atomic(path, &bytes, "live-control")
            .map_err(|()| ControlSaveError)
    }

    pub fn highlights(&self) -> bool {
        !self.highlights_off
    }

    pub fn set_highlights(&mut self, on: bool) {
        self.highlights_off = !on;
    }

    pub fn recenter(&mut self) {
        self.entries.clear();
    }

    pub fn position_label(&self) -> &'static str {
        if self.entries.values().any(Option::is_some) {
            "Custom position"
        } else {
            "Top center"
        }
    }

    pub fn get(&self, display_key: &str) -> Option<PillAnchor> {
        match self.entries.get(display_key) {
            Some(anchor) => *anchor,
            None => self.entries.values().flatten().next().copied(),
        }
    }

    pub fn set(&mut self, display_key: impl Into<String>, anchor: PillAnchor) {
        self.entries.insert(display_key.into(), Some(anchor));
    }

    pub fn reset(&mut self, display_key: &str) {
        self.entries.insert(display_key.to_owned(), None);
    }
}

pub struct PillTiming;

impl PillTiming {
    pub const ORBIT_MS: u64 = 2700;
    pub const WIDTH_MS: u64 = 440;
    pub const HEIGHT_MS: u64 = 400;
    pub const MOVE_MS: u64 = 330;
    pub const APPEAR_MS: u64 = 370;
    pub const DRAW_TOOLS_POP_MS: u64 = 250;
    pub const DONE_DISMISS_MS: u64 = 1400;
    pub const DONE_HOLD_MS: u64 = 3000;
    pub const CURVE: [f32; 4] = [0.2, 0.82, 0.26, 1.0];
}

pub struct PillPaletteV3;

impl PillPaletteV3 {
    pub const CONIC_STOPS: [u32; 8] = [
        0xFC91CF, 0xE1ABFF, 0xAEB5FF, 0x6DDDD3, 0xD0EFFF, 0x9A9AFF, 0xEA91E4, 0xFFB493,
    ];
    pub const IDLE_EDGE_FROM: u32 = 0x746777;
    pub const IDLE_EDGE_TO: u32 = 0x68647C;
    pub const GLASS_COMPACT_FROM: u32 = 0x483744;
    pub const GLASS_COMPACT_TO: u32 = 0x2E2939;
    pub const GLASS_OPEN_FROM: u32 = 0x2C2431;
    pub const GLASS_OPEN_TO: u32 = 0x201F2B;
    pub const DONE_FROM: u32 = 0xBEEFF3;
    pub const DONE_MID: u32 = 0x67C4AE;
    pub const DONE_TO: u32 = 0x8783B8;
    pub const BLOCKED: u32 = 0xFF9089;
    pub const INK_STROKE: u32 = 0x73E3BD;
    pub const INK_WIDTH: f32 = 3.0;
    pub const INK_GLOW_WIDTH: f32 = 7.0;
    pub const RADIUS: f32 = 26.0;
    pub const BORDER_COMPACT: f32 = 1.0;
    pub const BORDER_OPEN: f32 = 2.0;
    pub const DRAW_BAR_BG: u32 = 0x242634;
    pub const DRAW_BAR_BORDER: u32 = 0x424452;
    pub const DRAW_BAR_RADIUS: f32 = 25.0;
    pub const DRAW_BAR_BOTTOM: f32 = 23.0;
    pub const HANDLE_INK: u32 = 0xBBB2C7;
    pub const INPUT_INK: u32 = 0xF2F2FA;
    pub const INPUT_PLACEHOLDER_COMPACT: u32 = 0xE4DCE7;
    pub const INPUT_PLACEHOLDER_OPEN: u32 = 0xB4B6C7;
    pub const ICON_INK: u32 = 0xF1E7F2;

    pub fn conic_hue(position: f32) -> u32 {
        let count = Self::CONIC_STOPS.len();
        let scaled = position.rem_euclid(1.0) * count as f32;
        let index = scaled.floor() as usize % count;
        let from = Self::CONIC_STOPS[index];
        let to = Self::CONIC_STOPS[(index + 1) % count];
        let t = scaled.fract();
        let mix_channel = |shift: u32| {
            let a = ((from >> shift) & 0xFF) as f32;
            let b = ((to >> shift) & 0xFF) as f32;
            ((a + (b - a) * t).round() as u32) << shift
        };
        mix_channel(16) | mix_channel(8) | mix_channel(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub fn from_canvas(point: (f32, f32), origin: (f32, f32), size: (f32, f32)) -> Self {
        Self {
            x: ((point.0 - origin.0) / size.0.max(1.0)).clamp(0.0, 1.0),
            y: ((point.1 - origin.1) / size.1.max(1.0)).clamp(0.0, 1.0),
        }
    }

    pub fn to_canvas(self, origin: (f32, f32), size: (f32, f32)) -> (f32, f32) {
        (origin.0 + self.x * size.0, origin.1 + self.y * size.1)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ink {
    pub strokes: Vec<Vec<Point>>,
    pub drawing: bool,
    scope: Option<String>,
}

impl Ink {
    const MAX_STROKES: usize = 64;
    const MAX_POINTS: usize = 512;
    const MIN_GAP: f32 = 0.002;

    pub fn scope_key(
        generation: Option<&str>,
        origin: (f32, f32),
        scale: f32,
        size: (f32, f32),
    ) -> String {
        format!(
            "{}|{:.0},{:.0}@{:.2}|{:.0}x{:.0}",
            generation.unwrap_or("none"),
            origin.0,
            origin.1,
            scale,
            size.0,
            size.1
        )
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn is_scoped(&self) -> bool {
        self.scope.is_some()
    }

    pub fn set_scope(&mut self, scope: Option<String>) -> bool {
        if self.scope == scope {
            return false;
        }
        self.scope = scope;
        self.strokes.clear();
        self.drawing = false;
        true
    }

    pub fn begin(&mut self, point: Point) {
        if self.strokes.len() >= Self::MAX_STROKES {
            self.strokes.remove(0);
        }
        self.strokes.push(vec![Point {
            x: point.x.clamp(0.0, 1.0),
            y: point.y.clamp(0.0, 1.0),
        }]);
        self.drawing = true;
    }

    pub fn extend(&mut self, point: Point) {
        if !self.drawing {
            return;
        }
        let Some(stroke) = self.strokes.last_mut() else {
            return;
        };
        if stroke.len() >= Self::MAX_POINTS {
            return;
        }
        let next = Point {
            x: point.x.clamp(0.0, 1.0),
            y: point.y.clamp(0.0, 1.0),
        };
        if let Some(prev) = stroke.last()
            && (next.x - prev.x).hypot(next.y - prev.y) < Self::MIN_GAP
        {
            return;
        }
        stroke.push(next);
    }

    pub fn end(&mut self) {
        self.drawing = false;
    }

    pub fn undo(&mut self) {
        self.strokes.pop();
        self.drawing = false;
    }

    pub fn clear(&mut self) {
        self.strokes.clear();
        self.drawing = false;
    }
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

#[cfg(test)]
mod tests;
