use super::{Action as HostAction, *};
use crate::interaction::{Command, Mutation, Owner, PauseReason, Platform, Request, Status, View};
use crate::live_control::{
    Access, ENTRY_LABEL, Escapes, Gap, Listening, Mode, Needs, Phase, Report, Target, Transcript,
    gaps,
};
use ycoding_client::voice_device::LiveVoiceEvent;

pub(super) const CORRECTION: &str = "live-correction";
const CHROME_RESERVE: f32 = 250.;
const MIN_HEIGHT: f32 = 200.;
const PILL_CAPTION: usize = 160;

#[derive(Clone)]
pub(super) enum Action {
    Toggle,
    Close,
    Target(Target),
    Mode(Mode),
    Send(Owner, Command),
    Correct,
    EditHeard,
    Listen(Owner),
    EndVoice,
    Escape,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) enum Voice {
    #[default]
    Off,
    Listening,
    Speaking,
    Failed(String),
}

struct Active {
    owner: Owner,
    listening: Box<dyn Listening>,
    narrator: crate::live_control::Narrator,
    grant: Option<crate::interaction::Generation>,
    paused: bool,
    ready: bool,
    _reader: gpui::Task<()>,
}

pub(super) struct Panel {
    pub(super) open: bool,
    pub(super) target: Target,
    pub(super) mode: Mode,
    pub(super) voice: Voice,
    pub(super) transcript: Transcript,
    escapes: Escapes,
    draft: crate::live_control::Draft,
    active: Option<Active>,
    generation: u64,
    voice_request: Option<bool>,
    pill_seen: Option<(Owner, u64)>,
    height: gpui::Pixels,
    pub(super) entry_focus: FocusHandle,
    pub(super) stop_focus: FocusHandle,
}

impl Panel {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            open: false,
            target: Target::default(),
            mode: Mode::default(),
            voice: Voice::Off,
            transcript: Transcript::default(),
            escapes: Escapes::default(),
            draft: crate::live_control::Draft::default(),
            active: None,
            generation: 0,
            voice_request: None,
            pill_seen: None,
            height: px(MIN_HEIGHT),
            entry_focus: cx.focus_handle().tab_stop(true),
            stop_focus: cx.focus_handle().tab_stop(true),
        }
    }

    pub(super) fn end_voice(&mut self) {
        if let Some(active) = self.active.take() {
            active.listening.end();
        }
        self.generation = self.generation.wrapping_add(1);
        self.transcript
            .observe(self.generation, &LiveVoiceEvent::Ended);
        if !matches!(self.voice, Voice::Failed(_)) {
            self.voice = Voice::Off;
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.end_voice();
    }
}

pub(super) struct Model<'a> {
    pub view: &'a View,
    pub open: bool,
    pub target: Target,
    pub mode: Mode,
    pub voice: &'a Voice,
    pub transcript: &'a Transcript,
    pub microphone: Access,
    pub height: gpui::Pixels,
    pub voice_ready: bool,
    pub voice_route: String,
    pub voice_setup_issue: Option<String>,
}

fn request(target: Target) -> Request {
    match target {
        Target::MacWindow => Request::Macos,
        Target::ChromeTab => Request::ChromeTab {
            explicit_mode: true,
        },
    }
}

fn blocks_control(report: &Report, gaps: &[Gap]) -> bool {
    gaps.iter().any(|gap| {
        gap.blocks_control
            && matches!(
                report.access(gap.capability),
                Access::Missing | Access::Unsupported
            )
    })
}

pub(super) fn engaged(view: &View) -> Option<&crate::interaction::Generation> {
    view.engaged()
}

impl Desktop {
    pub(super) fn live_view(&self) -> Option<&View> {
        let view = self.state.interaction.as_ref()?;
        (Owner::current(&self.state).as_ref() == Some(&view.owner)).then_some(view)
    }

    pub(super) fn live_sheet(&self) -> Option<crate::atelier::LiveSheet> {
        let view = self.live_view()?;
        let (platform, state) = match &view.status {
            Read::Ready(Status::Pending { platform, .. }) => (platform, "Awaiting approval"),
            Read::Ready(Status::Active { platform, .. }) => (platform, "Active"),
            Read::Ready(Status::Paused {
                platform, reason, ..
            }) => (
                platform,
                if *reason == PauseReason::UserTakeover {
                    "Stepped back"
                } else {
                    "Paused"
                },
            ),
            _ => return None,
        };
        let task = view.live.as_ref().and_then(|live| live.task.as_ref());
        Some(crate::atelier::LiveSheet {
            anchor: task.and_then(|task| task.anchor.clone()),
            title: format!(
                "{} · {}",
                match platform {
                    Platform::Macos => "Mac window",
                    Platform::Chrome => "Chrome tab",
                },
                view.live
                    .as_ref()
                    .map_or("Unknown mode", |live| live.mode.label())
            ),
            state: state.into(),
            step: task.and_then(|task| task.step.clone()),
            outcome: task.and_then(|task| {
                task.outcome.map(|phase| match &task.summary {
                    Some(summary) => format!("{} · {summary}", phase.label()),
                    None => phase.label().into(),
                })
            }),
            decisions: task.map_or(0, |task| task.decisions),
        })
    }

