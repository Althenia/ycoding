mod audition;
mod preferences;

pub(crate) use preferences::{VoicePreferences, route_identity};

use crate::{
    attention::{Effect, Player},
    chrome::{ERROR, INFO, SUBDUED, SUCCESS, WARNING},
    dialog::{self, PANEL, Panel, TEXT, style},
    keymap::{VOICE_INTERRUPT_PLAYBACK, VOICE_MUTE, VOICE_START, VOICE_STOP},
    meeting::Capabilities,
    style::Color,
    terminal::{self, Key},
};
pub(crate) use audition::wave;
use audition::{AuditionPhase, AuditionState};
use futures_util::future::{Either, select};
use std::pin::pin;
use ycoding_client::{
    Client,
    voice_device::{AuditionEvent, Conversation, Cue, CueKind, Provider, State},
};
use ycoding_schema::voice;

const ERROR_CHARS: usize = 160;
const VOICE_PREVIEW: char = 'p';
const VOICE_ROUTE_NEXT: char = 'r';
const VOICE_CHOICE_NEXT: char = 'v';
const VOICE_SPEED_NEXT: char = 'd';
const VOICE_PERSONA_NEXT: char = 't';
const VOICE_CUE_NEXT: char = 'u';
const VOICE_LOCALE_NEXT: char = 'l';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VoiceAction {
    None,
    Start,
    StartAudition,
    PreferencesChanged,
}

pub(crate) enum VoiceEvent {
    Conversation(u64, Option<State>),
    Audition(u64, Option<AuditionEvent>),
}

fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::GeminiLive => "Gemini Live",
        Provider::OpenAIRealtime => "OpenAI Realtime",
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Stopped,
    Connecting,
    Listening,
    Speaking,
    Muted,
    Stopping,
}

enum Device {
    Native(Conversation),
    #[cfg(test)]
    Fake(FakeDevice),
}

impl Device {
    fn mute(&self, muted: bool) -> Result<(), String> {
        match self {
            Self::Native(device) => device.mute(muted),
            #[cfg(test)]
            Self::Fake(device) => device.record(FakeAction::Mute(muted)),
        }
    }

    fn interrupt(&self) -> Result<(), String> {
        match self {
            Self::Native(device) => device.interrupt(),
            #[cfg(test)]
            Self::Fake(device) => device.record(FakeAction::Interrupt),
        }
    }

    fn stop(&self) {
        match self {
            Self::Native(device) => device.stop(),
            #[cfg(test)]
            Self::Fake(device) => {
                let _ = device.record(FakeAction::Stop);
            }
        }
    }

    async fn recv(&self) -> Option<State> {
        match self {
            Self::Native(device) => device.recv().await,
            #[cfg(test)]
            Self::Fake(_) => std::future::pending().await,
        }
    }
}

#[derive(Default)]
pub(crate) struct Voice {
    provider: Option<Provider>,
    route_id: Option<String>,
    route_token: Option<String>,
    generation: u64,
    device: Option<Device>,
    pub(crate) output: Option<String>,
    phase: Phase,
    pending_mute: Option<bool>,
    error: Option<String>,
    preferences: VoicePreferences,
    audition: AuditionState,
    cue_player: Player,
    #[cfg(test)]
    last_cue_effect: Option<Effect>,
}

impl Voice {
    pub(crate) fn preferences(&self) -> &VoicePreferences {
        &self.preferences
    }

    #[cfg(test)]
    pub(crate) fn set_preferences(&mut self, preferences: VoicePreferences) {
        self.preferences = preferences.sanitized(self.provider);
    }

    pub(crate) fn load_preferences(&mut self, scope: &str) {
        self.preferences = VoicePreferences::load(scope).sanitized(self.provider);
    }

    pub(crate) fn save_preferences(&self, scope: &str) {
        self.preferences.save(scope);
    }

    fn saved_route_stale(&self, capabilities: &Capabilities) -> bool {
        let Some(saved) = self.preferences.route_id.as_deref() else {
            return false;
        };
        capabilities.voice_routes.is_some()
            && capabilities.selected_voice_route_by_id(saved).is_none()
    }

    pub(crate) fn selected_voice(&self) -> String {
        terminal::safe(&self.preferences.effective_voice(self.provider))
    }

    pub(crate) fn route_summary(&self, capabilities: &Capabilities) -> String {
        if let Some(id) = self.route_id.as_deref()
            && let Some(route) = capabilities.selected_voice_route_by_id(id)
        {
            return format!(
                "{} · {} ({})",
                Capabilities::provider_label(&route.provider),
                route.label,
                route.model
            );
        }
        if self.saved_route_stale(capabilities) {
            return "Saved route unavailable".into();
        }
        if capabilities.voice_ready() {
            return capabilities.voice_short();
        }
        self.provider
            .map_or_else(String::new, |provider| provider_name(provider).into())
    }

    pub(crate) fn start(&mut self, client: &Client, session: &str) {
        let preferences = self.preferences.clone();
        self.start_with(|provider, route_token| {
            let options = preferences.options(provider, route_token, false);
            Conversation::start(client, session, provider, options).map(Device::Native)
        });
    }

    pub(crate) fn start_audition(&mut self, client: &Client) {
        if self.device.is_some() {
            return;
        }
        let Some(provider) = self.provider else {
            self.note_error("Select a voice route before previewing");
            return;
        };
        self.stop_cue();
        let options = self
            .preferences
            .options(provider, self.route_token.clone(), true);
        self.error = None;
        self.audition.start(client, provider, options);
    }

