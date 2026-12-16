use super::*;
use crate::{
    meeting::{
        Command, Control, Join, Mode as Participation, Request, Room, Setup, View, label, meet_url,
        reviewable,
    },
    presentation::ShellPalette,
};
use gpui::{FontWeight, Stateful};
use std::time::Instant;

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Transcript,
    Notes,
    Voice,
}

#[derive(Clone)]
pub(super) enum Action {
    Directory(String),
    Agent(Option<String>),
    Provider(String),
    Mode(Participation),
    Speaking,
    Transcript,
    Notes,
    Voice,
    Review,
    Cancel,
    Submit(Box<Request>),
}

pub(super) struct Panel {
    pub directory: Option<String>,
    agent: Option<String>,
    provider: Option<String>,
    mode: Participation,
    speaking: bool,
    tab: Tab,
    pub review: Option<Box<Request>>,
    cancel_focus: Option<FocusHandle>,
    details: ScrollHandle,
    voice: ScrollHandle,
    loaded: Option<(String, u64)>,
    poll: Instant,
    transcript: ScrollHandle,
    notes: ScrollHandle,
}

impl Panel {
    pub(super) fn new(directory: Option<String>) -> Self {
        Self {
            directory,
            agent: None,
            provider: None,
            mode: Participation::default(),
            speaking: false,
            tab: Tab::Transcript,
            review: None,
            cancel_focus: None,
            details: ScrollHandle::new(),
            voice: ScrollHandle::new(),
            loaded: None,
            poll: Instant::now(),
            transcript: ScrollHandle::new(),
            notes: ScrollHandle::new(),
        }
    }
}

fn request(state: &State, directory: &str, command: Command) -> Request {
    let view = &state.meeting;
    Request {
        revision: state.connection.revision().unwrap_or_default(),
        directory: directory.into(),
        id: (!matches!(command, Command::Reload))
            .then(|| view.id().filter(|_| directory == view.directory))
            .flatten()
            .map(String::from),
        epoch: view.epoch,
        command,
    }
}

fn row() -> Div {
    div()
        .flex()
        .flex_none()
        .min_w_0()
        .items_center()
        .gap_1()
        .flex_wrap()
}

fn caption(text: impl Into<gpui::SharedString>, palette: ShellPalette) -> Div {
    shell::mono()
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(rgb(palette.secondary_ink))
        .child(text.into())
}

fn status(
    room: Option<&Room>,
    current: bool,
    palette: ShellPalette,
    motion: bool,
) -> Stateful<Div> {
    let (text, ink, active) = match room {
        Some(_) if !current => ("Last known · verifying", palette.warning_ink, false),
        Some(r) if r.phase == "listening" && r.speaking => ("Speaking", palette.current_ink, true),
        Some(r) => match r.phase.as_str() {
            "ready" => ("Ready to join", palette.secondary_ink, false),
            "joining" => ("Joining", palette.current_ink, true),
            "waiting" => ("Waiting for admission", palette.warning_ink, false),
            "listening" => ("Live · listening", palette.success_ink, true),
            "reconnecting" => ("Reconnecting", palette.warning_ink, false),
            "leaving" => ("Leaving", palette.secondary_ink, false),
            "left" => ("Left", palette.secondary_ink, false),
            "failed" => ("Failed", palette.danger_ink, false),
            "denied" => ("Admission denied", palette.danger_ink, false),
            _ => ("Unconfirmed", palette.warning_ink, false),
        },
        None => ("Not joined", palette.secondary_ink, false),
    };
    div()
        .flex()
        .flex_none()
        .min_w_0()
        .items_center()
        .whitespace_nowrap()
        .id("meeting-phase")
        .role(Role::Status)
        .aria_label(format!("Google Meet: {text}"))
        .scene_probe("meeting-phase")
        .min_w(px(190.))
        .gap_2()
        .text_color(rgb(ink))
        .child(shell::status_dot_colored(ink, motion && active))
        .child(text)
}

struct Controls<'a> {
    tx: &'a Sender<super::Action>,
    palette: ShellPalette,
}

impl Controls<'_> {
    fn button(
        &self,
        id: &str,
        text: &str,
        action: Action,
        enabled: bool,
        selected: Option<bool>,
    ) -> Stateful<Div> {
        let tx = self.tx.clone();
        let id = format!("meeting-{id}");
        if !enabled {
            return gpui_view::disabled_button(id, text, text.into()).min_h(px(32.));
        }
        let button = gpui_view::action_button(
            id,
            text.into(),
            text.into(),
            selected,
            Rc::new(move || {
                let _ = tx.try_send(super::Action::Meeting(action.clone()));
            }),
        );
        shell::text_action(button, self.palette)
            .when(selected == Some(true), |b| {
                b.border_b_2()
                    .border_color(rgb(self.palette.accent_graphic))
                    .font_weight(FontWeight::BOLD)
            })
            .when(selected == Some(false), |b| {
                b.text_color(rgb(self.palette.secondary_ink))
            })
    }

    fn toggle(
        &self,
        id: &str,
        text: &str,
        action: Action,
        on: bool,
        enabled: bool,
    ) -> Stateful<Div> {
        self.button(
            id,
            &format!("{} · {text}", if on { "On" } else { "Off" }),
            action,
            enabled,
            Some(on),
        )
    }

    fn submit(&self, id: &str, text: &str, request: Request, enabled: bool) -> Stateful<Div> {
        self.button(id, text, Action::Submit(Box::new(request)), enabled, None)
    }

    fn modes(&self, current: &str, enabled: bool, live: Option<&State>) -> Div {
        row().children(Participation::ALL.map(|mode| {
            let action = live.map_or(Action::Mode(mode), |state| {
                Action::Submit(Box::new(request(
                    state,
                    &state.meeting.directory,
                    Command::Control(Control::Mode(mode)),
                )))
            });
            self.button(
                mode.wire(),
                mode.label(),
                action,
                enabled,
                Some(current == mode.wire()),
            )
        }))
    }

    fn join(
        &self,
        state: &State,
        panel: &Panel,
        url: String,
        setup: Option<Setup>,
        enabled: bool,
    ) -> Stateful<Div> {
        let view = &state.meeting;
        let available = enabled
            && view.current(state.connection.revision())
            && meet_url(&url).is_some()
            && if setup.is_some() {
                view.capabilities
                    .as_ref()
                    .is_some_and(|caps| caps.enabled && caps.configured)
            } else {
                view.can_join()
            };
        let join = Join {
            url,
            speaking: panel.speaking,
            mode: panel.mode,
        };
        let command = match setup {
            Some(setup) => Command::Start(Box::new(setup), Some(join)),
            None => Command::Join(join),
        };
        self.submit(
            "join",
            "Join Google Meet",
            request(state, &view.directory, command),
            available,
        )
    }

    fn participation(&self, panel: &Panel, enabled: bool) -> Div {
        row()
            .child(self.modes(panel.mode.wire(), enabled, None))
            .child(self.toggle(
                "speaking",
                "Enable speaking in Meet",
                Action::Speaking,
                panel.speaking,
                enabled,
            ))
    }
}

