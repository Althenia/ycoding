use super::*;
use crate::voice::{Conversation, Provider, Scope, State as VoiceState};

const OTHER: &str = "ses_voice_other";
const DRAFT: &str = "Keep this draft while I talk.";

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Start(String, &'static str),
    Mute(bool),
    InterruptPlayback,
    Stop,
}

struct SyntheticVoice {
    events: async_channel::Receiver<VoiceState>,
    calls: Rc<RefCell<Vec<Call>>>,
}

impl Conversation for SyntheticVoice {
    fn mute(&self, muted: bool) -> Result<(), String> {
        self.calls.borrow_mut().push(Call::Mute(muted));
        Ok(())
    }

    fn interrupt(&self) -> Result<(), String> {
        self.calls.borrow_mut().push(Call::InterruptPlayback);
        Ok(())
    }

    fn stop(&self) {
        self.calls.borrow_mut().push(Call::Stop);
    }

    fn events(&self) -> async_channel::Receiver<VoiceState> {
        self.events.clone()
    }
}

struct VoiceFixture {
    state: RefCell<Arc<State>>,
    calls: Rc<RefCell<Vec<Call>>>,
    events: RefCell<Option<async_channel::Sender<VoiceState>>>,
    session_actions: RefCell<Vec<Intent>>,
}

impl VoiceFixture {
    fn emit(&self, value: VoiceState) -> Result<(), String> {
        self.events
            .borrow()
            .as_ref()
            .ok_or("No synthetic conversation")?
            .try_send(value)
            .map_err(|error| error.to_string())
    }

    fn check_calls(&self, expected: &[Call]) -> Result<(), String> {
        let calls = self.calls.borrow();
        check(calls.as_slice() == expected, || {
            format!("Expected {expected:?}; got {calls:?}")
        })
    }
}

impl Application for VoiceFixture {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        match &intent {
            Intent::SelectSession {
                revision: 1,
                session_id,
            } if session_id == OTHER => {
                let mut snapshot = self.state.borrow_mut();
                let state = Arc::make_mut(&mut snapshot);
                state.chat.selected_session = Some(OTHER.into());
                let session = state
                    .chat
                    .session
                    .as_mut()
                    .ok_or("Synthetic Session missing")?;
                session.id = OTHER.into();
                session.title = "Another synthetic Session".into();
            }
            Intent::Send(_) | Intent::Stop { .. } => self.session_actions.borrow_mut().push(intent),
            _ => {}
        }
        Ok(())
    }

    fn snapshot(&self) -> Arc<State> {
        self.state.borrow().clone()
    }

    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.state.borrow().connection.clone(), Vec::new())
    }

    fn start_voice(
        &self,
        scope: &Scope,
        provider: Provider,
    ) -> Result<Box<dyn Conversation>, String> {
        if Scope::current(&self.state.borrow()).as_ref() != Some(scope) {
            return Err("Start was not scoped to the selected synthetic Session".into());
        }
        let label = match provider {
            Provider::GeminiLive => "Gemini Live",
            Provider::OpenAIRealtime => "OpenAI Realtime",
        };
        self.calls
            .borrow_mut()
            .push(Call::Start(scope.session.clone(), label));
        let (sender, events) = async_channel::bounded(4);
        self.events.replace(Some(sender));
        Ok(Box::new(SyntheticVoice {
            events,
            calls: self.calls.clone(),
        }))
    }

    fn shutdown(&self) {}
}

fn check(passed: bool, error: impl FnOnce() -> String) -> Result<(), String> {
    if passed { Ok(()) } else { Err(error()) }
}

struct Journey {
    window: gpui::WindowHandle<Root>,
    fixture: Rc<VoiceFixture>,
    output: PathBuf,
}

impl Journey {
    fn update<T>(
        &self,
        cx: &mut gpui::AsyncApp,
        run: impl FnOnce(&mut Desktop, &mut Window, &mut Context<Root>) -> T,
    ) -> Result<T, String> {
        self.window
            .update(cx, |root, window, cx| {
                root.0
                    .as_mut()
                    .map(|desktop| run(desktop, window, cx))
                    .ok_or("No fixture window")
            })
            .map_err(|error| error.to_string())?
            .map_err(str::to_owned)
    }

