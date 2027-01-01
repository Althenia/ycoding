use crate::{
    decision::Call,
    keymap::SelectAction,
    session::{App, Modal},
    terminal::{self, Editor, Key},
    wire::{self, field},
};
use futures_channel::oneshot;
use futures_util::future::{Either, select};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use ycoding_client::{Client, Location, Scope, voice_device::Provider};

mod engineering;
pub(crate) use engineering::Entry;
mod presentation;
pub(crate) use presentation::{full_home, panel};
#[cfg(test)]
mod tests;

const MODES: [(&str, &str); 4] = [
    ("when-addressed", "When addressed"),
    ("active", "Active"),
    ("listen", "Listen"),
    ("private", "Private"),
];

pub(crate) const CONSENT_PENDING: &str = "Waiting for local consent";
const TRANSLATE: &str = "gemini-4-live-translate";
const PRIVATE_ONLY: &str = "Live Translate is private. Choose Copilot or a speech profile.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Audience {
    #[default]
    Participant,
    Copilot,
}

impl Audience {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Participant => "Participant",
            Self::Copilot => "Private Copilot",
        }
    }

    pub(crate) fn toggle(&mut self) {
        *self = match self {
            Self::Participant => Self::Copilot,
            Self::Copilot => Self::Participant,
        };
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct VoiceRoutes {
    pub choices: Vec<VoiceRouteChoice>,
}

impl std::fmt::Debug for VoiceRoutes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceRoutes")
            .field("choices", &self.choices)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct VoiceRouteChoice {
    pub id: String,
    pub provider: String,
    pub label: String,
    pub model: String,
    pub token: String,
    pub selected: bool,
}

impl std::fmt::Debug for VoiceRouteChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceRouteChoice")
            .field("id", &self.id)
            .field("provider", &self.provider)
            .field("label", &self.label)
            .field("model", &self.model)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

fn valid_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_route_label(value: &str) -> bool {
    !value.trim().is_empty()
        && terminal::safe(value) == value
        && !value
            .as_bytes()
            .windows(64)
            .any(|part| part.iter().all(u8::is_ascii_hexdigit))
}

fn parse_voice_routes(value: &Value) -> Option<VoiceRoutes> {
    let raw = value.get("voice_routes").filter(|v| !v.is_null())?;
    let choices = raw["choices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|choice| {
            let provider = field(choice, "provider")?;
            let label = field(choice, "label")?;
            let model = field(choice, "model")?;
            let token = field(choice, "token")?;
            if !matches!(provider, "openai" | "google")
                || !valid_route_label(label)
                || !valid_route_label(model)
                || !valid_hex_64(token)
            {
                return None;
            }
            Some(VoiceRouteChoice {
                id: crate::voice::route_identity(provider, label, model, token),
                provider: provider.to_owned(),
                label: label.to_owned(),
                model: model.to_owned(),
                token: token.to_owned(),
                selected: choice["selected"] == true,
            })
        })
        .collect();
    Some(VoiceRoutes { choices })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub loaded: bool,
    pub error: Option<String>,
    pub meeting_enabled: bool,
    pub meeting_configured: bool,
    pub meeting_provider: Option<String>,
    pub meeting_model: Option<String>,
    pub meeting_profile: Option<String>,
    pub meeting_voice: Option<String>,
    pub meeting_setup_issue: Option<String>,
    pub voice_enabled: bool,
    pub voice_configured: bool,
    pub voice_provider: Option<String>,
    pub voice_profile: Option<String>,
    pub voice_setup_issue: Option<String>,
    pub voice_routes: Option<VoiceRoutes>,
}

impl Capabilities {
    pub(crate) fn from_value(value: Value) -> Self {
        let voice_routes = parse_voice_routes(&value);
        let voice_profile = if voice_routes.is_some() {
            None
        } else {
            field(&value, "voice_profile").map(terminal::safe)
        };
        Self {
            loaded: true,
            error: None,
            meeting_enabled: value["enabled"] == true,
            meeting_configured: value["configured"] == true,
            meeting_provider: field(&value, "default_provider").map(terminal::safe),
            meeting_model: field(&value, "default_model").map(terminal::safe),
            meeting_profile: field(&value, "default_profile").map(terminal::safe),
            meeting_voice: field(&value, "default_voice").map(terminal::safe),
            meeting_setup_issue: field(&value, "setup_issue").map(terminal::safe),
            voice_enabled: value["voice_enabled"] == true,
            voice_configured: value["voice_configured"] == true,
            voice_provider: field(&value, "voice_provider").map(terminal::safe),
            voice_profile,
            voice_setup_issue: field(&value, "voice_setup_issue").map(terminal::safe),
            voice_routes,
        }
    }

    pub(crate) fn record_error(&mut self, error: &str) {
        self.error = Some(terminal::safe(error));
    }

    pub(crate) fn meeting_ready(&self) -> bool {
        self.meeting_enabled
            && self.meeting_configured
            && self.meeting_setup_issue.is_none()
            && self.error.is_none()
    }

    pub(crate) fn voice_ready(&self) -> bool {
        self.voice_enabled
            && self.voice_configured
            && self.voice_setup_issue.is_none()
            && self
                .voice_routes
                .as_ref()
                .is_none_or(|_| self.selected_voice_route().is_some())
    }

    pub(crate) fn voice_route_choices(&self) -> &[VoiceRouteChoice] {
        self.voice_routes
            .as_ref()
            .map_or(&[], |routes| routes.choices.as_slice())
    }

    pub(crate) fn selected_voice_route(&self) -> Option<&VoiceRouteChoice> {
        let routes = self.voice_routes.as_ref()?;
        routes.choices.iter().find(|choice| choice.selected)
    }

    #[cfg(test)]
    pub(crate) fn selected_voice_route_by_token(&self, token: &str) -> Option<&VoiceRouteChoice> {
        let routes = self.voice_routes.as_ref()?;
        routes.choices.iter().find(|choice| choice.token == token)
    }

    pub(crate) fn selected_voice_route_by_id(&self, id: &str) -> Option<&VoiceRouteChoice> {
        let routes = self.voice_routes.as_ref()?;
        routes.choices.iter().find(|choice| choice.id == id)
    }

    pub(crate) fn voice_route_provider(&self) -> Option<Provider> {
        let provider = if self.voice_routes.is_some() {
            self.selected_voice_route()?.provider.as_str()
        } else {
            self.voice_provider.as_deref()?
        };
        match provider {
            "google" | "gemini_live" => Some(Provider::GeminiLive),
            "openai" | "openai_live" | "openai_realtime" => Some(Provider::OpenAIRealtime),
            _ => None,
        }
    }

    pub(crate) fn provider_label(provider: &str) -> String {
        match provider {
            "openai" | "openai_live" => "OpenAI Live".into(),
            "openai_realtime" => "OpenAI Realtime".into(),
            "google" | "gemini_live" => "Google Live".into(),
            other => terminal::safe(other),
        }
    }

    pub(crate) fn voice_short(&self) -> String {
        if self.voice_ready() {
            if let Some(route) = self.selected_voice_route() {
                return format!(
                    "{} · {}",
                    Self::provider_label(&route.provider),
                    route.label
                );
            }
            return match (
                self.voice_provider.as_deref(),
                self.voice_profile.as_deref(),
            ) {
                (Some(provider), Some(profile)) => {
                    format!("{} · {profile}", Self::provider_label(provider))
                }
                (Some(provider), None) => Self::provider_label(provider),
                _ => "Ready".into(),
            };
        }
        if !self.loaded {
            return if self.error.is_some() {
                "Voice unavailable".into()
            } else {
                "Checking…".into()
            };
        }
        if !self.voice_enabled {
            return "Voice disabled".into();
        }
        match self.voice_provider.as_deref() {
            Some(provider) => format!("{} profile unset", Self::provider_label(provider)),
            None => "Voice profile unset".into(),
        }
    }

    pub(crate) fn meeting_short(&self) -> String {
        if self.meeting_ready() {
            return match (
                self.meeting_provider.as_deref(),
                self.meeting_profile.as_deref(),
            ) {
                (Some(provider), Some(profile)) => {
                    format!("{} · {profile}", Self::provider_label(provider))
                }
                (Some(provider), None) => Self::provider_label(provider),
                _ => "Ready".into(),
            };
        }
        if !self.loaded {
            return if self.error.is_some() {
                "Meeting unavailable".into()
            } else {
                "Checking…".into()
            };
        }
        if !self.meeting_enabled {
            return "Meeting capture disabled".into();
        }
        match self.meeting_provider.as_deref() {
            Some(provider) => format!("{} profile unset", Self::provider_label(provider)),
            None => "Meeting profile unset".into(),
        }
    }