impl Desktop {
    pub(super) fn open_meeting(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        if self.meeting.is_some() {
            return;
        }
        if self.atelier_switcher {
            self.close_switcher(window, cx);
        }
        if let Some(handle) = self.meeting_window
            && handle
                .update(cx, |_, window, cx| activate_interactive_window(window, cx))
                .is_ok()
        {
            return;
        }
        let Some(application) = self.application.meeting_window() else {
            self.notice = Some("The Meeting workspace is unavailable.".into());
            return;
        };
        let directory = if application.snapshot().meeting.directory.is_empty() {
            self.state
                .chat
                .session
                .as_ref()
                .and_then(|s| s.directory.clone())
                .or_else(|| self.draft.directory.clone())
        } else {
            Some(application.snapshot().meeting.directory.clone())
        };
        let path = self.layout_path.clone();
        let (window_bounds, display_id) = super::workbench::window_options(
            &path,
            "meeting",
            crate::workbench::DEFAULT_WINDOW,
            cx,
        );
        let root = cx.entity();
        cx.defer(move |cx| {
            let error = Rc::new(RefCell::new(None));
            let issue = error.clone();
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(window_bounds),
                    display_id,
                    show: !offscreen_fixture(cx),
                    focus: !offscreen_fixture(cx),
                    window_min_size: Some(super::workbench::minimum_window()),
                    titlebar: Some(TitlebarOptions {
                        title: Some("YCoding · Meeting".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    cx.new(|cx| {
                        Root(
                            match Desktop::new_window(
                                application,
                                path,
                                Some(Panel::new(directory)),
                                window,
                                cx,
                            ) {
                                Ok(desktop) => Some(desktop),
                                Err(message) => {
                                    *issue.borrow_mut() = Some(message);
                                    None
                                }
                            },
                        )
                    })
                },
            );
            let result = match opened {
                Ok(handle) => {
                    if let Some(message) = error.take() {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                        Err(message)
                    } else {
                        Ok(handle)
                    }
                }
                Err(error) => Err(error.to_string()),
            };
            root.update(cx, |root, cx| {
                if let Some(desktop) = &mut root.0 {
                    match result {
                        Ok(handle) => desktop.meeting_window = Some(handle),
                        Err(message) => {
                            desktop.notice = Some(format!("Could not open Meeting: {message}"))
                        }
                    }
                    cx.notify();
                }
            });
        });
    }

    pub(super) fn sync_meeting(&mut self, next: &State, window: &mut Window, cx: &mut App) {
        let Some(panel) = &mut self.meeting else {
            return;
        };
        let previous = &self.state.meeting;
        let view = &next.meeting;
        if self.state.connection.revision() != next.connection.revision()
            || view.id() != previous.id()
        {
            panel.review = None;
            panel.speaking = false;
            self.inputs.remove("meeting-speech");
        }
        if previous.capabilities != view.capabilities
            && let Some(caps) = &view.capabilities
            && panel.provider.is_none()
        {
            for (key, default) in [
                ("meeting-model", &caps.default_model),
                ("meeting-profile", &caps.default_profile),
                ("meeting-voice", &caps.default_voice),
            ] {
                if let Some(input) = self.inputs.get(key)
                    && input.text().is_empty()
                    && let Some(value) = default.as_deref().filter(|v| label(v))
                {
                    input.set_text(value);
                }
            }
        }
        if previous.id() != view.id() {
            if view.room.is_none() {
                panel.agent = None;
                panel.provider = None;
                panel.mode = Participation::default();
                self.inputs.retain(|k, _| !k.starts_with("meeting-"));
            }
            panel.tab = Tab::Transcript;
            panel.transcript = ScrollHandle::new();
            panel.notes = ScrollHandle::new();
            self.atelier_view = crate::atelier::View::Focus;
        }
        if view.room.as_ref().is_some_and(Room::terminal)
            && !previous.room.as_ref().is_some_and(Room::terminal)
        {
            self.inputs.remove("meeting-speech");
            if panel.tab == Tab::Voice {
                panel.tab = Tab::Transcript;
            }
        }
        if previous.room.is_some() && view.room.is_none() {
            self.focus_field("meeting-url", window, cx);
            return;
        }
        if view
            .room
            .as_ref()
            .is_some_and(|r| r.active() || r.terminal())
        {
            self.inputs.remove("meeting-url");
        }
        if !view.speech_ready(
            next.connection.revision(),
            next.chat.selected_session.as_deref(),
        ) || view.epoch != previous.epoch
        {
            panel.review = None;
        }
        anchor_transcript(&panel.transcript, previous, view);
    }

    pub(super) fn meeting_delay(&self) -> Option<Duration> {
        let panel = self.meeting.as_ref()?;
        let view = &self.state.meeting;
        if view.busy
            || view.reading
            || self.state.connection.revision().is_none()
            || !view.room.as_ref().is_some_and(Room::active)
        {
            return None;
        }
        Some(panel.poll.saturating_duration_since(Instant::now()))
    }

    pub(super) fn poll_meeting(&mut self) {
        let Some(revision) = self.state.connection.revision() else {
            return;
        };
        let Some(panel) = self.meeting.as_mut() else {
            return;
        };
        let view = &self.state.meeting;
        if view.reading || view.busy {
            return;
        }
        if panel.directory.is_none()
            && let Some(first) = view::visible(&self.state.chat.directories, Some(revision))
                .and_then(|rows| rows.first())
        {
            panel.directory = Some(first.path.clone());
            self.draft.directory.clone_from(&panel.directory);
            self.update_inputs();
            return self.poll_meeting();
        }
        let Some(directory) = panel.directory.clone() else {
            return;
        };
        let key = (directory.clone(), revision);
        let command = if panel.loaded.as_ref() != Some(&key) {
            panel.loaded = Some(key);
            Command::Load
        } else if view.room.as_ref().is_some_and(Room::active) && Instant::now() >= panel.poll {
            Command::Refresh
        } else {
            return;
        };
        panel.poll = Instant::now() + Duration::from_secs(1);
        self.write(Intent::Meeting(Box::new(request(
            &self.state,
            &directory,
            command,
        ))));
    }

    pub(super) fn meeting_action(&mut self, action: Action, window: &mut Window, cx: &mut App) {
        let Some(mut panel) = self.meeting.take() else {
            return;
        };
        let state = self.state.clone();
        let view = &state.meeting;
        match action {
            Action::Directory(path) => {
                if !view.busy && !view.room.as_ref().is_some_and(Room::active) {
                    panel = Panel::new(Some(path.clone()));
                    self.draft.directory = Some(path);
                    self.draft.model = None;
                    self.inputs.retain(|k, _| !k.starts_with("meeting-"));
                }
            }
            Action::Agent(agent) => panel.agent = agent,
            Action::Provider(provider) => {
                panel.provider = Some(provider);
                for id in ["meeting-model", "meeting-profile", "meeting-voice"] {
                    self.inputs.remove(id);
                }
            }
            Action::Speaking => panel.speaking = !panel.speaking,
            Action::Mode(mode) => panel.mode = mode,
            Action::Transcript => {
                panel.tab = Tab::Transcript;
                panel.review = None;
            }
            Action::Notes => {
                panel.tab = Tab::Notes;
                panel.review = None;
            }
            Action::Voice => {
                if view.room.as_ref().is_some_and(Room::active) {
                    panel.tab = Tab::Voice;
                }
            }
            Action::Review => {
                let text = self.field_text("meeting-speech");
                if panel.tab == Tab::Voice
                    && reviewable(&text)
                    && view.speech_ready(
                        state.connection.revision(),
                        state.chat.selected_session.as_deref(),
                    )
                {
                    let cancel = panel
                        .cancel_focus
                        .get_or_insert_with(|| cx.focus_handle().tab_stop(true));
                    window.focus(cancel, cx);
                    panel.review = Some(Box::new(request(
                        &state,
                        &view.directory,
                        Command::Speak(text),
                    )));
                }
            }
            Action::Cancel => {
                panel.review = None;
                self.focus_field("meeting-speech", window, cx);
            }
            Action::Submit(req) => {
                let speech = matches!(req.command, Command::Speak(_));
                if speech
                    && (panel.review.as_ref() != Some(&req)
                        || req.epoch != view.epoch
                        || !view.speech_ready(
                            state.connection.revision(),
                            state.chat.selected_session.as_deref(),
                        ))
                {
                    self.meeting = Some(panel);
                    return;
                }
                if self.write(Intent::Meeting(req)) && speech {
                    panel.review = None;
                    self.inputs.remove("meeting-speech");
                }
            }
        }
        self.meeting = Some(panel);
        self.poll_meeting();
    }

    pub(super) fn meeting_width(&self, window: &Window) -> f32 {
        if self.meeting.is_none() {
            0.
        } else if f32::from(window.viewport_size().width) < 1200. {
            344.
        } else {
            404.
        }
    }

    pub(super) fn meeting_header(&self, p: ShellPalette, animate: bool) -> Div {
        let state = &self.state;
        let view = &state.meeting;
        let controls = Controls {
            tx: &self.sender,
            palette: p,
        };
        let room = view.room.as_ref();
        let current = view.current(state.connection.revision());
        let dir = self
            .meeting
            .as_ref()
            .and_then(|p| p.directory.as_deref())
            .unwrap_or_default();
        let req = |cmd| request(state, dir, cmd);
        let mut header = div()
            .flex()
            .flex_none()
            .h(px(56.))
            .px_4()
            .gap_3()
            .items_center()
            .bg(rgb(p.chrome))
            .border_b_1()
            .border_color(rgb(p.divider))
            .child(shell::wordmark(p))
            .child(title("Meeting"))
            .child(status(
                room,
                state.connection.revision().is_some()
                    && view.connection == state.connection.revision(),
                p,
                animate,
            ))
            .child(div().flex_1().min_w_0().truncate().child(if view.busy {
                "Sending…"
            } else {
                "Google Meet"
            }));
        if let Some(room) = room.filter(|r| r.active()) {
            header = header
                .child(
                    controls
                        .submit(
                            "mute",
                            if room.muted { "Unmute" } else { "Mute" },
                            req(Command::Control(Control::Mute(!room.muted))),
                            current && room.phase != "leaving",
                        )
                        .w(px(80.)),
                )
                .child(controls.submit(
                    "interrupt",
                    "Interrupt",
                    req(Command::Control(Control::Interrupt)),
                    current && room.phase == "listening",
                ));
        }
        if room.is_some_and(|r| r.phase == "ready" || r.active()) {
            header = header.child(
                controls
                    .submit(
                        "leave",
                        "Leave",
                        req(Command::Leave),
                        current && !room.is_some_and(|r| r.phase == "leaving"),
                    )
                    .text_color(rgb(p.danger_ink)),
            );
        } else if room.is_some_and(Room::terminal) && current {
            header = header.child(shell::text_action(
                self.button(
                    "meeting-another",
                    "New Meeting",
                    None,
                    super::Action::Intent(Intent::NewChat),
                ),
                p,
            ));
        }
        header.child(controls.submit(
            "refresh",
            "Refresh",
            req(Command::Reload),
            !view.busy && !view.reading && !dir.is_empty() && state.connection.revision().is_some(),
        ))
    }

    fn meeting_field(
        &mut self,
        id: &str,
        name: &str,
        initial: &str,
        p: ShellPalette,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let input = self.field(id, name, initial, None, window, cx);
        column()
            .flex_none()
            .gap_1()
            .child(caption(name.to_uppercase(), p))
            .child(
                div()
                    .scene_probe(id)
                    .w_full()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(
                        if self
                            .inputs
                            .get(id)
                            .is_some_and(|input| input.focus_handle(cx).is_focused(window))
                        {
                            p.focus
                        } else {
                            p.field_edge
                        },
                    ))
                    .bg(rgb(p.recess))
                    .p_1()
                    .child(input),
            )
    }