    pub(super) fn entry_mode(&self) -> Mode {
        match self.live.mode {
            Mode::ShowMe => Mode::ShowMe,
            _ => Mode::WorkWithMe,
        }
    }

    pub(super) fn live_holds_voice(&self) -> bool {
        self.live.active.is_some() || self.live.open || self.live_view().and_then(engaged).is_some()
    }

    fn microphone(&self) -> Access {
        match &self.live.voice {
            Voice::Listening | Voice::Speaking => Access::Granted,
            Voice::Failed(_) => Access::Missing,
            Voice::Off => Access::Unknown,
        }
    }

    pub(super) fn sync_live(&mut self, window: &mut Window, cx: &mut App) {
        self.live.height =
            px((f32::from(window.viewport_size().height) - CHROME_RESERVE).max(MIN_HEIGHT));
        let view = self.live_view().cloned();
        if self
            .live
            .active
            .as_ref()
            .is_some_and(|active| view.as_ref().map(|view| &view.owner) != Some(&active.owner))
        {
            self.live.end_voice();
        }
        let Some(view) = view else {
            self.live.open = false;
            self.live.voice_request = None;
            self.inputs.remove(CORRECTION);
            return;
        };
        let mut cue = None;
        if let Some(active) = &mut self.live.active {
            if let Some(generation) = view.controlled() {
                if active
                    .grant
                    .as_ref()
                    .is_some_and(|grant| grant != generation)
                {
                    self.live.end_voice();
                } else {
                    active.grant = Some(generation.clone());
                    let paused = matches!(view.status, Read::Ready(Status::Paused { .. }));
                    if paused && !active.paused {
                        cue = Some(crate::voice_audio::CueKind::Pause);
                    }
                    active.paused = paused;
                    let task = view.live.as_ref().and_then(|live| live.task.as_ref());
                    let running = matches!(view.status, Read::Ready(Status::Active { .. }));
                    for speech in active.narrator.next(Some(generation), running, task) {
                        let said = match speech {
                            crate::live_control::Speech::Cut => {
                                active.listening.cut();
                                Ok(())
                            }
                            crate::live_control::Speech::Say {
                                text,
                                generation,
                                intent,
                            } => active.listening.say(&text, &generation, intent),
                        };
                        if let Err(reason) = said {
                            self.live.voice = Voice::Failed(view::safe_text(&reason));
                        }
                    }
                }
            } else if active.grant.is_some()
                && matches!(
                    view.status,
                    Read::Ready(Status::Stopped { .. } | Status::Unavailable)
                )
            {
                self.live.end_voice();
                cue = Some(crate::voice_audio::CueKind::Done);
            }
        }
        if let Some(cue) = cue {
            self.cue(cue);
        }
        let voice_request = view
            .live
            .as_ref()
            .and_then(|live| live.task.as_ref())
            .and_then(|task| task.voice);
        if voice_request.is_some() && voice_request != self.live.voice_request {
            self.live.voice_request = voice_request;
            if voice_request == Some(false) {
                self.live.end_voice();
            }
        }
        if let Some((sequence, action)) = &view.pill_action
            && self.live.pill_seen.as_ref() != Some(&(view.owner.clone(), *sequence))
        {
            self.live.pill_seen = Some((view.owner.clone(), *sequence));
            let action = match action.as_str() {
                "listen" => Some(HostAction::Live(Action::Listen(view.owner.clone()))),
                "end_voice" => Some(HostAction::Live(Action::EndVoice)),
                "settings" => Some(HostAction::Voice(super::voice::Action::Lab(
                    super::voice_lab::Action::Open,
                ))),
                _ => None,
            };
            if let Some(action) = action {
                let _ = self.sender.try_send(action);
            }
        }
        let current = self
            .inputs
            .get(CORRECTION)
            .map(|field| field.text())
            .unwrap_or_default();
        if self
            .live
            .draft
            .observe(view.busy, view.notice.is_some(), &current)
            && let Some(field) = self.inputs.get(CORRECTION)
        {
            field.set_text("");
        }
        if view.controlled().is_some() {
            if !self.inputs.contains_key(CORRECTION) {
                self.field(
                    CORRECTION,
                    "Type a correction",
                    "",
                    Some(HostAction::Live(Action::Correct)),
                    window,
                    cx,
                );
            }
        } else {
            self.inputs.remove(CORRECTION);
            self.live.draft.reset();
            if self.live.active.is_some() && matches!(view.status, Read::Failed(_)) {
                self.live.end_voice();
            }
        }
    }

