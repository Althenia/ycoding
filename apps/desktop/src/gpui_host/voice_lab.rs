use super::{Action as HostAction, *};
use crate::appkit::audition::{self, DeviceVoice, Player, Render, Rendered};
use crate::interaction::Command;
use crate::voice_audio::{
    self as model, Audition, Cloud, Cue, CueKind, Effect, Lab, Locale, Persona, Playback, Source,
    Tab,
};
use gpui::{Animation, FontWeight, Hsla, linear_color_stop, linear_gradient, pulsating_between};
use ycoding_client::voice_device::{Audition as CloudAudition, AuditionEvent};

const WIDTH: f32 = 676.;
const TICK: Duration = Duration::from_millis(33);
const CUE_VOLUME: f32 = 0.5;
const PREPARING: Duration = Duration::from_millis(250);
const PILL_TEXT: usize = 160;
const BUSY_NOTICE: &str =
    "End voice chat or Live control before playing a sample. Changes apply on the next connection.";

fn refuse_while_busy(lab: &mut Lab, disclosure: &mut Option<Cloud>, generation: u64) {
    *disclosure = None;
    lab.finished(generation, Some(BUSY_NOTICE.into()));
}

#[derive(Clone)]
pub(super) enum Action {
    Open,
    Tab(Tab),
    Source(Source),
    Locale(Locale),
    Voice(String),
    Persona(Persona),
    Cue(Cue),
    Try(CueKind),
    Speed(i16),
    LiveCloud(bool),
    Menu(Option<Menu>),
    Integrations,
    Preview,
    AllowCloud,
    Reset,
    Cancel,
    Save,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Menu {
    Source,
    Locale,
}

const HEARD: usize = 32;

fn sheet_height(tab: Tab) -> f32 {
    match tab {
        Tab::Voice => 624.,
        Tab::Persona => 655.,
        Tab::Sounds => 627.,
    }
}
const ROW: f32 = 57.6;
const ROW_GAP: f32 = 6.;
const VISIBLE_ROWS: f32 = 3.;

enum Job {
    Rendering {
        render: Render,
        speed: f32,
    },
    Playing {
        player: Player,
        speed: f32,
        bars: Vec<f32>,
    },
    Cloud {
        audition: CloudAudition,
        levels: Vec<f32>,
    },
    #[cfg(feature = "visual-fixture")]
    Synthetic,
}

enum Step {
    Pending,
    Progress {
        bars: Vec<f32>,
        duration: f64,
        position: f64,
        level: f32,
    },
    Ended,
    Failed(String),
}

const MAX_LEVELS: usize = 4096;
const CLOUD_RATE: f64 = ycoding_schema::voice::SAMPLE_RATE as f64;

impl Job {
    fn step(&mut self) -> Step {
        match self {
            Self::Rendering { render, speed } => match render.poll() {
                Rendered::Pending => Step::Pending,
                Rendered::Failed(error) => Step::Failed(error),
                Rendered::Ready { samples, rate } => {
                    let speed = *speed;
                    match Player::play(&model::wav(&samples, rate), speed, 1.) {
                        Ok(player) => {
                            let bars = model::bars(&samples);
                            let duration = player.duration() / f64::from(speed);
                            *self = Self::Playing {
                                player,
                                speed,
                                bars: bars.clone(),
                            };
                            Step::Progress {
                                bars,
                                duration,
                                position: 0.,
                                level: 0.,
                            }
                        }
                        Err(error) => Step::Failed(error),
                    }
                }
            },
            Self::Playing {
                player,
                speed,
                bars,
            } => {
                if !player.playing() {
                    return Step::Ended;
                }
                let duration = player.duration() / f64::from(*speed);
                let position = player.position() / f64::from(*speed);
                let index = model::played_bars(position, duration).min(model::BARS - 1);
                Step::Progress {
                    bars: bars.clone(),
                    duration,
                    position,
                    level: bars.get(index).copied().unwrap_or(0.),
                }
            }
            Self::Cloud { audition, levels } => {
                let mut latest = None;
                loop {
                    match audition.events().try_recv() {
                        Ok(AuditionEvent::Connecting) => {}
                        Ok(AuditionEvent::Playing {
                            played_samples,
                            received_samples,
                            level,
                        }) => {
                            if levels.len() < MAX_LEVELS {
                                levels.push(level);
                            }
                            latest = Some((played_samples, received_samples, level));
                        }
                        Ok(AuditionEvent::Ended) => return Step::Ended,
                        Ok(AuditionEvent::Failed(error)) => return Step::Failed(error),
                        Err(async_channel::TryRecvError::Empty) => break,
                        Err(async_channel::TryRecvError::Closed) => return Step::Ended,
                    }
                }
                match latest {
                    Some((played, received, level)) => Step::Progress {
                        bars: model::resample(levels),
                        duration: received as f64 / CLOUD_RATE,
                        position: played as f64 / CLOUD_RATE,
                        level,
                    },
                    None => Step::Pending,
                }
            }
            #[cfg(feature = "visual-fixture")]
            Self::Synthetic => Step::Pending,
        }
    }
}

pub(super) struct LabHost {
    pub(super) lab: Lab,
    devices: Vec<DeviceVoice>,
    job: Option<(u64, Job)>,
    pump: Option<gpui::Task<()>>,
    disclosure: Option<Cloud>,
    allowed: Vec<Cloud>,
    menu: Option<Menu>,
    heard: Vec<((String, Persona, Locale), Vec<f32>)>,
    voices: gpui::ScrollHandle,
    reveal: std::cell::Cell<bool>,
    directory: std::cell::RefCell<(Option<u64>, ui::ModelSource)>,
    pub(super) focus: FocusHandle,
}

pub(super) struct Tryout {
    job: Job,
    text: &'static str,
    pill: bool,
    started: std::time::Instant,
    preparing: bool,
    _pump: gpui::Task<()>,
}

impl LabHost {
    fn voice_rows(&self) -> Vec<(String, String, String)> {
        match self.lab.draft.source.cloud() {
            Some(cloud) => cloud
                .voices()
                .iter()
                .map(|choice| {
                    (
                        choice.id.into(),
                        choice.id.into(),
                        choice.description.into(),
                    )
                })
                .collect(),
            None => self
                .devices
                .iter()
                .filter(|voice| device_language(self.lab.draft.locale, voice))
                .map(|voice| (voice.id.clone(), voice.name.clone(), voice.note.clone()))
                .collect(),
        }
    }

    pub(super) fn selected_row(&self) -> Option<usize> {
        let voice = self.lab.draft.voice()?;
        self.voice_rows().iter().position(|(id, _, _)| id == voice)
    }

    fn reveal_selected(&self) {
        if !self.reveal.replace(false) {
            return;
        }
        let Some(index) = self.selected_row() else {
            return;
        };
        let top = index as f32 * (ROW + ROW_GAP);
        self.voices.set_offset(gpui::point(
            px(0.),
            px(-(top - (VISIBLE_ROWS - 1.) * (ROW + ROW_GAP)).max(0.)),
        ));
        self.voices.scroll_to_item(index);
    }

    fn heard(&self, voice: &str, persona: Persona, locale: Locale) -> Option<&Vec<f32>> {
        self.heard
            .iter()
            .find(|((id, p, l), _)| id == voice && *p == persona && *l == locale)
            .map(|(_, bars)| bars)
    }

    fn remember(&mut self, bars: &[f32]) {
        let Some(Audition::Voice {
            voice: Some(voice),
            persona,
            locale,
            ..
        }) = self.lab.playing()
        else {
            return;
        };
        let key = (voice.clone(), *persona, *locale);
        self.heard.retain(|(known, _)| *known != key);
        if self.heard.len() == HEARD {
            self.heard.remove(0);
        }
        self.heard.push((key, bars.to_vec()));
    }