    pub(super) fn meeting_body(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Root>,
        submit: Rc<dyn Fn(Intent)>,
        p: ShellPalette,
        anchor: &CompletionAnchor,
    ) -> AnyElement {
        let state = self.state.clone();
        let view = &state.meeting;
        if view.room.is_none() {
            return self.meeting_setup(window, cx, p).into_any_element();
        }
        let room = view.room.as_ref().unwrap();
        let mut private = column()
            .id("meeting-private-workspace")
            .role(Role::Group)
            .aria_label("Private engineering Session")
            .scene_probe("meeting-private")
            .flex_1()
            .min_h_0()
            .pt_2()
            .child(
                row()
                    .px_4()
                    .child(caption("PRIVATE SESSION", p))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child("Only your messages can request work."),
                    )
                    .child(shell::text_action(
                        self.button(
                            "meeting-work",
                            "Work",
                            None,
                            super::Action::Companion(companion::Action::Show(
                                crate::companion::Tab::Activity,
                            )),
                        )
                        .aria_label("Private work activity"),
                        p,
                    ))
                    .child(shell::text_action(
                        self.button(
                            "meeting-review",
                            "Review",
                            None,
                            super::Action::Companion(companion::Action::Show(
                                crate::companion::Tab::Review,
                            )),
                        ),
                        p,
                    )),
            );
        if let Some(agent) = &view.pending_agent {
            let controls = Controls {
                tx: &self.sender,
                palette: p,
            };
            private = private.child(
                column()
                    .p_4()
                    .child("Verify the selected agent before sending private work.")
                    .child(controls.submit(
                        "agent-retry",
                        &format!("Apply {}", view::safe_text(agent)),
                        request(&state, &view.directory, Command::SwitchAgent(agent.clone())),
                        view.current(state.connection.revision()),
                    )),
            );
        } else if view.session().is_some()
            && view.session() == state.chat.selected_session.as_deref()
        {
            private = private.child(self.chat(window, cx, submit, p, anchor));
        } else {
            private = private.child("Opening private Session…");
        }
        let mut side = column()
            .id("meeting-activity")
            .role(Role::Group)
            .aria_label("Google Meet activity and participant controls")
            .scene_probe("meeting-room")
            .w(px(self.meeting_width(window)))
            .flex_none()
            .min_h_0()
            .bg(rgb(p.sheet))
            .border_l_1()
            .border_color(rgb(p.divider))
            .p_3()
            .child(caption("YCODING AI  /  GOOGLE MEET", p))
            .child(reading_region(
                scroll_panel("meeting-details", notices(view, p))
                    .flex_none()
                    .h(px(44.)),
                &self.meeting.as_ref().unwrap().details,
                "Participant status and audio health",
                p,
            ));
        if room.phase == "ready" {
            side = side.child(self.join_panel(window, cx, p));
        } else {
            let panel = self.meeting.as_ref().unwrap();
            let controls = Controls {
                tx: &self.sender,
                palette: p,
            };
            side = side.child(
                row()
                    .child(controls.button(
                        "transcript",
                        "Transcript",
                        Action::Transcript,
                        true,
                        Some(panel.tab == Tab::Transcript),
                    ))
                    .child(controls.button(
                        "notes",
                        "Notes",
                        Action::Notes,
                        true,
                        Some(panel.tab == Tab::Notes),
                    ))
                    .when(room.active(), |tabs| {
                        tabs.child(controls.button(
                            "voice-tab",
                            "Voice",
                            Action::Voice,
                            true,
                            Some(panel.tab == Tab::Voice),
                        ))
                    }),
            );
            side = match panel.tab {
                Tab::Transcript => side.child(transcript(view, &panel.transcript, p)),
                Tab::Notes => side.child(notes(view, &panel.notes, p)),
                Tab::Voice => side.child(self.meeting_voice_panel(room, window, cx, p)),
            };
            if room.active() {
                side = side.child(
                    row()
                        .child(controls_label(room, p))
                        .child(div().flex_1())
                        .child(shell::text_action(
                            self.button(
                                "meeting-speak-tab",
                                "Speak…",
                                None,
                                super::Action::Meeting(Action::Voice),
                            ),
                            p,
                        )),
                );
            } else {
                side = side.child("Private Session work can continue.");
            }
        }
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(private)
            .child(side)
            .into_any_element()
    }
}

