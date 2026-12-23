use super::{Action as HostAction, *};
use crate::voice::{Conversation, Scope, State as VoiceState};
use crate::voice_audio::{Cloud, Destination, Gate, LOCAL_ONLY_CHAT, Lookup, Prefs};

const SAVED_SHOWN: Duration = Duration::from_secs(6);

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

#[derive(Clone)]
pub(super) enum Action {
    Toggle(Scope),
    Close,
    Lab(super::voice_lab::Action),
    Prefer(crate::voice_audio::Persona, crate::voice_audio::Cue),
    Sample,
    Output(Option<crate::voice_audio::OutputChoice>),
    Mute(u64, bool),
    Interrupt(u64),
    Confirm(Destination),
    Dismiss,
    Retry,
    UseCloud(Cloud),
}

pub(super) enum Disclosure {
    Checking,
    Local,
    Blocked(String),
    Confirm(Destination),
}

struct Active {
    conversation: Box<dyn Conversation>,
    route: crate::voice_audio::VoiceRoute,
    _reader: gpui::Task<()>,
}

pub(super) struct Voice {
    scope: Option<Scope>,
    preview_scope: Option<Scope>,
    preference_path: Option<PathBuf>,
    initial_prefs: Prefs,
    preview_revision: Option<u64>,
    preview_route: Option<crate::voice_audio::VoiceRoute>,
    pub(super) cue: Option<crate::appkit::audition::Player>,
    pub(super) cued: Vec<crate::voice_audio::CueKind>,
    silent: bool,
    pub(super) prefs: Prefs,
    pub(super) lab: Option<super::voice_lab::LabHost>,
    pub(super) tryout: Option<super::voice_lab::Tryout>,
    pub(super) saved: Option<(String, gpui::Task<()>)>,
    pub(super) gate: Option<(Scope, Disclosure)>,
    confirmed: Option<(u64, Destination)>,
    state: Option<VoiceState>,
    generation: u64,
    active: Option<Active>,
    stopping: bool,
    mute_pending: Option<bool>,
    pub(super) entry_focus: FocusHandle,
    caps_key: Option<(u64, Option<String>)>,
}

