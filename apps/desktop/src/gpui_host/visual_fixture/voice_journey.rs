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
    integration_reads: RefCell<Vec<(u64, ui::ModelSource)>>,
    connected_key: std::cell::Cell<bool>,
}

pub(super) fn synthetic_integrations(connected_key: bool) -> Vec<serde_json::Value> {
    let key = |label: &str, active: bool| serde_json::json!({"type":"credential","id":format!("crd_{label}"),"label":label,"active":active,"kind":"key","status":"connected"});
    let mut google = vec![
        key("studio-key", false),
        serde_json::json!({"type":"credential","id":"crd_google_oauth","label":"Workspace sign-in","active":true,"kind":"oauth","status":"connected"}),
    ];
    google.extend(connected_key.then(|| key("new-key", false)));
    vec![
        serde_json::json!({"id":"google","name":"Google","methods":[],"connections":google}),
        serde_json::json!({"id":"openai","name":"OpenAI","methods":[],"connections":[key("team", true)]}),
    ]
}

impl VoiceFixture {
    fn set_revision(&self, next: u64) -> Result<(), String> {
        let mut snapshot = self.state.borrow_mut();
        match &mut Arc::make_mut(&mut snapshot).connection.phase {
            ui::ConnectionPhase::Ready { revision, .. } => {
                *revision = next;
                Ok(())
            }
            _ => Err("Synthetic connection is not ready".into()),
        }
    }