impl Desktop {
    fn meeting_setup(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        p: ShellPalette,
    ) -> Stateful<Div> {
        let state = self.state.clone();
        let view = &state.meeting;
        let rev = state.connection.revision();
        let tx = self.sender.clone();
        let controls = Controls {
            tx: &tx,
            palette: p,
        };
        let panel = self.meeting.as_ref().unwrap();
        let directory = panel.directory.clone().unwrap_or_default();
        let mut workspaces = row();
        let directories = view::visible(&state.chat.directories, rev);
        for (index, d) in directories.into_iter().flatten().enumerate() {
            workspaces = workspaces.child(controls.button(
                &format!("workspace-{index}"),
                &view::safe_text(&d.path),
                Action::Directory(d.path.clone()),
                !view.busy,
                Some(d.path == directory),
            ));
        }
        if directories.is_none_or(Vec::is_empty) {
            workspaces = workspaces.child(if rev.is_none() {
                "Connect a local runtime in the main window."
            } else if matches!(state.chat.directories, Read::Loading) {
                "Loading workspaces…"
            } else {
                "Open a workspace in the main window, then refresh."
            });
        }
        let mut agents = row().child(controls.button(
            "agent-default",
            "Session default",
            Action::Agent(None),
            !view.busy,
            Some(panel.agent.is_none()),
        ));
        if let Some(catalog) = view::visible(&state.composer, rev) {
            for (i, agent) in catalog
                .agents
                .iter()
                .filter(|a| matches!(a.mode.as_str(), "primary" | "all"))
                .enumerate()
            {
                agents = agents.child(controls.button(
                    &format!("agent-{i}"),
                    &view::safe_text(&agent.name),
                    Action::Agent(Some(agent.id.clone())),
                    !view.busy,
                    Some(panel.agent.as_ref() == Some(&agent.id)),
                ));
            }
            if let Some(error) = &catalog.agent_error {
                agents = agents.child(view::safe_text(error));
            }
        }
        let mut session = column()
            .flex_1()
            .gap_3()
            .child(caption("ENGINEERING AGENT", p))
            .child(agents);
        let model = self.staged_model_choice().cloned();
        session = session
            .child(caption("ENGINEERING MODEL", p))
            .child(shell::text_action(
                self.button(
                    "meeting-engineering",
                    model
                        .as_ref()
                        .map_or("Choose model · Session default", |m| {
                            m.identity.id.as_str()
                        }),
                    None,
                    super::Action::Pane(Pane::Models),
                ),
                p,
            ));
        let caps = view.capabilities.as_ref();
        let provider = panel
            .provider
            .clone()
            .or_else(|| caps.and_then(|caps| caps.default_provider.clone()));
        let mut providers = row();
        for option in ["openai", "google"] {
            let available = caps.is_some_and(|c| c.providers.iter().any(|p| p == option));
            providers = providers.child(controls.button(
                option,
                if option == "openai" {
                    "OpenAI Realtime"
                } else {
                    "Gemini Live"
                },
                Action::Provider(option.into()),
                available && !view.busy,
                Some(provider.as_deref() == Some(option)),
            ));
        }
        let defaults = caps.filter(|c| c.default_provider == provider);
        let join_url =
            self.meeting_field("meeting-url", "Google Meet link or code", "", p, window, cx);
        let selections = div()
            .flex()
            .min_w_0()
            .gap_5()
            .child(
                column()
                    .flex_1()
                    .gap_3()
                    .child(caption("PRIVATE WORKSPACE", p))
                    .child(workspaces),
            )
            .child(
                column()
                    .flex_1()
                    .gap_3()
                    .child(caption("LIVE PROVIDER", p))
                    .child(providers),
            );
        let route = column()
            .flex_1()
            .gap_3()
            .child(
                self.meeting_field(
                    "meeting-model",
                    "Live model",
                    defaults
                        .and_then(|c| c.default_model.as_deref())
                        .unwrap_or_default(),
                    p,
                    window,
                    cx,
                ),
            )
            .child(
                self.meeting_field(
                    "meeting-profile",
                    "Stored profile label",
                    defaults
                        .and_then(|c| c.default_profile.as_deref())
                        .unwrap_or_default(),
                    p,
                    window,
                    cx,
                ),
            )
            .child(
                self.meeting_field(
                    "meeting-voice",
                    "Voice",
                    defaults
                        .and_then(|c| c.default_voice.as_deref())
                        .unwrap_or_default(),
                    p,
                    window,
                    cx,
                ),
            );
        let panel = self.meeting.as_ref().unwrap();
        let setup = Setup {
            agent: panel.agent.clone(),
            model: model.map(crate::application::native_model),
            provider,
            live_model: self.field_text("meeting-model"),
            profile: self.field_text("meeting-profile"),
            voice: self.field_text("meeting-voice"),
        };
        let valid = [
            (&setup.live_model, 256),
            (&setup.profile, 128),
            (&setup.voice, 128),
        ]
        .into_iter()
        .all(|(text, max)| label(text) && text.encode_utf16().count() <= max);
        let can_start = view.current(rev)
            && view.directory == directory
            && caps.is_some_and(|caps| caps.enabled)
            && valid;
        let sheet = shell::paper(
            column()
                .max_w(px(860.))
                .w_full()
                .mx_auto()
                .p_5()
                .gap_3()
                .rounded(px(8.)),
            p,
        );
        let start = controls.submit(
            "start",
            "Start private Session",
            request(
                &state,
                &directory,
                Command::Start(Box::new(setup.clone()), None),
            ),
            can_start,
        );
        let url = self.field_text("meeting-url");
        let invalid_link = !url.is_empty() && meet_url(&url).is_none();
        let join = controls.join(&state, panel, url, Some(setup), can_start);
        let sheet = sheet
            .child(caption("GOOGLE MEET  /  PRIVATE WORKSPACE", p))
            .child(
                div()
                    .text_size(px(26.))
                    .line_height(px(32.))
                    .child("New Meeting"),
            )
            .child("YCoding AI joins as a visible participant. Your Session stays private.")
            .child(join_url)
            .when(invalid_link, |sheet| {
                sheet.child("Enter a Google Meet link or a code like abc-defg-hij.")
            })
            .child(selections)
            .child(caption("PARTICIPATION", p))
            .child(controls.participation(panel, view.current(rev)))
            .child(notices(view, p))
            .when(!valid, |sheet| {
                sheet.child("Use a model, profile label and voice only. Never paste credentials.")
            })
            .child(row().child(join).child(start))
            .child(div().flex().min_w_0().gap_5().child(session).child(route));
        scroll_panel("meeting-setup", div().p_4().child(sheet))
            .role(Role::Group)
            .aria_label("New Meeting setup")
    }

