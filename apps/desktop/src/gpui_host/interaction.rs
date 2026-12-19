use super::*;
use crate::interaction::{
    Cleanup, Command, Image, MimeType, Mutation, OwnedMode, Owner, PauseReason, Platform, Request,
    Status, StopReason, View, starting_url,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum ChromeMode {
    #[default]
    Tab,
    Owned,
}

impl ChromeMode {
    fn request(self, text: &str) -> Option<Request> {
        Some(match self {
            Self::Tab => Request::ChromeTab {
                explicit_mode: true,
            },
            Self::Owned => Request::ChromeOwned {
                mode: OwnedMode::Owned,
                url: starting_url(text)?.into(),
            },
        })
    }
}

#[derive(Clone)]
pub(super) enum Action {
    Send(Owner, Command),
    OpenChrome(Owner),
    Mode(ChromeMode),
    Submit,
    Cancel,
    OpenSettings(&'static str),
}

pub(super) fn allowed_settings_url(view: &View, url: &str) -> bool {
    view.report.as_ref().is_some_and(|report| {
        report
            .missing_capabilities()
            .into_iter()
            .filter_map(|capability| capability.settings_url())
            .any(|allowed| allowed == url)
    })
}

pub(super) struct Proposal {
    owner: Owner,
    mode: ChromeMode,
    focus: FocusHandle,
    opener: Option<FocusHandle>,
    invalid: bool,
}

pub(super) struct RenderedImage {
    source: Arc<Image>,
    render: Option<Arc<gpui::RenderImage>>,
}

impl Desktop {
    fn interaction(&self) -> Option<&View> {
        let view = self.state.interaction.as_ref()?;
        (Owner::current(&self.state).as_ref() == Some(&view.owner)).then_some(view)
    }

    pub(super) fn interaction_actions(&self) -> Vec<palette::Action> {
        let Some(view) = self.interaction() else {
            return vec![];
        };
        let state = match view.status {
            Read::Failed(_) => palette::Interaction::Error,
            Read::Ready(Status::Unavailable) => palette::Interaction::Unavailable,
            Read::Ready(Status::Stopped { .. }) => palette::Interaction::Stopped,
            _ => palette::Interaction::Active,
        };
        palette::interaction_actions(state, view.local, view.busy.is_some())
    }

    pub(super) fn interaction_palette(
        &mut self,
        run: palette::Run,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(view) = self.interaction() else {
            return;
        };
        let owner = view.owner.clone();
        match run {
            palette::Run::RefreshInteraction => {
                self.dispatch(Intent::Interaction(owner, Command::Refresh))
            }
            palette::Run::RequestMacos if view.can_request() => {
                self.dispatch(Intent::Interaction(owner, Command::Request(Request::Macos)))
            }
            palette::Run::RequestChrome => {
                self.handle_interaction(Action::OpenChrome(owner), window, cx)
            }
            _ => {}
        }
    }

    pub(super) fn sync_interaction(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(proposal) = &self.chrome_proposal
            && !self
                .interaction()
                .is_some_and(|view| view.can_request() && view.owner == proposal.owner)
        {
            self.close_chrome(window, cx);
        }
        if self.companion.preview.as_ref().is_some_and(|(owner, generation)| !self.interaction().is_some_and(|view| &view.owner == owner && matches!(&view.status, Read::Ready(Status::Active { generation: active, .. }) if active == generation))) {
            self.hide_companion_preview();
        }
        let frame = self
            .interaction()
            .filter(|view| self.preview_requested(view))
            .and_then(|view| match &view.preview {
                Read::Ready(frame) if view.revealed.is_some() && view.busy.is_none() => {
                    Some(frame.clone())
                }
                _ => None,
            });
        if let Some(frame) = frame {
            if !self
                .interaction_image
                .as_ref()
                .is_some_and(|rendered| Arc::ptr_eq(&rendered.source, &frame))
            {
                let format = match frame.mime {
                    MimeType::Png => gpui::ImageFormat::Png,
                    MimeType::Jpeg => gpui::ImageFormat::Jpeg,
                };
                let render = gpui::Image::from_bytes(format, frame.bytes.clone())
                    .to_image_data(cx.svg_renderer())
                    .ok();
                self.interaction_image = Some(RenderedImage {
                    source: frame,
                    render,
                });
            }
        } else {
            self.interaction_image = None;
        }
    }

    pub(super) fn handle_interaction(&mut self, action: Action, window: &mut Window, cx: &mut App) {
        match action {
            Action::Send(owner, command)
                if self.interaction().is_some_and(|view| view.owner == owner) =>
            {
                if let Command::Reveal(generation) = &command {
                    if !self.interaction().is_some_and(|view| view.busy.is_none() && matches!(&view.status, Read::Ready(Status::Active { generation: active, .. }) if active == generation)) { return; }
                    self.show_docked_preview(window, cx);
                    self.companion.preview = Some((owner.clone(), generation.clone()));
                }
                if matches!(
                    command,
                    Command::Hide(_) | Command::Stop(_) | Command::Resume(_)
                ) {
                    self.interaction_image = None;
                    self.companion.preview = None;
                }
                self.dispatch(Intent::Interaction(owner, command));
            }
            Action::OpenChrome(owner)
                if self
                    .interaction()
                    .is_some_and(|view| view.owner == owner && view.can_request()) =>
            {
                let focus = cx.focus_handle();
                self.chrome_proposal = Some(Proposal {
                    owner,
                    mode: ChromeMode::Tab,
                    opener: window.focused(cx),
                    focus: focus.clone(),
                    invalid: false,
                });
                window.focus(&focus, cx);
            }
            Action::Mode(mode) => {
                if let Some(proposal) = &mut self.chrome_proposal {
                    proposal.mode = mode;
                    proposal.invalid = false;
                    if mode == ChromeMode::Tab {
                        self.inputs.remove("interaction-url");
                    }
                }
            }
            Action::Submit => {
                let Some(proposal) = &self.chrome_proposal else {
                    return;
                };
                let owner = proposal.owner.clone();
                if self
                    .interaction()
                    .is_some_and(|view| view.can_request() && view.owner == owner)
                {
                    if let Some(request) =
                        proposal.mode.request(&self.field_text("interaction-url"))
                    {
                        self.close_chrome(window, cx);
                        self.dispatch(Intent::Interaction(owner, Command::Request(request)));
                        return;
                    }
                    if let Some(proposal) = &mut self.chrome_proposal {
                        proposal.invalid = true;
                    }
                }
            }
            Action::Cancel => self.close_chrome(window, cx),
            Action::OpenSettings(url)
                if self
                    .interaction()
                    .is_some_and(|view| allowed_settings_url(view, url)) =>
            {
                cx.open_url(url);
            }
            _ => {}
        }
    }

    fn close_chrome(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(proposal) = self.chrome_proposal.take() {
            self.inputs.remove("interaction-url");
            if let Some(opener) = proposal.opener {
                window.focus(&opener, cx);
            }
        }
    }

    pub(super) fn clear_chrome_error(&mut self) {
        if let Some(proposal) = &mut self.chrome_proposal {
            proposal.invalid = false;
        }
    }

    pub(super) fn chrome_panel(&mut self, window: &mut Window, cx: &mut App) -> AnyElement {
        let Some(proposal) = &self.chrome_proposal else {
            return div().into_any_element();
        };
        let (mode, focus, invalid) = (proposal.mode, proposal.focus.clone(), proposal.invalid);
        let field = (mode == ChromeMode::Owned).then(|| {
            self.field(
                "interaction-url",
                "Starting URL",
                "",
                Some(super::Action::Interaction(Action::Submit)),
                window,
                cx,
            )
        });
        let sender = self.sender.clone();
        chrome_dialog(
            &focus,
            mode,
            field,
            invalid,
            self.window_palette(window),
            Rc::new(move |action| {
                let _ = sender.try_send(super::Action::Interaction(action));
            }),
        )
        .into_any_element()
    }

    pub(super) fn interaction_panel(&self) -> Option<InteractionPanel> {
        let view = self.interaction()?;
        if !view.visible() {
            return None;
        }
        let sender = self.sender.clone();
        Some(InteractionPanel {
            view: view.clone(),
            requested: self.preview_requested(view),
            theme: self.appearance.theme,
            emit: Rc::new(move |action| {
                let _ = sender.try_send(super::Action::Interaction(action));
            }),
        })
    }

    fn preview_requested(&self, view: &View) -> bool {
        requested_preview(&self.companion.preview, view)
    }

    pub(super) fn hide_companion_preview(&mut self) {
        self.interaction_image = None;
        if let Some((owner, generation)) = self.companion.preview.take() {
            self.write(Intent::Interaction(owner, Command::Hide(generation)));
        }
    }

    pub(super) fn interaction_preview(&self) -> Option<gpui::Stateful<Div>> {
        let view = self.interaction()?;
        if !self.preview_requested(view)
            || view.busy.is_some()
            || !matches!(&view.status, Read::Ready(Status::Active { generation, .. }) if view.revealed.as_ref() == Some(generation))
        {
            return None;
        }
        let pane = div()
            .id("interaction-preview")
            .role(Role::Group)
            .aria_label("Interaction preview");
        let image = self
            .interaction_image
            .as_ref()
            .and_then(|image| image.render.clone());
        Some(match (&view.preview, image) {
            (Read::Ready(_), Some(image)) => pane.child(
                gpui::img(image)
                    .w_full()
                    .h(px(200.))
                    .object_fit(gpui::ObjectFit::Contain),
            ),
            (Read::Unavailable | Read::Loading, _) => pane.child("Reading interaction preview…"),
            _ => pane.child("Preview withheld."),
        })
    }
}

#[derive(IntoElement)]
pub(super) struct InteractionPanel {
    view: View,
    requested: bool,
    theme: &'static str,
    emit: Rc<dyn Fn(Action)>,
}

impl RenderOnce for InteractionPanel {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let palette = presentation::shell_palette(self.theme, dark);
        div().children(panel(&self.view, self.requested, palette, self.emit))
    }
}

fn requested_preview(
    ticket: &Option<(Owner, crate::interaction::Generation)>,
    view: &View,
) -> bool {
    ticket.as_ref().is_some_and(|(owner,generation)| owner == &view.owner && matches!(&view.status,Read::Ready(Status::Active { generation: active, .. }) if active == generation))
}

fn chrome_dialog(
    focus: &FocusHandle,
    mode: ChromeMode,
    field: Option<AnyElement>,
    invalid: bool,
    palette: presentation::ShellPalette,
    emit: Rc<dyn Fn(Action)>,
) -> impl IntoElement {
    let mut options = div().flex().gap_1().flex_wrap();
    for (value, label) in [
        (ChromeMode::Tab, "Existing tab"),
        (ChromeMode::Owned, "Owned tab"),
    ] {
        options = options.child(button(
            label,
            Some(mode == value),
            Action::Mode(value),
            &emit,
            palette,
        ));
    }
    shell::overlay(column(), palette)
        .id("chrome-interaction-proposal")
        .debug_selector(|| "chrome-interaction-proposal".into())
        .role(Role::Dialog)
        .aria_label("Request Chrome control")
        .track_focus(focus)
        .w_full()
        .max_w(px(620.))
        .mx_auto()
        .my_4()
        .p_6()
        .gap_4()
        .child(panels::page_head(
            "Interaction · Approval",
            "Request Chrome control",
            palette,
        ))
        .child(
            div()
                .text_color(rgb(palette.secondary_ink))
                .child("Approve the target in Chrome. This request does not start control."),
        )
        .child(options)
        .when_some(field, |dialog, field| {
            dialog
                .child(panels::caps("Starting URL", palette))
                .child(panels::field_frame(field, palette))
        })
        .when(invalid, |dialog| {
            dialog.child(
                div()
                    .id("invalid-interaction-url")
                    .role(Role::Alert)
                    .text_color(rgb(palette.danger_ink))
                    .child("Use a credential-free HTTP or HTTPS URL."),
            )
        })
        .child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    button("Request approval", None, Action::Submit, &emit, palette)
                        .font_weight(gpui::FontWeight::BOLD),
                )
                .child(button("Cancel", None, Action::Cancel, &emit, palette)),
        )
}

