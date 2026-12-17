use super::{Action as HostAction, *};
use crate::voice::{Conversation, Provider, Scope, State as VoiceState};

fn entry_label(active: bool) -> &'static str {
    if active {
        "End voice chat"
    } else {
        "Start voice chat"
    }
}

fn mute_label(muted: bool) -> &'static str {
    if muted {
        "Unmute microphone"
    } else {
        "Mute microphone"
    }
}

pub(super) fn provider_label(provider: Provider) -> &'static str {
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
    Mute(u64, bool),
    Interrupt(u64),
}

struct Active {
    conversation: Box<dyn Conversation>,
    _reader: gpui::Task<()>,
}

pub(super) struct Voice {
    scope: Option<Scope>,
    pub(super) choice: Provider,
    state: Option<VoiceState>,
    generation: u64,
    active: Option<Active>,
    stopping: bool,
    mute_pending: Option<bool>,
    pub(super) entry_focus: FocusHandle,
}

impl Voice {
    pub(super) fn new(choice: Provider, cx: &App) -> Self {
        Self {
            scope: None,
            choice,
            state: None,
            generation: 0,
            active: None,
            stopping: false,
            mute_pending: None,
            entry_focus: cx.focus_handle().tab_stop(true),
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
            None => "Voice chat is off.",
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

    pub(super) fn sync_voice_scope(&mut self) {
        if self.voice.open() && self.voice.scope != self.voice_scope() {
            self.voice.close();
        }
    }

    pub(super) fn voice_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        self.sync_voice_scope();
        match action {
            Action::Toggle(scope)
                if self.voice_scope().as_ref() == Some(&scope) && !self.live_holds_voice() =>
            {
                match self.voice.active.as_ref() {
                    Some(_) if self.voice.stopping => {}
                    Some(active) => {
                        active.conversation.stop();
                        self.voice.stopping = true;
                        self.announce_voice(cx);
                    }
                    None => {
                        self.voice.scope = Some(scope);
                        self.start_voice(window, cx);
                    }
                }
            }
            Action::Close if self.voice.open() => {
                self.voice.close();
                window.focus(&self.voice.entry_focus, cx);
            }
            Action::Choose(choice) => {
                self.voice.choice = choice;
                if preferences::save_voice_provider(
                    &self.layout_path.with_file_name("voice.json"),
                    choice,
                )
                .is_err()
                {
                    self.notice = Some(
                        "The voice provider could not be saved. It applies only to this window."
                            .into(),
                    );
                }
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
            _ => {}
        }
    }

    fn start_voice(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        let Some(scope) = self.voice.scope.clone().filter(|scope| {
            self.voice.active.is_none() && self.voice_scope().as_ref() == Some(scope)
        }) else {
            return;
        };
        let choice = self.voice.choice;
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
        if matches!(state, VoiceState::Ended) {
            self.voice.state = Some(state);
            self.announce_voice(cx);
            self.voice.close();
            return;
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
        let active = self.voice.active.is_some();
        let label = entry_label(active);
        let ink = if self.voice.failed() {
            palette.danger_graphic
        } else if !active {
            palette.secondary_ink
        } else if self.voice.stopping || matches!(self.voice.state, Some(VoiceState::Connecting)) {
            palette.accent_graphic
        } else {
            palette.success_graphic
        };
        let sender = self.sender.clone();
        Some(
            gpui_view::action_button_with_body(
                "voice-entry".into(),
                super::icons::icon(super::icons::Icon::Microphone, 16., ink),
                label.into(),
                Some(active),
                Rc::new(move || {
                    let _ = sender.try_send(HostAction::Voice(Action::Toggle(scope.clone())));
                }),
            )
            .flex()
            .items_center()
            .justify_center()
            .size(px(26.))
            .p_0()
            .rounded(px(6.))
            .bg(rgb(if active {
                palette.current
            } else {
                palette.sheet
            }))
            .hover(move |style| style.bg(rgb(palette.hover)))
            .focus_visible(move |style| style.shadow(shell::glow(palette)))
            .when(self.live_holds_voice(), |entry| {
                entry.aria_label(format!("{label}, unavailable during live control"))
            })
            .track_focus(&self.voice.entry_focus)
            .tooltip(super::icons::hint(label, palette)),
        )
    }

    pub(super) fn voice_strip(&self, palette: presentation::ShellPalette) -> Option<Div> {
        if !self.voice.open() || self.voice.state.is_none() {
            return None;
        }
        let generation = self.voice.generation;
        let muted = self.voice.muted();
        let control = |id: &str, label: &str, pressed: Option<bool>, action| {
            self.button(id, label, pressed, HostAction::Voice(action))
                .hover(move |style| style.bg(rgb(palette.hover)))
                .h(px(28.))
                .py_0()
                .flex()
                .flex_none()
                .items_center()
        };
        Some(
            div()
                .scene_probe("voice-strip")
                .absolute()
                .left_0()
                .bottom(gpui::relative(1.))
                .mb_2()
                .max_w_full()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .rounded(px(8.))
                .bg(rgb(palette.sheet))
                .border_1()
                .border_color(rgb(palette.subtle))
                .occlude()
                .child(
                    div()
                        .scene_probe("voice-status")
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(13.))
                        .text_color(rgb(if self.voice.failed() {
                            palette.danger_ink
                        } else {
                            palette.secondary_ink
                        }))
                        .child(self.voice.status().to_owned()),
                )
                .when(self.voice.can_mute(), |strip| {
                    strip.child(control(
                        "voice-mute",
                        mute_label(muted),
                        Some(muted),
                        Action::Mute(generation, !muted),
                    ))
                })
                .when(
                    matches!(self.voice.state, Some(VoiceState::Speaking)) && !self.voice.stopping,
                    |strip| {
                        strip.child(control(
                            "voice-interrupt",
                            "Interrupt playback",
                            None,
                            Action::Interrupt(generation),
                        ))
                    },
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_microphone_names_its_toggle_and_mute_names_its_next_effect() {
        assert_eq!(entry_label(false), "Start voice chat");
        assert_eq!(entry_label(true), "End voice chat");
        assert_eq!(mute_label(false), "Mute microphone");
        assert_eq!(mute_label(true), "Unmute microphone");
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