    fn preview_cue(&mut self) {
        let effect = if self.preferences.cue == Cue::Off {
            Effect::Stop
        } else {
            Effect::Cue(self.preferences.cue, CueKind::Listen, 0.5)
        };
        #[cfg(test)]
        {
            self.last_cue_effect = Some(effect.clone());
        }
        self.cue_player.apply(effect);
    }

    fn stop_cue(&mut self) {
        self.cue_player.apply(Effect::Stop);
    }

    fn start_with(
        &mut self,
        start: impl FnOnce(Provider, Option<String>) -> Result<Device, String>,
    ) {
        if self.device.is_some() {
            return;
        }
        let Some(provider) = self.provider else {
            return;
        };
        self.audition.stop();
        self.stop_cue();
        let route_token = self.route_token.clone();
        self.generation = self.generation.wrapping_add(1);
        self.error = None;
        match start(provider, route_token) {
            Ok(device) => {
                self.device = Some(device);
                self.phase = Phase::Connecting;
            }
            Err(error) => self.note_error(&error),
        }
    }

    pub(crate) async fn next(&self) -> VoiceEvent {
        match (&self.device, self.audition.is_active()) {
            (Some(device), true) => {
                let conv = pin!(device.recv());
                let aud = pin!(self.audition.recv());
                match select(conv, aud).await {
                    Either::Left((state, _)) => VoiceEvent::Conversation(self.generation, state),
                    Either::Right(((generation, event), _)) => {
                        VoiceEvent::Audition(generation, event)
                    }
                }
            }
            (Some(device), false) => VoiceEvent::Conversation(self.generation, device.recv().await),
            (None, true) => {
                let (generation, event) = self.audition.recv().await;
                VoiceEvent::Audition(generation, event)
            }
            (None, false) => std::future::pending().await,
        }
    }

    pub(crate) fn update(&mut self, event: VoiceEvent) {
        match event {
            VoiceEvent::Conversation(generation, state) => {
                self.update_conversation(generation, state)
            }
            VoiceEvent::Audition(generation, event) => self.audition.update(generation, event),
        }
    }

    fn update_conversation(&mut self, generation: u64, state: Option<State>) {
        if self.device.is_none() || generation != self.generation {
            return;
        }
        if self.phase == Phase::Stopping {
            if matches!(state, Some(State::Ended | State::Failed(_)) | None) {
                self.release();
            }
            return;
        }
        self.phase = match state {
            Some(State::Connecting) => Phase::Connecting,
            Some(State::Listening) => Phase::Listening,
            Some(State::Speaking) => Phase::Speaking,
            Some(State::Muted) => Phase::Muted,
            Some(State::Failed(error)) => return self.fail(&error),
            Some(State::Ended) => {
                self.error = None;
                return self.release();
            }
            None => return self.fail("Voice device stopped reporting state"),
        };
        if self.phase != Phase::Connecting && self.pending_mute == Some(self.phase == Phase::Muted)
        {
            self.pending_mute = None;
        }
    }

    pub(crate) fn disconnect(&mut self) {
        self.audition.stop();
        self.stop_cue();
        if self.device.is_some() {
            self.stop();
            self.note_error("Runtime connection lost");
        }
    }

    pub(crate) fn stop(&mut self) {
        self.audition.stop();
        self.stop_cue();
        if let Some(device) = &self.device
            && self.phase != Phase::Stopping
        {
            device.stop();
            self.phase = Phase::Stopping;
            self.pending_mute = None;
            self.error = None;
        }
    }

    pub(crate) fn reset(&mut self) {
        self.stop();
        self.audition.reset();
        self.provider = None;
        self.route_id = None;
        self.route_token = None;
        self.error = None;
    }

    fn release(&mut self) {
        self.device = None;
        self.phase = Phase::Stopped;
        self.pending_mute = None;
    }

    fn fail(&mut self, error: &str) {
        self.release();
        self.note_error(error);
    }

    fn note_error(&mut self, error: &str) {
        let mut chars = error.chars();
        let mut bounded: String = chars.by_ref().take(ERROR_CHARS).collect();
        if chars.next().is_some() {
            bounded.push('…');
        }
        self.error = Some(terminal::safe(&bounded));
    }

    fn ready(&self) -> bool {
        matches!(
            self.phase,
            Phase::Listening | Phase::Speaking | Phase::Muted
        )
    }

    pub(crate) fn is_active(&self) -> bool {
        self.device.is_some()
    }

    pub(crate) fn output_busy(&self) -> bool {
        self.is_active() || self.audition.is_active()
    }

    fn resolve_route(&mut self, capabilities: &Capabilities) -> bool {
        if capabilities.voice_routes.is_some() {
            let chosen = if let Some(saved) = self.preferences.route_id.as_deref() {
                capabilities.selected_voice_route_by_id(saved)
            } else {
                capabilities.selected_voice_route()
            };
            if let Some(route) = chosen {
                let changed = self.route_token.as_deref() != Some(route.token.as_str());
                self.provider = match route.provider.as_str() {
                    "google" | "gemini_live" => Some(Provider::GeminiLive),
                    "openai" | "openai_live" | "openai_realtime" => Some(Provider::OpenAIRealtime),
                    _ => None,
                };
                self.route_id = Some(route.id.clone());
                self.route_token = Some(route.token.clone());
                if changed {
                    self.audition.reset();
                }
                self.preferences = self.preferences.clone().sanitized(self.provider);
                return self.provider.is_some();
            }
            self.provider = None;
            self.route_id = None;
            self.route_token = None;
            self.audition.reset();
            return false;
        }
        if capabilities.voice_ready() {
            self.provider = capabilities.voice_route_provider();
            self.route_id = None;
            self.route_token = None;
            self.preferences = self.preferences.clone().sanitized(self.provider);
            return self.provider.is_some();
        }
        self.provider = None;
        self.route_id = None;
        self.route_token = None;
        self.audition.reset();
        false
    }