    fn set_integrations(&self, revision: u64, source: ui::ModelSource) {
        let mut snapshot = self.state.borrow_mut();
        Arc::make_mut(&mut snapshot).voice_integrations = Read::Ready(ui::AtRevision {
            revision,
            value: (source, synthetic_integrations(self.connected_key.get())),
        });
    }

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
            Intent::LoadVoiceIntegrations(source) => {
                let revision = self
                    .state
                    .borrow()
                    .connection
                    .revision()
                    .ok_or("Synthetic connection is not ready")?;
                self.integration_reads
                    .borrow_mut()
                    .push((revision, source.clone()));
                self.set_integrations(revision, source.clone());
            }
            Intent::LoadMeetingCapabilities(_) => {
                let mut snapshot = self.state.borrow_mut();
                let revision = snapshot
                    .connection
                    .revision()
                    .ok_or("Synthetic connection is not ready")?;
                let state = Arc::make_mut(&mut snapshot);
                state.meeting.capabilities_revision = Some(revision);
                state.meeting.capabilities = Some(crate::meeting::Capabilities {
                    enabled: true,
                    configured: true,
                    providers: vec!["openai".into(), "google".into()],
                    default_provider: Some("google".into()),
                    default_voice: Some("Kore".into()),
                    voice_enabled: Some(true),
                    voice_configured: Some(true),
                    voice_provider: Some("google".into()),
                    voice_profile: Some("studio-key".into()),
                    ..Default::default()
                });
            }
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
        selection: &crate::voice::Selection,
    ) -> Result<Box<dyn Conversation>, String> {
        if Scope::current(&self.state.borrow()).as_ref() != Some(scope) {
            return Err("Start was not scoped to the selected synthetic Session".into());
        }
        let label = match selection.provider {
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
        let expected = match name {
            "10-lab-preview-playing" => Some("Samantha · Direct"),
            "10a-lab-other-preview" => Some("Daniel · Direct"),
            "10b-lab-switched-preview" => Some("Samantha · Direct"),
            "11-lab-persona" => Some("Samantha · Coach"),
            "12-lab-sounds" => Some("Felt · Listen"),
            _ => None,
        };
        if let Some(expected) = expected
            && self.update(cx, |_, window, _| window.viewport_size().width >= px(900.))?
        {
            let actual = geometry
                .keys()
                .filter_map(|key| key.strip_prefix("voice-lab-now="))
                .collect::<Vec<_>>();
            let title @ [x, y, w, h] =
                probe("voice-lab-now").ok_or("Missing voice preview heading")?;
            let [left, top, width, height] =
                probe("voice-lab-preview").ok_or("Missing voice preview card")?;
            let [stop, _, _, _] = probe("voice-lab-play").ok_or("Missing Stop preview")?;
            let [_, bars, _, _] = probe("voice-lab-bars").ok_or("Missing voice waveform")?;
            let (scale, needed) = self.update(cx, |_, window, _| {
                let mut run = window.text_style().to_run(expected.len());
                run.font = crate::fonts::sans_font(gpui::FontWeight::SEMIBOLD.0, false);
                let line = window
                    .text_system()
                    .shape_line(expected.into(), px(18.), &[run], None);
                (window.scale_factor(), f32::from(line.width))
            })?;
            check(
                actual == [expected]
                    && geometry.get(&format!("voice-lab-now={expected}")) == Some(&title),
                || {
                    format!(
                        "{name}: expected preview heading ‘{expected}’, got {actual:?} at {title:?}"
                    )
                },
            )?;
            check(
                Self::lab_shows("voice-lab-now")?
                    && x >= left
                    && y >= top
                    && x + w <= (left + width).min(stop)
                    && y + h <= (top + height).min(bars)
                    && w + 1. >= needed
                    && h >= 18.,
                || {
                    format!(
                        "{name}: ‘{expected}’ needs {needed}pt; heading {title:?} clipped or overlaps Stop or waveform"
                    )
                },
            )?;
            let ink = gpui_view::frame_palette().ink;
            let edge = |v: f32| (v * scale).round() as u32;
            let mut painted = (u32::MAX, 0);
            for col in edge(x)..edge(x + w) {
                if (edge(y)..edge(y + h)).any(|row| {
                    image.get_pixel_checked(col, row).is_some_and(|p| {
                        [16, 8, 0]
                            .into_iter()
                            .enumerate()
                            .all(|(i, shift)| p.0[i].abs_diff((ink >> shift) as u8) <= 24)
                    })
                }) {
                    painted.0 = painted.0.min(col);
                    painted.1 = col;
                }
            }
            let span = painted.1.saturating_sub(painted.0) as f32 / scale;
            check((needed - span).abs() <= 5., || {
                format!("{name}: ‘{expected}’ spans {span}pt of {needed}pt in the rendered heading")
            })?;
        }
        Ok(geometry)
    }

    async fn confirm_gate(&self, cx: &mut gpui::AsyncApp, calls: usize) -> Result<(), String> {
        let before = self.fixture.calls.borrow().len();
        self.until(cx, "voice cloud disclosure", |_, _| {
            probe("voice-gate-confirm").is_some()
        })
        .await
        .or_else(|_| {
            draw_scene(self.window.into(), cx)?;
            check(probe("voice-gate-confirm").is_some(), || {
                "Voice chat opened microphone without explicit cloud disclosure".into()
            })
        })?;
        check(self.fixture.calls.borrow().len() == before, || {
            "Voice chat opened audio before cloud confirmation".into()
        })?;
        self.click(cx, "voice-gate-confirm")?;
        self.until(cx, "confirmed microphone start", |_, _| {
            self.fixture.calls.borrow().len() == calls
        })
        .await
    }

    async fn toggle(&self, cx: &mut gpui::AsyncApp, calls: usize) -> Result<(), String> {
        self.click(cx, "voice-entry")?;
        self.until(cx, "microphone toggle", |_, _| {
            self.fixture.calls.borrow().len() == calls
        })
        .await
    }

    fn choose(&self, cx: &mut gpui::AsyncApp, choice: Provider) -> Result<(), String> {
        let (source, cloud) = match choice {
            Provider::GeminiLive => (
                crate::voice_audio::Source::GeminiLive,
                crate::voice_audio::Cloud::GeminiLive,
            ),
            Provider::OpenAIRealtime => (
                crate::voice_audio::Source::OpenaiRealtime,
                crate::voice_audio::Cloud::OpenaiRealtime,
            ),
        };
        for action in [
            super::voice_lab::Action::Open,
            super::voice_lab::Action::Source(source),
            super::voice_lab::Action::Save,
        ] {
            self.update(cx, |desktop, window, cx| {
                desktop.handle(Action::Voice(voice::Action::Lab(action)), window, cx)
            })?;
        }
        let reloaded = crate::voice_audio::Prefs::load(&self.output.join("voice.json"))
            .map_err(|error| error.to_string())?;
        check(
            self.update(cx, |desktop, _, _| {
                desktop.voice.prefs.selection().provider == choice && !desktop.lab_open()
            })? && reloaded.source == source
                && reloaded.chat == cloud
                && reloaded.selection().provider == choice,
            || format!("Voice provider was not persisted as {choice:?}: {reloaded:?}"),
        )
    }

    fn lab<T>(
        &self,
        cx: &mut gpui::AsyncApp,
        read: impl FnOnce(&crate::voice_audio::Lab) -> T,
    ) -> Result<T, String> {
        self.update(cx, |desktop, _, _| {
            desktop.voice.lab.as_ref().map(|host| read(&host.lab))
        })?
        .ok_or_else(|| "Voice & audio is not open".into())
    }

    async fn lab_until(
        &self,
        cx: &mut gpui::AsyncApp,
        label: &str,
        condition: impl Fn(&crate::voice_audio::Lab) -> bool,
    ) -> Result<(), String> {
        self.until(cx, label, |desktop, _| {
            desktop
                .voice
                .lab
                .as_ref()
                .is_some_and(|host| condition(&host.lab))
        })
        .await
    }

    fn lab_viewport() -> Result<(f32, f32, [f32; 4]), String> {
        let header = probe("voice-lab-header").ok_or("Voice & audio header missing")?;
        let sheet = probe("voice-lab").ok_or("Voice & audio sheet missing")?;
        let bottom = probe("voice-lab-footer").map_or(sheet[1] + sheet[3], |footer| footer[1]);
        Ok((header[1] + header[3], bottom, sheet))
    }

    fn lab_shows(id: &str) -> Result<bool, String> {
        let (top, bottom, sheet) = Self::lab_viewport()?;
        Ok(probe(id).is_some_and(|[x, y, width, height]| {
            y >= top - 0.5
                && y + height <= bottom + 0.5
                && x >= sheet[0] - 0.5
                && x + width <= sheet[0] + sheet[2] + 0.5
        }))
    }

    fn scroll_lab(&self, cx: &mut gpui::AsyncApp, delta: f32) -> Result<(), String> {
        draw_scene(self.window.into(), cx)?;
        let (top, bottom, sheet) = Self::lab_viewport()?;
        let position = gpui::point(px(sheet[0] + 8.), px((top + bottom) / 2.));
        cx.update_window(self.window.into(), |_, window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position,
                    delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(delta))),
                    ..Default::default()
                }),
                cx,
            );
        })
        .map_err(|error| error.to_string())?;
        draw_scene(self.window.into(), cx)
    }

    async fn toggle_options(&self, cx: &mut gpui::AsyncApp, open: bool) -> Result<(), String> {
        self.click(cx, "voice-lab-more")?;
        self.until(cx, "More voice options", move |_, _| {
            probe("voice-lab-more-menu").is_some() == open
        })
        .await
        .or_else(|_| {
            draw_scene(self.window.into(), cx)?;
            check(probe("voice-lab-more-menu").is_some() == open, || {
                format!("More voice options did not reach open={open}")
            })
        })?;
        draw_scene(self.window.into(), cx)
    }

    async fn click_option(&self, cx: &mut gpui::AsyncApp, id: &str) -> Result<(), String> {
        draw_scene(self.window.into(), cx)?;
        if probe(id).is_none() && probe("voice-lab-more").is_some() {
            self.toggle_options(cx, true).await?;
        }
        self.click(cx, id)
    }

    async fn close_options(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        draw_scene(self.window.into(), cx)?;
        if probe("voice-lab-more-menu").is_some() {
            self.toggle_options(cx, false).await?;
        }
        Ok(())
    }

    fn reveal_source_note(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        if probe("voice-lab-source-note").is_none() {
            expand_more(
                self.window,
                cx,
                "voice-lab-body",
                "voice-lab-source-more",
                "voice-lab-source-note",
            )?;
        }
        Ok(())
    }

    async fn offers(&self, cx: &mut gpui::AsyncApp, id: &str) -> Result<bool, String> {
        draw_scene(self.window.into(), cx)?;
        if probe("voice-lab-more").is_none() {
            return Ok(probe(id).is_some());
        }
        if id == "voice-lab-key" {
            self.reveal_source_note(cx)?;
            let offered = probe(id).is_some();
            self.scroll_lab(cx, 4000.)?;
            return Ok(offered);
        }
        self.toggle_options(cx, true).await?;
        check(probe("voice-lab-more-menu").is_some(), || {
            "More voice options did not open".into()
        })?;
        let offered = probe(id).is_some();
        self.close_options(cx).await?;
        Ok(offered)
    }

    fn reveal_key_controls(&self, cx: &mut gpui::AsyncApp, name: &str) -> Result<(), String> {
        draw_scene(self.window.into(), cx)?;
        if probe("voice-lab-more").is_some() {
            self.scroll_lab(cx, 4000.)?;
            for _ in 0..16 {
                if Self::lab_shows("voice-lab-profile")? {
                    break;
                }
                self.scroll_lab(cx, -60.)?;
            }
            check(Self::lab_shows("voice-lab-profile")?, || {
                format!(
                    "{name}: the API key profile {:?} is not in view {:?}",
                    probe("voice-lab-profile"),
                    Self::lab_viewport()
                )
            })?;
            self.reveal_source_note(cx)?;
            for _ in 0..16 {
                if Self::lab_shows("voice-lab-key")? {
                    return Ok(());
                }
                self.scroll_lab(cx, -60.)?;
            }
            return Err(format!(
                "{name}: scrolling did not bring the API key note fully into view"
            ));
        }
        for _ in 0..16 {
            if Self::lab_shows("voice-lab-profile")? && Self::lab_shows("voice-lab-live-cloud")? {
                return Ok(());
            }
            self.scroll_lab(cx, -60.)?;
        }
        Err(format!(
            "{name}: scrolling the Voice & audio body did not bring the API key menu and the Live control switch fully into view"
        ))
    }

    async fn open_key_menu(&self, cx: &mut gpui::AsyncApp, name: &str) -> Result<(), String> {
        self.close_options(cx).await?;
        self.reveal_key_controls(cx, name)?;
        check(
            probe("voice-lab-profile").is_some() && probe("voice-lab-profile-menu").is_none(),
            || format!("{name}: the API key profile must be read-only with no dropdown menu"),
        )?;
        self.capture(cx, name, None).map(|_| ())
    }

    fn scroll_lab_to_rest(&self, cx: &mut gpui::AsyncApp, rest: [f32; 4]) -> Result<(), String> {
        self.scroll_lab(cx, 4000.)?;
        check(probe("voice-lab-preview") == Some(rest), || {
            format!(
                "Scrolling back did not restore the preview card {rest:?}: {:?}",
                probe("voice-lab-preview")
            )
        })
    }

    fn lab_frame(&self, cx: &mut gpui::AsyncApp, name: &str) -> Result<(), String> {
        let geometry = self.capture(cx, name, None)?;
        let sheet = geometry
            .get("voice-lab")
            .ok_or("Voice & audio sheet missing")?;
        let hero = geometry
            .get("voice-lab-preview")
            .ok_or("Voice preview card missing")?;
        let (width, height) = self.update(cx, |_, window, _| {
            let size = window.viewport_size();
            (f32::from(size.width), f32::from(size.height))
        })?;
        check(*sheet == [0., 0., width, height], || {
            format!("{name}: {sheet:?} is not a full page over the {width}x{height} window")
        })?;
        check(hero[3] >= 104. && hero[2] <= sheet[2] - 2. * 13., || {
            format!("{name}: preview card {hero:?}")
        })?;
        if let Some(list) = geometry.get("voice-lab-voices") {
            let body = geometry
                .get("voice-lab-body")
                .ok_or("Voice & audio body missing")?;
            let selected = self.update(cx, |desktop, _, _| {
                desktop
                    .voice
                    .lab
                    .as_ref()
                    .and_then(|host| host.selected_row())
            })?;
            if let Some(index) = selected {
                let row = geometry
                    .get(&format!("voice-lab-voice-{index}"))
                    .ok_or_else(|| format!("{name}: selected voice row {index} was not drawn"))?;
                let top = list[1].max(body[1]);
                let bottom = (list[1] + list[3]).min(body[1] + body[3]);
                check(
                    row[1] >= top - 0.5 && row[1] + row[3] <= bottom + 0.5,
                    || {
                        format!(
                            "{name}: selected voice row {index} {row:?} is outside the visible list {list:?} in body {body:?}"
                        )
                    },
                )?;
            }
        }
        use crate::voice_audio::Tab;
        let tab = self.lab(cx, |lab| lab.tab)?;
        let outer = |id: String| {
            geometry
                .get(&id)
                .map(|[x, y, w, h]| [x - 1., y - 1., w + 2., h + 2.])
        };
        let rows: Vec<[f32; 4]> = match tab {
            Tab::Voice => (0..3)
                .filter_map(|index| outer(format!("voice-lab-voice-{index}")))
                .collect(),
            Tab::Persona => ["direct", "guide", "coach"]
                .into_iter()
                .filter_map(|id| outer(format!("voice-lab-persona-{id}")))
                .collect(),
            Tab::Sounds => ["glass", "felt", "off"]
                .into_iter()
                .filter_map(|id| outer(format!("voice-lab-cue-{id}")))
                .collect(),
        };
        if width >= 900. {
            let page: Vec<[f32; 4]> = (0..5)
                .filter_map(|index| geometry.get(&format!("voice-lab-voice-{index}")).copied())
                .collect();
            check(
                !page.is_empty()
                    && page.iter().all(|row| {
                        (row[3] - 72.).abs() <= 1.
                            && row[0] + row[2] <= hero[0]
                            && hero[0] + hero[2] - row[0] <= 1044.
                    })
                    && page
                        .windows(2)
                        .all(|pair| (pair[1][1] - pair[0][1] - 73.).abs() <= 1.),
                || {
                    format!(
                        "{name}: page rows {page:?} and preview card {hero:?} differ from the two-column page"
                    )
                },
            )?;
        } else if width >= 610. {
            let (top, card) = (sheet[1] - 1., hero[1] - 1.);
            let (reference, row_height, first_row, last_row) = match tab {
                Tab::Voice => (624., 57., None, None),
                Tab::Persona => (655., 71., Some(284.), Some(509.)),
                Tab::Sounds => (627., 58., Some(284.), Some(469.)),
            };
            let tall = (height - 38.).min(reference);
            let near = |actual: f32, expected: f32| (actual - expected).abs() <= 1.;
            check(
                (if tab == Tab::Voice {
                    !rows.is_empty()
                } else {
                    rows.len() == 3
                }) && rows.iter().all(|row| near(row[3], row_height))
                    && first_row.is_none_or(|offset| near(rows[0][1] - top, offset))
                    && last_row.is_none_or(|offset| near(rows[2][1] + rows[2][3] - top, offset))
                    && (tab != Tab::Voice
                        || rows
                            .windows(2)
                            .all(|pair| near(pair[1][1] - pair[0][1], 64.))),
                || {
                    format!(
                        "{name}: {tab:?} rows {rows:?} differ from the reference ({row_height}pt rows, first {first_row:?} and last bottom {last_row:?} below the sheet top {top})"
                    )
                },
            )?;
            let list = geometry
                .get("voice-lab-voices")
                .filter(|_| {
                    !geometry.contains_key("voice-lab-disclosure")
                        && !geometry.contains_key("voice-lab-error")
                })
                .map(|list| list[1] - card);
            check(
                (sheet[3] + 2. - tall).abs() <= 1.
                    && (card - top - 64.).abs() <= 1.
                    && list.is_none_or(|offset| (offset - 229.).abs() <= 1.),
                || {
                    format!(
                        "{name}: sheet {sheet:?}, card {hero:?}, list offset {list:?} differ from the {tall}pt reference"
                    )
                },
            )?;
        }
        fs::write(
            self.output.join(format!("{name}.json")),
            serde_json::json!({
                "tab": format!("{tab:?}"),
                "sheet": sheet,
                "preview": hero,
                "now": geometry.keys().find_map(|key| key.strip_prefix("voice-lab-now=")),
                "nowBounds": geometry.get("voice-lab-now"),
                "bars": geometry.get("voice-lab-bars"),
                "speed": geometry.get("voice-lab-speed"),
                "rows": rows,
            })
            .to_string(),
        )
        .map_err(|error| error.to_string())
    }

    async fn voice_lab(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        use super::voice_lab::Action as Lab;
        use crate::voice_audio::{Cue, Persona, Playback, Source, Tab};
        let calls = self.fixture.calls.borrow().len();
        let send = |action: Lab, cx: &mut gpui::AsyncApp| {
            self.update(cx, |desktop, window, cx| {
                desktop.handle(Action::Voice(voice::Action::Lab(action)), window, cx)
            })
        };
        {
            let mut snapshot = self.fixture.state.borrow_mut();
            Arc::make_mut(&mut snapshot).models = Read::Unavailable;
        }
        let reads = self.fixture.integration_reads.borrow().len();
        send(Lab::Open, cx)?;
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        check(
            self.lab(cx, |lab| lab.draft == lab.saved && lab.tab == Tab::Voice)?,
            || "Voice & audio did not open on the saved choice".into(),
        )?;
        self.lab_frame(cx, "08-lab-voice")?;
        self.click(cx, "voice-lab-voice-1")?;
        self.lab_until(cx, "voice selection without auto-play", |lab| {
            lab.draft.voice() == Some("Puck") && lab.playing().is_none()
        })
        .await?;
        self.click(cx, "voice-lab-voice-1-preview")?;
        self.until(cx, "cloud disclosure", |_, _| {
            probe("voice-lab-disclosure").is_some()
        })
        .await
        .or_else(|_| {
            draw_scene(self.window.into(), cx)?;
            check(probe("voice-lab-disclosure").is_some(), || {
                "Cloud preview played without disclosure".into()
            })
        })?;
        check(
            self.lab(cx, |lab| {
                lab.draft.voice() == Some("Puck") && lab.playing().is_none()
            })?,
            || "Choosing a cloud voice started audio before consent".into(),
        )?;
        self.lab_frame(cx, "09-lab-cloud-disclosure")?;
        self.busy_sample(cx).await?;
        let live_offered = self.offers(cx, "voice-lab-live-cloud").await?;
        let key_offered = self.offers(cx, "voice-lab-key").await?;
        check(
            key_offered
                && live_offered
                && self.lab(cx, |lab| {
                    !lab.draft.live_cloud && lab.draft.profile() == Some("studio-key")
                })?,
            || {
                "Cloud source did not show the configured key profile and an off Live control opt-in".into()
            },
        )?;
        let owner = ui::ModelSource::Session(OTHER.into());
        let read_count = || self.fixture.integration_reads.borrow().len();
        let last_read = || self.fixture.integration_reads.borrow().last().cloned();
        check(
            read_count() == reads + 1
                && last_read() == Some((1, owner.clone()))
                && self.update(cx, |desktop, _, _| {
                    matches!(desktop.state.models, Read::Unavailable)
                        && desktop.voice_integrations().is_some()
                })?,
            || {
                format!(
                    "Opening Voice & audio did not read Integrations once for the selected Session without coding models: {:?}",
                    self.fixture.integration_reads.borrow()
                )
            },
        )?;
        draw_scene(self.window.into(), cx)?;
        draw_scene(self.window.into(), cx)?;
        check(read_count() == reads + 1, || {
            "Integrations were read again without an open, connection or owner change".into()
        })?;
        draw_scene(self.window.into(), cx)?;
        let rest = probe("voice-lab-preview").ok_or("Voice preview card missing")?;
        self.reveal_key_controls(cx, "09a-lab-key-profile")?;
        self.click_option(cx, "voice-lab-live-cloud").await?;
        self.lab_until(cx, "Live control opt-in", |lab| lab.draft.live_cloud)
            .await?;
        self.open_key_menu(cx, "09a-lab-key-profile").await?;
        check(
            self.lab(cx, |lab| {
                lab.draft.live_cloud
                    && !lab.saved.live_cloud
                    && lab.draft.profile() == Some("studio-key")
            })?,
            || "Voice Lab did not keep the configured studio-key profile read-only".into(),
        )?;
        self.scroll_lab_to_rest(cx, rest)?;
        {
            let mut snapshot = self.fixture.state.borrow_mut();
            Arc::make_mut(&mut snapshot).voice_integrations = Read::Loading;
        }
        self.fixture.set_revision(2)?;
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        draw_scene(self.window.into(), cx)?;
        self.until(cx, "Integrations reread after reconnect", |_, _| {
            last_read() == Some((2, owner.clone()))
        })
        .await?;
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        draw_scene(self.window.into(), cx)?;
        check(
            read_count() == reads + 2
                && self.update(cx, |desktop, _, _| desktop.voice_integrations().is_some())?
                && self.lab(cx, |lab| lab.draft.profile() == Some("studio-key"))?,
            || {
                format!(
                    "A stale Loading read was not replaced once after the reconnect: {:?}",
                    self.fixture.integration_reads.borrow()
                )
            },
        )?;
        self.fixture
            .set_integrations(2, ui::ModelSource::Session("ses_previous_owner".into()));
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        draw_scene(self.window.into(), cx)?;
        draw_scene(self.window.into(), cx)?;
        check(
            self.update(cx, |desktop, _, _| desktop.voice_integrations().is_none())?
                && read_count() == reads + 2
                && self.lab(cx, |lab| lab.draft.profile() == Some("studio-key"))?,
            || {
                "Another owner's directory was shown, retried every frame, or replaced the chosen key".into()
            },
        )?;
        self.fixture.set_revision(1)?;
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        draw_scene(self.window.into(), cx)?;
        self.until(
            cx,
            "Integrations reread for the restored connection",
            |_, _| last_read() == Some((1, owner.clone())),
        )
        .await?;
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        if probe("voice-lab-more").is_some() {
            self.click(cx, "voice-lab-more")?;
        } else {
            self.click(cx, "voice-lab-source")?;
        }
        self.until(cx, "source menu", |_, _| {
            probe("voice-lab-source-menu").is_some() || probe("voice-lab-more-menu").is_some()
        })
        .await
        .or_else(|_| {
            draw_scene(self.window.into(), cx)?;
            check(
                probe("voice-lab-source-menu").is_some() || probe("voice-lab-more-menu").is_some(),
                || "Voice source menu did not open".into(),
            )
        })?;
        self.lab_frame(cx, "09b-lab-source-menu")?;
        self.click(cx, "voice-lab-source-device")?;
        self.until(cx, "device source", |desktop, _| {
            desktop.voice.lab.as_ref().is_some_and(|host| {
                let lab = &host.lab;
                lab.draft.source == Source::Device
            })
        })
        .await?;
        draw_scene(self.window.into(), cx)?;
        let live_offered = self.offers(cx, "voice-lab-live-cloud").await?;
        let key_offered = self.offers(cx, "voice-lab-key").await?;
        check(
            self.lab(cx, |lab| !lab.draft.live_cloud)? && !live_offered && !key_offered,
            || "Switching source kept the cloud Live control opt-in".into(),
        )?;
        let (saved, draft) = self.lab(cx, |lab| (lab.saved.clone(), lab.draft.clone()))?;
        check(
            saved.source == Source::GeminiLive
                && saved.voice() == Some("Kore")
                && draft.source == Source::Device
                && draft.voice().is_none()
                && draft.persona == Persona::Direct,
            || "Expected saved Kore, Direct and no selected Mac voice before preview".into(),
        )?;
        let voice_file = self.output.join("voice.json");
        let stored = fs::read(&voice_file).map_err(|e| e.to_string())?;
        let unchanged = |cx: &mut gpui::AsyncApp| -> Result<(), String> {
            check(
                self.lab(cx, |lab| lab.saved == saved)?
                    && self.update(cx, |d, _, _| d.voice.prefs == saved)?
                    && fs::read(&voice_file).map_err(|e| e.to_string())? == stored,
                || "Preview changed the saved voice settings".into(),
            )
        };
        self.click(cx, "voice-lab-voice-0-preview")?;
        self.until(cx, "device preview", |desktop, _| {
            desktop
                .voice
                .lab
                .as_ref()
                .is_some_and(|host| matches!(host.lab.playback, Playback::Playing { .. }))
        })
        .await?;
        self.update(cx, |desktop, _, _| {
            if let Some(host) = desktop.voice.lab.as_mut()
                && let Playback::Playing {
                    generation,
                    duration,
                    ..
                } = host.lab.playback
            {
                host.lab.advanced(generation, duration * 0.4);
            }
        })?;
        check(self.lab(cx, |lab| lab.played_bars() == 38)?, || {
            "Playhead did not follow playback position".into()
        })?;
        check(
            self.lab(cx, |lab| {
                lab.draft == draft
                    && lab.is_playing_voice("fixture.voice.en.samantha")
                    && lab.is_playing_persona(Persona::Direct)
            })?,
            || "Row 0 must preview Samantha · Direct without selecting a voice".into(),
        )?;
        unchanged(cx)?;
        self.lab_frame(cx, "10-lab-preview-playing")?;
        self.click(cx, "voice-lab-voice-0-preview")?;
        self.lab_until(cx, "the playing voice stops when chosen again", |lab| {
            lab.playing().is_none()
        })
        .await?;
        draw_scene(self.window.into(), cx)?;
        check(
            self.lab(cx, |lab| lab.draft == draft)?
                && probe("voice-lab-now=Samantha · Direct").is_none(),
            || "Stop left the preview selected or still shown as playing".into(),
        )?;
        unchanged(cx)?;
        self.click(cx, "voice-lab-voice-0")?;
        self.lab_until(cx, "device selected without playing", |lab| {
            lab.draft.voice().is_some() && lab.playing().is_none()
        })
        .await?;
        let selected = self.lab(cx, |lab| lab.draft.clone())?;
        check(
            selected.voice() == Some("fixture.voice.en.samantha"),
            || "Row 0 did not select Samantha".into(),
        )?;
        if self.update(cx, |_, window, _| window.viewport_size().width >= px(900.))? {
            draw_scene(self.window.into(), cx)?;
            let wave =
                probe("voice-lab-bars").ok_or("Missing waveform before switching previews")?;
            for (index, id, scene) in [
                (1, "fixture.voice.en.daniel", "10a-lab-other-preview"),
                (0, "fixture.voice.en.samantha", "10b-lab-switched-preview"),
            ] {
                self.click(cx, &format!("voice-lab-voice-{index}-preview"))?;
                self.lab_until(cx, scene, |lab| {
                    matches!(lab.playback, Playback::Playing { .. })
                        && lab.is_playing_voice(id)
                        && lab.is_playing_persona(Persona::Direct)
                })
                .await?;
                self.lab_frame(cx, scene)?;
                check(
                    self.lab(cx, |lab| lab.draft == selected)?
                        && probe("voice-lab-bars") == Some(wave),
                    || {
                        format!(
                            "{scene}: switching preview changed the selected voice or moved the waveform"
                        )
                    },
                )?;
                unchanged(cx)?;
            }
            self.click(cx, "voice-lab-play")?;
            self.lab_until(cx, "Stop switched preview", |lab| lab.playing().is_none())
                .await?;
            check(self.lab(cx, |lab| lab.draft == selected)?, || {
                "Stopping switched preview changed the selected voice".into()
            })?;
            unchanged(cx)?;
        }
        self.click_option(cx, "voice-lab-faster").await?;
        self.lab_until(cx, "speed 1.05×", |lab| lab.draft.speed.label() == "1.05×")
            .await?;
        self.click_option(cx, "voice-lab-faster").await?;
        self.lab_until(cx, "speed 1.10×", |lab| lab.draft.speed.label() == "1.10×")
            .await?;
        self.close_options(cx).await?;
        if probe("voice-lab-tab-persona").is_some() {
            self.click(cx, "voice-lab-tab-persona")?;
            self.lab_until(cx, "persona tab", |lab| lab.tab == Tab::Persona)
                .await?;
        }
        self.click(cx, "voice-lab-persona-coach")?;
        self.lab_until(cx, "persona audition", |lab| {
            lab.draft.persona == Persona::Coach && lab.playing().is_some()
        })
        .await?;
        self.lab_frame(cx, "11-lab-persona")?;
        check(
            self.lab(cx, |lab| {
                lab.is_playing_voice("fixture.voice.en.samantha")
                    && lab.is_playing_persona(Persona::Coach)
            })?,
            || "The Coach preview did not play on Samantha".into(),
        )?;
        unchanged(cx)?;
        if probe("voice-lab-tab-sounds").is_some() {
            self.click(cx, "voice-lab-tab-sounds")?;
            self.until(cx, "sounds tab", |desktop, _| {
                desktop.voice.lab.as_ref().is_some_and(|host| {
                    let lab = &host.lab;
                    lab.tab == Tab::Sounds
                })
            })
            .await?;
        }
        for _ in 0..16 {
            if Self::lab_shows("voice-lab-cue-felt")? {
                break;
            }
            self.scroll_lab(cx, -60.)?;
        }
        self.click(cx, "voice-lab-cue-felt")?;
        self.until(cx, "felt cue audition", |desktop, _| {
            desktop.voice.lab.as_ref().is_some_and(|host| {
                let lab = &host.lab;
                lab.draft.cue == Cue::Felt && lab.playing().is_some()
            })
        })
        .await?;
        self.lab_frame(cx, "12-lab-sounds")?;
        check(
            self.lab(cx, |lab| {
                matches!(
                    lab.playing(),
                    Some(crate::voice_audio::Audition::Cue(
                        Cue::Felt,
                        crate::voice_audio::CueKind::Listen
                    ))
                )
            })?,
            || "Felt did not replace the voice preview with its Listen cue".into(),
        )?;
        unchanged(cx)?;
        self.press(cx, "escape")?;
        self.until(cx, "cancel discards the draft", |desktop, window| {
            desktop.voice.lab.is_none()
                && desktop.voice.prefs.source == Source::GeminiLive
                && desktop.voice.prefs.cue == Cue::Glass
                && desktop.voice.entry_focus.is_focused(window)
        })
        .await?;
        send(Lab::Open, cx)?;
        send(Lab::Source(Source::Device), cx)?;
        send(Lab::Voice("fixture.voice.en.daniel".into()), cx)?;
        send(Lab::Persona(Persona::Guide), cx)?;
        send(Lab::Save, cx)?;
        let file = fs::read_to_string(self.output.join("voice.json"))
            .map_err(|error| error.to_string())?;
        check(
            file.contains("\"source\":\"device\"")
                && file.contains("fixture.voice.en.daniel")
                && file.contains("\"persona\":\"guide\""),
            || format!("Saved voice settings were not persisted: {file}"),
        )?;
        self.capture(cx, "13-lab-saved", None)?;
        send(Lab::Open, cx)?;
        check(
            self.lab(cx, |lab| {
                lab.draft.speech_voice() == Some("fixture.voice.en.daniel")
                    && lab.draft.persona == Persona::Guide
                    && !lab.dirty()
            })?,
            || "Reopened Voice & audio lost the saved selection".into(),
        )?;
        self.lab_frame(cx, "14-lab-reopened")?;
        check(
            read_count() == reads + 5 && last_read() == Some((1, owner.clone())),
            || "Reopening Voice & audio did not read Integrations again".into(),
        )?;
        send(Lab::Cancel, cx)?;
        self.fixture.connected_key.set(true);
        send(Lab::Open, cx)?;
        send(Lab::Source(Source::GeminiLive), cx)?;
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        self.lab_frame(cx, "14b-lab-new-key")?;
        self.open_key_menu(cx, "14c-lab-new-key-menu").await?;
        check(
            read_count() == reads + 6
                && probe("voice-lab-profile-1").is_none()
                && self.lab(cx, |lab| lab.draft.profile() == Some("studio-key"))?,
            || {
                "A key connected in Integrations changed the configured read-only voice profile"
                    .into()
            },
        )?;
        send(Lab::Cancel, cx)?;
        send(Lab::Cancel, cx)?;
        check(self.fixture.calls.borrow().len() == calls, || {
            "Voice & audio started a voice conversation".into()
        })?;
        check(self.fixture.session_actions.borrow().is_empty(), || {
            "Voice & audio sent Session input".into()
        })
    }

    async fn busy_sample(&self, cx: &mut gpui::AsyncApp) -> Result<(), String> {
        use crate::interaction::{Generation, Owner, Platform, Status, View};
        const NOTICE: &str = "End voice chat or Live control before playing a sample. Changes apply on the next connection.";
        let calls = self.fixture.calls.borrow().len();
        let reads = self.fixture.integration_reads.borrow().len();
        let (previous_tool_session, previous_interaction) = {
            let mut snapshot = self.fixture.state.borrow_mut();
            let state = Arc::make_mut(&mut snapshot);
            let previous_tool_session = state.chat.tool_session.clone();
            let previous_interaction = state.interaction.clone();
            let session_id = state
                .chat
                .session
                .as_ref()
                .ok_or("Missing synthetic Session for busy sample")?
                .id
                .clone();
            state.chat.tool_session = Some(crate::session_tools::Session {
                id: session_id,
                directory: DIRECTORY.into(),
                workspace_id: None,
                parent_id: None,
                btw: false,
                standalone: false,
            });
            let owner =
                Owner::current(state).ok_or("Missing synthetic live owner for busy sample")?;
            state.interaction = Some(View {
                owner,
                local: true,
                status: Read::Ready(Status::Active {
                    platform: Platform::Macos,
                    generation: Generation("voice-busy-fixture".into()),
                    label: "Selected macOS window".into(),
                }),
                revealed: None,
                preview: Read::Unavailable,
                busy: None,
                notice: None,
                live: None,
                report: None,
                pill_action: None,
                last_engaged: None,
            });
            (previous_tool_session, previous_interaction)
        };
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        draw_scene(self.window.into(), cx)?;
        check(
            self.update(cx, |desktop, _, _| desktop.live_holds_voice())?,
            || "Live control did not hold the voice before the busy sample".into(),
        )?;
        for press in 1..=2 {
            self.click(cx, "voice-lab-voice-2-preview")?;
            self.lab_until(cx, "the busy sample notice", |lab| {
                lab.error.as_deref() == Some(NOTICE)
            })
            .await?;
            draw_scene(self.window.into(), cx)?;
            check(
                probe("voice-lab-disclosure").is_none() && probe("voice-lab-error").is_some(),
                || {
                    format!(
                        "Busy sample press {press} did not replace the disclosure with one notice"
                    )
                },
            )?;
            check(
                self.lab(cx, |lab| {
                    lab.playing().is_none() && lab.draft.voice().is_some()
                })? && self.update(cx, |desktop, _, _| desktop.voice.tryout.is_none())?,
                || format!("Busy sample press {press} started playback"),
            )?;
        }
        self.capture(cx, "09c-lab-voice-busy", None)?;
        check(
            self.fixture.calls.borrow().len() == calls
                && self.fixture.session_actions.borrow().is_empty()
                && self.fixture.integration_reads.borrow().len() == reads,
            || "A busy sample reached the microphone, a Session or an account".into(),
        )?;
        {
            let mut snapshot = self.fixture.state.borrow_mut();
            let state = Arc::make_mut(&mut snapshot);
            state.chat.tool_session = previous_tool_session;
            state.interaction = previous_interaction;
        }
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        self.click(cx, "voice-lab-voice-1-preview")?;
        self.until(cx, "the cloud disclosure after the busy sample", |_, _| {
            probe("voice-lab-disclosure").is_some()
        })
        .await
        .or_else(|_| {
            draw_scene(self.window.into(), cx)?;
            check(probe("voice-lab-disclosure").is_some(), || {
                "The cloud disclosure did not return once the voice was free".into()
            })
        })?;
        check(self.lab(cx, |lab| lab.error.is_none())?, || {
            "The busy notice outlived the next free sample".into()
        })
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
        {
            let mut snapshot = self.fixture.state.borrow_mut();
            let caps = Arc::make_mut(&mut snapshot)
                .meeting
                .capabilities
                .as_mut()
                .ok_or("Missing synthetic voice capabilities")?;
            caps.voice_routes = Some(crate::meeting::VoiceRoutes {
                revision: Some("c".repeat(64)),
                choices: vec![
                    crate::meeting::VoiceRouteChoice {
                        provider: "google".into(),
                        label: "studio-key".into(),
                        model: "gemini-2.5-flash-native-audio".into(),
                        token: "a".repeat(64),
                        selected: true,
                    },
                    crate::meeting::VoiceRouteChoice {
                        provider: "openai".into(),
                        label: "team".into(),
                        model: "gpt-realtime".into(),
                        token: "b".repeat(64),
                        selected: true,
                    },
                ],
            });
        }
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        let offered_with_routes = self.update(cx, |desktop, _, _| {
            crate::voice_audio::Source::offered(desktop.voice_capabilities())
        })?;
        check(
            offered_with_routes.contains(&crate::voice_audio::Source::GeminiLive)
                && offered_with_routes.contains(&crate::voice_audio::Source::OpenaiRealtime),
            || format!("Voice routes did not offer both cloud providers: {offered_with_routes:?}"),
        )?;
        self.choose(cx, Provider::OpenAIRealtime)?;
        let saved_openai = crate::voice_audio::Prefs::load(&self.output.join("voice.json"))
            .map_err(|error| error.to_string())?;
        check(
            saved_openai.source == crate::voice_audio::Source::OpenaiRealtime
                && saved_openai.chat == crate::voice_audio::Cloud::OpenaiRealtime
                && saved_openai.route_token.is_some(),
            || format!("Offered OpenAI Realtime route was not persisted: {saved_openai:?}"),
        )?;
        {
            let mut snapshot = self.fixture.state.borrow_mut();
            let caps = Arc::make_mut(&mut snapshot)
                .meeting
                .capabilities
                .as_mut()
                .ok_or("Missing synthetic voice capabilities")?;
            caps.voice_routes = None;
        }
        self.update(cx, |desktop, window, cx| desktop.refresh(window, cx))?;
        self.choose(cx, Provider::GeminiLive)?;
        let offered_google_only = self.update(cx, |desktop, _, _| {
            crate::voice_audio::Source::offered(desktop.voice_capabilities())
        })?;
        check(
            offered_google_only
                == vec![
                    crate::voice_audio::Source::Device,
                    crate::voice_audio::Source::GeminiLive,
                ],
            || {
                format!(
                    "Unconfigured OpenAI voice provider should not be offered when only google is configured for voice: {offered_google_only:?}"
                )
            },
        )?;
        for action in [
            super::voice_lab::Action::Open,
            super::voice_lab::Action::Source(crate::voice_audio::Source::OpenaiRealtime),
            super::voice_lab::Action::Save,
        ] {
            self.update(cx, |desktop, window, cx| {
                desktop.handle(Action::Voice(voice::Action::Lab(action)), window, cx)
            })?;
        }
        let after_refusal = crate::voice_audio::Prefs::load(&self.output.join("voice.json"))
            .map_err(|error| error.to_string())?;
        check(
            self.update(cx, |desktop, _, _| {
                desktop.voice.prefs.selection().provider == Provider::GeminiLive
                    && !desktop.lab_open()
            })? && after_refusal.source == crate::voice_audio::Source::GeminiLive
                && after_refusal.chat == crate::voice_audio::Cloud::GeminiLive
                && after_refusal.route_token.is_none(),
            || {
                format!(
                    "Unconfigured OpenAI Realtime should be refused when only google is configured for voice: {after_refusal:?}"
                )
            },
        )?;
        self.fixture.check_calls(&[])?;
        let configured = || Call::Start(SESSION_ID.into(), "Gemini Live");
        self.click(cx, "voice-entry")?;
        self.until(cx, "voice cloud disclosure", |_, _| {
            probe("voice-gate-confirm").is_some()
        })
        .await
        .or_else(|_| {
            draw_scene(self.window.into(), cx)?;
            check(probe("voice-gate-confirm").is_some(), || {
                "Voice chat opened microphone without explicit cloud disclosure".into()
            })
        })?;
        self.capture(cx, "01b-cloud-disclosure", Some(&base))?;
        self.confirm_gate(cx, 1).await?;
        self.fixture.check_calls(&[configured()])?;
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
            configured(),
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
        self.choose(cx, Provider::GeminiLive)?;
        self.update(cx, |desktop, window, cx| {
            window.focus(&desktop.voice.entry_focus, cx)
        })?;
        self.press(cx, "enter")?;
        self.until(
            cx,
            "reuse of confirmed destination after Session switch",
            |_, _| self.fixture.calls.borrow().len() == 10,
        )
        .await?;
        draw_scene(self.window.into(), cx)?;
        check(probe("voice-gate-confirm").is_none(), || {
            "The same confirmed cloud destination asked for consent again".into()
        })?;
        self.status(cx, "Connecting…").await?;
        self.press(cx, "escape")?;
        self.until(cx, "escape and entry focus return", |desktop, window| {
            !desktop.voice.open() && desktop.voice.entry_focus.is_focused(window)
        })
        .await?;
        self.capture(cx, "07-keyboard-dismissal", None)?;
        self.voice_lab(cx).await?;
        self.click(cx, "voice-entry")?;
        self.until(cx, "local-only voice gate", |_, _| {
            probe("voice-gate-gemini").is_some() && probe("voice-gate-openai").is_some()
        })
        .await
        .or_else(|_| {
            draw_scene(self.window.into(), cx)?;
            check(
                probe("voice-gate-gemini").is_some() && probe("voice-gate-openai").is_some(),
                || "Device voice did not explain local-only chat before microphone access".into(),
            )
        })?;
        check(self.fixture.calls.borrow().len() == 11, || {
            "Device voice initiated cloud speech without explicit cloud selection".into()
        })?;
        self.capture(cx, "15-local-only-gate", None)?;
        self.click(cx, "voice-gate-gemini")?;
        self.confirm_gate(cx, 12).await?;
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
            configured(),
            Call::Mute(true),
            Call::Mute(false),
            Call::InterruptPlayback,
            Call::Stop,
            configured(),
            Call::Stop,
            configured(),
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
        integration_reads: RefCell::default(),
        connected_key: std::cell::Cell::new(false),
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
