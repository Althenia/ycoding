use super::*;
use crate::interaction::{Command, Generation, Owner, PauseReason, Platform, Status, View};
use crate::live_control::{Listening, Live, Mode, Phase, Report, Task};
use ycoding_client::voice_device::LiveVoiceEvent;

const DRAFT: &str = "Keep this draft while live control runs.";
const GENERATION: &str = "5b0f3d1e-2c4a-4f6b-9d8e-7a1c3b5d9e20";
const CORRECTION_DRAFT: &str = "half-typed correction";

struct SyntheticListening {
    events: async_channel::Receiver<LiveVoiceEvent>,
    ended: Rc<std::cell::Cell<usize>>,
    cuts: Rc<std::cell::Cell<usize>>,
}

impl Listening for SyntheticListening {
    fn say(&self, text: &str, generation: &Generation, _intent: u64) -> Result<(), String> {
        assert!(!text.trim().is_empty());
        assert_eq!(generation.0.as_str(), Some(GENERATION));
        Ok(())
    }

    fn cut(&self) {
        self.cuts.set(self.cuts.get() + 1);
    }
    fn events(&self) -> async_channel::Receiver<LiveVoiceEvent> {
        self.events.clone()
    }

    fn end(&self) {
        self.ended.set(self.ended.get() + 1);
    }
}

struct LiveFixture {
    state: RefCell<Arc<State>>,
    commands: RefCell<Vec<Command>>,
    other: RefCell<Vec<Intent>>,
    listens: std::cell::Cell<usize>,
    ended: Rc<std::cell::Cell<usize>>,
    cuts: Rc<std::cell::Cell<usize>>,
    voice: RefCell<Option<async_channel::Sender<LiveVoiceEvent>>>,
}

fn generation() -> Generation {
    Generation(GENERATION.into())
}

fn task(intent: u64, step: &str, outcome: Option<Phase>, decisions: u64) -> Live {
    Live {
        mode: Mode::WorkWithMe,
        machine: Some("Synthetic Mac".into()),
        task: Some(Task {
            intent,
            step: Some(step.into()),
            outcome,
            summary: outcome.map(|_| "Parallel jobs slider highlighted".into()),
            anchor: Some("msg_atelier_prompt_2".into()),
            agent: Some("YCoding".into()),
            decisions,
            voice: None,
        }),
        unsupported: false,
    }
}

impl LiveFixture {
    fn view(&self) -> Result<View, String> {
        self.state
            .borrow()
            .interaction
            .clone()
            .ok_or_else(|| "No live view".into())
    }

    fn set(&self, status: Status, live: Option<Live>) {
        let mut snapshot = self.state.borrow_mut();
        let state = Arc::make_mut(&mut snapshot);
        if let Some(view) = &mut state.interaction {
            view.status = Read::Ready(status);
            view.live = live;
            view.busy = None;
        }
    }

    fn active(&self, intent: u64, step: &str, outcome: Option<Phase>, decisions: u64) {
        self.set(
            Status::Active {
                platform: Platform::Macos,
                generation: generation(),
                label: "Selected macOS window".into(),
            },
            Some(task(intent, step, outcome, decisions)),
        );
    }

    fn request_voice(&self, requested: bool) {
        let mut snapshot = self.state.borrow_mut();
        if let Some(task) = Arc::make_mut(&mut snapshot)
            .interaction
            .as_mut()
            .and_then(|view| view.live.as_mut())
            .and_then(|live| live.task.as_mut())
        {
            task.voice = Some(requested);
        }
    }

    fn set_voice_ready(&self) -> Result<(), String> {
        let mut snapshot = self.state.borrow_mut();
        let revision = snapshot
            .connection
            .revision()
            .ok_or("Synthetic connection is not ready")?;
        let state = Arc::make_mut(&mut snapshot);
        state.meeting.capabilities_revision = Some(revision);
        state.meeting.capabilities = Some(crate::meeting::Capabilities {
            voice_enabled: Some(true),
            voice_configured: Some(true),
            voice_provider: Some("google".into()),
            voice_profile: Some("studio-key".into()),
            ..Default::default()
        });
        Ok(())
    }

    fn executed(&self) -> Vec<Command> {
        self.commands
            .borrow()
            .iter()
            .filter(|command| {
                !matches!(
                    command,
                    Command::Refresh | Command::Inhibit(_) | Command::PillAudio { .. }
                )
            })
            .cloned()
            .collect()
    }