    fn click(&self, cx: &mut gpui::AsyncApp, id: &str) -> Result<(), String> {
        draw_scene(self.window.into(), cx)?;
        let [x, y, width, height] =
            probe(id).ok_or_else(|| format!("Missing voice control {id}"))?;
        cx.update_window(self.window.into(), |_, window, cx| {
            click_at(window, cx, x + width / 2., y + height / 2.)
        })
        .map_err(|error| error.to_string())
    }

    fn press(&self, cx: &mut gpui::AsyncApp, key: &'static str) -> Result<(), String> {
        draw_scene(self.window.into(), cx)?;
        let keystroke = gpui::Keystroke::parse(key).map_err(|error| error.to_string())?;
        cx.update_window(self.window.into(), |_, window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                    keystroke,
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
        })
        .map_err(|error| error.to_string())
    }

    async fn until(
        &self,
        cx: &mut gpui::AsyncApp,
        label: &str,
        condition: impl Fn(&Desktop, &Window) -> bool,
    ) -> Result<(), String> {
        let end = std::time::Instant::now() + Duration::from_secs(2);
        while !self.update(cx, |desktop, window, _| condition(desktop, window))? {
            if std::time::Instant::now() >= end {
                return Err(format!("Timed out waiting for {label}"));
            }
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
        }
        Ok(())
    }

    async fn status(&self, cx: &mut gpui::AsyncApp, label: &str) -> Result<(), String> {
        self.until(cx, label, |desktop, _| desktop.voice.status() == label)
            .await
    }

    fn capture(
        &self,
        cx: &mut gpui::AsyncApp,
        name: &str,
        baseline: Option<&Geometry>,
    ) -> Result<Geometry, String> {
        draw_scene(self.window.into(), cx)?;
        let geometry = GEOMETRY
            .with(|geometry| geometry.borrow().clone())
            .ok_or("Missing voice geometry")?;
        if let Some(baseline) = baseline {
            for part in [
                "composer-dock",
                "composer-input",
                "status-footer",
                "transcript-scroll",
                "atelier-view-Focus",
                "voice-entry",
            ] {
                check(
                    geometry.contains_key(part) && geometry.get(part) == baseline.get(part),
                    || {
                        format!(
                            "{part} moved at {name}: {:?} -> {:?}",
                            baseline.get(part),
                            geometry.get(part)
                        )
                    },
                )?;
            }
        }
        if let Some(panel) = geometry.get("voice-panel") {
            let entry = geometry
                .get("voice-entry")
                .ok_or("No anchor for voice panel")?;
            let attach = geometry
                .get("composer-attach")
                .ok_or("No Attach control beside the microphone")?;
            check(
                (attach[1] - entry[1]).abs() < 0.5 && entry[0] >= attach[0] + attach[2],
                || format!("Microphone is not beside Attach: {attach:?}, {entry:?}"),
            )?;
            check(
                panel[1] + panel[3] <= entry[1]
                    && panel[0] <= entry[0]
                    && entry[0] <= panel[0] + panel[2],
                || format!("Voice panel is not anchored above the composer: {entry:?}, {panel:?}"),
            )?;
            for part in [
                "voice-gemini",
                "voice-openai",
                "voice-mute",
                "voice-unmute",
                "voice-interrupt",
                "voice-close",
            ] {
                let element = geometry
                    .get(part)
                    .ok_or_else(|| format!("Missing {part}"))?;
                let [x, y, width, height] = *element;
                check(
                    width >= 24.
                        && height >= 24.
                        && x >= panel[0]
                        && y >= panel[1]
                        && x + width <= panel[0] + panel[2]
                        && y + height <= panel[1] + panel[3],
                    || format!("{part} outside voice panel: {element:?}, {panel:?}"),
                )?;
            }
        }
        let image = self
            .update(cx, |_, window, _| window.render_to_image())?
            .map_err(|error| error.to_string())?;
        image
            .save(self.output.join(format!("{name}.png")))
            .map_err(|error| error.to_string())?;
        Ok(geometry)
    }

    async fn open(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        self.click(cx, "voice-entry")?;
        self.until(cx, "voice setup and provider focus", |desktop, window| {
            desktop.voice.open() && desktop.voice.provider_focus.is_focused(window)
        })
        .await
    }

    async fn choose(
        &self,
        cx: &mut gpui::AsyncApp,
        choice: Provider,
        id: &str,
    ) -> Result<(), String> {
        self.click(cx, id)?;
        self.until(cx, "provider selection", |desktop, _| {
            desktop.voice.choice == Some(choice)
        })
        .await
    }

    async fn run(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        let base = self.capture(cx, "01-entry", None)?;
        self.open(cx).await?;
        let setup = self.capture(cx, "02-setup", Some(&base))?;
        self.click(cx, "voice-start")?;
        self.choose(cx, Provider::OpenAIRealtime, "voice-openai")
            .await?;
        self.fixture.check_calls(&[])?;
        self.click(cx, "voice-start")?;
        self.status(cx, "Connecting…").await?;
        self.capture(cx, "03-connecting", Some(&base))?;
        self.fixture.emit(VoiceState::Listening)?;
        self.status(cx, "Listening").await?;
        self.click(cx, "voice-mute")?;
        let open_ai = || Call::Start(SESSION_ID.into(), "OpenAI Realtime");
        self.until(cx, "mute command", |_, _| {
            self.fixture.calls.borrow().len() == 2
        })
        .await?;
        self.fixture.check_calls(&[open_ai(), Call::Mute(true)])?;
        self.fixture.emit(VoiceState::Muted)?;
        self.status(cx, "Microphone muted").await?;
        self.capture(cx, "04-muted", Some(&base))?;
        self.click(cx, "voice-unmute")?;
        self.until(cx, "unmute command", |_, _| {
            self.fixture.calls.borrow().len() == 3
        })
        .await?;
        self.fixture.emit(VoiceState::Speaking)?;
        self.status(cx, "Speaking").await?;
        self.capture(cx, "05-speaking", Some(&base))?;
        self.click(cx, "voice-interrupt")?;
        self.until(cx, "playback interrupt", |_, _| {
            self.fixture.calls.borrow().len() == 4
        })
        .await?;
        self.fixture.check_calls(&[
            open_ai(),
            Call::Mute(true),
            Call::Mute(false),
            Call::InterruptPlayback,
        ])?;
        self.fixture.emit(VoiceState::Listening)?;
        self.status(cx, "Listening").await?;
        self.click(cx, "voice-end")?;
        self.status(cx, "Ending voice chat…").await?;
        draw_scene(self.window.into(), cx)?;
        check(probe("voice-start").is_none(), || {
            "Start was available before Stop settled".into()
        })?;
        self.fixture.emit(VoiceState::Ended)?;
        self.status(cx, "Voice chat ended. The microphone is off.")
            .await?;
        self.click(cx, "voice-start")?;
        self.status(cx, "Connecting…").await?;
        self.fixture.emit(VoiceState::Failed(
            "Microphone access was denied. Check permission and retry.".into(),
        ))?;
        self.status(
            cx,
            "Microphone access was denied. Check permission and retry.",
        )
        .await?;
        let failed = self.capture(cx, "06-failed", Some(&base))?;
        check(
            setup.get("voice-panel") == failed.get("voice-panel")
                && setup.get("voice-status") == failed.get("voice-status"),
            || "Failure moved the voice panel or its status slot".into(),
        )?;
        check(self.fixture.calls.borrow().len() == 7, || {
            "Failure automatically restarted voice".into()
        })?;
        check(
            self.update(cx, |desktop, _, _| desktop.draft.text() == DRAFT)?,
            || "Voice changed the text draft".into(),
        )?;
        self.click(cx, "voice-start")?;
        self.status(cx, "Connecting…").await?;
        self.update(cx, |desktop, window, cx| {
            self.fixture.emit(VoiceState::Speaking)?;
            desktop.handle(
                Action::Intent(Intent::SelectSession {
                    revision: 1,
                    session_id: OTHER.into(),
                }),
                window,
                cx,
            );
            desktop.refresh(window, cx);
            Ok::<(), String>(())
        })??;
        self.until(cx, "voice retired on Session switch", |desktop, _| {
            !desktop.voice.open() && desktop.state.chat.selected_session.as_deref() == Some(OTHER)
        })
        .await?;
        self.capture(cx, "07-session-switch", None)?;
        self.open(cx).await?;
        self.press(cx, "enter")?;
        self.until(cx, "keyboard provider choice", |desktop, _| {
            desktop.voice.choice == Some(Provider::GeminiLive)
        })
        .await?;
        self.click(cx, "voice-start")?;
        self.status(cx, "Connecting…").await?;
        self.press(cx, "escape")?;
        self.until(cx, "escape and entry focus return", |desktop, window| {
            !desktop.voice.open() && desktop.voice.entry_focus.is_focused(window)
        })
        .await?;
        self.capture(cx, "08-keyboard-dismissal", None)?;
        self.open(cx).await?;
        self.choose(cx, Provider::GeminiLive, "voice-gemini")
            .await?;
        self.click(cx, "voice-start")?;
        self.status(cx, "Connecting…").await?;
        self.update(cx, |_, window, _| window.remove_window())?;
        let end = std::time::Instant::now() + Duration::from_secs(2);
        while self.fixture.calls.borrow().len() < 13 && std::time::Instant::now() < end {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
        }
        let gemini = || Call::Start(OTHER.into(), "Gemini Live");
        self.fixture.check_calls(&[
            open_ai(),
            Call::Mute(true),
            Call::Mute(false),
            Call::InterruptPlayback,
            Call::Stop,
            open_ai(),
            Call::Stop,
            open_ai(),
            Call::Stop,
            gemini(),
            Call::Stop,
            gemini(),
            Call::Stop,
        ])?;
        check(self.fixture.session_actions.borrow().is_empty(), || {
            "Voice sent a text prompt or interrupted the coding Session".into()
        })
    }
}