    fn stop(&mut self) {
        self.job = None;
        self.pump = None;
    }
}

#[derive(Clone, Copy)]
struct Look {
    surface: gpui::Background,
    border: Hsla,
    ink: Hsla,
    soft: Hsla,
    hero: gpui::Background,
    hero_border: Hsla,
    row: Hsla,
    row_border: Hsla,
    selected: gpui::Background,
    selected_border: Hsla,
    disc: Hsla,
    disc_selected: Hsla,
    disc_selected_ink: Hsla,
    check: Hsla,
    divider: Hsla,
    footer: Hsla,
    quiet: Hsla,
    primary: Hsla,
    primary_ink: Hsla,
    warn: Hsla,
    menu: Hsla,
}

fn hex(value: u32, opacity: f32) -> Hsla {
    shell::alpha(value, opacity)
}

fn look(palette: presentation::ShellPalette) -> Look {
    if palette.daylight() {
        return Look {
            surface: rgb(palette.sheet).into(),
            border: rgb(palette.subtle).into(),
            ink: rgb(palette.ink).into(),
            soft: rgb(palette.secondary_ink).into(),
            hero: shell::tonal_sheen(palette),
            hero_border: rgb(palette.subtle).into(),
            row: rgb(palette.sheet).into(),
            row_border: rgb(palette.divider).into(),
            selected: rgb(palette.current).into(),
            selected_border: rgb(palette.accent_graphic).into(),
            disc: rgb(palette.hover).into(),
            disc_selected: rgb(palette.accent_graphic).into(),
            disc_selected_ink: rgb(palette.sheet).into(),
            check: rgb(palette.accent_graphic).into(),
            divider: rgb(palette.divider).into(),
            footer: rgb(palette.chrome).into(),
            quiet: rgb(palette.hover).into(),
            primary: rgb(palette.ink).into(),
            primary_ink: rgb(palette.sheet).into(),
            warn: rgb(palette.danger_ink).into(),
            menu: rgb(palette.sheet).into(),
        };
    }
    Look {
        surface: linear_gradient(
            145.,
            linear_color_stop(rgb(0x2c2633), 0.),
            linear_color_stop(rgb(0x1d1a23), 1.),
        ),
        border: hex(0xffffff, 0.18),
        ink: rgb(0xfaf7ff).into(),
        soft: rgb(0xc9c0d2).into(),
        hero: linear_gradient(
            110.,
            linear_color_stop(rgb(0x412c4a), 0.),
            linear_color_stop(rgb(0x262542), 1.),
        ),
        hero_border: hex(0xffffff, 0.14),
        row: hex(0xffffff, 0.02),
        row_border: hex(0xffffff, 0.08),
        selected: linear_gradient(
            110.,
            linear_color_stop(hex(0xbf9aff, 0.11), 0.),
            linear_color_stop(hex(0x9994ff, 0.06), 1.),
        ),
        selected_border: hex(0xbea1fa, 0.53),
        disc: hex(0xffffff, 0.055),
        disc_selected: rgb(0xdfcaff).into(),
        disc_selected_ink: rgb(0x261d32).into(),
        check: rgb(0xdbc2ff).into(),
        divider: hex(0xffffff, 0.11),
        footer: hex(0x18161f, 0.37),
        quiet: hex(0xffffff, 0.063),
        primary: rgb(0xf8f1ff).into(),
        primary_ink: rgb(0x211b2a).into(),
        warn: rgb(0xffd7a1).into(),
        menu: rgb(0x2a2633).into(),
    }
}

fn bar_color(index: usize) -> Hsla {
    let stops = [0xf4aacd_u32, 0xb7a0ff, 0x90d8ff];
    let t = index as f32 / (model::BARS - 1) as f32 * 2.;
    let (from, to, f) = if t < 1. {
        (stops[0], stops[1], t)
    } else {
        (stops[1], stops[2], t - 1.)
    };
    let channel = |value: u32, shift: u32| ((value >> shift) & 0xff) as f32;
    let mixed = [16, 8, 0]
        .map(|shift| (channel(from, shift) * (1. - f) + channel(to, shift) * f).round() as u32);
    rgb((mixed[0] << 16) | (mixed[1] << 8) | mixed[2]).into()
}

fn device_language(locale: Locale, voice: &DeviceVoice) -> bool {
    locale.matches(&voice.language)
}

#[cfg(feature = "visual-fixture")]
fn synthetic_devices() -> Vec<DeviceVoice> {
    [
        ("fixture.voice.en.samantha", "Samantha", "en-US"),
        ("fixture.voice.en.daniel", "Daniel", "en-GB"),
        ("fixture.voice.th.kanya", "Kanya", "th-TH"),
    ]
    .into_iter()
    .map(|(id, name, language)| DeviceVoice {
        id: id.into(),
        name: name.into(),
        language: language.into(),
        note: format!("{language} · synthetic fixture voice"),
    })
    .collect()
}

#[cfg(feature = "visual-fixture")]
fn synthetic_speech(text: &str) -> Vec<i16> {
    let rate = model::CUE_RATE as f32;
    let length = (text.chars().count() as f32 * 0.055 * rate) as usize;
    (0..length)
        .map(|index| {
            let time = index as f32 / rate;
            let syllable = (std::f32::consts::TAU * 3.7 * time).sin().abs();
            let phrase = 0.55 + 0.45 * (std::f32::consts::TAU * 0.4 * time).sin();
            ((std::f32::consts::TAU * 180. * time).sin() * syllable * phrase * 12_000.) as i16
        })
        .collect()
}

impl Desktop {
    fn lab_devices(&self, cx: &App) -> Vec<DeviceVoice> {
        #[cfg(feature = "visual-fixture")]
        if offscreen_fixture(cx) {
            return synthetic_devices();
        }
        let _ = cx;
        audition::device_voices()
    }

    pub(super) fn stop_auditions(&mut self) {
        self.voice.cue = None;
        if self.voice.tryout.take().is_some_and(|preview| preview.pill) {
            self.pill_audio("idle", "", None);
        }
        if let Some(host) = &mut self.voice.lab {
            host.lab.interrupt();
            host.stop();
            host.allowed.clear();
            host.disclosure = None;
        }
    }

    fn voice_integration_source(&self) -> ui::ModelSource {
        self.voice_scope()
            .map_or(ui::ModelSource::Directory(None), |scope| {
                ui::ModelSource::Session(scope.session)
            })
    }

    pub(super) fn voice_integrations(&self) -> Option<&[serde_json::Value]> {
        let source = self.voice_integration_source();
        view::visible(
            &self.state.voice_integrations,
            self.state.connection.revision(),
        )
        .filter(|(loaded, _)| *loaded == source)
        .map(|(_, items)| items.as_slice())
    }

    fn directory_key(&self) -> (Option<u64>, ui::ModelSource) {
        (
            self.state.connection.revision(),
            self.voice_integration_source(),
        )
    }

    pub(super) fn load_voice_integrations(&mut self) {
        if self.state.connection.revision().is_some() {
            let source = self.voice_integration_source();
            self.dispatch(Intent::LoadVoiceIntegrations(source));
        }
    }

    pub(super) fn lab_open(&self) -> bool {
        self.voice.lab.is_some()
    }