    fn emit(&self, event: LiveVoiceEvent) -> Result<(), String> {
        self.voice
            .borrow()
            .as_ref()
            .ok_or("No synthetic listener")?
            .try_send(event)
            .map_err(|error| error.to_string())
    }
}

impl Application for LiveFixture {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        let Intent::Interaction(owner, command) = intent else {
            self.other.borrow_mut().push(intent);
            return Ok(());
        };
        if Some(owner) != Owner::current(&self.state.borrow()) {
            return Err("Live control command for another Session");
        }
        self.commands.borrow_mut().push(command.clone());
        let intent = self
            .view()
            .ok()
            .and_then(|view| view.live?.task.map(|task| task.intent))
            .unwrap_or(0);
        match command {
            Command::Live(_, Mode::WorkWithMe) => self.active(1, "observe", None, 0),
            Command::Steer { .. } => {
                self.active(intent + 1, "highlight", Some(Phase::Dispatched), 0)
            }
            Command::Pause(_) => self.set(
                Status::Paused {
                    platform: Platform::Macos,
                    generation: generation(),
                    label: "Selected macOS window".into(),
                    reason: PauseReason::UserTakeover,
                },
                Some(task(intent + 1, "observe", None, 0)),
            ),
            Command::Resume(_) => self.active(intent, "observe", None, 0),
            Command::Stop(_) => self.set(
                Status::Stopped {
                    platform: Platform::Macos,
                    generation: generation(),
                    reason: crate::interaction::StopReason::Stopped,
                    cleanup: crate::interaction::Cleanup::Pending,
                },
                None,
            ),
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

    fn start_live_voice(
        &self,
        scope: &crate::voice::Scope,
        _prefs: &crate::voice_audio::Prefs,
    ) -> Result<Box<dyn Listening>, String> {
        if crate::voice::Scope::current(&self.state.borrow()).as_ref() != Some(scope) {
            return Err("Listening was not scoped to the selected synthetic Session".into());
        }
        self.listens.set(self.listens.get() + 1);
        let (sender, events) = async_channel::bounded(8);
        self.voice.replace(Some(sender));
        Ok(Box::new(SyntheticListening {
            events,
            ended: self.ended.clone(),
            cuts: self.cuts.clone(),
        }))
    }

    fn shutdown(&self) {}
}

fn check(passed: bool, error: impl FnOnce() -> String) -> Result<(), String> {
    if passed { Ok(()) } else { Err(error()) }
}

struct Journey {
    window: gpui::WindowHandle<Root>,
    fixture: Rc<LiveFixture>,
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

    fn refresh(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        self.update(cx, |desktop, window, cx| {
            desktop.refresh(window, cx);
            cx.notify();
        })
    }

    fn click(&self, cx: &mut gpui::AsyncApp, id: &str) -> Result<(), String> {
        draw_scene(self.window.into(), cx)?;
        let [x, y, width, height] = probe(id).ok_or_else(|| format!("Missing control {id}"))?;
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
        condition: impl Fn(&Desktop) -> bool,
    ) -> Result<(), String> {
        let end = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            self.refresh(cx)?;
            if self.update(cx, |desktop, _, _| condition(desktop))? {
                return Ok(());
            }
            if std::time::Instant::now() >= end {
                return Err(format!("Timed out waiting for {label}"));
            }
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
        }
    }

    async fn executed(&self, cx: &mut gpui::AsyncApp, count: usize) -> Result<(), String> {
        self.until(cx, &format!("{count} live commands"), |_| {
            self.fixture.executed().len() >= count
        })
        .await?;
        let executed = self.fixture.executed();
        check(executed.len() == count, || {
            format!("Expected {count} commands, got {executed:?}")
        })?;
        self.in_background(cx, &format!("command {count}"))
    }

