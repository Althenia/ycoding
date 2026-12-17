use serde_json::Value;
use std::time::{Duration, Instant};
use ycoding_client::voice_device::LiveVoiceEvent;

pub const ENTRY_LABEL: &str = "Live control";
pub const DOUBLE_ESCAPE: Duration = Duration::from_secs(1);
pub const MAX_INSTRUCTION: usize = 4096;

pub trait Listening {
    fn events(&self) -> async_channel::Receiver<LiveVoiceEvent>;
    fn end(&self);
}

impl Listening for crate::voice::LiveVoice {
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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Transcript {
    utterance: u64,
    stable: String,
    partial: String,
}

impl Transcript {
    pub fn observe(&mut self, event: &LiveVoiceEvent) -> Option<String> {
        match event {
            LiveVoiceEvent::Partial { utterance, text } if *utterance >= self.utterance => {
                self.utterance = *utterance;
                self.partial = bounded(text, MAX_INSTRUCTION);
                None
            }
            LiveVoiceEvent::Instruction { utterance, text } if *utterance >= self.utterance => {
                self.utterance = utterance + 1;
                self.partial.clear();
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
        }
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

#[cfg(test)]
mod tests;