    pub(super) fn voice_lab_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        if let Action::Integrations = action {
            self.load_voice_integrations();
            return;
        }
        if let Action::Open = action {
            if self.voice.lab.is_none() {
                self.voice.saved = None;
                self.stop_auditions();
                let mut lab = Lab::new(self.voice.prefs.clone());
                let caps = self.voice_capabilities();
                let configured_cloud = caps.and_then(crate::meeting::Capabilities::voice_cloud);
                if let Some(cloud) = configured_cloud {
                    let profile = caps.and_then(|c| c.voice_profile.clone());
                    let _ = lab.choose_profile(profile);
                    if lab.draft.chat != cloud {
                        lab.draft.chat = cloud;
                        lab.saved.chat = cloud;
                    }
                    if lab.draft.source.cloud().is_some() && lab.draft.source.cloud() != Some(cloud)
                    {
                        lab.draft.source = match cloud {
                            Cloud::GeminiLive => Source::GeminiLive,
                            Cloud::OpenaiRealtime => Source::OpenaiRealtime,
                        };
                    }
                } else if lab.draft.source.cloud().is_some() {
                    lab.draft.source = Source::Device;
                }
                if lab.draft.source == Source::Device {
                    lab.tab = Tab::Voice;
                }
                let host = LabHost {
                    lab,
                    devices: self.lab_devices(cx),
                    job: None,
                    pump: None,
                    disclosure: None,
                    allowed: Vec::new(),
                    menu: None,
                    heard: Vec::new(),
                    voices: gpui::ScrollHandle::new(),
                    reveal: std::cell::Cell::new(true),
                    directory: std::cell::RefCell::new(self.directory_key()),
                    focus: cx.focus_handle().tab_stop(true),
                };
                window.focus(&host.focus, cx);
                self.voice.lab = Some(host);
                self.load_voice_integrations();
            }
            return;
        }
        let voice_ready = self.voice_ready();
        let voice_issue = (!voice_ready).then(|| self.voice_setup_issue().to_owned());
        let Some(host) = self.voice.lab.as_mut() else {
            return;
        };
        let effect = match action {
            Action::Open | Action::Integrations => Effect::None,
            Action::Tab(tab) => {
                host.reveal.set(true);
                host.lab.choose_tab(tab)
            }
            Action::Source(source) => {
                host.disclosure = None;
                host.menu = None;
                host.reveal.set(true);
                host.lab.choose_source(source)
            }
            Action::Locale(locale) => {
                host.menu = None;
                host.reveal.set(true);
                host.lab.choose_locale(locale)
            }
            Action::Menu(menu) => {
                host.menu = menu.filter(|menu| host.menu != Some(*menu));
                Effect::None
            }
            Action::Voice(voice) => host.lab.choose_voice(&voice),
            Action::Persona(persona) => host.lab.choose_persona(persona),
            Action::Cue(cue) => host.lab.choose_cue(cue),
            Action::Try(kind) => host.lab.play_cue(kind),
            Action::Speed(steps) => host.lab.step_speed(steps),
            Action::LiveCloud(enabled) => {
                if !voice_ready {
                    self.notice = voice_issue;
                    Effect::None
                } else {
                    host.lab.choose_live_cloud(enabled)
                }
            }
            Action::Preview => {
                if host.lab.draft.source.cloud().is_some() && !voice_ready {
                    self.notice = voice_issue;
                    Effect::None
                } else {
                    host.lab.toggle_preview()
                }
            }
            Action::AllowCloud => {
                if let Some(cloud) = host.disclosure.take() {
                    host.allowed.push(cloud);
                }
                host.lab.toggle_preview()
            }
            Action::Reset => {
                host.reveal.set(true);
                host.lab.reset()
            }
            Action::Cancel if host.menu.is_some() => {
                host.menu = None;
                Effect::None
            }
            Action::Cancel => {
                host.lab.cancel();
                self.close_voice_lab(window, cx);
                return;
            }
            Action::Save => host.lab.save(),
        };
        self.run_lab_effect(effect, window, cx);
        cx.notify();
    }

    pub(super) fn close_voice_lab(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        if let Some(mut host) = self.voice.lab.take() {
            host.stop();
            window.focus(&self.voice.entry_focus, cx);
        }
    }

    fn run_lab_effect(&mut self, effect: Effect, window: &mut Window, cx: &mut Context<Root>) {
        match effect {
            Effect::None => {}
            Effect::Stop => {
                if let Some(host) = self.voice.lab.as_mut() {
                    host.stop();
                }
            }
            Effect::Play {
                generation,
                audition,
            } => self.start_audition(generation, audition, window, cx),
            Effect::Saved { prefs, example } => {
                let allowed = self.voice.lab.as_ref().is_some_and(|host| {
                    prefs
                        .source
                        .cloud()
                        .is_some_and(|cloud| host.allowed.contains(&cloud))
                });
                let saved = prefs.save(&self.layout_path.with_file_name("voice.json"));
                self.voice.prefs = prefs;
                self.close_voice_lab(window, cx);
                if saved.is_err() {
                    self.show_saved(
                        "Voice & audio could not be saved. The choice applies only to this window."
                            .into(),
                        window,
                        cx,
                    );
                    return;
                }
                self.try_saved(example, allowed, window, cx);
            }
        }
    }

