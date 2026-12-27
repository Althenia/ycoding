use super::*;
use crate::interaction::{Command, Owner, Status, View};
use crate::live_control::{Listening, Report};

const STOP_GRANT: &str = "998fc4b5-ac14-4893-90f7-7a409bf3143d";
const DRAFT: &str = "Keep this draft while live control runs.";

struct LiveFixture {
    state: RefCell<Arc<State>>,
    commands: RefCell<Vec<Command>>,
}

impl LiveFixture {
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
}

impl Application for LiveFixture {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        let Intent::Interaction(owner, command) = intent else {
            return Ok(());
        };
        if Some(owner) != Owner::current(&self.state.borrow()) {
            return Err("Live control command for another Session");
        }
        self.commands.borrow_mut().push(command);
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
        _scope: &crate::voice::Scope,
        _prefs: &crate::voice_audio::Prefs,
    ) -> Result<Box<dyn Listening>, String> {
        Err("Live voice is unused in this fixture".into())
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
        let image = self
            .update(cx, |_, window, _| window.render_to_image())?
            .map_err(|error| error.to_string())?;
        image
            .save(self.output.join(format!("{name}.png")))
            .map_err(|error| error.to_string())?;
        Ok(geometry)
    }

    async fn run(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        let base = self.capture(cx, "01-entry", None)?;
        let shortcuts = probe("composer-meeting").ok_or("No meeting and Live Control menu")?;
        let voice = probe("voice-entry").ok_or("No voice entry")?;
        check(
            (shortcuts[1] - voice[1]).abs() < 0.5 && shortcuts[0] + shortcuts[2] <= voice[0],
            || format!("Live Control menu and Voice overlap or wrap: {voice:?} {shortcuts:?}"),
        )?;
        self.click(cx, "composer-meeting")?;
        self.until(cx, "meeting shortcuts", |desktop| {
            desktop.composer_menu == Some(37)
        })
        .await?;
        self.capture(cx, "01-shortcuts", Some(&base))?;
        check(self.fixture.executed().is_empty(), || {
            "Opening shortcuts requested control".into()
        })?;
        self.click(cx, "live-control-entry")?;
        self.until(cx, "unavailable notice", |desktop| {
            desktop.notice.is_some() && desktop.composer_menu.is_none()
        })
        .await?;
        check(self.fixture.executed().is_empty(), || {
            "Clicking Live control without pill capability requested control".into()
        })?;
        self.capture(cx, "02-unavailable-notice", Some(&base))?;
        self.update(cx, |desktop, window, cx| {
            desktop.handle(Action::RunShortcut("live-control"), window, cx)
        })?;
        self.until(cx, "shortcut notice", |desktop| desktop.notice.is_some())
            .await?;
        check(self.fixture.executed().is_empty(), || {
            "The shortcut requested control without pill capability".into()
        })?;
        check(
            self.update(cx, |desktop, _, _| desktop.draft.text() == DRAFT)?,
            || "Live control changed the composer draft".into(),
        )?;
        self.annotation_lifecycle(cx).await?;
        self.double_escape_stops(cx).await
    }

    async fn annotation_lifecycle(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        use crate::interaction::{Cleanup, Generation, Platform, StopReason};
        use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
        let lost = Generation("f967af83-3317-4534-812c-6ed637c018ed".into());
        let stopped = Generation(STOP_GRANT.into());
        for grant in [&lost, &stopped] {
            let mut active = (*self.fixture.snapshot()).clone();
            let view = active.interaction.as_mut().ok_or("Missing live view")?;
            view.status = Read::Ready(Status::Active {
                platform: Platform::Macos,
                generation: grant.clone(),
                label: "Synthetic canvas".into(),
            });
            *self.fixture.state.borrow_mut() = Arc::new(active);
            self.until(cx, "selected grant", |desktop| {
                desktop.live_view().and_then(View::engaged) == Some(grant)
            })
            .await?;
            self.click(cx, "live-pill-draw")?;
            self.until(cx, "draw mode", |desktop| desktop.live.draw_mode)
                .await?;
            let opener = self
                .update(cx, |_, window, cx| window.focused(cx))?
                .ok_or("The pen has no keyboard focus")?;
            let size = self.update(cx, |_, window, _| window.viewport_size())?;
            let point = |x: f32, y: f32| gpui::point(size.width * x, size.height * y);
            for event in [
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(0.35, 0.47),
                    click_count: 1,
                    ..Default::default()
                }),
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(0.55, 0.55),
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }),
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: point(0.55, 0.55),
                    click_count: 1,
                    ..Default::default()
                }),
            ] {
                draw_scene(self.window.into(), cx)?;
                cx.update_window(self.window.into(), |_, window, cx| {
                    window.dispatch_event(event, cx)
                })
                .map_err(|error| error.to_string())?;
            }
            self.until(cx, "a completed stroke", |desktop| {
                !desktop.live.ink.drawing
                    && matches!(desktop.live.ink.strokes.as_slice(), [stroke] if stroke.len() >= 2)
            })
            .await?;
            if grant == &lost {
                self.click(cx, "live-draw-done")?;
                self.until(cx, "Done", |desktop| !desktop.live.draw_mode)
                    .await?;
                draw_scene(self.window.into(), cx)?;
                check(
                    self.update(cx, |desktop, window, _| {
                        opener.is_focused(window) && desktop.live.ink.strokes.len() == 1
                    })?,
                    || "Done did not restore the pen or preserve its mark".into(),
                )?;
                self.click(cx, "composer-meeting")?;
                self.until(cx, "click-through after Done", |desktop| {
                    desktop.composer_menu == Some(37)
                })
                .await?;
                self.click(cx, "composer-meeting")?;
                self.until(cx, "shortcuts closed", |desktop| {
                    desktop.composer_menu.is_none()
                })
                .await?;
                let mut next = (*self.fixture.snapshot()).clone();
                let view = next.interaction.as_mut().ok_or("Missing live view")?;
                view.status = Read::Ready(Status::Stopped {
                    platform: Platform::Macos,
                    generation: grant.clone(),
                    reason: StopReason::TargetLost,
                    cleanup: Cleanup::Complete,
                });
                *self.fixture.state.borrow_mut() = Arc::new(next);
            } else {
                self.click(cx, "live-pill-stop")?;
            }
            self.until(cx, "annotation retirement", |desktop| {
                !desktop.live.draw_mode
                    && desktop.live.ink.strokes.is_empty()
                    && !desktop.live.ink.drawing
            })
            .await?;
            let expected = if grant == &lost {
                Vec::new()
            } else {
                vec![Command::Stop(grant.clone())]
            };
            check(self.fixture.executed() == expected, || {
                "Target loss or Stop affected the wrong grant".into()
            })?;
            self.in_background(cx, "annotation retirement")?;
        }
        Ok(())
    }

    async fn double_escape_stops(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        use objc2::{
            msg_send,
            runtime::{AnyObject, Bool},
            sel,
        };
        let generation =
            crate::interaction::Generation("cf3aa01e-85ca-42fd-af3a-dd706075cb34".into());
        let mut active = (*self.fixture.snapshot()).clone();
        let view = active.interaction.as_mut().ok_or("Missing live view")?;
        view.status = Read::Ready(Status::Active {
            platform: crate::interaction::Platform::Macos,
            generation: generation.clone(),
            label: "Synthetic window".into(),
        });
        *self.fixture.state.borrow_mut() = Arc::new(active);
        self.until(cx, "active control", |desktop| {
            desktop.live_view().and_then(View::stoppable) == Some(&generation)
        })
        .await?;
        MIRROR_COMPOSER.set(false);
        self.update(cx, |desktop, window, cx| {
            window.focus(&desktop.composer.focus_handle(cx), cx);
        })?;
        self.until(cx, "composer focus", |desktop| {
            desktop.composer.is_native_first_responder()
        })
        .await?;
        for _ in 0..2 {
            let handled: Bool = self.update(cx, |desktop, _, _| {
                let native = desktop.composer.native_window().cast::<AnyObject>();
                unsafe {
                    let editor: *mut AnyObject = msg_send![native, firstResponder];
                    let delegate: *mut AnyObject = msg_send![editor, delegate];
                    msg_send![delegate, textView: editor, doCommandBySelector: sel!(cancelOperation:)]
                }
            })?;
            check(handled.as_bool(), || {
                "The composer did not take Escape".into()
            })?;
        }
        let fixture = self.fixture.clone();
        self.until(cx, "Stop from double Escape", move |_| {
            fixture.executed().len() == 2
        })
        .await?;
        check(
            self.fixture.executed()
                == [
                    Command::Stop(crate::interaction::Generation(STOP_GRANT.into())),
                    Command::Stop(generation),
                ],
            || "Double Escape must send exactly one Stop".into(),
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
            "machine": "Synthetic Mac"
        }))),
        pill_action: None,
        last_engaged: None,
    });
    let fixture = Rc::new(LiveFixture {
        state: RefCell::new(Arc::new(state)),
        commands: RefCell::default(),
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