    pub(crate) fn sync_capabilities(&mut self, capabilities: &Capabilities) {
        if self.device.is_some() {
            return;
        }
        if self.resolve_route(capabilities)
            && self
                .error
                .as_deref()
                .is_some_and(|err| err == capabilities.voice_issue())
        {
            self.error = None;
        }
    }

    fn cycle_route(&mut self, capabilities: &Capabilities) -> bool {
        let choices = capabilities.voice_route_choices();
        if choices.is_empty() {
            return false;
        }
        if self.saved_route_stale(capabilities) {
            let target = choices
                .iter()
                .find(|choice| choice.selected)
                .unwrap_or(&choices[0]);
            self.preferences.route_id = Some(target.id.clone());
            self.audition.reset();
            return self.resolve_route(capabilities);
        }
        if choices.len() < 2 {
            return false;
        }
        let current = self
            .route_id
            .as_deref()
            .and_then(|id| choices.iter().position(|choice| choice.id == id))
            .or_else(|| choices.iter().position(|choice| choice.selected));
        let next_index = current.map_or(0, |index| (index + 1) % choices.len());
        let next = &choices[next_index];
        self.preferences.route_id = Some(next.id.clone());
        self.audition.reset();
        self.resolve_route(capabilities)
    }

    pub(crate) fn key_action(
        &mut self,
        key: Key,
        online: bool,
        capabilities: &Capabilities,
    ) -> VoiceAction {
        if let Some(device) = &self.device {
            let Key::Char(key) = key else {
                return VoiceAction::None;
            };
            let result = match key {
                VOICE_STOP if self.phase != Phase::Stopping => {
                    self.stop();
                    return VoiceAction::None;
                }
                VOICE_MUTE if self.ready() && self.pending_mute.is_none() => {
                    let muted = self.phase != Phase::Muted;
                    device
                        .mute(muted)
                        .inspect(|()| self.pending_mute = Some(muted))
                }
                VOICE_INTERRUPT_PLAYBACK if self.ready() => device.interrupt(),
                _ => return VoiceAction::None,
            };
            match result {
                Ok(()) => self.error = None,
                Err(error) => self.note_error(&error),
            }
            return VoiceAction::None;
        }
        match key {
            Key::Char(VOICE_ROUTE_NEXT) if self.cycle_route(capabilities) => {
                self.error = None;
                VoiceAction::PreferencesChanged
            }
            Key::Char(VOICE_CHOICE_NEXT) => {
                if let Some(provider) = self.provider
                    && self.preferences.cycle_voice(provider)
                {
                    self.audition.reset();
                    return VoiceAction::PreferencesChanged;
                }
                VoiceAction::None
            }
            Key::Char(VOICE_SPEED_NEXT) => {
                if let Some(provider) = self.provider
                    && self.preferences.cycle_speed(provider)
                {
                    self.audition.reset();
                    return VoiceAction::PreferencesChanged;
                }
                VoiceAction::None
            }
            Key::Char(VOICE_PERSONA_NEXT) => {
                self.preferences.persona = self.preferences.persona.cycle();
                VoiceAction::PreferencesChanged
            }
            Key::Char(VOICE_CUE_NEXT) => {
                self.preferences.cycle_cue();
                self.preview_cue();
                VoiceAction::PreferencesChanged
            }
            Key::Char(VOICE_LOCALE_NEXT) => {
                self.preferences.locale = self.preferences.locale.cycle();
                VoiceAction::PreferencesChanged
            }
            Key::Char(VOICE_PREVIEW) => {
                if self.audition.is_active() {
                    self.audition.stop();
                    return VoiceAction::None;
                }
                if !capabilities.voice_ready() || !self.resolve_route(capabilities) {
                    let message = if self.saved_route_stale(capabilities) {
                        "Saved route unavailable · press r to select".to_owned()
                    } else {
                        capabilities.voice_issue()
                    };
                    self.note_error(&message);
                    return VoiceAction::None;
                }
                if !online {
                    self.note_error("Connect to preview voice");
                    return VoiceAction::None;
                }
                self.error = None;
                VoiceAction::StartAudition
            }
            Key::Char(VOICE_START) | Key::Enter => {
                if !capabilities.voice_ready() || !self.resolve_route(capabilities) {
                    let message = if self.saved_route_stale(capabilities) {
                        "Saved route unavailable · press r to select".to_owned()
                    } else {
                        capabilities.voice_issue()
                    };
                    self.note_error(&message);
                    return VoiceAction::None;
                }
                if !online {
                    self.note_error("Connect to start voice");
                    return VoiceAction::None;
                }
                self.error = None;
                VoiceAction::Start
            }
            _ => VoiceAction::None,
        }
    }

    pub(crate) fn current_status(&self) -> (&'static str, Option<&str>, u64) {
        (
            self.status().0,
            self.error.as_deref().or(self.audition.error.as_deref()),
            self.generation,
        )
    }

