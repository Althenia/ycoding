use super::{Action as HostAction, *};
use crate::voice::{Conversation, Provider, Scope, State as VoiceState};

pub(super) const ENTRY_LABEL: &str = "Voice chat";
const MUTE: (&str, &str) = ("voice-mute", "Mute microphone");
const UNMUTE: (&str, &str) = ("voice-unmute", "Unmute microphone");

fn primary_control(active: bool) -> (&'static str, &'static str) {
    if active {
        ("voice-end", "End voice chat")
    } else {
        ("voice-start", "Start voice chat")
    }
}

fn provider_label(provider: Provider) -> &'static str {
    match provider {
        Provider::GeminiLive => "Gemini Live",
        Provider::OpenAIRealtime => "OpenAI Realtime",
    }
}

#[derive(Clone)]
pub(super) enum Action {
    Toggle(Scope),
    Close,
    Choose(Provider),
    Start(u64),
    Mute(u64, bool),
    Interrupt(u64),
    Stop(u64),
}

struct Active {
    conversation: Box<dyn Conversation>,
    _reader: gpui::Task<()>,
}

pub(super) struct Voice {
    scope: Option<Scope>,
    pub(super) choice: Option<Provider>,
    state: Option<VoiceState>,
    generation: u64,
    active: Option<Active>,
    stopping: bool,
    mute_pending: Option<bool>,
    pub(super) entry_focus: FocusHandle,
    panel_focus: FocusHandle,
    pub(super) provider_focus: FocusHandle,
    primary_focus: FocusHandle,
}

impl Voice {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            scope: None,
            choice: None,
            state: None,
            generation: 0,
            active: None,
            stopping: false,
            mute_pending: None,
            entry_focus: cx.focus_handle().tab_stop(true),
            panel_focus: cx.focus_handle(),
            provider_focus: cx.focus_handle().tab_stop(true),
            primary_focus: cx.focus_handle().tab_stop(true),
        }
    }

    pub(super) fn open(&self) -> bool {
        self.scope.is_some()
    }

    pub(super) fn close(&mut self) {
        self.stop();
        if self.scope.take().is_some() {
            self.generation = self.generation.wrapping_add(1);
        }
        self.choice = None;
        self.state = None;
    }

    fn stop(&mut self) {
        if let Some(active) = self.active.take()
            && !self.stopping
        {
            active.conversation.stop();
        }
        self.stopping = false;
        self.mute_pending = None;
    }

    fn accepts(&self, generation: u64) -> bool {
        self.active.is_some() && self.generation == generation
    }

    fn can_mute(&self) -> bool {
        self.active.is_some()
            && !self.stopping
            && self.mute_pending.is_none()
            && matches!(
                self.state,
                Some(VoiceState::Listening | VoiceState::Speaking | VoiceState::Muted)
            )
    }

    fn muted(&self) -> bool {
        matches!(self.state, Some(VoiceState::Muted))
    }

    pub(super) fn status(&self) -> &str {
        if self.stopping {
            return "Ending voice chat…";
        }
        match &self.state {
            None => {
                "Choose a provider, then Start voice chat. The microphone stays off until then. Your speech provider may charge separately."
            }
            Some(VoiceState::Connecting) => "Connecting…",
            Some(VoiceState::Listening) => "Listening",
            Some(VoiceState::Speaking) => "Speaking",
            Some(VoiceState::Muted) => "Microphone muted",
            Some(VoiceState::Failed(message)) => message,
            Some(VoiceState::Ended) => "Voice chat ended. The microphone is off.",
        }
    }

    fn failed(&self) -> bool {
        matches!(self.state, Some(VoiceState::Failed(_)))
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.stop();
    }
}

fn display_failure(message: &str) -> String {
    let safe = view::safe_text(message);
    let mut chars = safe
        .trim()
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch });
    let mut bounded = (&mut chars).take(120).collect::<String>();
    if chars.next().is_some() {
        bounded.push('…');
    }
    if bounded.trim().is_empty() {
        "Voice chat stopped without a reason from the device. Start voice chat to try again.".into()
    } else {
        bounded
    }
}

impl Desktop {
    fn voice_scope(&self) -> Option<Scope> {
        if self.meeting.is_some()
            || self.opening_session.is_some()
            || self.tools.is_some()
            || self.chrome_proposal.is_some()
            || self.system.is_some()
        {
            return None;
        }
        Scope::current(&self.state)
    }

    pub(super) fn sync_voice_scope(&mut self, window: &mut Window, cx: &mut App) {
        if self.voice.open() && self.voice.scope != self.voice_scope() {
            let had_focus = self.voice.panel_focus.contains_focused(window, cx);
            self.voice.close();
            if had_focus && composer_on_page(&self.state) {
                window.focus(&self.composer.focus_handle(cx), cx);
            }
        }
    }

