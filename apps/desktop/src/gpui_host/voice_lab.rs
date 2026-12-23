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

fn disclosure_text(cloud: Cloud, profile: Option<&str>) -> String {
    let company = match cloud {
        Cloud::GeminiLive => "Google",
        Cloud::OpenaiRealtime => "OpenAI",
    };
    let account = profile.map_or_else(String::new, |name| {
        format!(" (API key profile \u{201c}{name}\u{201d})")
    });
    format!(
        "Hearing a {} voice sends only this sample line to {company} on your account{account} and may be billed. No Session content, screen or microphone is sent.",
        cloud.label()
    )
}

fn card_stays(page: Page, settings_page: usize, system_open: bool) -> bool {
    page == Page::Settings && settings_page == 56 && !system_open
}

struct PendingDisclosure {
    revision: u64,
    route: model::VoiceRoute,
    audition: Audition,
}

fn cloud_source_issue(
    source: Source,
    voice_ready: bool,
    configured_cloud: Option<Cloud>,
    voice_issue: &str,
) -> Option<String> {
    let requested = source.cloud()?;
    if !voice_ready {
        return Some(voice_issue.to_owned());
    }
    match configured_cloud {
        Some(active) if active == requested => None,
        Some(active) => Some(format!(
            "This machine is configured for {}. Switch to {} or update voice.provider in ycoding.json to preview {}.",
            active.label(),
            active.label(),
            requested.label()
        )),
        None => Some(voice_issue.to_owned()),
    }
}