    fn status(&self) -> (&'static str, Color) {
        match (self.phase, self.pending_mute) {
            (Phase::Stopped, _) if self.error.is_some() => ("Failed", ERROR),
            (Phase::Stopped, _) if self.audition.phase == AuditionPhase::Connecting => {
                ("Previewing…", INFO)
            }
            (Phase::Stopped, _) if self.audition.phase == AuditionPhase::Playing => {
                ("Previewing", INFO)
            }
            (Phase::Stopped, _) => ("Stopped", SUBDUED),
            (Phase::Stopping, _) => ("Stopping", WARNING),
            (_, Some(true)) => ("Muting…", WARNING),
            (_, Some(false)) => ("Unmuting…", WARNING),
            (Phase::Connecting, _) => ("Connecting", INFO),
            (Phase::Listening, _) => ("Listening", INFO),
            (Phase::Speaking, _) => ("Speaking", INFO),
            (Phase::Muted, _) => ("Muted", WARNING),
        }
    }

    pub(crate) fn footer(&self, capabilities: &Capabilities) -> Option<(String, Color)> {
        if self.device.is_none()
            && !self.audition.is_active()
            && (self.error.is_none() || (capabilities.loaded && !capabilities.voice_ready()))
        {
            return None;
        }
        let (state, ink) = self.status();
        Some((format!("Voice: {state}"), ink))
    }