    fn in_background(&self, cx: &mut gpui::AsyncApp, stage: &str) -> Result<(), String> {
        let active = self.update(cx, |_, window, _| window.is_window_active())?;
        let requests = super::activation_requests();
        check(!active && requests == 0, || {
            format!(
                "Desktop took focus at {stage}: key window {active}, {requests} activation requests"
            )
        })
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
            .ok_or("Missing live geometry")?;
        self.in_background(cx, name)?;
        if let Some(baseline) = baseline {
            for part in ["composer-dock", "composer-input", "status-footer"] {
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
        if let Some(panel) = geometry.get("live-control-panel") {
            let dock = geometry.get("composer-dock").ok_or("No composer")?;
            check(panel[1] + panel[3] <= dock[1] + 0.5, || {
                format!("Live control panel overlaps the composer: {panel:?} {dock:?}")
            })?;
            for above in ["main-header", "interaction-control"] {
                if let Some(above) = geometry.get(above) {
                    check(panel[1] + 0.5 >= above[1] + above[3], || {
                        format!(
                            "Live control panel is clipped at {name}: {panel:?} under {above:?}"
                        )
                    })?;
                }
            }
            for part in ["live-stop-control", "live-stop-action", "live-close"] {
                if let Some(element) = geometry.get(part) {
                    let [x, y, width, height] = *element;
                    check(
                        height >= 24.
                            && x >= panel[0]
                            && y >= panel[1]
                            && x + width <= panel[0] + panel[2] + 0.5
                            && y + height <= panel[1] + panel[3] + 0.5,
                        || format!("{part} outside the live panel: {element:?}, {panel:?}"),
                    )?;
                }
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

    async fn switch(
        &self,
        cx: &mut gpui::AsyncApp,
        view: crate::atelier::View,
    ) -> Result<(), String> {
        self.update(cx, |desktop, window, cx| {
            desktop.handle(Action::AtelierView(view), window, cx);
            desktop.sync_live(window, cx);
        })?;
        self.until(cx, "view switch", |desktop| desktop.atelier_view == view)
            .await
    }

    fn correction(&self, cx: &mut gpui::AsyncApp) -> Result<String, String> {
        self.update(cx, |desktop, _, _| {
            desktop.field_text(super::super::live_control::CORRECTION)
        })
    }

    async fn run(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        use crate::atelier::View as Tab;
        let base = self.capture(cx, "01-entry", None)?;
        check(probe("live-control-panel").is_none(), || {
            "Live control opened without a request".into()
        })?;
        let entry = probe("live-control-entry").ok_or("No composer entry")?;
        let voice = probe("voice-entry").ok_or("No voice entry")?;
        check(
            (entry[1] - voice[1]).abs() < 0.5 && entry[0] >= voice[0] + voice[2],
            || format!("Live control entry is not beside Voice: {voice:?} {entry:?}"),
        )?;
        self.click(cx, "live-control-entry")?;
        self.until(cx, "opened panel", |desktop| desktop.live.open)
            .await?;
        check(self.fixture.executed().is_empty(), || {
            "Opening Live control requested control before Start".into()
        })?;
        self.click(cx, "live-start")?;
        self.executed(cx, 1).await?;
        check(
            matches!(
                self.fixture.executed()[0],
                Command::Live(crate::interaction::Request::Macos, Mode::WorkWithMe)
            ),
            || "Start did not request attended control of a Mac window".into(),
        )?;
        self.capture(cx, "02-requested", Some(&base))?;
        check(probe("live-routes").is_some(), || {
            "No destination indicator".into()
        })?;
        check(probe("live-gaps").is_none(), || {
            "Granted capabilities reported a gap".into()
        })?;
        self.until(cx, "active control", |desktop| {
            desktop
                .inputs
                .contains_key(super::super::live_control::CORRECTION)
        })
        .await?;
        self.capture(cx, "03-active", Some(&base))?;
        check(probe("live-voice-route").is_some(), || {
            "The shared voice route is not shown while voice is not configured".into()
        })?;
        self.click(cx, "live-listen")?;
        draw_scene(self.window.into(), cx)?;
        check(self.fixture.listens.get() == 0, || {
            "Listen started although voice is not configured".into()
        })?;
        self.capture(cx, "03b-voice-disabled", Some(&base))?;
        self.fixture.set_voice_ready()?;
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        self.click(cx, "live-listen")?;
        self.until(cx, "listening", |_| self.fixture.listens.get() == 1)
            .await?;
        self.fixture.emit(LiveVoiceEvent::Listening)?;
        self.fixture.emit(LiveVoiceEvent::Onset)?;
        self.fixture.emit(LiveVoiceEvent::Partial {
            utterance: 1,
            text: "Find the build".into(),
        })?;
        self.until(cx, "partial transcript", |desktop| {
            desktop.live.transcript.partial() == "Find the build"
        })
        .await?;
        check(self.fixture.executed().len() == 1, || {
            "A partial transcript drove a command".into()
        })?;
        let inhibits = self
            .fixture
            .commands
            .borrow()
            .iter()
            .filter(|command| matches!(command, Command::Inhibit(sent) if *sent == generation()))
            .count();
        check(inhibits == 0, || {
            format!("The onset event sent {inhibits} inhibits beside the engine's own")
        })?;
        self.capture(cx, "04-listening", Some(&base))?;
        self.fixture.emit(LiveVoiceEvent::Instruction {
            utterance: 1,
            text: "Find the build settings and show me where to change the parallel jobs".into(),
        })?;
        self.executed(cx, 2).await?;
        check(
            matches!(&self.fixture.executed()[1], Command::Steer { spoken: true, text, .. } if text.starts_with("Find the build settings")),
            || "The stable instruction was not sent as spoken steering".into(),
        )?;
        self.update(cx, |desktop, window, cx| {
            if let Some(field) = desktop.inputs.get(super::super::live_control::CORRECTION) {
                field.set_text("Actually, just show me where it is");
            }
            desktop.handle(
                Action::Live(super::super::live_control::Action::Correct),
                window,
                cx,
            );
        })?;
        self.executed(cx, 3).await?;
        check(
            matches!(&self.fixture.executed()[2], Command::Steer { spoken: false, text, .. } if text == "Actually, just show me where it is"),
            || "Typing while the microphone is live was not a typed correction".into(),
        )?;
        check(self.fixture.cuts.get() == 1, || {
            "A typed correction did not cut queued speech".into()
        })?;
        self.fixture
            .active(4, "highlight", Some(Phase::Verified), 1);
        self.fixture.emit(LiveVoiceEvent::Partial {
            utterance: 2,
            text: "and then".into(),
        })?;
        self.update(cx, |desktop, _, _| {
            if let Some(field) = desktop.inputs.get(super::super::live_control::CORRECTION) {
                field.set_text(CORRECTION_DRAFT);
            }
        })?;
        self.until(cx, "speech during a pending decision", |desktop| {
            desktop.live.transcript.partial() == "and then"
        })
        .await?;
        for (tab, name) in [
            (Tab::Canvas, "05-board"),
            (Tab::Focus, "06-focus"),
            (Tab::Timeline, "07-timeline"),
        ] {
            self.switch(cx, tab).await?;
            let geometry = self.capture(cx, name, None)?;
            check(geometry.contains_key("live-control-panel"), || {
                format!("{name} lost live control")
            })?;
            if tab == Tab::Canvas {
                check(
                    geometry
                        .keys()
                        .filter(|key| key.starts_with("atelier-sheet-live:"))
                        .count()
                        == 1,
                    || "The Board does not show exactly one live task".into(),
                )?;
            }
            check(self.fixture.executed().len() == 3, || {
                format!("{name} re-executed: {:?}", self.fixture.executed())
            })?;
            check(
                self.fixture.listens.get() == 1 && self.fixture.ended.get() == 0,
                || format!("{name} restarted or ended listening"),
            )?;
            check(self.correction(cx)? == CORRECTION_DRAFT, || {
                format!("{name} lost the correction draft")
            })?;
            check(
                self.update(cx, |desktop, _, _| desktop.draft.text() == DRAFT)?,
                || format!("{name} changed the composer draft"),
            )?;
        }
        self.click(cx, "live-end-voice")?;
        self.until(cx, "End voice", |desktop| {
            self.fixture.ended.get() == 1
                && desktop.live.voice == super::super::live_control::Voice::Off
        })
        .await?;
        check(
            self.fixture.executed().len() == 3
                && self.update(cx, |desktop, _, _| {
                    desktop.live_view().is_some_and(|view| {
                        matches!(view.status, Read::Ready(Status::Active { .. }))
                    })
                })?,
            || "End voice changed the running task".into(),
        )?;
        self.click(cx, "live-listen")?;
        self.until(cx, "listening again", |_| self.fixture.listens.get() == 2)
            .await?;
        self.click(cx, "live-takeover")?;
        self.executed(cx, 4).await?;
        self.until(cx, "takeover", |desktop| {
            desktop
                .live_view()
                .is_some_and(|view| matches!(view.status, Read::Ready(Status::Paused { .. })))
        })
        .await?;
        self.capture(cx, "08-you-have-control", None)?;
        self.click(cx, "live-resume")?;
        self.executed(cx, 5).await?;
        check(
            self.update(cx, |desktop, window, _| {
                desktop.live.stop_focus.is_focused(window)
            })?,
            || "Resume left keyboard focus nowhere".into(),
        )?;
        self.fixture.request_voice(false);
        self.until(cx, "task voice off ends listening", |desktop| {
            self.fixture.ended.get() == 2
                && desktop.live.voice == super::super::live_control::Voice::Off
        })
        .await?;
        self.fixture.request_voice(true);
        self.in_background(cx, "task voice requested")?;
        self.capture(cx, "08b-voice-requested", None)?;
        check(
            self.fixture.listens.get() == 2 && self.fixture.ended.get() == 2,
            || "A task voice request opened the microphone without the user".into(),
        )?;
        self.click(cx, "live-listen")?;
        self.until(cx, "listening on an explicit click", |_| {
            self.fixture.listens.get() == 3
        })
        .await?;
        self.press(cx, "escape")?;
        self.until(cx, "first Escape hides the panel", |desktop| {
            !desktop.live.open
        })
        .await?;
        check(probe("live-stop-control").is_some(), || {
            "Stop control left with the panel".into()
        })?;
        check(self.fixture.executed().len() == 5, || {
            "A single Escape stopped control".into()
        })?;
        self.capture(cx, "09-strip", None)?;
        self.press(cx, "escape")?;
        check(self.fixture.executed().len() == 5, || {
            "An Escape after the double-press window stopped control".into()
        })?;
        self.press(cx, "escape")?;
        self.executed(cx, 6).await?;
        check(
            matches!(self.fixture.executed()[5], Command::Stop(ref sent) if *sent == generation()),
            || "Double Escape did not stop control".into(),
        )?;
        self.until(cx, "listening ends with control", |_| {
            self.fixture.ended.get() == 3
        })
        .await?;
        self.capture(cx, "10-stopped", None)?;
        check(
            self.fixture
                .other
                .borrow()
                .iter()
                .all(|intent| !matches!(intent, Intent::Send(_) | Intent::Stop { .. })),
            || "Live control sent a prompt or interrupted the Session".into(),
        )?;
        check(
            self.update(cx, |desktop, _, _| desktop.draft.text() == DRAFT)?,
            || "Live control changed the composer draft".into(),
        )?;
        self.update(cx, |desktop, _, _| desktop.live.mode = Mode::ShowMe)?;
        self.update(cx, |desktop, window, cx| {
            desktop.handle(Action::RunShortcut("live-control"), window, cx)
        })?;
        self.until(cx, "the shortcut opens the sheet", |desktop| {
            desktop.live.open
        })
        .await?;
        check(self.fixture.executed().len() == 6, || {
            "The shortcut requested control before Start".into()
        })?;
        self.click(cx, "live-start")?;
        self.executed(cx, 7).await?;
        check(
            matches!(
                self.fixture.executed()[6],
                Command::Live(crate::interaction::Request::Macos, Mode::ShowMe)
            ),
            || "Start did not request show-me control".into(),
        )
    }
}

pub fn live_journey(output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let appearance = if width < 1200 { "dark" } else { "light" };
    fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let mut state = Scene::AtelierPaletteCalm.state();
    state.chat.requests = Read::Unavailable;
    state.chat.tool_session = Some(crate::session_tools::Session {
        id: SESSION_ID.into(),
        directory: DIRECTORY.into(),
        workspace_id: None,
        parent_id: None,
        btw: false,
        standalone: false,
    });
    let owner = Owner::current(&state).ok_or("missing live owner")?;
    state.interaction = Some(View {
        owner,
        local: true,
        status: Read::Ready(Status::Unavailable),
        revealed: None,
        preview: Read::Unavailable,
        busy: None,
        notice: None,
        live: None,
        report: Some(Report::parse(&serde_json::json!({
            "capabilities": {
                "accessibility": "granted",
                "screenRecording": "granted",
                "helperAttended": "granted",
                "extensionAttended": "unsupported"
            },
            "destinations": {
                "planner": {"kind": "local", "name": "llama-server"},
                "visual": {"kind": "off"}
            },
            "machine": "Synthetic Mac"
        }))),
        pill_action: None,
    });
    let fixture = Rc::new(LiveFixture {
        state: RefCell::new(Arc::new(state)),
        commands: RefCell::default(),
        other: RefCell::default(),
        listens: Default::default(),
        ended: Rc::default(),
        cuts: Rc::default(),
        voice: RefCell::default(),
    });
    let outcome = Rc::new(RefCell::new(Err("Live journey exited early".into())));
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
                    println!("Live control verified with a synthetic runtime and listener at {width}x{height} ({appearance}).");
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