    pub(super) fn voice_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        self.sync_voice_scope(window, cx);
        match action {
            Action::Toggle(scope) if self.voice_scope().as_ref() == Some(&scope) => {
                if self.voice.open() {
                    self.voice.close();
                    window.focus(&self.voice.entry_focus, cx);
                } else {
                    self.voice.scope = Some(scope);
                    window.focus(&self.voice.provider_focus, cx);
                }
            }
            Action::Close if self.voice.open() => {
                self.voice.close();
                window.focus(&self.voice.entry_focus, cx);
            }
            Action::Choose(choice) if self.voice.open() && self.voice.active.is_none() => {
                self.voice.choice = Some(choice);
            }
            Action::Start(generation) if generation == self.voice.generation => {
                self.start_voice(window, cx);
            }
            Action::Mute(generation, muted)
                if self.voice.accepts(generation)
                    && self.voice.can_mute()
                    && muted != self.voice.muted() =>
            {
                if let Some(active) = self.voice.active.as_ref() {
                    match active.conversation.mute(muted) {
                        Ok(()) => self.voice.mute_pending = Some(muted),
                        Err(error) => self.set_voice_state(VoiceState::Failed(error), cx),
                    }
                }
            }
            Action::Interrupt(generation)
                if self.voice.accepts(generation) && !self.voice.stopping =>
            {
                if let Some(active) = self.voice.active.as_ref()
                    && !matches!(self.voice.state, Some(VoiceState::Connecting))
                    && let Err(error) = active.conversation.interrupt()
                {
                    self.set_voice_state(VoiceState::Failed(error), cx);
                }
            }
            Action::Stop(generation) if self.voice.accepts(generation) && !self.voice.stopping => {
                if let Some(active) = self.voice.active.as_ref() {
                    active.conversation.stop();
                    self.voice.stopping = true;
                    self.announce_voice(cx);
                }
            }
            _ => {}
        }
    }

    fn start_voice(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        let Some(scope) = self.voice.scope.clone().filter(|scope| {
            self.voice.active.is_none() && self.voice_scope().as_ref() == Some(scope)
        }) else {
            return;
        };
        let Some(choice) = self.voice.choice else {
            return;
        };
        self.voice.generation = self.voice.generation.wrapping_add(1);
        let generation = self.voice.generation;
        let conversation = match self.application.start_voice(&scope, choice) {
            Ok(conversation) => conversation,
            Err(error) => {
                self.set_voice_state(VoiceState::Failed(error), cx);
                return;
            }
        };
        let events = conversation.events();
        let reader = cx.spawn_in(window, async move |root, cx| {
            loop {
                let state = events.recv().await.unwrap_or_else(|_| {
                    VoiceState::Failed("Voice connection closed unexpectedly. Try again.".into())
                });
                let terminal = matches!(state, VoiceState::Ended | VoiceState::Failed(_));
                let accepted = root.update_in(cx, |root, window, cx| {
                    let Some(desktop) = &mut root.0 else {
                        return false;
                    };
                    desktop.refresh(window, cx);
                    if !desktop.voice.accepts(generation) {
                        return false;
                    }
                    desktop.set_voice_state(state, cx);
                    cx.notify();
                    true
                });
                if terminal || !matches!(accepted, Ok(true)) {
                    break;
                }
            }
        });
        self.voice.active = Some(Active {
            conversation,
            _reader: reader,
        });
        self.set_voice_state(VoiceState::Connecting, cx);
    }

    fn set_voice_state(&mut self, mut state: VoiceState, cx: &App) {
        let prior_report = self.voice.status().to_owned();
        let terminal = matches!(state, VoiceState::Failed(_) | VoiceState::Ended);
        if self.voice.stopping && !terminal {
            return;
        }
        if let VoiceState::Failed(message) = &mut state {
            *message = display_failure(message);
        }
        if terminal {
            self.voice.stop();
        }
        if (matches!(state, VoiceState::Muted) && self.voice.mute_pending == Some(true))
            || (matches!(state, VoiceState::Listening | VoiceState::Speaking)
                && self.voice.mute_pending == Some(false))
        {
            self.voice.mute_pending = None;
        }
        let announce = !matches!(state, VoiceState::Speaking)
            && !(matches!(state, VoiceState::Listening)
                && matches!(self.voice.state, Some(VoiceState::Speaking)));
        self.voice.state = Some(state);
        if announce && self.voice.status() != prior_report {
            self.announce_voice(cx);
        }
    }

    fn announce_voice(&self, cx: &App) {
        if !offscreen_fixture(cx) {
            appkit::announce(
                self.composer.native_window(),
                self.voice.status(),
                self.voice.failed(),
            );
        }
    }

    pub(super) fn voice_entry(
        &self,
        palette: presentation::ShellPalette,
    ) -> Option<gpui::Stateful<Div>> {
        let scope = self.voice_scope()?;
        let open = self.voice.open();
        Some(
            self.icon_chip(
                "voice-entry",
                ENTRY_LABEL,
                super::icons::Icon::Microphone,
                palette,
                HostAction::Voice(Action::Toggle(scope)),
            )
            .aria_expanded(open)
            .track_focus(&self.voice.entry_focus)
            .tooltip(super::icons::hint(ENTRY_LABEL, palette))
            .when(open, |entry| entry.bg(rgb(palette.current))),
        )
    }

    pub(super) fn voice_panel(&self, palette: presentation::ShellPalette) -> Option<Div> {
        if !self.voice.open() {
            return None;
        }
        let active = self.voice.active.is_some();
        let generation = self.voice.generation;
        let action = |id: &str, label: &str, pressed: Option<bool>, enabled: bool, action| {
            if enabled {
                let primary = id == "voice-start";
                self.button(id, label, pressed, HostAction::Voice(action))
                    .hover(move |style| {
                        if primary {
                            style.shadow(shell::glow(palette))
                        } else {
                            style.bg(rgb(palette.hover))
                        }
                    })
            } else {
                gpui_view::disabled_button(id.into(), label, label.into())
            }
            .h(px(28.))
            .py_0()
            .flex()
            .flex_none()
            .items_center()
        };
        let (primary_id, primary_label) = primary_control(active);
        let primary = if active {
            action(
                primary_id,
                primary_label,
                None,
                !self.voice.stopping,
                Action::Stop(generation),
            )
            .text_color(rgb(palette.danger_ink))
        } else {
            action(
                primary_id,
                primary_label,
                None,
                self.voice.choice.is_some(),
                Action::Start(generation),
            )
            .when(self.voice.choice.is_some(), |button| {
                button
                    .bg(rgb(palette.accent_solid))
                    .text_color(rgb(palette.on_accent))
            })
        }
        .track_focus(&self.voice.primary_focus);
        let providers = div().flex().gap_2().children(
            [
                ("voice-gemini", Provider::GeminiLive),
                ("voice-openai", Provider::OpenAIRealtime),
            ]
            .map(|(id, choice)| {
                let selected = self.voice.choice == Some(choice);
                action(
                    id,
                    provider_label(choice),
                    Some(selected),
                    !active,
                    Action::Choose(choice),
                )
                .when(choice == Provider::GeminiLive && !active, |button| {
                    button.track_focus(&self.voice.provider_focus)
                })
                .border_1()
                .border_color(rgb(if selected {
                    palette.accent_graphic
                } else {
                    palette.subtle
                }))
                .when(selected, |button| {
                    button
                        .bg(rgb(palette.current))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.current_ink))
                })
            }),
        );
        let muted = self.voice.muted();
        Some(
            column()
                .scene_probe("voice-panel")
                .absolute()
                .left_0()
                .bottom(gpui::relative(1.))
                .mb_2()
                .w(px(372.))
                .max_w_full()
                .p_3()
                .gap_2()
                .rounded(px(8.))
                .bg(rgb(palette.sheet))
                .border_1()
                .border_color(rgb(palette.subtle))
                .occlude()
                .shadow(shell::lifted(palette))
                .track_focus(&self.voice.panel_focus)
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_size(px(16.))
                                .child(ENTRY_LABEL),
                        )
                        .child(
                            action("voice-close", "Close", None, true, Action::Close)
                                .aria_label("Close voice chat"),
                        ),
                )
                .child(
                    div()
                        .text_color(rgb(palette.secondary_ink))
                        .font_family("Menlo")
                        .text_size(px(11.))
                        .child("PROVIDER"),
                )
                .child(providers)
                .child(
                    div()
                        .scene_probe("voice-status")
                        .h(px(54.))
                        .overflow_hidden()
                        .line_height(px(17.))
                        .text_color(rgb(if self.voice.failed() {
                            palette.danger_ink
                        } else {
                            palette.secondary_ink
                        }))
                        .child(self.voice.status().to_owned()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(action(
                            MUTE.0,
                            MUTE.1,
                            None,
                            self.voice.can_mute() && !muted,
                            Action::Mute(generation, true),
                        ))
                        .child(action(
                            UNMUTE.0,
                            UNMUTE.1,
                            None,
                            self.voice.can_mute() && muted,
                            Action::Mute(generation, false),
                        ))
                        .child(action(
                            "voice-interrupt",
                            "Interrupt playback",
                            None,
                            active
                                && !self.voice.stopping
                                && !matches!(self.voice.state, Some(VoiceState::Connecting)),
                            Action::Interrupt(generation),
                        ))
                        .child(div().flex_1())
                        .child(primary)
                        .flex_wrap(),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_chat_controls_name_each_separate_action() {
        assert_eq!(ENTRY_LABEL, "Voice chat");
        assert_eq!(primary_control(false), ("voice-start", "Start voice chat"));
        assert_eq!(primary_control(true), ("voice-end", "End voice chat"));
        assert_eq!(MUTE, ("voice-mute", "Mute microphone"));
        assert_eq!(UNMUTE, ("voice-unmute", "Unmute microphone"));
    }

    #[test]
    fn voice_failure_is_redacted_and_bounded_without_cutting_a_character() {
        let display = display_failure(&format!("token=synthetic\n{}", "声".repeat(140)));
        assert!(display.starts_with("token=[REDACTED] "));
        assert_eq!(display.chars().count(), 121);
        assert!(display.ends_with('…'));
        assert_eq!(
            display_failure("\t\n"),
            "Voice chat stopped without a reason from the device. Start voice chat to try again."
        );
    }
}