    fn provider_article_name(provider: &str) -> &'static str {
        match provider {
            "google" | "gemini_live" => "a Google",
            _ => "an OpenAI",
        }
    }

    pub(crate) fn voice_issue(&self) -> String {
        if let Some(issue) = &self.voice_setup_issue {
            return issue.clone();
        }
        if let Some(error) = &self.error {
            return error.clone();
        }
        if !self.loaded {
            return "Checking voice readiness…".into();
        }
        let provider = self.voice_provider.as_deref().unwrap_or("openai");
        if !self.voice_enabled {
            format!(
                "Voice is off. Set voice.enable to true and voice.{provider}.profile to an API-key profile in ycoding.json."
            )
        } else {
            format!(
                "voice.{provider}.profile is not set. Add {} API-key profile in Integrations, then set voice.{provider}.profile in ycoding.json.",
                Self::provider_article_name(provider)
            )
        }
    }

    pub(crate) fn meeting_issue(&self) -> String {
        if let Some(issue) = &self.meeting_setup_issue {
            return issue.clone();
        }
        if let Some(error) = &self.error {
            return error.clone();
        }
        if !self.loaded {
            return "Checking meeting readiness…".into();
        }
        let provider = self.meeting_provider.as_deref().unwrap_or("google");
        if !self.meeting_enabled {
            format!(
                "Meeting capture is off. Set meeting.enable to true and meeting.{provider}.profile to an API-key profile in ycoding.json."
            )
        } else {
            format!(
                "meeting.{provider}.profile is not set. Add {} API-key profile in Integrations, then set meeting.{provider}.profile in ycoding.json.",
                Self::provider_article_name(provider)
            )
        }
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
enum Screen {
    #[default]
    Room,
    Transcript,
    Notes,
    Activity,
    Speech,
    Review,
    Link,
    Actions,
    Ask,
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Item {
    Mode,
    Enable,
    Start,
    Chat,
    Transcript,
    Notes,
    Activity,
    Mute,
    Interrupt,
    Speak,
    Leave,
    Refresh,
    Join,
    Share,
    Source,
    Recent,
    Engineering,
    Import,
    Passive,
    Search,
    Past(usize),
    Mic,
    Pause,
    Ask,
}

pub(crate) fn meet_link(input: &str) -> Option<String> {
    let input = input.trim();
    let code = input
        .strip_prefix("https://meet.google.com/")
        .unwrap_or(input)
        .trim_end_matches('/');
    let mut parts = code.split('-');
    let valid = [3, 4, 3].into_iter().all(|length| {
        parts.next().is_some_and(|part| {
            part.len() == length && part.bytes().all(|byte| byte.is_ascii_lowercase())
        })
    }) && parts.next().is_none();
    valid.then(|| format!("https://meet.google.com/{code}"))
}

fn label(value: &str) -> bool {
    if crate::terminal_text::needs_escape(value) {
        return false;
    }
    let value = value.trim_start();
    !value.contains(['@', '/', ':', '='])
        && !value.starts_with("sk-")
        && !value.starts_with("AIza")
        && !value
            .split_whitespace()
            .rev()
            .skip(1)
            .any(|word| word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TranscriptView {
    #[default]
    Both,
    Original,
    Translated,
}

impl TranscriptView {
    pub(super) fn cycle(self) -> Self {
        match self {
            Self::Both => Self::Original,
            Self::Original => Self::Translated,
            Self::Translated => Self::Both,
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Both => "Both",
            Self::Original => "Original",
            Self::Translated => "Translated",
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    screen: Screen,
    reader: Option<Box<engineering::Reader>>,
    bookmark: Option<engineering::Bookmark>,
    transcript_view: TranscriptView,
    selected: usize,
    pub(crate) room: Value,
    pub(crate) notes: Value,
    prompt: Option<PrivatePrompt>,
    speech: Editor,
    ask: Editor,
    question: String,
    back_to: Screen,
    editing: Option<Edit>,
    input: Editor,
    filter: String,
    only_marks: bool,
    marks: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    export_path: Option<String>,
    exporting: Option<String>,
    link: Editor,
    pub(crate) audience: Audience,
    search: Editor,
    searching: bool,
    history: Option<Vec<Value>>,
    past: Option<String>,
    history_error: Option<String>,
    last_audio: Option<String>,
    joining: Option<Value>,
    language: Option<&'static str>,
    scroll: Option<usize>,
    scroll_width: usize,
    review_size: (usize, usize),
    pub(crate) read_error: Option<String>,
    pub(crate) feedback: Option<String>,
    fresh: bool,
    serial: u64,
    pending: Option<Op>,
    queued: Option<Call>,
    refresh: Option<Instant>,
    watch: Option<Instant>,
    prefixed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Capabilities,
    Current,
    Snapshot,
    Intelligence,
    List,
    Review,
    Revise,
    Rename,
    Start,
    Join,
    Control,
    Prompt,
    Speak,
    Leave,
}

impl Op {
    fn writes(self) -> bool {
        !matches!(
            self,
            Self::Capabilities
                | Self::Current
                | Self::Snapshot
                | Self::Intelligence
                | Self::List
                | Self::Review
        )
    }

    fn name(self) -> &'static str {
        match self {
            Self::Capabilities => "meeting.capabilities",
            Self::Current | Self::Snapshot => "meeting.snapshot",
            Self::Intelligence => "meeting.intelligence",
            Self::List => "meeting.list",
            Self::Review => "meeting.review",
            Self::Revise => "meeting.revise",
            Self::Rename => "meeting.rename",
            Self::Start => "meeting.start",
            Self::Join => "meeting.join",
            Self::Control => "meeting.control",
            Self::Prompt => "meeting.prompt",
            Self::Speak => "meeting.speak",
            Self::Leave => "meeting.leave",
        }
    }
}

pub(crate) struct Job {
    serial: u64,
    call: Call,
    transfer: Option<(String, oneshot::Receiver<()>)>,
}

enum Answer {
    Text(Value),
    Preview(ycoding_client::meeting::Preview),
}

pub(crate) struct Outcome {
    serial: u64,
    result: Result<Answer, String>,
}

pub(crate) fn sanitize_request(operation: &str, body: &mut Value, matching_contract: bool) {
    let Some(map) = body.as_object_mut() else {
        return;
    };
    map.remove("include_voice_routes");
    map.remove("include_transcript_channels");
    if !matching_contract {
        return;
    }
    match operation {
        "meeting.capabilities" => {
            map.insert("include_voice_routes".into(), json!(true));
        }
        "meeting.snapshot" | "meeting.intelligence" => {
            map.insert("include_transcript_channels".into(), json!(true));
        }
        _ => {}
    }
}

fn retain_channels(previous: &Value, next: &mut Value) {
    if previous["meeting_id"].is_null() || previous["meeting_id"] != next["meeting_id"] {
        return;
    }
    let Some(prev_segments) = previous["segments"].as_array() else {
        return;
    };
    let Some(next_segments) = next["segments"].as_array_mut() else {
        return;
    };
    for segment in next_segments {
        let has_channel = [
            "original_text",
            "translated_text",
            "target_language",
            "provider",
            "model",
        ]
        .iter()
        .any(|key| segment.get(*key).is_some_and(|v| !v.is_null()));
        if has_channel {
            continue;
        }
        let Some(id) = field(segment, "id") else {
            continue;
        };
        let source = field(segment, "source");
        if let Some(old) = prev_segments
            .iter()
            .find(|old| field(old, "id") == Some(id) && field(old, "source") == source)
            && let Some(map) = segment.as_object_mut()
        {
            for key in [
                "original_text",
                "translated_text",
                "target_language",
                "provider",
                "model",
            ] {
                if let Some(value) = old.get(key).filter(|v| !v.is_null()) {
                    map.insert(key.into(), value.clone());
                }
            }
        }
    }
}

impl Job {
    fn preview_outcome(&self, response: ycoding_client::Domain) -> Outcome {
        Outcome {
            serial: self.serial,
            result: ycoding_client::meeting::Preview::from_domain(response, &self.call.request)
                .map(Answer::Preview)
                .map_err(str::to_owned),
        }
    }

    pub(crate) async fn perform(mut self, client: &Client) -> Outcome {
        if let Some((epoch, cancel)) = self.transfer.take() {
            let error = if !client.has_matching_contract() || epoch != client.source_epoch() {
                "Reconnect to the matching runtime and refresh this review.".into()
            } else {
                let read = wire::read_domain(
                    client,
                    self.call.operation,
                    self.call.scope.clone(),
                    wire::encode(self.call.request.clone()),
                );
                match select(cancel, std::pin::pin!(read)).await {
                    Either::Left(_) => "Preview cancelled".into(),
                    Either::Right((Ok(response), _)) => return self.preview_outcome(response),
                    Either::Right((Err(error), _)) => error.to_string(),
                }
            };
            return Outcome {
                serial: self.serial,
                result: Err(error),
            };
        }
        let Call {
            operation,
            scope,
            mut request,
        } = self.call;
        sanitize_request(operation, &mut request, client.has_matching_contract());
        let result = if matches!(operation, "meeting.review" | "meeting.revise")
            && !client.has_matching_contract()
        {
            Err(
                "Engineering review requires a matching YCoding runtime. Reconnect after updating."
                    .into(),
            )
        } else if operation == "meeting.revise" {
            client
                .call(operation, scope, wire::encode(request))
                .await
                .map_err(|e| wire::read_error(operation, e))
                .and_then(wire::decode)
                .map_err(|e| e.to_string())
        } else {
            wire::read(client, operation, scope, request)
                .await
                .map_err(|e| e.to_string())
        };
        Outcome {
            serial: self.serial,
            result: result.map(Answer::Text),
        }
    }
}

impl State {
    pub(crate) fn phase(&self) -> &str {
        field(&self.room, "phase").unwrap_or("unknown")
    }

    fn capture(&self) -> bool {
        self.room["meeting_id"].is_string()
            && field(&self.room, "mode") == Some("listen")
            && field(&self.room, "live_provider").is_none()
    }

    fn capture_state(&self) -> Option<&str> {
        field(&self.room, "capture_state")
    }

    pub(crate) fn capture_status(&self) -> Option<&'static str> {
        let state = self.capture_state()?;
        Some(match (self.phase(), state) {
            _ if !self.fresh => "Checking audio",
            ("ready", "pending") => CONSENT_PENDING,
            ("ready", "denied") => "Permission denied",
            ("ready", "unavailable") => "Source unavailable",
            ("listening", "silent") => "No audio detected",
            ("listening", "flowing") if self.has_audio() => "Audio flowing",
            ("listening", "paused") => "Paused",
            ("reconnecting", "lost") => "Source lost",
            _ => "Audio not confirmed",
        })
    }

    pub(crate) fn retry_capture(&self) -> bool {
        matches!(
            self.capture_state(),
            Some("denied" | "unavailable" | "lost")
        ) || self.capture() && self.is_disconnected()
    }

    pub(crate) fn home(&self) -> bool {
        self.screen == Screen::Room && self.room["meeting_id"].is_null()
    }

    fn list(&mut self, location: &Location) {
        let search = self.search.text();
        if search.encode_utf16().count() > 256 {
            self.history_error = Some("Search must be at most 256 characters".into());
            return;
        }
        self.history_error = None;
        self.request(
            location,
            Op::List,
            json!({"limit": 50, "search": search.trim()}),
        );
    }

    fn polling(&self) -> bool {
        self.active()
            || (self.capture() || self.capture_state().is_some()) && self.phase() == "ready"
    }

    pub(crate) fn active(&self) -> bool {
        matches!(
            self.phase(),
            "joining" | "waiting" | "listening" | "reconnecting" | "leaving"
        )
    }

    pub(crate) fn paused(&self) -> bool {
        self.capture_state() == Some("paused")
            || field(&self.room, "reason")
                .is_some_and(|reason| reason.trim().eq_ignore_ascii_case("paused"))
    }

    pub(crate) fn is_disconnected(&self) -> bool {
        if self.phase() == "reconnecting" {
            return true;
        }
        let reason = field(&self.room, "reason")
            .unwrap_or_default()
            .to_ascii_lowercase();
        reason.contains("disconnect")
            || reason.contains("interrupted")
            || reason.contains("track lost")
    }

    pub(crate) fn live_partial(&self) -> Option<&str> {
        if let Some(id) = field(&self.room, "partial_segment_id")
            && self.notes["meeting_id"] == self.room["meeting_id"]
            && self.notes["segments"]
                .as_array()
                .is_some_and(|segments| segments.iter().any(|seg| field(seg, "id") == Some(id)))
        {
            return None;
        }
        if !self.live()
            || self.paused()
            || self.is_disconnected()
            || self.capture_state().is_some_and(|state| state != "flowing")
        {
            return None;
        }
        field(&self.room, "partial_transcript").filter(|text| !text.trim().is_empty())
    }

    pub(crate) fn has_audio(&self) -> bool {
        if !self.live() || self.paused() || self.is_disconnected() {
            return false;
        }
        if let Some(state) = self.capture_state() {
            return state == "flowing";
        }
        if self.live_partial().is_some() {
            return true;
        }
        if self.notes["meeting_id"].is_null() || self.notes["meeting_id"] != self.room["meeting_id"]
        {
            return false;
        }
        self.notes["segments"].as_array().is_some_and(|segments| {
            segments
                .iter()
                .rev()
                .take_while(|seg| {
                    field(seg, "source") != Some("gap")
                        && !self
                            .last_audio
                            .as_deref()
                            .is_some_and(|id| field(seg, "id") == Some(id))
                })
                .any(|seg| {
                    matches!(
                        field(seg, "source"),
                        Some("remote" | "microphone" | "system")
                    ) && field(seg, "text").is_some_and(|t| !t.trim().is_empty())
                })
        })
    }

    pub(crate) fn live_translate_active(&self) -> bool {
        field(&self.room, "live_model") == Some(TRANSLATE)
    }

    fn participant_issue(&self, caps: &Capabilities) -> Option<&'static str> {
        let selected = |name, fallback| {
            (self.phase() == "ready")
                .then(|| field(&self.room, name))
                .flatten()
                .or(fallback)
        };
        let model = selected("live_model", caps.meeting_model.as_deref());
        if model == Some(TRANSLATE) {
            return Some(PRIVATE_ONLY);
        }
        let profile = selected("live_profile", caps.meeting_profile.as_deref());
        if model.is_none_or(|v| v.trim().is_empty()) || profile.is_none_or(|v| v.trim().is_empty())
        {
            return Some("Choose a compatible speech profile for Participant.");
        }
        None
    }

    fn live(&self) -> bool {
        self.phase() == "listening" && self.fresh
    }

    pub(crate) fn can_speak(&self) -> bool {
        self.live()
            && !self.live_translate_active()
            && self.capture_state().is_none()
            && !self.paused()
            && !self.is_disconnected()
            && self.room["muted"] == false
            && self.room["speaking_enabled"] == true
            && self.room["speaking"] == false
            && matches!(field(&self.room, "mode"), Some("when-addressed" | "active"))
    }

    fn return_to_room(&mut self, item: Item) {
        self.screen = Screen::Room;
        self.selected = presentation::items(self)
            .iter()
            .position(|&i| i == item)
            .unwrap_or_default();
        self.speech.clear();
    }

    pub(crate) fn writing(&self) -> bool {
        self.pending.is_some_and(Op::writes)
    }

    fn reading(&self) -> bool {
        matches!(
            self.screen,
            Screen::Transcript | Screen::Notes | Screen::Actions
        )
    }

    fn queue(&mut self, op: Op, call: Call) {
        self.serial = self.serial.wrapping_add(1);
        self.pending = Some(op);
        self.queued = Some(call);
        self.refresh = None;
        self.watch = None;
    }

    fn request(&mut self, location: &Location, op: Op, mut body: Value) {
        if !matches!(
            op,
            Op::Capabilities | Op::Start | Op::Current | Op::List | Op::Review | Op::Revise
        ) && !(op == Op::Rename && self.reader.is_some())
        {
            if let Some(id) = self.id() {
                body["meeting_id"] = json!(id);
            } else if op != Op::Snapshot {
                return;
            }
        }
        if op.writes() {
            let Ok(id) = crate::launch::random_hex() else {
                self.feedback = Some("Could not create a request ID".into());
                return;
            };
            self.feedback = None;
            if self.capture_state().is_some() && matches!(op, Op::Control | Op::Join | Op::Leave) {
                self.fresh = false;
            }
            body["request_id"] = json!(id);
        }
        body["query"] = json!({});
        sanitize_request(op.name(), &mut body, true);
        self.queue(
            op,
            Call {
                operation: op.name(),
                scope: Scope::Location(location.clone()),
                request: body,
            },
        );
    }

    fn start_capture(
        &mut self,
        location: &Location,
        model: Option<Value>,
        source: &str,
        mic: bool,
    ) {
        if self.phase() == "ready" {
            self.offer_audio(location, source, mic);
            return;
        }
        let mut body = start_body(model);
        body["capture_source"] = json!(source);
        body["include_mic"] = json!(mic);
        self.request(location, Op::Start, body);
    }

    fn offer_audio(&mut self, location: &Location, source: &str, include_mic: bool) {
        self.request(
            location,
            Op::Control,
            json!({
                "action":"capture", "capture_source":source, "include_mic":include_mic
            }),
        );
    }

    pub(crate) fn disconnected(&mut self) {
        if let Some(reader) = self.reader.as_mut() {
            reader.disconnected();
            self.serial = self.serial.wrapping_add(1);
            self.pending = None;
            self.queued = None;
            self.prefixed = false;
            self.fresh = false;
            self.refresh = None;
            self.watch = None;
            return;
        }
        self.joining = None;
        if self.writing() {
            if self.pending == Some(Op::Start) {
                self.forget_room();
            }
            self.feedback = Some("Outcome unknown · check the room before acting again".into());
            self.screen = Screen::Room;
            self.selected = 0;
            self.speech.clear();
        } else if self.screen == Screen::Review {
            self.screen = Screen::Speech;
        }
        self.pending = None;
        self.queued = None;
        self.fresh = false;
        self.refresh = Some(Instant::now());
    }

    fn forget_room(&mut self) {
        let feedback = self.feedback.take();
        self.reset_reader();
        self.feedback = feedback;
        self.prompt = None;
        self.room = Value::Null;
        self.read_error = None;
        self.notes = Value::Null;
        self.last_audio = None;
        self.past = None;
        self.searching = false;
        self.speech.clear();
        self.screen = Screen::Room;
        self.selected = 0;
    }
}

pub(crate) fn reset(app: &mut App) {
    if matches!(app.modal, Modal::Meeting) {
        app.modal = Modal::None;
    }
    app.capabilities = Capabilities::default();
    app.meeting = State {
        serial: app.meeting.serial,
        ..State::default()
    };
}

pub(crate) fn open_review(app: &mut App, entry: Entry) {
    if app.meeting.writing() || app.meeting.reader.is_some() || app.meeting.polling() {
        return;
    }
    let external = !matches!(app.modal, Modal::Meeting);
    if external {
        app.remember_page();
        app.modal = Modal::Meeting;
    }
    engineering::open(app, entry, external);
}

pub(crate) fn open(app: &mut App) {
    app.modal = Modal::Meeting;
    if app.meeting.writing() {
        return;
    }
    if app.meeting.capture() && app.meeting.phase() == "left" {
        app.meeting.forget_room();
    }
    if app.meeting.past.is_some() {
        app.meeting.notes = Value::Null;
    }
    app.meeting.reset_reader();
    app.meeting.selected = 0;
    app.meeting.prefixed = false;
    app.meeting.history = None;
    app.meeting.history_error = None;
    app.meeting.search.clear();
    app.meeting.searching = false;
    app.meeting.past = None;
    app.meeting.read_error = None;
    app.meeting.speech.clear();
    app.meeting.fresh = false;
    app.meeting.screen = Screen::Room;
    if !app.capabilities.loaded || app.capabilities.error.is_some() {
        app.meeting
            .request(&app.location, Op::Capabilities, json!({}));
    } else {
        app.meeting.request(&app.location, Op::Current, json!({}));
    }
}

pub(crate) fn attached(app: &App) -> bool {
    app.id.is_some() && app.id.as_deref() == field(&app.meeting.room, "session_id")
}

pub(crate) fn live_audio(app: &App) -> bool {
    app.online
        && attached(app)
        && app.meeting.has_audio()
        && (app.meeting.capture_state().is_some() || app.meeting.live_partial().is_some())
}

pub(crate) fn chat_label(app: &App) -> Option<String> {
    if !attached(app) {
        return None;
    }
    let state = &app.meeting;
    let phase = if let Some(message) = &state.feedback {
        terminal::safe(message)
    } else if !state.fresh {
        "sync pending".into()
    } else if let Some(status) = state.capture_status() {
        status.into()
    } else if matches!(state.phase(), "denied" | "failed")
        && let Some(reason) = field(&state.room, "reason")
    {
        terminal::safe(&format!("{} · {reason}", state.phase()))
    } else {
        terminal::safe(state.phase())
    };
    let mic = if !state.fresh {
        ""
    } else if state.paused() {
        " · paused"
    } else if state.room["muted"] == true {
        " · muted"
    } else if state.room["speaking"] == true {
        " · speaking"
    } else {
        ""
    };
    Some(format!("Private · /meetings · {phase}{mic}"))
}

pub(crate) fn refresh_at(app: &App) -> Option<Instant> {
    if app.online
        && app.meeting.reader.is_none()
        && (matches!(app.modal, Modal::Meeting) || watching(app).is_some() || attached(app))
    {
        app.meeting.refresh
    } else {
        None
    }
}

pub(crate) fn watch_at(app: &App) -> Option<Instant> {
    let state = &app.meeting;
    if app.online
        && state.reader.is_none()
        && matches!(app.modal, Modal::Meeting)
        && state.screen == Screen::Room
        && state.pending.is_none()
        && !state.polling()
        && !state.searching
    {
        state.watch
    } else {
        None
    }
}

pub(crate) fn due(app: &mut App, now: Instant) -> Option<Job> {
    engineering::expire_preview(app);
    if !app.online {
        return None;
    }
    if watch_at(app).is_some_and(|at| at <= now) {
        app.meeting.watch = None;
        app.meeting.request(&app.location, Op::Current, json!({}));
    }
    if refresh_at(app).is_some_and(|at| at <= now) {
        let state = &mut app.meeting;
        let op = if state.capture() {
            Op::Current
        } else {
            Op::Snapshot
        };
        state.request(&app.location, op, json!({}));
    }
    let state = &mut app.meeting;
    let call = state.queued.take()?;
    let transfer = if call.request["preview"] == true {
        Some(state.reader.as_mut()?.take_transfer()?)
    } else {
        None
    };
    Some(Job {
        serial: state.serial,
        call,
        transfer,
    })
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) -> Option<String> {
    engineering::expire_preview(app);
    let visible = matches!(app.modal, Modal::Meeting);
    let detail = watching(app);
    let state = &mut app.meeting;
    if state.serial != outcome.serial {
        return None;
    }
    let op = state.pending.take()?;
    if op == Op::Revise && state.reader.as_ref().is_some_and(|r| r.previewing()) {
        engineering::complete_preview(state, outcome.result);
        return None;
    }
    let result = match outcome.result {
        Ok(Answer::Text(value)) => Ok(value),
        Ok(Answer::Preview(_)) => return None,
        Err(error) => Err(error),
    };
    if matches!(op, Op::Review | Op::Revise | Op::Rename) && state.reader.is_some() {
        engineering::apply(state, &app.location, op, result);
        return None;
    }
    if op == Op::Prompt {
        let Some(prompt) = &mut state.prompt else {
            return None;
        };
        if prompt.serial != outcome.serial
            || state.room["meeting_id"] != prompt.target.room
            || state.room["session_id"] != prompt.target.session
        {
            return None;
        }
        match &result {
            Ok(value)
                if value["meeting_id"] == prompt.target.room
                    && value["session_id"] == prompt.target.session =>
            {
                prompt.accepted = true;
                state.feedback = Some("Question sent to the private Session.".into());
            }
            _ => {
                state.feedback=Some("Question not confirmed. Check the private Session before composing another question.".into());
                state.fresh = false;
                state.request(&app.location, Op::Current, json!({}));
                return None;
            }
        }
    }
    if op == Op::Rename {
        match result {
            Ok(value)
                if field(&value, "meeting_id") == state.id()
                    && field(&value, "title").is_some() =>
            {
                if let Some(rows) = state.history.as_mut()
                    && let Some(row) = rows
                        .iter_mut()
                        .find(|row| row["meeting_id"] == value["meeting_id"])
                {
                    row["title"] = value["title"].clone();
                }
                if state.room["meeting_id"] == value["meeting_id"] {
                    state.room["title"] = value["title"].clone();
                }
                state.editing = None;
                state.feedback = None;
            }
            Ok(_) => state.feedback = Some("Rename did not match this meeting".into()),
            Err(error) => state.feedback = Some(error),
        }
        if state.polling() {
            state.refresh = Some(Instant::now() + Duration::from_secs(2));
        }
        state.watch = Some(Instant::now() + Duration::from_secs(3));
        return None;
    }
    if op == Op::List {
        match result {
            Ok(value) => {
                let list = value.as_array().or_else(|| value["meetings"].as_array());
                let rows = list
                    .into_iter()
                    .flatten()
                    .filter(|item| field(item, "meeting_id").is_some())
                    .cloned()
                    .collect::<Vec<_>>();
                let select_first = !state.search.text().is_empty() && !rows.is_empty();
                state.history = Some(rows);
                if select_first {
                    state.return_to_room(Item::Past(0));
                }
            }
            Err(error) => state.history_error = Some(error),
        }
        state.watch = Some(Instant::now() + Duration::from_secs(3));
        return None;
    }
    let mut value = match result {
        Ok(value) => {
            if !op.writes() && (op == Op::Intelligence || !state.reading()) {
                state.read_error = None;
            }
            value
        }
        Err(error) => {
            if op == Op::Capabilities {
                app.capabilities.record_error(&error);
            }
            if op.writes() {
                state.feedback = Some(error);
            } else {
                state.read_error = Some(error);
                if state.polling() && matches!(op, Op::Snapshot | Op::Current | Op::Intelligence) {
                    state.refresh = Some(Instant::now() + Duration::from_secs(2));
                }
            }
            if op == Op::Speak {
                state.screen = Screen::Room;
                state.selected = 0;
            }
            if matches!(op, Op::Snapshot | Op::Current) {
                state.watch = Some(Instant::now() + Duration::from_secs(3));
            }
            if op.writes() || matches!(op, Op::Snapshot | Op::Current) {
                state.fresh = false;
                if state.screen == Screen::Review {
                    state.screen = Screen::Speech;
                    state.selected = 0;
                    if state.feedback.is_none() {
                        state.feedback = Some("Room changed · speech was not sent".into());
                    }
                }
                if op == Op::Start {
                    state.joining = None;
                    state.forget_room();
                }
                if op.writes() {
                    let read = if state.capture() {
                        Op::Current
                    } else {
                        Op::Snapshot
                    };
                    state.request(&app.location, read, json!({}));
                }
            }
            return None;
        }
    };
    if op == Op::Capabilities {
        let previous_issue =
            (!app.capabilities.voice_ready()).then(|| app.capabilities.voice_issue());
        app.capabilities = Capabilities::from_value(value);
        app.voice.sync_capabilities(&app.capabilities);
        if app.capabilities.voice_ready()
            && let Some(issue) = previous_issue
        {
            crate::interaction::clear_notice_if(app, &issue);
        }
        if app.capabilities.meeting_ready() {
            app.meeting.feedback = None;
        }
        if (visible || detail.is_some()) && !app.meeting.fresh {
            app.meeting.request(&app.location, Op::Current, json!({}));
        }
        return None;
    }
    if op == Op::Intelligence {
        if field(&value, "meeting_id") != state.id() {
            state.read_error = Some("Evidence belongs to a different meeting".into());
        } else {
            let live_translate = state.live_translate_active();
            if state.screen == Screen::Transcript
                && let Some(top) = state.scroll.as_mut()
                && let Some(first) = field(&value["segments"][0], "id")
                && let Some(previous) = state.notes["segments"].as_array()
            {
                for segment in previous
                    .iter()
                    .take_while(|s| field(s, "id") != Some(first))
                {
                    if *top == 0 {
                        break;
                    }
                    let lines = presentation::segment_lines(
                        segment,
                        state.scroll_width,
                        live_translate,
                        state.transcript_view,
                        state.language,
                    );
                    if lines > 0 {
                        *top = top.saturating_sub(lines);
                    }
                }
            }
            let mut next = value;
            retain_channels(&state.notes, &mut next);
            state.notes = next;
        }
    } else {
        if op == Op::Current
            && state.capture()
            && (value["phase"] == "idle"
                || matches!(field(&value, "phase"), Some("left" | "failed" | "denied"))
                    && value["meeting_id"] != state.room["meeting_id"])
        {
            if state.phase() == "left" {
                state.watch = Some(Instant::now() + Duration::from_secs(3));
                return None;
            }
            value = state.room.clone();
            value["phase"] = json!("left");
            value["reason"] = Value::Null;
            value["capture_state"] = Value::Null;
            value["muted"] = json!(false);
        }
        if op == Op::Current
            && (value["meeting_id"] != state.room["meeting_id"]
                || value["session_id"] != state.room["session_id"])
        {
            state.forget_room();
            state.feedback = None;
        }
        if op != Op::Start
            && state.room["meeting_id"].is_string()
            && (state.room["meeting_id"] != value["meeting_id"]
                || state.room["session_id"] != value["session_id"]
                || state.room["revision"].as_u64() > value["revision"].as_u64())
        {
            state.feedback = Some("Room changed · refresh Meetings".into());
            state.watch = Some(Instant::now() + Duration::from_secs(3));
            if state.polling() {
                state.refresh = Some(Instant::now() + Duration::from_secs(2));
            }
            state.fresh = false;
            if state.screen == Screen::Review {
                state.screen = Screen::Speech;
                state.selected = 0;
            }
            return None;
        }
        let selected = presentation::items(state).get(state.selected).copied();
        let previous_mode = field(&state.room, "mode").map(str::to_owned);
        state.room = value;
        if matches!(state.phase(), "denied" | "failed" | "left") || state.retry_capture() {
            state.feedback = None;
        }
        if state.screen == Screen::Room {
            state.selected = selected
                .and_then(|id| presentation::items(state).iter().position(|&i| i == id))
                .unwrap_or_default();
        }
        state.fresh = true;
        if state.screen == Screen::Review
            && (!state.can_speak() || previous_mode.as_deref() != field(&state.room, "mode"))
        {
            state.screen = Screen::Speech;
            state.selected = 0;
            state.feedback = Some("Room changed · speech was not sent".into());
        }
    }
    if op == Op::Join {
        state.link.clear();
        state.audience = Audience::default();
    }
    if op == Op::Start {
        state.reset_reader();
        if state.joining.is_none() && state.capture_state().is_none() {
            state.feedback = Some("Audio sharing was not confirmed by the runtime".into());
        }
        state.past = None;
        state.last_audio = None;
        state.notes = Value::Null;
        state.screen = Screen::Room;
        state.selected = 0;
    }
    if state.paused() || state.is_disconnected() {
        state.last_audio = state.notes["segments"]
            .as_array()
            .and_then(|segments| segments.last())
            .and_then(|seg| field(seg, "id"))
            .map(str::to_owned);
    }
    if state.polling() {
        state.refresh = Some(Instant::now() + Duration::from_secs(2));
    }
    state.watch = Some(Instant::now() + Duration::from_secs(3));
    if detail.is_some_and(reads_evidence)
        && state.past.is_none()
        && state.id().is_some()
        && matches!(op, Op::Current | Op::Snapshot | Op::Leave)
    {
        state.request(&app.location, Op::Intelligence, json!({}));
    } else if visible && state.capture() && state.phase() == "left" && op != Op::Intelligence {
        state.screen = Screen::Notes;
        state.scroll = Some(0);
        state.request(&app.location, Op::Intelligence, json!({}));
    } else if visible
        && state.home()
        && op == Op::Current
        && state.history.is_none()
        && state.history_error.is_none()
        && app.capabilities.meeting_ready()
    {
        state.list(&app.location);
    } else if matches!(op, Op::Snapshot | Op::Current)
        && visible
        && (state.reading() || matches!(state.screen, Screen::Activity | Screen::Ask))
    {
        state.request(&app.location, Op::Intelligence, json!({}));
    }
    if op == Op::Start
        && let Some(body) = state.joining.take()
        && state.phase() == "ready"
    {
        if body["mode"] == "when-addressed"
            && let Some(issue) = state.participant_issue(&app.capabilities)
        {
            state.feedback = Some(issue.into());
            if visible {
                state.screen = Screen::Link;
            }
            return None;
        }
        state.request(&app.location, Op::Join, body);
    }
    if op == Op::Start && visible {
        return field(&state.room, "session_id").map(str::to_owned);
    }
    None
}

pub(crate) enum Next {
    None,
    Chat(String),
    Copy(String),
    Export(&'static str, String),
    Recaps,
    Defaults,
}

fn start_body(model: Option<Value>) -> Value {
    let mut body = json!({});
    if let Some(model) = model {
        body["engineering_model"] = model;
    }
    body
}

fn link_submit_hint(app: &App) -> Option<String> {
    app.keymap
        .display("dialog.select.submit")
        .split(", ")
        .find(|binding| {
            !binding
                .split(' ')
                .any(|key| matches!(key, "" | "tab" | "shift+tab" | "escape" | "⌃c"))
        })
        .map(str::to_owned)
}

fn join_link(app: &mut App) {
    let (source, include_mic) = audio_choice(app);
    join_with(app, source, include_mic);
}

fn join_with(app: &mut App, source: &str, include_mic: bool) {
    let model = crate::target::model(app);
    let state = &mut app.meeting;
    let Some(meet) = meet_link(&state.link.text()) else {
        state.feedback = Some("Expected a Google Meet code or canonical HTTPS URL".into());
        return;
    };
    if !app.online || !state.fresh {
        state.feedback = Some("Refresh Meetings before using this control".into());
        return;
    }
    if state.active() {
        state.feedback = Some("Stop the current capture before joining".into());
        return;
    }
    if state.audience == Audience::Participant
        && let Some(issue) = state.participant_issue(&app.capabilities)
    {
        state.feedback = Some(issue.into());
        return;
    }
    let body = json!({
        "meet": meet,
        "source": source,
        "include_mic": include_mic,
        "speaking_enabled": false,
        "mode": match state.audience {
            Audience::Participant => "when-addressed",
            Audience::Copilot => "private",
        },
    });
    state.return_to_room(Item::Join);
    if state.phase() == "ready" {
        state.request(&app.location, Op::Join, body);
    } else {
        state.joining = Some(body);
        state.request(&app.location, Op::Start, start_body(model));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edit {
    Find,
    Rename,
    Export,
}

impl State {
    pub(crate) fn id(&self) -> Option<&str> {
        self.past
            .as_deref()
            .or_else(|| field(&self.room, "meeting_id"))
    }

    fn title(&self) -> &str {
        self.past
            .as_ref()
            .and_then(|id| {
                self.history
                    .as_deref()?
                    .iter()
                    .find(|item| field(item, "meeting_id") == Some(id.as_str()))
            })
            .and_then(|item| field(item, "title"))
            .or_else(|| field(&self.room, "title"))
            .unwrap_or("Meeting")
    }

    fn reset_reader(&mut self) {
        self.reader = None;
        self.ask.clear();
        self.question.clear();
        self.editing = None;
        self.input.clear();
        self.filter.clear();
        self.only_marks = false;
        self.export_path = None;
        self.feedback = None;
    }

    fn segments(&self) -> &[Value] {
        if self.id() != field(&self.notes, "meeting_id") {
            return &[];
        }
        self.notes["segments"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn marked(&self, segment: &Value) -> bool {
        self.id()
            .and_then(|id| self.marks.get(id))
            .is_some_and(|marks| field(segment, "id").is_some_and(|key| marks.contains(key)))
    }

    fn matches_segment(&self, segment: &Value) -> bool {
        (!self.only_marks || self.marked(segment))
            && (self.filter.is_empty()
                || ["text", "original_text", "translated_text"]
                    .iter()
                    .any(|key| {
                        field(segment, key)
                            .is_some_and(|text| text.to_lowercase().contains(&self.filter))
                    }))
    }

    fn evidence(&self) -> Vec<usize> {
        let query = self.question.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let ignored = "the and for with that this from about our your who what when where why how did does are was were will have has had can not into out any all";
        let terms = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| {
                s.chars().count() >= 3 && !ignored.split_whitespace().any(|stop| stop == *s)
            })
            .collect::<std::collections::BTreeSet<_>>();
        let mut best = 0;
        let mut found = Vec::new();
        for (i, seg) in self.segments().iter().enumerate() {
            if !matches!(
                field(seg, "source"),
                Some("chat" | "remote" | "microphone" | "system")
            ) || field(seg, "id").is_none()
            {
                continue;
            }
            let text = field(seg, "text").unwrap_or_default().to_lowercase();
            let score = if text.contains(&query) {
                terms.len() + 1
            } else {
                terms.iter().filter(|term| text.contains(**term)).count()
            };
            if score > best {
                best = score;
                found.clear();
            }
            if best > 0 && score == best && found.len() < 5 {
                found.push(i);
            }
        }
        found
    }

    fn open_evidence(&mut self, index: usize, size: (usize, usize)) {
        self.filter.clear();
        self.only_marks = false;
        self.transcript_view = TranscriptView::Both;
        self.screen = Screen::Transcript;
        self.scroll = Some(presentation::segment_position(self, index, size));
    }

    fn export(&self, transcript: bool) -> String {
        if self.id() != field(&self.notes, "meeting_id") {
            return self.title().to_owned();
        }
        Self::export_record(self.title(), &self.notes, transcript)
    }

    pub(crate) fn export_record(title: &str, notes: &Value, transcript: bool) -> String {
        let mut lines = vec![title.to_owned(), String::new()];
        if transcript {
            for item in notes["segments"].as_array().into_iter().flatten() {
                lines.push(presentation::segment_meta_parts(item).join(" · "));
                if let Some(text) = field(item, "text") {
                    lines.push(text.to_owned());
                }
                for key in ["original_text", "translated_text"] {
                    if let Some(extra) = field(item, key)
                        && Some(extra) != field(item, "text")
                    {
                        lines.push(extra.to_owned());
                    }
                }
                lines.push(String::new());
            }
        } else {
            for key in ["summary", "plan"] {
                if let Some(text) = field(notes, key) {
                    lines.push(text.to_owned());
                }
            }
            for (key, heading) in [("findings", "Findings"), ("proposals", "Next steps")] {
                if let Some(items) = notes[key].as_array().filter(|items| !items.is_empty()) {
                    lines.push(format!("\n{heading}"));
                    for item in items {
                        if let Some(text) = field(item, "text") {
                            lines.push(format!(
                                "{} · {text}",
                                field(item, "status").unwrap_or("open")
                            ));
                        }
                    }
                }
            }
        }
        lines.join("\n")
    }

    fn editing_key(&mut self, place: &Location, key: Key) -> Next {
        let Some(edit) = self.editing else {
            return Next::None;
        };
        if matches!(key, Key::Escape | Key::Ctrl('c')) {
            self.editing = None;
            self.feedback = None;
            return Next::None;
        }
        if edit == Edit::Export {
            let transcript = match key {
                Key::Char('1') => false,
                Key::Char('2') => true,
                _ => return Next::None,
            };
            self.editing = None;
            let text = self.export(transcript);
            if text.trim() == self.title().trim() {
                self.feedback = Some("No retained text to export".into());
                return Next::None;
            }
            let kind = if transcript {
                "meeting-transcript"
            } else {
                "meeting-summary"
            };
            return Next::Export(kind, text);
        }
        if key != Key::Enter {
            self.input.edit(key);
            return Next::None;
        }
        let value = self.input.text();
        let text = value.trim();
        if edit == Edit::Rename {
            if text.is_empty() || text.encode_utf16().count() > 256 || terminal::safe(text) != text
            {
                self.feedback = Some("Enter 1–256 characters without controls".into());
            } else {
                self.request(place, Op::Rename, json!({"title":text}));
            }
        } else {
            self.filter = text.to_lowercase();
            self.scroll = Some(0);
            self.editing = None;
        }
        Next::None
    }

    pub(crate) fn start_export(&mut self, id: &str) -> bool {
        if self.exporting.is_some() {
            return false;
        }
        self.exporting = Some(id.into());
        self.feedback = None;
        true
    }

    pub(crate) fn export_done(&mut self, id: &str, result: std::io::Result<String>) {
        if self.exporting.as_deref() == Some(id) {
            self.exporting = None;
        } else if self.id() != Some(id) {
            return;
        }
        self.feedback = Some(match result {
            Ok(path) => {
                self.export_path = Some(path.clone());
                format!("Saved · x Copy path · {path}")
            }
            Err(error) => format!("Export failed: {error}"),
        });
    }
}

fn toggle_pause(app: &mut App) {
    let state = &mut app.meeting;
    if !app.online || !state.fresh {
        state.feedback = Some("Refresh Meetings before using this control".into());
        return;
    }
    if !state.capture() && state.capture_state() == Some("pending") {
        return;
    }
    if state.retry_capture() && !state.capture() && !app.capabilities.meeting_ready() {
        state.feedback = Some(app.capabilities.meeting_issue());
    } else if state.polling() && state.phase() != "leaving" {
        let action = if state.retry_capture() {
            "retry"
        } else if state.paused() {
            "resume"
        } else {
            "pause"
        };
        state.request(&app.location, Op::Control, json!({"action":action}));
    }
}

fn audio_choice(app: &App) -> (&'static str, bool) {
    let state = &app.meeting;
    if state.capture_state().is_none() {
        return crate::controls::capture_defaults(app);
    }
    let source = if state.room["source"] == "system-audio" {
        "system-audio"
    } else {
        "meet-tab"
    };
    (source, state.room["include_mic"] == true)
}

fn activate(app: &mut App, item: Item) -> Next {
    let (source, include_mic) = audio_choice(app);
    match item {
        Item::Engineering | Item::Import | Item::Passive => {
            open_review(
                app,
                match item {
                    Item::Import => Entry::Import,
                    Item::Passive => Entry::Passive,
                    _ => Entry::History,
                },
            );
            return Next::None;
        }
        Item::Share | Item::Source | Item::Mic => {
            let source = match (item, source) {
                (Item::Source, "meet-tab") => "system-audio",
                (Item::Source, _) => "meet-tab",
                _ => source,
            };
            let include_mic = if item == Item::Mic {
                !include_mic
            } else {
                include_mic
            };
            if app.meeting.capture_state().is_none() {
                let (name, value) = if item == Item::Mic {
                    ("include_mic", json!(include_mic))
                } else {
                    ("source", json!(source))
                };
                if let Err(error) = app.settings.update(&["meeting", name], value) {
                    app.meeting.feedback = Some(format!("Could not save: {error}"));
                }
            } else if !app.online || !app.meeting.fresh {
                app.meeting.feedback = Some("Refresh Meetings before using this control".into());
            } else if !app.capabilities.meeting_ready() {
                app.meeting.feedback = Some(app.capabilities.meeting_issue());
            } else if !matches!(
                field(&app.meeting.room, "source"),
                Some("meet-tab" | "system-audio")
            ) {
                app.meeting.feedback = Some("Refresh Meetings to confirm the audio source".into());
            } else if !app.meeting.capture() {
                app.meeting.offer_audio(&app.location, source, include_mic);
            }
            return Next::None;
        }
        Item::Ask => {
            let state = &mut app.meeting;
            state.back_to = state.screen;
            state.screen = Screen::Ask;
            state.question.clear();
            state.ask.clear();
            state.request(&app.location, Op::Intelligence, json!({}));
            return Next::None;
        }
        Item::Pause => {
            toggle_pause(app);
            return Next::None;
        }
        _ => {}
    }
    let model = crate::target::model(app);
    let ready_to_start = app.capabilities.meeting_ready();
    let issue = app.capabilities.meeting_issue();
    let capabilities_loaded = app.capabilities.loaded && app.capabilities.error.is_none();
    let follow = crate::controls::follow_transcript(app);
    let language = crate::controls::transcript_language(app);
    let state = &mut app.meeting;
    let place = &app.location;
    let ready = state.phase() == "ready";
    match item {
        Item::Engineering | Item::Import | Item::Passive => unreachable!(),
        Item::Recent => return Next::Recaps,
        Item::Search => {
            state.searching = true;
            state.search.select_all();
        }
        Item::Past(index) => {
            if let Some(id) = state
                .history
                .as_ref()
                .and_then(|rows| rows.get(index))
                .and_then(|row| field(row, "meeting_id"))
            {
                state.past = Some(id.to_owned());
                state.reset_reader();
                state.notes = Value::Null;
                state.screen = Screen::Notes;
                state.scroll = Some(0);
                state.request(place, Op::Intelligence, json!({}));
            }
        }
        Item::Refresh => {
            state.feedback = None;
            state.history_error = None;
            state.history = None;
            state.request(place, Op::Current, json!({}));
        }
        Item::Chat => {
            if let Some(id) = field(&state.room, "session_id") {
                return Next::Chat(id.to_owned());
            }
        }
        Item::Activity => {
            state.screen = Screen::Activity;
            state.scroll = Some(0);
            state.request(place, Op::Intelligence, json!({}));
        }
        Item::Transcript | Item::Notes => {
            state.screen = if item == Item::Transcript {
                Screen::Transcript
            } else {
                Screen::Notes
            };
            state.scroll = (item == Item::Notes || !follow).then_some(0);
            if state.language != language {
                state.language = language;
                state.transcript_view = if language.is_some() {
                    TranscriptView::Translated
                } else {
                    TranscriptView::Both
                };
            }
            state.request(place, Op::Intelligence, json!({}));
        }
        Item::Join => {
            if !ready_to_start {
                state.feedback = Some(issue);
            } else if !app.online || !state.fresh {
                state.feedback = Some("Refresh Meetings before using this control".into());
            } else {
                state.feedback = None;
                state.screen = Screen::Link;
            }
        }
        Item::Start => {
            state.joining = None;
            if !ready_to_start {
                state.feedback = Some(issue);
                if app.online && !capabilities_loaded {
                    state.request(place, Op::Capabilities, json!({}));
                }
                return Next::None;
            }
            if !app.online {
                state.feedback = Some("Offline · controls unavailable".into());
                return Next::None;
            }
            if !state.fresh || state.active() {
                state.feedback = Some("Refresh Meetings before using this control".into());
                return Next::None;
            }
            state.start_capture(place, model, source, include_mic);
        }
        _ if !app.online || !state.fresh => {
            state.feedback = Some("Refresh Meetings before using this control".into())
        }
        Item::Speak | Item::Enable | Item::Mode if state.live_translate_active() => {
            state.feedback =
                Some("Live translation is private. Public speech is unavailable.".into());
        }
        Item::Speak if state.can_speak() => {
            state.screen = Screen::Speech;
            state.speech.clear();
        }
        Item::Speak => {
            state.feedback =
                Some("Speak needs live audio, speech enabled and an unmuted voice mode".into())
        }
        Item::Leave if state.active() || ready => state.request(place, Op::Leave, json!({})),
        Item::Mute | Item::Interrupt | Item::Enable | Item::Mode
            if state.active() && state.phase() != "leaving" =>
        {
            let action = match item {
                Item::Mute if state.room["muted"] == true => "unmute",
                Item::Mute => "mute",
                Item::Enable if state.room["speaking_enabled"] == true => "disable-speaking",
                Item::Enable => "enable-speaking",
                Item::Interrupt => "interrupt",
                _ => "mode",
            };
            let mut body = json!({"action":action});
            if item == Item::Mode {
                let mode = MODES
                    .iter()
                    .position(|(m, _)| state.room["mode"] == *m)
                    .unwrap_or_default();
                body["mode"] = json!(MODES[(mode + 1) % MODES.len()].0);
            }
            state.request(place, Op::Control, body);
        }
        _ => state.feedback = Some("Not available in this meeting state".into()),
    }
    Next::None
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    use SelectAction::{End, Home, Next as Down, PageDown, PageUp, Previous, Submit};
    if app.meeting.reader.is_some() {
        return engineering::key(app, key, size);
    }
    if app.meeting.writing() {
        return Next::None;
    }
    if matches!(
        key,
        Key::MouseDown { .. }
            | Key::MouseDrag { .. }
            | Key::MouseMove { .. }
            | Key::MenuClick { .. }
    ) {
        return Next::None;
    }
    if key == Key::Char(' ')
        && app.meeting.screen == Screen::Room
        && !app.meeting.searching
        && app.meeting.editing.is_none()
        && app.meeting.active()
    {
        toggle_pause(app);
        return Next::None;
    }
    if app.meeting.editing.is_some() {
        return app.meeting.editing_key(&app.location, key);
    }
    if app.meeting.home() {
        let state = &mut app.meeting;
        if state.searching {
            match key {
                Key::Escape | Key::Ctrl('c') => {
                    state.searching = false;
                    state.search.clear();
                    state.list(&app.location);
                }
                Key::Enter => {
                    state.list(&app.location);
                    state.searching = state.history_error.is_some();
                }
                _ => state.search.edit(key),
            }
            return Next::None;
        }
        match key {
            Key::Char('/') => return activate(app, Item::Search),
            Key::Char(crate::keymap::meeting::ENGINEERING) => {
                return activate(app, Item::Engineering);
            }
            Key::Char(crate::keymap::meeting::IMPORT) => return activate(app, Item::Import),
            Key::Char(crate::keymap::meeting::PASSIVE) => return activate(app, Item::Passive),
            _ => {}
        }
        if let Key::Click { row, col } = key
            && presentation::full_home(size)
        {
            if let Some(item) = presentation::home_hit(app, size, row, col) {
                return activate(app, item);
            }
            return Next::None;
        }
    }
    let prefixed = std::mem::take(&mut app.meeting.prefixed);
    if app.meeting.screen == Screen::Link && matches!(key, Key::Tab | Key::BackTab) {
        if presentation::usable(size) {
            app.meeting.audience.toggle();
            app.meeting.feedback = None;
        }
        return Next::None;
    }
    if !prefixed && app.keymap.select_uses_leader() && app.keymap.leader(&key) {
        app.meeting.prefixed = true;
        return Next::None;
    }
    let mut action = app.keymap.select_in_scope(prefixed, &key);
    let mut back = matches!(key, Key::Escape | Key::Ctrl('c'));
    if let Key::Click { row, col } = key {
        let view = presentation::layout(app, size);
        let p = &view.panel;
        if !(p.y..p.y + p.lines.len()).contains(&row)
            || !(p.x..p.x + p.width).contains(&col)
            || (row == p.y + view.close_row && col >= p.x + p.width.saturating_sub(7))
        {
            back = true;
        } else if let Some((_, index)) = view.options.iter().find(|(y, _)| row == p.y + y) {
            if app.meeting.screen == Screen::Ask {
                app.meeting.open_evidence(*index, size);
                return Next::None;
            }
            app.meeting.selected = *index;
            action = Some(Submit);
        } else {
            return Next::None;
        }
    } else if let Key::Wheel { up, .. } = key {
        action = Some(if up { Previous } else { Down });
    }
    let state = &mut app.meeting;
    if back {
        if state.screen == Screen::Ask && state.back_to != Screen::Room {
            state.screen = state.back_to;
            return Next::None;
        }
        if state.capture() && state.phase() == "left" && state.reading() {
            state.forget_room();
            state.history = None;
            state.search.clear();
            state.list(&app.location);
            return Next::None;
        }
        if state.past.take().is_some() {
            state.reset_reader();
            state.screen = Screen::Room;
            state.notes = Value::Null;
            state.read_error = None;
            state.serial = state.serial.wrapping_add(1);
            state.pending = None;
            state.queued = None;
            state.watch = Some(Instant::now() + Duration::from_secs(3));
            return Next::None;
        }
        match state.screen {
            Screen::Review => state.screen = Screen::Speech,
            Screen::Transcript => state.return_to_room(Item::Transcript),
            Screen::Notes => state.return_to_room(Item::Notes),
            Screen::Activity => state.return_to_room(Item::Activity),
            Screen::Speech => state.return_to_room(Item::Speak),
            Screen::Link => state.return_to_room(Item::Join),
            Screen::Actions => state.return_to_room(Item::Notes),
            Screen::Ask => state.return_to_room(Item::Ask),
            Screen::Room => app.modal = Modal::None,
        }
        return Next::None;
    }
    if !presentation::usable(size) {
        return Next::None;
    }
    if state.screen == Screen::Ask {
        if matches!(action, Some(Submit)) {
            let text = state.ask.text();
            if !text.trim().is_empty() {
                state.question = text;
                state.ask.clear();
            } else if let Some(index) = state.evidence().first() {
                state.open_evidence(*index, size);
            }
        } else {
            state.ask.edit(key);
        }
        return Next::None;
    }
    if state.reading() {
        match key {
            Key::Char(crate::keymap::meeting::RECAP) if !state.polling() && app.online => {
                if let Some(id) = state.id().map(str::to_owned) {
                    open_review(app, Entry::Recap(id));
                }
                return Next::None;
            }
            Key::Char('?') => return activate(app, Item::Ask),
            Key::Char('s') if state.polling() => return activate(app, Item::Leave),
            Key::Char('r') if app.online => {
                let title = state.title().to_owned();
                state.input.clear();
                state.input.insert(&title);
                state.input.select_all();
                state.editing = Some(Edit::Rename);
                state.feedback = None;
                return Next::None;
            }
            Key::Char('y') => {
                if let Some(summary) = field(&state.notes, "summary") {
                    return Next::Copy(summary.to_owned());
                }
                state.feedback = Some("No summary yet".into());
                return Next::None;
            }
            Key::Char('x') if state.export_path.is_some() => {
                return Next::Copy(state.export_path.clone().unwrap());
            }
            Key::Char('e') => {
                state.editing = Some(Edit::Export);
                state.feedback = None;
                return Next::None;
            }
            Key::Char('/') => {
                state.input.clear();
                state.input.insert(&state.filter);
                state.input.select_all();
                state.editing = Some(Edit::Find);
                state.screen = Screen::Transcript;
                return Next::None;
            }
            Key::Char('B') => {
                state.only_marks = !state.only_marks;
                state.screen = Screen::Transcript;
                state.scroll = Some(0);
                return Next::None;
            }
            Key::Char('b') if state.screen == Screen::Transcript => {
                if let Some((meeting, id)) = presentation::visible_segment(state, size) {
                    let marks = state.marks.entry(meeting).or_default();
                    if !marks.remove(&id) {
                        marks.insert(id);
                    }
                }
                return Next::None;
            }
            _ => {}
        }
    }
    if state.reading() && matches!(key, Key::Left | Key::Right) {
        const TABS: [Screen; 3] = [Screen::Transcript, Screen::Notes, Screen::Actions];
        let at = TABS
            .iter()
            .position(|tab| *tab == state.screen)
            .unwrap_or_default();
        let step = if key == Key::Right { 1 } else { 2 };
        state.screen = TABS[(at + step) % TABS.len()];
        state.scroll = (state.screen != Screen::Transcript).then_some(0);
        return Next::None;
    }
    if state.reading() && key == Key::Char('p') {
        toggle_pause(app);
        return Next::None;
    }
    if state.screen == Screen::Link {
        if matches!(action, Some(Submit)) {
            join_link(app);
        } else {
            state.link.edit(key);
        }
        return Next::None;
    }
    if state.screen == Screen::Speech {
        if matches!(action, Some(Submit)) {
            let text = state.speech.text();
            if !app.online || !state.can_speak() {
                state.feedback = Some("Room changed · speech was not sent".into());
            } else if text.trim().is_empty()
                || text.encode_utf16().count() > 2000
                || crate::terminal_text::needs_escape(&text.replace('\n', ""))
            {
                state.feedback = Some("Enter 1–2000 characters without controls".into());
            } else {
                state.feedback = None;
                state.screen = Screen::Review;
                state.review_size = size;
                state.selected = 0;
                state.scroll = Some(0);
            }
        } else {
            state.speech.edit(key);
        }
        return Next::None;
    }
    if state.reading() || matches!(state.screen, Screen::Review | Screen::Activity) {
        if state.screen == Screen::Transcript && matches!(key, Key::Char('c') | Key::Tab) {
            state.transcript_view = state.transcript_view.cycle();
            state.scroll = None;
            return Next::None;
        }
        if state.screen == Screen::Transcript && presentation::ended_without_speech(state) {
            match key {
                Key::Char('n') => {
                    state.return_to_room(Item::Start);
                    return Next::None;
                }
                Key::Char('a') => return Next::Defaults,
                _ => {}
            }
        }
        let review = state.screen == Screen::Review;
        if review && state.review_size != size {
            state.review_size = size;
            state.selected = 0;
            state.scroll = Some(0);
            state.feedback = Some("Size changed · review from the start".into());
            return Next::None;
        }
        state.scroll_width = presentation::reader_width(size);
        let (page, max) = presentation::range(app, size);
        let state = &mut app.meeting;
        let top = state.scroll.unwrap_or(max).min(max);
        match action {
            Some(Previous) if review => state.selected = 0,
            Some(Down) if review => state.selected = 1,
            Some(Submit) if review => {
                if state.selected == 0 {
                    state.screen = Screen::Speech;
                } else if top < max {
                    state.feedback = Some("Review the rest of the message first".into());
                    state.scroll = Some((top + page).min(max));
                    state.selected = 0;
                } else if app.online && state.can_speak() && state.pending.is_none() {
                    let text = state.speech.text();
                    state.request(
                        &app.location,
                        Op::Speak,
                        json!({"text":text,"reviewed":true}),
                    );
                    state.return_to_room(Item::Speak);
                } else {
                    state.feedback = Some("Room changed · speech was not sent".into());
                    state.screen = Screen::Speech;
                }
            }
            Some(Home) => state.scroll = Some(0),
            Some(End) if review && top < max => {
                state.feedback = Some("Review the rest of the message first".into());
                state.selected = 0;
            }
            Some(End) => state.scroll = None,
            Some(PageUp | Previous) => {
                state.scroll = Some(top.saturating_sub(if matches!(action, Some(PageUp)) {
                    page
                } else {
                    1
                }))
            }
            Some(PageDown | Down) => {
                if review {
                    state.feedback = None;
                    state.selected = 0;
                }
                state.scroll = Some(
                    (top + if matches!(action, Some(PageDown)) {
                        page
                    } else {
                        1
                    })
                    .min(max),
                )
            }
            _ => {}
        }
        return Next::None;
    }
    let items = presentation::items(state);
    let last = items.len() - 1;
    state.selected = state.selected.min(last);
    let item = items[state.selected];
    match action {
        Some(Submit) => return activate(app, item),
        _ if state.home() && matches!(key, Key::Right | Key::Tab) => {
            state.selected = (state.selected + 1) % items.len()
        }
        _ if state.home() && matches!(key, Key::Left | Key::BackTab) => {
            state.selected = state.selected.checked_sub(1).unwrap_or(last)
        }
        Some(Down) => state.selected = (state.selected + 1) % items.len(),
        Some(Previous) => state.selected = state.selected.checked_sub(1).unwrap_or(last),
        Some(PageUp) => state.selected = state.selected.saturating_sub(8),
        Some(PageDown) => state.selected = (state.selected + 8).min(last),
        Some(Home) => state.selected = 0,
        Some(End) => state.selected = last,
        _ => {}
    }
    Next::None
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Target {
    pub room: String,
    pub session: String,
    pub revision: u64,
}

struct PrivatePrompt {
    target: Target,
    serial: u64,
    text: String,
    accepted: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Control {
    Pause,
    Mute,
    Enable,
    Interrupt,
    Speak,
    Leave,
}

fn reads_evidence(id: &str) -> bool {
    matches!(
        id,
        "live" | "activity" | "transcript" | "notes" | "ask" | "meetingactions" | "recap"
    )
}

fn watching(app: &App) -> Option<&'static str> {
    let Modal::Tool(page) = &app.modal else {
        return None;
    };
    let detail = page.detail.as_deref()?;
    detail.live_meeting(app)
}

impl State {
    pub(crate) fn destination(&self) -> &'static str {
        match self.screen {
            Screen::Room if self.active() => "live",
            Screen::Room => "meet",
            Screen::Transcript => "transcript",
            Screen::Notes if self.past.is_some() => "recap",
            Screen::Notes => "notes",
            Screen::Activity => "activity",
            Screen::Speech | Screen::Review => "speech",
            Screen::Link => "link",
            Screen::Actions => "meetingactions",
            Screen::Ask => "ask",
        }
    }

    pub(crate) fn target(&self) -> Option<Target> {
        if self.past.is_some() {
            return None;
        }
        Some(Target {
            room: field(&self.room, "meeting_id")?.to_owned(),
            session: field(&self.room, "session_id")?.to_owned(),
            revision: self.room["revision"].as_u64()?,
        })
    }

    pub(crate) fn confirmed(&self) -> bool {
        self.fresh && !self.writing() && self.past.is_none() && self.read_error.is_none()
    }

    pub(crate) fn question(&self, target: &Target, text: &str) -> Option<&'static str> {
        let prompt = self.prompt.as_ref()?;
        if prompt.target.room != target.room
            || prompt.target.session != target.session
            || text != prompt.text
        {
            return None;
        }
        Some(if prompt.accepted {
            "Question sent to the private Session."
        } else if self.pending == Some(Op::Prompt) {
            "Sending privately…"
        } else {
            "Not confirmed. Check the private Session before asking again."
        })
    }
}

pub(crate) fn inspect(app: &mut App, id: &str) {
    let state = &mut app.meeting;
    if !app.online || state.writing() {
        return;
    }
    if state.past.take().is_some() {
        state.notes = Value::Null;
        state.fresh = false;
    }
    if state.pending.is_some() {
        return;
    }
    if !app.capabilities.loaded || app.capabilities.error.is_some() {
        state.fresh = false;
        state.request(&app.location, Op::Capabilities, json!({}));
    } else if state.confirmed()
        && state.id().is_some()
        && reads_evidence(id)
        && state.notes["meeting_id"] != state.room["meeting_id"]
    {
        state.request(&app.location, Op::Intelligence, json!({}));
    } else {
        state.request(&app.location, Op::Current, json!({}));
    }
}

pub(crate) fn capture(
    app: &mut App,
    source: &str,
    mic: bool,
    link: Option<&str>,
) -> Result<(), String> {
    if !app.capabilities.meeting_ready() {
        return Err(app.capabilities.meeting_issue());
    }
    if !app.online
        || !app.meeting.confirmed()
        || app.meeting.active()
        || !matches!(source, "meet-tab" | "system-audio")
    {
        return Err("Check the current room and audio source before starting.".into());
    }
    if let Some(link) = link {
        let Some(link) = meet_link(link) else {
            return Err("Use a Google Meet code or canonical HTTPS link.".into());
        };
        app.meeting.link.replace(&link);
        join_with(app, source, mic);
    } else {
        let model = crate::target::model(app);
        app.meeting.joining = None;
        app.meeting.start_capture(&app.location, model, source, mic);
    }
    if app.meeting.writing() {
        Ok(())
    } else {
        Err(app
            .meeting
            .feedback
            .clone()
            .unwrap_or_else(|| "Could not prepare the meeting.".into()))
    }
}

pub(crate) fn change(app: &mut App, target: &Target, action: Control) -> bool {
    if !app.online || !app.meeting.confirmed() || app.meeting.target().as_ref() != Some(target) {
        return false;
    }
    let item = match action {
        Control::Pause => Item::Pause,
        Control::Mute => Item::Mute,
        Control::Enable => Item::Enable,
        Control::Interrupt => Item::Interrupt,
        Control::Speak => Item::Speak,
        Control::Leave => Item::Leave,
    };
    if !presentation::items(&app.meeting).contains(&item) {
        return false;
    }
    activate(app, item);
    app.meeting.writing() || action == Control::Speak && app.meeting.screen == Screen::Speech
}

pub(crate) fn ask(app: &mut App, target: &Target, text: &str, include: bool) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty()
        || text.encode_utf16().count() > 16384
        || crate::terminal_text::needs_escape(&text.replace('\n', ""))
    {
        return Err("Enter a private question of 1–16,384 characters without controls.".into());
    }
    let state = &mut app.meeting;
    if !app.online
        || !state.confirmed()
        || !state.active()
        || state.phase() == "leaving"
        || state.is_disconnected()
        || state.target().as_ref() != Some(target)
        || app.id.as_ref() != Some(&target.session)
    {
        return Err("Review the active meeting and private Session again.".into());
    }
    if let Some(reason) = state.question(target, text) {
        return Err(reason.into());
    }
    state.request(
        &app.location,
        Op::Prompt,
        json!({"text":text,"include_transcript":include}),
    );
    if state.pending != Some(Op::Prompt) {
        return Err("Could not prepare the private question.".into());
    }
    state.prompt = Some(PrivatePrompt {
        target: target.clone(),
        text: text.to_owned(),
        serial: state.serial,
        accepted: false,
    });
    Ok(())
}