    fn join_panel(&mut self, window: &mut Window, cx: &mut App, p: ShellPalette) -> Stateful<Div> {
        let input =
            self.meeting_field("meeting-url", "Google Meet link or code", "", p, window, cx);
        let panel = self.meeting.as_ref().unwrap();
        let view = &self.state.meeting;
        let controls = Controls {
            tx: &self.sender,
            palette: p,
        };
        let current = view.current(self.state.connection.revision());
        let url = self.field_text("meeting-url");
        let valid = meet_url(&url).is_some();
        let body = column()
            .gap_2()
            .child(input)
            .when(!valid && !url.is_empty(), |b| {
                b.child("Enter a Google Meet link or a code like abc-defg-hij.")
            })
            .child(caption("PARTICIPATION", p))
            .child(controls.participation(panel, current))
            .child("YCoding AI joins as a visible participant.")
            .child(controls.join(&self.state, panel, url, None, current));
        scroll_panel("meeting-join-panel", body)
    }

    fn meeting_voice_panel(
        &mut self,
        room: &Room,
        window: &mut Window,
        cx: &mut App,
        p: ShellPalette,
    ) -> Stateful<Div> {
        let tx = self.sender.clone();
        let controls = Controls {
            tx: &tx,
            palette: p,
        };
        let state = self.state.clone();
        let view = &state.meeting;
        let current =
            view.current(state.connection.revision()) && room.active() && room.phase != "leaving";
        let mut body = column()
            .gap_3()
            .child(caption("PARTICIPATION", p))
            .child(controls.modes(&room.mode, current, Some(&state)))
            .child(controls.submit(
                "toggle-speaking",
                if room.speaking_enabled {
                    "Disable speaking"
                } else {
                    "Enable speaking"
                },
                request(
                    &state,
                    &view.directory,
                    Command::Control(Control::Speaking(!room.speaking_enabled)),
                ),
                current,
            ));
        if let Some(review) = self
            .meeting
            .as_ref()
            .and_then(|panel| panel.review.as_ref())
            && let Command::Speak(text) = &review.command
        {
            body = body
                .child(caption("EVERYONE IN MEET WILL HEAR", p))
                .child(
                    div()
                        .id("meeting-exact-review")
                        .scene_probe("meeting-exact-review")
                        .bg(rgb(p.recess))
                        .rounded(px(6.))
                        .p_3()
                        .whitespace_normal()
                        .child(text.clone()),
                )
                .child(
                    row()
                        .child(
                            controls
                                .button("cancel-review", "Cancel", Action::Cancel, true, None)
                                .when_some(
                                    self.meeting
                                        .as_ref()
                                        .and_then(|panel| panel.cancel_focus.as_ref()),
                                    |button, focus| button.track_focus(focus),
                                ),
                        )
                        .child(controls.button(
                            "speak",
                            "Speak in Meet",
                            Action::Submit(review.clone()),
                            view.speech_ready(
                                state.connection.revision(),
                                state.chat.selected_session.as_deref(),
                            ) && review.epoch == view.epoch,
                            None,
                        )),
                );
        } else {
            body = body
                .child("Only this draft goes to Meet. Mute stops playback, not capture.")
                .child(self.meeting_field(
                    "meeting-speech",
                    "Public speech draft",
                    "",
                    p,
                    window,
                    cx,
                ));
            let text = self.field_text("meeting-speech");
            if !text.is_empty() && !reviewable(&text) {
                body = body.child("Use up to 2,000 characters without sensitive or hidden text.");
            }
            if !room.can_speak() {
                body = body.child("Speaking needs a live, unmuted voice mode with speech enabled and no speech in progress.");
            }
            body = body.child(controls.button(
                "review-speech",
                "Review speech",
                Action::Review,
                view.speech_ready(
                    state.connection.revision(),
                    state.chat.selected_session.as_deref(),
                ) && reviewable(&text),
                None,
            ));
        }
        reading_region(
            scroll_panel("meeting-voice-panel", body),
            &self.meeting.as_ref().unwrap().voice,
            "Google Meet voice controls and public speech review",
            p,
        )
    }
}