    pub(super) fn live_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let view = self.live_view().cloned();
        match action {
            Action::Toggle
                if !self.live.open
                    && self.live.target == Target::MacWindow
                    && view.as_ref().is_some_and(|view| {
                        view.can_request() && view.report.as_ref().is_some_and(|report| report.pill)
                    }) =>
            {
                self.dispatch(Intent::Interaction(
                    view.expect("live view").owner.clone(),
                    Command::OpenPill(self.entry_mode()),
                ));
            }
            Action::Toggle if view.is_some() => {
                self.live.open = !self.live.open;
                if self.live.open {
                    self.voice.close();
                    if view
                        .as_ref()
                        .is_some_and(|view| view.controlled().is_some())
                    {
                        self.focus_field(CORRECTION, window, cx);
                    } else {
                        window.focus(&self.live.stop_focus, cx);
                    }
                } else {
                    window.focus(&self.live.entry_focus, cx);
                }
                self.dispatch(Intent::Interaction(
                    view.expect("live view").owner.clone(),
                    Command::Refresh,
                ));
            }
            Action::Close => {
                self.live.open = false;
                window.focus(&self.live.entry_focus, cx);
            }
            Action::Target(target) => self.live.target = target,
            Action::Mode(mode) => self.live.mode = mode,
            Action::Send(owner, command)
                if view.as_ref().is_some_and(|view| view.owner == owner) =>
            {
                if matches!(command, Command::Stop(_)) {
                    self.live.end_voice();
                }
                if matches!(command, Command::Pause(_) | Command::Resume(_)) {
                    window.focus(&self.live.stop_focus, cx);
                }
                self.dispatch(Intent::Interaction(owner, command));
            }
            Action::Correct => {
                let text = self.field_text(CORRECTION);
                if let Some(view) = view
                    && let Some(generation) = view.controlled()
                    && !text.trim().is_empty()
                {
                    if let Some(active) = &mut self.live.active {
                        active.listening.cut();
                        active.narrator.cut();
                    }
                    self.live.draft.submit(&text);
                    self.dispatch(Intent::Interaction(
                        view.owner.clone(),
                        Command::Steer {
                            generation: generation.clone(),
                            text: text.trim().into(),
                            spoken: false,
                        },
                    ));
                }
            }
            Action::EditHeard => {
                let heard = self.live.transcript.stable().to_owned();
                if let Some(field) = self.inputs.get(CORRECTION) {
                    field.set_text(&heard);
                    self.focus_field(CORRECTION, window, cx);
                }
            }
            Action::Listen(owner)
                if self.live.active.is_none()
                    && view.as_ref().is_some_and(|view| view.owner == owner) =>
            {
                self.start_listening(owner, window, cx)
            }
            Action::EndVoice => {
                self.live.end_voice();
                if let Some(view) = view {
                    self.dispatch(Intent::Interaction(
                        view.owner,
                        Command::PillAudio {
                            phase: "idle".into(),
                            text: String::new(),
                            level: None,
                        },
                    ));
                }
            }
            Action::Escape => {
                if let Some(view) = view
                    && let Some(generation) = engaged(&view)
                    && self.live.escapes.press(std::time::Instant::now())
                {
                    self.live.end_voice();
                    self.dispatch(Intent::Interaction(
                        view.owner.clone(),
                        Command::Stop(generation.clone()),
                    ));
                }
            }
            _ => {}
        }
    }

    fn start_listening(&mut self, owner: Owner, window: &mut Window, cx: &mut Context<Root>) {
        if !self.voice_ready() {
            let error = self.voice_setup_issue().to_owned();
            self.live.voice = Voice::Failed(error.clone());
            self.dispatch(Intent::Interaction(
                owner,
                Command::PillAudio {
                    phase: "failed".into(),
                    text: view::safe_text(&error),
                    level: None,
                },
            ));
            return;
        }
        let Some(scope) = crate::voice::Scope::current(&self.state) else {
            self.live.voice = Voice::Failed("Voice needs the selected root Session.".into());
            return;
        };
        if self
            .live_view()
            .and_then(|view| view.live.as_ref()?.task.as_ref()?.voice)
            == Some(false)
        {
            self.live.voice = Voice::Failed(
                "This task turned voice off. Type a correction, or start a new task to talk."
                    .into(),
            );
            return;
        }
        self.stop_auditions();
        if self.voice.open() {
            let error = "End voice chat before starting Live control speech.";
            self.live.voice = Voice::Failed(error.into());
            self.dispatch(Intent::Interaction(
                owner,
                Command::PillAudio {
                    phase: "failed".into(),
                    text: error.into(),
                    level: None,
                },
            ));
            return;
        }
        if self.voice.prefs.live_selection().is_some() {
            let blocked = match self.gate_for(false) {
                crate::voice_audio::Gate::Wait => {
                    self.load_voice_integrations();
                    Some("Checking the API key profile. Start listening again in a moment.".into())
                }
                crate::voice_audio::Gate::Blocked(message) => Some(message),
                _ => None,
            };
            if let Some(error) = blocked {
                self.live.voice = Voice::Failed(error.clone());
                self.dispatch(Intent::Interaction(
                    owner,
                    Command::PillAudio {
                        phase: "failed".into(),
                        text: view::safe_text(&error),
                        level: None,
                    },
                ));
                return;
            }
        }
        let listening = match self.application.start_live_voice(&scope, &self.voice.prefs) {
            Ok(listening) => listening,
            Err(error) => {
                self.live.voice = Voice::Failed(view::safe_text(&error));
                self.dispatch(Intent::Interaction(
                    owner,
                    Command::PillAudio {
                        phase: "failed".into(),
                        text: view::safe_text(&error),
                        level: None,
                    },
                ));
                return;
            }
        };
        self.live.generation = self.live.generation.wrapping_add(1);
        let generation = self.live.generation;
        let events = listening.events();
        let reader = cx.spawn_in(window, async move |root, cx| {
            loop {
                let event = events.recv().await.unwrap_or_else(|_| {
                    LiveVoiceEvent::Failed(
                        "The voice device disconnected. Start listening again.".into(),
                    )
                });
                let terminal = matches!(event, LiveVoiceEvent::Ended | LiveVoiceEvent::Failed(_));
                let accepted = root.update_in(cx, |root, _, cx| {
                    let Some(desktop) = &mut root.0 else {
                        return false;
                    };
                    if desktop.live.generation != generation {
                        return false;
                    }
                    desktop.heard(event);
                    cx.notify();
                    true
                });
                if terminal || !matches!(accepted, Ok(true)) {
                    break;
                }
            }
        });
        self.live.voice = Voice::Off;
        let grant = self.live_view().and_then(|v| v.controlled()).cloned();
        let narrator = self
            .live_view()
            .map(|v| {
                crate::live_control::Narrator::after(
                    v.controlled(),
                    v.live.as_ref().and_then(|live| live.task.as_ref()),
                )
            })
            .unwrap_or_default();
        self.live.active = Some(Active {
            narrator,
            grant,
            paused: false,
            ready: false,
            owner,
            listening,
            _reader: reader,
        });
    }

    fn heard(&mut self, event: LiveVoiceEvent) {
        let feedback = match &event {
            LiveVoiceEvent::Listening => {
                if self
                    .live
                    .active
                    .as_mut()
                    .is_some_and(|a| !std::mem::replace(&mut a.ready, true))
                {
                    self.cue(crate::voice_audio::CueKind::Listen);
                }
                self.live.voice = Voice::Listening;
                Some(("listening", String::new()))
            }
            LiveVoiceEvent::Speaking => {
                self.stop_auditions();
                self.live.voice = Voice::Speaking;
                Some(("speaking", String::new()))
            }
            LiveVoiceEvent::Failed(message) => {
                self.live.voice = Voice::Failed(view::safe_text(message));
                self.live.active = None;
                Some(("failed", view::safe_text(message)))
            }
            LiveVoiceEvent::SpeechFailed(message) => {
                self.live.voice = Voice::Failed(view::safe_text(message));
                Some(("failed", view::safe_text(message)))
            }
            LiveVoiceEvent::Onset => {
                self.stop_auditions();
                None
            }
            LiveVoiceEvent::StopPhrase => {
                self.live.end_voice();
                Some(("idle", String::new()))
            }
            LiveVoiceEvent::Ended => {
                self.live.voice = Voice::Off;
                self.live.active = None;
                Some(("idle", String::new()))
            }
            LiveVoiceEvent::Instruction { text, .. }
                if text.chars().count() > crate::live_control::MAX_INSTRUCTION =>
            {
                Some((
                    "failed",
                    "Instruction is too long. Give a shorter instruction or type a correction."
                        .into(),
                ))
            }
            LiveVoiceEvent::Partial { text, .. } => Some(("listening", text.clone())),
            LiveVoiceEvent::Level(_) => match self.live.voice {
                Voice::Listening => Some(("listening", self.live.transcript.partial().to_owned())),
                Voice::Speaking => Some(("speaking", String::new())),
                _ => None,
            },
            _ => None,
        };
        let heard = self.live.transcript.observe(self.live.generation, &event);
        let Some(view) = self.live_view().cloned() else {
            return;
        };
        if let Some((phase, text)) = feedback {
            self.dispatch(Intent::Interaction(
                view.owner.clone(),
                Command::PillAudio {
                    phase: phase.into(),
                    text: text.chars().take(PILL_CAPTION).collect(),
                    level: if let LiveVoiceEvent::Level(value) = &event {
                        Some(f64::from(*value) / 255.0)
                    } else {
                        None
                    },
                },
            ));
        }
        let Some(text) = heard else {
            return;
        };
        let command = match view.controlled() {
            Some(generation) => Command::Steer {
                generation: generation.clone(),
                text,
                spoken: true,
            },
            None if view.can_request() => Command::FirstSpoken(text),
            None => return,
        };
        self.dispatch(Intent::Interaction(view.owner.clone(), command));
    }

    pub(super) fn live_entry(
        &self,
        palette: presentation::ShellPalette,
    ) -> Option<gpui::Stateful<Div>> {
        self.live_view()?;
        let hint = if self.voice_ready() {
            ENTRY_LABEL.to_owned()
        } else {
            format!("{ENTRY_LABEL}. {}", self.voice_setup_issue())
        };
        Some(
            self.icon_chip(
                "live-control-entry",
                ENTRY_LABEL,
                super::icons::Icon::Hand,
                palette,
                HostAction::Live(Action::Toggle),
            )
            .aria_expanded(self.live.open)
            .track_focus(&self.live.entry_focus)
            .tooltip(super::icons::hint(&hint, palette))
            .when(self.live.open, |entry| entry.bg(rgb(palette.current))),
        )
    }

    pub(super) fn live_panel(
        &self,
        palette: presentation::ShellPalette,
    ) -> Option<gpui::Stateful<Div>> {
        let view = self.live_view()?;
        if !self.live.open && engaged(view).is_none() {
            return None;
        }
        let correction = self.inputs.get(CORRECTION).map(|input| {
            if self.mirror_inputs() {
                let text = input.text();
                div()
                    .truncate()
                    .text_color(rgb(if text.is_empty() {
                        palette.tertiary_ink
                    } else {
                        palette.ink
                    }))
                    .child(if text.is_empty() {
                        "Type a correction".to_owned()
                    } else {
                        text
                    })
                    .into_any_element()
            } else {
                input.view().into_any_element()
            }
        });
        let sender = self.sender.clone();
        let caps = self.voice_capabilities();
        let voice_ready = caps.is_some_and(crate::meeting::Capabilities::voice_ready);
        let voice_route = match caps {
            Some(caps) if voice_ready => {
                let provider = caps
                    .voice_cloud()
                    .map_or("Configured voice", crate::voice_audio::Cloud::label);
                match caps.voice_profile.as_deref() {
                    Some(profile) => format!("{provider} · {profile}"),
                    None => provider.to_owned(),
                }
            }
            _ => format!("Disabled · {}", self.voice_setup_issue()),
        };
        let voice_setup_issue = (!voice_ready).then(|| self.voice_setup_issue().to_owned());
        Some(
            panel(
                &Model {
                    view,
                    open: self.live.open,
                    target: self.live.target,
                    mode: self.live.mode,
                    voice: &self.live.voice,
                    transcript: &self.live.transcript,
                    microphone: self.microphone(),
                    height: self.live.height,
                    voice_ready,
                    voice_route,
                    voice_setup_issue,
                },
                correction,
                palette,
                Rc::new(move |action| {
                    let _ = sender.try_send(HostAction::Live(action));
                }),
            )
            .track_focus(&self.live.stop_focus),
        )
    }
}

