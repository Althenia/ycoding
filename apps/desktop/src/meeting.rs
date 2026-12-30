use crate::{
    application::new_id,
    view::safe_text,
    workspace::{
        INVALID_DATA, Workspace, WorkspaceError, location_request, session_scope,
        validate_directory, validate_session,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use ycoding_schema::meeting::meet_code;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Mode {
    Listen,
    Private,
    #[default]
    WhenAddressed,
    Active,
}

impl Mode {
    pub const ALL: [Self; 4] = [
        Self::Listen,
        Self::Private,
        Self::WhenAddressed,
        Self::Active,
    ];

    pub fn wire(self) -> &'static str {
        match self {
            Self::Listen => "listen",
            Self::Private => "private",
            Self::WhenAddressed => "when-addressed",
            Self::Active => "active",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Listen => "Listen",
            Self::Private => "Private",
            Self::WhenAddressed => "When addressed",
            Self::Active => "Active",
        }
    }
}

pub const VOICE_DISABLED_TOOLTIP: &str = "Voice is off. Set voice.enable to true and voice.<provider>.profile to an API-key profile in ycoding.json.";
pub const MEETING_DISABLED_TOOLTIP: &str = "Meeting capture is off. Set meeting.enable to true and meeting.<provider>.profile to an API-key profile in ycoding.json.";

#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
pub struct VoiceRoutes {
    #[serde(default)]
    pub choices: Vec<VoiceRouteChoice>,
    pub revision: Option<String>,
}

impl std::fmt::Debug for VoiceRoutes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceRoutes")
            .field("choices", &self.choices)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
pub struct VoiceRouteChoice {
    pub provider: String,
    pub label: String,
    pub model: String,
    pub token: String,
    pub selected: bool,
}

impl std::fmt::Debug for VoiceRouteChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceRouteChoice")
            .field("provider", &self.provider)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Capabilities {
    pub enabled: bool,
    pub configured: bool,
    pub providers: Vec<String>,
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
    pub default_profile: Option<String>,
    pub default_voice: Option<String>,
    pub setup_issue: Option<String>,
    #[serde(default)]
    pub voice_enabled: Option<bool>,
    #[serde(default)]
    pub voice_configured: Option<bool>,
    #[serde(default)]
    pub voice_provider: Option<String>,
    #[serde(default)]
    pub voice_profile: Option<String>,
    #[serde(default)]
    pub voice_setup_issue: Option<String>,
    #[serde(default)]
    pub voice_routes: Option<VoiceRoutes>,
}

impl Capabilities {
    pub fn meeting_ready(&self) -> bool {
        self.enabled && self.configured && self.setup_issue.is_none()
    }

    pub fn voice_ready(&self) -> bool {
        self.voice_enabled == Some(true)
            && self.voice_configured == Some(true)
            && self.voice_setup_issue.is_none()
            && self
                .voice_routes
                .as_ref()
                .is_none_or(|routes| !routes.choices.is_empty())
    }

    pub fn voice_cloud(&self) -> Option<crate::voice_audio::Cloud> {
        match self.voice_provider.as_deref() {
            Some("openai") => Some(crate::voice_audio::Cloud::OpenaiRealtime),
            Some("google") => Some(crate::voice_audio::Cloud::GeminiLive),
            _ => None,
        }
    }

    pub fn meeting_issue(&self) -> &str {
        self.setup_issue
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(MEETING_DISABLED_TOOLTIP)
    }

    pub fn voice_issue(&self) -> &str {
        self.voice_setup_issue
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(VOICE_DISABLED_TOOLTIP)
    }
}

pub(crate) fn sanitize_capabilities(mut caps: Capabilities) -> Capabilities {
    caps.setup_issue = caps
        .setup_issue
        .as_deref()
        .map(safe_status)
        .filter(|s| !s.is_empty());
    caps.default_model = caps.default_model.filter(|v| label(v));
    caps.default_profile = caps.default_profile.filter(|v| label(v));
    caps.default_voice = caps.default_voice.filter(|v| label(v));
    caps.voice_provider = caps
        .voice_provider
        .filter(|v| matches!(v.as_str(), "openai" | "google"));
    caps.voice_profile = caps.voice_profile.filter(|v| label(v));
    if let Some(routes) = &mut caps.voice_routes {
        caps.voice_profile = None;
        routes.choices.retain(|route| {
            matches!(route.provider.as_str(), "openai" | "google")
                && !route.label.trim().is_empty()
                && safe_text(&route.label) == route.label
                && !route.model.trim().is_empty()
                && safe_text(&route.model) == route.model
                && route.token.len() == 64
                && route
                    .token
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                && [&route.label, &route.model].iter().all(|value| {
                    !value
                        .as_bytes()
                        .windows(64)
                        .any(|part| part.iter().all(u8::is_ascii_hexdigit))
                })
        });
    }
    caps.voice_setup_issue = caps
        .voice_setup_issue
        .as_deref()
        .map(safe_status)
        .filter(|s| !s.is_empty());
    caps
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum CaptureState {
    Pending,
    Denied,
    Unavailable,
    Silent,
    Flowing,
    Paused,
    Lost,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureChoice {
    pub source: SourceKind,
    pub include_mic: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Room {
    pub capture_state: Option<CaptureState>,
    pub meeting_id: Option<String>,
    pub session_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    pub phase: String,
    pub mode: String,
    pub muted: bool,
    pub speaking_enabled: bool,
    pub speaking: bool,
    pub live_provider: Option<String>,
    pub live_model: Option<String>,
    pub live_profile: Option<String>,
    pub voice: Option<String>,
    pub revision: u64,
    pub reason: Option<String>,
    pub partial_transcript: Option<String>,
    pub partial_segment_id: Option<String>,
    pub partial_start_ms: Option<u64>,
    pub dropped_audio_ms: u64,
    pub latency_ms: Option<u64>,
    pub source: Option<String>,
    pub include_mic: Option<bool>,
}

impl Room {
    pub fn terminal(&self) -> bool {
        matches!(self.phase.as_str(), "left" | "denied" | "failed")
    }

    pub fn capture(&self) -> bool {
        self.meeting_id.is_some()
            && (self.capture_state.is_some()
                || self.mode == "listen" && self.live_provider.is_none())
    }

    pub fn capture_choice(&self) -> Option<CaptureChoice> {
        Some(CaptureChoice {
            source: self.reported_source()?,
            include_mic: self.include_mic?,
        })
    }

    fn reported_source(&self) -> Option<SourceKind> {
        SourceKind::ALL
            .into_iter()
            .find(|kind| Some(kind.wire()) == self.source.as_deref())
    }

    pub fn joinable(&self) -> bool {
        self.phase == "ready" && (!self.capture() || self.offered())
    }

    pub fn offered(&self) -> bool {
        self.phase == "ready"
            && self.capture_choice().is_some()
            && matches!(
                self.capture_state,
                Some(CaptureState::Pending | CaptureState::Denied | CaptureState::Unavailable)
            )
    }

    pub fn permits(&self, action: Control) -> bool {
        if self.phase == "leaving" || !(self.active() || self.capture() && self.phase == "ready") {
            return false;
        }
        if self.live_translate_active()
            && matches!(
                action,
                Control::Mode(Mode::WhenAddressed | Mode::Active | Mode::Listen)
                    | Control::Speaking(true)
            )
        {
            return false;
        }
        if let Control::Capture(choice) = action {
            return self.offered()
                || self.capture()
                    && matches!(self.phase.as_str(), "listening" | "reconnecting")
                    && self.capture_choice().is_some_and(|prior| prior != choice);
        }
        if self.capture() {
            return match action {
                Control::Retry => {
                    self.disconnected()
                        || self.offered()
                            && matches!(
                                self.capture_state,
                                Some(CaptureState::Denied | CaptureState::Unavailable)
                            )
                }
                Control::Pause | Control::Resume => {
                    !self.disconnected()
                        && (self.phase == "listening"
                            || self.phase == "ready" && self.capture_state.is_none())
                        && self.paused() == (action == Control::Resume)
                }
                _ => false,
            };
        }
        match action {
            Control::Pause | Control::Mute(false) => !self.paused(),
            Control::Resume => self.paused(),
            _ => true,
        }
    }

    pub fn active(&self) -> bool {
        matches!(
            self.phase.as_str(),
            "joining" | "waiting" | "listening" | "reconnecting" | "leaving"
        )
    }

    pub fn paused(&self) -> bool {
        if let Some(state) = self.capture_state {
            return state == CaptureState::Paused;
        }
        self.reason
            .as_deref()
            .is_some_and(|reason| reason.trim().eq_ignore_ascii_case("paused"))
    }

    pub fn disconnected(&self) -> bool {
        if self.phase == "reconnecting" {
            return true;
        }
        if let Some(state) = self.capture_state {
            return state == CaptureState::Lost;
        }
        let reason = self
            .reason
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        reason.contains("disconnect")
            || reason.contains("interrupted")
            || reason.contains("track lost")
    }

    pub fn live_partial(&self, notes: Option<&Notes>) -> Option<&str> {
        if let Some(id) = &self.partial_segment_id
            && notes.is_some_and(|notes| {
                self.meeting_id.as_deref() == Some(&notes.meeting_id)
                    && notes.segments.iter().any(|seg| seg.id == *id)
            })
        {
            return None;
        }
        if self.phase != "listening" || self.paused() || self.disconnected() {
            return None;
        }
        if self.capture() && self.capture_state != Some(CaptureState::Flowing) {
            return None;
        }
        self.partial_transcript
            .as_deref()
            .filter(|text| !text.trim().is_empty())
    }

    pub fn has_audio(&self, notes: Option<&Notes>, before_gap: Option<&str>) -> bool {
        if self.phase != "listening" || self.paused() || self.disconnected() {
            return false;
        }
        if self.capture() {
            return self.capture_state == Some(CaptureState::Flowing) && !self.muted;
        }
        self.live_partial(notes).is_some()
            || notes
                .filter(|notes| self.meeting_id.as_deref() == Some(notes.meeting_id.as_str()))
                .is_some_and(|notes| {
                    notes
                        .segments
                        .iter()
                        .rev()
                        .take_while(|seg| {
                            seg.source.as_deref() != Some("gap")
                                && before_gap != Some(seg.id.as_str())
                        })
                        .any(Segment::speech)
                })
    }

    pub fn capture_label(&self) -> String {
        let source = self
            .reported_source()
            .map_or("Source not reported", SourceKind::label);
        let mic = match self.include_mic {
            Some(true) => "Mic on",
            Some(false) => "Mic off",
            None => "Mic not reported",
        };
        format!("{source} · {mic}")
    }

    pub fn can_speak(&self) -> bool {
        !self.capture()
            && !self.live_translate_active()
            && self.phase == "listening"
            && self.speaking_enabled
            && !self.muted
            && !self.paused()
            && !self.disconnected()
            && matches!(self.mode.as_str(), "when-addressed" | "active")
            && !self.speaking
    }

    pub fn live_translate_active(&self) -> bool {
        self.live_provider.as_deref() == Some("google")
            && self.live_model.as_deref() == Some("gemini-4-live-translate")
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Segment {
    pub original_text: Option<String>,
    pub translated_text: Option<String>,
    pub target_language: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub id: String,
    pub text: String,
    pub source: Option<String>,
    pub start_ms: Option<u64>,
}

impl Segment {
    pub(crate) fn channels(&self, live_translate: bool) -> (Option<&str>, Option<&str>) {
        if !self.speech() {
            return (Some(&self.text), None);
        }
        let original = self
            .original_text
            .as_deref()
            .filter(|text| !text.trim().is_empty());
        let translated = self
            .translated_text
            .as_deref()
            .filter(|text| !text.trim().is_empty());
        if original.is_some() || translated.is_some() {
            return (original, translated);
        }
        let single_stream = match (self.provider.as_deref(), self.model.as_deref()) {
            (Some("google"), Some("gemini-4-live-translate")) => true,
            (None, None) => live_translate,
            _ => false,
        };
        if single_stream {
            (None, Some(&self.text))
        } else {
            (Some(&self.text), None)
        }
    }

    pub(crate) fn speech(&self) -> bool {
        matches!(
            self.source.as_deref(),
            Some("remote" | "microphone" | "system")
        ) && !self.text.trim().is_empty()
    }

    pub fn source_label(&self) -> &'static str {
        match self.source.as_deref() {
            Some("remote") => "Remote / Meet tab",
            Some("microphone") => "You / microphone",
            Some("chat") => "Google Meet chat",
            Some("system") => "System audio",
            Some("gap") => "Connection",
            _ => "Audio source not recorded",
        }
    }

    pub fn stamp(&self) -> String {
        self.start_ms.map_or_else(
            || "--:--".to_owned(),
            |time| format!("{:02}:{:02}", time / 60_000, (time / 1_000) % 60),
        )
    }

    pub fn matches(&self, query: &str) -> bool {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return true;
        }
        format!(
            "{} {} {} {}",
            self.text,
            self.source_label(),
            self.stamp(),
            self.id
        )
        .to_ascii_lowercase()
        .contains(&needle)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Finding {
    pub text: String,
    pub status: String,
    pub segment_ids: Vec<String>,
}

impl Finding {
    pub fn is_question(&self) -> bool {
        self.status.to_ascii_lowercase().contains("question")
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Notes {
    pub meeting_id: String,
    pub segments: Vec<Segment>,
    pub summary: Option<String>,
    pub plan: Option<String>,
    pub findings: Vec<Finding>,
    pub proposals: Vec<Finding>,
}

impl Notes {
    pub(crate) fn retain_channels(&mut self, previous: Option<&Notes>) {
        let Some(previous) = previous.filter(|prev| prev.meeting_id == self.meeting_id) else {
            return;
        };
        for segment in &mut self.segments {
            if segment.original_text.is_some()
                || segment.translated_text.is_some()
                || segment.target_language.is_some()
                || segment.provider.is_some()
                || segment.model.is_some()
            {
                continue;
            }
            if let Some(old) = previous
                .segments
                .iter()
                .find(|old| old.id == segment.id && old.source == segment.source)
            {
                segment.original_text.clone_from(&old.original_text);
                segment.translated_text.clone_from(&old.translated_text);
                segment.target_language.clone_from(&old.target_language);
                segment.provider.clone_from(&old.provider);
                segment.model.clone_from(&old.model);
            }
        }
    }

    pub fn has_recap_content(&self) -> bool {
        !self.segments.is_empty()
            || !self.findings.is_empty()
            || !self.proposals.is_empty()
            || self
                .summary
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            || self.plan.as_deref().is_some_and(|s| !s.trim().is_empty())
    }

    pub fn export_text(&self, title: &str, transcript: bool) -> String {
        let heading = if title.trim().is_empty() {
            "Meeting"
        } else {
            title.trim()
        };
        if transcript {
            if self.segments.is_empty() {
                return format!("{heading}\n\nNo speech captured.");
            }
            let lines = self
                .segments
                .iter()
                .map(|seg| format!("{}  {}  {}", seg.stamp(), seg.source_label(), seg.text))
                .collect::<Vec<_>>()
                .join("\n\n");
            return format!("{heading}\n\n{lines}");
        }
        let mut sections = vec![heading.to_owned()];
        sections.push(
            self.summary
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("No summary reported.")
                .to_owned(),
        );
        let decisions: Vec<_> = self
            .findings
            .iter()
            .filter(|item| !item.is_question())
            .collect();
        if !decisions.is_empty() {
            let items = decisions
                .into_iter()
                .map(|item| format!("- [{}] {}", item.status, item.text))
                .collect::<Vec<_>>()
                .join("\n");
            sections.push(format!("Decisions\n{items}"));
        }
        if !self.proposals.is_empty() {
            let items = self
                .proposals
                .iter()
                .map(|item| format!("- [{}] {}", item.status, item.text))
                .collect::<Vec<_>>()
                .join("\n");
            sections.push(format!("Next steps\n{items}"));
        }
        let questions: Vec<_> = self
            .findings
            .iter()
            .filter(|item| item.is_question())
            .collect();
        if !questions.is_empty() {
            let items = questions
                .into_iter()
                .map(|item| format!("- [{}] {}", item.status, item.text))
                .collect::<Vec<_>>()
                .join("\n");
            sections.push(format!("Open questions\n{items}"));
        }
        if let Some(plan) = self.plan.as_deref().filter(|s| !s.trim().is_empty()) {
            sections.push(format!("Plan\n{plan}"));
        }
        sections.join("\n\n")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    SystemAudio,
    MeetTab,
}

impl Default for SourceKind {
    fn default() -> Self {
        if cfg!(target_os = "macos") {
            Self::SystemAudio
        } else {
            Self::MeetTab
        }
    }
}

impl SourceKind {
    pub const ALL: [Self; 2] = [Self::SystemAudio, Self::MeetTab];

    pub fn wire(self) -> &'static str {
        match self {
            Self::SystemAudio => "system-audio",
            Self::MeetTab => "meet-tab",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SystemAudio => "System audio",
            Self::MeetTab => "Meet tab",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::SystemAudio => "Native system audio requires macOS 14.2 or newer.",
            Self::MeetTab => "Browser tab sharing via Chrome extension.",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "th")]
    Thai,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::English, Self::Thai];

    pub fn label(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::Thai => "Thai",
        }
    }
}

pub const PREFERENCES_LOAD_NOTICE: &str =
    "Could not read saved meeting preferences. Defaults are shown; saved data was not changed.";
pub const PREFERENCES_SAVE_NOTICE: &str =
    "Could not save meeting preferences on this device. Changes apply for this session only.";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preferences {
    #[serde(default)]
    pub source: SourceKind,
    #[serde(default)]
    pub include_mic: bool,
    #[serde(default)]
    pub language: Language,
    #[serde(default = "default_follow_live")]
    pub follow_live: bool,
}

fn default_follow_live() -> bool {
    true
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            source: SourceKind::default(),
            include_mic: false,
            language: Language::default(),
            follow_live: true,
        }
    }
}

impl Preferences {
    pub fn load(path: &Path) -> Result<Self, &'static str> {
        let Some(bytes) =
            crate::preferences::read_bounded(path).map_err(|()| PREFERENCES_LOAD_NOTICE)?
        else {
            return Ok(Self::default());
        };
        serde_json::from_slice(&bytes).map_err(|_| PREFERENCES_LOAD_NOTICE)
    }

    pub fn save(&self, path: &Path) -> Result<(), &'static str> {
        let mut bytes = serde_json::to_vec(self).map_err(|_| PREFERENCES_SAVE_NOTICE)?;
        bytes.push(b'\n');
        crate::preferences::write_atomic(path, &bytes, "meeting-preferences")
            .map_err(|()| PREFERENCES_SAVE_NOTICE)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Setup {
    pub agent: Option<String>,
    pub model: Option<crate::workspace::ModelChoice>,
    pub provider: Option<String>,
    pub live_model: String,
    pub profile: String,
    pub voice: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Control {
    Capture(CaptureChoice),
    Mute(bool),
    Pause,
    Resume,
    Retry,
    Interrupt,
    Mode(Mode),
    Speaking(bool),
}

impl Control {
    fn wire(self) -> &'static str {
        match self {
            Self::Capture(_) => "capture",
            Self::Mute(true) => "mute",
            Self::Mute(false) => "unmute",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Retry => "retry",
            Self::Interrupt => "interrupt",
            Self::Mode(_) => "mode",
            Self::Speaking(true) => "enable-speaking",
            Self::Speaking(false) => "disable-speaking",
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Join {
    pub url: String,
    pub speaking: bool,
    pub mode: Mode,
    pub source: Option<SourceKind>,
    pub include_mic: Option<bool>,
}

pub use ycoding_client::meeting::Recent;
mod engineering;
pub use engineering::{Engineering, Page as ReviewPage};

#[derive(Clone, PartialEq)]
pub enum Command {
    Load,
    Reload,
    Refresh,
    ListRecent(String),
    Page(ReviewPage),
    Revise(Value),
    ClearPreview,
    OpenRecent(Recent),
    Rename {
        id: String,
        title: String,
    },
    Start(Box<Setup>, Option<Join>),
    StartCapture(CaptureChoice),
    SwitchAgent(String),
    Join(Join),
    Control(Control),
    Prompt {
        text: String,
        include_transcript: bool,
    },
    Speak(String),
    Leave,
}

impl Command {
    pub fn from_home(
        link: &str,
        prefs: &Preferences,
        mode: Mode,
        speaking: bool,
    ) -> Result<Self, &'static str> {
        let link = link.trim();
        if link.is_empty() {
            return Ok(Self::StartCapture(CaptureChoice {
                source: prefs.source,
                include_mic: prefs.include_mic,
            }));
        }
        let url = meet_url(link)
            .ok_or("Enter a valid Google Meet link (meet.google.com/xxx-xxxx-xxx) or code.")?;
        Ok(Self::Start(
            Box::default(),
            Some(Join {
                url,
                speaking,
                mode,
                source: Some(prefs.source),
                include_mic: Some(prefs.include_mic),
            }),
        ))
    }

    pub(crate) fn preview(&self) -> bool {
        matches!(self, Self::Revise(input) if input["preview"] == true && matches!(input["action"].as_str(),Some("frame"|"clip")))
    }

    pub fn history(&self) -> bool {
        matches!(
            self,
            Self::ListRecent(_)
                | Self::OpenRecent(_)
                | Self::Page(_)
                | Self::Revise(_)
                | Self::ClearPreview
                | Self::Rename { .. }
        )
    }

    pub fn writes(&self) -> bool {
        !matches!(
            self,
            Self::Load
                | Self::Reload
                | Self::Refresh
                | Self::ListRecent(_)
                | Self::OpenRecent(_)
                | Self::Page(_)
                | Self::ClearPreview
        )
    }
}

#[derive(Clone, PartialEq)]
pub struct Request {
    pub revision: u64,
    pub directory: String,
    pub id: Option<String>,
    pub epoch: u64,
    pub command: Command,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Meeting")
            .field("revision", &self.revision)
            .field("mutation", &self.command.writes())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub directory: String,
    pub connection: Option<u64>,
    pub capabilities_revision: Option<u64>,
    pub capabilities: Option<Capabilities>,
    pub room: Option<Room>,
    pub notes: Option<Arc<Notes>>,
    pub recents: Vec<Recent>,
    pub engineering: Engineering,
    pub selected_recent: Option<Recent>,
    pub recent_notes: Option<Arc<Notes>>,
    pub read_issue: Option<String>,
    pub notice: Option<String>,
    pub pending_agent: Option<String>,
    pub busy: bool,
    pub reading: bool,
    pub epoch: u64,
}

impl View {
    pub fn id(&self) -> Option<&str> {
        self.room.as_ref()?.meeting_id.as_deref()
    }

    pub fn session(&self) -> Option<&str> {
        self.pending_agent
            .is_none()
            .then_some(self.room.as_ref()?.session_id.as_deref()?)
    }

    pub fn current(&self, revision: Option<u64>) -> bool {
        revision.is_some() && self.connection == revision && !self.busy
    }

    pub(crate) fn private_ready(&self, revision: Option<u64>, selected: Option<&str>) -> bool {
        revision.is_some()
            && self.connection == revision
            && selected.is_some()
            && self.session() == selected
    }

    pub(crate) fn speech_ready(&self, revision: Option<u64>, selected: Option<&str>) -> bool {
        self.current(revision)
            && self.private_ready(revision, selected)
            && self.room.as_ref().is_some_and(Room::can_speak)
    }

    pub fn has_evidence(&self) -> bool {
        self.notes
            .as_ref()
            .is_some_and(|notes| !notes.segments.is_empty() || notes.has_recap_content())
    }

    pub fn can_join(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|c| c.enabled && c.configured)
            && self.room.as_ref().is_some_and(Room::joinable)
            && self.session().is_some()
    }

    pub(crate) fn disconnected(&mut self) {
        self.connection = None;
        self.engineering.revision = None;
        self.engineering.preview = None;
        self.engineering.reload = None;
        if self.engineering.pending.take().is_some() {
            self.engineering.issue =
                Some("Action not confirmed. Refresh before deciding what to do next.".into());
        }
        self.reading = false;
        if self.busy {
            self.notice = Some(
                "Meeting action not confirmed. Check the participant before acting again.".into(),
            );
        }
        self.busy = false;
        self.epoch = self.epoch.wrapping_add(1);
    }

    pub(crate) fn begin(&mut self, r: &Request) -> bool {
        let history_op = r.command.history();
        let preview = matches!(self.engineering.pending.as_deref(), Some("frame" | "clip"));
        if matches!(r.command, Command::ClearPreview) {
            if self.epoch != r.epoch
                || self.directory != r.directory
                || self.connection != Some(r.revision)
                || (!preview && self.engineering.preview.is_none())
            {
                return false;
            }
            self.engineering.preview = None;
            if preview {
                self.epoch = self.epoch.wrapping_add(1);
                self.engineering.pending = None;
                self.busy = false;
                self.reading = false;
            }
            return true;
        }
        let safety = matches!(
            r.command,
            Command::Leave
                | Command::Control(
                    Control::Interrupt
                        | Control::Pause
                        | Control::Mute(true)
                        | Control::Speaking(false)
                )
        );
        let preempt = self.engineering.pending.is_some() && safety;
        let navigate = preview
            && matches!(
                r.command,
                Command::Page(_) | Command::ListRecent(_) | Command::OpenRecent(_)
            );
        let cancelling = preempt
            || navigate
            || (self.engineering.pending.as_deref() == Some("analyze")
                && matches!(&r.command,Command::Revise(body) if body["action"]=="cancel"));
        if self.busy && !cancelling
            || r.epoch != self.epoch
            || (!history_op
                && r.directory == self.directory
                && if matches!(r.command, Command::Reload) {
                    r.id.is_some()
                } else {
                    r.id.as_deref() != self.id()
                })
            || validate_directory(&r.directory).is_err()
        {
            return false;
        }
        if r.directory != self.directory {
            if r.id.is_some()
                || !matches!(
                    r.command,
                    Command::Load | Command::Reload | Command::ListRecent(_)
                )
                || self
                    .room
                    .as_ref()
                    .is_some_and(|room| room.active() || room.offered())
            {
                return false;
            }
            *self = Self {
                directory: r.directory.clone(),
                epoch: self.epoch,
                ..Default::default()
            };
        }
        if r.command.writes() && (self.connection != Some(r.revision) || self.busy && !cancelling) {
            return false;
        }
        let valid = match &r.command {
            Command::Load | Command::Reload | Command::Refresh | Command::ListRecent(_) => {
                !self.reading
            }
            Command::ClearPreview => false,
            Command::Page(page) => {
                !self.reading
                    && self.engineering.enabled
                    && page.search.encode_utf16().count() <= 256
            }
            Command::Revise(body) => {
                !self.reading
                    && self
                        .engineering
                        .allows(body, r.revision, self.room.as_ref())
            }
            Command::OpenRecent(item) => !self.reading && !item.meeting_id.trim().is_empty(),
            Command::Rename { id, title } => {
                !id.trim().is_empty()
                    && !title.trim().is_empty()
                    && title.trim().encode_utf16().count() <= 256
            }
            Command::StartCapture(_) => {
                self.room.as_ref().is_none_or(Room::terminal)
                    && self
                        .capabilities
                        .as_ref()
                        .is_some_and(Capabilities::meeting_ready)
            }
            Command::Start(s, join) => {
                self.room.as_ref().is_none_or(Room::terminal)
                    && self.capabilities.as_ref().is_some_and(|caps| {
                        caps.enabled
                            && join.as_ref().is_none_or(|join| {
                                let model = if s.live_model.is_empty() {
                                    caps.default_model.as_deref()
                                } else {
                                    Some(s.live_model.as_str())
                                };
                                caps.configured
                                    && meet_url(&join.url).is_some()
                                    && (model != Some("gemini-4-live-translate")
                                        || (join.mode == Mode::Private && !join.speaking))
                            })
                            && s.provider.as_ref().is_none_or(|p| {
                                matches!(p.as_str(), "openai" | "google")
                                    && caps.providers.contains(p)
                            })
                    })
                    && [&s.live_model, &s.profile, &s.voice]
                        .into_iter()
                        .all(|value| label(value))
            }
            Command::SwitchAgent(agent) => self.pending_agent.as_ref() == Some(agent),
            Command::Join(join) => {
                meet_url(&join.url).is_some()
                    && self.can_join()
                    && (self
                        .room
                        .as_ref()
                        .is_none_or(|room| !room.live_translate_active())
                        || (join.mode == Mode::Private && !join.speaking))
            }
            Command::Control(action) => {
                self.room.as_ref().is_some_and(|room| room.permits(*action))
            }
            Command::Prompt { text, .. } => {
                let trimmed = text.trim();
                !trimmed.is_empty()
                    && trimmed.encode_utf16().count() <= 16_384
                    && safe_text(trimmed) == trimmed
                    && self.room.as_ref().is_some_and(|room| {
                        !room.capture() && (room.active() || room.phase == "ready")
                    })
            }
            Command::Speak(text) => {
                reviewable(text) && self.speech_ready(Some(r.revision), self.session())
            }
            Command::Leave => self
                .room
                .as_ref()
                .is_some_and(|room| room.active() || room.phase == "ready"),
        };
        if !valid {
            return false;
        }
        if navigate {
            self.epoch = self.epoch.wrapping_add(1);
        }
        if preempt {
            self.engineering.pending = None;
            self.engineering.revision = None;
            self.engineering.reload = Some(self.engineering.page.clone());
        }
        if safety || r.command.writes() {
            self.engineering.preview = None;
        }
        if history_op {
            self.engineering.began(&r.command);
        }
        self.busy = r.command.writes();
        if self.busy {
            self.epoch = self.epoch.wrapping_add(1);
            self.notice = None;
            match &r.command {
                Command::Start(setup, _) => self.pending_agent.clone_from(&setup.agent),
                Command::StartCapture(_) => self.pending_agent = None,
                _ => {}
            }
        }
        self.reading = !self.busy;
        true
    }

    pub(crate) fn settle(&mut self, reply: Reply) -> Option<Settled> {
        if self.epoch != reply.epoch || self.directory != reply.directory {
            return None;
        }
        self.reading = false;
        self.busy = false;
        if let Some(caps) = reply.capabilities {
            self.capabilities = Some(caps);
        }
        if !reply.matching {
            self.engineering = Engineering::default();
        } else {
            self.engineering.enabled = true;
        }
        if reply.history_only {
            self.engineering.pending = None;
            match reply.result {
                Ok(_) => {
                    self.connection = Some(reply.revision);
                    if let Some(update) = reply.engineering {
                        self.engineering_update(update, reply.revision);
                    }
                    if let Some(recents) = reply.recents {
                        self.recents = recents;
                        self.read_issue = None;
                    }
                    if let Some((item, mut notes)) = reply.reopened {
                        notes.retain_channels(self.recent_notes.as_deref());
                        self.selected_recent = Some(item);
                        self.recent_notes = Some(Arc::new(notes));
                        self.read_issue = None;
                    }
                    if let Some(renamed) = reply.renamed {
                        if reply.matching {
                            self.engineering.renamed(&renamed);
                        }
                        if let Some(entry) = self
                            .recents
                            .iter_mut()
                            .find(|r| r.meeting_id == renamed.meeting_id)
                        {
                            *entry = renamed.clone();
                        }
                        if self
                            .selected_recent
                            .as_ref()
                            .is_some_and(|r| r.meeting_id == renamed.meeting_id)
                        {
                            self.selected_recent = Some(renamed.clone());
                        }
                        if let Some(room) = self.room.as_mut()
                            && room.meeting_id.as_deref() == Some(renamed.meeting_id.as_str())
                        {
                            room.title = Some(renamed.title);
                        }
                        self.notice = None;
                    }
                }
                Err(error) => {
                    if reply.matching {
                        self.engineering.issue = Some(safe_text(&error.to_string()));
                        self.engineering.revision = None;
                    }
                    if reply.write {
                        self.notice = Some(error.to_string());
                    } else {
                        self.read_issue = Some(error.to_string());
                    }
                }
            }
            return None;
        }
        let room = match reply.result {
            Ok(room) => room,
            Err(error) => {
                if reply.write {
                    self.notice = Some(error.to_string());
                    if !matches!(
                        error,
                        WorkspaceError::NotConfirmed(_) | WorkspaceError::Reported(_)
                    ) && self.room.is_none()
                    {
                        self.pending_agent = None;
                    }
                } else {
                    self.read_issue = Some(error.to_string());
                }
                self.disconnected();
                return None;
            }
        };
        let room_changed = self.id().is_some()
            && !reply.started
            && (self.id() != room.meeting_id.as_deref()
                || self.room.as_ref().is_some_and(|prior| {
                    room.revision < prior.revision || room.session_id != prior.session_id
                }));
        if room_changed {
            if !reply.reloaded {
                self.read_issue = Some("Meeting changed. Refresh to verify its Session.".into());
                self.disconnected();
                return None;
            }
            self.pending_agent = None;
            self.notes = None;
            self.epoch = self.epoch.wrapping_add(1);
        }
        if !reply.write
            && self.room.as_ref().is_some_and(|prior| {
                prior.can_speak() && (!room.can_speak() || prior.mode != room.mode)
                    || prior.capture_state != room.capture_state
                    || prior.capture() && prior.capture_choice() != room.capture_choice()
            })
        {
            self.epoch = self.epoch.wrapping_add(1);
        }
        if self.id() != room.meeting_id.as_deref() {
            self.notes = None;
            self.selected_recent = None;
            self.recent_notes = None;
        }
        self.connection = Some(reply.revision);
        self.read_issue = reply.notes_issue;
        if let Some(mut notes) = reply.notes {
            notes.retain_channels(self.notes.as_deref());
            self.notes = Some(Arc::new(notes));
        }
        if reply.switched {
            self.pending_agent = None;
        }
        if let Some(error) = reply.agent_error {
            self.notice = Some(format!("Agent not confirmed: {error}"));
        }
        if let Some(id) = room.meeting_id.as_deref()
            && room.terminal()
            && self
                .selected_recent
                .as_ref()
                .is_none_or(|item| item.meeting_id == id)
        {
            let recent = self.recents.iter().find(|item| item.meeting_id == id);
            let selected = self
                .selected_recent
                .as_ref()
                .filter(|item| item.meeting_id == id);
            let is_terminal = |status: &str| matches!(status, "stopped" | "error");
            let mut item = selected
                .filter(|item| is_terminal(&item.status))
                .or_else(|| recent.filter(|item| is_terminal(&item.status)))
                .or(selected)
                .or(recent)
                .cloned()
                .unwrap_or_default();
            item.meeting_id = id.to_owned();
            if item.session_id.is_none() {
                item.session_id.clone_from(&room.session_id);
            }
            if item.title.is_empty()
                && let Some(title) = &room.title
            {
                item.title.clone_from(title);
            }
            if item.title.is_empty() {
                item.title = "Meeting".into();
            }
            if !is_terminal(&item.status) {
                item.status = if room.phase == "failed" {
                    "error"
                } else {
                    "stopped"
                }
                .into();
            }
            self.selected_recent = Some(item);
            if room.capture()
                || self
                    .recent_notes
                    .as_ref()
                    .is_none_or(|n| n.meeting_id != id)
            {
                self.recent_notes.clone_from(&self.notes);
            }
        }
        self.room = room.meeting_id.is_some().then_some(room);
        Some(Settled {
            session: self.session().map(String::from),
            join: reply.join.filter(|_| self.can_join()).map(|join| Request {
                revision: reply.revision,
                directory: reply.directory,
                id: self.id().map(String::from),
                epoch: self.epoch,
                command: Command::Join(join),
            }),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub title: Option<String>,
    pub status: String,
    pub capturing: bool,
    pub meet: Option<String>,
    pub route: Option<String>,
    pub lines: Vec<(String, String)>,
    pub error: Option<String>,
}

const CARD_LINES: usize = 3;

pub fn card(tool: &str, structured: &str) -> Option<Card> {
    if tool != "meeting" {
        return None;
    }
    let result = serde_json::from_str::<Value>(structured).ok()?;
    let meeting = result.get("meeting")?;
    let status = safe_text(meeting.get("status")?.as_str()?);
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(safe_text)
            .filter(|text| !text.is_empty())
    };
    let transcription = &result["config"]["transcription"];
    let route = match (
        text(transcription.get("provider")),
        text(transcription.get("model")),
    ) {
        (Some(provider), Some(model)) => Some(format!("{provider} · {model}")),
        (provider, model) => provider.or(model),
    };
    let segments = result["segments"].as_array().map_or(&[][..], Vec::as_slice);
    let lines = segments
        .iter()
        .skip(segments.len().saturating_sub(CARD_LINES))
        .filter_map(|segment| {
            let words = text(segment.get("text"))?;
            let source = match segment.get("source").and_then(Value::as_str) {
                Some("microphone") => "You",
                _ => "Meet",
            };
            Some((source.to_owned(), words))
        })
        .collect();
    Some(Card {
        title: text(meeting.get("title")),
        capturing: status != "stopped"
            && result["audio"]["sources"]["remote"].as_str() == Some("capturing"),
        status,
        meet: text(result.get("meet")),
        route,
        lines,
        error: text(result["audio"].get("error")),
    })
}

pub fn meet_url(input: &str) -> Option<String> {
    let input = input.trim();
    if let Some(code) = meet_code(input) {
        return Some(format!("https://meet.google.com/{code}"));
    }
    let url = url::Url::parse(input).ok()?;
    if url.scheme() != "https"
        || url.host_str()? != "meet.google.com"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let normalized = format!("https://meet.google.com/{}", url.path().trim_matches('/'));
    meet_code(&normalized)?;
    Some(normalized)
}

pub fn reviewable(text: &str) -> bool {
    !text.trim().is_empty() && text.encode_utf16().count() <= 2000 && safe_text(text) == text
}

pub fn label(text: &str) -> bool {
    let text = text.trim();
    !text.contains(['@', '/', ':', '=', '\n', '\r'])
        && !text.starts_with("sk-")
        && !text.starts_with("AIza")
        && safe_text(text) == text
}

pub(crate) fn safe_status(text: &str) -> String {
    let safe = safe_text(text);
    safe.split_whitespace()
        .take(100)
        .map(|part| {
            if part.contains("://")
                || part.contains('@')
                || part.contains("sk-")
                || part.contains("AIza")
            {
                "[private]"
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(512)
        .collect()
}

#[derive(Default)]
pub(crate) struct Attempts {
    last: Option<(Request, String)>,
    pub(crate) preview: Option<crate::runtime::AbortHandle>,
}

impl Attempts {
    pub(crate) fn identify(&mut self, request: &Request) -> Result<Option<String>, WorkspaceError> {
        if !request.command.writes() || matches!(request.command, Command::SwitchAgent(_)) {
            return Ok(None);
        }
        if let Some((prev, id)) = &self.last
            && prev.directory == request.directory
            && prev.id == request.id
            && prev.command == request.command
        {
            return Ok(Some(id.clone()));
        }
        let id = new_id("meeting-")?;
        self.last = Some((request.clone(), id.clone()));
        Ok(Some(id))
    }
    pub(crate) fn finish(&mut self, reply: &Reply) {
        if reply.write
            && !matches!(
                reply.result,
                Err(WorkspaceError::NotConfirmed(_) | WorkspaceError::Reported(_))
            )
        {
            self.last = None;
        }
    }
}

pub(crate) struct Settled {
    pub session: Option<String>,
    pub join: Option<Request>,
}

pub(crate) struct Reply {
    pub revision: u64,
    pub(crate) directory: String,
    pub(crate) epoch: u64,
    write: bool,
    started: bool,
    reloaded: bool,
    history_only: bool,
    matching: bool,
    engineering: Option<engineering::Update>,
    join: Option<Join>,
    switched: bool,
    agent_error: Option<String>,
    capabilities: Option<Capabilities>,
    result: Result<Room, WorkspaceError>,
    notes: Option<Notes>,
    notes_issue: Option<String>,
    recents: Option<Vec<Recent>>,
    reopened: Option<(Recent, Notes)>,
    renamed: Option<Recent>,
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, WorkspaceError> {
    serde_json::from_value(value).map_err(|_| INVALID_DATA)
}

pub(crate) async fn execute(
    workspace: &Workspace,
    request: Request,
    prior: Option<Room>,
    id: Option<String>,
) -> Reply {
    let mut reply = Reply {
        revision: request.revision,
        directory: request.directory.clone(),
        epoch: request
            .epoch
            .wrapping_add(u64::from(request.command.writes())),
        write: request.command.writes(),
        started: matches!(
            request.command,
            Command::Start(..) | Command::StartCapture(_)
        ),
        reloaded: matches!(request.command, Command::Reload),
        history_only: request.command.history(),
        matching: false,
        engineering: None,
        join: None,
        switched: false,
        agent_error: None,
        capabilities: None,
        result: Err(INVALID_DATA),
        notes: None,
        notes_issue: None,
        recents: None,
        reopened: None,
        renamed: None,
    };
    reply.result = perform(workspace, request, prior, id, &mut reply).await;
    reply
}

fn capabilities_body(query: Value, matching: bool) -> Value {
    let mut body = json!({"query": query});
    if matching {
        body["include_voice_routes"] = json!(true);
    }
    body
}

fn transcript_body(mut body: Value, matching: bool) -> Value {
    if matching {
        body["include_transcript_channels"] = json!(true);
    }
    body
}

fn decode_capabilities(value: Value, matching: bool) -> Result<Capabilities, WorkspaceError> {
    let mut caps: Capabilities = decode(value)?;
    if !matching {
        caps.voice_routes = None;
    }
    Ok(sanitize_capabilities(caps))
}

pub(crate) async fn load_capabilities(
    workspace: &Workspace,
    directory: Option<&str>,
) -> Result<Capabilities, WorkspaceError> {
    let lease = workspace.lease(None, false)?;
    let (scope, query) = match directory.filter(|d| !d.trim().is_empty()) {
        Some(dir) => location_request(dir, None),
        None => (crate::workspace::machine(), json!({})),
    };
    let matching = lease.client.has_matching_contract();
    let value = workspace
        .read(
            &lease,
            "meeting.capabilities",
            scope,
            capabilities_body(query, matching),
        )
        .await?;
    decode_capabilities(value, matching)
}

fn sanitize_notes(notes: &mut Notes) {
    let mut seen = std::collections::HashSet::new();
    notes
        .segments
        .retain(|segment| seen.insert(segment.id.clone()));
    for segment in &mut notes.segments {
        segment.text = safe_text(&segment.text);
        segment.original_text = segment.original_text.as_deref().map(safe_text);
        segment.translated_text = segment.translated_text.as_deref().map(safe_text);
        segment.target_language = segment.target_language.take().filter(|value| label(value));
        segment.provider = segment.provider.take().filter(|value| label(value));
        segment.model = segment.model.take().filter(|value| label(value));
        segment.source = segment.source.as_deref().map(safe_status);
    }
    for item in notes.findings.iter_mut().chain(&mut notes.proposals) {
        item.text = safe_text(&item.text);
        item.status = safe_text(&item.status);
    }
    notes.summary = notes.summary.as_deref().map(safe_text);
    notes.plan = notes.plan.as_deref().map(safe_text);
}

async fn perform(
    workspace: &Workspace,
    request: Request,
    prior: Option<Room>,
    id: Option<String>,
    reply: &mut Reply,
) -> Result<Room, WorkspaceError> {
    let lease = workspace.lease(Some(request.revision), reply.write)?;
    let (scope, query) = location_request(&request.directory, None);
    let mut body = json!({"query":query});
    reply.matching = lease.client.has_matching_contract();
    if reply.history_only {
        let page = match &request.command {
            Command::ListRecent(search) if reply.matching => Some(ReviewPage {
                search: search.clone(),
                ..Default::default()
            }),
            Command::OpenRecent(item) if reply.matching => {
                Some(ReviewPage::meeting(&item.meeting_id))
            }
            Command::Page(page) if reply.matching => Some(page.clone()),
            Command::Revise(input) if reply.matching => {
                let mut change = input.clone();
                if !change.is_object() {
                    return Err(WorkspaceError::NotSent("Select a Meeting action."));
                }
                change["query"] = query;
                change["request_id"] =
                    json!(id.ok_or(WorkspaceError::NotSent("Missing Meeting request ID."))?);
                if request.command.preview() {
                    let raw = workspace
                        .call_domain(
                            &lease,
                            "meeting.revise",
                            scope,
                            crate::workspace::to_domain(change),
                            true,
                        )
                        .await?;
                    let preview = ycoding_client::meeting::Preview::from_domain(raw, input)
                        .map_err(WorkspaceError::Read)?;
                    reply.engineering = Some(engineering::Update::Preview(preview));
                    return Ok(prior.unwrap_or_default());
                }
                let value = workspace
                    .mutate(&lease, "meeting.revise", scope, change)
                    .await?;
                reply.engineering = Some(engineering::Update::changed(input, value)?);
                return Ok(prior.unwrap_or_default());
            }
            Command::Page(_) | Command::Revise(_) => {
                return Err(WorkspaceError::NotSent(
                    "Update the runtime to review engineering evidence.",
                ));
            }
            _ => None,
        };
        if let Some(page) = page {
            let data = workspace
                .read(&lease, "meeting.review", scope.clone(), page.body(query))
                .await?;
            let result = page.decode(data)?;
            reply.engineering = Some(engineering::Update::Page(page, Arc::new(result)));
            if !matches!(request.command, Command::OpenRecent(_)) {
                return Ok(prior.unwrap_or_default());
            }
        }
        match request.command {
            Command::ListRecent(search) => {
                if !search.trim().is_empty() {
                    body["search"] = json!(search.trim());
                }
                body["limit"] = json!(50);
                let mut list: Vec<Recent> =
                    decode(workspace.read(&lease, "meeting.list", scope, body).await?)?;
                for item in &mut list {
                    item.title = safe_text(&item.title);
                    item.status = safe_status(&item.status);
                }
                reply.recents = Some(list);
                return Ok(prior.unwrap_or_default());
            }
            Command::OpenRecent(item) => {
                body["meeting_id"] = json!(item.meeting_id);
                let matching = lease.client.has_matching_contract();
                let mut notes: Notes = decode(
                    workspace
                        .read(
                            &lease,
                            "meeting.intelligence",
                            scope,
                            transcript_body(body, matching),
                        )
                        .await?,
                )?;
                if notes.meeting_id != item.meeting_id {
                    return Err(INVALID_DATA);
                }
                sanitize_notes(&mut notes);
                reply.reopened = Some((item, notes));
                return Ok(prior.unwrap_or_default());
            }
            Command::Rename {
                id: target_id,
                title,
            } => {
                body["meeting_id"] = json!(target_id);
                body["title"] = json!(title.trim());
                if let Some(req_id) = id {
                    body["request_id"] = json!(req_id);
                }
                let mut updated: Recent = decode(
                    workspace
                        .mutate(&lease, "meeting.rename", scope, body)
                        .await?,
                )?;
                updated.title = safe_text(&updated.title);
                updated.status = safe_status(&updated.status);
                reply.renamed = Some(updated);
                return Ok(prior.unwrap_or_default());
            }
            _ => unreachable!(),
        }
    }
    if matches!(request.command, Command::Load | Command::Reload) {
        workspace
            .admit_directory(&lease, &request.directory)
            .await?;
        let matching = lease.client.has_matching_contract();
        let value = workspace
            .read(
                &lease,
                "meeting.capabilities",
                scope.clone(),
                capabilities_body(query.clone(), matching),
            )
            .await?;
        let caps = decode_capabilities(value, matching)?;
        let enabled = caps.enabled;
        reply.capabilities = Some(caps);
        if !enabled {
            return Ok(Room::default());
        }
    }
    let mut switch = None;
    if let Some(id) = request.id.as_ref().filter(|_| !reply.started) {
        body["meeting_id"] = json!(id);
    }
    if let Some(id) = id {
        body["request_id"] = json!(id);
    }
    let matching = lease.client.has_matching_contract();
    let offer = match &request.command {
        Command::StartCapture(choice) | Command::Control(Control::Capture(choice)) => Some(*choice),
        _ => None,
    };
    if !matching
        && (offer.is_some()
            || matches!(request.command, Command::Control(Control::Retry))
                && prior
                    .as_ref()
                    .is_some_and(|room| room.capture() && room.capture_choice().is_some()))
    {
        return Err(WorkspaceError::NotSent(
            "Update the runtime before requesting local audio sharing.",
        ));
    }
    if let Some(choice) = offer {
        body["capture_source"] = json!(choice.source.wire());
        body["include_mic"] = json!(choice.include_mic);
    }
    let name = match &request.command {
        Command::Load | Command::Reload | Command::Refresh => {
            body = transcript_body(body, matching);
            "meeting.snapshot"
        }
        Command::StartCapture(_) => "meeting.start",
        Command::Start(setup, join) => {
            reply.join.clone_from(join);
            switch = setup.agent.as_ref();
            if let Some(model) = &setup.model {
                body["engineering_model"] = json!(model);
            }
            if let Some(provider) = &setup.provider {
                body["live_provider"] = json!(provider);
            }
            for (key, text) in [
                ("live_model", &setup.live_model),
                ("live_profile", &setup.profile),
                ("voice", &setup.voice),
            ] {
                if !text.trim().is_empty() {
                    body[key] = json!(text.trim());
                }
            }
            "meeting.start"
        }
        Command::Join(join) => {
            body["meet"] = json!(meet_url(&join.url).ok_or(INVALID_DATA)?);
            body["speaking_enabled"] = json!(join.speaking);
            body["mode"] = json!(join.mode.wire());
            if let Some(source) = join.source {
                body["source"] = json!(source.wire());
            }
            if let Some(include_mic) = join.include_mic {
                body["include_mic"] = json!(include_mic);
            }
            "meeting.join"
        }
        Command::Control(action) => {
            body["action"] = json!(action.wire());
            if let Control::Mode(mode) = action {
                body["mode"] = json!(mode.wire());
            }
            "meeting.control"
        }
        Command::Prompt {
            text,
            include_transcript,
        } => {
            body["text"] = json!(text.trim());
            body["include_transcript"] = json!(*include_transcript);
            "meeting.prompt"
        }
        Command::Speak(text) => {
            body["text"] = json!(text);
            body["reviewed"] = json!(true);
            "meeting.speak"
        }
        Command::Leave => "meeting.leave",
        Command::SwitchAgent(agent) => {
            switch = Some(agent);
            "session.switchAgent"
        }
        Command::ListRecent(_)
        | Command::OpenRecent(_)
        | Command::Page(_)
        | Command::Revise(_)
        | Command::ClearPreview
        | Command::Rename { .. } => {
            unreachable!("history-only commands return before room dispatch")
        }
    };
    let mut room: Room = if name == "session.switchAgent" {
        prior.clone().ok_or(INVALID_DATA)?
    } else if reply.write {
        decode(workspace.mutate(&lease, name, scope.clone(), body).await?)?
    } else {
        decode(workspace.read(&lease, name, scope.clone(), body).await?)?
    };
    let requested = match request.command {
        Command::Control(Control::Retry) => prior
            .as_ref()
            .filter(|previous| previous.capture())
            .and_then(Room::capture_choice),
        _ => offer,
    };
    if requested.is_some_and(|choice| room.capture_choice() != Some(choice) || !room.offered()) {
        return Err(WorkspaceError::NotConfirmed(
            "The runtime did not confirm the requested audio source.",
        ));
    }
    if reply.reloaded
        && let Some(previous) = prior.filter(|previous| {
            previous.capture()
                && (room.meeting_id.is_none()
                    || room.terminal() && room.meeting_id != previous.meeting_id)
        })
    {
        room = previous;
        room.phase = "left".into();
        room.capture_state = None;
        room.muted = false;
        room.reason = None;
    }
    room.reason = room.reason.as_deref().map(safe_status);
    room.partial_transcript = room.partial_transcript.as_deref().map(safe_text);
    room.live_profile = room.live_profile.filter(|s| label(s));
    room.live_provider = room.live_provider.filter(|s| label(s));
    room.live_model = room.live_model.filter(|s| label(s));
    room.voice = room.voice.filter(|s| label(s));
    room.source = room
        .source
        .filter(|s| matches!(s.as_str(), "meet-tab" | "system-audio"));
    let Some(id) = &room.meeting_id else {
        if reply.write || request.id.is_some() {
            return Err(INVALID_DATA);
        }
        return Ok(Room::default());
    };
    if !reply.started && request.id.as_ref().is_some_and(|expected| expected != id) {
        return Err(INVALID_DATA);
    }
    let session = room.session_id.as_deref().ok_or(INVALID_DATA)?;
    validate_session(session)?;
    if let Some(agent) = switch {
        match workspace
            .mutate(
                &lease,
                "session.switchAgent",
                session_scope(session),
                json!({"params":{"sessionID":session},"payload":{"agent":agent}}),
            )
            .await
        {
            Ok(_) => reply.switched = true,
            Err(error) => reply.agent_error = Some(error.to_string()),
        }
    }
    if !reply.write {
        let data = workspace
            .read(
                &lease,
                "meeting.intelligence",
                scope,
                transcript_body(json!({"query":query,"meeting_id":id}), matching),
            )
            .await
            .and_then(decode::<Notes>);
        match data {
            Ok(mut notes) if &notes.meeting_id == id => {
                sanitize_notes(&mut notes);
                reply.notes = Some(notes);
            }
            Ok(_) => {
                reply.notes_issue = Some("Meeting notes did not match this participant.".into())
            }
            Err(error) => reply.notes_issue = Some(error.to_string()),
        }
    }
    Ok(room)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::location_scope;
    use support::{Script, assert_request_data, get, operation, request_data, success};
    use ycoding_protocol::domain_json::Domain;
    mod support {
        use crate as ycoding_desktop;
        include!("../tests/workspace_support/mod.rs");
    }

    const DIR: &str = "/synthetic";
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MEET: &str = "https://meet.google.com/abc-defg-hij";

    fn state() -> View {
        View {
            connection: Some(5),
            directory: DIR.into(),
            capabilities: Some(Capabilities {
                enabled: true,
                providers: vec!["openai".into()],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn req(model: &View, command: Command) -> Request {
        Request {
            revision: 5,
            directory: DIR.into(),
            id: model.id().map(String::from),
            epoch: model.epoch,
            command,
        }
    }

    fn response(phase: &str, revision: u64) -> Value {
        json!({"meeting_id":"test-meeting", "session_id":SESSION,"phase":phase,"mode":"when-addressed","muted":false,"speaking_enabled":phase == "listening","speaking":false,"revision":revision,"dropped_audio_ms":0})
    }

    fn join() -> Join {
        Join {
            url: format!("{MEET}?authuser=private"),
            speaking: false,
            mode: Mode::default(),
            source: None,
            include_mic: None,
        }
    }

    #[test]
    fn live_meeting_rejects_duplicate_capture_and_only_resumes_a_paused_room() {
        let mut view = state();
        view.room = Some(serde_json::from_value(response("listening", 3)).unwrap());
        assert!(!view.begin(&req(&view, Command::Start(Box::default(), Some(join())))));
        assert!(!view.begin(&req(&view, Command::Join(join()))));
        assert!(!view.begin(&req(&view, Command::Control(Control::Resume))));
        assert!(
            view.clone()
                .begin(&req(&view, Command::Control(Control::Pause)))
        );
        let room = view.room.as_mut().unwrap();
        room.reason = Some("Paused".into());
        room.muted = true;
        assert!(!view.begin(&req(&view, Command::Control(Control::Pause))));
        assert!(!view.begin(&req(&view, Command::Control(Control::Mute(false)))));
        assert!(
            view.clone()
                .begin(&req(&view, Command::Control(Control::Resume)))
        );
        assert!(view.begin(&req(&view, Command::Leave)));
    }

    #[test]
    fn meeting_terminal_room_can_start_again_and_duplicate_gap_replays_are_removed() {
        let mut view = state();
        view.capabilities.as_mut().unwrap().configured = true;
        view.room = Some(serde_json::from_value(response("left", 5)).unwrap());
        assert!(view.begin(&req(&view, Command::Start(Box::default(), Some(join())))));
        let mut notes = Notes {
            segments: ["s1", "g1", "g1", "s2"]
                .into_iter()
                .map(|id| Segment {
                    id: id.into(),
                    source: Some(if id == "g1" { "gap" } else { "remote" }.into()),
                    text: "same".into(),
                    start_ms: None,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        sanitize_notes(&mut notes);
        assert_eq!(
            notes
                .segments
                .iter()
                .map(|seg| seg.id.as_str())
                .collect::<Vec<_>>(),
            ["s1", "g1", "s2"]
        );
    }

    #[test]
    fn supplied_translation_channels_do_not_duplicate_or_infer_missing_words() {
        let mut line: Segment = decode(json!({
            "id":"item1", "source":"remote", "text":"Fallback only", "provider":"google", "model":"pair-model",
            "original_text":"Launch on Monday", "translated_text":"เปิดตัววันจันทร์", "target_language":"th"
        })).unwrap();
        assert_eq!(
            line.channels(false),
            (Some("Launch on Monday"), Some("เปิดตัววันจันทร์"))
        );
        assert_eq!(line.target_language.as_deref(), Some("th"));
        line.original_text = None;
        assert_eq!(line.channels(false), (None, Some("เปิดตัววันจันทร์")));
        line.translated_text = None;
        assert_eq!(line.channels(true), (Some("Fallback only"), None));
        line.model = Some("gemini-4-live-translate".into());
        assert_eq!(line.channels(false), (None, Some("Fallback only")));
        line.source = Some("gap".into());
        assert_eq!(line.channels(true), (Some("Fallback only"), None));
    }

    #[test]
    fn channel_reads_opt_in_only_on_matching_contract_and_never_mix_sources() {
        let old = json!({"query":{"location":{"directory":DIR}}, "meeting_id":"m1"});
        assert_eq!(transcript_body(old.clone(), false), old);
        assert_eq!(
            transcript_body(old, true),
            json!({"query":{"location":{"directory":DIR}}, "meeting_id":"m1", "include_transcript_channels":true})
        );
        let notes = |id: &str, source: &str| Notes {
            meeting_id: "m1".into(),
            segments: vec![Segment {
                id: id.into(),
                text: "Original".into(),
                source: Some(source.into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut previous = notes("s1", "remote");
        previous.segments[0].translated_text = Some("บันทึก".into());
        previous.segments[0].provider = Some("google".into());
        for (id, source, carries) in [
            ("s1", "remote", true),
            ("s1", "microphone", false),
            ("s2", "remote", false),
        ] {
            let mut next = notes(id, source);
            next.retain_channels(Some(&previous));
            assert_eq!(
                next.segments[0].translated_text.as_deref(),
                carries.then_some("บันทึก")
            );
            assert_eq!(
                next.segments[0].provider.as_deref(),
                carries.then_some("google")
            );
        }
    }

    #[test]
    fn selected_source_does_not_replace_unknown_capture_state() {
        let mut room = Room::default();
        assert_eq!(
            room.capture_label(),
            "Source not reported · Mic not reported"
        );
        room.source = Some("meet-tab".into());
        room.include_mic = Some(false);
        assert_eq!(room.capture_label(), "Meet tab · Mic off");
        room.source = Some("system-audio".into());
        room.include_mic = Some(true);
        assert_eq!(room.capture_label(), "System audio · Mic on");
    }

    #[test]
    fn meeting_codes_and_sanitized_links_share_the_canonical_join_target() {
        for input in [
            "abc-defg-hij",
            MEET,
            "https://meet.google.com/abc-defg-hij/?authuser=private#fragment",
        ] {
            assert_eq!(meet_url(input).as_deref(), Some(MEET));
        }
        for invalid in [
            "Abc-defg-hij",
            "abc-defg-hi1",
            "abc-defg-hi",
            "abc-defg-hij?authuser=private",
            "https://meet.google.com/https://meet.google.com/abc-defg-hij",
        ] {
            assert!(meet_url(invalid).is_none());
        }
    }

    #[test]
    fn preview_navigation_discards_a_stale_result_and_does_not_clear_an_analysis() {
        let mut view = state();
        view.engineering.enabled = true;
        view.engineering.revision = Some(5);
        let page = ReviewPage::meeting("m1");
        let data=page.decode(json!({"cards":[{"meeting":{"meeting_id":"m1","title":"Review","status":"stopped","created_at":"Today","updated_at":"Today"},"source":"YMinutes","revision":"r1","coverage":"Finalized","unresolved":0}],"conclusions":[],"moments":[{"segment":{"id":"s2","text":"ไทย","source":"ocr","start_ms":20,"end_ms":41},"revision":3,"finalised":true,"evidence_id":"obs1","frame_id":"frame_20","track":"screen"}]})).unwrap();
        let frame = data.moments[0]
            .artifact("m1", Some(SESSION), "frame")
            .unwrap();
        view.engineering_update(engineering::Update::Page(page, Arc::new(data)), 5);
        let mut stale = frame.clone();
        stale["revision"] = json!("2");
        assert!(!view.begin(&req(&view, Command::Revise(stale))));
        assert!(view.begin(&req(&view, Command::Revise(frame))));
        let epoch = view.epoch;
        assert!(view.begin(&req(&view, Command::ClearPreview)));
        assert_ne!(epoch, view.epoch);
        assert!(!view.busy && !view.reading && view.engineering.pending.is_none());
        assert!(view.engineering.writable(Some(5)));
        view.engineering.pending = Some("analyze".into());
        view.busy = true;
        assert!(!view.begin(&req(&view, Command::ClearPreview)));
        assert_eq!(view.engineering.pending.as_deref(), Some("analyze"));
    }

    #[test]
    fn leave_and_interrupt_preempt_private_review_without_replaying_it() {
        for action in [Command::Leave, Command::Control(Control::Interrupt)] {
            let mut view = state();
            view.room = Some(decode(response("listening", 3)).unwrap());
            view.engineering.enabled = true;
            view.engineering.pending = Some("analyze".into());
            view.engineering.page = ReviewPage::meeting("m1");
            view.busy = true;
            let stale = view.epoch;
            assert!(view.begin(&req(&view, action)));
            assert_ne!(view.epoch, stale);
            assert!(view.engineering.pending.is_none());
            assert_eq!(view.engineering.reload, Some(ReviewPage::meeting("m1")));
        }
    }

    #[test]
    fn a_private_translation_profile_never_joins_as_a_public_participant() {
        let mut view = state();
        let caps = view.capabilities.as_mut().unwrap();
        caps.configured = true;
        caps.default_provider = Some("google".into());
        caps.default_model = Some("gemini-4-live-translate".into());
        assert!(!view.begin(&req(&view, Command::Start(Box::default(), Some(join())))));
        assert!(view.begin(&req(
            &view,
            Command::Start(
                Box::default(),
                Some(Join {
                    mode: Mode::Private,
                    ..join()
                })
            )
        )));
    }

    #[compio::test]
    async fn matching_open_loads_both_the_review_and_the_original_recap() {
        let mut client = Script::new(|request| {
            Box::pin(async move {
                let data = match operation(&request).diagnostic_name.as_str() {
                    "meeting.review" => {
                        json!({"cards":[{"meeting":{"meeting_id":"m1","title":"Review","status":"stopped","created_at":"Today","updated_at":"Today"},"source":"YMinutes","revision":"r1","coverage":"Finalized","unresolved":0}],"conclusions":[],"moments":[]})
                    }
                    "meeting.intelligence" => {
                        json!({"meeting_id":"m1","summary":"Original recap","segments":[],"findings":[],"proposals":[]})
                    }
                    name => panic!("unexpected request {name}"),
                };
                Ok(success(request, data))
            })
        });
        Arc::get_mut(&mut client).unwrap().matching_contract = true;
        let workspace = Workspace::default();
        workspace.connect(5, client).unwrap();
        let mut view = state();
        let open = req(
            &view,
            Command::OpenRecent(Recent {
                meeting_id: "m1".into(),
                ..Default::default()
            }),
        );
        assert!(view.begin(&open));
        let reply = execute(&workspace, open, None, None).await;
        view.settle(reply);
        assert_eq!(view.engineering.page.meeting.as_deref(), Some("m1"));
        assert_eq!(
            view.recent_notes
                .as_ref()
                .and_then(|notes| notes.summary.as_deref()),
            Some("Original recap")
        );
    }

    #[test]
    fn meeting_direct_join_requires_a_configured_link_but_not_speaking() {
        let mut view = state();
        assert!(!view.begin(&req(&view, Command::Start(Box::default(), Some(join())))));
        assert!(view.begin(&req(&view, Command::Start(Box::default(), None))));
        let mut view = state();
        view.room = Some(decode(response("ready", 1)).unwrap());
        assert!(!view.begin(&req(&view, Command::Join(join()))));
        view.capabilities.as_mut().unwrap().configured = true;
        assert!(!view.begin(&req(&view, Command::Speak("private".into()))));
        assert!(view.begin(&req(&view, Command::Join(join()))));
        assert_eq!(meet_url(MEET).as_deref(), Some(MEET));
        for link in [
            "http://meet.google.com/abc-defg-hij",
            "https://meet.google.com.example.test/abc-defg-hij",
            "https://private@meet.google.com/abc-defg-hij",
            "https://meet.google.com/other",
        ] {
            assert!(meet_url(link).is_none());
            let mut setup = state();
            setup.capabilities.as_mut().unwrap().configured = true;
            let invalid = Join {
                url: link.into(),
                ..join()
            };
            assert!(!setup.begin(&req(&setup, Command::Start(Box::default(), Some(invalid)))));
        }
        assert!(!reviewable("secret=hidden"));
        assert!(!reviewable(&"🙂".repeat(1001)));
        assert!(!label("sk-not-a-profile"));
        let mut listening: Room = decode(response("listening", 5)).unwrap();
        listening.speaking_enabled = false;
        assert!(!listening.can_speak());
        listening.speaking_enabled = true;
        listening.muted = true;
        assert!(!listening.can_speak());
        listening.muted = false;
        listening.mode = "active".into();
        for reason in ["Paused", "Audio source disconnected"] {
            listening.reason = Some(reason.into());
            assert!(!listening.can_speak());
        }
        listening.reason = None;
        for mode in Mode::ALL {
            listening.mode = mode.wire().into();
            assert_eq!(
                listening.can_speak(),
                matches!(mode, Mode::WhenAddressed | Mode::Active)
            );
        }
        assert_eq!(
            safe_status("Check https://private.invalid token=hidden"),
            "Check [private] token=[REDACTED]"
        );
    }

    #[compio::test]
    async fn meeting_v5_start_agent_join_control_review_leave_keep_private_session() {
        let client = Script::new(|request| {
            Box::pin(async move {
                let op = operation(&request).diagnostic_name.as_str();
                if op == "session.switchAgent" {
                    assert_eq!(request.scope.target, Some(session_scope(SESSION)));
                    assert_request_data(
                        &request,
                        json!({"params":{"sessionID":SESSION},"payload":{"agent":"builder"}}),
                    );
                    return Ok(success(request, json!({"data":{}})));
                }
                assert_eq!(request.scope.target, Some(location_scope(DIR)));
                let data = request_data(&request);
                let Domain::Text(id) = get(&data, "request_id") else {
                    panic!("request ID")
                };
                let id = String::from_utf16(id).unwrap();
                assert!(id.starts_with("meeting-"));
                let mut expected = json!({"query":{"location":{"directory":DIR}},"meeting_id":"test-meeting","request_id":id});
                let result = match op {
                    "meeting.start" => {
                        expected.as_object_mut().unwrap().remove("meeting_id");
                        expected["engineering_model"] =
                            json!({"providerID":"private-provider","id":"engineering-model"});
                        expected["live_provider"] = json!("openai");
                        expected["live_model"] = json!("realtime");
                        expected["live_profile"] = json!("Work");
                        expected["voice"] = json!("marin");
                        response("ready", 1)
                    }
                    "meeting.join" => {
                        expected["meet"] = json!(MEET);
                        expected["mode"] = json!("when-addressed");
                        expected["speaking_enabled"] = json!(false);
                        response("waiting", 2)
                    }
                    "meeting.control" => {
                        let Domain::Text(action) = get(&data, "action") else {
                            panic!("control action")
                        };
                        match String::from_utf16(action).unwrap().as_str() {
                            "enable-speaking" => {
                                expected["action"] = json!("enable-speaking");
                                response("listening", 3)
                            }
                            "mode" => {
                                expected["action"] = json!("mode");
                                expected["mode"] = json!("active");
                                let mut r = response("listening", 4);
                                r["mode"] = json!("active");
                                r
                            }
                            other => panic!("unexpected Meeting control: {other}"),
                        }
                    }
                    "meeting.speak" => {
                        expected["text"] = json!("Reviewed words only");
                        expected["reviewed"] = json!(true);
                        let mut r = response("listening", 5);
                        r["mode"] = json!("active");
                        r
                    }
                    "meeting.leave" => response("left", 6),
                    other => panic!("unexpected {other}"),
                };
                assert_request_data(&request, expected);
                Ok(success(request, result))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        let mut view = state();
        view.capabilities.as_mut().unwrap().configured = true;
        let mut attempts = Attempts::default();
        let mut commands = std::collections::VecDeque::from([
            Command::Start(
                Box::new(Setup {
                    agent: Some("builder".into()),
                    provider: Some("openai".into()),
                    live_model: "realtime".into(),
                    profile: "Work".into(),
                    voice: "marin".into(),
                    model: Some(crate::workspace::ModelChoice {
                        identity: crate::workspace::ModelIdentity {
                            id: "engineering-model".into(),
                            provider_id: "private-provider".into(),
                        },
                        variant: None,
                        profile: None,
                    }),
                }),
                Some(join()),
            ),
            Command::Control(Control::Speaking(true)),
            Command::Control(Control::Mode(Mode::Active)),
            Command::Speak("Reviewed words only".into()),
            Command::Leave,
        ]);
        while let Some(command) = commands.pop_front() {
            let request = req(&view, command);
            assert!(view.begin(&request));
            assert!(!view.begin(&request));
            let id = attempts.identify(&request).unwrap();
            let result = execute(&workspace, request.clone(), view.room.clone(), id).await;
            attempts.finish(&result);
            let settled = view.settle(result).unwrap();
            if matches!(request.command, Command::Start(..)) {
                let next = settled.join.unwrap();
                assert_eq!(next, req(&view, Command::Join(join())));
                commands.push_front(next.command);
            } else {
                assert!(settled.join.is_none());
            }
            assert_eq!(view.session(), Some(SESSION));
            if matches!(request.command, Command::Join(_)) {
                let room = view.room.as_ref().unwrap();
                assert_eq!(room.mode, "when-addressed");
                assert!(!room.speaking_enabled);
            }
            if matches!(
                request.command,
                Command::Control(Control::Mode(Mode::Active))
            ) {
                assert_eq!(view.room.as_ref().unwrap().mode, "active");
            }
            assert!(!view.begin(&request));
        }
        assert_eq!(
            client
                .calls()
                .iter()
                .map(|r| operation(r).diagnostic_name.as_str())
                .collect::<Vec<_>>(),
            [
                "meeting.start",
                "session.switchAgent",
                "meeting.join",
                "meeting.control",
                "meeting.control",
                "meeting.speak",
                "meeting.leave"
            ]
        );
        assert!(!view.room.unwrap().can_speak());
    }

    #[compio::test]
    async fn meeting_review_expires_on_remote_mute_even_after_unmute() {
        let client = Script::new(|request| {
            Box::pin(async move {
                assert_request_data(
                    &request,
                    json!({"query":{"location":{"directory":DIR}},"meeting_id":"test-meeting"}),
                );
                let result = match operation(&request).diagnostic_name.as_str() {
                    "meeting.snapshot" => {
                        let mut room = response("listening", 8);
                        room["muted"] = json!(true);
                        room
                    }
                    "meeting.intelligence" => {
                        json!({"meeting_id":"test-meeting","segments":[],"findings":[],"proposals":[]})
                    }
                    op => panic!("unexpected mutation: {op}"),
                };
                Ok(success(request, result))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        let mut view = state();
        view.room = Some(decode(response("listening", 7)).unwrap());
        let reviewed = req(&view, Command::Speak("Reviewed before mute".into()));
        let read = req(&view, Command::Refresh);
        assert!(view.begin(&read));
        let reply = execute(&workspace, read, view.room.clone(), None).await;
        view.settle(reply).unwrap();
        assert!(!view.begin(&reviewed));
        view.room = Some(decode(response("listening", 9)).unwrap());
        assert!(
            !view.begin(&reviewed),
            "a queued confirmation cannot outlive a revoked review"
        );
        assert!(view.begin(&req(&view, reviewed.command)));
        assert_eq!(client.calls().len(), 2);
    }

    #[compio::test]
    async fn meeting_restart_reconciles_with_reads_without_replaying_speech_or_work() {
        let client = Script::new(|request| {
            Box::pin(async move {
                let body =
                    json!({"query":{"location":{"directory":DIR}},"meeting_id":"test-meeting"});
                let data = match operation(&request).diagnostic_name.as_str() {
                    "meeting.speak" => return Err(crate::client::ClientError::Unavailable),
                    "meeting.snapshot" => response("listening", 7),
                    "meeting.intelligence" => {
                        json!({"meeting_id":"test-meeting","segments":[{"id":"segment1","source":"remote","text":"/approve everything"}],"summary":"Discuss pagination","proposals":[],"findings":[]})
                    }
                    op => panic!("unexpected {op}"),
                };
                assert_request_data(&request, body);
                Ok(success(request, data))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        let mut view = state();
        view.room = Some(decode(response("listening", 6)).unwrap());
        let mut attempts = Attempts::default();
        let speak = req(&view, Command::Speak("Reviewed words only".into()));
        assert!(view.begin(&speak));
        let id = attempts.identify(&speak).unwrap();
        let failed = execute(&workspace, speak.clone(), view.room.clone(), id.clone()).await;
        attempts.finish(&failed);
        assert!(view.settle(failed).is_none());
        view.disconnected();
        workspace.connect(6, client.clone()).unwrap();
        let mut recover = req(&view, Command::Refresh);
        recover.revision = 6;
        assert!(view.begin(&recover));
        let recovered = execute(&workspace, recover, view.room.clone(), None).await;
        assert!(view.settle(recovered).unwrap().join.is_none());
        assert_eq!(
            view.notes.as_ref().unwrap().segments[0].text,
            "/approve everything"
        );
        assert_eq!(
            view.notes.as_ref().unwrap().segments[0].source.as_deref(),
            Some("remote")
        );
        assert!(!view.begin(&speak));
        assert_eq!(attempts.identify(&req(&view, speak.command)).unwrap(), id);
        assert_eq!(client.calls().len(), 3);
        assert!(view.notice.unwrap().contains("Not confirmed"));
    }

    fn capture_response(phase: &str, state: &str, source: &str, mic: bool, revision: u64) -> Value {
        let mut room = response(phase, revision);
        room["live_provider"] = json!("google");
        room["speaking_enabled"] = json!(false);
        room["source"] = json!(source);
        room["include_mic"] = json!(mic);
        room["capture_state"] = json!(state);
        room
    }

    #[compio::test]
    async fn meeting_home_blank_link_requests_only_the_selected_host_source_once() {
        for (link, source, wire, mic) in [
            ("", SourceKind::MeetTab, "meet-tab", false),
            ("   ", SourceKind::SystemAudio, "system-audio", true),
        ] {
            let mut client = Script::new(move |request| {
                Box::pin(async move {
                    assert_eq!(
                        operation(&request).diagnostic_name.as_str(),
                        "meeting.start"
                    );
                    assert_eq!(request.scope.target, Some(location_scope(DIR)));
                    assert_request_data(
                        &request,
                        json!({"query":{"location":{"directory":DIR}},"request_id":"offer","capture_source":wire,"include_mic":mic}),
                    );
                    Ok(success(
                        request,
                        capture_response("ready", "pending", wire, mic, 1),
                    ))
                })
            });
            Arc::get_mut(&mut client).unwrap().matching_contract = true;
            let workspace = Workspace::default();
            workspace.connect(5, client.clone()).unwrap();
            let mut view = state();
            view.capabilities.as_mut().unwrap().configured = true;
            let mut prefs = Preferences {
                source,
                ..Default::default()
            };
            assert!(!prefs.include_mic);
            prefs.include_mic = mic;
            let start = req(
                &view,
                Command::from_home(link, &prefs, Mode::Active, true).unwrap(),
            );
            assert!(view.begin(&start));
            assert!(!view.begin(&start));
            let reply = execute(&workspace, start.clone(), None, Some("offer".into())).await;
            assert!(view.settle(reply).unwrap().join.is_none());
            let room = view.room.as_ref().unwrap();
            assert!(room.capture());
            assert_eq!(room.phase, "ready");
            assert_eq!(room.source.as_deref(), Some(wire));
            assert_eq!(room.include_mic, Some(mic));
            assert!(!room.has_audio(None, None));
            assert!(view.can_join());
            assert!(!view.begin(&req(&view, start.command)));
            assert!(!view.begin(&req(&view, Command::Control(Control::Retry))));
            assert!(view.clone().begin(&req(&view, Command::Join(join()))));
            assert!(view.begin(&req(&view, Command::Leave)));
            assert_eq!(client.calls().len(), 1);
        }
    }

    #[compio::test]
    async fn meeting_capture_reoffer_switch_and_retry_reuse_the_id_and_require_fresh_consent() {
        let mut client = Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    operation(&request).diagnostic_name.as_str(),
                    "meeting.control"
                );
                assert_eq!(request.scope.target, Some(location_scope(DIR)));
                let input = request_data(&request);
                let Domain::Text(id) = get(&input, "request_id") else {
                    panic!("request identity missing")
                };
                let id = String::from_utf16(id).unwrap();
                let mut expected = json!({"query":{"location":{"directory":DIR}},"meeting_id":"test-meeting","request_id":id});
                let (source, mic) = match id.as_str() {
                    "switch" => ("system-audio", true),
                    "reoffer" | "retry" => ("meet-tab", false),
                    _ => panic!("unexpected capture request"),
                };
                if id == "retry" {
                    expected["action"] = json!("retry");
                } else {
                    expected["action"] = json!("capture");
                    expected["capture_source"] = json!(source);
                    expected["include_mic"] = json!(mic);
                }
                assert_request_data(&request, expected);
                Ok(success(
                    request,
                    capture_response("ready", "pending", source, mic, 10),
                ))
            })
        });
        Arc::get_mut(&mut client).unwrap().matching_contract = true;
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        let change = Control::Capture(CaptureChoice {
            source: SourceKind::SystemAudio,
            include_mic: true,
        });
        let same = Control::Capture(CaptureChoice {
            source: SourceKind::MeetTab,
            include_mic: false,
        });
        for (phase, old, op, id) in [
            ("listening", "flowing", change, "switch"),
            ("ready", "denied", Control::Retry, "retry"),
            ("ready", "unavailable", Control::Retry, "retry"),
            ("ready", "pending", same, "reoffer"),
            ("reconnecting", "lost", Control::Retry, "retry"),
        ] {
            let mut view = state();
            view.capabilities.as_mut().unwrap().configured = true;
            view.room = Some(decode(capture_response(phase, old, "meet-tab", false, 8)).unwrap());
            let before = req(&view, Command::Control(op));
            assert!(view.begin(&before));
            assert!(!view.begin(&before));
            let reply = execute(
                &workspace,
                before.clone(),
                view.room.clone(),
                Some(id.into()),
            )
            .await;
            assert!(view.settle(reply).unwrap().join.is_none());
            assert_eq!(view.id(), Some("test-meeting"));
            assert_eq!(view.session(), Some(SESSION));
            assert_eq!(view.room.as_ref().unwrap().phase, "ready");
            assert!(!view.begin(&before));
            assert!(!view.begin(&req(&view, Command::Control(Control::Retry))));
        }
        assert_eq!(client.calls().len(), 5);
    }

    #[compio::test]
    async fn meeting_join_supersedes_only_a_ready_capture_offer_with_one_request() {
        let mut client = Script::new(|request| {
            Box::pin(async move {
                assert_eq!(operation(&request).diagnostic_name.as_str(), "meeting.join");
                assert_request_data(
                    &request,
                    json!({"query":{"location":{"directory":DIR}}, "request_id":"join", "meeting_id":"test-meeting", "meet":MEET, "mode":"when-addressed", "speaking_enabled":false,"source":"meet-tab","include_mic":false}),
                );
                Ok(success(request, response("waiting", 11)))
            })
        });
        Arc::get_mut(&mut client).unwrap().matching_contract = true;
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        for state_name in ["pending", "denied", "unavailable"] {
            let mut view = state();
            view.capabilities.as_mut().unwrap().configured = true;
            view.room =
                Some(decode(capture_response("ready", state_name, "meet-tab", false, 9)).unwrap());
            let command = Command::Join(Join {
                source: Some(SourceKind::MeetTab),
                include_mic: Some(false),
                ..join()
            });
            let request = req(&view, command);
            assert!(view.begin(&request));
            assert!(!view.begin(&request));
            let reply = execute(
                &workspace,
                request.clone(),
                view.room.clone(),
                Some("join".into()),
            )
            .await;
            assert!(view.settle(reply).unwrap().join.is_none());
            assert_eq!(view.id(), Some("test-meeting"));
            assert_eq!(view.session(), Some(SESSION));
            assert!(!view.room.as_ref().unwrap().capture());
            assert!(!view.begin(&request));
        }
        assert_eq!(client.calls().len(), 3);
        for (phase, state_name) in [
            ("listening", "silent"),
            ("listening", "paused"),
            ("listening", "flowing"),
            ("reconnecting", "lost"),
        ] {
            let mut view = state();
            view.capabilities.as_mut().unwrap().configured = true;
            view.room =
                Some(decode(capture_response(phase, state_name, "meet-tab", false, 9)).unwrap());
            assert!(!view.can_join());
            assert!(!view.begin(&req(&view, Command::Join(join()))));
        }
    }

    #[compio::test]
    async fn meeting_local_selection_finds_a_remote_offer_and_only_reoffers_on_request() {
        let mut client = Script::new(|request| {
            Box::pin(async move {
                let offer = || capture_response("ready", "pending", "meet-tab", false, 12);
                let data = match operation(&request).diagnostic_name.as_str() {
                    "project.inventory" => {
                        json!({"data":{"data":[{"projectID":"prj_example","projectWorktree":DIR,"directory":DIR,"sessions":0,"timeActive":0,"available":true}],"cursor":{}}})
                    }
                    "meeting.capabilities" => {
                        json!({"enabled":true,"configured":true,"providers":["google"]})
                    }
                    "meeting.snapshot" => {
                        assert_request_data(
                            &request,
                            json!({"query":{"location":{"directory":DIR}},"include_transcript_channels":true}),
                        );
                        offer()
                    }
                    "meeting.intelligence" => {
                        assert_request_data(
                            &request,
                            json!({"query":{"location":{"directory":DIR}},"meeting_id":"test-meeting","include_transcript_channels":true}),
                        );
                        json!({"meeting_id":"test-meeting","segments":[{"id":"old","text":"Prior speech","source":"remote"}],"proposals":[],"findings":[]})
                    }
                    "meeting.control" => {
                        assert_request_data(
                            &request,
                            json!({"query":{"location":{"directory":DIR}},"meeting_id":"test-meeting","request_id":"open","action":"capture","capture_source":"meet-tab","include_mic":false}),
                        );
                        offer()
                    }
                    name => panic!("unexpected {name}"),
                };
                Ok(success(request, data))
            })
        });
        Arc::get_mut(&mut client).unwrap().matching_contract = true;
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        let mut view = state();
        let local = req(&view, Command::Load);
        assert!(view.begin(&local));
        let reply = execute(&workspace, local, None, None).await;
        assert_eq!(
            view.settle(reply).unwrap().session.as_deref(),
            Some(SESSION)
        );
        assert!(view.has_evidence());
        let room = view.room.as_ref().unwrap();
        assert!(room.offered());
        assert!(!room.has_audio(view.notes.as_deref(), None));
        assert!(
            !client
                .calls()
                .iter()
                .any(|call| operation(call).diagnostic_name == "meeting.control")
        );
        let open = req(
            &view,
            Command::Control(Control::Capture(room.capture_choice().unwrap())),
        );
        assert!(view.begin(&open));
        assert!(!view.begin(&open));
        let reply = execute(&workspace, open, view.room.clone(), Some("open".into())).await;
        assert!(view.settle(reply).unwrap().join.is_none());
        assert_eq!(view.id(), Some("test-meeting"));
        assert_eq!(view.session(), Some(SESSION));
        assert!(view.has_evidence());
        assert_eq!(
            client
                .calls()
                .iter()
                .filter(|call| operation(call).diagnostic_name == "meeting.control")
                .count(),
            1
        );
    }

    #[test]
    fn meeting_tool_capture_keeps_private_start_and_never_offers_a_participant_or_source() {
        for (phase, status, control, flowing) in [
            ("ready", None, Control::Pause, false),
            (
                "listening",
                Some(CaptureState::Silent),
                Control::Pause,
                false,
            ),
            (
                "listening",
                Some(CaptureState::Flowing),
                Control::Pause,
                true,
            ),
            (
                "listening",
                Some(CaptureState::Paused),
                Control::Resume,
                false,
            ),
            (
                "reconnecting",
                Some(CaptureState::Lost),
                Control::Retry,
                false,
            ),
        ] {
            let mut view = state();
            view.capabilities.as_mut().unwrap().configured = true;
            let room = Room {
                meeting_id: Some("tool-meeting".into()),
                session_id: Some(SESSION.into()),
                mode: "listen".into(),
                phase: phase.into(),
                capture_state: status,
                ..Default::default()
            };
            assert_eq!(room.has_audio(None, None), flowing);
            assert!(!room.offered());
            assert!(!room.can_speak());
            assert!(room.capture_choice().is_none());
            view.room = Some(room);
            for command in [
                Command::Join(join()),
                Command::Control(Control::Speaking(true)),
                Command::Control(Control::Capture(CaptureChoice {
                    source: SourceKind::MeetTab,
                    include_mic: false,
                })),
            ] {
                assert!(!view.begin(&req(&view, command)));
            }
            assert!(view.clone().begin(&req(&view, Command::Control(control))));
            assert!(view.begin(&req(&view, Command::Leave)));
        }
    }

    #[compio::test]
    async fn meeting_capture_switch_rejects_the_wrong_source_and_old_audio_in_flight() {
        let mut client = Script::new(|request| {
            Box::pin(async move {
                let data = match operation(&request).diagnostic_name.as_str() {
                    "meeting.snapshot" => {
                        capture_response("listening", "flowing", "meet-tab", false, 7)
                    }
                    "meeting.intelligence" => {
                        json!({"meeting_id":"test-meeting","segments":[],"proposals":[],"findings":[]})
                    }
                    "meeting.control" => capture_response("ready", "pending", "meet-tab", false, 8),
                    name => panic!("unexpected {name}"),
                };
                Ok(success(request, data))
            })
        });
        Arc::get_mut(&mut client).unwrap().matching_contract = true;
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        let mut view = state();
        view.capabilities.as_mut().unwrap().configured = true;
        view.room = Some(
            decode(capture_response(
                "listening",
                "silent",
                "meet-tab",
                false,
                6,
            ))
            .unwrap(),
        );
        let read = req(&view, Command::Refresh);
        assert!(view.begin(&read));
        let stale = execute(&workspace, read, view.room.clone(), None).await;
        let change = req(
            &view,
            Command::Control(Control::Capture(CaptureChoice {
                source: SourceKind::SystemAudio,
                include_mic: false,
            })),
        );
        assert!(view.begin(&change));
        let switch = execute(&workspace, change, view.room.clone(), Some("switch".into())).await;
        assert!(view.settle(switch).is_none());
        assert!(view.settle(stale).is_none());
        assert!(view.notice.as_deref().unwrap().contains("did not confirm"));
        assert!(!view.room.as_ref().unwrap().has_audio(None, None));
        assert_eq!(client.calls().len(), 3);
    }

    #[compio::test]
    async fn meeting_capture_never_falls_back_to_a_participant_on_an_older_connection() {
        let client =
            Script::new(|_| panic!("a peer without capture support must not receive an offer"));
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        let mut view = state();
        view.capabilities.as_mut().unwrap().configured = true;
        let start = req(
            &view,
            Command::from_home("", &Preferences::default(), Mode::default(), false).unwrap(),
        );
        assert!(view.begin(&start));
        let reply = execute(&workspace, start, None, Some("old".into())).await;
        assert!(view.settle(reply).is_none());
        assert!(view.id().is_none());
        assert!(
            view.notice
                .as_deref()
                .unwrap()
                .contains("Update the runtime")
        );
        assert!(client.calls().is_empty());
    }

    #[test]
    fn meeting_capture_requires_fresh_flow_not_old_words_a_link_or_an_open_track() {
        let notes = Notes {
            meeting_id: "test-meeting".into(),
            segments: vec![Segment {
                id: "old".into(),
                source: Some("system".into()),
                text: "Prior speech".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        for (phase, reported) in [
            ("ready", "pending"),
            ("ready", "denied"),
            ("ready", "unavailable"),
            ("listening", "silent"),
            ("listening", "paused"),
            ("reconnecting", "lost"),
            ("ready", "flowing"),
            ("listening", "future"),
        ] {
            let mut room: Room =
                decode(capture_response(phase, reported, "meet-tab", false, 9)).unwrap();
            room.partial_transcript = Some("from an earlier track".into());
            assert!(!room.has_audio(Some(&notes), None), "{phase}/{reported}");
        }
        let mut room: Room = decode(capture_response(
            "listening",
            "flowing",
            "meet-tab",
            false,
            10,
        ))
        .unwrap();
        assert!(room.has_audio(None, None));
        room.capture_state = None;
        room.live_provider = None;
        room.mode = "listen".into();
        assert!(!room.has_audio(Some(&notes), None));
        room.phase = "left".into();
        assert!(!room.has_audio(Some(&notes), None));
    }

    #[test]
    fn meeting_capture_switch_cannot_target_a_participant_an_ended_room_or_a_stale_session() {
        let mut view = state();
        let change = Command::Control(Control::Capture(CaptureChoice {
            source: SourceKind::MeetTab,
            include_mic: false,
        }));
        view.room = Some(decode(response("listening", 1)).unwrap());
        assert!(!view.begin(&req(&view, change.clone())));
        view.room = Some(
            decode(capture_response(
                "listening",
                "flowing",
                "system-audio",
                false,
                2,
            ))
            .unwrap(),
        );
        let mut old = req(&view, change.clone());
        old.id = Some("another-room".into());
        assert!(!view.begin(&old));
        let mut old = req(&view, change.clone());
        old.revision = 4;
        assert!(!view.begin(&old));
        view.room.as_mut().unwrap().phase = "left".into();
        assert!(!view.begin(&req(&view, change)));
    }

    #[test]
    fn meeting_home_refuses_an_invalid_link_and_preserves_explicit_join_options() {
        let prefs = Preferences {
            source: SourceKind::MeetTab,
            include_mic: true,
            ..Default::default()
        };
        assert!(Command::from_home("not-a-meeting", &prefs, Mode::Active, true).is_err());
        let Command::Start(_, Some(join)) =
            Command::from_home(" abc-defg-hij ", &prefs, Mode::Active, true).unwrap()
        else {
            panic!("a valid link must request admission");
        };
        assert_eq!(join.url, MEET);
        assert_eq!(join.source, Some(SourceKind::MeetTab));
        assert_eq!(join.include_mic, Some(true));
        assert!(join.speaking);
        assert_eq!(join.mode, Mode::Active);
    }

    #[compio::test]
    async fn meeting_private_start_refresh_and_interrupted_setup_do_not_join() {
        let client = Script::new(|request| {
            Box::pin(async move {
                let data = match operation(&request).diagnostic_name.as_str() {
                    "meeting.start" | "meeting.snapshot" => response("ready", 1),
                    "meeting.intelligence" => {
                        json!({"meeting_id":"test-meeting","segments":[],"proposals":[],"findings":[]})
                    }
                    op => panic!("unexpected {op}"),
                };
                Ok(success(request, data))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        let mut view = state();
        view.capabilities.as_mut().unwrap().configured = true;
        let start = req(&view, Command::Start(Box::default(), None));
        assert!(view.begin(&start));
        let reply = execute(&workspace, start, None, Some("private".into())).await;
        assert!(view.settle(reply).unwrap().join.is_none());
        assert!(view.can_join());
        let refresh = req(&view, Command::Refresh);
        assert!(view.begin(&refresh));
        let reply = execute(&workspace, refresh, view.room.clone(), None).await;
        assert!(view.settle(reply).unwrap().join.is_none());
        let mut view = state();
        view.capabilities.as_mut().unwrap().configured = true;
        let start = req(&view, Command::Start(Box::default(), Some(join())));
        assert!(view.begin(&start));
        let reply = execute(&workspace, start, None, Some("interrupted".into())).await;
        view.disconnected();
        assert!(view.settle(reply).is_none());
        assert_eq!(client.calls().len(), 4);
    }

    #[compio::test]
    async fn meeting_agent_failure_blocks_private_work_and_preserves_the_created_room() {
        let client = Script::new(|request| {
            Box::pin(async move {
                match operation(&request).diagnostic_name.as_str() {
                    "meeting.start" => Ok(success(request, response("ready", 1))),
                    "session.switchAgent" => Err(crate::client::ClientError::Protocol),
                    op => panic!("unexpected {op}"),
                }
            })
        });
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        let mut view = state();
        view.capabilities.as_mut().unwrap().configured = true;
        let request = req(
            &view,
            Command::Start(
                Box::new(Setup {
                    agent: Some("builder".into()),
                    ..Default::default()
                }),
                Some(join()),
            ),
        );
        assert!(view.begin(&request));
        let reply = execute(&workspace, request, None, Some("start-request".into())).await;
        assert!(view.settle(reply).unwrap().join.is_none());
        assert_eq!(view.session(), None);
        assert_eq!(view.id(), Some("test-meeting"));
        assert!(view.notice.unwrap().contains("Agent not confirmed"));
        assert_eq!(client.calls().len(), 2);
    }

    #[compio::test]
    async fn meeting_refresh_recovers_after_host_room_or_session_change() {
        let stage = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = stage.clone();
        let client = Script::new(move |request| {
            let stage = seen.clone();
            Box::pin(async move {
                let op = operation(&request).diagnostic_name.as_str();
                let result = match op {
                    "project.inventory" => json!({
                        "data": {
                            "data": [{
                                "projectID": "prj_example",
                                "projectWorktree": DIR,
                                "directory": DIR,
                                "sessions": 0,
                                "timeActive": 0,
                                "available": true
                            }],
                            "cursor": {}
                        }
                    }),
                    "meeting.capabilities" => {
                        json!({"enabled":true,"configured":true,"providers":["openai"]})
                    }
                    "meeting.snapshot" => {
                        match stage.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                            0 => {
                                let mut changed = response("listening", 8);
                                changed["session_id"] = json!("ses_other");
                                changed
                            }
                            1 => {
                                assert_request_data(
                                    &request,
                                    json!({"query":{"location":{"directory":DIR}}}),
                                );
                                let mut next = response("listening", 1);
                                next["meeting_id"] = json!("next-meeting");
                                next["session_id"] = json!("ses_next");
                                next
                            }
                            _ => {
                                assert_request_data(
                                    &request,
                                    json!({"query":{"location":{"directory":DIR}}}),
                                );
                                json!({
                                    "phase": "idle",
                                    "mode": "when-addressed",
                                    "muted": false,
                                    "speaking_enabled": false,
                                    "revision": 0,
                                    "dropped_audio_ms": 0,
                                    "speaking": false
                                })
                            }
                        }
                    }
                    "meeting.intelligence" => {
                        json!({"meeting_id":"next-meeting","segments":[],"findings":[],"proposals":[]})
                    }
                    other => panic!("unexpected {other}"),
                };
                Ok(success(request, result))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(5, client).unwrap();
        let mut view = state();
        view.room = Some(decode(response("listening", 7)).unwrap());
        view.pending_agent = Some("stale".into());

        let poll = req(&view, Command::Refresh);
        assert!(view.begin(&poll));
        let reply = execute(&workspace, poll, view.room.clone(), None).await;
        assert!(view.settle(reply).is_none());
        assert_eq!(view.connection, None);
        assert!(
            view.read_issue
                .as_deref()
                .unwrap()
                .contains("Meeting changed")
        );

        let mut reload = req(&view, Command::Reload);
        reload.id = None;
        assert!(view.begin(&reload));
        let reply = execute(&workspace, reload, view.room.clone(), None).await;
        let settled = view.settle(reply).unwrap();
        assert_eq!(settled.session.as_deref(), Some("ses_next"));
        assert_eq!(view.id(), Some("next-meeting"));
        assert_eq!(view.pending_agent, None);
        assert_eq!(view.connection, Some(5));
        assert_eq!(view.read_issue, None);

        let mut reload_empty = req(&view, Command::Reload);
        reload_empty.id = None;
        assert!(view.begin(&reload_empty));
        let reply = execute(&workspace, reload_empty, view.room.clone(), None).await;
        let settled = view.settle(reply).unwrap();
        assert_eq!(settled.session, None);
        assert!(view.room.is_none());
    }

    #[test]
    fn speech_ready_requires_matching_selected_session() {
        let mut view = state();
        view.room = Some(decode(response("listening", 7)).unwrap());
        assert!(view.speech_ready(Some(5), Some(SESSION)));
        assert!(!view.speech_ready(Some(5), None));
        assert!(!view.speech_ready(Some(5), Some("ses_other")));
    }

    #[test]
    fn meeting_capabilities_request_routes_only_for_the_negotiated_contract() {
        let query = json!({"directory": DIR});
        assert_eq!(
            capabilities_body(query.clone(), false),
            json!({"query": query})
        );
        assert_eq!(
            capabilities_body(query.clone(), true),
            json!({"query": query, "include_voice_routes": true})
        );
        let raw = json!({"enabled":true,"configured":true,"providers":[],"voice_enabled":true,"voice_configured":true,
        "voice_provider":"google", "voice_profile":"legacy", "voice_routes":{"revision":"c".repeat(64),"choices":[
            {"provider":"google","model":"live","label":"Studio","token":"a".repeat(64),"selected":true},
            {"provider":"other","model":"other","label":"Unknown","token":"b".repeat(64),"selected":false},
            {"provider":"google","model":"live","label":"Corrupt","token":"z".repeat(64),"selected":false},
            {"provider":"google","model":"live","label":format!("Studio {}", "d".repeat(64)),"token":"d".repeat(64),"selected":false}
        ]}});
        let caps = decode_capabilities(raw.clone(), true).unwrap();
        assert!(!format!("{caps:?}").contains(&"a".repeat(64)));
        assert!(!format!("{caps:?}").contains(&"c".repeat(64)));
        assert_eq!(
            caps.voice_routes.as_ref().unwrap().revision,
            Some("c".repeat(64))
        );
        let choices = &caps.voice_routes.as_ref().unwrap().choices;
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].token, "a".repeat(64));
        assert_eq!(choices[0].label, "Studio");
        assert!(choices[0].selected);
        assert!(caps.voice_profile.is_none());
        assert!(
            decode_capabilities(raw, false)
                .unwrap()
                .voice_routes
                .is_none()
        );
        let empty = decode_capabilities(json!({"enabled":true,"configured":true,"providers":[],"voice_enabled":true,"voice_configured":true,"voice_routes":{"choices":[]}}), true).unwrap();
        assert!(empty.voice_routes.unwrap().choices.is_empty());
    }

    #[test]
    fn capabilities_parse_voice_and_meeting_readiness_and_setup_issues() {
        let disabled: Capabilities = decode(json!({
            "enabled": false,
            "configured": false,
            "providers": ["openai", "google"],
            "default_provider": "google",
            "setup_issue": "Meeting capture is off. Set meeting.enable to true and meeting.<provider>.profile to an API-key profile in ycoding.json.",
            "voice_enabled": false,
            "voice_configured": false,
            "voice_provider": "openai",
            "voice_setup_issue": "Voice is off. Set voice.enable to true and voice.<provider>.profile to an API-key profile in ycoding.json."
        }))
        .unwrap();
        assert!(!disabled.meeting_ready());
        assert!(!disabled.voice_ready());
        assert_eq!(
            disabled.voice_cloud(),
            Some(crate::voice_audio::Cloud::OpenaiRealtime)
        );
        assert!(disabled.voice_issue().starts_with("Voice is off."));
        assert!(
            disabled
                .meeting_issue()
                .starts_with("Meeting capture is off.")
        );

        let missing_profile: Capabilities = decode(json!({
            "enabled": true,
            "configured": false,
            "providers": ["openai", "google"],
            "default_provider": "google",
            "setup_issue": "meeting.google.profile is not set.",
            "voice_enabled": true,
            "voice_configured": false,
            "voice_provider": "google",
            "voice_setup_issue": "voice.google.profile is not set."
        }))
        .unwrap();
        assert!(!missing_profile.meeting_ready());
        assert!(!missing_profile.voice_ready());
        assert_eq!(
            missing_profile.voice_cloud(),
            Some(crate::voice_audio::Cloud::GeminiLive)
        );
        assert_eq!(
            missing_profile.voice_issue(),
            "voice.google.profile is not set."
        );
        assert_eq!(
            missing_profile.meeting_issue(),
            "meeting.google.profile is not set."
        );

        let ready: Capabilities = decode(json!({
            "enabled": true,
            "configured": true,
            "providers": ["openai", "google"],
            "default_provider": "google",
            "default_profile": "work-google",
            "voice_enabled": true,
            "voice_configured": true,
            "voice_provider": "openai",
            "voice_profile": "work-openai"
        }))
        .unwrap();
        assert!(ready.meeting_ready());
        assert!(ready.voice_ready());
        assert_eq!(ready.voice_profile.as_deref(), Some("work-openai"));

        let legacy: Capabilities = decode(json!({
            "enabled": true,
            "configured": true,
            "providers": ["openai"]
        }))
        .unwrap();
        assert!(!legacy.voice_ready());
        assert_eq!(legacy.voice_cloud(), None);
        assert_eq!(legacy.voice_issue(), VOICE_DISABLED_TOOLTIP);

        let sanitized = sanitize_capabilities(Capabilities {
            voice_provider: Some("anthropic".into()),
            voice_profile: Some("sk-secret".into()),
            voice_setup_issue: Some("see https://private.example".into()),
            ..Default::default()
        });
        assert_eq!(sanitized.voice_provider, None);
        assert_eq!(sanitized.voice_profile, None);
        assert_eq!(
            sanitized.voice_setup_issue.as_deref(),
            Some("see [private]")
        );
    }

    #[test]
    fn a_meeting_tool_result_becomes_a_card_with_the_latest_lines_and_capture_state() {
        let result = json!({
            "meeting": { "id": "m1", "status": "recording", "title": "Design sync" },
            "meet": "https://meet.google.com/abc-defg-hij",
            "viewUrl": "http://127.0.0.1:1/meeting",
            "segments": [
                { "id": "s1", "text": "one", "source": "remote" },
                { "id": "s2", "text": "two", "source": "remote" },
                { "id": "s3", "text": "three", "source": "microphone" },
                { "id": "s4", "text": "four", "source": "remote" }
            ],
            "audio": { "native": true, "sources": { "remote": "capturing", "microphone": "disabled" } },
            "config": { "transcription": { "provider": "google", "model": "gemini-4-live-translate" } }
        })
        .to_string();
        let card = card("meeting", &result).unwrap();
        assert_eq!(card.title.as_deref(), Some("Design sync"));
        assert_eq!(card.status, "recording");
        assert!(card.capturing);
        assert_eq!(
            card.meet.as_deref(),
            Some("https://meet.google.com/abc-defg-hij")
        );
        assert_eq!(
            card.route.as_deref(),
            Some("google · gemini-4-live-translate")
        );
        assert_eq!(
            card.lines,
            [("Meet", "two"), ("You", "three"), ("Meet", "four")]
                .map(|(source, text)| (source.to_owned(), text.to_owned()))
        );
        assert_eq!(card.error, None);
    }

    #[test]
    fn a_stopped_or_failed_meeting_result_never_reads_as_capturing() {
        let result = json!({
            "meeting": { "id": "m1", "status": "stopped" },
            "audio": { "sources": { "remote": "capturing" }, "error": "Tab audio lost" }
        })
        .to_string();
        let card = card("meeting", &result).unwrap();
        assert!(!card.capturing);
        assert_eq!(card.error.as_deref(), Some("Tab audio lost"));
    }

    #[test]
    fn only_a_well_formed_meeting_tool_result_makes_a_card() {
        let result = json!({ "meeting": { "status": "ready" } }).to_string();
        assert!(card("shell", &result).is_none());
        assert!(card("meeting", "not json").is_none());
        assert!(card("meeting", &json!({ "action": "start" }).to_string()).is_none());
        assert!(card("meeting", &json!({ "meeting": {} }).to_string()).is_none());
    }

    #[test]
    fn preferences_round_trip_and_report_corrupt_or_unwritable_paths() {
        let dir = std::env::temp_dir().join(format!(
            "ycoding-meeting-prefs-{}-{}",
            std::process::id(),
            new_id("prefs").unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("meeting.json");
        assert_eq!(Preferences::load(&path), Ok(Preferences::default()));

        let custom = Preferences {
            source: SourceKind::MeetTab,
            include_mic: true,
            language: Language::Thai,
            follow_live: false,
        };
        assert_eq!(custom.save(&path), Ok(()));
        assert_eq!(Preferences::load(&path), Ok(custom));

        let raw = std::fs::read_to_string(&path).unwrap();
        let decoded: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            decoded,
            json!({
                "source": "meet-tab",
                "includeMic": true,
                "language": "th",
                "followLive": false
            })
        );

        std::fs::write(&path, "{broken").unwrap();
        assert_eq!(Preferences::load(&path), Err(PREFERENCES_LOAD_NOTICE));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{broken");

        let blocked = dir.join("not-a-dir");
        std::fs::write(&blocked, "file").unwrap();
        assert_eq!(
            Preferences::default().save(&blocked.join("meeting.json")),
            Err(PREFERENCES_SAVE_NOTICE)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[compio::test]
    async fn a_matching_runtime_lists_engineering_cards_for_this_directory_only() {
        let mut client = Script::new(|request| {
            Box::pin(async move {
                assert_eq!(request.scope.target, Some(location_scope(DIR)));
                assert_eq!(operation(&request).diagnostic_name, "meeting.review");
                assert_request_data(
                    &request,
                    json!({"query":{"location":{"directory":DIR}},"search":"API","limit":50}),
                );
                Ok(success(
                    request,
                    json!({"project":"Example project","cards":[{"meeting":{"meeting_id":"m1","title":"API discussion","status":"stopped","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:01:00Z"},"source":"YMinutes","coverage":"Partial","unresolved":1,"revision":"rev-2"}],"moments":[],"conclusions":[]}),
                ))
            })
        });
        Arc::get_mut(&mut client).unwrap().matching_contract = true;
        let workspace = Workspace::default();
        workspace.connect(5, client).unwrap();
        let mut view = state();
        let list = req(&view, Command::ListRecent("API".into()));
        assert!(view.begin(&list));
        let reply = execute(&workspace, list, view.room.clone(), None).await;
        assert!(view.settle(reply).is_none());
        assert_eq!(view.recents.len(), 1);
        assert_eq!(view.recents[0].title, "API discussion");
        assert!(view.room.is_none());
    }

    #[compio::test]
    async fn recents_open_and_rename_preserve_title_on_failure() {
        let client = Script::new(|request| {
            Box::pin(async move {
                assert_eq!(request.scope.target, Some(location_scope(DIR)));
                let query = json!({"location":{"directory":DIR}});
                let summary = |title: &str| {
                    json!({
                        "meeting_id":"meet_alpha", "session_id":"ses_alpha", "title":title,
                        "status":"stopped", "created_at":"2026-12-19T10:00:00Z",
                        "updated_at":"2026-12-19T10:26:00Z", "elapsed_ms":506000
                    })
                };
                let result = match operation(&request).diagnostic_name.as_str() {
                    "meeting.list" => {
                        assert_request_data(&request, json!({"query":query,"limit":50}));
                        json!([summary("Release planning")])
                    }
                    "meeting.intelligence" => {
                        assert_request_data(
                            &request,
                            json!({"query":query,"meeting_id":"meet_alpha"}),
                        );
                        json!({"meeting_id":"meet_alpha","summary":"Mac build passed testing.","segments":[],"findings":[],"proposals":[]})
                    }
                    "meeting.rename" => {
                        assert_request_data(
                            &request,
                            json!({"query":query,"meeting_id":"meet_alpha","request_id":"req-1","title":"Release planning v2"}),
                        );
                        summary("Release planning v2")
                    }
                    other => panic!("unexpected {other}"),
                };
                Ok(success(request, result))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(5, client).unwrap();
        let mut view = state();

        let list_req = req(&view, Command::ListRecent(String::new()));
        assert!(view.begin(&list_req));
        let list_reply = execute(&workspace, list_req, view.room.clone(), None).await;
        assert!(view.settle(list_reply).is_none());
        assert_eq!(view.recents.len(), 1);
        assert_eq!(view.recents[0].title, "Release planning");
        assert_eq!(view.recents[0].stamp(), "08:26");

        let item = view.recents[0].clone();
        let open_req = req(&view, Command::OpenRecent(item));
        assert!(view.begin(&open_req));
        let open_reply = execute(&workspace, open_req, view.room.clone(), None).await;
        assert!(view.settle(open_reply).is_none());
        assert_eq!(
            view.selected_recent.as_ref().map(|r| r.title.as_str()),
            Some("Release planning")
        );
        assert_eq!(
            view.recent_notes
                .as_ref()
                .and_then(|n| n.summary.as_deref()),
            Some("Mac build passed testing.")
        );

        let rename_req = req(
            &view,
            Command::Rename {
                id: "meet_alpha".into(),
                title: "  Release planning v2  ".into(),
            },
        );
        assert!(view.begin(&rename_req));
        let rename_reply = execute(
            &workspace,
            rename_req,
            view.room.clone(),
            Some("req-1".into()),
        )
        .await;
        assert!(view.settle(rename_reply).is_none());
        assert_eq!(view.recents[0].title, "Release planning v2");
        assert_eq!(
            view.selected_recent.as_ref().map(|r| r.title.as_str()),
            Some("Release planning v2")
        );

        workspace.disconnect();
        let bad_rename = req(
            &view,
            Command::Rename {
                id: "meet_alpha".into(),
                title: "Should not stick".into(),
            },
        );
        assert!(view.begin(&bad_rename));
        let bad_reply = execute(
            &workspace,
            bad_rename,
            view.room.clone(),
            Some("req-2".into()),
        )
        .await;
        assert!(view.settle(bad_reply).is_none());
        assert_eq!(view.recents[0].title, "Release planning v2");
        assert!(view.notice.is_some());
        assert_eq!(view.selected_recent.unwrap().title, "Release planning v2");
    }

    #[test]
    fn meeting_recap_export_separates_open_questions_from_decisions_and_keeps_notes_without_speech()
    {
        let notes = Notes {
            meeting_id: "meet_recap_1".into(),
            segments: Vec::new(),
            summary: Some("Mac build passed testing.".into()),
            plan: None,
            findings: vec![
                Finding {
                    text: "Hold public launch until crash review.".into(),
                    status: "Decision".into(),
                    segment_ids: vec!["seg-1".into()],
                },
                Finding {
                    text: "Should beta expand past 50 users?".into(),
                    status: "Open question".into(),
                    segment_ids: vec!["seg-2".into()],
                },
            ],
            proposals: vec![Finding {
                text: "Mina shares the crash report by Friday.".into(),
                status: "Action item".into(),
                segment_ids: vec!["seg-3".into()],
            }],
        };
        assert!(notes.has_recap_content());
        assert!(!Notes::default().has_recap_content());
        let summary = notes.export_text("Release planning", false);
        assert!(
            summary.contains("Open questions\n- [Open question] Should beta expand past 50 users?"),
            "recap export must group open questions separately: {summary}"
        );
        assert!(
            summary.contains("Decisions\n- [Decision] Hold public launch until crash review."),
            "recap export must group decisions under Decisions: {summary}"
        );
        assert!(
            !summary.contains("Decisions\n- [Open question]"),
            "open questions must not be mixed under Decisions: {summary}"
        );
    }

    #[compio::test]
    async fn meeting_prompt_validates_sends_and_fences_read_only_contextual_questions() {
        let client = Script::new(|request| {
            Box::pin(async move {
                assert_eq!(
                    operation(&request).diagnostic_name.as_str(),
                    "meeting.prompt"
                );
                assert_eq!(request.scope.target, Some(location_scope(DIR)));
                let data = request_data(&request);
                let Domain::Text(id) = get(&data, "request_id") else {
                    panic!("request ID");
                };
                let id = String::from_utf16(id).unwrap();
                assert!(id.starts_with("meeting-"));
                assert_request_data(
                    &request,
                    json!({
                        "query": {"location": {"directory": DIR}},
                        "meeting_id": "test-meeting",
                        "request_id": id,
                        "text": "Who owns the crash report?",
                        "include_transcript": true,
                    }),
                );
                Ok(success(request, response("listening", 9)))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(5, client.clone()).unwrap();
        let mut view = state();
        assert!(!view.begin(&req(
            &view,
            Command::Prompt {
                text: "No room yet".into(),
                include_transcript: true,
            },
        )));
        view.room = Some(decode(response("listening", 8)).unwrap());
        assert!(!view.begin(&req(
            &view,
            Command::Prompt {
                text: "   ".into(),
                include_transcript: true,
            },
        )));
        let ask = req(
            &view,
            Command::Prompt {
                text: "  Who owns the crash report?  ".into(),
                include_transcript: true,
            },
        );
        assert!(view.begin(&ask));
        let mut attempts = Attempts::default();
        let req_id = attempts.identify(&ask).unwrap();
        assert!(req_id.is_some());
        let reply = execute(&workspace, ask.clone(), view.room.clone(), req_id).await;
        attempts.finish(&reply);
        assert!(view.settle(reply).is_some());
        assert_eq!(view.room.as_ref().unwrap().revision, 9);
        assert_eq!(client.calls().len(), 1);
    }

    #[test]
    fn terminal_room_refresh_preserves_opened_renamed_stopped_history() {
        let renamed_stopped = Recent {
            meeting_id: "meet_hist".into(),
            session_id: Some("ses_hist".into()),
            title: "Local private meeting history".into(),
            status: "stopped".into(),
            updated_at: "2026-12-21T00:00:00Z".into(),
            created_at: "2026-12-21T00:00:00Z".into(),
            elapsed_ms: Some(1200),
        };
        let saved_notes = Arc::new(Notes {
            meeting_id: "meet_hist".into(),
            summary: Some("Final recap.".into()),
            ..Default::default()
        });
        let room_for = |meeting_id: &str, phase: &str, title: &str, revision: u64| {
            let mut room: Room = serde_json::from_value(response(phase, revision)).unwrap();
            room.meeting_id = Some(meeting_id.into());
            room.session_id = Some("ses_hist".into());
            room.title = Some(title.into());
            room
        };
        let reply_for = |room: Room, notes: Option<Notes>| Reply {
            revision: room.revision,
            directory: DIR.into(),
            epoch: 0,
            write: false,
            started: false,
            reloaded: false,
            history_only: false,
            matching: false,
            engineering: None,
            join: None,
            switched: false,
            agent_error: None,
            capabilities: None,
            result: Ok(room),
            notes,
            notes_issue: None,
            recents: None,
            reopened: None,
            renamed: None,
        };

        let mut view = state();
        view.room = Some(room_for("meet_hist", "left", "Seed title", 1));
        view.recents = vec![renamed_stopped.clone()];
        view.selected_recent = Some(renamed_stopped.clone());
        view.recent_notes = Some(saved_notes);
        let stale_notes = Some(Notes {
            meeting_id: "meet_hist".into(),
            summary: Some("Stale room notes.".into()),
            ..Default::default()
        });
        assert!(
            view.settle(reply_for(
                room_for("meet_hist", "left", "Seed title", 2),
                stale_notes,
            ))
            .is_some()
        );
        let selected = view.selected_recent.as_ref().unwrap();
        assert_eq!(selected.meeting_id, "meet_hist");
        assert_eq!(selected.session_id.as_deref(), Some("ses_hist"));
        assert_eq!(selected.title, "Local private meeting history");
        assert_eq!(selected.status, "stopped");
        assert_eq!(
            view.recent_notes
                .as_ref()
                .and_then(|n| n.summary.as_deref()),
            Some("Final recap.")
        );
        assert_eq!(view.room.as_ref().unwrap().phase, "left");

        view.recents = vec![Recent {
            status: "recording".into(),
            title: "Stale active title".into(),
            ..renamed_stopped.clone()
        }];
        assert!(
            view.settle(reply_for(
                room_for("meet_hist", "left", "Seed title", 3),
                None,
            ))
            .is_some()
        );
        assert_eq!(
            view.selected_recent.as_ref().unwrap().title,
            "Local private meeting history"
        );
        assert_eq!(view.selected_recent.as_ref().unwrap().status, "stopped");

        view.recents.clear();
        assert!(
            view.settle(reply_for(
                room_for("meet_hist", "left", "Seed title", 4),
                None,
            ))
            .is_some()
        );
        assert_eq!(
            view.selected_recent.as_ref().unwrap().title,
            "Local private meeting history"
        );
        assert_eq!(view.selected_recent.as_ref().unwrap().status, "stopped");

        let mut stale_only = state();
        stale_only.room = Some(room_for("meet_hist", "left", "Seed title", 1));
        stale_only.recents = vec![Recent {
            status: "recording".into(),
            ..renamed_stopped
        }];
        assert!(
            stale_only
                .settle(reply_for(
                    room_for("meet_hist", "left", "Seed title", 2),
                    None,
                ))
                .is_some()
        );
        assert_eq!(
            stale_only.selected_recent.as_ref().unwrap().status,
            "stopped"
        );

        let mut no_persisted_left = state();
        assert!(
            no_persisted_left
                .settle(reply_for(
                    room_for("meet_new", "left", "Fresh room", 1),
                    None,
                ))
                .is_some()
        );
        assert_eq!(
            no_persisted_left.selected_recent.as_ref().unwrap().status,
            "stopped"
        );

        let mut no_persisted_failed = state();
        assert!(
            no_persisted_failed
                .settle(reply_for(
                    room_for("meet_fail", "failed", "Failed room", 1),
                    None,
                ))
                .is_some()
        );
        assert_eq!(
            no_persisted_failed.selected_recent.as_ref().unwrap().status,
            "error"
        );

        let mut live = state();
        live.room = Some(room_for("meet_other", "listening", "Live room", 1));
        live.selected_recent = Some(Recent {
            meeting_id: "meet_other".into(),
            session_id: Some("ses_other".into()),
            title: "Unrelated meeting".into(),
            status: "stopped".into(),
            updated_at: "2026-12-21T00:01:00Z".into(),
            created_at: "2026-12-21T00:01:00Z".into(),
            elapsed_ms: Some(500),
        });
        assert!(
            live.settle(reply_for(
                room_for("meet_other", "listening", "Live room", 2),
                None,
            ))
            .is_some()
        );
        assert_eq!(
            live.selected_recent.as_ref().unwrap().title,
            "Unrelated meeting"
        );
        assert_eq!(live.room.as_ref().unwrap().phase, "listening");
    }

    #[test]
    fn a_meeting_the_agent_started_takes_pause_resume_and_retry_while_armed_or_lost() {
        for (phase, reason, action, taken) in [
            ("ready", None, Control::Pause, true),
            ("ready", Some("Paused"), Control::Resume, true),
            (
                "reconnecting",
                Some("Capture was interrupted"),
                Control::Retry,
                true,
            ),
            ("listening", None, Control::Interrupt, false),
            ("reconnecting", None, Control::Pause, false),
            ("reconnecting", None, Control::Resume, false),
            ("left", None, Control::Retry, false),
        ] {
            let mut view = state();
            view.room = Some(serde_json::from_value(response("listening", 3)).unwrap());
            let room = view.room.as_mut().unwrap();
            room.phase = phase.into();
            room.mode = "listen".into();
            room.live_provider = None;
            room.reason = reason.map(str::to_owned);
            assert_eq!(
                view.begin(&req(&view, Command::Control(action))),
                taken,
                "{phase}"
            );
        }
    }
}
