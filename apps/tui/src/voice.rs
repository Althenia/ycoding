use crate::{
    chrome::{ERROR, INFO, WARNING},
    dialog::{self, PANEL, Panel, SUBDUED, TEXT, style},
    keymap::{
        VOICE_GEMINI_LIVE, VOICE_INTERRUPT_PLAYBACK, VOICE_MUTE, VOICE_OPENAI_REALTIME,
        VOICE_START, VOICE_STOP,
    },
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

    pub(crate) fn key(&mut self, key: Key, online: bool) -> bool {
        let Key::Char(key) = key else { return false };
        if let Some(device) = &self.device {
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
        let choice = match key {
            VOICE_GEMINI_LIVE => Provider::GeminiLive,
            VOICE_OPENAI_REALTIME => Provider::OpenAIRealtime,
            VOICE_START => return online && self.provider.is_some(),
            _ => return false,
        };
        if self.provider != Some(choice) {
            self.provider = Some(choice);
            self.error = None;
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

    pub(crate) fn footer(&self) -> Option<(String, Color)> {
        if self.device.is_none() && self.error.is_none() {
            return None;
        }
        let (state, ink) = self.status();
        Some((format!("Voice: {state}"), ink))
    }

    pub(crate) fn panel(&self, size: (usize, usize), online: bool) -> Panel {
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
        let (state, ink) = self.status();
        let mut lines = vec![
            row("Voice conversation", TEXT, PANEL, true),
            row(state, ink, PANEL, true),
        ];
        if self.device.is_some() {
            if let Some(provider) = self.provider {
                lines.push(row(provider_name(provider), TEXT, PANEL, false));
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
        } else {
            for (key, provider) in [
                (VOICE_GEMINI_LIVE, Provider::GeminiLive),
                (VOICE_OPENAI_REALTIME, Provider::OpenAIRealtime),
            ] {
                let selected = self.provider == Some(provider);
                let mark = if selected { "▸" } else { " " };
                lines.push(row(
                    &format!("{mark} {key} {}", provider_name(provider)),
                    if selected { INFO } else { TEXT },
                    if selected { dialog::SELECTED } else { PANEL },
                    selected,
                ));
            }
            if online && self.provider.is_some() {
                let caption = if self.error.is_some() {
                    "Retry"
                } else {
                    "Start"
                };
                lines.push(row(&format!("{VOICE_START} {caption}"), TEXT, PANEL, false));
            } else {
                lines.push(row(
                    if online {
                        "Choose a provider to start"
                    } else {
                        "Connect to start voice"
                    },
                    SUBDUED,
                    PANEL,
                    false,
                ));
            }
            lines.push(row("Esc close", SUBDUED, PANEL, false));
        }
        if let Some(error) = &self.error {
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

    fn start(voice: &mut Voice) -> FakeDevice {
        let fake = FakeDevice::default();
        assert!(!voice.key(Key::Char(VOICE_START), true));
        assert!(!voice.key(Key::Char(VOICE_OPENAI_REALTIME), true));
        assert!(!voice.key(Key::Char(VOICE_START), false));
        assert!(voice.key(Key::Char(VOICE_START), true));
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
        app.draft.insert("draft β");
        let cursor = app.draft.cursor();
        assert_eq!(app.probe(Key::Char(VOICE_START), size), "none");
        app.press(Key::Char(VOICE_GEMINI_LIVE), size);
        assert!(text(&app, size).contains("s Start"));
        assert_eq!(app.probe(Key::Char(VOICE_START), size), "voice start");
        assert!(app.voice.device.is_none());
        app.voice.reset();
        let fake = start(&mut app.voice);
        let generation = app.voice.generation;
        app.voice.start_with(|_| panic!("duplicate Start"));
        assert!(!app.voice.key(Key::Char(VOICE_START), true));
        assert!(text(&app, size).contains("Connecting"));
        assert!(!text(&app, size).contains("Interrupt playback"));

        app.voice.update((generation, Some(State::Speaking)));
        for (w, h) in [(110, 50), size] {
            let frame = text(&app, (w, h));
            for expected in [
                "OpenAI Realtime",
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
        assert!(!app.voice.key(Key::Char(VOICE_START), true));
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
        app.draft.insert("keep this after switching");
        let first = start(&mut app.voice);
        let obsolete = app.voice.generation;
        let diagnostic = format!("device \x1b\u{202e} {}", "z".repeat(4096));
        app.voice
            .update((obsolete, Some(State::Failed(diagnostic))));
        assert!(first.0.borrow().is_empty());
        assert!(app.voice.error.as_ref().unwrap().len() < 256);
        let frame = text(&app, size);
        assert!(frame.contains("s Retry") && frame.contains("device \\u{1b}\\u{202e}"));
        assert!(!frame.contains('\x1b') && !frame.contains('\u{202e}'));
        app.voice.update((obsolete, Some(State::Listening)));
        assert_eq!(app.voice.phase, Phase::Stopped);

        assert!(app.voice.key(Key::Char(VOICE_START), true));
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
        assert!(app.voice.footer().is_none());
        app.switch("ses_voice".into());
        assert_eq!(app.draft.text(), "keep this after switching");
    }

    #[test]
    fn voice_disconnect_and_reset_do_not_restart_capture() {
        let mut app = session();
        let fake = start(&mut app.voice);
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
        assert!(text(&app, (80, 24)).contains("s Retry"));
        assert!(app.voice.device.is_none());

        let current = FakeDevice::default();
        app.voice.start_with(|_| Ok(Device::Fake(current.clone())));
        app.bind_connection(app.location.clone(), "replacement");
        assert_eq!(current.0.borrow().as_slice(), [FakeAction::Stop]);
        app.voice.update((app.voice.generation, Some(State::Ended)));
        assert!(app.voice.footer().is_none());
    }
}