fn button(
    id: &'static str,
    label: impl Into<String>,
    pressed: Option<bool>,
    action: Action,
    emit: &Rc<dyn Fn(Action)>,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let emit = emit.clone();
    let label = label.into();
    let button = gpui_view::action_button(
        id.into(),
        label.clone(),
        label,
        pressed,
        Rc::new(move || emit(action.clone())),
    );
    match pressed {
        Some(active) => panels::choice(button, active, palette),
        None => shell::text_action(button, palette),
    }
}

fn status_line(model: &Model) -> (String, Tone) {
    let view = model.view;
    let mode = view
        .live
        .as_ref()
        .map_or("Unknown mode", |live| live.mode.label());
    let target = |platform: &Platform| match platform {
        Platform::Macos => "Mac window",
        Platform::Chrome => "Chrome tab",
    };
    match (&view.status, view.busy) {
        (_, Some(Mutation::Stop)) => ("Stopping control…".into(), Tone::Attention),
        (_, Some(Mutation::StopAction)) => ("Stopping the current action…".into(), Tone::Attention),
        (_, Some(Mutation::Request)) => ("Asking this Mac for approval…".into(), Tone::Busy),
        (Read::Ready(Status::Pending { platform, .. }), _) => (
            format!("Approve the {} on this Mac", target(platform)),
            Tone::Attention,
        ),
        (Read::Ready(Status::Active { platform, .. }), _) => (
            format!("{mode} · {} · Active", target(platform)),
            Tone::Good,
        ),
        (
            Read::Ready(Status::Paused {
                platform, reason, ..
            }),
            _,
        ) => (
            format!(
                "{mode} · {} · {}",
                target(platform),
                match reason {
                    PauseReason::UserTakeover => "Stepped back",
                    PauseReason::ForegroundRequired => "Waiting for window focus",
                    PauseReason::FileChooser => "File picker needs you",
                    PauseReason::Dialog => "Dialog needs you",
                    PauseReason::Captcha => "CAPTCHA needs you",
                    PauseReason::Sensitive => "Private field needs you",
                    PauseReason::Protected => "Protected app needs you",
                    PauseReason::PlannerOffline => "Planner offline",
                }
            ),
            Tone::Attention,
        ),
        (Read::Ready(Status::Stopped { .. }), _) => ("Control ended".into(), Tone::Idle),
        (Read::Failed(_), _) => ("Live control status could not be read".into(), Tone::Failed),
        (Read::Loading, _) => ("Checking live control…".into(), Tone::Busy),
        _ if view.live.as_ref().is_some_and(|live| live.unsupported) => (
            "This Mac reports background control only".into(),
            Tone::Idle,
        ),
        _ => ("Choose a target and mode".into(), Tone::Idle),
    }
}