fn button(
    label: &'static str,
    pressed: Option<bool>,
    action: Action,
    emit: &Rc<dyn Fn(Action)>,
    palette: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
    let emit = emit.clone();
    let button = gpui_view::action_button(
        label.into(),
        label.into(),
        label.into(),
        pressed,
        Rc::new(move || emit(action.clone())),
    );
    if let Some(active) = pressed {
        panels::choice(button, active, palette)
    } else {
        shell::text_action(button, palette).when(label == "Stop interaction", |button| {
            button.text_color(rgb(palette.danger_ink))
        })
    }
}

fn panel(
    view: &View,
    requested: bool,
    palette: presentation::ShellPalette,
    emit: Rc<dyn Fn(Action)>,
) -> Option<gpui::Stateful<Div>> {
    if !view.visible() {
        return None;
    }
    let send = |command| Action::Send(view.owner.clone(), command);
    let recovery = super::live_control::missing_capability_notice(view);
    let takeover = match &view.status {
        Read::Ready(Status::Paused {
            generation,
            label,
            reason: PauseReason::UserTakeover,
            ..
        }) => {
            let step = view
                .live
                .as_ref()
                .and_then(|live| live.task.as_ref())
                .and_then(|task| task.step.as_deref())
                .map(str::to_owned)
                .or_else(|| {
                    let text = view::safe_text(&String::from_utf16_lossy(
                        &label.code_units().collect::<Vec<_>>(),
                    ));
                    (!text.is_empty()).then_some(text)
                });
            Some((generation.clone(), step))
        }
        _ => None,
    };
    let mut controls = div().flex().gap_1().flex_wrap();
    if let Read::Ready(Status::Active { generation, .. }) = &view.status
        && view.busy.is_none()
    {
        let revealed = requested;
        let (label, command) = if revealed {
            (
                "Hide interaction preview",
                Command::Hide(generation.clone()),
            )
        } else {
            (
                "Show interaction preview",
                Command::Reveal(generation.clone()),
            )
        };
        controls = controls.child(button(label, Some(revealed), send(command), &emit, palette));
    }
    if let Read::Ready(Status::Paused {
        generation, reason, ..
    }) = &view.status
        && view.busy.is_none()
        && *reason != PauseReason::UserTakeover
    {
        controls = controls.child(button(
            "Resume interaction",
            None,
            send(Command::Resume(generation.clone())),
            &emit,
            palette,
        ));
    }
    if let Read::Ready(
        Status::Active { generation, .. }
        | Status::Paused { generation, .. }
        | Status::Pending { generation, .. },
    ) = &view.status
        && view.busy != Some(Mutation::Stop)
        && takeover.is_none()
    {
        controls = controls.child(button(
            "Stop interaction",
            None,
            send(Command::Stop(generation.clone())),
            &emit,
            palette,
        ));
    }
    if view.can_request() {
        controls = controls
            .child(button(
                "Request Chrome control",
                None,
                Action::OpenChrome(view.owner.clone()),
                &emit,
                palette,
            ))
            .child(button(
                "Request macOS control",
                None,
                send(Command::Request(Request::Macos)),
                &emit,
                palette,
            ));
    }
    if matches!(view.status, Read::Failed(_)) {
        controls = controls.child(button(
            "Refresh interaction status",
            None,
            send(Command::Refresh),
            &emit,
            palette,
        ));
    }
    let (ink, dot) = match (&view.status, view.busy) {
        (_, Some(_)) | (Read::Loading, _) => (palette.current_ink, palette.accent_graphic),
        (
            Read::Failed(_)
            | Read::Ready(Status::Stopped {
                cleanup: Cleanup::Failed,
                ..
            }),
            _,
        ) => (palette.danger_ink, palette.danger_graphic),
        (
            Read::Ready(
                Status::Pending { .. }
                | Status::Paused { .. }
                | Status::Stopped {
                    cleanup: Cleanup::Pending,
                    ..
                },
            ),
            _,
        ) => (palette.warning_ink, palette.warning_graphic),
        (Read::Ready(Status::Active { .. }), _) => (palette.success_ink, palette.success_graphic),
        _ => (palette.secondary_ink, palette.tertiary_ink),
    };
    Some(
        div()
            .id("interaction-control")
            .scene_probe("interaction-control")
            .role(Role::Group)
            .aria_label("Interaction control")
            .flex()
            .flex_col()
            .gap_2()
            .child(panels::caps("Interaction control", palette))
            .child(
                div()
                    .id("interaction-status")
                    .role(Role::Status)
                    .child(shell::state_mark(status_label(view), ink, dot)),
            )
            .when_some(recovery, |panel, (notice, settings_url)| {
                let mut actions = div().flex().gap_1().flex_wrap();
                if let Some(url) = settings_url {
                    actions = actions.child(button(
                        "Open Settings",
                        None,
                        Action::OpenSettings(url),
                        &emit,
                        palette,
                    ));
                }
                actions = actions.child(button(
                    "Recheck access",
                    None,
                    send(Command::Refresh),
                    &emit,
                    palette,
                ));
                panel.child(
                    div()
                        .id("interaction-recovery")
                        .debug_selector(|| "interaction-recovery".into())
                        .role(Role::Alert)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_color(rgb(palette.warning_ink))
                        .child(notice)
                        .child(actions),
                )
            })
            .child(controls)
            .when_some(takeover, |panel, (generation, step)| {
                panel.child(
                    div()
                        .id("interaction-takeover")
                        .debug_selector(|| "interaction-takeover".into())
                        .role(Role::Status)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_color(rgb(palette.warning_ink))
                        .child("You have control")
                        .when_some(step, |box_el, last| {
                            box_el.child(
                                div()
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(format!("Last step · {last}")),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .flex_wrap()
                                .child(button(
                                    "Resume",
                                    None,
                                    send(Command::Resume(generation.clone())),
                                    &emit,
                                    palette,
                                ))
                                .child(button(
                                    "Stop",
                                    None,
                                    send(Command::Stop(generation)),
                                    &emit,
                                    palette,
                                )),
                        ),
                )
            })
            .when_some(view.notice, |panel, notice| {
                panel.child(
                    div()
                        .id("interaction-notice")
                        .role(Role::Alert)
                        .text_color(rgb(palette.secondary_ink))
                        .child(notice),
                )
            }),
    )
}

fn status_label(view: &View) -> String {
    if let Some(busy) = view.busy {
        return match busy {
            Mutation::Request => "Requesting platform approval…",
            Mutation::Stop => "Stopping interaction…",
            Mutation::Resume => "Resuming interaction…",
            Mutation::Steer => "Sending your instruction…",
            Mutation::Pause => "Pausing control…",
            Mutation::StopAction => "Stopping the current action…",
        }
        .into();
    }
    let platform = |platform| match platform {
        Platform::Chrome => "Chrome",
        Platform::Macos => "macOS",
    };
    let control = |platform_id, state, label: &ycoding_schema::LosslessString| {
        let label = view::safe_text(&String::from_utf16_lossy(
            &label.code_units().collect::<Vec<_>>(),
        ));
        let target = if label.is_empty() {
            String::new()
        } else {
            format!(" · {label}")
        };
        format!("{} control {state}{target}", platform(platform_id))
    };
    match &view.status {
        Read::Loading => "Checking interaction…".into(),
        Read::Failed(_) => "Interaction status could not be read.".into(),
        Read::Unavailable | Read::Ready(Status::Unavailable) => "Interaction unavailable".into(),
        Read::Ready(Status::Pending {
            platform: Platform::Macos,
            ..
        }) => "Awaiting approval in macOS".into(),
        Read::Ready(Status::Pending { .. }) => "Chrome control · Awaiting local approval".into(),
        Read::Ready(Status::Active {
            platform, label, ..
        }) => control(*platform, "active", label),
        Read::Ready(Status::Paused {
            platform,
            label,
            reason,
            ..
        }) => format!(
            "{} · {}",
            control(*platform, "paused", label),
            match reason {
                PauseReason::ForegroundRequired => "Waiting for window focus",
                PauseReason::FileChooser => "File picker needs you",
                PauseReason::Dialog => "Dialog needs you",
                PauseReason::Captcha => "CAPTCHA needs you",
                PauseReason::Sensitive => "Private field needs you",
                PauseReason::UserTakeover => "Stepped back",
                PauseReason::Protected => "Protected app needs you",
                PauseReason::PlannerOffline => "Planner offline",
            }
        ),
        Read::Ready(Status::Stopped {
            platform: id,
            reason,
            cleanup,
            ..
        }) => format!(
            "{} control stopped · Cleanup {}{}",
            platform(*id),
            match cleanup {
                Cleanup::Pending => "pending",
                Cleanup::Complete => "complete",
                Cleanup::Failed => "failed",
            },
            match reason {
                StopReason::Stopped => "",
                StopReason::Rejected => " · Approval declined",
                StopReason::Expired => " · Grant expired",
                StopReason::Disconnected => " · Platform disconnected",
                StopReason::TargetLost => " · Target lost",
                StopReason::Uncertain => " · Last action unconfirmed",
                StopReason::Permission => " · Permission lost",
                StopReason::Shutdown => " · Backend stopped",
            }
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::Generation;

    #[gpui::test]
    fn interaction_controls_dispatch_only_visible_generation_actions(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Control {
            view: View,
            focus: FocusHandle,
            trace: Rc<RefCell<Vec<(Owner, Command)>>>,
        }
        impl Render for Control {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let trace = self.trace.clone();
                div().track_focus(&self.focus).when_some(
                    panel(
                        &self.view,
                        false,
                        presentation::shell_palette("dark", true),
                        Rc::new(move |action| {
                            let Action::Send(owner, command) = action else {
                                panic!("expected controller action")
                            };
                            trace.borrow_mut().push((owner, command));
                        }),
                    ),
                    |root, panel| root.child(panel),
                )
            }
        }
        let owner = Owner {
            revision: 7,
            session: crate::session_tools::Session {
                id: "ses_fixture".into(),
                directory: "/synthetic".into(),
                workspace_id: None,
                parent_id: None,
                btw: false,
                standalone: false,
            },
        };
        let generation = Generation("cf3aa01e-85ca-42fd-af3a-dd706075cb34".into());
        let trace = Rc::new(RefCell::new(vec![]));
        let commands = trace.clone();
        let view = View {
            owner: owner.clone(),
            local: true,
            status: Read::Ready(Status::Pending {
                platform: Platform::Macos,
                generation: generation.clone(),
            }),
            revealed: None,
            preview: Read::Unavailable,
            busy: None,
            notice: None,
            live: None,
            report: None,
            pill_action: None,
        };
        let (control, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Control {
                view,
                focus,
                trace: commands,
            }
        });
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(
            &*trace.borrow(),
            &[(owner.clone(), Command::Stop(generation.clone()))]
        );
        for (status, expected) in [
            (
                Read::Ready(Status::Active {
                    platform: Platform::Macos,
                    generation: generation.clone(),
                    label: "Fixture".into(),
                }),
                Some(Command::Reveal(generation.clone())),
            ),
            (
                Read::Ready(Status::Paused {
                    platform: Platform::Macos,
                    generation: generation.clone(),
                    label: "Fixture".into(),
                    reason: PauseReason::Captcha,
                }),
                Some(Command::Resume(generation.clone())),
            ),
            (Read::Ready(Status::Unavailable), None),
            (Read::Failed("Unavailable".into()), None),
        ] {
            cx.update(|window, cx| {
                control.update(cx, |control, cx| {
                    control.view.status = status;
                    window.focus(&control.focus, cx);
                    cx.notify();
                })
            });
            trace.borrow_mut().clear();
            cx.update(|window, cx| window.focus_next(cx));
            cx.simulate_keystrokes("enter");
            assert_eq!(
                *trace.borrow(),
                expected
                    .map(|command| (owner.clone(), command))
                    .into_iter()
                    .collect::<Vec<_>>()
            );
        }
    }

    #[gpui::test]
    fn chrome_proposal_modes_have_distinct_keyboard_targets(cx: &mut gpui::TestAppContext) {
        struct Dialog {
            focus: FocusHandle,
            modes: Rc<RefCell<Vec<ChromeMode>>>,
        }
        impl Render for Dialog {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let modes = self.modes.clone();
                chrome_dialog(
                    &self.focus,
                    ChromeMode::Tab,
                    None,
                    false,
                    presentation::shell_palette("dark", true),
                    Rc::new(move |action| match action {
                        Action::Mode(mode) => modes.borrow_mut().push(mode),
                        _ => panic!("expected a Chrome mode"),
                    }),
                )
            }
        }
        let modes = Rc::new(RefCell::new(vec![]));
        let selected = modes.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Dialog {
                focus,
                modes: selected,
            }
        });
        cx.run_until_parked();
        let sheet = cx
            .debug_bounds("chrome-interaction-proposal")
            .expect("Chrome approval sheet");
        let approve = cx
            .debug_bounds("Request approval")
            .expect("approval action");
        assert!(sheet.size.width <= px(620.));
        assert!(sheet.top() < approve.top() && approve.bottom() <= sheet.bottom());
        assert!(approve.size.height >= px(32.));
        assert!(cx.debug_bounds("Isolated Chrome").is_none());
        for _ in 0..2 {
            cx.update(|window, cx| window.focus_next(cx));
            cx.simulate_keystrokes("enter");
        }
        assert_eq!(&*modes.borrow(), &[ChromeMode::Tab, ChromeMode::Owned,]);
        assert_eq!(
            modes.borrow()[0].request("https://unused.test"),
            Some(Request::ChromeTab {
                explicit_mode: true
            })
        );
        for mode in &modes.borrow()[1..] {
            for invalid in [
                "",
                "file:///synthetic",
                "https://a@synthetic.test",
                "https:///synthetic.test",
                "https://synthetic.test/white space",
            ] {
                assert!(mode.request(invalid).is_none());
            }
            assert!(
                matches!(mode.request(" https://synthetic.test "), Some(Request::ChromeOwned { url, .. }) if url.as_str() == Some("https://synthetic.test/"))
            );
        }
    }

    #[gpui::test]
    fn missing_capability_recovery_validates_settings_url_and_rechecks_without_replay(
        cx: &mut gpui::TestAppContext,
    ) {
        let owner = Owner {
            revision: 7,
            session: crate::session_tools::Session {
                id: "ses_fixture".into(),
                directory: "/synthetic".into(),
                workspace_id: None,
                parent_id: None,
                btw: false,
                standalone: false,
            },
        };
        let generation = Generation("cf3aa01e-85ca-42fd-af3a-dd706075cb34".into());
        let report = crate::live_control::Report::parse(&serde_json::json!({
            "pill": false,
            "capabilities": {
                "accessibility": "granted",
                "screenRecording": "missing"
            }
        }));
        let view = View {
            owner: owner.clone(),
            local: true,
            status: Read::Ready(Status::Stopped {
                platform: Platform::Macos,
                generation,
                reason: StopReason::Permission,
                cleanup: Cleanup::Complete,
            }),
            revealed: None,
            preview: Read::Unavailable,
            busy: None,
            notice: None,
            live: None,
            report: Some(report),
            pill_action: None,
        };
        assert!(allowed_settings_url(
            &view,
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        ));
        assert!(
            !allowed_settings_url(
                &view,
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            ),
            "granted capability settings URL must not be allowed as missing-capability recovery"
        );
        assert!(
            !allowed_settings_url(
                &view,
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
            ),
            "unreported capability settings URL must not be allowed"
        );
        assert!(!allowed_settings_url(&view, "https://example.test"));
        let actions = Rc::new(RefCell::new(Vec::<String>::new()));
        let trace = actions.clone();
        struct Recovery {
            view: View,
            focus: FocusHandle,
            trace: Rc<RefCell<Vec<String>>>,
        }
        impl Render for Recovery {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let trace = self.trace.clone();
                let palette = presentation::shell_palette("dark", true);
                div().track_focus(&self.focus).when_some(
                    panel(
                        &self.view,
                        false,
                        palette,
                        Rc::new(move |action| match action {
                            Action::OpenSettings(url) => {
                                trace.borrow_mut().push(format!("settings:{url}"))
                            }
                            Action::Send(_, Command::Refresh) => {
                                trace.borrow_mut().push("refresh".into())
                            }
                            _ => trace.borrow_mut().push("unexpected".into()),
                        }),
                    ),
                    |root, panel| root.child(panel),
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Recovery { view, focus, trace }
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("interaction-recovery").is_some());
        assert!(cx.debug_bounds("Open Settings").is_some());
        assert!(cx.debug_bounds("Recheck access").is_some());
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        assert!(
            actions
                .borrow()
                .iter()
                .any(|a| a == "settings:x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        );
        assert!(actions.borrow().iter().any(|a| a == "refresh"));
        assert!(!actions.borrow().iter().any(|a| a == "unexpected"));
    }
}