    fn try_saved(
        &mut self,
        example: Audition,
        allowed: bool,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let Audition::Voice { text, .. } = &example else {
            return;
        };
        let text = *text;
        if self.live_holds_voice() || self.voice.open() {
            let message = self.saved_summary(Some(
                "Applies at the next voice connection. End the current call or Live control to hear the example.",
            ));
            self.show_saved(message, window, cx);
            return;
        }
        let pill = self.open_pill_for_tryout();
        let job = match self.audition_job(&example, allowed, cx) {
            Ok(job) => job,
            Err(reason) => {
                let message = self.saved_summary(reason.as_deref());
                if pill {
                    self.pill_audio("idle", &message, None);
                } else {
                    self.show_saved(message, window, cx);
                }
                return;
            }
        };
        let pump = cx.spawn_in(window, async move |root, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let more = root.update_in(cx, |root, window, cx| {
                    let Some(desktop) = &mut root.0 else {
                        return false;
                    };
                    desktop.pump_tryout(window, cx)
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        });
        self.voice.tryout = Some(Tryout {
            job,
            text,
            pill,
            started: std::time::Instant::now(),
            preparing: false,
            _pump: pump,
        });
    }

    fn open_pill_for_tryout(&mut self) -> bool {
        let Some(view) = self.live_view().cloned() else {
            return false;
        };
        let supported = view.can_request()
            && view.controlled().is_none()
            && view.report.as_ref().is_some_and(|report| report.pill);
        if supported {
            self.dispatch(Intent::Interaction(
                view.owner.clone(),
                Command::OpenPill(crate::live_control::Mode::WorkWithMe),
            ));
        }
        supported
    }

    fn pill_audio(&mut self, phase: &str, text: &str, level: Option<f64>) {
        if let Some(view) = self.live_view().cloned() {
            self.dispatch(Intent::Interaction(
                view.owner.clone(),
                Command::PillAudio {
                    phase: phase.into(),
                    text: text.into(),
                    level,
                },
            ));
        }
    }

    fn saved_summary(&self, reason: Option<&str>) -> String {
        let summary = format!(
            "Saved · {} · {}",
            self.voice.prefs.voice().unwrap_or("No voice"),
            self.voice.prefs.persona.label()
        );
        let message = match reason {
            Some(reason) => format!("{summary}. {reason}"),
            None => summary,
        };
        message.chars().take(PILL_TEXT).collect()
    }

    fn pump_tryout(&mut self, window: &mut Window, cx: &mut Context<Root>) -> bool {
        let Some(tryout) = self.voice.tryout.as_mut() else {
            return false;
        };
        let (pill, text) = (tryout.pill, tryout.text);
        let (phase, level, more) = match tryout.job.step() {
            Step::Pending if pill && !tryout.preparing && tryout.started.elapsed() >= PREPARING => {
                tryout.preparing = true;
                ("preparing", None, true)
            }
            Step::Pending => return true,
            Step::Progress { level, .. } => (
                "speaking",
                Some(f64::from(level))
                    .filter(|level| level.is_finite())
                    .map(|level| level.clamp(0., 1.)),
                true,
            ),
            Step::Ended => ("idle", None, false),
            Step::Failed(error) => {
                self.voice.tryout = None;
                let message = self.saved_summary(Some(error.as_str()));
                if pill {
                    self.pill_audio("failed", &message, None);
                } else {
                    self.show_saved(message, window, cx);
                }
                return false;
            }
        };
        if !more {
            self.voice.tryout = None;
        }
        if pill {
            self.pill_audio(phase, text, level);
        }
        more
    }

    fn audition_job(
        &self,
        audition: &Audition,
        allowed: bool,
        cx: &App,
    ) -> Result<Job, Option<String>> {
        let _ = cx;
        let Audition::Voice {
            source,
            voice,
            text,
            speed,
            ..
        } = audition
        else {
            return Err(None);
        };
        if let Some(cloud) = source.cloud() {
            let Some(caps) = self.voice_capabilities().filter(|c| c.voice_ready()) else {
                return Err(Some(self.voice_setup_issue().to_owned()));
            };
            if caps.voice_cloud() != Some(cloud) {
                return Err(Some(self.voice_setup_issue().to_owned()));
            }
            if !allowed {
                return Err(Some(format!(
                    "Allow the {} preview in Voice & audio to hear it.",
                    cloud.label()
                )));
            }
            let Some(scope) = self.voice_scope() else {
                return Err(Some(format!(
                    "Open a Session to hear {} voices.",
                    cloud.label()
                )));
            };
            let mut selection = audition.selection().ok_or(None)?;
            selection.profile = caps.voice_profile.clone();
            return self
                .application
                .preview_voice(&scope, &selection)
                .map(|audition| Job::Cloud {
                    audition,
                    levels: Vec::new(),
                })
                .map_err(Some);
        }
        #[cfg(feature = "visual-fixture")]
        if offscreen_fixture(cx) {
            return Err(None);
        }
        let voice = voice.as_deref().ok_or(None)?;
        Render::start(voice, text)
            .map(|render| Job::Rendering {
                render,
                speed: speed.factor(),
            })
            .map_err(Some)
    }

    fn start_audition(
        &mut self,
        generation: u64,
        audition: Audition,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        self.voice.tryout = None;
        let busy = self.live_holds_voice() || self.voice.open();
        let scope = self.voice_scope();
        let Some(host) = self.voice.lab.as_mut() else {
            return;
        };
        host.stop();
        if busy {
            refuse_while_busy(&mut host.lab, &mut host.disclosure, generation);
            return;
        }
        let job = match &audition {
            Audition::Cue(cue, kind) => {
                let samples = model::cue_samples(*cue, *kind);
                let duration = samples.len() as f64 / f64::from(model::CUE_RATE);
                let bars = model::bars(&samples);
                host.lab.started(generation, bars.clone(), duration);
                #[cfg(feature = "visual-fixture")]
                if offscreen_fixture(cx) {
                    host.job = Some((generation, Job::Synthetic));
                    return;
                }
                match Player::play(&model::wav(&samples, model::CUE_RATE), 1., CUE_VOLUME) {
                    Ok(player) => Job::Playing {
                        player,
                        speed: 1.,
                        bars,
                    },
                    Err(error) => {
                        host.lab.finished(generation, Some(error));
                        return;
                    }
                }
            }
            Audition::Voice {
                source: Source::Device,
                voice,
                text,
                speed,
                ..
            } => {
                let Some(voice) = voice else {
                    host.lab.finished(
                        generation,
                        Some("Choose a voice on this Mac to hear this sample.".into()),
                    );
                    return;
                };
                #[cfg(feature = "visual-fixture")]
                if offscreen_fixture(cx) {
                    let samples = synthetic_speech(text);
                    let duration = samples.len() as f64
                        / f64::from(model::CUE_RATE)
                        / f64::from(speed.factor());
                    host.lab
                        .started(generation, model::bars(&samples), duration);
                    host.job = Some((generation, Job::Synthetic));
                    return;
                }
                match Render::start(voice, text) {
                    Ok(render) => Job::Rendering {
                        render,
                        speed: speed.factor(),
                    },
                    Err(error) => {
                        host.lab.finished(generation, Some(error));
                        return;
                    }
                }
            }
            Audition::Voice { source, .. } => {
                let Some(cloud) = source.cloud() else {
                    return;
                };
                if !host.allowed.contains(&cloud) {
                    host.disclosure = Some(cloud);
                    host.lab.finished(generation, None);
                    return;
                }
                let Some(scope) = scope else {
                    host.lab.finished(
                        generation,
                        Some(format!(
                            "Open a Session to hear {} voices. Your choice still saves for voice chat.",
                            cloud.label()
                        )),
                    );
                    return;
                };
                let Some(selection) = audition.selection() else {
                    return;
                };
                match self.application.preview_voice(&scope, &selection) {
                    Ok(audition) => Job::Cloud {
                        audition,
                        levels: Vec::new(),
                    },
                    Err(error) => {
                        if let Some(host) = self.voice.lab.as_mut() {
                            host.lab.finished(generation, Some(error));
                        }
                        return;
                    }
                }
            }
        };
        let Some(host) = self.voice.lab.as_mut() else {
            return;
        };
        host.job = Some((generation, job));
        host.pump = Some(cx.spawn_in(window, async move |root, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let more = root.update(cx, |root, cx| {
                    let Some(desktop) = &mut root.0 else {
                        return false;
                    };
                    let more = desktop.pump_audition(generation);
                    cx.notify();
                    more
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn pump_audition(&mut self, generation: u64) -> bool {
        let Some(host) = self.voice.lab.as_mut() else {
            return false;
        };
        let Some((current, job)) = host.job.as_mut() else {
            return false;
        };
        if *current != generation {
            return false;
        }
        let finish = match job.step() {
            Step::Pending => return true,
            Step::Progress {
                bars,
                duration,
                position,
                ..
            } => {
                host.remember(&bars);
                host.lab.measured(generation, bars, duration, position);
                return true;
            }
            Step::Ended => None,
            Step::Failed(error) => Some(error),
        };
        host.lab.finished(generation, finish);
        host.job = None;
        false
    }

    pub(super) fn voice_lab_sheet(
        &self,
        palette: presentation::ShellPalette,
        animate: bool,
        window: &Window,
    ) -> Option<AnyElement> {
        let host = self.voice.lab.as_ref()?;
        let directory = self.directory_key();
        if *host.directory.borrow() != directory {
            let reload = directory.0.is_some();
            host.directory.replace(directory);
            if reload {
                let _ = self
                    .sender
                    .try_send(HostAction::Voice(voice::Action::Lab(Action::Integrations)));
            }
        }
        let lab = &host.lab;
        let look = look(palette);
        let viewport = window.viewport_size();
        let compact = f32::from(viewport.width) < 610.;
        let width = (f32::from(viewport.width) - if compact { 18. } else { 28. }).min(WIDTH);
        let height = f32::from(viewport.height) - if compact { 20. } else { 38. };
        let inset = if compact { 14. } else { 24. };
        let send = |action: Action| HostAction::Voice(voice::Action::Lab(action));
        let control =
            |id: &str, body: AnyElement, label: String, pressed: Option<bool>, action: Action| {
                let sender = self.sender.clone();
                let action = send(action);
                gpui_view::action_button_with_body(
                    id.into(),
                    body,
                    label,
                    pressed,
                    Rc::new(move || {
                        let _ = sender.try_send(action.clone());
                    }),
                )
            };
        let text = |value: String, size: f32, color: Hsla| {
            div().text_size(px(size)).text_color(color).child(value)
        };

        let header = div()
            .scene_probe("voice-lab-header")
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .px(px(inset))
            .pt(px(if compact { 14. } else { 20. }))
            .pb(px(if compact { 14. } else { 15. }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(if compact { 7. } else { 11. }))
                    .when(!compact, |title| {
                        title
                            .child(text("Settings".into(), 12., look.soft))
                            .child(text("›".into(), 13., look.soft))
                    })
                    .child(wave_icon(look.check))
                    .child(
                        div()
                            .id("voice-lab-title")
                            .role(Role::Heading)
                            .text_size(px(if compact { 17. } else { 19. }))
                            .line_height(px(23.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(look.ink)
                            .child("Voice & audio"),
                    ),
            )
            .child(
                control(
                    "voice-lab-close",
                    div().child("✕").into_any_element(),
                    "Close without saving".into(),
                    None,
                    Action::Cancel,
                )
                .size(px(28.))
                .p_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_color(look.ink)
                .bg(look.quiet),
            );

        let playing = lab.playing().is_some();
        let current = lab.current();
        let voice_ready = self.voice_ready();
        let voice_issue = self.voice_setup_issue().to_owned();
        let configured_cloud = self
            .voice_capabilities()
            .and_then(crate::meeting::Capabilities::voice_cloud);
        let configured_profile = self
            .voice_capabilities()
            .and_then(|c| c.voice_profile.as_deref())
            .map(str::to_owned);
        let cloud_blocked = lab.draft.source.cloud().is_some() && !voice_ready;
        let disabled = current.is_none() || cloud_blocked;
        let (name, state) = self.hero_labels(host);
        let played = lab.played_bars();
        let bars = match (&lab.playback, &current) {
            (Playback::Playing { bars, .. }, _) => bars.clone(),
            (
                _,
                Some(Audition::Voice {
                    voice: Some(voice),
                    persona,
                    locale,
                    ..
                }),
            ) => host
                .heard(voice, *persona, *locale)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let mut wave = div()
            .id("voice-lab-bars")
            .scene_probe("voice-lab-bars")
            .h(px(if compact { 30. } else { 37. }))
            .flex()
            .items_center()
            .gap(px(if compact { 1. } else { 2. }))
            .my(px(4.))
            .overflow_hidden();
        for index in 0..model::BARS {
            let level = bars.get(index).copied().unwrap_or(0.);
            let past = index < played;
            wave = wave.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .rounded(px(7.))
                    .h(px(3. + level * if compact { 27. } else { 34. }))
                    .bg(if past {
                        rgb(0xffffff).into()
                    } else if bars.is_empty() {
                        hex(0xffffff, 0.16)
                    } else {
                        bar_color(index)
                    }),
            );
        }
        let wave =
            if matches!(lab.playback, Playback::Preparing { .. }) && gpui_view::frame_motion() {
                wave.with_animation(
                    "voice-lab-bars-wait",
                    Animation::new(Duration::from_millis(900))
                        .repeat()
                        .with_easing(pulsating_between(0.45, 1.)),
                    |bars, level| bars.opacity(level),
                )
                .into_any_element()
            } else {
                wave.into_any_element()
            };
        let caption = match lab.current() {
            Some(Audition::Voice { text, .. }) => text.to_owned(),
            Some(Audition::Cue(cue, _)) => format!(
                "{} cues play only when Live control confirms a change.",
                cue.label()
            ),
            None => "Interface sounds are off. Spoken replies stay on.".into(),
        };
        let hero = div()
            .id("voice-lab-preview")
            .scene_probe("voice-lab-preview")
            .role(Role::Group)
            .aria_label("Voice preview")
            .flex()
            .items_center()
            .gap(px(if compact { 12. } else { 18. }))
            .min_h(px(if compact { 105. } else { 120. }))
            .px(px(if compact { 13. } else { 21. }))
            .py(px(if compact { 14. } else { 17. }))
            .rounded(px(16.))
            .bg(look.hero)
            .border_1()
            .border_color(look.hero_border)
            .child(
                if disabled {
                    let play_label = if cloud_blocked {
                        format!("Play sample: {voice_issue}")
                    } else {
                        "Play sample".into()
                    };
                    gpui_view::disabled_button("voice-lab-play".into(), "▶", play_label)
                        .when(cloud_blocked, |button| {
                            button.tooltip(super::icons::hint(&voice_issue, palette))
                        })
                } else {
                    control(
                        "voice-lab-play",
                        if playing {
                            stop_glyph(14., rgb(0x2a2034).into()).into_any_element()
                        } else {
                            div().child("▶").into_any_element()
                        },
                        if playing {
                            "Stop preview"
                        } else {
                            "Play sample"
                        }
                        .into(),
                        Some(playing),
                        Action::Preview,
                    )
                }
                .flex_none()
                .size(px(if compact { 38. } else { 48. }))
                .p_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_size(px(17.))
                .bg(rgb(0xfefafd))
                .text_color(rgb(0x2a2034))
                .when(disabled, |button| button.opacity(0.52)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .scene_probe("voice-lab-now")
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(px(14.))
                                    .line_height(px(17.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(look.ink)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .id("voice-lab-state")
                                    .scene_probe("voice-lab-state")
                                    .role(Role::Status)
                                    .flex_none()
                                    .text_size(px(11.5))
                                    .text_color(look.soft)
                                    .child(state),
                            ),
                    )
                    .child(wave)
                    .child(
                        div()
                            .scene_probe("voice-lab-caption")
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(px(if compact { 12. } else { 12.5 }))
                            .line_height(px(18.))
                            .text_color(look.ink)
                            .child(caption),
                    ),
            );

        let error = lab.error.clone().map(|error| {
            div()
                .id("voice-lab-error")
                .scene_probe("voice-lab-error")
                .role(Role::Alert)
                .mt(px(11.))
                .text_size(px(12.))
                .text_color(look.warn)
                .child(error)
        });
        let disclosure = host.disclosure.map(|cloud| {
            let company = match cloud {
                Cloud::GeminiLive => "Google",
                Cloud::OpenaiRealtime => "OpenAI",
            };
            div()
                .scene_probe("voice-lab-disclosure")
                .mt(px(11.))
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    text(
                        format!("Hearing a {} voice sends only this sample line to {company} on your account and may be billed. No Session content, screen or microphone is sent.", cloud.label()),
                        12.,
                        look.warn,
                    )
                    .flex_1()
                    .min_w_0(),
                )
                .child(
                    control(
                        "voice-lab-allow-cloud",
                        div().child("Allow cloud preview").into_any_element(),
                        format!("Allow {} preview", cloud.label()),
                        None,
                        Action::AllowCloud,
                    )
                    .flex_none()
                    .h(px(30.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded(px(9.))
                    .bg(look.quiet)
                    .text_color(look.ink),
                )
        });

        let mut tabs = div()
            .id("voice-lab-tabs")
            .role(Role::TabList)
            .aria_label("Audio settings")
            .flex()
            .when(compact, |tabs| tabs.justify_between())
            .gap(px(if compact { 5. } else { 22. }))
            .mt(px(if compact { 11. } else { 14. }))
            .mb(px(if compact { 13. } else { 17. }))
            .border_b_1()
            .border_color(look.divider);
        for tab in Tab::ALL {
            let active = lab.tab == tab;
            tabs = tabs.child(
                control(
                    &format!("voice-lab-tab-{}", tab.label().to_lowercase()),
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(if compact { 5. } else { 7. }))
                                .pt(px(8.))
                                .pb(px(10.))
                                .line_height(px(16.))
                                .when(!compact || f32::from(viewport.width) >= 355., |line| {
                                    line.child(tab_glyph(
                                        tab,
                                        if active { look.ink } else { look.soft },
                                    ))
                                })
                                .child(tab.label()),
                        )
                        .child(
                            div()
                                .h(px(2.))
                                .w_full()
                                .rounded(px(4.))
                                .when(active, |line| {
                                    line.bg(linear_gradient(
                                        90.,
                                        linear_color_stop(rgb(0xf4aacd), 0.),
                                        linear_color_stop(rgb(0x90d8ff), 1.),
                                    ))
                                }),
                        )
                        .into_any_element(),
                    tab.label().into(),
                    Some(active),
                    Action::Tab(tab),
                )
                .role(Role::Tab)
                .p_0()
                .rounded(px(0.))
                .bg(gpui::transparent_black())
                .shadow(Vec::new())
                .text_size(px(if compact { 12.5 } else { 13. }))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active { look.ink } else { look.soft }),
            );
        }

        let row = |id: String,
                   title: String,
                   note: String,
                   selected: bool,
                   action: Action,
                   sign: Option<Vec<f32>>| {
            let label = format!(
                "{title}, {note}{}",
                if selected { ", selected" } else { "" }
            );
            control(
                &id,
                div()
                    .flex()
                    .items_center()
                    .gap(px(if compact { 10. } else { 13. }))
                    .w_full()
                    .child(
                        div()
                            .size(px(31.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .border_1()
                            .border_color(look.row_border)
                            .bg(if selected {
                                look.disc_selected
                            } else {
                                look.disc
                            })
                            .text_color(if selected {
                                look.disc_selected_ink
                            } else {
                                look.ink
                            })
                            .text_size(px(11.))
                            .map(|disc| {
                                if selected && playing {
                                    disc.child(stop_glyph(9., look.disc_selected_ink))
                                } else {
                                    disc.child("▶")
                                }
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .line_height(px(18.2))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(look.ink)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .mt(px(2.))
                                    .text_size(px(if compact { 11.5 } else { 12. }))
                                    .line_height(px(17.4))
                                    .text_color(look.soft)
                                    .child(note),
                            ),
                    )
                    .when_some(sign.filter(|_| !compact), |line, sign| {
                        line.child(div().flex().items_center().gap(px(2.)).children(
                            sign.into_iter().map(|level| {
                                div()
                                    .w(px(2.6))
                                    .h(px(3. + level * 15.))
                                    .rounded(px(3.))
                                    .bg(look.check)
                            }),
                        ))
                    })
                    .child(div().w(px(17.)).text_color(look.check).child(if selected {
                        "✓"
                    } else {
                        ""
                    }))
                    .into_any_element(),
                label,
                Some(selected),
                action,
            )
            .w_full()
            .min_h(px(ROW))
            .pl(px(13.))
            .pr(px(15.))
            .py(px(9.))
            .rounded(px(12.))
            .border_1()
            .shadow(Vec::new())
            .font_weight(FontWeight::NORMAL)
            .bg(if selected {
                look.selected
            } else {
                look.row.into()
            })
            .border_color(if selected {
                look.selected_border
            } else {
                look.row_border
            })
        };

        let dropdown =
            |id: &str, label: &str, kind: Menu, options: Vec<(String, String, bool, Action)>| {
                let open = host.menu == Some(kind);
                let current = options
                    .iter()
                    .find(|option| option.2)
                    .map_or(String::new(), |option| option.1.clone());
                let button = control(
                    id,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(current.clone())
                        .child(div().text_size(px(10.)).text_color(look.soft).child("⌄"))
                        .into_any_element(),
                    format!("{label}, {current}"),
                    None,
                    Action::Menu(Some(kind)),
                )
                .aria_expanded(open)
                .h(px(29.))
                .px(px(8.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .border_1()
                .border_color(look.row_border)
                .bg(look.quiet)
                .shadow(Vec::new())
                .font_weight(FontWeight::NORMAL)
                .text_size(px(12.5))
                .text_color(look.ink);
                let menu = open.then(|| {
                    let mut menu = div()
                        .id(gpui::SharedString::from(format!("{id}-menu")))
                        .scene_probe(&format!("{id}-menu"))
                        .role(Role::Menu)
                        .aria_label(label.to_owned())
                        .absolute()
                        .top(px(32.))
                        .right_0()
                        .min_w(px(180.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .p(px(4.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(look.border)
                        .bg(look.menu)
                        .shadow(vec![gpui::BoxShadow {
                            color: hex(0x0e0717, 0.45),
                            offset: gpui::point(px(0.), px(10.)),
                            blur_radius: px(24.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                        .occlude();
                    for (key, title, selected, action) in options {
                        menu = menu.child(
                            control(
                                &format!("{id}-{key}"),
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .w_full()
                                    .child(title.clone())
                                    .child(div().text_color(look.check).child(if selected {
                                        "✓"
                                    } else {
                                        ""
                                    }))
                                    .into_any_element(),
                                title,
                                Some(selected),
                                action,
                            )
                            .role(Role::MenuItem)
                            .h(px(28.))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .shadow(Vec::new())
                            .font_weight(FontWeight::NORMAL)
                            .bg(if selected {
                                look.selected
                            } else {
                                gpui::transparent_black().into()
                            })
                            .text_size(px(12.5))
                            .text_color(look.ink),
                        );
                    }
                    gpui::deferred(menu).with_priority(1)
                });
                div().relative().child(button).children(menu)
            };

        let mut body = div().flex().flex_col();
        match lab.tab {
            Tab::Voice => {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(7.))
                        .mb(px(12.))
                        .child(
                            text("Voice source".into(), 13., look.ink)
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(dropdown(
                                    "voice-lab-locale",
                                    "Language",
                                    Menu::Locale,
                                    Locale::ALL
                                        .into_iter()
                                        .map(|locale| {
                                            (
                                                locale.tag().into(),
                                                locale.label().into(),
                                                lab.draft.locale == locale,
                                                Action::Locale(locale),
                                            )
                                        })
                                        .collect(),
                                ))
                                .child(dropdown(
                                    "voice-lab-source",
                                    "Voice source",
                                    Menu::Source,
                                    Source::available(configured_cloud)
                                        .into_iter()
                                        .map(|source| {
                                            (
                                                format!("{source:?}").to_lowercase(),
                                                source.label().into(),
                                                lab.draft.source == source,
                                                Action::Source(source),
                                            )
                                        })
                                        .collect(),
                                )),
                        ),
                );
                let mut list = div()
                    .id("voice-lab-voices")
                    .role(Role::List)
                    .aria_label("Voices")
                    .flex()
                    .flex_col()
                    .gap(px(ROW_GAP))
                    .max_h(px(VISIBLE_ROWS * ROW + (VISIBLE_ROWS - 1.) * ROW_GAP))
                    .overflow_y_scroll()
                    .track_scroll(&host.voices);
                let selected_voice = lab.draft.voice();
                let rows = host.voice_rows();
                let empty = rows.is_empty();
                host.reveal_selected();
                for (index, (id, title, note)) in rows.into_iter().enumerate() {
                    let selected = selected_voice == Some(id.as_str());
                    let live = selected && playing && !bars.is_empty();
                    let sign = if live {
                        Some(&bars)
                    } else {
                        host.heard(&id, lab.draft.persona, lab.draft.locale)
                    }
                    .map(|bars| {
                        bars.chunks(model::BARS / 12)
                            .map(|chunk| chunk.iter().copied().fold(0., f32::max))
                            .collect()
                    });
                    list = list.child(row(
                        format!("voice-lab-voice-{index}"),
                        title,
                        note,
                        selected,
                        Action::Voice(id),
                        sign,
                    ));
                }
                body = body.child(div().scene_probe("voice-lab-voices").child(list));
                let note = match lab.draft.source {
                    Source::Device if empty => format!("No {} voice is installed on this Mac. Add one in System Settings › Accessibility › Spoken Content, then reopen Voice & audio.", lab.draft.locale.label()),
                    Source::Device => "Mac voices play samples and speak Live control replies on this device without opening a cloud route. Session voice chat keeps its configured cloud provider.".into(),
                    Source::GeminiLive | Source::OpenaiRealtime if !voice_ready => {
                        voice_issue.clone()
                    }
                    Source::GeminiLive | Source::OpenaiRealtime => format!(
                        "{} Voices follow the provider’s documented list for {}.",
                        lab.draft.destination("the connected machine").disclosure(),
                        ycoding_schema::voice::route(lab.draft.chat.provider()).model
                    ),
                };
                body = body.child(
                    div()
                        .scene_probe("voice-lab-source-note")
                        .mt(px(10.))
                        .text_size(px(11.7))
                        .line_height(px(17.))
                        .text_color(look.soft)
                        .child(note),
                );
                if let Some(cloud) = lab.draft.source.cloud() {
                    let profile_label = configured_profile
                        .as_deref()
                        .unwrap_or("Not set")
                        .to_owned();
                    let directory_note = if voice_ready {
                        format!("{} API key from ycoding.json · read-only", cloud.label())
                    } else {
                        voice_issue.clone()
                    };
                    let key = configured_profile
                        .clone()
                        .unwrap_or_else(|| "the configured profile".into());
                    let company = match cloud {
                        Cloud::GeminiLive => "Google",
                        Cloud::OpenaiRealtime => "OpenAI",
                    };
                    let live = lab.draft.live_cloud;
                    let switch_body = div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    text(
                                        format!(
                                            "Speak Live control summaries with {}",
                                            cloud.label()
                                        ),
                                        13.,
                                        look.ink,
                                    )
                                    .font_weight(FontWeight::MEDIUM),
                                )
                                .child(
                                    text(
                                        if !voice_ready {
                                            voice_issue.clone()
                                        } else if live {
                                            format!("Each task summary goes to {company} with {key} and may be billed. No screen, microphone or history is sent.")
                                        } else {
                                            "Off: Live control summaries are spoken with this Mac’s voice and never sent to a provider for speech.".into()
                                        },
                                        11.7,
                                        look.soft,
                                    )
                                    .mt(px(2.)),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(34.))
                                .h(px(20.))
                                .p(px(2.))
                                .flex()
                                .when(live && voice_ready, |track| track.justify_end())
                                .rounded_full()
                                .bg(if live && voice_ready {
                                    look.check
                                } else {
                                    look.divider
                                })
                                .child(div().size(px(16.)).rounded_full().bg(look.ink)),
                        )
                        .into_any_element();
                    let switch_label =
                        format!("Speak Live control summaries with {}", cloud.label());
                    let live_switch = if voice_ready {
                        control(
                            "voice-lab-live-cloud",
                            switch_body,
                            switch_label,
                            Some(live),
                            Action::LiveCloud(!live),
                        )
                    } else {
                        gpui_view::disabled_button(
                            "voice-lab-live-cloud".into(),
                            "",
                            format!("{switch_label}: {voice_issue}"),
                        )
                        .child(switch_body)
                        .opacity(0.5)
                        .tooltip(super::icons::hint(&voice_issue, palette))
                    };
                    body = body
                        .child(
                            div()
                                .scene_probe("voice-lab-key")
                                .mt(px(14.))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.))
                                .child(
                                    div()
                                        .min_w_0()
                                        .child(
                                            text("API key".into(), 13., look.ink)
                                                .font_weight(FontWeight::MEDIUM),
                                        )
                                        .child(
                                            text(directory_note, 11.7, look.soft)
                                                .id("voice-lab-key-note")
                                                .scene_probe("voice-lab-key-note"),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("voice-lab-profile")
                                        .scene_probe("voice-lab-profile")
                                        .h(px(29.))
                                        .px(px(10.))
                                        .flex()
                                        .items_center()
                                        .rounded(px(8.))
                                        .border_1()
                                        .border_color(look.row_border)
                                        .bg(look.quiet)
                                        .text_size(px(12.5))
                                        .text_color(if voice_ready { look.ink } else { look.soft })
                                        .when(!voice_ready, |badge| {
                                            badge
                                                .opacity(0.7)
                                                .tooltip(super::icons::hint(&voice_issue, palette))
                                        })
                                        .child(profile_label),
                                ),
                        )
                        .child(
                            live_switch
                                .role(Role::Switch)
                                .mt(px(12.))
                                .w_full()
                                .px(px(13.))
                                .py(px(10.))
                                .rounded(px(12.))
                                .border_1()
                                .border_color(look.row_border)
                                .shadow(Vec::new())
                                .font_weight(FontWeight::NORMAL)
                                .bg(if live && voice_ready {
                                    look.selected
                                } else {
                                    look.quiet.into()
                                })
                                .text_color(look.ink),
                        );
                }
            }
            Tab::Persona => {
                body = body.child(
                    div()
                        .mb(px(12.))
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .text_color(look.soft)
                        .child("Choose how YCoding replies. Hear the same task in three styles."),
                );
                let mut list = div().flex().flex_col().gap(px(6.));
                for persona in Persona::ALL {
                    list = list.child(
                        row(
                            format!("voice-lab-persona-{}", persona.label().to_lowercase()),
                            persona.label().into(),
                            persona.summary().into(),
                            lab.draft.persona == persona,
                            Action::Persona(persona),
                            None,
                        )
                        .min_h(px(71.)),
                    );
                }
                body = body.child(list).child(
                    div()
                        .mt(px(10.))
                        .text_size(px(11.7))
                        .line_height(px(17.))
                        .text_color(look.soft)
                        .child("Persona changes the wording and pace of a reply. Your coding model and permissions stay the same."),
                );
            }
            Tab::Sounds => {
                body = body.child(
                    div()
                        .mb(px(12.))
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .text_color(look.soft)
                        .child("Pick a sound for Live control, then try each cue below."),
                );
                let mut list = div().flex().flex_col().gap(px(6.));
                for cue in Cue::ALL {
                    list = list.child(row(
                        format!("voice-lab-cue-{}", cue.label().to_lowercase()),
                        cue.label().into(),
                        cue.summary().into(),
                        lab.draft.cue == cue,
                        Action::Cue(cue),
                        None,
                    ));
                }
                let mut tries = div().mt(px(15.)).grid().grid_cols(3).gap(px(7.));
                for kind in CueKind::ALL {
                    let id = format!("voice-lab-try-{}", kind.label().to_lowercase());
                    tries = tries.child(if lab.draft.cue == Cue::Off {
                        gpui_view::disabled_button(
                            id,
                            kind.label(),
                            format!("Play {} cue", kind.label()),
                        )
                        .h(px(34.))
                        .opacity(0.45)
                    } else {
                        control(
                            &id,
                            div()
                                .child(format!("▶  {}", kind.label()))
                                .into_any_element(),
                            format!("Play {} cue", kind.label()),
                            None,
                            Action::Try(kind),
                        )
                        .h(px(34.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.))
                        .bg(look.quiet)
                        .text_size(px(12.))
                        .text_color(look.ink)
                    });
                }
                body = body.child(list).child(tries).child(
                    div()
                        .mt(px(10.))
                        .text_size(px(11.7))
                        .line_height(px(17.))
                        .text_color(look.soft)
                        .child("Turning off cues keeps spoken replies on."),
                );
            }
        }
        let speed = (lab.tab != Tab::Sounds && lab.draft.speed_supported()).then(|| {
            let value = lab.draft.speed;
            let mut track = div()
                .flex_1()
                .min_w_0()
                .h(px(18.))
                .flex()
                .items_center()
                .gap(px(2.));
            let steps = (model::Speed::MAX.hundredths() - model::Speed::MIN.hundredths()) / 5 + 1;
            let filled = (value.hundredths() - model::Speed::MIN.hundredths()) / 5;
            for step in 0..steps {
                track = track.child(
                    div()
                        .flex_1()
                        .h(px(if step == filled { 12. } else { 4. }))
                        .rounded(px(3.))
                        .bg(if step <= filled {
                            look.check
                        } else {
                            look.divider
                        }),
                );
            }
            let stepper = |id: &str, glyph: &str, label: &str, delta: i16, enabled: bool| {
                if enabled {
                    control(
                        id,
                        div().child(glyph.to_owned()).into_any_element(),
                        label.into(),
                        None,
                        Action::Speed(delta),
                    )
                } else {
                    gpui_view::disabled_button(id.into(), glyph, label.into())
                }
                .size(px(28.))
                .p_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .bg(look.quiet)
                .text_color(look.ink)
            };
            div()
                .id("voice-lab-speed")
                .scene_probe("voice-lab-speed")
                .role(Role::Group)
                .aria_label(format!("Speaking speed {}", value.label()))
                .flex()
                .items_center()
                .gap(px(if compact { 8. } else { 14. }))
                .pt(px(9.))
                .child(text("Speaking speed".into(), 13., look.ink).flex_none())
                .child(stepper(
                    "voice-lab-slower",
                    "−",
                    "Slower",
                    -1,
                    value != model::Speed::MIN,
                ))
                .child(track)
                .child(stepper(
                    "voice-lab-faster",
                    "+",
                    "Faster",
                    1,
                    value != model::Speed::MAX,
                ))
                .child(
                    div()
                        .scene_probe("voice-lab-speed-value")
                        .min_w(px(49.))
                        .flex()
                        .justify_center()
                        .rounded(px(6.))
                        .px(px(6.))
                        .py(px(4.))
                        .bg(look.quiet)
                        .text_size(px(12.))
                        .text_color(look.ink)
                        .child(value.label()),
                )
        });
        let content = div()
            .id("voice-lab-body")
            .scene_probe("voice-lab-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(inset))
            .pb(px(if compact { 13. } else { 16. }))
            .child(hero)
            .children(error)
            .children(disclosure)
            .child(tabs)
            .child(body)
            .children(speed);
        let footer = div()
            .scene_probe("voice-lab-footer")
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(if compact { 15. } else { inset }))
            .py(px(if compact { 14. } else { 15. }))
            .bg(look.footer)
            .border_t_1()
            .border_color(look.divider)
            .child(
                control(
                    "voice-lab-reset",
                    div().child("Reset defaults").into_any_element(),
                    "Reset defaults".into(),
                    None,
                    Action::Reset,
                )
                .pl_0()
                .text_size(px(12.5))
                .text_color(look.soft),
            )
            .child(
                div()
                    .flex()
                    .gap(px(if compact { 6. } else { 12. }))
                    .child(
                        control(
                            "voice-lab-cancel",
                            div().child("Cancel").into_any_element(),
                            "Cancel".into(),
                            None,
                            Action::Cancel,
                        )
                        .h(px(34.))
                        .px(px(13.))
                        .flex()
                        .items_center()
                        .rounded(px(9.))
                        .bg(look.quiet)
                        .text_color(look.ink),
                    )
                    .child(
                        control(
                            "voice-lab-save",
                            div().child("Save & try").into_any_element(),
                            "Save and try".into(),
                            None,
                            Action::Save,
                        )
                        .h(px(34.))
                        .px(px(13.))
                        .flex()
                        .items_center()
                        .rounded(px(9.))
                        .font_weight(FontWeight::MEDIUM)
                        .bg(look.primary)
                        .text_color(look.primary_ink),
                    ),
            );
        let sheet = div()
            .id("voice-lab")
            .scene_probe("voice-lab")
            .role(Role::Dialog)
            .aria_label("Voice & audio")
            .track_focus(&host.focus)
            .occlude()
            .flex()
            .flex_col()
            .w(px(width))
            .h(px(height.min(sheet_height(lab.tab))))
            .rounded(px(if compact { 16. } else { 22. }))
            .overflow_hidden()
            .bg(look.surface)
            .border_1()
            .border_color(look.border)
            .shadow(vec![gpui::BoxShadow {
                color: hex(0x11071b, 0.6),
                offset: gpui::point(px(0.), px(30.)),
                blur_radius: px(84.),
                spread_radius: px(0.),
                inset: false,
            }])
            .text_color(look.ink)
            .child(header)
            .child(content)
            .child(footer);
        Some(self.sheet_over_scrim(sheet, "voice-lab", send(Action::Cancel), animate, palette))
    }

    fn hero_labels(&self, host: &LabHost) -> (String, String) {
        let lab = &host.lab;
        let name = match lab.tab {
            Tab::Sounds => format!("{} · {}", lab.draft.cue.label(), CueKind::Listen.label()),
            Tab::Voice | Tab::Persona => {
                let voice = match lab.draft.source {
                    Source::Device => lab
                        .draft
                        .device_voice
                        .as_ref()
                        .and_then(|id| host.devices.iter().find(|voice| &voice.id == id))
                        .map_or("Choose a voice".into(), |voice| voice.name.clone()),
                    Source::GeminiLive | Source::OpenaiRealtime => {
                        lab.draft.voice().unwrap_or("Choose a voice").to_owned()
                    }
                };
                format!("{voice} · {}", lab.draft.persona.label())
            }
        };
        let state = match &lab.playback {
            Playback::Preparing { .. } => "Preparing…".into(),
            Playback::Playing {
                position, duration, ..
            } => format!(
                "0:{:02} / 0:{:02}",
                position.floor() as u64,
                duration.ceil().max(1.) as u64
            ),
            Playback::Idle => match lab.draft.source {
                Source::Device if lab.draft.device_voice.is_none() => "No voice".into(),
                Source::Device => "On this Mac".into(),
                Source::GeminiLive | Source::OpenaiRealtime => {
                    format!("{} · may bill", lab.draft.source.label())
                }
            },
        };
        (name, state)
    }
}

fn stop_glyph(size: f32, color: Hsla) -> Div {
    div().size(px(size)).rounded(px(size * 0.18)).bg(color)
}

fn tab_glyph(tab: Tab, color: Hsla) -> Div {
    match tab {
        Tab::Voice => div()
            .flex()
            .items_center()
            .gap(px(1.6))
            .h(px(16.))
            .children(
                [5., 10., 14., 8., 4.]
                    .map(|height| div().w(px(1.6)).h(px(height)).rounded(px(1.)).bg(color)),
            ),
        Tab::Persona => div()
            .w(px(16.))
            .h(px(16.))
            .flex()
            .flex_col()
            .child(
                div()
                    .w(px(15.))
                    .h(px(11.))
                    .mt(px(1.))
                    .rounded(px(2.5))
                    .border(px(1.4))
                    .border_color(color),
            )
            .child(div().ml(px(3.)).w(px(1.4)).h(px(3.)).bg(color)),
        Tab::Sounds => div()
            .w(px(16.))
            .h(px(16.))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .mt(px(1.5))
                    .w(px(10.))
                    .h(px(9.))
                    .rounded_t(px(5.))
                    .border(px(1.4))
                    .border_b_0()
                    .border_color(color),
            )
            .child(div().w(px(14.)).h(px(1.4)).bg(color))
            .child(
                div()
                    .mt(px(1.))
                    .w(px(4.))
                    .h(px(1.4))
                    .rounded(px(1.))
                    .bg(color),
            ),
    }
}

fn wave_icon(color: Hsla) -> Div {
    div().flex().items_center().gap(px(2.)).h(px(23.)).children(
        [8., 16., 22., 12., 6.]
            .map(|height| div().w(px(2.4)).h(px(height)).rounded(px(2.)).bg(color)),
    )
}
