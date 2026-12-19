use super::{Action as HostAction, *};
use crate::interaction::{Command, Owner, PauseReason, Platform, Status, View};
use crate::live_control::{ENTRY_LABEL, Escapes, Listening, Mode, Transcript};
use ycoding_client::voice_device::LiveVoiceEvent;

const PILL_CAPTION: usize = 160;

#[derive(Clone)]
pub(super) enum Action {
    Toggle,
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

#[derive(Default)]
pub(super) struct Panel {
    pub(super) voice: Voice,
    pub(super) transcript: Transcript,
    escapes: Escapes,
    active: Option<Active>,
    generation: u64,
    voice_request: Option<bool>,
    pill_seen: Option<(Owner, u64)>,
}

impl Panel {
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

fn pill_available(view: &View) -> bool {
    view.can_request() && view.report.as_ref().is_some_and(|report| report.pill)
}

fn pill_unavailable_reason(view: &View) -> &'static str {
    match &view.status {
        Read::Loading => "Live control is checking availability…",
        Read::Failed(_) => "Live control status could not be read.",
        Read::Ready(Status::Pending { .. } | Status::Active { .. } | Status::Paused { .. }) => {
            "Live control is already active on this Mac."
        }
        _ if !view.report.as_ref().is_some_and(|report| report.pill) => {
            "Live control is unavailable on this connection."
        }
        _ => "Live control is not available right now.",
    }
}

fn entry_tooltip(view: &View, voice_ready: bool, voice_issue: &str) -> String {
    if !pill_available(view) && view.controlled().is_none() {
        return format!("{ENTRY_LABEL}. {}", pill_unavailable_reason(view));
    }
    if !voice_ready {
        return format!("{ENTRY_LABEL}. {voice_issue}");
    }
    ENTRY_LABEL.to_owned()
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

    pub(super) fn live_holds_voice(&self) -> bool {
        self.live.active.is_some() || self.live_view().and_then(View::engaged).is_some()
    }

    pub(super) fn sync_live(&mut self, _window: &mut Window, _cx: &mut App) {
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
            self.live.voice_request = None;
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
        if view.controlled().is_none()
            && self.live.active.is_some()
            && matches!(view.status, Read::Failed(_))
        {
            self.live.end_voice();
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
            Action::Toggle if view.as_ref().is_some_and(pill_available) => {
                self.dispatch(Intent::Interaction(
                    view.expect("live view").owner.clone(),
                    Command::OpenPill(Mode::WorkWithMe),
                ));
            }
            Action::Toggle => {
                if let Some(view) = view {
                    self.notice = Some(pill_unavailable_reason(&view).into());
                    self.dispatch(Intent::Interaction(view.owner, Command::Refresh));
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
                    && let Some(generation) = view.engaged()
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
        let view = self.live_view()?;
        let hint = entry_tooltip(view, self.voice_ready(), self.voice_setup_issue());
        Some(
            self.icon_chip(
                "live-control-entry",
                ENTRY_LABEL,
                super::icons::Icon::Hand,
                palette,
                HostAction::Live(Action::Toggle),
            )
            .tooltip(super::icons::hint(&hint, palette)),
        )
    }
}

#[cfg(test)]
mod tests;
