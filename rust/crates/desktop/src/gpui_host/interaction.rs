use super::*;
use crate::interaction::{Cleanup, Command, Image, MimeType, Mutation, OwnedMode, Owner, PauseReason, Platform, Request, Status, StopReason, View, starting_url};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum ChromeMode {
    #[default]
    Tab,
    New(OwnedMode),
}

impl ChromeMode {
    fn request(self, text: &str) -> Option<Request> {
        Some(match self {
            Self::Tab => Request::ChromeTab { explicit_mode: true },
            Self::New(mode) => Request::ChromeOwned { mode, url: starting_url(text)?.into() },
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
        let Some(view) = self.interaction() else { return vec![]; };
        let state = match view.status {
            Read::Failed(_) => palette::Interaction::Error,
            Read::Ready(Status::Unavailable) => palette::Interaction::Unavailable,
            Read::Ready(Status::Stopped { .. }) => palette::Interaction::Stopped,
            _ => palette::Interaction::Active,
        };
        palette::interaction_actions(state, view.local, view.busy.is_some())
    }

    pub(super) fn interaction_palette(&mut self, run: palette::Run, window: &mut Window, cx: &mut App) {
        let Some(view) = self.interaction() else { return; };
        let owner = view.owner.clone();
        match run {
            palette::Run::RefreshInteraction => self.dispatch(Intent::Interaction(owner, Command::Refresh)),
            palette::Run::RequestMacos if view.can_request() => self.dispatch(Intent::Interaction(owner, Command::Request(Request::Macos))),
            palette::Run::RequestChrome => self.handle_interaction(Action::OpenChrome(owner), window, cx),
            _ => {}
        }
    }

    pub(super) fn sync_interaction(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(proposal) = &self.chrome_proposal
            && !self.interaction().is_some_and(|view| view.can_request() && view.owner == proposal.owner)
        { self.close_chrome(window, cx); }
        let frame = self.interaction().and_then(|view| match &view.preview {
            Read::Ready(frame) if view.revealed.is_some() && view.busy.is_none() => Some(frame.clone()),
            _ => None,
        });
        if let Some(frame) = frame {
            if !self.interaction_image.as_ref().is_some_and(|rendered| Arc::ptr_eq(&rendered.source, &frame)) {
                let format = match frame.mime { MimeType::Png => gpui::ImageFormat::Png, MimeType::Jpeg => gpui::ImageFormat::Jpeg };
                let render = gpui::Image::from_bytes(format, frame.bytes.clone()).to_image_data(cx.svg_renderer()).ok();
                self.interaction_image = Some(RenderedImage { source: frame, render });
            }
        } else { self.interaction_image = None; }
    }

    pub(super) fn handle_interaction(&mut self, action: Action, window: &mut Window, cx: &mut App) {
        match action {
            Action::Send(owner, command) if self.interaction().is_some_and(|view| view.owner == owner) => {
                if matches!(command, Command::Hide(_) | Command::Stop(_) | Command::Resume(_)) { self.interaction_image = None; }
                self.dispatch(Intent::Interaction(owner, command));
            }
            Action::OpenChrome(owner) if self.interaction().is_some_and(|view| view.owner == owner && view.can_request()) => {
                let focus = cx.focus_handle();
                self.chrome_proposal = Some(Proposal { owner, mode: ChromeMode::Tab, opener: window.focused(cx), focus: focus.clone(), invalid: false });
                window.focus(&focus, cx);
            }
            Action::Mode(mode) => {
                if let Some(proposal) = &mut self.chrome_proposal {
                    proposal.mode = mode;
                    proposal.invalid = false;
                    if mode == ChromeMode::Tab { self.inputs.remove("interaction-url"); }
                }
            }
            Action::Submit => {
                let Some(proposal) = &self.chrome_proposal else { return; };
                let owner = proposal.owner.clone();
                if self.interaction().is_some_and(|view| view.can_request() && view.owner == owner) {
                    if let Some(request) = proposal.mode.request(&self.field_text("interaction-url")) {
                        self.close_chrome(window, cx);
                        self.dispatch(Intent::Interaction(owner, Command::Request(request)));
                        return;
                    }
                    if let Some(proposal) = &mut self.chrome_proposal { proposal.invalid = true; }
                }
            }
            Action::Cancel => self.close_chrome(window, cx),
            _ => {}
        }
    }

    fn close_chrome(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(proposal) = self.chrome_proposal.take() {
            self.inputs.remove("interaction-url");
            if let Some(opener) = proposal.opener { window.focus(&opener, cx); }
        }
    }

    pub(super) fn chrome_panel(&mut self, window: &mut Window, cx: &mut App) -> AnyElement {
        let Some(proposal) = &self.chrome_proposal else { return div().into_any_element(); };
        let (mode, focus, invalid) = (proposal.mode, proposal.focus.clone(), proposal.invalid);
        let field = matches!(mode, ChromeMode::New(_)).then(|| self.field("interaction-url", "Starting URL", "", Some(super::Action::Interaction(Action::Submit)), window, cx));
        let sender = self.sender.clone();
        chrome_dialog(&focus, mode, field, invalid, Rc::new(move |action| { let _ = sender.send(super::Action::Interaction(action)); })).into_any_element()
    }

    pub(super) fn interaction_panel(&self) -> Option<gpui::Stateful<Div>> {
        let view = self.interaction()?;
        let image = self.interaction_image.as_ref().and_then(|image| image.render.clone());
        let sender = self.sender.clone();
        panel(view, image, Rc::new(move |action| { let _ = sender.send(super::Action::Interaction(action)); }))
    }
}

fn chrome_dialog(focus: &FocusHandle, mode: ChromeMode, field: Option<AnyElement>, invalid: bool, emit: Rc<dyn Fn(Action)>) -> impl IntoElement {
    let mut options = div().flex().gap_1().flex_wrap();
    for (value, label) in [(ChromeMode::Tab, "Existing tab"), (ChromeMode::New(OwnedMode::Owned), "Owned tab"), (ChromeMode::New(OwnedMode::Isolated), "Isolated Chrome")] {
        options = options.child(button(label, Some(mode == value), Action::Mode(value), &emit));
    }
    column().id("chrome-interaction-proposal").role(Role::Dialog).aria_label("Request Chrome control").track_focus(focus)
        .gap_2().child("Request Chrome control")
        .child(if mode == ChromeMode::New(OwnedMode::Isolated) { "Approve the target in the macOS system prompt. This request does not start control." } else { "Approve the target in Chrome. This request does not start control." })
        .child(options).when_some(field, |dialog, field| dialog.child(field))
        .when(invalid, |dialog| dialog.child(div().id("invalid-interaction-url").role(Role::Alert).child("Use a credential-free HTTP or HTTPS URL.")))
        .child(div().flex().gap_1().child(button("Request approval", None, Action::Submit, &emit)).child(button("Cancel", None, Action::Cancel, &emit)))
}

fn button(label: &'static str, pressed: Option<bool>, action: Action, emit: &Rc<dyn Fn(Action)>) -> impl IntoElement {
    let emit = emit.clone();
    gpui_view::action_button(label.into(), label.into(), label.into(), pressed, Rc::new(move || emit(action.clone())))
}

fn panel(view: &View, image: Option<Arc<gpui::RenderImage>>, emit: Rc<dyn Fn(Action)>) -> Option<gpui::Stateful<Div>> {
    if !view.visible() { return None; }
    let send = |command| Action::Send(view.owner.clone(), command);
    let mut controls = div().flex().gap_1().flex_wrap();
    if let Read::Ready(Status::Active { generation, .. }) = &view.status && view.busy.is_none() {
        let revealed = view.revealed.as_ref() == Some(generation);
        let (label, command) = if revealed { ("Hide interaction preview", Command::Hide(generation.clone())) } else { ("Show interaction preview", Command::Reveal(generation.clone())) };
        controls = controls.child(button(label, Some(revealed), send(command), &emit));
    }
    if let Read::Ready(Status::Paused { generation, .. }) = &view.status && view.busy.is_none() {
        controls = controls.child(button("Resume interaction", None, send(Command::Resume(generation.clone())), &emit));
    }
    if let Read::Ready(Status::Active { generation, .. } | Status::Paused { generation, .. } | Status::Pending { generation, .. }) = &view.status && view.busy != Some(Mutation::Stop) {
        controls = controls.child(button("Stop interaction", None, send(Command::Stop(generation.clone())), &emit));
    }
    if view.can_request() {
        controls = controls.child(button("Request Chrome control", None, Action::OpenChrome(view.owner.clone()), &emit))
            .child(button("Request macOS control", None, send(Command::Request(Request::Macos)), &emit));
    }
    if matches!(view.status, Read::Failed(_)) {
        controls = controls.child(button("Refresh interaction status", None, send(Command::Refresh), &emit));
    }
    Some(div().id("interaction-control").role(Role::Group).aria_label("Interaction control").flex().flex_col().gap_1().p_2()
        .child(status_label(view)).child(controls)
        .when_some(view.notice, |panel, notice| panel.child(div().id("interaction-notice").role(Role::Alert).child(notice)))
        .when(view.revealed.is_some() && view.busy.is_none() && matches!(&view.status, Read::Ready(Status::Active { generation, .. }) if view.revealed.as_ref() == Some(generation)), |panel| {
            let preview = div().id("interaction-preview").role(Role::Group).aria_label("Interaction preview");
            panel.child(match (&view.preview, image) {
                (Read::Ready(_), Some(image)) => preview.child(gpui::img(image).w_full().h(px(200.)).object_fit(gpui::ObjectFit::Contain)),
                (Read::Unavailable | Read::Loading, _) => preview.child("Reading interaction preview…"),
                _ => preview.child("Preview withheld."),
            })
        }))
}

fn status_label(view: &View) -> String {
    if let Some(busy) = view.busy { return match busy { Mutation::Request => "Requesting platform approval…", Mutation::Stop => "Stopping interaction…", Mutation::Resume => "Resuming interaction…" }.into(); }
    let platform = |platform| match platform { Platform::Chrome => "Chrome", Platform::Macos => "macOS" };
    let control = |platform_id, state, label: &ycoding_schema::LosslessString| {
        let label = view::safe_text(&label.to_string_lossy());
        let target = if label.is_empty() { String::new() } else { format!(" · {label}") };
        format!("{} control {state}{target}", platform(platform_id))
    };
    match &view.status {
        Read::Loading => "Checking interaction…".into(),
        Read::Failed(_) => "Interaction status could not be read.".into(),
        Read::Unavailable | Read::Ready(Status::Unavailable) => "Interaction unavailable".into(),
        Read::Ready(Status::Pending { platform: Platform::Macos, .. }) => "Awaiting approval in macOS".into(),
        Read::Ready(Status::Pending { .. }) => "Chrome control · Awaiting local approval".into(),
        Read::Ready(Status::Active { platform, label, .. }) => control(*platform, "active", label),
        Read::Ready(Status::Paused { platform, label, reason, .. }) => format!("{} · {}", control(*platform, "paused", label), match reason {
            PauseReason::ForegroundRequired => "Needs window focus", PauseReason::FileChooser => "File chooser open", PauseReason::Dialog => "Dialog open", PauseReason::Captcha => "CAPTCHA check", PauseReason::Sensitive => "Sensitive field", PauseReason::UserTakeover => "Paused by you",
        }),
        Read::Ready(Status::Stopped { platform: id, reason, cleanup, .. }) => format!("{} control stopped · Cleanup {}{}", platform(*id), match cleanup {
            Cleanup::Pending => "pending", Cleanup::Complete => "complete", Cleanup::Failed => "failed",
        }, match reason {
            StopReason::Stopped => "", StopReason::Rejected => " · Approval declined", StopReason::Expired => " · Grant expired", StopReason::Disconnected => " · Platform disconnected", StopReason::TargetLost => " · Target lost", StopReason::Uncertain => " · Last action unconfirmed", StopReason::Permission => " · Permission lost", StopReason::Shutdown => " · Backend stopped",
        }),
    }
}
