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
        if let Some(strip) = geometry.get("voice-strip") {
            let entry = geometry
                .get("voice-entry")
                .ok_or("No microphone for the voice strip")?;
            check(strip[1] + strip[3] <= entry[1], || {
                format!("Voice strip is not above the composer: {entry:?}, {strip:?}")
            })?;
            for part in ["voice-mute", "voice-interrupt"] {
                let Some(element) = geometry.get(part) else {
                    continue;
                };
                let [x, y, width, height] = *element;
                check(
                    width >= 24.
                        && height >= 24.
                        && x >= strip[0]
                        && y >= strip[1]
                        && x + width <= strip[0] + strip[2]
                        && y + height <= strip[1] + strip[3],
                    || format!("{part} outside the voice strip: {element:?}, {strip:?}"),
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

    async fn toggle(&self, cx: &mut gpui::AsyncApp, calls: usize) -> Result<(), String> {
        self.click(cx, "voice-entry")?;
        self.until(cx, "microphone toggle", |_, _| {
            self.fixture.calls.borrow().len() == calls
        })
        .await
    }

    fn choose(&self, cx: &mut gpui::AsyncApp, choice: Provider, saved: &str) -> Result<(), String> {
        self.update(cx, |desktop, window, cx| {
            desktop.handle(Action::Voice(voice::Action::Choose(choice)), window, cx)
        })?;
        let file = fs::read_to_string(self.output.join("voice.json"))
            .map_err(|error| error.to_string())?;
        check(
            self.update(cx, |desktop, _, _| desktop.voice.choice == choice)?
                && file.contains(saved),
            || format!("Voice provider was not saved as {saved}: {file}"),
        )
    }

    fn strip_shown(&self, cx: &mut gpui::AsyncApp) -> Result<bool, String> {
        draw_scene(self.window.into(), cx)?;
        Ok(probe("voice-strip").is_some())
    }

    async fn run(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        let base = self.capture(cx, "01-entry", None)?;
        for part in [
            "voice-strip",
            "voice-panel",
            "voice-gemini",
            "voice-openai",
            "voice-start",
            "voice-close",
        ] {
            check(probe(part).is_none(), || {
                format!("{part} shown before voice starts")
            })?;
        }
        self.choose(cx, Provider::OpenAIRealtime, "openaiRealtime")?;
        self.fixture.check_calls(&[])?;
        let open_ai = || Call::Start(SESSION_ID.into(), "OpenAI Realtime");
        self.toggle(cx, 1).await?;
        self.fixture.check_calls(&[open_ai()])?;
        self.status(cx, "Connecting…").await?;
        self.capture(cx, "02-connecting", Some(&base))?;
        self.fixture.emit(VoiceState::Listening)?;
        self.status(cx, "Listening").await?;
        check(probe("voice-interrupt").is_none(), || {
            "Interrupt playback shown while nothing plays".into()
        })?;
        self.click(cx, "voice-mute")?;
        self.until(cx, "mute command", |_, _| {
            self.fixture.calls.borrow().len() == 2
        })
        .await?;
        self.fixture.emit(VoiceState::Muted)?;
        self.status(cx, "Microphone muted").await?;
        self.capture(cx, "03-muted", Some(&base))?;
        self.click(cx, "voice-mute")?;
        self.until(cx, "unmute command", |_, _| {
            self.fixture.calls.borrow().len() == 3
        })
        .await?;
        self.fixture.emit(VoiceState::Speaking)?;
        self.status(cx, "Speaking").await?;
        self.capture(cx, "04-speaking", Some(&base))?;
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
        self.toggle(cx, 5).await?;
        self.status(cx, "Ending voice chat…").await?;
        self.click(cx, "voice-entry")?;
        check(self.fixture.calls.borrow().len() == 5, || {
            "The microphone restarted voice before Stop settled".into()
        })?;
        self.fixture.emit(VoiceState::Ended)?;
        self.until(cx, "voice strip removed after ending", |desktop, _| {
            !desktop.voice.open()
        })
        .await?;
        check(!self.strip_shown(cx)?, || {
            "Voice strip stayed after ending".into()
        })?;
        self.toggle(cx, 6).await?;
        self.status(cx, "Connecting…").await?;
        self.fixture.emit(VoiceState::Failed(
            "Microphone access was denied. Check permission and retry.".into(),
        ))?;
        self.status(
            cx,
            "Microphone access was denied. Check permission and retry.",
        )
        .await?;
        check(self.strip_shown(cx)?, || {
            "Failure is not shown beside the composer".into()
        })?;
        self.capture(cx, "05-failed", Some(&base))?;
        check(self.fixture.calls.borrow().len() == 7, || {
            "Failure automatically restarted voice".into()
        })?;
        check(
            self.update(cx, |desktop, _, _| desktop.draft.text() == DRAFT)?,
            || "Voice changed the text draft".into(),
        )?;
        self.toggle(cx, 8).await?;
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
        self.capture(cx, "06-session-switch", None)?;
        self.choose(cx, Provider::GeminiLive, "geminiLive")?;
        self.update(cx, |desktop, window, cx| {
            window.focus(&desktop.voice.entry_focus, cx)
        })?;
        self.press(cx, "enter")?;
        self.until(cx, "keyboard toggle", |_, _| {
            self.fixture.calls.borrow().len() == 10
        })
        .await?;
        self.status(cx, "Connecting…").await?;
        self.press(cx, "escape")?;
        self.until(cx, "escape and entry focus return", |desktop, window| {
            !desktop.voice.open() && desktop.voice.entry_focus.is_focused(window)
        })
        .await?;
        self.capture(cx, "07-keyboard-dismissal", None)?;
        self.toggle(cx, 12).await?;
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