fn controls_label(room: &Room, p: ShellPalette) -> Div {
    caption(
        if room.muted {
            "MUTED"
        } else if matches!(room.mode.as_str(), "private" | "listen") {
            "PLAYBACK OFF"
        } else if room.speaking_enabled {
            "SPEAKING ENABLED"
        } else {
            "SPEAKING OFF"
        },
        p,
    )
}

fn notices(view: &View, p: ShellPalette) -> Div {
    let mut body = column().gap_1();
    for (i, error) in [view.read_issue.as_ref(), view.notice.as_ref()]
        .into_iter()
        .flatten()
        .enumerate()
    {
        body = body.child(
            div()
                .id(("meeting-alert", i))
                .role(Role::Alert)
                .text_color(rgb(p.danger_ink))
                .child(error.clone()),
        );
    }
    if let Some(caps) = &view.capabilities {
        if !caps.enabled {
            body = body.child("Start the local runtime with serve --meeting.");
        } else if !caps.configured {
            body = body.child(
                "Configure the participant on the runtime to join. Private work is available.",
            );
        }
        if let Some(issue) = &caps.setup_issue {
            body = body.child(issue.clone());
        }
    }
    if let Some(room) = &view.room {
        if let Some(reason) = &room.reason {
            body = body.child(reason.clone());
        }
        let mode = Participation::ALL
            .into_iter()
            .find(|m| m.wire() == room.mode)
            .map_or("Unknown mode", Participation::label);
        let mut health = vec![mode.to_owned()];
        if let Some(ms) = room.latency_ms {
            health.push(format!("Latency {ms} ms"));
        }
        if room.dropped_audio_ms > 0 {
            health.push(format!("Gap {} ms", room.dropped_audio_ms));
        }
        body = body.child(caption(health.join(" · "), p));
        let route = [
            room.live_provider.as_deref(),
            room.live_model.as_deref(),
            room.live_profile.as_deref(),
            room.voice.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|value| label(value))
        .collect::<Vec<_>>()
        .join(" · ");
        if !route.is_empty() {
            body = body.child(caption(route, p));
        }
    }
    body
}