impl Voice {
    pub(super) fn new(prefs: Prefs, cx: &App) -> Self {
        use_output(&prefs);
        Self {
            scope: None,
            preview_scope: None,
            preference_path: None,
            initial_prefs: prefs.clone(),
            preview_revision: None,
            preview_route: None,
            cue: None,
            cued: Vec::new(),
            silent: offscreen_fixture(cx),
            prefs,
            lab: None,
            tryout: None,
            saved: None,
            gate: None,
            confirmed: None,
            state: None,
            generation: 0,
            active: None,
            stopping: false,
            mute_pending: None,
            entry_focus: cx.focus_handle().tab_stop(true),
            caps_key: None,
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

    pub(super) fn can_mute(&self) -> bool {
        self.active.is_some()
            && !self.stopping
            && self.mute_pending.is_none()
            && matches!(
                self.state,
                Some(VoiceState::Listening | VoiceState::Speaking | VoiceState::Muted)
            )
    }

    pub(super) fn muted(&self) -> bool {
        matches!(self.state, Some(VoiceState::Muted))
    }

    pub(super) fn active(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn stopping(&self) -> bool {
        self.stopping
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn state(&self) -> Option<&VoiceState> {
        self.state.as_ref()
    }

    pub(super) fn report(&self) -> String {
        match (&self.state, self.stopping) {
            (Some(VoiceState::Connecting), false) if self.confirmed.is_some() => self
                .confirmed
                .as_ref()
                .map_or_else(String::new, |(_, dest)| dest.disclosure()),
            _ => self.status().to_owned(),
        }
    }

    fn confirmed_destination(&self, revision: u64) -> Option<&Destination> {
        self.confirmed
            .as_ref()
            .and_then(|(rev, dest)| (*rev == revision).then_some(dest))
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

    pub(super) fn failed(&self) -> bool {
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
    pub(super) fn cue(&mut self, kind: crate::voice_audio::CueKind) {
        use crate::voice_audio::{self, Cue};
        let cue = self.voice.prefs.cue;
        if cue == Cue::Off
            || self.voice.lab.is_some()
            || self.voice.tryout.is_some()
            || self.voice.cue.as_ref().is_some_and(|p| p.playing())
        {
            return;
        }
        if self.voice.cued.len() == 64 {
            self.voice.cued.remove(0);
        }
        self.voice.cued.push(kind);
        if self.voice.silent {
            return;
        }
        let samples = voice_audio::cue_samples(cue, kind);
        self.voice.cue = crate::appkit::audition::Player::play(
            &voice_audio::wav(&samples, voice_audio::CUE_RATE),
            1.,
            0.5,
        )
        .ok();
    }

    pub(super) fn voice_scope(&self) -> Option<Scope> {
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

    pub(super) fn voice_capabilities(&self) -> Option<&crate::meeting::Capabilities> {
        let rev = self.state.connection.revision()?;
        let caps = self.state.meeting.capabilities.as_ref()?;
        match self.state.meeting.capabilities_revision {
            Some(caps_rev) if caps_rev == rev => Some(caps),
            None if self.state.meeting.connection == Some(rev) => Some(caps),
            _ => None,
        }
    }

    pub(super) fn voice_route(&self) -> Option<crate::voice_audio::VoiceRoute> {
        self.voice.prefs.resolve_route(self.voice_capabilities()?)
    }

    pub(super) fn voice_ready(&self) -> bool {
        self.voice_capabilities()
            .is_some_and(crate::meeting::Capabilities::voice_ready)
    }

    pub(super) fn voice_setup_issue(&self) -> &str {
        self.voice_capabilities().map_or(
            crate::meeting::VOICE_DISABLED_TOOLTIP,
            crate::meeting::Capabilities::voice_issue,
        )
    }

    pub(super) fn meeting_ready(&self) -> bool {
        self.voice_capabilities()
            .is_some_and(crate::meeting::Capabilities::meeting_ready)
    }

    pub(super) fn meeting_setup_issue(&self) -> &str {
        self.voice_capabilities().map_or(
            crate::meeting::MEETING_DISABLED_TOOLTIP,
            crate::meeting::Capabilities::meeting_issue,
        )
    }

    pub(super) fn sync_meeting_capabilities(&mut self) {
        let Some(revision) = self.state.connection.revision() else {
            self.voice.caps_key = None;
            return;
        };
        let directory = self
            .state
            .chat
            .session
            .as_ref()
            .and_then(|s| s.directory.clone())
            .or_else(|| self.draft.directory.clone());
        let key = (revision, directory.clone());
        if self.voice.caps_key.as_ref() != Some(&key) {
            self.voice.caps_key = Some(key);
            self.dispatch(Intent::LoadMeetingCapabilities(directory));
        }
    }

    pub(super) fn voice_preference_path(&self) -> PathBuf {
        if self.voice.silent {
            return self.layout_path.with_file_name("voice.json");
        }
        crate::voice_audio::runtime_path(
            &self.layout_path,
            self.state
                .connection
                .mode
                .unwrap_or(self.state.settings.mode),
            self.state.settings.shared_endpoint.as_deref(),
        )
    }

    pub(super) fn sync_voice_scope(&mut self) {
        self.sync_meeting_capabilities();
        let revision = self.state.connection.revision();
        if revision.is_some() && self.voice.preview_revision != revision {
            let path = self.voice_preference_path();
            if self.voice.preference_path.as_ref() != Some(&path) {
                self.stop_auditions();
                self.voice.gate = None;
                self.voice.confirmed = None;
                self.voice.lab = None;
                self.voice.prefs = Prefs::load_runtime(&path, &self.voice.initial_prefs)
                    .unwrap_or_else(|message| {
                        self.notice = Some(message.to_owned());
                        Prefs::default()
                    });
                self.voice.preference_path = Some(path);
            }
        }
        let route = self.voice_capabilities().and_then(|caps| {
            self.voice
                .lab
                .as_ref()
                .map_or(&self.voice.prefs, |host| &host.lab.draft)
                .resolve_route(caps)
        });
        if self.voice.preview_revision != revision || self.voice.preview_route != route {
            self.stop_auditions();
            self.voice.preview_revision = revision;
            self.voice.preview_route = route;
        }
        if self
            .voice
            .confirmed
            .as_ref()
            .is_some_and(|(rev, _)| Some(*rev) != revision)
        {
            self.voice.confirmed = None;
        }
        let scope = self.voice_scope();
        if self.voice.preview_scope != scope {
            self.stop_auditions();
            self.voice.preview_scope = scope.clone();
        }
        if self.voice.open() && self.voice.scope != scope {
            self.voice.close();
        } else if self.voice.active.as_ref().is_some_and(|active| {
            !self
                .voice_capabilities()
                .is_some_and(|caps| active.route.available(caps))
        }) {
            self.voice.stop();
            self.voice.confirmed = None;
            self.voice.state = Some(VoiceState::Failed(
                "The voice account is unavailable. Choose an account in Voice & audio.".into(),
            ));
        }
        let Some((gate_scope, disclosure)) = &self.voice.gate else {
            return;
        };
        if Some(gate_scope) != scope.as_ref() {
            self.voice.gate = None;
        } else if matches!(disclosure, Disclosure::Checking) {
            let gate_scope = gate_scope.clone();
            self.show_gate(gate_scope, self.gate_for(false));
        } else if let Disclosure::Confirm(shown) = disclosure {
            let gate_scope = gate_scope.clone();
            let current = self.gate_for(false);
            let stale = match &current {
                Gate::Confirm(destination) | Gate::Start(destination) => destination != shown,
                Gate::Blocked(_) | Gate::Local => true,
                Gate::Wait => false,
            };
            if stale {
                self.show_gate(gate_scope, current);
            }
        }
    }

    pub(super) fn voice_machine(&self) -> &'static str {
        match self.state.connection.mode {
            Some(ui::Mode::Own) => "this Mac",
            _ => "the shared runtime",
        }
    }

    pub(super) fn gate_for(&self, confirmed: bool) -> Gate {
        if self.voice.prefs.source.cloud().is_none() {
            return Gate::Local;
        }
        let Some(revision) = self.state.connection.revision() else {
            return Gate::Blocked(self.voice_setup_issue().to_owned());
        };
        let Some(route) = self.voice_route() else {
            return Gate::Blocked(if self.voice_ready() {
                "Choose an available account in Voice & audio.".into()
            } else {
                self.voice_setup_issue().to_owned()
            });
        };
        if route.token.is_some() {
            let mut prefs = self.voice.prefs.clone();
            prefs.bind_route(&route);
            let destination =
                prefs.destination_with_profile(self.voice_machine(), route.label.as_deref());
            return if confirmed && self.voice.confirmed_destination(revision) == Some(&destination)
            {
                Gate::Start(destination)
            } else {
                Gate::Confirm(destination)
            };
        }
        let failed = match &self.state.voice_integrations {
            ui::Read::Failed(message) => Some(view::safe_text(message)),
            _ => None,
        };
        let lookup = match (self.voice_integrations(), &failed) {
            (Some(items), _) => Lookup::Ready(items),
            (None, Some(message)) => Lookup::Failed(message),
            (None, None) => Lookup::Pending,
        };
        self.voice.prefs.chat_gate_for_server(
            self.voice_machine(),
            lookup,
            confirmed
                .then(|| self.voice.confirmed_destination(revision))
                .flatten(),
            route.cloud,
            route.label.as_deref(),
        )
    }

    fn show_gate(&mut self, scope: Scope, gate: Gate) {
        let disclosure = match gate {
            Gate::Wait => {
                self.load_voice_integrations();
                Disclosure::Checking
            }
            Gate::Local => Disclosure::Local,
            Gate::Blocked(message) => Disclosure::Blocked(message),
            Gate::Confirm(destination) | Gate::Start(destination) => {
                Disclosure::Confirm(destination)
            }
        };
        self.voice.gate = Some((scope, disclosure));
    }

    fn begin_voice(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Root>) {
        if !self.voice_ready() {
            self.set_voice_state(VoiceState::Failed(self.voice_setup_issue().to_owned()), cx);
            return;
        }
        match self.gate_for(true) {
            Gate::Start(_) => {
                self.voice.gate = None;
                self.voice.scope = Some(scope);
                self.start_voice(window, cx);
            }
            gate => self.show_gate(scope, gate),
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
                    None if !self.voice_ready() => {
                        self.notice = Some(self.voice_setup_issue().to_owned());
                    }
                    None => self.begin_voice(scope, window, cx),
                }
            }
            Action::Confirm(shown) => {
                if self.voice.gate.as_ref().is_some_and(
                    |(_, gate)| matches!(gate, Disclosure::Confirm(current) if *current == shown),
                ) && let Some((scope, Disclosure::Confirm(destination))) = self.voice.gate.take()
                    && self.voice_scope().as_ref() == Some(&scope)
                    && !self.live_holds_voice()
                {
                    self.voice.confirmed = Some((scope.revision, destination));
                    window.focus(&self.voice.entry_focus, cx);
                    self.begin_voice(scope, window, cx);
                }
            }
            Action::Dismiss => {
                self.voice.gate = None;
                window.focus(&self.voice.entry_focus, cx);
            }
            Action::Retry => {
                if let Some((scope, _)) = self.voice.gate.take() {
                    self.show_gate(scope, Gate::Wait);
                }
            }
            Action::UseCloud(cloud) => {
                if let Some((scope, _)) = self.voice.gate.take() {
                    if self
                        .voice_capabilities()
                        .is_some_and(|caps| caps.voice_routes.is_some())
                    {
                        let screen = match cloud {
                            Cloud::GeminiLive => 28,
                            Cloud::OpenaiRealtime => 29,
                        };
                        self.open_voice_screen(screen, window, cx);
                        return;
                    }
                    self.voice.prefs.set_source(match cloud {
                        Cloud::GeminiLive => crate::voice_audio::Source::GeminiLive,
                        Cloud::OpenaiRealtime => crate::voice_audio::Source::OpenaiRealtime,
                    });
                    let saved = self.voice.prefs.save(&self.voice_preference_path());
                    self.voice.confirmed = None;
                    self.show_gate(scope, self.gate_for(false));
                    if saved.is_err() {
                        self.show_saved(
                            "Voice & audio could not be saved. The choice applies only to this window."
                                .into(),
                            window,
                            cx,
                        );
                    }
                }
            }
            Action::Close if self.voice.open() || self.voice.state.is_some() => {
                self.voice.close();
                window.focus(&self.voice.entry_focus, cx);
            }
            Action::Lab(action) => self.voice_lab_action(action, window, cx),
            Action::Output(choice) => {
                self.voice.prefs.output = choice;
                use_output(&self.voice.prefs);
                if self
                    .voice
                    .prefs
                    .save(&self.voice_preference_path())
                    .is_err()
                {
                    self.show_saved(
                        "Voice & audio could not be saved. The choice applies only to this window."
                            .into(),
                        window,
                        cx,
                    );
                }
                cx.notify();
            }
            Action::Sample => {
                self.voice_lab_action(super::voice_lab::Action::Open, window, cx);
                if let Some(sample) = self.voice.prefs.voice().map(str::to_owned) {
                    self.voice_lab_action(
                        super::voice_lab::Action::PreviewVoice(sample),
                        window,
                        cx,
                    );
                }
            }
            Action::Prefer(persona, cue) => {
                self.voice.prefs = preferred(&self.voice.prefs, persona, cue);
                if self
                    .voice
                    .prefs
                    .save(&self.voice_preference_path())
                    .is_err()
                {
                    self.show_saved(
                        "Voice & audio could not be saved. The choice applies only to this window."
                            .into(),
                        window,
                        cx,
                    );
                }
                cx.notify();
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
        let Some(route) = self.voice_route() else {
            self.set_voice_state(VoiceState::Failed(self.voice_setup_issue().to_owned()), cx);
            return;
        };
        let Some(scope) = self.voice.scope.clone().filter(|scope| {
            self.voice.active.is_none() && self.voice_scope().as_ref() == Some(scope)
        }) else {
            return;
        };
        let mut effective = self.voice.prefs.clone();
        effective.bind_route(&route);
        let expected =
            effective.destination_with_profile(self.voice_machine(), route.label.as_deref());
        if self.voice.confirmed_destination(scope.revision) != Some(&expected) {
            self.voice.confirmed = None;
            self.voice.scope = None;
            let gate = self.gate_for(false);
            self.show_gate(scope, gate);
            return;
        }
        self.voice.saved = None;
        self.stop_auditions();
        let mut selection = effective.selection();
        selection.bind(&route);
        selection.voice = expected.voice;
        self.voice.generation = self.voice.generation.wrapping_add(1);
        let generation = self.voice.generation;
        let conversation = match self.application.start_voice(&scope, &selection) {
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
            route,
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
        use crate::voice_audio::CueKind;
        match (&self.voice.state, &state) {
            (Some(VoiceState::Connecting | VoiceState::Muted), VoiceState::Listening) => {
                self.cue(CueKind::Listen)
            }
            (Some(VoiceState::Listening | VoiceState::Speaking), VoiceState::Muted) => {
                self.cue(CueKind::Pause)
            }
            (
                Some(VoiceState::Listening | VoiceState::Speaking | VoiceState::Muted),
                VoiceState::Ended,
            ) => self.cue(CueKind::Done),
            (_, VoiceState::Speaking | VoiceState::Failed(_)) => self.voice.cue = None,
            _ => {}
        }
        if let VoiceState::Failed(message) = &mut state {
            *message = display_failure(message);
        }
        if terminal {
            self.voice.stop();
        }
        if matches!(state, VoiceState::Ended) {
            self.voice.saved = None;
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
        self.voice.saved = None;
        self.voice.state = Some(state);
        if announce && self.voice.status() != prior_report {
            self.announce_voice(cx);
        }
    }

    pub(super) fn show_saved(
        &mut self,
        message: String,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        if !offscreen_fixture(cx) {
            appkit::announce(self.composer.native_window(), &message, false);
        }
        let clear = cx.spawn_in(window, async move |root, cx| {
            cx.background_executor().timer(SAVED_SHOWN).await;
            let _ = root.update(cx, |root, cx| {
                if let Some(desktop) = &mut root.0 {
                    desktop.voice.saved = None;
                    cx.notify();
                }
            });
        });
        self.voice.saved = Some((message, clear));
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
        let ready = self.voice_ready();
        let label = entry_label(active);
        if !active && !ready {
            let issue = self.voice_setup_issue();
            let settings = self.sender.clone();
            return Some(
                gpui_view::disabled_button("voice-entry".into(), "", format!("{label}: {issue}"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(26.))
                    .p_0()
                    .rounded(px(6.))
                    .bg(rgb(palette.sheet))
                    .opacity(0.5)
                    .child(super::icons::icon(
                        super::icons::Icon::Microphone,
                        16.,
                        palette.tertiary_ink,
                    ))
                    .on_mouse_down(gpui::MouseButton::Right, move |_, _, cx| {
                        let _ = settings.try_send(HostAction::Voice(Action::Lab(
                            super::voice_lab::Action::Open,
                        )));
                        cx.stop_propagation();
                    })
                    .track_focus(&self.voice.entry_focus)
                    .tooltip(super::icons::hint(issue, palette)),
            );
        }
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
        let settings = self.sender.clone();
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
            .on_mouse_down(gpui::MouseButton::Right, move |_, _, cx| {
                let _ = settings.try_send(HostAction::Voice(Action::Lab(
                    super::voice_lab::Action::Open,
                )));
                cx.stop_propagation();
            })
            .track_focus(&self.voice.entry_focus)
            .tooltip(super::icons::hint(label, palette)),
        )
    }

    pub(super) fn gate_strip(
        &self,
        disclosure: &Disclosure,
        palette: presentation::ShellPalette,
    ) -> Div {
        let (text, actions): (String, Vec<(&str, &str, Action)>) = match disclosure {
            Disclosure::Checking => (
                "Checking the API key profile before the microphone opens…".into(),
                vec![("voice-gate-cancel", "Cancel", Action::Dismiss)],
            ),
            Disclosure::Local => (
                LOCAL_ONLY_CHAT.into(),
                vec![
                    (
                        "voice-gate-gemini",
                        "Use Gemini Live",
                        Action::UseCloud(Cloud::GeminiLive),
                    ),
                    (
                        "voice-gate-openai",
                        "Use OpenAI Realtime",
                        Action::UseCloud(Cloud::OpenaiRealtime),
                    ),
                    ("voice-gate-cancel", "Cancel", Action::Dismiss),
                ],
            ),
            Disclosure::Blocked(message) => (
                message.clone(),
                vec![
                    ("voice-gate-retry", "Retry", Action::Retry),
                    (
                        "voice-gate-reselect",
                        "Choose profile",
                        Action::Lab(super::voice_lab::Action::Open),
                    ),
                    ("voice-gate-cancel", "Cancel", Action::Dismiss),
                ],
            ),
            Disclosure::Confirm(destination) => (
                destination.disclosure(),
                vec![
                    (
                        "voice-gate-confirm",
                        "Start voice chat",
                        Action::Confirm(destination.clone()),
                    ),
                    ("voice-gate-cancel", "Cancel", Action::Dismiss),
                ],
            ),
        };
        div()
            .scene_probe("voice-gate")
            .when(!self.lab_open(), |strip| {
                strip.absolute().left_0().bottom(gpui::relative(1.))
            })
            .mb_2()
            .max_w_full()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(rgb(palette.sheet))
            .border_1()
            .border_color(rgb(palette.subtle))
            .occlude()
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(text),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(actions.into_iter().map(|(id, label, action)| {
                        self.button(id, label, None, HostAction::Voice(action))
                            .hover(move |style| style.bg(rgb(palette.hover)))
                            .h(px(28.))
                            .py_0()
                            .flex()
                            .flex_none()
                            .items_center()
                    })),
            )
    }

    pub(super) fn voice_strip(&self, palette: presentation::ShellPalette) -> Option<Div> {
        if let Some((_, disclosure)) = &self.voice.gate {
            return (!self.lab_open()).then(|| self.gate_strip(disclosure, palette));
        }
        let saved = self
            .voice
            .saved
            .as_ref()
            .map(|(message, _)| message.as_str());
        let open = self.voice.open() && self.voice.state.is_some();
        if !open && saved.is_none() {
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
                        .text_color(rgb(if saved.is_none() && self.voice.failed() {
                            palette.danger_ink
                        } else {
                            palette.secondary_ink
                        }))
                        .child(saved.map_or_else(|| self.voice.report(), str::to_owned)),
                )
                .when(open && self.voice.can_mute(), |strip| {
                    strip.child(control(
                        "voice-mute",
                        mute_label(muted),
                        Some(muted),
                        Action::Mute(generation, !muted),
                    ))
                })
                .when(
                    open && matches!(self.voice.state, Some(VoiceState::Speaking))
                        && !self.voice.stopping,
                    |strip| {
                        strip.child(control(
                            "voice-interrupt",
                            "Interrupt playback",
                            None,
                            Action::Interrupt(generation),
                        ))
                    },
                )
                .when(open && !self.voice.stopping, |strip| {
                    let (label, action) = if self.voice.failed() {
                        ("Dismiss", Action::Close)
                    } else if let Some(scope) = self.voice_scope() {
                        (entry_label(true), Action::Toggle(scope))
                    } else {
                        (entry_label(true), Action::Close)
                    };
                    strip.child(control("voice-end", label, None, action))
                }),
        )
    }
}

pub(super) fn use_output(prefs: &Prefs) {
    ycoding_client::voice_device::prefer_output(
        prefs.output.as_ref().map(|output| output.uid.as_str()),
    );
}

fn preferred(
    saved: &Prefs,
    persona: crate::voice_audio::Persona,
    cue: crate::voice_audio::Cue,
) -> Prefs {
    Prefs {
        persona,
        cue,
        ..saved.clone()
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

#[cfg(test)]
mod preference_tests {
    use super::*;
    use crate::voice_audio::{Cue, Persona};

    #[test]
    fn a_choice_on_the_page_changes_only_persona_and_sounds() {
        let saved = Prefs::default();
        let next = preferred(&saved, Persona::Coach, Cue::Off);
        assert_eq!((next.persona, next.cue), (Persona::Coach, Cue::Off));
        assert_eq!(
            Prefs {
                persona: saved.persona,
                cue: saved.cue,
                ..next
            },
            saved
        );
    }
}