#[derive(Clone, Copy)]
enum Tone {
    Good,
    Busy,
    Attention,
    Failed,
    Idle,
}

fn mark(
    label: impl Into<gpui::SharedString>,
    tone: Tone,
    palette: presentation::ShellPalette,
) -> Div {
    let (ink, dot) = match tone {
        Tone::Good => (palette.success_ink, palette.success_graphic),
        Tone::Busy => (palette.current_ink, palette.accent_graphic),
        Tone::Attention => (palette.warning_ink, palette.warning_graphic),
        Tone::Failed => (palette.danger_ink, palette.danger_graphic),
        Tone::Idle => (palette.secondary_ink, palette.tertiary_ink),
    };
    shell::state_mark(label, ink, dot)
}

fn phase_tone(phase: Phase) -> Tone {
    match phase {
        Phase::Verified => Tone::Good,
        Phase::Offered | Phase::Dispatched => Tone::Busy,
        Phase::Unverified | Phase::Uncertain => Tone::Attention,
        Phase::Failed => Tone::Failed,
    }
}

pub(super) fn panel(
    model: &Model,
    correction: Option<AnyElement>,
    palette: presentation::ShellPalette,
    emit: Rc<dyn Fn(Action)>,
) -> gpui::Stateful<Div> {
    let view = model.view;
    let owner = &view.owner;
    let send = |command| Action::Send(owner.clone(), command);
    let (status, tone) = status_line(model);
    let mut stops = div().flex().items_center().gap_1().flex_wrap();
    if model.open
        && view.busy.is_none()
        && let Some(generation) = view.controlled()
    {
        stops = stops.child(match &view.status {
            Read::Ready(Status::Active { .. }) => button(
                "live-takeover",
                "Take over",
                None,
                send(Command::Pause(generation.clone())),
                &emit,
                palette,
            ),
            _ => button(
                "live-resume",
                "Resume",
                None,
                send(Command::Resume(generation.clone())),
                &emit,
                palette,
            ),
        });
    }
    if model.open && view.controlled().is_some() {
        stops = stops.child(
            if model.voice == &Voice::Off || matches!(model.voice, Voice::Failed(_)) {
                if model.voice_ready {
                    button(
                        "live-listen",
                        "Listen",
                        None,
                        Action::Listen(owner.clone()),
                        &emit,
                        palette,
                    )
                } else {
                    let issue = model
                        .voice_setup_issue
                        .as_deref()
                        .unwrap_or(crate::meeting::VOICE_DISABLED_TOOLTIP);
                    gpui_view::disabled_button(
                        "live-listen".into(),
                        "Listen",
                        format!("Listen: {issue}"),
                    )
                    .debug_selector(|| "live-listen".into())
                    .opacity(0.5)
                    .tooltip(super::icons::hint(issue, palette))
                }
            } else {
                button(
                    "live-end-voice",
                    "End voice",
                    None,
                    Action::EndVoice,
                    &emit,
                    palette,
                )
            },
        );
    }
    if let Some(generation) = view.controlled()
        && !matches!(view.busy, Some(Mutation::Stop | Mutation::StopAction))
    {
        stops = stops.child(button(
            "live-stop-action",
            "Stop action",
            None,
            send(Command::StopAction(generation.clone())),
            &emit,
            palette,
        ));
    }
    if let Some(generation) = engaged(view)
        && view.busy != Some(Mutation::Stop)
    {
        stops = stops.child(
            button(
                "live-stop-control",
                "Stop control",
                None,
                send(Command::Stop(generation.clone())),
                &emit,
                palette,
            )
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(rgb(palette.danger_ink)),
        );
    }
    let head = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_baseline()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_size(px(16.))
                        .child(ENTRY_LABEL),
                )
                .when_some(
                    view.live
                        .as_ref()
                        .and_then(|live| live.machine.clone())
                        .or_else(|| {
                            view.report
                                .as_ref()
                                .and_then(|report| report.machine.clone())
                        }),
                    |head, machine| {
                        head.child(
                            div()
                                .scene_probe("live-machine")
                                .debug_selector(|| "live-machine".into())
                                .id("live-machine")
                                .truncate()
                                .font_family("Menlo")
                                .text_size(px(11.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(format!("on {machine}")),
                        )
                    },
                ),
        )
        .child(button(
            "live-close",
            if model.open { "Hide" } else { "Open" },
            None,
            if model.open {
                Action::Close
            } else {
                Action::Toggle
            },
            &emit,
            palette,
        ));
    let strip = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .flex_wrap()
        .child(
            div()
                .scene_probe("live-status")
                .debug_selector(|| "live-status".into())
                .id("live-status")
                .role(Role::Status)
                .min_w_0()
                .child(mark(status, tone, palette)),
        )
        .child(stops);
    let frame = |top: Div, details: Option<Div>| {
        div()
            .debug_selector(|| "live-control".into())
            .id("live-control")
            .scene_probe("live-control-panel")
            .role(Role::Group)
            .aria_label(ENTRY_LABEL)
            .absolute()
            .right_0()
            .bottom(gpui::relative(1.))
            .mb_2()
            .w(px(420.))
            .max_w_full()
            .max_h(model.height)
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .bg(rgb(palette.sheet))
            .border_1()
            .border_color(rgb(palette.subtle))
            .occlude()
            .shadow(shell::lifted(palette))
            .child(top)
            .when_some(details, |frame, details| {
                frame.child(
                    div()
                        .id("live-details")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(details),
                )
            })
    };
    let top = column().gap_2().child(head).child(strip);
    if !model.open {
        return frame(top, None);
    }
    let mut body = column().gap_2();
    if view.can_request() {
        let needs = Needs {
            target: model.target,
            mode: model.mode,
            voice: false,
        };
        let report = view.report.clone().unwrap_or_default();
        let gaps = gaps(&report, model.microphone, needs);
        let blocked = blocks_control(&report, &gaps);
        let row = |items: Div| items.flex().gap_1().flex_wrap();
        body = body
            .child(panels::caps("Target", palette))
            .child(row(div()).children(Target::ALL.map(|target| {
                button(
                    match target {
                        Target::MacWindow => "live-target-mac",
                        Target::ChromeTab => "live-target-chrome",
                    },
                    target.label(),
                    Some(model.target == target),
                    Action::Target(target),
                    &emit,
                    palette,
                )
            })))
            .child(panels::caps("Mode", palette))
            .child(row(div()).children(Mode::ALL.map(|mode| {
                button(
                    match mode {
                        Mode::WorkWithMe => "live-mode-attended",
                        Mode::Background => "live-mode-background",
                        Mode::ShowMe => "live-mode-show-me",
                    },
                    mode.label(),
                    Some(model.mode == mode),
                    Action::Mode(mode),
                    &emit,
                    palette,
                )
            })))
            .when(!gaps.is_empty(), |body| {
                body.child(
                    column()
                        .scene_probe("live-gaps")
                        .debug_selector(|| "live-gaps".into())
                        .id("live-gaps")
                        .role(Role::Alert)
                        .gap_1()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(rgb(palette.warning_ink))
                        .children(gaps.iter().map(|gap| div().child(gap.message.clone()))),
                )
            });
        let request = request(model.target);
        body = body.child(div().flex().justify_end().child(if blocked {
            gpui_view::disabled_button("live-start".into(), "Choose target", "Choose target".into())
        } else {
            button(
                "live-start",
                "Choose target",
                None,
                send(Command::Live(request, model.mode)),
                &emit,
                palette,
            )
            .bg(rgb(palette.accent_solid))
            .text_color(rgb(palette.on_accent))
        }));
    }
    if view.controlled().is_some() {
        let task = view.live.as_ref().and_then(|live| live.task.as_ref());
        let listening = matches!(model.voice, Voice::Listening | Voice::Speaking);
        let shared = view
            .report
            .as_ref()
            .and_then(|report| report.destinations.get("visual"))
            .and_then(|visual| visual["kind"].as_str())
            .is_some_and(|kind| kind == "local" || kind == "remote");
        let indicators = div()
            .flex()
            .gap_3()
            .flex_wrap()
            .child(
                div()
                    .scene_probe("live-mic")
                    .debug_selector(|| "live-mic".into())
                    .id("live-mic")
                    .role(Role::Status)
                    .child(mark(
                        match model.voice {
                            Voice::Listening => "Listening",
                            Voice::Speaking => "Speaking",
                            Voice::Off => "Microphone off",
                            Voice::Failed(_) => "Voice unavailable",
                        },
                        if listening { Tone::Good } else { Tone::Idle },
                        palette,
                    )),
            )
            .child(
                div()
                    .scene_probe("live-screen")
                    .debug_selector(|| "live-screen".into())
                    .id("live-screen")
                    .role(Role::Status)
                    .child(mark(
                        if shared {
                            "Screen shared for planning"
                        } else {
                            "Screen not shared"
                        },
                        if shared { Tone::Attention } else { Tone::Idle },
                        palette,
                    )),
            );
        let step = task
            .and_then(|task| task.step.clone())
            .unwrap_or_else(|| "Waiting for the next step".into());
        body = body
            .child(indicators)
            .child(
                div()
                    .scene_probe("live-step")
                    .debug_selector(|| "live-step".into())
                    .id("live-step")
                    .flex()
                    .gap_2()
                    .child(panels::caps("Now", palette))
                    .child(div().min_w_0().truncate().child(step)),
            )
            .when_some(
                task.and_then(|task| task.outcome.map(|phase| (phase, task.summary.clone()))),
                |body, (phase, summary)| {
                    body.child(
                        div()
                            .scene_probe("live-outcome")
                            .debug_selector(|| "live-outcome".into())
                            .id("live-outcome")
                            .flex()
                            .gap_2()
                            .min_w_0()
                            .child(mark(phase.label(), phase_tone(phase), palette))
                            .when_some(summary, |row, summary| {
                                row.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(summary),
                                )
                            }),
                    )
                },
            )
            .when(task.is_some_and(|task| task.decisions > 0), |body| {
                body.child(
                    div()
                        .scene_probe("live-decision")
                        .debug_selector(|| "live-decision".into())
                        .id("live-decision")
                        .role(Role::Alert)
                        .text_color(rgb(palette.warning_ink))
                        .child("Approve or decline the next step on this Mac"),
                )
            });
        let heard = model.transcript.stable();
        let partial = model.transcript.partial();
        body = body.child(
            column()
                .scene_probe("live-transcript")
                .debug_selector(|| "live-transcript".into())
                .id("live-transcript")
                .gap_1()
                .min_h(px(20.))
                .when(!heard.is_empty(), |column| {
                    column.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().min_w_0().truncate().child(format!("“{heard}”")))
                            .child(button(
                                "live-edit-heard",
                                "Edit",
                                None,
                                Action::EditHeard,
                                &emit,
                                palette,
                            )),
                    )
                })
                .when(!partial.is_empty(), |column| {
                    column.child(
                        div()
                            .truncate()
                            .text_color(rgb(palette.tertiary_ink))
                            .child(partial.to_owned()),
                    )
                }),
        );
        body = body.when_some(correction, |body, field| {
            body.child(
                div()
                    .scene_probe("live-correction")
                    .child(panels::field_frame(field, palette)),
            )
        });
        body = body.when_some(
            match model.voice {
                Voice::Failed(message) => Some(message.clone()),
                _ => None,
            },
            |body, message| {
                body.child(
                    div()
                        .scene_probe("live-voice-failed")
                        .debug_selector(|| "live-voice-failed".into())
                        .id("live-voice-failed")
                        .role(Role::Alert)
                        .text_size(px(12.))
                        .text_color(rgb(palette.danger_ink))
                        .child(format!("{message} Typed corrections still work.")),
                )
            },
        );
    }
    if let Some(notice) = view.notice {
        body = body.child(
            div()
                .scene_probe("live-notice")
                .debug_selector(|| "live-notice".into())
                .id("live-notice")
                .role(Role::Alert)
                .text_color(rgb(palette.secondary_ink))
                .child(notice),
        );
    }
    let voice = match model.voice {
        Voice::Listening | Voice::Speaking => Some("on this Mac"),
        _ => None,
    };
    body = body.child(
        div()
            .scene_probe("live-voice-route")
            .debug_selector(|| "live-voice-route".into())
            .id("live-voice-route")
            .font_family("Menlo")
            .text_size(px(11.))
            .text_color(rgb(if model.voice_ready {
                palette.success_ink
            } else {
                palette.warning_ink
            }))
            .child(format!("Shared voice: {}", model.voice_route)),
    );
    body = body.child(
        div()
            .scene_probe("live-routes")
            .debug_selector(|| "live-routes".into())
            .id("live-routes")
            .flex()
            .gap_x_3()
            .flex_wrap()
            .font_family("Menlo")
            .text_size(px(11.))
            .text_color(rgb(palette.secondary_ink))
            .children(
                view.report
                    .clone()
                    .unwrap_or_default()
                    .routes(voice)
                    .into_iter()
                    .map(|route| div().child(route)),
            ),
    );
    frame(top, Some(body))
}

#[cfg(test)]
mod tests;