fn reading_region(
    region: Stateful<Div>,
    scroll: &ScrollHandle,
    label: &'static str,
    p: ShellPalette,
) -> Stateful<Div> {
    let handle = scroll.clone();
    region
        .track_scroll(scroll)
        .tab_stop(true)
        .focusable()
        .role(Role::Group)
        .aria_label(label)
        .focus_visible(move |style| style.shadow(shell::glow(p)))
        .on_key_down(move |event, window, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let mut offset = handle.offset();
            let page = (handle.bounds().size.height - px(20.)).max(px(20.));
            match event.keystroke.key.as_str() {
                "up" => offset.y += px(20.),
                "down" => offset.y -= px(20.),
                "pageup" => offset.y += page,
                "pagedown" => offset.y -= page,
                "home" => offset.y = px(0.),
                "end" => offset.y = -handle.max_offset().y,
                _ => return,
            }
            offset.y = offset.y.clamp(-handle.max_offset().y, px(0.));
            handle.set_offset(offset);
            window.refresh();
            cx.stop_propagation();
        })
}

fn anchor_transcript(scroll: &ScrollHandle, previous: &View, view: &View) {
    if view.notes == previous.notes
        && view
            .room
            .as_ref()
            .and_then(|r| r.partial_transcript.as_ref())
            == previous
                .room
                .as_ref()
                .and_then(|r| r.partial_transcript.as_ref())
    {
        return;
    }
    if scroll.max_offset().y + scroll.offset().y <= px(2.) {
        scroll.scroll_to_bottom();
        return;
    }
    if let (Some(before), Some(after)) = (&previous.notes, &view.notes)
        && before.meeting_id == after.meeting_id
        && let Some(first) = after.segments.first()
        && let Some(removed) = before.segments.iter().position(|s| s.id == first.id)
        && removed != 0
        && let (Some(start), Some(next)) =
            (scroll.bounds_for_item(0), scroll.bounds_for_item(removed))
    {
        let mut offset = scroll.offset();
        offset.y = (offset.y + next.top() - start.top()).min(px(0.));
        scroll.set_offset(offset);
    }
}