fn refuse_while_busy(lab: &mut Lab, disclosure: &mut Option<PendingDisclosure>, generation: u64) {
    *disclosure = None;
    if lab.finished(generation, Some(BUSY_NOTICE.into())) {
        lab.error_kind = Some(model::ErrorKind::Busy);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum VoiceScreen {
    GeminiLive,
    OpenaiRealtime,
    PersonaAndSounds,
    VoiceBusy,
    VoiceConversation,
}

impl VoiceScreen {
    pub(super) fn from_id(id: usize) -> Option<Self> {
        match id {
            28 => Some(Self::GeminiLive),
            29 => Some(Self::OpenaiRealtime),
            30 => Some(Self::PersonaAndSounds),
            46 => Some(Self::VoiceBusy),
            112 => Some(Self::VoiceConversation),
            _ => None,
        }
    }

    pub(super) fn initial_tab(self) -> Tab {
        match self {
            Self::PersonaAndSounds => Tab::Persona,
            Self::GeminiLive | Self::OpenaiRealtime | Self::VoiceBusy | Self::VoiceConversation => {
                Tab::Voice
            }
        }
    }

    pub(super) fn provider_focus(self) -> Option<Cloud> {
        match self {
            Self::GeminiLive => Some(Cloud::GeminiLive),
            Self::OpenaiRealtime => Some(Cloud::OpenaiRealtime),
            Self::PersonaAndSounds | Self::VoiceBusy | Self::VoiceConversation => None,
        }
    }

    pub(super) fn source(self) -> Option<Source> {
        self.provider_focus().map(Source::for_cloud)
    }

    pub(super) fn breadcrumb(self) -> &'static str {
        match self {
            Self::GeminiLive | Self::OpenaiRealtime | Self::PersonaAndSounds => "Voice & audio",
            Self::VoiceBusy => "Recovery",
            Self::VoiceConversation => "Audio & access",
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::GeminiLive => "Gemini Live",
            Self::OpenaiRealtime => "OpenAI Realtime",
            Self::PersonaAndSounds => "Persona & sounds",
            Self::VoiceBusy => "Voice busy",
            Self::VoiceConversation => "Voice conversation",
        }
    }

    fn apply_to_lab(self, lab: &mut Lab) {
        if lab.playing().is_some() {
            lab.interrupt();
        }
        lab.tab = self.initial_tab();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecoveryAction {
    None,
    RetryAudition,
    RestartConversation,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RecoveryView {
    active_kind: Option<model::ErrorKind>,
    message: Option<String>,
    action: RecoveryAction,
    from_conversation: bool,
}

fn wave_heights(levels: &[f32]) -> Vec<f32> {
    levels
        .iter()
        .map(|level| 3. + level.clamp(0., 1.) * 29.)
        .collect()
}

fn recovery_wave(levels: &[f32], ink: Hsla) -> gpui::Stateful<Div> {
    let wave = div()
        .id("voice-lab-recovery-wave")
        .scene_probe("voice-lab-recovery-wave")
        .mt(px(8.))
        .h(px(32.))
        .flex()
        .items_center()
        .gap(px(2.))
        .overflow_hidden();
    if levels.is_empty() {
        return wave
            .role(Role::Image)
            .aria_label("No audio was received")
            .child(div().w_full().h(px(1.)).bg(ink));
    }
    wave.children(wave_heights(levels).into_iter().map(|height| {
        div()
            .flex_1()
            .min_w_0()
            .rounded(px(7.))
            .h(px(height))
            .bg(ink)
    }))
}

fn recovery_snapshot(
    lab: &Lab,
    voice_state: Option<&crate::voice::State>,
    can_restart_conversation: bool,
) -> RecoveryView {
    if let Some(message) = &lab.error {
        let kind = lab
            .error_kind
            .unwrap_or_else(|| model::ErrorKind::classify(message));
        let action = if lab.has_retryable_audition() {
            RecoveryAction::RetryAudition
        } else {
            RecoveryAction::None
        };
        return RecoveryView {
            active_kind: Some(kind),
            message: Some(message.clone()),
            action,
            from_conversation: false,
        };
    }
    if let Some(crate::voice::State::Failed(message)) = voice_state {
        let kind = model::ErrorKind::classify(message);
        let action = if can_restart_conversation {
            RecoveryAction::RestartConversation
        } else {
            RecoveryAction::None
        };
        return RecoveryView {
            active_kind: Some(kind),
            message: Some(message.clone()),
            action,
            from_conversation: true,
        };
    }
    RecoveryView {
        active_kind: None,
        message: None,
        action: RecoveryAction::None,
        from_conversation: false,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ConversationView {
    status: String,
    is_error: bool,
    moving: bool,
    note: &'static str,
}

fn conversation_status(
    state: Option<&crate::voice::State>,
    stopping: bool,
    has_scope: bool,
) -> ConversationView {
    use crate::voice::State as VoiceState;
    if stopping {
        return ConversationView {
            status: "Ending voice chat…".into(),
            is_error: false,
            moving: false,
            note: "Microphone follows your active Session and permission grant.",
        };
    }
    let idle_note = if has_scope {
        "Microphone follows your active Session and permission grant."
    } else {
        "Open a session to start voice chat. Your text draft is preserved."
    };
    match state {
        Some(VoiceState::Connecting) => ConversationView {
            status: "Connecting…".into(),
            is_error: false,
            moving: false,
            note: "Microphone follows your active Session and permission grant.",
        },
        Some(VoiceState::Listening) => ConversationView {
            status: "Listening…".into(),
            is_error: false,
            moving: true,
            note: "Microphone follows your active Session and permission grant.",
        },
        Some(VoiceState::Speaking) => ConversationView {
            status: "Speaking…".into(),
            is_error: false,
            moving: true,
            note: "Microphone follows your active Session and permission grant.",
        },
        Some(VoiceState::Muted) => ConversationView {
            status: "Muted".into(),
            is_error: false,
            moving: false,
            note: "Microphone follows your active Session and permission grant.",
        },
        Some(VoiceState::Failed(message)) => ConversationView {
            status: message.clone(),
            is_error: true,
            moving: false,
            note: "Voice route is unavailable. Your text draft is preserved.",
        },
        Some(VoiceState::Ended) => ConversationView {
            status: "Conversation ended".into(),
            is_error: false,
            moving: false,
            note: idle_note,
        },
        None => ConversationView {
            status: "Voice chat is off".into(),
            is_error: false,
            moving: false,
            note: idle_note,
        },
    }
}

#[derive(Clone)]
pub(super) enum Action {
    Open,
    Screen(Option<VoiceScreen>),
    UseText,
    Tab(Tab),
    Source(Source),
    Account(crate::meeting::VoiceRouteChoice),
    Locale(Locale),
    Voice(String),
    PreviewVoice(String),
    Persona(Persona),
    Cue(Cue),
    Try(CueKind),
    Speed(i16),
    LiveCloud(bool),
    Menu(Option<Menu>),
    Integrations,
    Preview,
    Retry,
    AllowCloud,
    Reset,
    Cancel,
    Save,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Menu {
    Account,
    Source,
    Locale,
    More,
}

const HEARD: usize = 32;

fn sheet_height(tab: Tab) -> f32 {
    match tab {
        Tab::Voice => 624.,
        Tab::Persona => 655.,
        Tab::Sounds => 627.,
    }
}

fn sheet_height_for(screen: Option<VoiceScreen>, tab: Tab) -> f32 {
    match screen {
        Some(VoiceScreen::VoiceConversation) => 520.,
        Some(VoiceScreen::VoiceBusy) => 660.,
        Some(
            VoiceScreen::GeminiLive | VoiceScreen::OpenaiRealtime | VoiceScreen::PersonaAndSounds,
        ) => 690.,
        None => sheet_height(tab),
    }
}
const PAGE_WIDTH: f32 = 1044.;
const WIDE_PAGE: f32 = 900.;

fn is_page(screen: Option<VoiceScreen>) -> bool {
    !matches!(
        screen,
        Some(VoiceScreen::VoiceBusy | VoiceScreen::VoiceConversation)
    )
}

fn sections(screen: Option<VoiceScreen>, width: f32, tab: Tab) -> Vec<Tab> {
    if is_page(screen) && width >= WIDE_PAGE {
        Tab::ALL.to_vec()
    } else {
        vec![tab]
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
        ended: bool,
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
            Self::Cloud {
                audition,
                levels,
                ended,
            } => {
                if *ended {
                    return Step::Ended;
                }
                let mut latest = None;
                let mut saw_end = false;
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
                        Ok(AuditionEvent::Ended) => {
                            saw_end = true;
                            break;
                        }
                        Ok(AuditionEvent::Failed(error)) => return Step::Failed(error),
                        Err(async_channel::TryRecvError::Empty) => break,
                        Err(async_channel::TryRecvError::Closed) => {
                            return Step::Failed("Voice preview disconnected. Try again.".into());
                        }
                    }
                }
                match latest {
                    Some((played, received, level)) => {
                        *ended = saw_end;
                        Step::Progress {
                            bars: model::resample(levels),
                            duration: received as f64 / CLOUD_RATE,
                            position: played as f64 / CLOUD_RATE,
                            level,
                        }
                    }
                    None if saw_end => Step::Ended,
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
    pub(super) screen: Option<VoiceScreen>,
    devices: Vec<DeviceVoice>,
    job: Option<(u64, Job)>,
    pump: Option<gpui::Task<()>>,
    disclosure: Option<PendingDisclosure>,
    allowed: Vec<(u64, model::VoiceRoute)>,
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
    card: bool,
    bars: Vec<f32>,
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
            host.heard.clear();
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

    pub(super) fn open_voice_screen(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let Some(screen) = VoiceScreen::from_id(id) else {
            return;
        };
        let target = screen.source();
        if let Some(host) = self.voice.lab.as_mut() {
            host.stop();
            host.disclosure = None;
            if let Some(source) = target
                && host.lab.draft.source != source
            {
                host.lab.choose_source(source);
            }
            host.screen = Some(screen);
            host.menu = None;
            host.reveal.set(true);
            screen.apply_to_lab(&mut host.lab);
            window.focus(&host.focus, cx);
            cx.notify();
            return;
        }
        self.stop_auditions();
        let mut lab = Lab::new(self.voice.prefs.clone());
        if lab.draft.source.cloud().is_some()
            && let Some(route) = self
                .voice_capabilities()
                .and_then(|caps| lab.draft.resolve_route(caps))
        {
            lab.draft.bind_route(&route);
        }
        if let Some(source) = target
            && lab.draft.source != source
        {
            lab.choose_source(source);
        }
        screen.apply_to_lab(&mut lab);
        let host = LabHost {
            lab,
            screen: Some(screen),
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
        cx.notify();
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
        if matches!(action, Action::UseText | Action::Screen(None))
            && self
                .voice
                .lab
                .as_ref()
                .is_some_and(|host| host.screen == Some(VoiceScreen::VoiceConversation))
        {
            self.voice.gate = None;
            self.voice.close();
        }
        if let Action::UseText = action {
            self.close_voice_lab(window, cx);
            window.focus(&self.composer.focus_handle(cx), cx);
            return;
        }
        if let Action::Open = action {
            if self.voice.lab.is_none() {
                self.voice.saved = None;
                self.stop_auditions();
                let mut lab = Lab::new(self.voice.prefs.clone());
                let caps = self.voice_capabilities();
                if lab.draft.source.cloud().is_some()
                    && let Some(route) = caps.and_then(|caps| lab.draft.resolve_route(caps))
                {
                    lab.draft.bind_route(&route);
                }
                let host = LabHost {
                    lab,
                    screen: None,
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
        let caps = self.voice_capabilities().cloned();
        let allow_revision = self.state.connection.revision();
        let allow_caps = self
            .voice
            .lab
            .as_ref()
            .and_then(|host| host.lab.draft.resolve_route(caps.as_ref()?));
        let configured_cloud = allow_caps.as_ref().map(|route| route.cloud);
        let voice_ready = allow_caps.is_some();
        let voice_issue = if !voice_ready && self.voice_ready() {
            "Choose an available account in Voice & audio.".to_owned()
        } else {
            self.voice_setup_issue().to_owned()
        };
        let Some(host) = self.voice.lab.as_mut() else {
            return;
        };
        if !matches!(
            action,
            Action::Menu(_) | Action::AllowCloud | Action::Cancel
        ) {
            host.disclosure = None;
        }
        let effect = match action {
            Action::Open | Action::Integrations | Action::UseText => Effect::None,
            Action::Screen(screen) => {
                host.stop();
                host.lab.interrupt();
                host.screen = screen;
                host.menu = None;
                host.reveal.set(true);
                if let Some(screen) = screen {
                    screen.apply_to_lab(&mut host.lab);
                } else {
                    host.lab.tab = Tab::Voice;
                }
                Effect::None
            }
            Action::Tab(tab) => {
                if host.screen == Some(VoiceScreen::VoiceConversation)
                    || (host.screen == Some(VoiceScreen::VoiceBusy) && tab != Tab::Voice)
                {
                    host.screen = None;
                }
                host.reveal.set(true);
                host.lab.choose_tab(tab)
            }
            Action::Account(choice) => {
                host.menu = None;
                let valid = caps
                    .as_ref()
                    .and_then(|caps| caps.voice_routes.as_ref())
                    .is_some_and(|routes| routes.choices.contains(&choice));
                if !valid
                    || !host
                        .lab
                        .draft
                        .source
                        .cloud()
                        .is_some_and(|cloud| cloud.integration() == choice.provider)
                {
                    return;
                }
                host.lab.draft.set_route_token(Some(choice.token));
                host.heard.clear();
                host.lab.interrupt()
            }
            Action::Source(source) => {
                if !Source::offered(caps.as_ref()).contains(&source) {
                    return;
                }
                host.disclosure = None;
                host.menu = None;
                host.reveal.set(true);
                if matches!(
                    host.screen,
                    Some(VoiceScreen::GeminiLive | VoiceScreen::OpenaiRealtime)
                ) {
                    host.screen = match source {
                        Source::GeminiLive => Some(VoiceScreen::GeminiLive),
                        Source::OpenaiRealtime => Some(VoiceScreen::OpenaiRealtime),
                        Source::Device => None,
                    };
                }
                let effect = host.lab.choose_source(source);
                if source.cloud().is_some()
                    && let Some(route) = caps
                        .as_ref()
                        .and_then(|caps| host.lab.draft.resolve_route(caps))
                {
                    host.lab.draft.bind_route(&route);
                }
                effect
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
            Action::Voice(voice) => {
                host.lab.interrupt();
                host.stop();
                host.lab.select_voice(&voice)
            }
            Action::PreviewVoice(voice) => {
                if let Some(issue) = cloud_source_issue(
                    host.lab.draft.source,
                    voice_ready,
                    configured_cloud,
                    &voice_issue,
                ) {
                    self.notice = Some(issue);
                    Effect::None
                } else {
                    host.lab.preview_voice(&voice)
                }
            }
            Action::Retry => {
                if host.lab.last_audition_is_cloud()
                    && let Some(issue) = cloud_source_issue(
                        host.lab.draft.source,
                        voice_ready,
                        configured_cloud,
                        &voice_issue,
                    )
                {
                    self.notice = Some(issue);
                    Effect::None
                } else {
                    host.lab.retry()
                }
            }
            Action::Persona(persona) => host.lab.choose_persona(persona),
            Action::Cue(cue) => host.lab.choose_cue(cue),
            Action::Try(kind) => host.lab.play_cue(kind),
            Action::Speed(steps) => host.lab.step_speed(steps),
            Action::LiveCloud(enabled) => {
                if !voice_ready {
                    self.notice = Some(voice_issue);
                    Effect::None
                } else {
                    host.lab.choose_live_cloud(enabled)
                }
            }
            Action::Preview => {
                if host.lab.playing().is_some() {
                    host.lab.toggle_preview()
                } else if host.lab.tab != Tab::Sounds
                    && let Some(issue) = cloud_source_issue(
                        host.lab.draft.source,
                        voice_ready,
                        configured_cloud,
                        &voice_issue,
                    )
                {
                    self.notice = Some(issue);
                    Effect::None
                } else {
                    host.lab.toggle_preview()
                }
            }
            Action::AllowCloud => {
                if let Some(disclosed) = host.disclosure.take()
                    && let Some(route) = allow_caps
                    && let Some(revision) = allow_revision
                    && disclosed.revision == revision
                    && disclosed.route == route
                {
                    let key = (revision, route);
                    if !host.allowed.contains(&key) {
                        host.allowed.push(key);
                    }
                    host.lab.replay_audition(disclosed.audition)
                } else {
                    Effect::None
                }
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
                if host.screen == Some(VoiceScreen::VoiceConversation) {
                    self.voice.gate = None;
                }
                host.lab.cancel();
                self.close_voice_lab(window, cx);
                return;
            }
            Action::Save => {
                if host.lab.draft.source.cloud().is_some() {
                    if let Some(route) = allow_caps {
                        if host.lab.draft.source.cloud() != Some(route.cloud) {
                            host.lab.error =
                                Some("Choose the configured provider before saving.".into());
                            host.lab.error_kind = Some(model::ErrorKind::Profile);
                            cx.notify();
                            return;
                        }
                        host.lab.draft.bind_route(&route);
                    } else if caps
                        .as_ref()
                        .is_some_and(|caps| caps.voice_routes.is_some())
                        || host.lab.draft.route_token.is_some()
                    {
                        host.lab.interrupt();
                        host.stop();
                        host.lab.error = Some(voice_issue);
                        host.lab.error_kind = Some(model::ErrorKind::Profile);
                        cx.notify();
                        return;
                    }
                }
                host.lab.save()
            }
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
                let consent_key = self.state.connection.revision().zip(
                    self.voice_capabilities()
                        .and_then(|caps| prefs.resolve_route(caps)),
                );
                let allowed = self.voice.lab.as_ref().is_some_and(|host| {
                    consent_key
                        .as_ref()
                        .is_some_and(|key| host.allowed.contains(key))
                });
                let saved = prefs.save(&self.voice_preference_path());
                self.voice.prefs = prefs;
                super::voice::use_output(&self.voice.prefs);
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
            card: false,
            bars: Vec::new(),
            _pump: pump,
        });
    }

    pub(super) fn voice_card_bars(&self) -> Option<&[f32]> {
        self.voice
            .tryout
            .as_ref()
            .filter(|tryout| tryout.card)
            .map(|tryout| tryout.bars.as_slice())
    }

    pub(super) fn stop_voice_card(&mut self, cx: &mut Context<Root>) {
        if self.voice_card_bars().is_some() {
            self.voice.tryout = None;
            cx.notify();
        }
    }

    pub(super) fn play_voice_card(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        if self.voice_card_bars().is_some() {
            return;
        }
        if self.live_holds_voice() || self.voice.open() {
            self.show_saved(BUSY_NOTICE.into(), window, cx);
            return;
        }
        let Some(audition) = Lab::new(self.voice.prefs.clone()).current() else {
            return;
        };
        let Audition::Voice { source, text, .. } = &audition else {
            return;
        };
        let text = *text;
        let route = source.cloud().and_then(|cloud| {
            let caps = self
                .voice_capabilities()
                .filter(|caps| caps.voice_ready())?;
            self.voice
                .prefs
                .resolve_route(caps)
                .filter(|route| route.cloud == cloud)
        });
        let mut allowed = false;
        if let Some(route) = route
            && let Some(revision) = self.state.connection.revision()
        {
            let detail = disclosure_text(route.cloud, route.label.as_deref());
            let key = (revision, route);
            if !self.voice.card_allowed.contains(&key) {
                self.prompt(
                    "Allow cloud preview",
                    &detail,
                    &["Cancel", "Allow"],
                    window,
                    cx,
                    move |desktop, window, cx| {
                        desktop.voice.card_allowed.push(key);
                        desktop.play_voice_card(window, cx);
                    },
                );
                return;
            }
            allowed = true;
        }
        self.stop_auditions();
        let job = match self.audition_job(&audition, allowed, cx) {
            Ok(job) => job,
            Err(reason) => {
                let message =
                    reason.unwrap_or_else(|| "This voice cannot be played here.".to_owned());
                self.show_saved(message, window, cx);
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
            pill: false,
            started: std::time::Instant::now(),
            preparing: false,
            card: true,
            bars: Vec::new(),
            _pump: pump,
        });
        cx.notify();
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
        let (pill, text, card) = (tryout.pill, tryout.text, tryout.card);
        if card && !card_stays(self.state.page, self.settings_page, self.system.is_some()) {
            self.voice.tryout = None;
            cx.notify();
            return false;
        }
        let (phase, level, more) = match tryout.job.step() {
            Step::Pending if pill && !tryout.preparing && tryout.started.elapsed() >= PREPARING => {
                tryout.preparing = true;
                ("preparing", None, true)
            }
            Step::Pending => return true,
            Step::Progress { bars, level, .. } => {
                tryout.bars = bars;
                (
                    "speaking",
                    Some(f64::from(level))
                        .filter(|level| level.is_finite())
                        .map(|level| level.clamp(0., 1.)),
                    true,
                )
            }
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
        if card {
            cx.notify();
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
            let Some(route) = self
                .voice
                .prefs
                .resolve_route(caps)
                .filter(|route| route.cloud == cloud)
            else {
                return Err(Some(
                    "The voice account changed. Choose an available account in Voice & audio."
                        .into(),
                ));
            };
            if !allowed {
                return Err(Some(format!(
                    "Allow the {} preview in Voice & audio to hear it.",
                    cloud.label()
                )));
            }
            let Some(scope) = self.voice_scope() else {
                let Some(revision) = self.state.connection.revision() else {
                    return Err(Some(format!(
                        "Connect to a machine to hear {} voices.",
                        cloud.label()
                    )));
                };
                let mut selection = audition.selection().ok_or(None)?;
                selection.bind(&route);
                return self
                    .application
                    .preview_voice_sessionless(revision, &selection)
                    .map(|audition| Job::Cloud {
                        audition,
                        levels: Vec::new(),
                        ended: false,
                    })
                    .map_err(Some);
            };
            let mut selection = audition.selection().ok_or(None)?;
            selection.bind(&route);
            return self
                .application
                .preview_voice(&scope, &selection)
                .map(|audition| Job::Cloud {
                    audition,
                    levels: Vec::new(),
                    ended: false,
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
        let revision = self.state.connection.revision();
        let ready_caps = self
            .voice
            .lab
            .as_ref()
            .and_then(|host| host.lab.draft.resolve_route(self.voice_capabilities()?));
        let setup_issue = if self.voice_ready() {
            "Choose an available account in Voice & audio.".to_owned()
        } else {
            self.voice_setup_issue().to_owned()
        };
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
                let Some(route) = ready_caps.as_ref().filter(|route| route.cloud == cloud) else {
                    host.lab.finished(generation, Some(setup_issue));
                    return;
                };
                let Some(revision) = revision else {
                    host.lab.finished(
                        generation,
                        Some(format!(
                            "Connect to a machine to hear {} voices. Your choice still saves for voice chat.",
                            cloud.label()
                        )),
                    );
                    return;
                };
                let consent_key = (revision, route.clone());
                if !host.allowed.contains(&consent_key) {
                    host.disclosure = Some(PendingDisclosure {
                        revision,
                        route: route.clone(),
                        audition: audition.clone(),
                    });
                    host.lab.finished(generation, None);
                    return;
                }
                let Some(mut selection) = audition.selection() else {
                    return;
                };
                selection.bind(route);
                let started = match scope {
                    Some(scope) => self.application.preview_voice(&scope, &selection),
                    None => self
                        .application
                        .preview_voice_sessionless(revision, &selection),
                };
                match started {
                    Ok(audition) => Job::Cloud {
                        audition,
                        levels: Vec::new(),
                        ended: false,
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
        let active_screen = host.screen;
        if active_screen == Some(VoiceScreen::VoiceConversation) {
            return Some(self.voice_conversation_sheet(host, palette, animate, window));
        }
        let lab = &host.lab;
        let viewport = window.viewport_size();
        if sections(active_screen, f32::from(viewport.width), lab.tab).len() > 1 {
            return Some(self.voice_page(host, palette, window));
        }
        let look = look(palette);
        let compact = f32::from(viewport.width) < 610.;
        let width = (f32::from(viewport.width) - if compact { 18. } else { 28. }).min(WIDTH);
        let height = f32::from(viewport.height) - if compact { 20. } else { 38. };
        let inset = if compact { 14. } else { 24. };
        let page = is_page(active_screen);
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

        let title_text = if page {
            "Voice & audio"
        } else {
            active_screen.map_or("Voice & audio", VoiceScreen::title)
        };
        let breadcrumb_text = active_screen.map_or("Settings", VoiceScreen::breadcrumb);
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
                            .child(text(breadcrumb_text.into(), 12., look.soft))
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
                            .child(title_text),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .when_some(
                        lab.draft.voice().filter(|_| page && !compact),
                        |side, voice| {
                            side.child(
                                text(format!("✓ {voice} selected"), 13., look.check)
                                    .id("voice-lab-selected")
                                    .role(Role::Status),
                            )
                        },
                    )
                    .child(
                        control(
                            "voice-lab-close",
                            div()
                                .child(if page { "← Back" } else { "✕" })
                                .into_any_element(),
                            "Close without saving".into(),
                            None,
                            Action::Cancel,
                        )
                        .h(px(28.))
                        .min_w(px(28.))
                        .px(px(if page { 10. } else { 0. }))
                        .py_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .text_color(look.ink)
                        .bg(look.quiet),
                    ),
            );

        let playing = lab.playing().is_some();
        let current = lab.current();
        let caps = self.voice_capabilities();
        let offered = Source::offered(caps);
        let selected_route = caps.and_then(|caps| lab.draft.resolve_route(caps));
        let voice_ready = selected_route.is_some();
        let voice_issue = if !voice_ready && self.voice_ready() {
            "Choose an available account in Voice & audio.".to_owned()
        } else {
            self.voice_setup_issue().to_owned()
        };
        let configured_cloud = selected_route.as_ref().map(|route| route.cloud);
        let configured_profile = selected_route
            .as_ref()
            .and_then(|route| route.label.clone());
        let cloud_blocked_issue = (lab.tab != Tab::Sounds)
            .then(|| {
                cloud_source_issue(
                    lab.draft.source,
                    voice_ready,
                    configured_cloud,
                    &voice_issue,
                )
            })
            .flatten();
        let cloud_blocked = cloud_blocked_issue.is_some();
        let cloud_block_text = cloud_blocked_issue.as_deref().unwrap_or(&voice_issue);
        let disabled = !playing && (current.is_none() || cloud_blocked);
        let (name, state) = self.hero_labels(host);
        let played = lab.played_bars();
        let (elapsed_secs, total_secs, progress_ratio) = lab.playback_progress();
        let fmt_time = |seconds: f64| {
            let safe = seconds.max(0.).floor() as u64;
            format!("{}:{:02}", safe / 60, safe % 60)
        };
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
            .h(px(if compact { 26. } else { 32. }))
            .flex()
            .items_center()
            .gap(px(if compact { 1. } else { 2. }))
            .my(px(2.))
            .overflow_hidden();
        for index in 0..model::BARS {
            let level = bars.get(index).copied().unwrap_or(0.);
            let past = index < played;
            wave = wave.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .rounded(px(7.))
                    .h(px(3. + level * if compact { 23. } else { 29. }))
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
        let wave = div()
            .flex()
            .flex_col()
            .child(
                div().relative().child(wave).child(
                    div()
                        .scene_probe("voice-lab-playhead")
                        .absolute()
                        .top(px(2.))
                        .bottom(px(2.))
                        .left(gpui::relative(progress_ratio))
                        .w(px(2.))
                        .rounded(px(2.))
                        .bg(look.ink),
                ),
            )
            .child(
                div()
                    .scene_probe("voice-lab-times")
                    .flex()
                    .justify_between()
                    .text_size(px(10.5))
                    .line_height(px(13.))
                    .text_color(look.soft)
                    .mb(px(2.))
                    .child(fmt_time(elapsed_secs))
                    .child(fmt_time(total_secs)),
            );
        let caption = match lab.playing().or(current.as_ref()) {
            Some(Audition::Voice { text, .. }) => (*text).to_owned(),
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
            .py(px(if compact { 10. } else { 12. }))
            .rounded(px(16.))
            .bg(look.hero)
            .border_1()
            .border_color(look.hero_border)
            .child(
                if disabled {
                    let play_label = if cloud_blocked {
                        format!("Play sample: {cloud_block_text}")
                    } else {
                        "Play sample".into()
                    };
                    gpui_view::disabled_button("voice-lab-play".into(), "▶", play_label)
                        .when(cloud_blocked, |button| {
                            button.tooltip(super::icons::hint(cloud_block_text, palette))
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
                                    .line_height(px(17.))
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
                            .line_height(px(17.))
                            .text_color(look.ink)
                            .child(caption),
                    ),
            );

        let error = (active_screen != Some(VoiceScreen::VoiceBusy))
            .then(|| lab.error.clone())
            .flatten()
            .map(|error| {
                let badge = lab
                    .error_kind
                    .map_or("Preview unavailable", model::ErrorKind::label);
                div()
                    .id("voice-lab-error")
                    .scene_probe("voice-lab-error")
                    .role(Role::Alert)
                    .mt(px(11.))
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(hex(0xffd7a1, 0.12))
                    .border_1()
                    .border_color(hex(0xffd7a1, 0.38))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(12.))
                    .text_color(look.warn)
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(badge),
                    )
                    .child(div().flex_1().min_w_0().child(error))
                    .child(if lab.has_retryable_audition() {
                        control(
                            "voice-lab-retry",
                            div().child("Retry").into_any_element(),
                            "Retry preview".into(),
                            None,
                            Action::Retry,
                        )
                        .h(px(28.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .bg(look.quiet)
                        .text_color(look.ink)
                        .text_size(px(12.))
                    } else {
                        gpui_view::disabled_button(
                            "voice-lab-retry".into(),
                            "Retry",
                            "Retry preview".into(),
                        )
                        .h(px(28.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .opacity(0.45)
                        .tooltip(super::icons::hint(
                            "No failed preview to retry yet.",
                            palette,
                        ))
                    })
            });
        let provider_focus_card = active_screen
            .and_then(VoiceScreen::provider_focus)
            .map(|target_cloud| {
                let target_source = match target_cloud {
                    Cloud::GeminiLive => Source::GeminiLive,
                    Cloud::OpenaiRealtime => Source::OpenaiRealtime,
                };
                let target_voice = match target_cloud {
                    Cloud::GeminiLive => &lab.draft.gemini_voice,
                    Cloud::OpenaiRealtime => &lab.draft.openai_voice,
                };
                let model_name = caps.and_then(|caps| caps.voice_routes.as_ref()).and_then(|routes| routes.choices.iter().find(|row| row.provider == target_cloud.integration() && selected_route.as_ref().is_some_and(|route| route.matches(row)))).map_or(ycoding_schema::voice::route(target_cloud.provider()).model, |row| row.model.as_str());
                let voice_count = target_cloud.voices().len();
                let runtime_match = configured_cloud == Some(target_cloud);
                let runtime_status = if runtime_match && voice_ready {
                    let profile = configured_profile
                        .as_deref()
                        .unwrap_or("configured profile");
                    format!("Ready on this runtime · {profile} · {model_name} · {voice_count} voices")
                } else if caps.is_some_and(|caps| caps.voice_routes.is_some()) && offered.contains(&target_source) {
                    format!("Choose a {} account · {voice_count} voices", target_cloud.label())
                } else if runtime_match {
                    voice_issue.clone()
                } else if let Some(other) = configured_cloud {
                    format!(
                        "Active runtime uses {}. {} catalog shown read-only ({voice_count} voices · {model_name}).",
                        other.label(),
                        target_cloud.label()
                    )
                } else {
                    format!(
                        "{} · {} catalog ({voice_count} voices · {model_name}).",
                        voice_issue,
                        target_cloud.label()
                    )
                };
                let can_switch = offered.contains(&target_source) && lab.draft.source != target_source;
                div()
                    .id("voice-lab-provider-focus")
                    .scene_probe("voice-lab-provider-focus")
                    .mt(px(11.))
                    .px(px(13.))
                    .py(px(10.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(if runtime_match && voice_ready {
                        look.selected_border
                    } else {
                        look.row_border
                    })
                    .bg(if runtime_match && voice_ready {
                        look.selected
                    } else {
                        look.row.into()
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                text(
                                    format!(
                                        "{} · saved voice: {}",
                                        target_cloud.label(),
                                        target_voice
                                    ),
                                    12.5,
                                    look.ink,
                                )
                                .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(text(runtime_status, 11.5, look.soft).mt(px(2.))),
                    )
                    .when(can_switch, |card| {
                        card.child(
                            control(
                                "voice-lab-switch-provider",
                                div()
                                    .child(format!("Use {}", target_cloud.label()))
                                    .into_any_element(),
                                format!("Switch source to {}", target_cloud.label()),
                                None,
                                Action::Source(target_source),
                            )
                            .flex_none()
                            .h(px(28.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .rounded(px(8.))
                            .bg(look.quiet)
                            .text_size(px(12.))
                            .text_color(look.ink),
                        )
                    })
            });
        let recovery_panel = (active_screen == Some(VoiceScreen::VoiceBusy)).then(|| {
            let scope = self.voice_scope();
            let can_restart_chat =
                !self.voice.active() && scope.is_some() && voice_ready;
            let recovery = recovery_snapshot(lab, self.voice.state(), can_restart_chat);
            let retry_button = match recovery.action {
                RecoveryAction::RetryAudition => control(
                    "voice-lab-retry",
                    div().child("Retry").into_any_element(),
                    "Retry voice preview".into(),
                    None,
                    Action::Retry,
                )
                .flex_none()
                .h(px(30.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .bg(look.primary)
                .text_color(look.primary_ink)
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM),
                RecoveryAction::RestartConversation => {
                    let sender = self.sender.clone();
                    let restart_scope = scope.clone();
                    gpui_view::action_button_with_body(
                        "voice-lab-retry".into(),
                        div().child("Retry").into_any_element(),
                        "Retry voice conversation".into(),
                        None,
                        Rc::new(move || {
                            if let Some(scope) = restart_scope.clone() {
                                let _ = sender.try_send(HostAction::Voice(voice::Action::Toggle(
                                    scope,
                                )));
                            }
                        }),
                    )
                    .flex_none()
                    .h(px(30.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .bg(look.primary)
                    .text_color(look.primary_ink)
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                }
                RecoveryAction::None => {
                    gpui_view::disabled_button(
                        "voice-lab-retry".into(),
                        "Retry",
                        "Retry voice".into(),
                    )
                    .flex_none()
                    .h(px(30.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .opacity(0.45)
                    .tooltip(super::icons::hint(
                        "No failed voice preview or conversation to retry.",
                        palette,
                    ))
                }
            };
            let selected_summary = format!(
                "Kept selection: {} · {} · {} · {}",
                lab.draft.source.label(),
                lab.draft.voice().unwrap_or("No voice"),
                lab.draft.persona.label(),
                lab.draft.locale.label()
            );
            let status_title = match recovery.active_kind {
                Some(kind) if recovery.from_conversation => {
                    format!("{} (voice conversation)", kind.label())
                }
                Some(model::ErrorKind::Busy) => "Preview unavailable".into(),
                Some(kind) => kind.label().to_owned(),
                None => "No active voice error".into(),
            };
            let status_body = recovery.message.unwrap_or_else(|| {
                "Your selected voice stays unchanged. Errors from previews or voice chat appear here with a single Retry."
                    .into()
            });
            div()
                .id("voice-lab-recovery")
                .scene_probe("voice-lab-recovery")
                .role(if recovery.active_kind.is_some() {
                    Role::Alert
                } else {
                    Role::Status
                })
                .mt(px(11.))
                .px(px(13.))
                .py(px(11.))
                .rounded(px(12.))
                .border_1()
                .border_color(if recovery.active_kind.is_some() {
                    hex(0xffd7a1, 0.42)
                } else {
                    look.row_border
                })
                .bg(if recovery.active_kind.is_some() {
                    hex(0xffd7a1, 0.10)
                } else {
                    look.row
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    text(
                                        status_title,
                                        12.5,
                                        if recovery.active_kind.is_some() {
                                            look.warn
                                        } else {
                                            look.ink
                                        },
                                    )
                                    .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(text(status_body, 11.7, look.soft).mt(px(2.))),
                        )
                        .child(retry_button),
                )
                .child(recovery_wave(&bars, look.soft))
                .child(text(selected_summary, 11.2, look.soft).mt(px(8.)))
        });
        let current_revision = self.state.connection.revision();
        let disclosure = host
            .disclosure
            .as_ref()
            .filter(|pending| {
                Some(pending.revision) == current_revision
                    && selected_route.as_ref() == Some(&pending.route)
            })
            .map(|pending| {
                let cloud = pending.route.cloud;
                let detail = disclosure_text(cloud, pending.route.label.as_deref());
                div()
                    .scene_probe("voice-lab-disclosure")
                    .mt(px(11.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(text(detail, 12., look.warn).flex_1().min_w_0())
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
                   row_playing: bool,
                   action: Action,
                   preview: Option<Action>,
                   sign: Option<Vec<f32>>| {
            let label = format!(
                "{title}, {note}{}",
                if selected { ", selected" } else { "" }
            );
            let disc_glyph = if row_playing {
                stop_glyph(
                    9.,
                    if selected {
                        look.disc_selected_ink
                    } else {
                        look.ink
                    },
                )
                .into_any_element()
            } else {
                div().child("▶").into_any_element()
            };
            let disc_label = if row_playing {
                format!("Stop {title} preview")
            } else {
                format!("Preview {title}")
            };
            let disc_action = if row_playing {
                Action::Preview
            } else {
                preview.unwrap_or_else(|| action.clone())
            };
            let disc = control(
                &format!("{id}-preview"),
                disc_glyph,
                disc_label,
                Some(row_playing),
                disc_action,
            )
            .size(px(31.))
            .p_0()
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
            .text_size(px(11.));
            let select = control(
                &id,
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .w_full()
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
                    .child(
                        div()
                            .size(px(16.))
                            .rounded_full()
                            .border(px(1.5))
                            .border_color(if selected {
                                look.check
                            } else {
                                look.row_border
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |dot| {
                                dot.child(div().size(px(8.)).rounded_full().bg(look.check))
                            }),
                    )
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
            .flex_1()
            .min_w_0()
            .p_0()
            .bg(gpui::transparent_black())
            .shadow(Vec::new())
            .font_weight(FontWeight::NORMAL);
            div()
                .flex()
                .items_center()
                .gap(px(if compact { 10. } else { 13. }))
                .w_full()
                .min_h(px(ROW))
                .pl(px(13.))
                .pr(px(15.))
                .py(px(9.))
                .rounded(px(12.))
                .border_1()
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
                .child(disc)
                .child(select)
                .scene_probe(&id)
        };

        let dropdown =
            |id: &str, label: &str, kind: Menu, options: Vec<(String, String, bool, Action)>| {
                let open = host.menu == Some(kind);
                let current = options.iter().find(|option| option.2).map_or_else(
                    || {
                        if kind == Menu::Account {
                            "Choose an account".to_owned()
                        } else {
                            String::new()
                        }
                    },
                    |option| option.1.clone(),
                );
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
                        .max_h(px(170.))
                        .overflow_y_scroll()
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

        let mut provider_shortcuts = None;
        let tab = lab.tab;
        let mut body = div().flex().flex_col();
        match tab {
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
                                    offered
                                        .iter()
                                        .copied()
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
                let mut provider_strip = div()
                    .id("voice-lab-provider-strip")
                    .scene_probe("voice-lab-provider-strip")
                    .role(Role::Group)
                    .aria_label("Voice provider")
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .mb(px(10.));
                for source in Source::ALL {
                    let active = lab.draft.source == source;
                    let key = format!("{source:?}").to_lowercase();
                    let pill_id = format!("voice-lab-provider-{key}");
                    let available = offered.contains(&source);
                    if available {
                        provider_strip = provider_strip.child(
                            control(
                                &pill_id,
                                div().child(source.label()).into_any_element(),
                                source.label().into(),
                                Some(active),
                                Action::Source(source),
                            )
                            .h(px(28.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(if active {
                                look.selected_border
                            } else {
                                look.row_border
                            })
                            .bg(if active {
                                look.selected
                            } else {
                                look.quiet.into()
                            })
                            .shadow(Vec::new())
                            .font_weight(if active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_size(px(12.))
                            .text_color(if active {
                                look.ink
                            } else {
                                look.soft
                            }),
                        );
                    } else {
                        let reason =
                            cloud_source_issue(source, voice_ready, configured_cloud, &voice_issue)
                                .unwrap_or_else(|| voice_issue.clone());
                        provider_strip = provider_strip.child(
                            gpui_view::disabled_button(
                                pill_id,
                                source.label(),
                                format!("{}: {reason}", source.label()),
                            )
                            .h(px(28.))
                            .px(px(10.))
                            .rounded(px(8.))
                            .opacity(0.45)
                            .tooltip(super::icons::hint(&reason, palette)),
                        );
                    }
                }
                let mut list = div()
                    .id("voice-lab-voices")
                    .role(Role::List)
                    .aria_label("Voices")
                    .flex()
                    .flex_col()
                    .gap(px(ROW_GAP))
                    .max_h(px(VISIBLE_ROWS * (ROW + ROW_GAP) - ROW_GAP))
                    .overflow_y_scroll()
                    .track_scroll(&host.voices);
                let selected_voice = lab.draft.voice();
                let rows = host.voice_rows();
                let empty = rows.is_empty();
                host.reveal_selected();
                for (index, (id, title, note)) in rows.into_iter().enumerate() {
                    let selected = selected_voice == Some(id.as_str());
                    let row_playing = lab.is_playing_voice(&id);
                    let live = row_playing && !bars.is_empty();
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
                        row_playing,
                        Action::Voice(id.clone()),
                        Some(Action::PreviewVoice(id)),
                        sign,
                    ));
                }
                provider_shortcuts = Some(provider_strip.mt(px(10.)));
                body = body.child(div().scene_probe("voice-lab-voices").child(list));
                let note = match lab.draft.source {
                    Source::Device if empty => format!("No {} voice is installed on this Mac. Add one in System Settings › Accessibility › Spoken Content, then reopen Voice & audio.", lab.draft.locale.label()),
                    Source::Device => "Mac voices play samples and speak Live control replies on this device without opening a cloud route. Session voice chat stays off until you choose a cloud provider.".into(),
                    Source::GeminiLive | Source::OpenaiRealtime if !voice_ready => {
                        voice_issue.clone()
                    }
                    Source::GeminiLive | Source::OpenaiRealtime => {
                        let cloud = lab.draft.source.cloud().unwrap_or(lab.draft.chat);
                        let server = lab.draft.server_prefs(cloud);
                        format!(
                            "{} Voices follow the provider’s documented list for {}.",
                            server
                                .destination_with_profile(
                                    "the connected machine",
                                    configured_profile.as_deref(),
                                )
                                .disclosure(),
                            ycoding_schema::voice::route(server.chat.provider()).model
                        )
                    }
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
                    let routes = caps.and_then(|caps| caps.voice_routes.as_ref());
                    let directory_note = if routes.is_some() {
                        "Choose the account for previews and the next conversation.".to_owned()
                    } else if voice_ready {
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
                                .child(if let Some(routes) = routes {
                                    dropdown(
                                        "voice-lab-profile",
                                        "Voice account",
                                        Menu::Account,
                                        routes
                                            .choices
                                            .iter()
                                            .filter(|row| row.provider == cloud.integration())
                                            .enumerate()
                                            .map(|(index, row)| {
                                                let selected = selected_route
                                                    .as_ref()
                                                    .is_some_and(|route| route.matches(row));
                                                (
                                                    index.to_string(),
                                                    format!("{} · {}", row.label, row.model),
                                                    selected,
                                                    Action::Account(row.clone()),
                                                )
                                            })
                                            .collect(),
                                    )
                                    .into_any_element()
                                } else {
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
                                        .child(profile_label)
                                        .into_any_element()
                                }),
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
                            lab.is_playing_persona(persona),
                            Action::Persona(persona),
                            None,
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
                ).when(active_screen == Some(VoiceScreen::PersonaAndSounds), |body| {
                    body.child(
                        div()
                            .id("voice-lab-sounds-summary")
                            .scene_probe("voice-lab-sounds-summary")
                            .mt(px(10.))
                            .px(px(12.))
                            .py(px(9.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(look.row_border)
                            .bg(look.row)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(text(
                                format!(
                                    "Sounds: {} · {}",
                                    lab.draft.cue.label(),
                                    lab.draft.cue.summary()
                                ),
                                12.,
                                look.soft,
                            ))
                            .child(
                                control(
                                    "voice-lab-open-sounds",
                                    div().child("Open Sounds").into_any_element(),
                                    "Open Sounds tab".into(),
                                    None,
                                    Action::Tab(Tab::Sounds),
                                )
                                .flex_none()
                                .h(px(28.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .rounded(px(8.))
                                .bg(look.quiet)
                                .text_size(px(12.))
                                .text_color(look.ink),
                            ),
                    )
                });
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
                        lab.is_playing_cue(cue),
                        Action::Cue(cue),
                        None,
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
                    cues_note()
                        .mt(px(10.))
                        .text_size(px(11.7))
                        .line_height(px(17.))
                        .text_color(look.soft),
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
            .pb(px(if compact { 13. } else { 16. }));
        let content = content
            .child(hero)
            .children(provider_focus_card)
            .children(recovery_panel)
            .children(error)
            .children(disclosure)
            .child(tabs)
            .child(body)
            .children(speed)
            .children(provider_shortcuts);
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
        if page {
            return Some(
                div()
                    .id("voice-lab")
                    .scene_probe("voice-lab")
                    .role(Role::Group)
                    .aria_label(title_text)
                    .track_focus(&host.focus)
                    .occlude()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .bg(look.surface)
                    .text_color(look.ink)
                    .child(header.w_full().max_w(px(PAGE_WIDTH + 2. * inset)).mx_auto())
                    .child(content)
                    .child(footer)
                    .into_any_element(),
            );
        }
        let sheet = div()
            .id("voice-lab")
            .scene_probe("voice-lab")
            .role(Role::Dialog)
            .aria_label(title_text)
            .track_focus(&host.focus)
            .occlude()
            .flex()
            .flex_col()
            .w(px(width))
            .h(px(height.min(sheet_height_for(active_screen, lab.tab))))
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

    fn voice_conversation_sheet(
        &self,
        host: &LabHost,
        palette: presentation::ShellPalette,
        animate: bool,
        window: &Window,
    ) -> AnyElement {
        let look = look(palette);
        let viewport = window.viewport_size();
        let compact = f32::from(viewport.width) < 610.;
        let width = (f32::from(viewport.width) - if compact { 18. } else { 28. }).min(WIDTH);
        let height = f32::from(viewport.height) - if compact { 20. } else { 38. };
        let inset = if compact { 14. } else { 24. };
        let send = |action: Action| HostAction::Voice(voice::Action::Lab(action));
        let control = |id: &str,
                       body: AnyElement,
                       label: String,
                       pressed: Option<bool>,
                       action: HostAction| {
            let sender = self.sender.clone();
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
            div()
                .text_size(px(size))
                .text_color(color)
                .child(crate::gpui_view::spoken(Role::Label, value.clone(), value))
        };

        let scope = self.voice_scope();
        let route = self.voice_route();
        let voice_ready = route.is_some() && self.voice.prefs.source.cloud().is_some();
        let voice_issue = if !voice_ready && self.voice_ready() {
            "Choose an available cloud account in Voice & audio.".to_owned()
        } else {
            self.voice_setup_issue().to_owned()
        };
        let provider_label = route.as_ref().map_or_else(
            || "Voice unavailable".to_owned(),
            |route| match &route.label {
                Some(label) => format!("{} · {label}", route.cloud.label()),
                None => route.cloud.label().to_owned(),
            },
        );
        let voice_label = route.as_ref().map_or_else(
            || "Choose a voice".to_owned(),
            |route| {
                self.voice
                    .prefs
                    .server_prefs(route.cloud)
                    .chat_voice()
                    .to_owned()
            },
        );
        let view = conversation_status(self.voice.state(), self.voice.stopping(), scope.is_some());
        let active = self.voice.active();
        let stopping = self.voice.stopping();
        let generation = self.voice.generation();
        let muted = self.voice.muted();
        let can_mute = self.voice.can_mute();
        let speaking = matches!(self.voice.state(), Some(crate::voice::State::Speaking));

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
                            .child(text(
                                VoiceScreen::VoiceConversation.breadcrumb().into(),
                                12.,
                                look.soft,
                            ))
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
                            .child(VoiceScreen::VoiceConversation.title()),
                    ),
            )
            .child(
                control(
                    "voice-lab-close",
                    div().child("✕").into_any_element(),
                    "Close voice conversation".into(),
                    None,
                    send(Action::Cancel),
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

        let meter_count = 24_usize;
        let mut meter = div()
            .id("voice-conversation-meter")
            .scene_probe("voice-conversation-meter")
            .h(px(62.))
            .w_full()
            .max_w(px(360.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .overflow_hidden();
        for index in 0..meter_count {
            let weight = 0.25 + 0.75 * ((index as f32 * 0.55).sin().abs());
            let mapped = index * (model::BARS - 1) / (meter_count - 1);
            meter = meter.child(
                div()
                    .w(px(4.))
                    .rounded(px(4.))
                    .h(px(if view.moving {
                        8. + weight * 46.
                    } else {
                        8. + weight * 14.
                    }))
                    .bg(if view.moving {
                        bar_color(mapped)
                    } else {
                        hex(0xffffff, 0.22)
                    }),
            );
        }
        let meter = if view.moving && gpui_view::frame_motion() {
            meter
                .with_animation(
                    "voice-conversation-meter-pulse",
                    Animation::new(Duration::from_millis(900))
                        .repeat()
                        .with_easing(pulsating_between(0.45, 1.)),
                    |el, level| el.opacity(level),
                )
                .into_any_element()
        } else {
            meter.into_any_element()
        };

        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap(px(10.));
        if can_mute {
            let label = if muted { "Unmute" } else { "Mute" };
            actions = actions.child(
                control(
                    "voice-conversation-mute",
                    div().child(label).into_any_element(),
                    if muted {
                        "Unmute microphone".into()
                    } else {
                        "Mute microphone".into()
                    },
                    Some(muted),
                    HostAction::Voice(voice::Action::Mute(generation, !muted)),
                )
                .h(px(34.))
                .px(px(14.))
                .flex()
                .items_center()
                .rounded(px(9.))
                .bg(look.quiet)
                .text_size(px(13.))
                .text_color(look.ink),
            );
        }
        if speaking && !stopping {
            actions = actions.child(
                control(
                    "voice-conversation-interrupt",
                    div().child("Interrupt").into_any_element(),
                    "Interrupt spoken response".into(),
                    None,
                    HostAction::Voice(voice::Action::Interrupt(generation)),
                )
                .h(px(34.))
                .px(px(14.))
                .flex()
                .items_center()
                .rounded(px(9.))
                .bg(look.primary)
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(look.primary_ink),
            );
        } else if !active && self.voice.gate.is_none() {
            let start_button = if let Some(start_scope) = scope.clone().filter(|_| voice_ready) {
                control(
                    "voice-conversation-start",
                    div().child("Start").into_any_element(),
                    "Start voice conversation".into(),
                    None,
                    HostAction::Voice(voice::Action::Toggle(start_scope)),
                )
                .bg(look.primary)
                .text_color(look.primary_ink)
                .font_weight(FontWeight::MEDIUM)
            } else {
                let reason = if scope.is_none() {
                    "Open a session to start voice chat."
                } else {
                    voice_issue.as_str()
                };
                gpui_view::disabled_button(
                    "voice-conversation-start".into(),
                    "Start",
                    format!("Start voice conversation: {reason}"),
                )
                .opacity(0.45)
                .tooltip(super::icons::hint(reason, palette))
            };
            actions = actions.child(
                start_button
                    .h(px(34.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .rounded(px(9.))
                    .text_size(px(13.)),
            );
        }
        if active && !stopping {
            let end_action = match scope {
                Some(ref end_scope) => HostAction::Voice(voice::Action::Toggle(end_scope.clone())),
                None => HostAction::Voice(voice::Action::Close),
            };
            actions = actions.child(
                control(
                    "voice-conversation-end",
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(stop_glyph(10., rgb(palette.danger_ink).into()))
                        .child("End")
                        .into_any_element(),
                    "End voice conversation".into(),
                    None,
                    end_action,
                )
                .h(px(34.))
                .px(px(14.))
                .flex()
                .items_center()
                .rounded(px(9.))
                .border_1()
                .border_color(hex(palette.danger_graphic, 0.45))
                .bg(hex(palette.danger_graphic, 0.14))
                .text_size(px(13.))
                .text_color(rgb(palette.danger_ink)),
            );
        }

        let card = div()
            .id("voice-conversation-card")
            .scene_probe("voice-conversation-card")
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(16.))
            .w_full()
            .px(px(20.))
            .py(px(28.))
            .rounded(px(16.))
            .bg(look.hero)
            .border_1()
            .border_color(look.hero_border)
            .child(text(
                format!("{provider_label} · {voice_label}"),
                12.5,
                look.soft,
            ))
            .child(meter)
            .child(
                div()
                    .id("voice-conversation-status")
                    .scene_probe("voice-conversation-status")
                    .role(if view.is_error {
                        Role::Alert
                    } else {
                        Role::Status
                    })
                    .aria_label(view.status.clone())
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if view.is_error {
                        rgb(palette.danger_ink).into()
                    } else {
                        look.ink
                    })
                    .child(view.status),
            )
            .child(actions);

        let note = if !voice_ready && !active && !view.is_error && scope.is_some() {
            voice_issue.clone()
        } else {
            view.note.to_owned()
        };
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
                    "voice-conversation-choose-voice",
                    div().child("Choose voice").into_any_element(),
                    "Choose voice".into(),
                    None,
                    send(Action::Screen(None)),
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
                    "voice-conversation-use-text",
                    div().child("Use text").into_any_element(),
                    "Use text fallback".into(),
                    None,
                    send(Action::UseText),
                )
                .h(px(34.))
                .px(px(13.))
                .flex()
                .items_center()
                .rounded(px(9.))
                .font_weight(FontWeight::MEDIUM)
                .bg(look.primary)
                .text_color(look.primary_ink),
            );

        if f32::from(viewport.width) >= WIDE_PAGE {
            return div()
                .id("voice-lab")
                .scene_probe("voice-lab")
                .role(Role::Group)
                .aria_label(VoiceScreen::VoiceConversation.title())
                .track_focus(&host.focus)
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .bg(rgb(palette.canvas))
                .text_color(look.ink)
                .child(self.access_nav(112, true, palette))
                .child(
                    column()
                        .flex_1()
                        .min_w_0()
                        .gap(px(16.))
                        .p(px(48.))
                        .child(panels::caps("Audio & access", palette))
                        .child(
                            div()
                                .id("voice-lab-title")
                                .role(Role::Heading)
                                .text_size(px(28.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.ink))
                                .child(VoiceScreen::VoiceConversation.title()),
                        )
                        .child(
                            card.flex_none()
                                .bg(rgb(palette.sheet))
                                .border_color(rgb(palette.divider)),
                        )
                        .when_some(self.voice.gate.as_ref(), |page, (_, gate)| {
                            page.child(self.gate_strip(gate, palette))
                        })
                        .child(
                            div()
                                .text_size(px(14.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(crate::gpui_view::spoken(Role::Label, note.clone(), note)),
                        )
                        .child(
                            footer
                                .justify_start()
                                .px_0()
                                .py_0()
                                .border_t_0()
                                .bg(gpui::transparent_black()),
                        ),
                )
                .into_any_element();
        }
        let body = div()
            .flex_1()
            .min_h_0()
            .px(px(inset))
            .pb(px(if compact { 13. } else { 16. }))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(12.))
            .child(card)
            .when_some(self.voice.gate.as_ref(), |body, (_, gate)| {
                body.child(self.gate_strip(gate, palette))
            })
            .child(
                div()
                    .id("voice-conversation-note")
                    .scene_probe("voice-conversation-note")
                    .text_size(px(12.))
                    .text_color(if view.is_error { look.warn } else { look.soft })
                    .child(crate::gpui_view::spoken(
                        Role::Label,
                        note.clone(),
                        note.clone(),
                    )),
            );

        let sheet = div()
            .id("voice-lab")
            .scene_probe("voice-lab")
            .role(Role::Dialog)
            .aria_label(VoiceScreen::VoiceConversation.title())
            .track_focus(&host.focus)
            .occlude()
            .flex()
            .flex_col()
            .w(px(width))
            .h(px(height.min(sheet_height_for(
                Some(VoiceScreen::VoiceConversation),
                host.lab.tab,
            ))))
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
            .child(body)
            .child(footer);
        self.sheet_over_scrim(sheet, "voice-lab", send(Action::Cancel), animate, palette)
    }

    fn hero_labels(&self, host: &LabHost) -> (String, String) {
        let lab = &host.lab;
        let resolve_voice = |source: Source, id: Option<&str>| match source {
            Source::Device => id
                .and_then(|id| host.devices.iter().find(|voice| voice.id == id))
                .map_or("Choose a voice".into(), |voice| voice.name.clone()),
            Source::GeminiLive | Source::OpenaiRealtime => {
                id.unwrap_or("Choose a voice").to_owned()
            }
        };
        let name = match lab.playing() {
            Some(Audition::Cue(cue, kind)) => format!("{} · {}", cue.label(), kind.label()),
            Some(Audition::Voice {
                source, persona, ..
            }) => format!(
                "{} · {}",
                resolve_voice(*source, lab.playing_voice()),
                persona.label()
            ),
            None => match lab.tab {
                Tab::Sounds => format!("{} · {}", lab.draft.cue.label(), CueKind::Listen.label()),
                Tab::Voice | Tab::Persona => format!(
                    "{} · {}",
                    resolve_voice(lab.draft.source, lab.draft.voice()),
                    lab.draft.persona.label()
                ),
            },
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

fn cues_note() -> gpui::Stateful<gpui::Div> {
    let text = "Turning off cues keeps spoken replies on.";
    gpui::div()
        .id("voice-lab-cues-note")
        .role(Role::Status)
        .aria_label(text)
        .child(text)
}

mod page;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod voice_card_tests {
    use super::*;

    #[test]
    fn leaving_the_voice_page_ends_the_card_sample() {
        assert!(card_stays(Page::Settings, 56, false));
        assert!(!card_stays(Page::Settings, 55, false));
        assert!(!card_stays(Page::Settings, 56, true));
        assert!(!card_stays(Page::Chat, 56, false));
    }
}