    pub(crate) fn panel(
        &self,
        size: (usize, usize),
        online: bool,
        capabilities: &Capabilities,
    ) -> Panel {
        let (x, _, width, height) = dialog::palette_geometry(size);
        let content_width = width.saturating_sub(6);
        let row = |text: &str, ink, bg, bold| {
            dialog::row(
                width,
                vec![(
                    3,
                    terminal::trim_cells(text, content_width),
                    style(ink, bg, bold),
                )],
            )
        };
        let (state, ink) = if self.device.is_some()
            || self.audition.is_active()
            || (capabilities.voice_ready() && self.error.is_some())
        {
            self.status()
        } else if !capabilities.voice_ready() {
            if !capabilities.loaded && capabilities.error.is_none() {
                ("Checking…", SUBDUED)
            } else {
                ("Disabled", WARNING)
            }
        } else {
            ("Stopped", SUBDUED)
        };
        let mut lines = vec![
            row("Voice conversation", TEXT, PANEL, true),
            row("Shared: Voice Chat & Live Control", SUBDUED, PANEL, false),
            row(state, ink, PANEL, true),
        ];
        if self.device.is_some() {
            let route = self.route_summary(capabilities);
            if !route.is_empty() {
                lines.push(row(&route, TEXT, PANEL, false));
            }
            if self.phase != Phase::Stopping {
                lines.push(row(&format!("{VOICE_STOP} Stop"), TEXT, PANEL, false));
            }
            if self.ready() {
                if self.pending_mute.is_none() {
                    let caption = if self.phase == Phase::Muted {
                        "Unmute"
                    } else {
                        "Mute"
                    };
                    lines.push(row(&format!("{VOICE_MUTE} {caption}"), TEXT, PANEL, false));
                }
                lines.push(row(
                    &format!("{VOICE_INTERRUPT_PLAYBACK} Interrupt playback"),
                    TEXT,
                    PANEL,
                    false,
                ));
            }
            let close = if self.phase == Phase::Stopping {
                "Esc close"
            } else {
                "Esc close · voice stays active"
            };
            lines.push(row(close, SUBDUED, PANEL, false));
        } else if !capabilities.voice_ready() {
            let expected_issue = capabilities.voice_issue();
            lines.push(row(
                &format!("▸ {VOICE_START} Start voice chat [disabled]"),
                WARNING,
                dialog::SELECTED,
                true,
            ));
            lines.push(row(&capabilities.voice_short(), WARNING, PANEL, false));
            lines.push(row(
                "Shared voice config · governs /voice and /live",
                SUBDUED,
                PANEL,
                false,
            ));
            let issue_ink = match self.error.as_deref() {
                Some(err) if err != expected_issue => ERROR,
                _ => WARNING,
            };
            let issue = self.error.as_deref().unwrap_or(&expected_issue);
            for text in terminal::wrap_words(issue, content_width.max(1))
                .into_iter()
                .take(6)
            {
                lines.push(row(&text, issue_ink, PANEL, false));
            }
            lines.push(row("Esc close", SUBDUED, PANEL, false));
        } else {
            let stale = self.saved_route_stale(capabilities);
            let route_ink = if stale { WARNING } else { SUCCESS };
            lines.push(row(
                &self.route_summary(capabilities),
                route_ink,
                PANEL,
                false,
            ));
            if online && !stale {
                let caption = if self.error.is_some() {
                    "Retry voice chat"
                } else {
                    "Start voice chat"
                };
                lines.push(row(
                    &format!("▸ {VOICE_START} {caption}"),
                    INFO,
                    dialog::SELECTED,
                    true,
                ));
                let preview = if self.audition.is_active() {
                    "Stop preview"
                } else {
                    "Preview voice"
                };
                lines.push(row(
                    &format!("{VOICE_PREVIEW} {preview}"),
                    TEXT,
                    PANEL,
                    false,
                ));
            } else if !online {
                lines.push(row("Connect to start voice", SUBDUED, PANEL, false));
            }
            if let Some(progress) = self.audition.progress_line() {
                lines.push(row(&progress, INFO, PANEL, false));
            }
            let voice_line = match self.provider {
                Some(provider) if voice::route(provider).speed => format!(
                    "{VOICE_CHOICE_NEXT} {} · {VOICE_SPEED_NEXT} {}%",
                    self.preferences.effective_voice(Some(provider)),
                    self.preferences.speed_percent,
                ),
                Some(provider) => format!(
                    "{VOICE_CHOICE_NEXT} {} · 100% (fixed)",
                    self.preferences.effective_voice(Some(provider)),
                ),
                None => format!(
                    "{VOICE_CHOICE_NEXT} {}",
                    self.preferences.effective_voice(None)
                ),
            };
            lines.push(row(&voice_line, SUBDUED, PANEL, false));
            let pref_line = format!(
                "{VOICE_PERSONA_NEXT} {} · {VOICE_CUE_NEXT} {} · {VOICE_LOCALE_NEXT} {}",
                self.preferences.persona.label(),
                self.preferences.cue.label(),
                self.preferences.locale.label(),
            );
            lines.push(row(&pref_line, SUBDUED, PANEL, false));
            let output = self.output.as_ref().map_or_else(
                || "Output · system default".to_owned(),
                |name| format!("Output · {} (system default)", terminal::safe(name)),
            );
            lines.push(row(&output, SUBDUED, PANEL, false));
            let choices = capabilities.voice_route_choices();
            if stale && !choices.is_empty() {
                lines.push(row(
                    &format!("{VOICE_ROUTE_NEXT} Select available route"),
                    WARNING,
                    dialog::SELECTED,
                    true,
                ));
            } else if choices.len() > 1 {
                lines.push(row(
                    &format!("{VOICE_ROUTE_NEXT} Switch route"),
                    SUBDUED,
                    PANEL,
                    false,
                ));
            }
            lines.push(row(
                "Shared voice config · governs /voice and /live",
                SUBDUED,
                PANEL,
                false,
            ));
            lines.push(row("Esc close", SUBDUED, PANEL, false));
            if let Some(error) = self.error.as_deref().or(self.audition.error.as_deref()) {
                for text in terminal::wrap_words(error, content_width.max(1))
                    .into_iter()
                    .take(3)
                {
                    lines.push(row(&text, ERROR, PANEL, false));
                }
            }
        }
        if self.device.is_some()
            && let Some(error) = &self.error
        {
            for text in terminal::wrap_words(error, content_width.max(1))
                .into_iter()
                .take(3)
            {
                lines.push(row(&text, ERROR, PANEL, false));
            }
        }
        if height > lines.len() + 1 {
            lines.insert(0, row("", TEXT, PANEL, false));
            lines.push(row("", TEXT, PANEL, false));
        }
        lines.truncate(height);
        Panel {
            x,
            y: 0,
            width,
            lines,
            cursor: None,
        }
        .centered(size)
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FakeAction {
    Mute(bool),
    Interrupt,
    Stop,
}

#[cfg(test)]
#[derive(Clone, Default)]
struct FakeDevice(std::rc::Rc<std::cell::RefCell<Vec<FakeAction>>>);

#[cfg(test)]
impl FakeDevice {
    fn record(&self, action: FakeAction) -> Result<(), String> {
        self.0.borrow_mut().push(action);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        session::{App, Modal},
    };
    use ycoding_client::Location;

    fn session() -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/voice-tui-test".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_voice".into()),
        );
        app.online = true;
        app.fresh = true;
        app.modal = Modal::Voice;
        app
    }

    fn text(app: &App, size: (usize, usize)) -> String {
        crate::view::frame(app, size)
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn ready_caps() -> Capabilities {
        Capabilities::from_value(serde_json::json!({
            "voice_enabled": true,
            "voice_configured": true,
            "voice_provider": "openai",
            "voice_profile": "work-openai",
        }))
    }

    fn disabled_caps(issue: &str) -> Capabilities {
        Capabilities::from_value(serde_json::json!({
            "voice_enabled": false,
            "voice_configured": false,
            "voice_provider": "openai",
            "voice_setup_issue": issue,
        }))
    }

    fn start(voice: &mut Voice, capabilities: &Capabilities) -> FakeDevice {
        let fake = FakeDevice::default();
        voice.sync_capabilities(capabilities);
        assert_eq!(
            voice.key_action(Key::Char(VOICE_START), false, capabilities),
            VoiceAction::None
        );
        assert_eq!(
            voice.key_action(Key::Char(VOICE_START), true, capabilities),
            VoiceAction::Start
        );
        voice.start_with(|choice, route_token| {
            assert_eq!(choice, Provider::OpenAIRealtime);
            assert!(route_token.is_none());
            Ok(Device::Fake(fake.clone()))
        });
        fake
    }

    #[test]
    fn meeting_clip_never_interrupts_an_active_voice_call() {
        let mut app = App::meeting_clip_fixture(None);
        let fake = start(&mut app.voice, &ready_caps());
        let size = (80, 24);
        app.press(Key::Char(' '), size);
        let shown = text(&app, size);
        assert!(
            shown.contains("Stop Voice") && shown.contains("Space play"),
            "{shown}"
        );
        assert!(app.voice.is_active());
        assert!(fake.0.borrow().is_empty());
    }

    #[test]
    fn the_voice_panel_names_the_system_output_device_and_offers_no_choice() {
        let size = (80, 24);
        let mut app = session();
        app.capabilities = ready_caps();
        app.voice.sync_capabilities(&app.capabilities);
        app.voice.output = Some("Studio Display Speakers".into());
        let shown = text(&app, size);
        assert!(
            shown.contains("Output · Studio Display Speakers (system default)"),
            "{shown}"
        );
        app.voice.output = None;
        assert!(
            text(&app, size).contains("Output · system default"),
            "{}",
            text(&app, size)
        );
    }

    #[test]
    fn active_controls_keep_the_draft_and_interrupt_only_playback() {
        let size = (80, 24);
        let mut app = session();
        app.capabilities = ready_caps();
        app.voice.sync_capabilities(&app.capabilities);
        app.draft.insert("draft β");
        let cursor = app.draft.cursor();
        assert!(text(&app, size).contains("s Start voice chat"));
        assert_eq!(app.probe(Key::Char(VOICE_START), size), "voice start");
        assert!(app.voice.device.is_none());
        app.voice.reset();
        let fake = start(&mut app.voice, &app.capabilities);
        let generation = app.voice.generation;
        app.voice.start_with(|_, _| panic!("duplicate Start"));
        assert_eq!(
            app.voice
                .key_action(Key::Char(VOICE_START), true, &app.capabilities),
            VoiceAction::None
        );
        assert!(text(&app, size).contains("Connecting"));
        assert!(!text(&app, size).contains("Interrupt playback"));

        app.voice
            .update(VoiceEvent::Conversation(generation, Some(State::Speaking)));
        for (w, h) in [(110, 50), size] {
            let frame = text(&app, (w, h));
            for expected in [
                "OpenAI Live · work-openai",
                "Speaking",
                "m Mute",
                "x Stop",
                "i Interrupt playback",
                "Esc close",
            ] {
                assert!(
                    frame.contains(expected),
                    "missing {expected} at {w}x{h}\n{frame}"
                );
            }
        }
        app.press(Key::Repeat(Box::new(Key::Char(VOICE_MUTE))), size);
        app.press(Key::Paste("smxi".into()), size);
        assert!(fake.0.borrow().is_empty());
        app.press(Key::Char(VOICE_MUTE), size);
        app.press(Key::Char(VOICE_MUTE), size);
        assert!(text(&app, size).contains("Muting…"));
        app.voice
            .update(VoiceEvent::Conversation(generation, Some(State::Muted)));
        assert!(text(&app, size).contains("m Unmute"));
        app.press(Key::Char(VOICE_INTERRUPT_PLAYBACK), size);
        assert_eq!(
            fake.0.borrow().as_slice(),
            [FakeAction::Mute(true), FakeAction::Interrupt]
        );
        assert!(text(&app, size).contains("Muted"));
        app.press(Key::Char(VOICE_MUTE), size);
        app.voice
            .update(VoiceEvent::Conversation(generation, Some(State::Listening)));
        app.press(Key::Escape, size);
        assert!(matches!(app.modal, Modal::None));
        for size in [(110, 50), size] {
            assert!(text(&app, size).contains("Voice: Listening"));
        }
        assert_eq!(app.draft.text(), "draft β");
        assert_eq!(app.draft.cursor(), cursor);
        let frame = crate::view::frame(&app, size);
        let (row, col) = frame
            .lines
            .iter()
            .enumerate()
            .find_map(|(row, line)| {
                line.text
                    .find("Voice: Listening")
                    .map(|pos| (row, terminal::cell_width(&line.text[..pos])))
            })
            .expect("clickable voice status");
        app.press(Key::Click { row, col }, size);
        assert!(matches!(app.modal, Modal::Voice));
        app.press(Key::Char(VOICE_STOP), size);
        app.press(Key::Char(VOICE_STOP), size);
        assert!(text(&app, size).contains("Stopping"));
        assert_eq!(
            app.voice
                .key_action(Key::Char(VOICE_START), true, &app.capabilities),
            VoiceAction::None
        );
        app.voice
            .update(VoiceEvent::Conversation(generation, Some(State::Ended)));
        assert_eq!(fake.0.borrow().last(), Some(&FakeAction::Stop));
        assert!(app.voice.footer(&app.capabilities).is_none());
    }

    #[test]
    fn voice_failures_bound_output_and_discard_stale_events() {
        let mut app = session();
        app.capabilities = ready_caps();
        app.draft.insert("keep this after switching");
        let first = start(&mut app.voice, &app.capabilities);
        let obsolete = app.voice.generation;
        let error = format!("boom \x1b[31m{}", "x".repeat(300));
        app.voice.update(VoiceEvent::Conversation(
            obsolete,
            Some(State::Failed(error)),
        ));
        assert!(app.voice.error.as_ref().unwrap().len() < 256);
        assert!(first.0.borrow().is_empty());
        app.voice
            .update(VoiceEvent::Conversation(obsolete, Some(State::Listening)));
        assert_eq!(app.voice.phase, Phase::Stopped);

        let second = start(&mut app.voice, &app.capabilities);
        let current = app.voice.generation;
        app.voice
            .update(VoiceEvent::Conversation(obsolete, Some(State::Ended)));
        assert!(second.0.borrow().is_empty());
        app.voice
            .update(VoiceEvent::Conversation(current, Some(State::Listening)));
        app.switch("ses_other".into());
        assert_eq!(second.0.borrow().as_slice(), [FakeAction::Stop]);
        app.voice
            .update(VoiceEvent::Conversation(current, Some(State::Listening)));
        assert_eq!(app.voice.phase, Phase::Stopping);
        app.voice
            .update(VoiceEvent::Conversation(current, Some(State::Ended)));
        assert!(app.voice.footer(&app.capabilities).is_none());
        app.switch("ses_voice".into());
        assert_eq!(app.draft.text(), "keep this after switching");
    }

    #[test]
    fn voice_disconnect_and_reset_do_not_restart_capture() {
        let mut app = session();
        app.capabilities = ready_caps();
        let fake = start(&mut app.voice, &app.capabilities);
        let generation = app.voice.generation;
        app.voice.disconnect();
        app.voice.disconnect();
        app.voice
            .update(VoiceEvent::Conversation(generation, Some(State::Speaking)));
        assert_eq!(fake.0.borrow().as_slice(), [FakeAction::Stop]);
        app.voice
            .update(VoiceEvent::Conversation(generation, Some(State::Ended)));
        app.online = false;
        let frame = text(&app, (80, 24));
        assert!(frame.contains("Runtime connection lost") && !frame.contains("s Retry"));
        app.online = true;
        assert!(text(&app, (80, 24)).contains("s Retry voice chat"));
        assert!(app.voice.device.is_none());

        let current = FakeDevice::default();
        app.voice
            .start_with(|_, _| Ok(Device::Fake(current.clone())));
        app.bind_connection(app.location.clone(), "replacement");
        assert_eq!(current.0.borrow().as_slice(), [FakeAction::Stop]);
        app.voice.update(VoiceEvent::Conversation(
            app.voice.generation,
            Some(State::Ended),
        ));
        assert!(app.voice.footer(&app.capabilities).is_none());
    }

    #[test]
    fn disabled_voice_renders_setup_issue_and_refuses_to_start() {
        let mut app = session();
        let issue = "Voice is off. Set voice.enable to true and voice.openai.profile to an API-key profile in ycoding.json.";
        app.capabilities = disabled_caps(issue);
        app.modal = Modal::Voice;
        assert_eq!(app.probe(Key::Char(VOICE_START), (80, 24)), "none");
        assert_eq!(app.probe(Key::Enter, (80, 24)), "none");
        let rendered = text(&app, (80, 24));
        assert!(rendered.contains("Disabled"), "{rendered}");
        assert!(
            rendered.contains("Start voice chat [disabled]"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Shared: Voice Chat & Live Control"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Voice is off. Set voice.enable to true")
                && rendered.contains("profile in ycoding.json."),
            "{rendered}"
        );
        assert!(!rendered.contains("Voice: disabled"), "{rendered}");
        assert!(!rendered.contains("Voice: Connecting"), "{rendered}");
        assert!(app.voice.device.is_none());
    }

    #[test]
    fn missing_profile_voice_renders_full_setup_issue_and_refuses_start() {
        let mut app = session();
        let issue = "voice.openai.profile is not set. Add an OpenAI API-key profile in Integrations, then set voice.openai.profile in ycoding.json.";
        app.capabilities = Capabilities::from_value(serde_json::json!({
            "voice_enabled": true,
            "voice_configured": false,
            "voice_provider": "openai",
            "voice_setup_issue": issue,
        }));
        app.modal = Modal::Voice;
        let size = (40, 20);
        assert_eq!(app.probe(Key::Char(VOICE_START), size), "none");
        let rendered = text(&app, size);
        let unwrapped = rendered.split_whitespace().collect::<String>();
        let target = issue.split_whitespace().collect::<String>();
        assert!(rendered.contains("Disabled"), "{rendered}");
        assert!(rendered.contains("OpenAI Live profile unset"), "{rendered}");
        assert!(
            unwrapped.contains(&target),
            "expected full setup_issue in narrow Voice panel:\n{rendered}"
        );
        assert!(!rendered.contains("Voice: disabled"), "{rendered}");
        assert!(app.voice.device.is_none());
    }

    #[test]
    fn voice_routes_select_opaque_token_and_never_display_it() {
        let token = "e".repeat(64);
        let revision = "f".repeat(64);
        let mut app = session();
        app.capabilities = Capabilities::from_value(serde_json::json!({
            "voice_enabled": true,
            "voice_configured": true,
            "voice_provider": "google",
            "voice_profile": "legacy-hidden",
            "voice_routes": {
                "revision": revision,
                "choices": [
                    {
                        "provider": "google",
                        "label": "Studio Route",
                        "model": "gemini-4-live",
                        "token": token,
                        "selected": true
                    }
                ]
            }
        }));
        app.voice.sync_capabilities(&app.capabilities);
        let rendered = text(&app, (80, 24));
        assert!(
            rendered.contains("Google Live · Studio Route"),
            "{rendered}"
        );
        assert!(!rendered.contains(&token), "{rendered}");
        assert!(!rendered.contains(&revision), "{rendered}");
        assert!(!rendered.contains("legacy-hidden"), "{rendered}");

        let fake = FakeDevice::default();
        app.voice.start_with(|choice, route_token| {
            assert_eq!(choice, Provider::GeminiLive);
            assert_eq!(route_token.as_deref(), Some(token.as_str()));
            Ok(Device::Fake(fake.clone()))
        });
        assert!(app.voice.is_active());
    }

    #[test]
    fn stale_saved_route_with_single_remaining_choice_requires_explicit_selection() {
        let remaining_token = "7".repeat(64);
        let stale_id = route_identity("openai", "Old", "gpt-live-1.1", &"8".repeat(64));
        let mut app = session();
        app.capabilities = Capabilities::from_value(serde_json::json!({
            "voice_enabled": true,
            "voice_configured": true,
            "voice_provider": "openai",
            "voice_routes": {
                "choices": [
                    {
                        "provider": "openai",
                        "label": "Only Remaining",
                        "model": "gpt-live-1.1",
                        "token": remaining_token,
                        "selected": true
                    }
                ]
            }
        }));
        app.voice.set_preferences(VoicePreferences {
            route_id: Some(stale_id),
            ..VoicePreferences::default()
        });
        app.voice.sync_capabilities(&app.capabilities);
        assert!(app.voice.route_token.is_none());
        assert_eq!(
            app.voice
                .key_action(Key::Char(VOICE_START), true, &app.capabilities),
            VoiceAction::None
        );
        let stale_frame = text(&app, (80, 24));
        assert!(
            stale_frame.contains("Saved route unavailable"),
            "{stale_frame}"
        );
        assert!(
            stale_frame.contains("r Select available route"),
            "{stale_frame}"
        );

        assert_eq!(
            app.voice
                .key_action(Key::Char(VOICE_ROUTE_NEXT), true, &app.capabilities),
            VoiceAction::PreferencesChanged
        );
        assert_eq!(
            app.voice.route_token.as_deref(),
            Some(remaining_token.as_str())
        );
        assert_eq!(
            app.voice
                .key_action(Key::Char(VOICE_START), true, &app.capabilities),
            VoiceAction::Start
        );
    }

    #[test]
    fn voice_speed_and_cue_controls_update_preferences_and_trigger_audible_cue() {
        let mut app = session();
        app.capabilities = ready_caps();
        app.voice.sync_capabilities(&app.capabilities);
        assert_eq!(
            app.voice
                .key_action(Key::Char(VOICE_CHOICE_NEXT), true, &app.capabilities),
            VoiceAction::PreferencesChanged
        );
        assert_eq!(app.voice.preferences().voice.as_deref(), Some("meridian"));
        assert_eq!(
            app.voice
                .key_action(Key::Char(VOICE_SPEED_NEXT), true, &app.capabilities),
            VoiceAction::PreferencesChanged
        );
        assert_eq!(app.voice.preferences().speed_percent, 105);

        assert_eq!(
            app.voice
                .key_action(Key::Char(VOICE_CUE_NEXT), true, &app.capabilities),
            VoiceAction::PreferencesChanged
        );
        assert_eq!(
            app.voice.last_cue_effect,
            Some(Effect::Cue(Cue::Felt, CueKind::Listen, 0.5))
        );
        assert_eq!(
            app.voice
                .key_action(Key::Char(VOICE_CUE_NEXT), true, &app.capabilities),
            VoiceAction::PreferencesChanged
        );
        assert_eq!(app.voice.last_cue_effect, Some(Effect::Stop));

        let frame = text(&app, (80, 24));
        assert!(frame.contains("v meridian · d 105%"), "{frame}");
    }

    #[test]
    fn voice_route_switch_distinguishes_duplicate_labels_and_blocks_while_active() {
        let first_token = "1".repeat(64);
        let second_token = "2".repeat(64);
        let first_caps = Capabilities::from_value(serde_json::json!({
            "voice_enabled": true,
            "voice_configured": true,
            "voice_provider": "openai",
            "voice_routes": {
                "choices": [
                    {
                        "provider": "openai",
                        "label": "Shared",
                        "model": "gpt-live-1.1",
                        "token": first_token,
                        "selected": true
                    },
                    {
                        "provider": "openai",
                        "label": "Shared",
                        "model": "gpt-live-1.1",
                        "token": second_token,
                        "selected": false
                    }
                ]
            }
        }));
        let mut voice = Voice::default();
        voice.sync_capabilities(&first_caps);
        assert_eq!(voice.route_token.as_deref(), Some(first_token.as_str()));
        let first_id = voice.route_id.clone().unwrap();

        assert_eq!(
            voice.key_action(Key::Char(VOICE_ROUTE_NEXT), true, &first_caps),
            VoiceAction::PreferencesChanged
        );
        assert_eq!(voice.route_token.as_deref(), Some(second_token.as_str()));
        let second_id = voice.route_id.clone().unwrap();
        assert_ne!(first_id, second_id);

        assert_eq!(
            voice.key_action(Key::Char(VOICE_PREVIEW), true, &first_caps),
            VoiceAction::StartAudition
        );

        let fake = FakeDevice::default();
        voice.start_with(|choice, route_token| {
            assert_eq!(choice, Provider::OpenAIRealtime);
            assert_eq!(route_token.as_deref(), Some(second_token.as_str()));
            Ok(Device::Fake(fake.clone()))
        });
        let unselected = Capabilities::from_value(serde_json::json!({
            "voice_enabled": true,
            "voice_configured": true,
            "voice_provider": "google",
            "voice_routes": {
                "choices": [
                    {
                        "provider": "google",
                        "label": "Backup",
                        "model": "gemini-4-live",
                        "token": "3".repeat(64),
                        "selected": false
                    }
                ]
            }
        }));
        voice.sync_capabilities(&unselected);
        assert_eq!(voice.route_token.as_deref(), Some(second_token.as_str()));
        assert_eq!(voice.provider, Some(Provider::OpenAIRealtime));
        voice.reset();
        assert!(voice.route_token.is_none());
        assert!(voice.route_id.is_none());
        assert!(voice.provider.is_none());
    }
}