fn transcript(view: &View, scroll: &ScrollHandle, p: ShellPalette) -> Stateful<Div> {
    let mut body = column().gap_3();
    let segments = view
        .notes
        .as_ref()
        .map_or(&[][..], |n| n.segments.as_slice());
    if segments.is_empty() {
        body = body.child(if view.notes.is_some() {
            "No final transcript yet."
        } else {
            "Transcript not yet available."
        });
    }
    for segment in segments {
        let mut line = column()
            .flex_none()
            .id(format!("meeting-line-{}", segment.id))
            .gap_1();
        let mut evidence = Vec::new();
        if let Some(time) = segment.start_ms {
            evidence.push(format!("{}:{:02}", time / 60000, time / 1000 % 60));
        }
        if let Some(source) = &segment.source {
            evidence.push(format!("Source: {source}"));
        }
        evidence.push(view::safe_text(&segment.id));
        line = line.child(caption(evidence.join(" · "), p));
        body = body.child(
            line.child(
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .child(segment.text.clone()),
            ),
        );
    }
    if let Some(partial) = view
        .room
        .as_ref()
        .and_then(|r| r.partial_transcript.as_ref())
    {
        body = body.child(caption("IN PROGRESS", p)).child(partial.clone());
    }
    reading_region(
        body.id("meeting-transcript-scroll")
            .scene_probe("meeting-transcript-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll(),
        scroll,
        "Meeting transcript, read only",
        p,
    )
}

fn notes(view: &View, scroll: &ScrollHandle, p: ShellPalette) -> Stateful<Div> {
    let mut body = column().gap_3();
    if let Some(notes) = &view.notes {
        body = body.child(caption("SUMMARY", p)).child(
            notes
                .summary
                .clone()
                .unwrap_or_else(|| "No summary reported.".into()),
        );
        for (label, items) in [
            ("DECISIONS · FINDINGS", &notes.findings),
            ("ACTIONS · PROPOSALS", &notes.proposals),
        ] {
            body = body.child(caption(label, p));
            if items.is_empty() {
                body = body.child("None reported.");
            }
            for item in items {
                let evidence = item
                    .segment_ids
                    .iter()
                    .map(|id| view::safe_text(id))
                    .collect::<Vec<_>>()
                    .join(", ");
                body = body.child(title(&item.status)).child(item.text.clone());
                if !evidence.is_empty() {
                    body = body.child(caption(format!("Evidence: {evidence}"), p));
                }
            }
        }
        if let Some(plan) = &notes.plan {
            body = body.child(caption("PLAN", p)).child(plan.clone());
        }
    } else {
        body = body.child("No meeting notes available.");
    }
    reading_region(
        scroll_panel("meeting-notes-scroll", body),
        scroll,
        "Meeting notes, read only",
        p,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Scene(Sender<super::super::Action>, ScrollHandle, View);
    impl Render for Scene {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let p = presentation::shell_palette("dark", true);
            gpui_view::begin_frame(p, false);
            let controls = Controls {
                tx: &self.0,
                palette: p,
            };
            let mut state = State::default();
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 5,
                version: "fixture".into(),
                pid: 1,
            };
            state.meeting.directory = "/synthetic".into();
            state.meeting.connection = Some(5);
            state.meeting.capabilities = Some(crate::meeting::Capabilities {
                enabled: true,
                configured: true,
                ..Default::default()
            });
            let panel = Panel::new(Some(state.meeting.directory.clone()));
            column()
                .size_full()
                .child(controls.participation(&panel, true))
                .child(controls.join(
                    &state,
                    &panel,
                    "abc-defg-hij".into(),
                    Some(Setup::default()),
                    true,
                ))
                .child(controls.button("speak", "Speak in Meet", Action::Review, false, None))
                .child(transcript(&self.2, &self.1, p))
        }
    }

    #[gpui::test]
    fn meeting_join_only_dispatches_on_click_with_speaking_off(cx: &mut gpui::TestAppContext) {
        let (tx, rx) = async_channel::unbounded();
        let (_, cx) =
            cx.add_window_view(move |_, _| Scene(tx.clone(), ScrollHandle::new(), View::default()));
        cx.run_until_parked();
        assert!(rx.is_empty());
        let button = cx.debug_bounds("meeting-join").unwrap();
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        let Ok(super::super::Action::Meeting(Action::Submit(req))) = rx.try_recv() else {
            panic!("Join must dispatch a Meeting request");
        };
        assert_eq!(req.directory, "/synthetic");
        assert_eq!(req.revision, 5);
        let Command::Start(_, Some(join)) = req.command else {
            panic!("Join must create the private Session and request admission");
        };
        assert_eq!(join.url, "abc-defg-hij");
        assert_eq!(join.mode, Participation::WhenAddressed);
        assert!(!join.speaking);
        assert!(rx.is_empty());
    }

    #[gpui::test]
    fn meeting_participation_is_keyboard_accessible_and_disabled_speech_cannot_dispatch(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let (_, cx) =
            cx.add_window_view(move |_, _| Scene(tx.clone(), ScrollHandle::new(), View::default()));
        cx.run_until_parked();
        for selector in [
            "meeting-listen",
            "meeting-private",
            "meeting-when-addressed",
            "meeting-active",
            "meeting-speaking",
            "meeting-speak",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector}");
        }
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::Action::Meeting(Action::Mode(
                Participation::Listen
            )))
        ));
        let disabled = cx.debug_bounds("meeting-speak").unwrap();
        cx.simulate_click(disabled.center(), gpui::Modifiers::none());
        assert!(rx.is_empty());
    }

    #[gpui::test]
    fn meeting_read_only_transcript_follows_keyboard_not_background_updates(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let scroll = ScrollHandle::new();
        let initial = View {
            notes: Some(Arc::new(crate::meeting::Notes {
                segments: (0..100)
                    .map(|i| crate::meeting::Segment {
                        id: i.to_string(),
                        text: format!("Segment {i}"),
                        start_ms: None,
                        source: None,
                    })
                    .collect(),
                ..Default::default()
            })),
            ..Default::default()
        };
        let (scene, cx) = cx.add_window_view(|_, _| Scene(tx, scroll.clone(), initial));
        cx.run_until_parked();
        cx.update(|window, cx| window.focus_prev(cx));
        let focus = cx.update(|window, cx| window.focused(cx).unwrap());
        cx.simulate_keystrokes("pagedown");
        cx.run_until_parked();
        let offset = scroll.offset();
        assert!(
            offset.y < px(0.),
            "Page Down must scroll the focused transcript"
        );
        scene.update(cx, |scene, cx| {
            let next = View {
                room: Some(Room {
                    partial_transcript: Some("live words".into()),
                    ..Default::default()
                }),
                ..scene.2.clone()
            };
            anchor_transcript(&scene.1, &scene.2, &next);
            scene.2 = next;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.update(|window, _| focus.is_focused(window)));
        assert_eq!(scroll.offset(), offset);
        cx.simulate_keystrokes("home");
        cx.run_until_parked();
        assert_eq!(scroll.offset().y, px(0.));
        assert!(rx.is_empty());
    }

    #[gpui::test]
    fn meeting_transcript_anchor_survives_a_rolling_window(cx: &mut gpui::TestAppContext) {
        let (tx, _) = async_channel::unbounded();
        let scroll = ScrollHandle::new();
        let notes = |first: u64| crate::meeting::Notes {
            segments: (first..first + 100)
                .map(|n| crate::meeting::Segment {
                    id: n.to_string(),
                    text: format!("Transcript line {n}"),
                    source: Some("remote".into()),
                    start_ms: Some(n * 1000),
                })
                .collect(),
            ..Default::default()
        };
        let initial = View {
            notes: Some(Arc::new(notes(0))),
            ..Default::default()
        };
        let (scene, cx) = cx.add_window_view(|_, _| Scene(tx, scroll.clone(), initial));
        cx.run_until_parked();
        assert_eq!(scroll.children_count(), 100);
        scroll.set_offset(gpui::point(px(0.), -scroll.max_offset().y / 2.));
        let (index, offset) = scroll.logical_scroll_top();
        assert!(index > 2);
        scene.update(cx, |scene, cx| {
            let next = View {
                notes: Some(Arc::new(notes(2))),
                ..Default::default()
            };
            anchor_transcript(&scene.1, &scene.2, &next);
            scene.2 = next;
            cx.notify();
        });
        cx.run_until_parked();
        let (after, y) = scroll.logical_scroll_top();
        assert_eq!(after + 2, index);
        assert!((offset - y).abs() <= px(1.));
    }
}
