use crate::{
    chrome::{ERROR, INFO, SUBDUED, SUCCESS, WARNING},
    dialog::{self, PANEL, Panel, TEXT, style},
    keymap::{VOICE_INTERRUPT_PLAYBACK, VOICE_MUTE, VOICE_START, VOICE_STOP},
    meeting::Capabilities,
    style::Color,
    terminal::{self, Key},
};
use ycoding_client::{
    Client,
    voice_device::{Conversation, Provider, State},
};

const ERROR_CHARS: usize = 160;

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
    generation: u64,
    device: Option<Device>,
    phase: Phase,
    pending_mute: Option<bool>,
    error: Option<String>,
}

impl Voice {
    pub(crate) fn start(&mut self, client: &Client, session: &str) {
        self.start_with(|provider| {
            Conversation::start(client, session, provider, Default::default()).map(Device::Native)
        });
    }

    fn start_with(&mut self, start: impl FnOnce(Provider) -> Result<Device, String>) {
        if self.device.is_some() {
            return;
        }
        let Some(provider) = self.provider else {
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        self.error = None;
        match start(provider) {
            Ok(device) => {
                self.device = Some(device);
                self.phase = Phase::Connecting;
            }
            Err(error) => self.note_error(&error),
        }
    }

    pub(crate) async fn next(&self) -> (u64, Option<State>) {
        match &self.device {
            Some(device) => (self.generation, device.recv().await),
            None => std::future::pending().await,
        }
    }

    pub(crate) fn update(&mut self, (generation, state): (u64, Option<State>)) {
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
        if self.device.is_some() {
            self.stop();
            self.note_error("Runtime connection lost");
        }
    }

    pub(crate) fn stop(&mut self) {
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
        self.provider = None;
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

    pub(crate) fn sync_capabilities(&mut self, capabilities: &Capabilities) {
        if self.device.is_some() {
            return;
        }
        if capabilities.voice_ready() {
            self.provider = capabilities.voice_route_provider();
            if self
                .error
                .as_deref()
                .is_some_and(|err| err == capabilities.voice_issue())
            {
                self.error = None;
            }
        } else {
            self.provider = None;
        }
    }

    pub(crate) fn key(&mut self, key: Key, online: bool, capabilities: &Capabilities) -> bool {
        if let Some(device) = &self.device {
            let Key::Char(key) = key else { return false };
            let result = match key {
                VOICE_STOP if self.phase != Phase::Stopping => {
                    self.stop();
                    return false;
                }
                VOICE_MUTE if self.ready() && self.pending_mute.is_none() => {
                    let muted = self.phase != Phase::Muted;
                    device
                        .mute(muted)
                        .inspect(|()| self.pending_mute = Some(muted))
                }
                VOICE_INTERRUPT_PLAYBACK if self.ready() => device.interrupt(),
                _ => return false,
            };
            match result {
                Ok(()) => self.error = None,
                Err(error) => self.note_error(&error),
            }
            return false;
        }
        if matches!(key, Key::Char(VOICE_START) | Key::Enter) {
            if !capabilities.voice_ready() {
                self.note_error(&capabilities.voice_issue());
                return false;
            }
            if !online {
                self.note_error("Connect to start voice");
                return false;
            }
            self.provider = capabilities.voice_route_provider();
            if self.provider.is_some() {
                self.error = None;
                return true;
            }
            self.note_error(&capabilities.voice_issue());
        }
        false
    }

    fn status(&self) -> (&'static str, Color) {
        match (self.phase, self.pending_mute) {
            (Phase::Stopped, _) if self.error.is_some() => ("Failed", ERROR),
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
        let (state, ink) =
            if self.device.is_some() || (capabilities.voice_ready() && self.error.is_some()) {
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
            let route = if capabilities.voice_ready() {
                capabilities.voice_short()
            } else if let Some(provider) = self.provider {
                provider_name(provider).into()
            } else {
                String::new()
            };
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
            for text in terminal::wrap(issue, content_width.max(1))
                .into_iter()
                .take(6)
            {
                lines.push(row(&text, issue_ink, PANEL, false));
            }
            lines.push(row("Esc close", SUBDUED, PANEL, false));
        } else {
            lines.push(row(&capabilities.voice_short(), SUCCESS, PANEL, false));
            if online {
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
            } else {
                lines.push(row("Connect to start voice", SUBDUED, PANEL, false));
            }
            lines.push(row(
                "Shared voice config · governs /voice and /live",
                SUBDUED,
                PANEL,
                false,
            ));
            lines.push(row("Esc close", SUBDUED, PANEL, false));
            if let Some(error) = &self.error {
                for text in terminal::wrap(error, content_width.max(1))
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
            for text in terminal::wrap(error, content_width.max(1))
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
        assert!(!voice.key(Key::Char(VOICE_START), false, capabilities));
        assert!(voice.key(Key::Char(VOICE_START), true, capabilities));
        voice.start_with(|choice| {
            assert_eq!(choice, Provider::OpenAIRealtime);
            Ok(Device::Fake(fake.clone()))
        });
        fake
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
        app.voice.start_with(|_| panic!("duplicate Start"));
        assert!(
            !app.voice
                .key(Key::Char(VOICE_START), true, &app.capabilities)
        );
        assert!(text(&app, size).contains("Connecting"));
        assert!(!text(&app, size).contains("Interrupt playback"));

        app.voice.update((generation, Some(State::Speaking)));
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
        app.voice.update((generation, Some(State::Muted)));
        assert!(text(&app, size).contains("m Unmute"));
        app.press(Key::Char(VOICE_INTERRUPT_PLAYBACK), size);
        assert_eq!(
            fake.0.borrow().as_slice(),
            [FakeAction::Mute(true), FakeAction::Interrupt]
        );
        assert!(text(&app, size).contains("Muted"));
        app.press(Key::Char(VOICE_MUTE), size);
        app.voice.update((generation, Some(State::Listening)));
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
        assert!(
            !app.voice
                .key(Key::Char(VOICE_START), true, &app.capabilities)
        );
        app.voice.update((generation, Some(State::Ended)));
        assert!(text(&app, size).contains("Stopped"));
        assert_eq!(
            fake.0.borrow().as_slice(),
            [
                FakeAction::Mute(true),
                FakeAction::Interrupt,
                FakeAction::Mute(false),
                FakeAction::Stop
            ]
        );
    }

    #[test]
    fn failure_retry_and_session_change_retire_the_exact_generation() {
        let size = (80, 24);
        let mut app = session();
        app.capabilities = ready_caps();
        app.draft.insert("keep this after switching");
        let first = start(&mut app.voice, &app.capabilities);
        let obsolete = app.voice.generation;
        let diagnostic = format!("device \x1b\u{202e} {}", "z".repeat(4096));
        app.voice
            .update((obsolete, Some(State::Failed(diagnostic))));
        assert!(first.0.borrow().is_empty());
        assert!(app.voice.error.as_ref().unwrap().len() < 256);
        let frame = text(&app, size);
        assert!(frame.contains("s Retry voice chat") && frame.contains("device \\u{1b}\\u{202e}"));
        assert!(!frame.contains('\x1b') && !frame.contains('\u{202e}'));
        app.voice.update((obsolete, Some(State::Listening)));
        assert_eq!(app.voice.phase, Phase::Stopped);

        assert!(
            app.voice
                .key(Key::Char(VOICE_START), true, &app.capabilities)
        );
        let second = FakeDevice::default();
        app.voice.start_with(|_| Ok(Device::Fake(second.clone())));
        let current = app.voice.generation;
        app.voice.update((obsolete, Some(State::Ended)));
        assert!(second.0.borrow().is_empty());
        app.voice.update((current, Some(State::Listening)));
        app.switch("ses_other".into());
        assert_eq!(second.0.borrow().as_slice(), [FakeAction::Stop]);
        app.voice.update((current, Some(State::Listening)));
        assert_eq!(app.voice.phase, Phase::Stopping);
        app.voice.update((current, Some(State::Ended)));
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
        app.voice.update((generation, Some(State::Speaking)));
        assert_eq!(fake.0.borrow().as_slice(), [FakeAction::Stop]);
        app.voice.update((generation, Some(State::Ended)));
        app.online = false;
        let frame = text(&app, (80, 24));
        assert!(frame.contains("Runtime connection lost") && !frame.contains("s Retry"));
        app.online = true;
        assert!(text(&app, (80, 24)).contains("s Retry voice chat"));
        assert!(app.voice.device.is_none());

        let current = FakeDevice::default();
        app.voice.start_with(|_| Ok(Device::Fake(current.clone())));
        app.bind_connection(app.location.clone(), "replacement");
        assert_eq!(current.0.borrow().as_slice(), [FakeAction::Stop]);
        app.voice.update((app.voice.generation, Some(State::Ended)));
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
}