pub fn voice_journey(output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let appearance = if width < 1200 { "dark" } else { "light" };
    fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let mut state = Scene::AtelierPaletteCalm.state();
    state.chat.requests = Read::Unavailable;
    let fixture = Rc::new(VoiceFixture {
        state: RefCell::new(Arc::new(state)),
        calls: Rc::default(),
        events: RefCell::default(),
        session_actions: RefCell::default(),
    });
    let outcome = Rc::new(RefCell::new(Err("Voice journey exited early".into())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        MIRROR_COMPOSER.set(true);
        cx.set_reduce_motion(true);
        let viewport = size(px(f32::from(width)), px(f32::from(height)));
        let bounds = Bounds::centered(None, viewport, cx);
        let layout = output.join("layout.json");
        let app = fixture.clone();
        let window = cx.open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| {
                window.resize(viewport);
                Root(
                    Desktop::new(app, layout, window, cx)
                        .ok()
                        .map(|mut desktop| {
                            desktop.atelier_view = crate::atelier::View::Focus;
                            desktop.companion.state.open = false;
                            desktop.appearance.theme = appearance;
                            desktop.apply_theme(cx);
                            desktop.draft.edit(DRAFT.into());
                            desktop.draft_sync = true;
                            desktop.update_inputs();
                            desktop
                        }),
                )
            })
        });
        match window {
            Ok(window) => cx.spawn(async move |cx| {
                let journey = Journey { window, fixture, output };
                *result.borrow_mut() = journey.run(cx).await;
                if result.borrow().is_ok() {
                    println!("Voice controls verified with a synthetic conversation at {width}x{height} ({appearance}).");
                }
                cx.update(|cx| cx.quit());
            }).detach(),
            Err(error) => {
                *result.borrow_mut() = Err(error.to_string());
                cx.quit();
            }
        }
    });
    outcome.replace(Ok(()))
}
