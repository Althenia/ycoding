use super::{Action as HostAction, *};
use crate::interaction::{
    Cleanup, Command, Generation, Mutation, Owner, PauseReason, Platform, Status, StopReason, View,
};
use crate::live_control::{
    Access, AnchorStore, Capability, ENTRY_LABEL, Escapes, HighlightHelper, Ink, Listening, Mode,
    PillAnchor, PillGeometry, PillPaletteV3, PillTiming, Point, Report, Transcript,
};
use ycoding_client::voice_device::LiveVoiceEvent;

const PILL_CAPTION: usize = 160;
pub(super) const PILL_INPUT_FIELD: &str = "live-pill-input";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ScreenTarget {
    Pill,
    ActivePill,
    DrawOnScreen,
    DrawingTools,
    MacAccessOff,
    MacSetup,
    ManualTakeover,
}

pub(super) fn screen_target_for_id(id: usize) -> Option<ScreenTarget> {
    match id {
        31 => Some(ScreenTarget::Pill),
        32 => Some(ScreenTarget::ActivePill),
        33 => Some(ScreenTarget::DrawOnScreen),
        43 => Some(ScreenTarget::DrawingTools),
        48 => Some(ScreenTarget::MacAccessOff),
        115 => Some(ScreenTarget::MacSetup),
        116 => Some(ScreenTarget::ManualTakeover),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SetupFeature {
    MacControl,
    Voice,
    Chrome,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct MacSetupFeatures {
    pub(super) mac_control: bool,
    pub(super) voice: bool,
    pub(super) chrome: bool,
}

impl Default for MacSetupFeatures {
    fn default() -> Self {
        Self {
            mac_control: true,
            voice: true,
            chrome: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PillVisual {
    Idle,
    Active,
    Paused,
    Takeover,
    Blocked,
    Done,
}

pub(super) fn pill_visual_state(view: &View) -> PillVisual {
    if matches!(view.status, Read::Failed(_)) || missing_capability_notice(view).is_some() {
        return PillVisual::Blocked;
    }
    match &view.status {
        Read::Ready(Status::Pending { .. } | Status::Active { .. }) => PillVisual::Active,
        Read::Ready(Status::Paused {
            reason: PauseReason::UserTakeover,
            ..
        }) => PillVisual::Takeover,
        Read::Ready(Status::Paused { .. }) => PillVisual::Paused,
        Read::Ready(Status::Stopped {
            reason: StopReason::Stopped,
            cleanup: Cleanup::Complete,
            ..
        }) => PillVisual::Done,
        Read::Ready(Status::Stopped { .. }) => PillVisual::Blocked,
        _ => PillVisual::Idle,
    }
}

pub(super) fn pill_has_draft(text: &str) -> bool {
    !text.trim().is_empty()
}

pub(super) fn task_detail(view: &View) -> Option<String> {
    view.live
        .as_ref()
        .and_then(|live| live.task.as_ref())
        .map(|task| {
            let mut parts = Vec::new();
            if let Some(step) = &task.step {
                parts.push(step.clone());
            }
            if let Some(phase) = task.outcome {
                parts.push(phase.label().to_owned());
            }
            if let Some(summary) = &task.summary {
                parts.push(summary.clone());
            }
            parts.join(" · ")
        })
        .filter(|text| !text.is_empty())
}

impl Panel {
    fn double_escape(&mut self, view: &View, now: std::time::Instant) -> Option<Generation> {
        let generation = view.stoppable()?.clone();
        self.escapes.press(now).then_some(generation)
    }

    fn leave_takeover(&mut self) {
        if self.open_surface == Some(ScreenTarget::ManualTakeover) {
            self.open_surface = None;
        }
    }

    pub(super) fn close_more(&mut self) -> bool {
        std::mem::take(&mut self.more_open)
    }

    fn choose_overflow(&mut self, action: Action) -> Option<(Owner, Command)> {
        let chosen = match action {
            Action::Pause(owner, generation) => (owner, Command::Pause(generation)),
            Action::StopStep(owner, generation) => (owner, Command::StopAction(generation)),
            _ => return None,
        };
        self.more_open = false;
        self.clear_annotations();
        Some(chosen)
    }
}

fn pill_overflow(sender: &Sender<HostAction>, view: &View) -> Vec<gpui::Stateful<Div>> {
    let mut overflow = Vec::new();
    if let Read::Ready(Status::Active { generation, .. }) = &view.status
        && view.busy.is_none()
    {
        let tx_pause = sender.clone();
        let owner = view.owner.clone();
        let grant = generation.clone();
        overflow.push(
            gpui_view::action_button_with_body(
                "live-pill-pause".into(),
                div()
                    .text_size(px(12.))
                    .text_color(rgb(PillPaletteV3::INPUT_INK))
                    .child("Pause"),
                "Pause".into(),
                None,
                Rc::new(move || {
                    let _ = tx_pause.try_send(HostAction::Live(Action::Pause(
                        owner.clone(),
                        grant.clone(),
                    )));
                }),
            )
            .flex()
            .items_center()
            .justify_center()
            .px(px(6.))
            .h(px(26.))
            .rounded(px(13.)),
        );
    }
    if let Some(generation) = view.controlled()
        && !matches!(view.busy, Some(Mutation::Stop | Mutation::StopAction))
    {
        let tx_act = sender.clone();
        let owner = view.owner.clone();
        let grant = generation.clone();
        overflow.push(
            gpui_view::action_button_with_body(
                "live-pill-stop-action".into(),
                div()
                    .text_size(px(11.))
                    .text_color(rgb(PillPaletteV3::INPUT_PLACEHOLDER_OPEN))
                    .child("Cut step"),
                "Stop current action".into(),
                None,
                Rc::new(move || {
                    let _ = tx_act.try_send(HostAction::Live(Action::StopStep(
                        owner.clone(),
                        grant.clone(),
                    )));
                }),
            )
            .flex()
            .items_center()
            .justify_center()
            .px(px(5.))
            .h(px(24.))
            .rounded(px(12.)),
        );
    }
    overflow
}

const MENU_WIDTH: f32 = 132.;

fn more_menu_origin(
    pill: (f32, f32),
    size: (f32, f32),
    viewport_height: f32,
    rows: usize,
) -> (f32, f32) {
    let height = rows as f32 * 30. + 10.;
    let below = pill.1 + size.1 + 6.;
    let top = if below + height > viewport_height {
        (pill.1 - 6. - height).max(0.)
    } else {
        below
    };
    ((pill.0 + size.0 - MENU_WIDTH).max(0.), top)
}

fn pill_more_menu(rows: Vec<gpui::Stateful<Div>>, origin: (f32, f32)) -> gpui::Stateful<Div> {
    div()
        .id("live-pill-more-menu")
        .debug_selector(|| "live-pill-more-menu".into())
        .role(Role::Menu)
        .aria_label("More Live Control actions")
        .absolute()
        .left(px(origin.0))
        .top(px(origin.1))
        .w(px(MENU_WIDTH))
        .flex()
        .flex_col()
        .gap_1()
        .p(px(6.))
        .rounded(px(13.))
        .bg(rgb(PillPaletteV3::GLASS_OPEN_FROM))
        .border_1()
        .border_color(super::shell::alpha(0xFFFFFF, 0.11))
        .occlude()
        .children(rows)
}

fn pill_stop_or_close(sender: &Sender<HostAction>, view: &View) -> gpui::Stateful<Div> {
    if let Some(generation) = view.stoppable() {
        let tx_stop = sender.clone();
        let owner = view.owner.clone();
        let grant = generation.clone();
        gpui_view::action_button_with_body(
            "live-pill-stop".into(),
            super::icons::icon(super::icons::Icon::Stop, 14., PillPaletteV3::BLOCKED),
            "Stop immediately".into(),
            None,
            Rc::new(move || {
                let _ =
                    tx_stop.try_send(HostAction::Live(Action::Stop(owner.clone(), grant.clone())));
            }),
        )
        .flex()
        .items_center()
        .justify_center()
        .size(px(26.))
        .p_0()
        .rounded(px(13.))
        .bg(super::shell::alpha(0xFFFFFF, 0.06))
    } else {
        let tx_dismiss = sender.clone();
        gpui_view::action_button_with_body(
            "live-pill-dismiss".into(),
            super::icons::icon(super::icons::Icon::Close, 14., PillPaletteV3::ICON_INK),
            "Dismiss".into(),
            None,
            Rc::new(move || {
                let _ = tx_dismiss.try_send(HostAction::Live(Action::DismissDone));
            }),
        )
        .flex()
        .items_center()
        .justify_center()
        .size(px(26.))
        .p_0()
        .rounded(px(13.))
        .bg(super::shell::alpha(0xFFFFFF, 0.06))
    }
}

fn card_stop(
    id: &'static str,
    sender: &Sender<HostAction>,
    view: Option<&View>,
) -> Option<gpui::Stateful<Div>> {
    let view = view?;
    let generation = view.stoppable()?.clone();
    let owner = view.owner.clone();
    let tx_stop = sender.clone();
    Some(gpui_view::action_button(
        id.into(),
        "Stop".into(),
        "Stop".into(),
        None,
        Rc::new(move || {
            let _ = tx_stop.try_send(HostAction::Live(Action::Stop(
                owner.clone(),
                generation.clone(),
            )));
        }),
    ))
}

pub(super) fn watch_escape(
    sender: Sender<HostAction>,
    spent: fn() -> bool,
    current_press: fn() -> Option<u64>,
    cx: &mut gpui::App,
) -> gpui::Subscription {
    let last: Rc<std::cell::Cell<Option<u64>>> = Rc::default();
    let count = Rc::new(move |press: Option<u64>| {
        if press.is_none() || last.replace(press) != press {
            let _ = sender.try_send(HostAction::Live(Action::StopKey));
        }
    });
    let field = count.clone();
    crate::gpui_input::watch_field_escape(Rc::new(move |press| field(press)));
    cx.intercept_keystrokes(move |event, _, _| {
        if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() && !spent() {
            count(current_press());
        }
    })
}

fn pill_more_button(sender: Sender<HostAction>, open: bool) -> gpui::Stateful<Div> {
    gpui_view::action_button_with_body(
        "live-pill-more".into(),
        div()
            .text_size(px(12.))
            .text_color(rgb(PillPaletteV3::INPUT_INK))
            .child("More"),
        "More".into(),
        Some(open),
        Rc::new(move || {
            let _ = sender.try_send(HostAction::Live(Action::ToggleMore));
        }),
    )
    .flex()
    .items_center()
    .justify_center()
    .px(px(6.))
    .h(px(26.))
    .rounded(px(13.))
}

pub(super) fn pill_title(view: &View) -> String {
    let missing = view.missing_control_access();
    if missing.contains(&Capability::ScreenRecording) {
        "Screen access is off".into()
    } else if let Some(capability) = missing.first() {
        format!("{} access is off", capability.label())
    } else {
        pill_status_copy(view)
    }
}

pub(super) fn pill_status_copy(view: &View) -> String {
    if let Some(busy) = view.busy {
        return match busy {
            Mutation::Request => "Requesting platform approval…",
            Mutation::Stop => "Stopping immediately…",
            Mutation::Resume => "Resuming control…",
            Mutation::Steer => "Sending instruction…",
            Mutation::Pause => "Pausing control…",
            Mutation::StopAction => "Stopping current action…",
        }
        .into();
    }
    if let Some((notice, _)) = missing_capability_notice(view) {
        return notice;
    }
    match &view.status {
        Read::Loading => "Checking Live Control status…".into(),
        Read::Failed(_) => "Live Control status could not be read.".into(),
        Read::Unavailable | Read::Ready(Status::Unavailable) => {
            "Live Control is idle · no active capture".into()
        }
        Read::Ready(Status::Pending {
            platform: Platform::Macos,
            ..
        }) => "Awaiting approval in macOS…".into(),
        Read::Ready(Status::Pending { .. }) => "Chrome control · Awaiting local approval…".into(),
        Read::Ready(Status::Active {
            platform, label, ..
        }) => {
            let target = view::safe_text(&String::from_utf16_lossy(
                &label.code_units().collect::<Vec<_>>(),
            ));
            let prefix = match platform {
                Platform::Macos => "Mac",
                Platform::Chrome => "Chrome",
            };
            match task_detail(view) {
                Some(detail) => detail.to_string(),
                None if !target.is_empty() => target,
                None => format!("{prefix} control active"),
            }
        }
        Read::Ready(Status::Paused {
            reason: PauseReason::UserTakeover,
            ..
        }) => match task_detail(view) {
            Some(step) => format!("You have control · Last step · {step}"),
            None => "You have control".into(),
        },
        Read::Ready(Status::Paused { reason, .. }) => match reason {
            PauseReason::ForegroundRequired => "Paused · Window needs attention".into(),
            PauseReason::FileChooser => "Paused · File picker needs you".into(),
            PauseReason::Dialog => "Paused · Dialog needs you".into(),
            PauseReason::Captcha => "Paused · CAPTCHA needs you".into(),
            PauseReason::Sensitive => "Paused · Private field needs you".into(),
            PauseReason::UserTakeover => "You have control".into(),
            PauseReason::Protected => "Paused · Protected app needs you".into(),
            PauseReason::PlannerOffline => "Paused · Planner offline".into(),
        },
        Read::Ready(Status::Stopped {
            reason: StopReason::Uncertain,
            ..
        }) => "Stopped · Last uncertain action is not replayed.".into(),
        Read::Ready(Status::Stopped {
            reason: StopReason::Permission,
            ..
        }) => "Mac access is off. Last uncertain action is not replayed.".into(),
        Read::Ready(Status::Stopped {
            cleanup: Cleanup::Failed,
            ..
        }) => "Stopped · Cleanup failed. Check the reported status.".into(),
        Read::Ready(Status::Stopped { reason, .. }) => match reason {
            StopReason::Stopped => "Stopped".into(),
            StopReason::Rejected => "Approval declined".into(),
            StopReason::Expired => "Grant expired".into(),
            StopReason::Disconnected => "Platform disconnected".into(),
            StopReason::TargetLost => "Target window lost".into(),
            StopReason::Shutdown => "Backend stopped".into(),
            StopReason::Permission => {
                "Mac access is off. Last uncertain action is not replayed.".into()
            }
            StopReason::Uncertain => "Stopped · Last uncertain action is not replayed.".into(),
        },
    }
}

#[derive(Clone)]
pub(super) enum Action {
    Toggle,
    Listen(Owner, Generation, u64),
    VoiceSettings(Owner, Generation, u64),
    EndVoice,
    Escape,
    StopKey,
    OpenScreen(usize),
    CloseSurface,
    ToggleDraw,
    ToggleMore,
    UndoDraw,
    ClearDraw,
    ResetPillAnchor,
    ToggleSetupFeature(SetupFeature),
    RecheckAccess,
    AccessRead,
    OpenSettings(&'static str),
    OpenPane(Capability),
    ToggleHighlights,
    RecenterPill,
    SubmitCommand,
    Pause(Owner, Generation),
    StopStep(Owner, Generation),
    Resume(Owner, Generation),
    Stop(Owner, Generation),
    ReturnToTarget,
    DismissDone,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) enum Voice {
    #[default]
    Off,
    Starting,
    Listening,
    Speaking,
    Failed(String),
}

#[derive(Clone)]
struct VoiceTarget {
    owner: Owner,
    generation: Generation,
    attached: bool,
    sequence: u64,
}

impl VoiceTarget {
    fn replaced(&self, view: &View) -> bool {
        view.pill_action
            .as_ref()
            .is_none_or(|(sequence, action)| action == "listen" && *sequence != self.sequence)
    }

    fn current(&self, view: &View) -> bool {
        self.owner == view.owner
            && view.pill_generation() == Some(&self.generation)
            && view.controlled().is_some() == self.attached
    }

    fn refreshing(&self, view: &View) -> bool {
        self.attached
            && self.owner == view.owner
            && view.local
            && matches!(view.status, Read::Loading)
            && view.stoppable() == Some(&self.generation)
            && view.busy != Some(Mutation::Stop)
            && view.pill_action.is_some()
    }

    fn audio(&self, phase: &str, text: &str, level: Option<f64>) -> Intent {
        let mut text: String = view::safe_text(text)
            .chars()
            .filter(|ch| !ch.is_control())
            .take(PILL_CAPTION)
            .collect();
        if phase == "listening" && text.trim().is_empty() {
            text = "Listening…".into();
        }
        let command = Command::ActiveAudio(self.generation.clone(), phase.into(), text, level);
        Intent::Interaction(self.owner.clone(), command)
    }
}

struct VoiceAdmission {
    claim: std::sync::Weak<ycoding_client::interaction::PillVoiceClaim>,
    start: futures_channel::oneshot::Sender<async_channel::Receiver<LiveVoiceEvent>>,
}

enum VoiceSignal {
    Claimed(VoiceAdmission),
    Device(LiveVoiceEvent),
}

async fn watch_microphone(
    target: VoiceTarget,
    sender: Sender<VoiceSignal>,
    executor: gpui::BackgroundExecutor,
) {
    use futures_util::{FutureExt as _, select_biased};
    let claim =
        match crate::interaction::claim_microphone(&target.owner.session.id, &target.generation) {
            Ok(Some(claim)) => std::sync::Arc::new(claim),
            Ok(None) => return,
            Err(message) => {
                let _ = sender
                    .send(VoiceSignal::Device(LiveVoiceEvent::Failed(message.into())))
                    .await;
                return;
            }
        };
    let (start, started) = futures_channel::oneshot::channel();
    let admission = VoiceAdmission {
        claim: std::sync::Arc::downgrade(&claim),
        start,
    };
    if !claim.is_current() || sender.send(VoiceSignal::Claimed(admission)).await.is_err() {
        return;
    }
    let events = select_biased! {
        _ = sender.closed().fuse() => return,
        events = started.fuse() => match events {
            Ok(events) => events,
            Err(_) => return,
        },
    };
    let deadline = executor.now() + Duration::from_secs(12);
    let mut ready = false;
    loop {
        let event = select_biased! {
            _ = sender.closed().fuse() => return,
            event = events.recv().fuse() => Some(event),
            _ = executor.timer(Duration::from_millis(250)).fuse() => None,
        };
        if !claim.is_current() {
            return;
        }
        if !ready && executor.now() >= deadline {
            let _ = sender
                .send(VoiceSignal::Device(LiveVoiceEvent::Failed(
                    "Microphone startup timed out. Check Mac speech access and try again.".into(),
                )))
                .await;
            sender.closed().await;
            return;
        }
        let Some(event) = event else { continue };
        let event = event.unwrap_or_else(|_| {
            LiveVoiceEvent::Failed("The voice device disconnected. Start listening again.".into())
        });
        ready |= matches!(event, LiveVoiceEvent::Listening);
        let done = matches!(
            event,
            LiveVoiceEvent::Ended | LiveVoiceEvent::Failed(_) | LiveVoiceEvent::StopPhrase
        );
        if sender.send(VoiceSignal::Device(event)).await.is_err() {
            return;
        }
        if done {
            sender.closed().await;
            return;
        }
    }
}

struct Active {
    route: Option<crate::voice_audio::VoiceRoute>,
    listening: Box<dyn Listening>,
    narrator: crate::live_control::Narrator,
    ready: bool,
}

#[derive(Clone, Debug)]
struct DragState {
    start: (f32, f32),
    offset: (f32, f32),
    moved: bool,
    display_key: String,
    viewport: (f32, f32),
}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) voice: Voice,
    pub(super) transcript: Transcript,
    escapes: Escapes,
    active: Option<Active>,
    target: Option<VoiceTarget>,
    reader: Option<gpui::Task<()>>,
    generation: u64,
    voice_request: Option<bool>,
    pill_seen: Option<(Owner, u64)>,
    pub(super) open_surface: Option<ScreenTarget>,
    pub(super) expanded: bool,
    pub(super) draw_mode: bool,
    draw_opener: Option<gpui::WeakFocusHandle>,
    pub(super) more_open: bool,
    pub(super) ink: Ink,
    pub(super) anchors: AnchorStore,
    drag: Option<DragState>,
    anchors_path: Option<std::path::PathBuf>,
    helper: Option<HighlightHelper>,
    helper_supports_highlights: bool,
    pub(super) setup_features: MacSetupFeatures,
    pill_draft_nonempty: bool,
    last_grant: Option<Generation>,
    last_owner: Option<Owner>,
    last_paused: bool,
    last_missing_caps: bool,
}

impl Panel {
    pub(super) fn load(path: std::path::PathBuf) -> Self {
        let helper = HighlightHelper(HighlightHelper::DOMAIN.to_owned());
        let mut panel = Self::default();
        panel.anchors = AnchorStore::load(&path);
        panel.anchors_path = Some(path);
        panel.helper_supports_highlights = helper.supports();
        panel.helper = Some(helper);
        panel
    }

    fn send_highlights(&mut self) -> Option<String> {
        let helper = self.helper.as_ref()?;
        self.helper_supports_highlights = helper.supports();
        (!helper.apply(self.anchors.highlights()))
            .then(|| "The Mac helper did not receive the screen highlight setting.".to_owned())
    }

    fn save_anchors(&self) -> Option<String> {
        let path = self.anchors_path.as_ref()?;
        self.anchors.save(path).err().map(|error| error.to_string())
    }

    pub(super) fn end_voice(&mut self) {
        if let Some(active) = self.active.take() {
            active.listening.end();
        }
        self.target = None;
        self.reader = None;
        self.generation = self.generation.wrapping_add(1);
        self.transcript
            .observe(self.generation, &LiveVoiceEvent::Ended);
        self.voice = Voice::Off;
    }

    fn set_drawing(&mut self, enabled: bool, window: &mut Window, cx: &mut App) {
        if self.draw_mode == enabled {
            return;
        }
        self.draw_mode = enabled;
        if enabled {
            self.draw_opener = window.focused(cx).map(|handle| handle.downgrade());
        } else {
            self.ink.end();
            if let Some(opener) = self.draw_opener.take().and_then(|handle| handle.upgrade()) {
                window.focus(&opener, cx);
            }
        }
    }

    pub(super) fn clear_annotations(&mut self) {
        self.ink.clear();
        self.draw_mode = false;
        self.draw_opener = None;
    }

    fn stop(
        &mut self,
        view: &View,
        owner: Owner,
        generation: Generation,
    ) -> Option<(Owner, Command)> {
        if owner != view.owner
            || view.stoppable() != Some(&generation)
            || view.busy == Some(Mutation::Stop)
        {
            return None;
        }
        self.more_open = false;
        self.end_voice();
        self.clear_annotations();
        Some((owner, Command::Stop(generation)))
    }

    fn refresh_on_return(&self, view: &View) -> Option<Command> {
        (matches!(
            self.open_surface,
            Some(
                ScreenTarget::MacAccessOff | ScreenTarget::MacSetup | ScreenTarget::ManualTakeover
            )
        ) || view.stoppable().is_some()
            || !view.missing_control_access().is_empty())
        .then_some(Command::Refresh)
    }

    fn sync_target(&mut self, view: Option<&View>) -> bool {
        let owner = view.map(|view| view.owner.clone());
        let grant = view.and_then(View::stoppable).cloned();
        let paused = view.is_some_and(|view| {
            matches!(view.status, Read::Ready(Status::Paused { .. }))
                || matches!(view.status, Read::Loading)
                    && self.last_paused
                    && grant == self.last_grant
        });
        let missing = view.is_some_and(|view| !view.missing_control_access().is_empty());
        let interrupted = (paused && !self.last_paused) || (missing && !self.last_missing_caps);
        let changed = self.last_grant != grant;
        if self.last_owner != owner || changed && self.last_grant.is_some() || interrupted {
            self.clear_annotations();
            if matches!(self.voice, Voice::Failed(_)) {
                self.voice = Voice::Off;
            }
        }
        if interrupted && self.target.is_some() {
            self.end_voice();
        }
        self.last_owner = owner;
        self.last_grant = grant;
        self.last_paused = paused;
        self.last_missing_caps = missing;
        changed && self.last_grant.is_some() && !self.anchors.highlights()
    }

    fn sync_scope(
        &mut self,
        generation: Option<&str>,
        origin: (f32, f32),
        scale: f32,
        viewport: (f32, f32),
    ) {
        let key = Ink::scope_key(generation, origin, scale, viewport);
        let was_bound = self.ink.is_scoped();
        if self.ink.set_scope(Some(key)) && was_bound {
            self.draw_mode = false;
            self.draw_opener = None;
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
    if let Some((notice, _)) = missing_capability_notice(view) {
        return format!("{ENTRY_LABEL}. {notice}");
    }
    if !pill_available(view) && view.controlled().is_none() {
        return format!("{ENTRY_LABEL}. {}", pill_unavailable_reason(view));
    }
    if !voice_ready && !view.background_pill() {
        return format!("{ENTRY_LABEL}. {voice_issue}");
    }
    ENTRY_LABEL.to_owned()
}

pub(super) fn missing_capability_notice(view: &View) -> Option<(String, Option<&'static str>)> {
    let missing = view.missing_control_access();
    if missing.is_empty() {
        return None;
    }
    let labels = missing
        .iter()
        .map(|capability| capability.label())
        .collect::<Vec<_>>()
        .join(", ");
    let url = missing
        .iter()
        .find_map(|capability| capability.settings_url());
    Some((
        format!("Mac access is off: {labels}. Last uncertain action is not replayed."),
        url,
    ))
}

fn mac_access_copy(
    reported: Option<String>,
    grants: Option<super::access::MacGrants>,
) -> (&'static str, String) {
    if let Some(text) = reported {
        return ("Mac access off", text);
    }
    let needed = [Capability::Accessibility, Capability::ScreenRecording];
    let off = needed
        .into_iter()
        .filter(|capability| grants.is_some_and(|grants| grants.of(*capability) == Access::Missing))
        .map(Capability::label)
        .collect::<Vec<_>>();
    if !off.is_empty() {
        return (
            "Mac access off",
            format!(
                "Mac access is off: {}. Last uncertain action is not replayed.",
                off.join(", ")
            ),
        );
    }
    if grants.is_some_and(|grants| {
        needed
            .into_iter()
            .all(|capability| grants.of(capability) == Access::Granted)
    }) {
        return (
            "Mac access on",
            "No missing Mac permissions reported. Last uncertain action is not replayed.".into(),
        );
    }
    (
        "Mac access",
        "Mac access is not reported yet. Last uncertain action is not replayed.".into(),
    )
}

fn system_access_summary(report: &Report) -> String {
    [Capability::Accessibility, Capability::ScreenRecording]
        .into_iter()
        .map(|capability| {
            format!(
                "{}: {}",
                capability.label(),
                access_label(report.access(capability))
            )
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn capability_detail(capability: Capability) -> &'static str {
    match capability {
        Capability::Helper => "Runs local Mac automation safely",
        Capability::Accessibility => "Control the pointer and keyboard",
        Capability::ScreenRecording => "Read the selected screen",
        Capability::ChromeExtension => "Observe and act in the selected tab",
        Capability::Microphone => "Optional voice input",
    }
}

fn access_label(access: Access) -> &'static str {
    match access {
        Access::Granted => "Available",
        Access::Missing => "Off",
        Access::Unsupported => "Unsupported",
        Access::Unknown => "Unknown",
    }
}

fn rounded_rect_points(
    bounds: Bounds<gpui::Pixels>,
    radius: f32,
    per_corner: usize,
) -> Vec<(f32, f32)> {
    let x0 = f32::from(bounds.origin.x);
    let y0 = f32::from(bounds.origin.y);
    let w = f32::from(bounds.size.width).max(1.0);
    let h = f32::from(bounds.size.height).max(1.0);
    let r = radius.clamp(0.0, (w / 2.0).min(h / 2.0));
    let mut pts = Vec::with_capacity((per_corner + 1) * 4);
    let corners = [
        (x0 + w - r, y0 + r, -std::f32::consts::FRAC_PI_2),
        (x0 + w - r, y0 + h - r, 0.0),
        (x0 + r, y0 + h - r, std::f32::consts::FRAC_PI_2),
        (x0 + r, y0 + r, std::f32::consts::PI),
    ];
    for (cx, cy, start) in corners {
        for step in 0..=per_corner {
            let angle = start + (step as f32 / per_corner as f32) * std::f32::consts::FRAC_PI_2;
            pts.push((cx + r * angle.cos(), cy + r * angle.sin()));
        }
    }
    pts
}

fn conic_border_canvas(
    border: f32,
    radius: f32,
    phase: f32,
    alpha: f32,
    bloom: bool,
) -> gpui::Canvas<()> {
    gpui::canvas(
        |_, _, _| (),
        move |bounds: Bounds<gpui::Pixels>, (), window, _| {
            if bloom {
                let count = 16usize;
                let step = f32::from(bounds.size.width) / count as f32;
                let half_h = bounds.size.height / 2.0;
                for index in 0..count {
                    let t = index as f32 / count as f32;
                    let top_hue = PillPaletteV3::conic_hue(t * 0.5 - phase);
                    let bot_hue = PillPaletteV3::conic_hue(1.0 - t * 0.5 - phase);
                    for (y, hue) in [(gpui::px(0.), top_hue), (half_h, bot_hue)] {
                        let anchor = Bounds::new(
                            bounds.origin + gpui::point(gpui::px(step * index as f32), y),
                            gpui::size(gpui::px(step), half_h),
                        );
                        window.paint_drop_shadows(
                            anchor,
                            gpui::Corners::all(gpui::px(radius)),
                            &[gpui::BoxShadow {
                                color: super::shell::alpha(hue, 0.68 * alpha * 0.42),
                                offset: gpui::point(gpui::px(0.), gpui::px(0.)),
                                blur_radius: gpui::px(13.),
                                spread_radius: gpui::px(0.),
                                inset: false,
                            }],
                        );
                    }
                }
            }
            let inset_bounds = Bounds::new(
                bounds.origin + gpui::point(gpui::px(border * 0.5), gpui::px(border * 0.5)),
                gpui::size(
                    gpui::px((f32::from(bounds.size.width) - border).max(1.0)),
                    gpui::px((f32::from(bounds.size.height) - border).max(1.0)),
                ),
            );
            let pts = rounded_rect_points(inset_bounds, (radius - border * 0.5).max(0.0), 6);
            let len = pts.len();
            if len < 2 {
                return;
            }
            for i in 0..len {
                let a = pts[i];
                let b = pts[(i + 1) % len];
                let t = i as f32 / len as f32;
                let mut path = gpui::PathBuilder::stroke(gpui::px(border));
                path.move_to(gpui::point(gpui::px(a.0), gpui::px(a.1)));
                path.line_to(gpui::point(gpui::px(b.0), gpui::px(b.1)));
                if let Ok(built) = path.build() {
                    window.paint_path(
                        built,
                        super::shell::alpha(PillPaletteV3::conic_hue(t - phase), alpha),
                    );
                }
            }
        },
    )
}

fn grip_dots() -> impl IntoElement {
    let dot = || {
        div()
            .size(px(2.5))
            .rounded(px(2.))
            .bg(rgb(PillPaletteV3::HANDLE_INK))
    };
    div()
        .flex()
        .flex_col()
        .gap(px(2.5))
        .items_center()
        .justify_center()
        .children((0..3).map(|_| div().flex().gap(px(2.5)).child(dot()).child(dot())))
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
        self.live.target.is_some() || self.live_view().and_then(View::stoppable).is_some()
    }

    pub(super) fn open_screen(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) -> bool {
        let Some(target) = screen_target_for_id(id) else {
            return false;
        };
        self.live.open_surface = Some(target);
        self.live
            .set_drawing(target == ScreenTarget::DrawingTools, window, cx);
        match target {
            ScreenTarget::Pill | ScreenTarget::DrawingTools => self.live.expanded = false,
            ScreenTarget::ActivePill | ScreenTarget::DrawOnScreen => self.live.expanded = true,
            ScreenTarget::MacAccessOff | ScreenTarget::MacSetup | ScreenTarget::ManualTakeover => {}
        }
        cx.notify();
        true
    }

    pub(super) fn sync_pill_draft(&mut self, field: &str) {
        if field == PILL_INPUT_FIELD {
            self.live.pill_draft_nonempty = pill_has_draft(&self.field_text(PILL_INPUT_FIELD));
        }
    }

    pub(super) fn on_window_focus_recheck(&mut self) {
        let wake = self.sender.clone();
        self.mac_access.refresh_on_return(
            self.access_card,
            (self.state.page == Page::Settings).then_some(self.settings_page),
            self.live.open_surface,
            move || {
                let _ = wake.try_send(HostAction::Live(Action::AccessRead));
            },
        );
        if let Some(view) = self.live_view()
            && let Some(command) = self.live.refresh_on_return(view)
        {
            self.dispatch(Intent::Interaction(view.owner.clone(), command));
        }
    }

    pub(super) fn sync_live(&mut self, _window: &mut Window, cx: &mut App) {
        let view = self.live_view().cloned();
        let prior = self.live.target.clone();
        let listening = self.live.active.is_some();
        if self.live.sync_target(view.as_ref()) {
            self.notice = self.live.send_highlights();
        }
        let Some(view) = view else {
            if self.live.target.is_some() {
                self.live.end_voice();
            }
            self.live.voice_request = None;
            return;
        };
        if let Some(target) = prior
            && self.live.target.is_none()
            && target.current(&view)
            && !target.replaced(&view)
        {
            if listening {
                self.dispatch(target.audio("idle", "", None));
                if matches!(view.status, Read::Ready(Status::Paused { .. })) {
                    self.cue(crate::voice_audio::CueKind::Pause);
                }
            } else {
                self.dispatch(Intent::Interaction(
                    target.owner,
                    Command::VoiceEnded(target.generation),
                ));
            }
        }
        if let Some(target) = &self.live.target {
            let blocked = self.live.active.is_some()
                && (view.report.as_ref().is_some_and(|report| {
                    matches!(
                        report.access(Capability::Microphone),
                        Access::Missing | Access::Unsupported
                    ) || report.speech().is_err()
                }) || view
                    .live
                    .as_ref()
                    .and_then(|live| live.task.as_ref())
                    .is_some_and(|task| task.decisions > 0));
            let lost_route = self
                .live
                .active
                .as_ref()
                .and_then(|active| active.route.as_ref())
                .is_some_and(|route| {
                    !self
                        .voice_capabilities()
                        .is_some_and(|caps| route.available(caps))
                });
            if (!target.current(&view) && !target.refreshing(&view))
                || self.live.active.is_some() && self.voice_scope().is_none()
                || !view.report.as_ref().is_some_and(|report| report.pill)
                || target.replaced(&view)
                || blocked
                || lost_route
                || view.notice == Some(crate::interaction::AUDIO_UNAVAILABLE)
            {
                let done = target.attached
                    && matches!(
                        view.status,
                        Read::Ready(Status::Stopped { .. } | Status::Unavailable)
                    );
                if target.current(&view) && !target.replaced(&view) && self.live.active.is_some() {
                    self.end_listening();
                } else {
                    self.live.end_voice();
                }
                if done {
                    self.cue(crate::voice_audio::CueKind::Done);
                }
            }
        }
        let voice_request = view
            .live
            .as_ref()
            .and_then(|live| live.task.as_ref())
            .and_then(|task| task.voice);
        if voice_request != self.live.voice_request {
            self.live.voice_request = voice_request;
            if voice_request == Some(false) && self.live.target.is_some() {
                self.end_listening();
            }
        }
        if let Some((sequence, action)) = &view.pill_action
            && self
                .live
                .pill_seen
                .as_ref()
                .is_none_or(|(owner, seen)| owner != &view.owner || sequence > seen)
        {
            self.live.pill_seen = Some((view.owner.clone(), *sequence));
            let Some(generation) = view.pill_generation() else {
                return;
            };
            match action.as_str() {
                "listen" if self.live.target.is_none() => {
                    let _ = self.sender.try_send(HostAction::Live(Action::Listen(
                        view.owner.clone(),
                        generation.clone(),
                        *sequence,
                    )));
                }
                "end_voice" => self.end_listening(),
                "settings" => {
                    let session = view.owner.session.id.clone();
                    let action =
                        Action::VoiceSettings(view.owner.clone(), generation.clone(), *sequence);
                    let sender = self.sender.clone();
                    let owns = cx
                        .background_executor()
                        .spawn(async move { crate::interaction::takes_pill_actions(&session) });
                    cx.spawn(async move |_| {
                        if owns.await {
                            let _ = sender.try_send(HostAction::Live(action));
                        }
                    })
                    .detach();
                }
                _ => {}
            }
        }
        if let Some(active) = &mut self.live.active
            && active.ready
            && let Some(generation) = view.controlled()
        {
            let task = view.live.as_ref().and_then(|live| live.task.as_ref());
            let running = matches!(view.status, Read::Ready(Status::Active { .. }));
            for speech in active.narrator.next(Some(generation), running, task) {
                match speech {
                    crate::live_control::Speech::Cut => active.listening.cut(),
                    crate::live_control::Speech::Say {
                        text,
                        generation,
                        intent,
                    } => {
                        if let Err(reason) = active.listening.say(&text, &generation, intent) {
                            self.live.voice = Voice::Failed(view::safe_text(&reason));
                        }
                    }
                }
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
            Action::OpenScreen(id) => {
                self.open_screen(id, window, cx);
            }
            Action::CloseSurface => {
                self.live.clear_annotations();
                self.live.drag = None;
                self.live.open_surface = None;
                cx.notify();
            }
            Action::ToggleMore => {
                self.live.more_open = !self.live.more_open;
                cx.notify();
            }
            Action::ToggleDraw => {
                self.live.set_drawing(!self.live.draw_mode, window, cx);
                cx.notify();
            }
            Action::UndoDraw => {
                self.live.ink.undo();
                cx.notify();
            }
            Action::ClearDraw => {
                self.live.ink.clear();
                cx.notify();
            }
            Action::ResetPillAnchor => {
                let key = window
                    .display(cx)
                    .map(|display| format!("{:?}", display.id()))
                    .unwrap_or_else(|| "default".into());
                self.live.anchors.reset(&key);
                self.notice = self.live.save_anchors();
                cx.notify();
            }
            Action::RecenterPill => {
                self.live.anchors.recenter();
                self.notice = self.live.save_anchors();
                cx.notify();
            }
            Action::ToggleHighlights => {
                let on = !self.live.anchors.highlights();
                self.live.anchors.set_highlights(on);
                let saved = self.live.save_anchors();
                self.notice = self.live.send_highlights().or(saved);
                cx.notify();
            }
            Action::OpenPane(capability) => {
                self.request_mac_access(capability);
                if let Some(url) = capability.settings_url() {
                    cx.open_url(url);
                }
            }
            Action::ToggleSetupFeature(feature) => {
                match feature {
                    SetupFeature::MacControl => {
                        self.live.setup_features.mac_control =
                            !self.live.setup_features.mac_control;
                    }
                    SetupFeature::Voice => {
                        self.live.setup_features.voice = !self.live.setup_features.voice;
                    }
                    SetupFeature::Chrome => {
                        self.live.setup_features.chrome = !self.live.setup_features.chrome;
                    }
                }
                cx.notify();
            }
            Action::AccessRead => cx.notify(),
            Action::RecheckAccess => {
                self.read_mac_access();
                if let Some(view) = view {
                    self.dispatch(Intent::Interaction(view.owner, Command::Refresh));
                }
            }
            Action::OpenSettings(url) => {
                if let Some(view) = view
                    && super::interaction::allowed_settings_url(&view, url)
                {
                    cx.open_url(url);
                }
            }
            Action::SubmitCommand => {
                let text = self.field_text(PILL_INPUT_FIELD);
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    if let Some(view) = view {
                        if self.live.target.is_some() {
                            self.live_action(Action::EndVoice, window, cx);
                        } else if let Some(generation) = view.pill_generation().cloned() {
                            let command =
                                if view.notice == Some(crate::interaction::AUDIO_PREPARING) {
                                    Command::VoiceEnded(generation)
                                } else {
                                    Command::Listen(generation)
                                };
                            self.dispatch(Intent::Interaction(view.owner, command));
                        } else {
                            self.notice = Some(pill_unavailable_reason(&view).into());
                        }
                    }
                    return;
                }
                let lower = trimmed.to_lowercase();
                if matches!(lower.as_str(), "stop" | "cancel") {
                    if let Some(view) = view
                        && let Some(generation) = view.stoppable().cloned()
                    {
                        self.live_action(Action::Stop(view.owner, generation), window, cx);
                    } else {
                        self.live.clear_annotations();
                    }
                    if let Some(field) = self.inputs.get(PILL_INPUT_FIELD) {
                        field.set_text("");
                    }
                    self.live.pill_draft_nonempty = false;
                    return;
                }
                if lower == "clear" {
                    self.live.clear_annotations();
                    if let Some(field) = self.inputs.get(PILL_INPUT_FIELD) {
                        field.set_text("");
                    }
                    self.live.pill_draft_nonempty = false;
                    self.notice = Some("Annotations cleared.".into());
                    cx.notify();
                    return;
                }
                if trimmed.chars().count() > crate::live_control::MAX_INSTRUCTION {
                    self.notice =
                        Some("Instruction is too long. Give a shorter instruction instead.".into());
                    cx.notify();
                    return;
                }
                if let Some(view) = view {
                    if let Some((message, _)) = missing_capability_notice(&view) {
                        self.notice = Some(message);
                    } else if let Some(generation) = view.controlled().cloned() {
                        self.dispatch(Intent::Interaction(
                            view.owner,
                            Command::Steer {
                                generation,
                                text: trimmed.to_owned(),
                                spoken: false,
                            },
                        ));
                        if let Some(field) = self.inputs.get(PILL_INPUT_FIELD) {
                            field.set_text("");
                        }
                        self.live.pill_draft_nonempty = false;
                    } else {
                        self.notice = Some(
                            "Live Control is not active. Start control before sending instructions."
                                .into(),
                        );
                    }
                }
                cx.notify();
            }
            action @ (Action::Pause(..) | Action::StopStep(..)) => {
                if let Some((owner, command)) = self.live.choose_overflow(action) {
                    self.dispatch(Intent::Interaction(owner, command));
                }
            }
            Action::Resume(owner, generation) => {
                self.live.leave_takeover();
                cx.notify();
                self.dispatch(Intent::Interaction(owner, Command::Resume(generation)));
            }
            Action::Stop(owner, generation) => {
                if let Some(view) = view
                    && let Some((owner, command)) = self.live.stop(&view, owner, generation)
                {
                    self.interaction_image = None;
                    self.companion.preview = None;
                    self.dispatch(Intent::Interaction(owner, command));
                }
            }
            Action::ReturnToTarget => {
                self.live.clear_annotations();
                self.live.open_surface = Some(ScreenTarget::Pill);
                cx.notify();
            }
            Action::DismissDone => {
                self.live.expanded = false;
                if matches!(
                    self.live.open_surface,
                    Some(ScreenTarget::ActivePill | ScreenTarget::DrawOnScreen)
                ) {
                    self.live.open_surface = Some(ScreenTarget::Pill);
                }
                cx.notify();
            }
            Action::Listen(owner, generation, sequence) => {
                if self.live.target.is_none()
                    && let Some(view) = &view
                    && view.owner == owner
                    && view.pill_generation() == Some(&generation)
                    && matches!(&view.pill_action, Some((seq, action)) if *seq == sequence && action == "listen")
                {
                    self.start_listening(
                        VoiceTarget {
                            owner,
                            generation,
                            attached: view.controlled().is_some(),
                            sequence,
                        },
                        window,
                        cx,
                    );
                }
            }
            Action::VoiceSettings(owner, generation, sequence) => {
                if let Some(view) = &view
                    && view.owner == owner
                    && view.pill_generation() == Some(&generation)
                    && matches!(&view.pill_action, Some((seq, action)) if *seq == sequence && action == "settings")
                {
                    self.voice_action(
                        super::voice::Action::Lab(super::voice_lab::Action::Open),
                        window,
                        cx,
                    );
                }
            }
            Action::EndVoice => self.end_listening(),
            Action::Escape => {
                let closed_more = self.live.close_more();
                if closed_more {
                    cx.notify();
                }
                let exited_draw = if closed_more {
                    true
                } else if self.live.draw_mode {
                    self.live.set_drawing(false, window, cx);
                    self.live.clear_annotations();
                    cx.notify();
                    true
                } else {
                    false
                };
                if !exited_draw
                    && view.as_ref().and_then(View::stoppable).is_none()
                    && self.live.open_surface.is_some()
                {
                    self.live.open_surface = None;
                    cx.notify();
                }
            }
            Action::StopKey => {
                if let Some(view) = view
                    && let Some(generation) =
                        self.live.double_escape(&view, std::time::Instant::now())
                {
                    self.live_action(Action::Stop(view.owner, generation), window, cx);
                }
            }
        }
    }

    fn start_listening(
        &mut self,
        target: VoiceTarget,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        if self.voice_scope().is_none_or(|scope| {
            scope.session != target.owner.session.id || scope.revision != target.owner.revision
        }) {
            self.live.voice =
                Voice::Failed("Select the local root Session to use the microphone.".into());
            self.dispatch(Intent::Interaction(
                target.owner,
                Command::VoiceEnded(target.generation),
            ));
            return;
        }
        self.live.generation = self.live.generation.wrapping_add(1);
        let generation = self.live.generation;
        self.live.voice = Voice::Starting;
        self.live.target = Some(target.clone());
        let (sender, signals) = async_channel::bounded(1);
        let executor = cx.background_executor().clone();
        executor
            .spawn(watch_microphone(target, sender, executor.clone()))
            .detach();
        self.live.reader = Some(cx.spawn_in(window, async move |root, cx| {
            loop {
                let signal = signals.recv().await;
                let mut opening = None;
                let accepted = root.update_in(cx, |root, window, cx| {
                    let Some(desktop) = &mut root.0 else {
                        return false;
                    };
                    desktop.refresh(window, cx);
                    if desktop.live.generation != generation {
                        return false;
                    }
                    let Some(target) = desktop.live.target.clone() else {
                        return false;
                    };
                    if desktop
                        .live_view()
                        .is_some_and(|view| target.refreshing(view))
                        && let Ok(VoiceSignal::Device(event)) = &signal
                        && !matches!(
                            event,
                            LiveVoiceEvent::Ended
                                | LiveVoiceEvent::Failed(_)
                                | LiveVoiceEvent::StopPhrase
                                | LiveVoiceEvent::SpeechFailed(_)
                        )
                    {
                        return true;
                    }
                    let Some(view) = desktop
                        .live_view()
                        .filter(|view| target.current(view) && !target.replaced(view))
                        .cloned()
                    else {
                        desktop.end_listening();
                        cx.notify();
                        return false;
                    };
                    match signal {
                        Ok(VoiceSignal::Claimed(admission)) => {
                            match desktop.open_listener(&view, admission.claim, cx.background_executor().clone()) {
                                Ok(start) => opening = Some((target, admission.start, start)),
                                Err(error) => desktop.voice_failure(&target, &error),
                            }
                        }
                        Ok(VoiceSignal::Device(event)) => desktop.heard(&target, event),
                        Err(_) => {
                            desktop.live.end_voice();
                            desktop.dispatch(Intent::Interaction(
                                target.owner,
                                Command::VoiceEnded(target.generation),
                            ));
                        }
                    }
                    cx.notify();
                    desktop.live.generation == generation
                });
                if !matches!(accepted, Ok(true)) {
                    break;
                }
                if let Some((target, start, opening)) = opening {
                    let result = opening.await;
                    let admitted = root.update_in(cx, |root, window, cx| {
                        let Some(desktop) = &mut root.0 else { return false };
                        desktop.refresh(window, cx);
                        if desktop.live.generation != generation {
                            return false;
                        }
                        if !desktop.live_view().is_some_and(|view| target.current(view)
                            && matches!(&view.pill_action, Some((seq, action)) if *seq == target.sequence && action == "listen"))
                            || desktop.voice_scope().is_none()
                        {
                            desktop.end_listening();
                            return false;
                        }
                        match result {
                            Ok(active) => {
                                if start.send(active.listening.events()).is_err() {
                                    active.listening.end();
                                    desktop.live.end_voice();
                                    return false;
                                }
                                desktop.live.active = Some(active);
                            }
                            Err(error) => desktop.voice_failure(&target, &error),
                        }
                        cx.notify();
                        desktop.live.generation == generation
                    });
                    if !matches!(admitted, Ok(true)) {
                        break;
                    }
                }
            }
        }));
    }

    fn open_listener(
        &mut self,
        view: &View,
        claim: std::sync::Weak<ycoding_client::interaction::PillVoiceClaim>,
        executor: gpui::BackgroundExecutor,
    ) -> Result<impl Future<Output = Result<Active, String>> + use<>, String> {
        let report = view
            .report
            .as_ref()
            .filter(|report| report.pill)
            .ok_or("Live control is unavailable. Check the Mac helper and try again.")?;
        let scope = self
            .voice_scope()
            .ok_or("Select the local root Session to use the microphone.")?;
        if let Some((message, _)) = missing_capability_notice(view) {
            return Err(message);
        }
        if matches!(
            report.access(Capability::Microphone),
            Access::Missing | Access::Unsupported
        ) {
            return Err("Microphone access is off. Check System Settings → Privacy & Security → Microphone.".into());
        }
        let task = view.live.as_ref().and_then(|live| live.task.as_ref());
        if task.is_some_and(|task| task.decisions > 0) {
            return Err("Resolve the pending decision before starting the microphone.".into());
        }
        if task.and_then(|task| task.voice) == Some(false) && !view.background_pill() {
            return Err(
                "This task turned voice off. Type a correction, or start a new task to talk."
                    .into(),
            );
        }
        if self.voice.open() {
            return Err("End voice chat before starting Live control speech.".into());
        }
        let mut prefs = self.voice.prefs.clone();
        if view.background_pill() {
            prefs.set_live_cloud(false);
        } else if !self.voice_ready() {
            return Err(self.voice_setup_issue().to_owned());
        }
        report.speech_for(&prefs)?;
        let route = if prefs.live_selection().is_some() {
            match self.gate_for(false) {
                crate::voice_audio::Gate::Wait => {
                    self.load_voice_integrations();
                    return Err(
                        "Checking the API key profile. Start listening again in a moment.".into(),
                    );
                }
                crate::voice_audio::Gate::Blocked(message) => return Err(message),
                _ => {}
            }
            let route = self
                .voice_route()
                .ok_or("Choose an available account in Voice & audio.")?;
            if route.token != prefs.route_token || prefs.source.cloud() != Some(route.cloud) {
                return Err(
                    "Confirm the current account for Live Control in Voice & audio.".into(),
                );
            }
            prefs.bind_route(&route);
            Some(route)
        } else {
            None
        };
        self.stop_auditions();
        let listening = if view.background_pill() {
            self.application
                .start_pill_voice(&scope, view, &prefs, executor, claim)
        } else {
            Box::pin(std::future::ready(
                self.application.start_live_voice(&scope, &prefs),
            ))
        };
        let narrator = crate::live_control::Narrator::after(view.controlled(), task);
        Ok(async move {
            Ok(Active {
                route,
                narrator,
                ready: false,
                listening: listening.await?,
            })
        })
    }

    fn end_listening(&mut self) {
        let target = self.live.target.clone();
        let listening = self.live.active.is_some();
        self.live.end_voice();
        if let Some(target) = target
            && let Some(view) = self.live_view()
            && !target.replaced(view)
        {
            if listening && target.current(view) {
                self.dispatch(target.audio("idle", "", None));
            } else if target.current(view) || target.refreshing(view) {
                self.dispatch(Intent::Interaction(
                    target.owner,
                    Command::VoiceEnded(target.generation),
                ));
            }
        }
    }

    fn voice_failure(&mut self, target: &VoiceTarget, message: &str) {
        let mut message = crate::meeting::safe_status(message);
        if message.is_empty() {
            message = "Voice could not start. Check the microphone and try again.".into();
        }
        self.live.end_voice();
        self.dispatch(target.audio("failed", &message, None));
        self.live.voice = Voice::Failed(message);
    }

    fn heard(&mut self, target: &VoiceTarget, event: LiveVoiceEvent) {
        if let LiveVoiceEvent::Failed(error) | LiveVoiceEvent::SpeechFailed(error) = &event {
            self.voice_failure(target, error);
            return;
        }
        if matches!(event, LiveVoiceEvent::Ended | LiveVoiceEvent::StopPhrase) {
            self.end_listening();
            return;
        }
        let Some(active) = self.live.active.as_mut() else {
            return;
        };
        if !active.ready && !matches!(event, LiveVoiceEvent::Listening) {
            return;
        }
        let heard = self.live.transcript.observe(self.live.generation, &event);
        let feedback = match &event {
            LiveVoiceEvent::Listening => {
                if !std::mem::replace(&mut active.ready, true) {
                    self.cue(crate::voice_audio::CueKind::Listen);
                }
                self.live.voice = Voice::Listening;
                Some(("listening", "", None))
            }
            LiveVoiceEvent::Speaking => {
                self.stop_auditions();
                self.live.voice = Voice::Speaking;
                Some(("speaking", "", None))
            }
            LiveVoiceEvent::Onset => {
                self.stop_auditions();
                None
            }
            LiveVoiceEvent::Instruction { text, .. }
                if text.chars().count() > crate::live_control::MAX_INSTRUCTION =>
            {
                self.voice_failure(
                    target,
                    "Instruction is too long. Give a shorter instruction or type a correction.",
                );
                return;
            }
            LiveVoiceEvent::Partial { .. } => {
                Some(("listening", self.live.transcript.partial(), None))
            }
            LiveVoiceEvent::Level(value) => {
                let level = Some(f64::from(*value) / 255.0);
                match self.live.voice {
                    Voice::Listening => Some(("listening", self.live.transcript.partial(), level)),
                    Voice::Speaking => Some(("speaking", "", level)),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some((phase, text, level)) = feedback {
            self.dispatch(target.audio(phase, text, level));
        }
        let Some(text) = heard else { return };
        if !target.attached {
            self.live.end_voice();
        }
        self.dispatch(Intent::Interaction(
            target.owner.clone(),
            Command::PillSpeech(target.generation.clone(), target.sequence, text),
        ));
    }

    pub(super) fn live_entry_hint(&self) -> Option<String> {
        let view = self.live_view()?;
        Some(entry_tooltip(
            view,
            self.voice_ready(),
            self.voice_setup_issue(),
        ))
    }

    pub(super) fn live_overlay(
        &mut self,
        palette: presentation::ShellPalette,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) -> Option<AnyElement> {
        #[cfg(feature = "visual-fixture")]
        if super::visual_fixture::overlay_hidden() {
            return None;
        }
        let view = self.live_view().cloned();
        let target = self.live.open_surface;
        let engaged = view.as_ref().and_then(|v| v.stoppable().cloned());
        if target.is_none() && engaged.is_none() {
            self.live.close_more();
            return None;
        }
        let viewport_sz = window.viewport_size();
        let viewport = (f32::from(viewport_sz.width), f32::from(viewport_sz.height));
        let scale = window.scale_factor();
        let (display_key, origin) = window
            .display(cx)
            .map(|display| {
                let bounds = display.bounds();
                (
                    format!("{:?}", display.id()),
                    (f32::from(bounds.origin.x), f32::from(bounds.origin.y)),
                )
            })
            .unwrap_or_else(|| ("default".into(), (0.0, 0.0)));
        let gen_str = engaged.as_ref().and_then(|g| g.0.as_str());
        self.live.sync_scope(gen_str, origin, scale, viewport);

        match target {
            Some(ScreenTarget::MacSetup) => {
                return Some(self.mac_setup_card(view.as_ref(), palette));
            }
            Some(ScreenTarget::MacAccessOff) => {
                return Some(self.mac_access_off_card(view.as_ref(), palette));
            }
            Some(ScreenTarget::ManualTakeover) => {
                return Some(self.manual_takeover_card(view.as_ref(), palette));
            }
            _ => {}
        }

        let visual = view.as_ref().map_or(PillVisual::Idle, pill_visual_state);
        let is_open = self.live.expanded
            || visual != PillVisual::Idle
            || view.as_ref().is_some_and(|view| view.stoppable().is_some())
            || matches!(
                target,
                Some(ScreenTarget::ActivePill | ScreenTarget::DrawOnScreen)
            );
        let has_draft = pill_has_draft(&self.field_text(PILL_INPUT_FIELD));
        self.live.pill_draft_nonempty = has_draft;
        let review_bar_open = self.screen_index.index_open;
        let anchor = self.live.anchors.get(&display_key);
        let (pill_w, pill_h) = PillGeometry::size_v3(is_open, viewport.0);
        let (center_x, top_y) = PillGeometry::place_v3(anchor, viewport, is_open, review_bar_open);
        let (left_x, _) = PillGeometry::top_left_v3(anchor, viewport, is_open, review_bar_open);
        let border_pad = if is_open {
            PillPaletteV3::BORDER_OPEN
        } else {
            PillPaletteV3::BORDER_COMPACT
        };
        let status_text = view.as_ref().map_or_else(
            || "Live Control is idle · no active capture".to_owned(),
            pill_status_copy,
        );
        let shown_title = view
            .as_ref()
            .map_or_else(|| status_text.clone(), pill_title);
        let voice_status = match &self.live.voice {
            Voice::Off => view.as_ref().and_then(|view| view.notice),
            Voice::Starting => Some("Starting microphone…"),
            Voice::Listening => Some("Listening"),
            Voice::Speaking => Some("Speaking"),
            Voice::Failed(reason) => Some(reason.as_str()),
        };
        let paused = matches!(visual, PillVisual::Paused | PillVisual::Takeover);
        let status_text = match voice_status {
            Some(label) => format!("{status_text} · {label}"),
            None => status_text,
        };
        let free = view.as_ref().is_some_and(|view| {
            view.busy.is_none()
                && view
                    .live
                    .as_ref()
                    .and_then(|live| live.task.as_ref())
                    .is_none_or(|task| task.decisions == 0)
        });
        let shown_title = match voice_status {
            Some(label) if paused => format!("{shown_title} · {label}"),
            Some(label) if visual == PillVisual::Active && free => {
                format!("{label} · {shown_title}")
            }
            _ => shown_title,
        };
        let draw_mode = self.live.draw_mode;
        let strokes = self.live.ink.strokes.clone();
        let is_dragging = self.live.drag.is_some();
        let is_drawing = self.live.ink.drawing;
        let voice_listening = matches!(self.live.voice, Voice::Listening | Voice::Speaking);
        let voice_starting = matches!(self.live.voice, Voice::Starting)
            || voice_status == Some(crate::interaction::AUDIO_PREPARING);
        let sender = self.sender.clone();
        let animate = gpui_view::frame_motion();
        let placeholder = if is_open {
            "Add an instruction…"
        } else {
            "Ask YCoding…"
        };
        let input_el = self.field(
            PILL_INPUT_FIELD,
            placeholder,
            "",
            Some(HostAction::Live(Action::SubmitCommand)),
            window,
            cx,
        );
        if let Some(input) = self.inputs.get(PILL_INPUT_FIELD) {
            input.on_glass(placeholder);
        }

        let rim: AnyElement = match visual {
            PillVisual::Active if animate => super::motion::cycle(
                gpui::ElementId::Name("live-pill-conic".into()),
                Duration::from_millis(PillTiming::ORBIT_MS),
                move |phase| {
                    conic_border_canvas(border_pad, PillPaletteV3::RADIUS, phase, 1.0, is_open)
                        .size_full()
                },
            ),
            PillVisual::Active => {
                conic_border_canvas(border_pad, PillPaletteV3::RADIUS, 0.0, 1.0, is_open)
                    .size_full()
                    .into_any_element()
            }
            PillVisual::Paused | PillVisual::Takeover => {
                conic_border_canvas(border_pad, PillPaletteV3::RADIUS, 0.0, 0.42, false)
                    .size_full()
                    .into_any_element()
            }
            PillVisual::Done => div()
                .size_full()
                .rounded(px(PillPaletteV3::RADIUS))
                .bg(gpui::linear_gradient(
                    137.,
                    gpui::linear_color_stop(rgb(PillPaletteV3::DONE_FROM), 0.),
                    gpui::linear_color_stop(rgb(PillPaletteV3::DONE_TO), 1.),
                ))
                .into_any_element(),
            PillVisual::Blocked => div()
                .size_full()
                .rounded(px(PillPaletteV3::RADIUS))
                .bg(rgb(PillPaletteV3::BLOCKED))
                .into_any_element(),
            PillVisual::Idle => div()
                .size_full()
                .rounded(px(PillPaletteV3::RADIUS))
                .bg(gpui::linear_gradient(
                    125.,
                    gpui::linear_color_stop(rgb(PillPaletteV3::IDLE_EDGE_FROM), 0.),
                    gpui::linear_color_stop(rgb(PillPaletteV3::IDLE_EDGE_TO), 1.),
                ))
                .into_any_element(),
        };

        let glass_bg = if is_open {
            gpui::linear_gradient(
                125.,
                gpui::linear_color_stop(rgb(PillPaletteV3::GLASS_OPEN_FROM), 0.),
                gpui::linear_color_stop(rgb(PillPaletteV3::GLASS_OPEN_TO), 1.),
            )
        } else {
            gpui::linear_gradient(
                102.,
                gpui::linear_color_stop(
                    super::shell::alpha(PillPaletteV3::GLASS_COMPACT_FROM, 0.96),
                    0.,
                ),
                gpui::linear_color_stop(
                    super::shell::alpha(PillPaletteV3::GLASS_COMPACT_TO, 0.96),
                    1.,
                ),
            )
        };

        let tx_handle = sender.clone();
        let drag_display = display_key.clone();
        let handle = div()
            .id("live-pill-handle")
            .debug_selector(|| "live-pill-handle".into())
            .w(px(20.))
            .h(px(38.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .cursor(if is_dragging {
                gpui::CursorStyle::ClosedHand
            } else {
                gpui::CursorStyle::OpenHand
            })
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |root, event: &gpui::MouseDownEvent, _, cx| {
                    let Some(desktop) = &mut root.0 else {
                        return;
                    };
                    if event.click_count >= 2 {
                        let _ = tx_handle.try_send(HostAction::Live(Action::ResetPillAnchor));
                        cx.stop_propagation();
                        return;
                    }
                    let pos = (f32::from(event.position.x), f32::from(event.position.y));
                    desktop.live.drag = Some(DragState {
                        start: pos,
                        offset: (pos.0 - center_x, pos.1 - top_y),
                        moved: false,
                        display_key: drag_display.clone(),
                        viewport,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(grip_dots());

        let tx_draw = sender.clone();
        let draw_btn = gpui_view::action_button_with_body(
            "live-pill-draw".into(),
            super::icons::icon(
                super::icons::Icon::Edit,
                16.,
                if draw_mode {
                    PillPaletteV3::INK_STROKE
                } else {
                    PillPaletteV3::ICON_INK
                },
            ),
            "Draw on screen".into(),
            Some(draw_mode),
            Rc::new(move || {
                let _ = tx_draw.try_send(HostAction::Live(Action::ToggleDraw));
            }),
        )
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(32.))
        .p_0()
        .rounded(px(16.));

        let tx_submit = sender.clone();
        let right_icon = if has_draft {
            super::icons::Icon::ArrowUp
        } else {
            super::icons::Icon::Microphone
        };
        let right_label = if has_draft {
            "Send"
        } else if voice_starting {
            "Cancel microphone startup"
        } else if voice_listening {
            "Stop listening"
        } else {
            "Try a spoken command"
        };
        let right_btn = gpui_view::action_button_with_body(
            "live-pill-submit".into(),
            super::icons::icon(
                right_icon,
                18.,
                if has_draft || voice_listening {
                    PillPaletteV3::INK_STROKE
                } else {
                    PillPaletteV3::ICON_INK
                },
            ),
            right_label.into(),
            Some(voice_listening && !has_draft),
            Rc::new(move || {
                let _ = tx_submit.try_send(HostAction::Live(Action::SubmitCommand));
            }),
        )
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(32.))
        .p_0()
        .rounded(px(16.));

        let more_open = self.live.more_open;
        let overflow = view
            .as_ref()
            .map_or_else(Vec::new, |view| pill_overflow(&sender, view));
        let status_row = is_open.then(|| {
            let mut actions = div().flex().flex_none().items_center().gap(px(4.));
            if let Some(ref current_view) = view {
                if visual == PillVisual::Blocked
                    && let Some((_, Some(url))) = missing_capability_notice(current_view)
                    && super::interaction::allowed_settings_url(current_view, url)
                {
                    let tx_settings = sender.clone();
                    actions = actions.child(
                        gpui_view::action_button_with_body(
                            "live-pill-open-settings".into(),
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(PillPaletteV3::INK_STROKE))
                                .child("Open Settings"),
                            "Open Settings".into(),
                            None,
                            Rc::new(move || {
                                let _ = tx_settings
                                    .try_send(HostAction::Live(Action::OpenSettings(url)));
                            }),
                        )
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(px(6.))
                        .h(px(26.))
                        .rounded(px(13.)),
                    );
                }
                if !overflow.is_empty() {
                    actions = actions.child(pill_more_button(sender.clone(), more_open));
                }
                if let Read::Ready(Status::Paused { generation, .. }) = &current_view.status
                    && current_view.busy.is_none()
                    && current_view.missing_control_access().is_empty()
                {
                    let tx_res = sender.clone();
                    let owner = current_view.owner.clone();
                    let grant = generation.clone();
                    actions = actions.child(
                        gpui_view::action_button_with_body(
                            "live-pill-resume".into(),
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(PillPaletteV3::INK_STROKE))
                                .child("Resume"),
                            "Resume".into(),
                            None,
                            Rc::new(move || {
                                let _ = tx_res.try_send(HostAction::Live(Action::Resume(
                                    owner.clone(),
                                    grant.clone(),
                                )));
                            }),
                        )
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(px(6.))
                        .h(px(26.))
                        .rounded(px(13.)),
                    );
                }
                actions = actions.child(pill_stop_or_close(&sender, current_view));
            }
            let lead: AnyElement = if visual == PillVisual::Done {
                super::icons::icon(super::icons::Icon::Check, 18., PillPaletteV3::INK_STROKE)
                    .into_any_element()
            } else {
                super::shell::brand_mark(22., palette).into_any_element()
            };
            let tx_status_reset = sender.clone();
            let status_display = display_key.clone();
            div()
                .id("live-pill-status")
                .debug_selector(|| "live-pill-status".into())
                .role(Role::Status)
                .aria_label(status_text.clone())
                .tooltip(super::icons::hint(&status_text, palette))
                .flex_1()
                .min_h_0()
                .mx(px(10.))
                .flex()
                .items_center()
                .gap(px(9.))
                .border_b_1()
                .border_color(super::shell::alpha(0xFFFFFF, 0.11))
                .cursor(if is_dragging {
                    gpui::CursorStyle::ClosedHand
                } else {
                    gpui::CursorStyle::OpenHand
                })
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |root, event: &gpui::MouseDownEvent, _, cx| {
                        let Some(desktop) = &mut root.0 else {
                            return;
                        };
                        if event.click_count >= 2 {
                            let _ =
                                tx_status_reset.try_send(HostAction::Live(Action::ResetPillAnchor));
                            cx.stop_propagation();
                            return;
                        }
                        let pos = (f32::from(event.position.x), f32::from(event.position.y));
                        desktop.live.drag = Some(DragState {
                            start: pos,
                            offset: (pos.0 - center_x, pos.1 - top_y),
                            moved: false,
                            display_key: status_display.clone(),
                            viewport,
                        });
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(lead)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(14.))
                        .line_height(px(17.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(PillPaletteV3::INPUT_INK))
                        .overflow_hidden()
                        .child(shown_title),
                )
                .child(actions)
        });

        if overflow.is_empty() {
            self.live.close_more();
        }
        let more_menu = (more_open && !overflow.is_empty()).then(|| {
            let origin = more_menu_origin(
                (left_x, top_y),
                (pill_w, pill_h),
                viewport.1,
                overflow.len(),
            );
            pill_more_menu(overflow, origin)
        });

        let pill = div()
            .id("live-control-pill")
            .occlude()
            .debug_selector(|| "live-control-pill".into())
            .role(Role::Group)
            .aria_label("Live Control pill")
            .absolute()
            .left(px(left_x))
            .top(px(top_y))
            .w(px(pill_w))
            .h(px(pill_h))
            .rounded(px(PillPaletteV3::RADIUS))
            .p(px(border_pad))
            .shadow(vec![gpui::BoxShadow {
                color: super::shell::alpha(0x000000, 0.44),
                offset: gpui::point(px(0.), px(6.)),
                blur_radius: px(26.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(div().absolute().inset_0().child(rim))
            .child(
                div()
                    .relative()
                    .size_full()
                    .rounded(px((PillPaletteV3::RADIUS - border_pad).max(0.0)))
                    .bg(glass_bg)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .shadow(vec![gpui::BoxShadow {
                        color: super::shell::alpha(0xFFFFFF, 0.082),
                        offset: gpui::point(px(0.), px(1.)),
                        blur_radius: px(0.),
                        spread_radius: px(0.),
                        inset: true,
                    }])
                    .children(status_row)
                    .child(
                        div()
                            .id("live-pill-form")
                            .h(px(44.))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(3.))
                            .pl(px(7.))
                            .pr(px(9.))
                            .when(is_open, |form| form.mx(px(5.)).mb(px(4.)).pt(px(2.)))
                            .child(handle)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(15.))
                                    .text_color(rgb(PillPaletteV3::INPUT_INK))
                                    .child(input_el),
                            )
                            .child(draw_btn)
                            .child(right_btn),
                    ),
            );

        let root_entity = cx.entity();
        let drag_listener = (is_dragging || is_drawing).then(|| {
            gpui::canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    let moving = root_entity.clone();
                    window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                        if phase != gpui::DispatchPhase::Bubble {
                            return;
                        }
                        let pos = (f32::from(event.position.x), f32::from(event.position.y));
                        moving.update(cx, |root, cx| {
                            let Some(desktop) = &mut root.0 else {
                                return;
                            };
                            if let Some(drag) = &mut desktop.live.drag {
                                if !drag.moved
                                    && !PillGeometry::drag_exceeds_threshold(drag.start, pos)
                                {
                                    return;
                                }
                                drag.moved = true;
                                let anchor = PillAnchor::from_point(
                                    pos.0 - drag.offset.0,
                                    pos.1 - drag.offset.1,
                                    drag.viewport,
                                );
                                desktop.live.anchors.set(drag.display_key.clone(), anchor);
                                cx.notify();
                            } else if desktop.live.ink.drawing {
                                desktop.live.ink.extend(Point::from_canvas(
                                    pos,
                                    (0.0, 0.0),
                                    viewport,
                                ));
                                cx.notify();
                            }
                        });
                    });
                    let releasing = root_entity.clone();
                    window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                        if phase != gpui::DispatchPhase::Bubble
                            || event.button != gpui::MouseButton::Left
                        {
                            return;
                        }
                        releasing.update(cx, |root, cx| {
                            let Some(desktop) = &mut root.0 else {
                                return;
                            };
                            let dragged = desktop.live.drag.take();
                            if dragged.as_ref().is_some_and(|drag| drag.moved) {
                                desktop.notice = desktop.live.save_anchors();
                            }
                            if dragged.is_some() || desktop.live.ink.drawing {
                                desktop.live.ink.end();
                                cx.notify();
                            }
                        });
                    });
                },
            )
            .absolute()
            .inset_0()
        });

        let paint_strokes = move |strokes_vec: Vec<Vec<Point>>| {
            gpui::canvas(
                |_, _, _| (),
                move |bounds: Bounds<gpui::Pixels>, (), window, _| {
                    let origin = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                    let sz = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    for stroke in &strokes_vec {
                        let Some((first, rest)) = stroke.split_first() else {
                            continue;
                        };
                        if rest.is_empty() {
                            continue;
                        }
                        let mut glow = gpui::PathBuilder::stroke(px(PillPaletteV3::INK_GLOW_WIDTH));
                        let mut line = gpui::PathBuilder::stroke(px(PillPaletteV3::INK_WIDTH));
                        let p0 = first.to_canvas(origin, sz);
                        glow.move_to(gpui::point(px(p0.0), px(p0.1)));
                        line.move_to(gpui::point(px(p0.0), px(p0.1)));
                        for pt in rest {
                            let p = pt.to_canvas(origin, sz);
                            glow.line_to(gpui::point(px(p.0), px(p.1)));
                            line.line_to(gpui::point(px(p.0), px(p.1)));
                        }
                        if let Ok(path) = glow.build() {
                            window.paint_path(
                                path,
                                super::shell::alpha(PillPaletteV3::INK_STROKE, 0.35),
                            );
                        }
                        if let Ok(path) = line.build() {
                            window.paint_path(path, rgb(PillPaletteV3::INK_STROKE));
                        }
                    }
                },
            )
            .size_full()
        };

        let has_strokes = !strokes.is_empty();
        let ink_layer = if draw_mode {
            Some(
                div()
                    .id("live-ink-canvas")
                    .occlude()
                    .debug_selector(|| "live-ink-canvas".into())
                    .absolute()
                    .inset_0()
                    .cursor(gpui::CursorStyle::Crosshair)
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |root, event: &gpui::MouseDownEvent, _, cx| {
                            if let Some(desktop) = &mut root.0
                                && desktop.live.draw_mode
                            {
                                let pos =
                                    (f32::from(event.position.x), f32::from(event.position.y));
                                desktop.live.ink.begin(Point::from_canvas(
                                    pos,
                                    (0.0, 0.0),
                                    viewport,
                                ));
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }),
                    )
                    .child(paint_strokes(strokes))
                    .into_any_element(),
            )
        } else if has_strokes {
            Some(
                div()
                    .id("live-ink-readonly")
                    .debug_selector(|| "live-ink-readonly".into())
                    .absolute()
                    .inset_0()
                    .child(paint_strokes(strokes))
                    .into_any_element(),
            )
        } else {
            None
        };

        let draw_tools = draw_mode.then(|| {
            let tx_undo = sender.clone();
            let tx_clear = sender.clone();
            let tx_done = sender.clone();
            div()
                .id("live-draw-tools")
                .occlude()
                .debug_selector(|| "live-draw-tools".into())
                .role(Role::Toolbar)
                .aria_label("Drawing tools")
                .absolute()
                .bottom(px(PillPaletteV3::DRAW_BAR_BOTTOM))
                .left(px(((viewport.0 - 166.0) / 2.0).max(12.0)))
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(9.))
                .py(px(6.))
                .rounded(px(PillPaletteV3::DRAW_BAR_RADIUS))
                .bg(super::shell::alpha(PillPaletteV3::DRAW_BAR_BG, 0.96))
                .border_1()
                .border_color(rgb(PillPaletteV3::DRAW_BAR_BORDER))
                .shadow(vec![gpui::BoxShadow {
                    color: super::shell::alpha(0x000000, 0.44),
                    offset: gpui::point(px(0.), px(8.)),
                    blur_radius: px(40.),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .child(
                    gpui_view::action_button_with_body(
                        "live-draw-undo".into(),
                        super::icons::icon(super::icons::Icon::Undo, 16., PillPaletteV3::ICON_INK),
                        "Undo stroke".into(),
                        None,
                        Rc::new(move || {
                            if has_strokes {
                                let _ = tx_undo.try_send(HostAction::Live(Action::UndoDraw));
                            }
                        }),
                    )
                    .size(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(18.))
                    .when(!has_strokes, |btn| btn.opacity(0.45)),
                )
                .child(
                    gpui_view::action_button_with_body(
                        "live-draw-clear".into(),
                        super::icons::icon(
                            super::icons::Icon::Eraser,
                            16.,
                            PillPaletteV3::ICON_INK,
                        ),
                        "Clear annotations".into(),
                        None,
                        Rc::new(move || {
                            if has_strokes {
                                let _ = tx_clear.try_send(HostAction::Live(Action::ClearDraw));
                            }
                        }),
                    )
                    .size(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(18.))
                    .when(!has_strokes, |btn| btn.opacity(0.45)),
                )
                .child(
                    gpui_view::action_button_with_body(
                        "live-draw-done".into(),
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(rgb(PillPaletteV3::INK_STROKE))
                            .child("Done"),
                        "Done".into(),
                        None,
                        Rc::new(move || {
                            let _ = tx_done.try_send(HostAction::Live(Action::ToggleDraw));
                        }),
                    )
                    .px(px(14.))
                    .h(px(40.))
                    .flex()
                    .items_center()
                    .rounded(px(20.)),
                )
        });

        Some(
            div()
                .absolute()
                .inset_0()
                .children(ink_layer)
                .children(drag_listener)
                .child(pill)
                .children(more_menu)
                .children(draw_tools)
                .into_any_element(),
        )
    }

    pub(super) fn live_settings_page(
        &self,
        page: gpui::Div,
        compact: bool,
        palette: presentation::ShellPalette,
    ) -> gpui::Div {
        use super::settings_pages::{pref_heading, pref_row};
        let report = self
            .live_view()
            .and_then(|view| view.report.clone())
            .unwrap_or_default();
        let button = |id: &'static str, label: &'static str, action: Action| {
            let tx = self.sender.clone();
            super::shell::text_action(
                gpui_view::action_button(
                    id.into(),
                    label.into(),
                    label.into(),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(HostAction::Live(action.clone()));
                    }),
                ),
                palette,
            )
            .into_any_element()
        };
        let value = |text: &'static str| {
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(text)
                .into_any_element()
        };
        let row = |id: &'static str,
                   label: &'static str,
                   state: &'static str,
                   hint: &'static str,
                   control: AnyElement| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Group)
                .aria_label(format!("{label}: {state}. {hint}"))
                .child(pref_row(label, hint, compact, palette, control))
        };
        let position = self.live.anchors.position_label();
        let highlights = self.live.anchors.highlights();
        let highlight_state = if highlights { "On" } else { "Off" };
        let highlight_hint = if self.live.helper_supports_highlights {
            "Show where YCoding is working."
        } else {
            "This Mac helper has not reported this setting. An older helper keeps showing highlights until it is updated."
        };
        let tx_highlights = self.sender.clone();
        let page = page
            .child(pref_heading("Control pill", true, palette))
            .child(row(
                "live-pill-position",
                "Pill position",
                position,
                position,
                button("live-recenter", "Recenter", Action::RecenterPill),
            ))
            .child(row(
                "live-takeover",
                "Pause when I take over",
                "Always on",
                "Stop automated input when you start typing.",
                super::settings_pages::pref_toggle_button(
                    "live-takeover-switch".into(),
                    "Pause when I take over".into(),
                    true,
                    false,
                    palette,
                    Rc::new(|| {}),
                )
                .into_any_element(),
            ))
            .child(row(
                "live-highlights",
                "Screen highlights",
                highlight_state,
                highlight_hint,
                super::settings_pages::pref_toggle_button(
                    "live-highlights-switch".into(),
                    "Screen highlights".into(),
                    highlights,
                    true,
                    palette,
                    Rc::new(move || {
                        let _ = tx_highlights.try_send(HostAction::Live(Action::ToggleHighlights));
                    }),
                )
                .into_any_element(),
            ))
            .child(row(
                "live-stop",
                "Stop immediately",
                "Esc twice",
                "",
                value("Esc twice"),
            ))
            .child(pref_heading("On this Mac", false, palette));
        let access = system_access_summary(&report);
        let setup = self.sender.clone();
        let panel = self.sender.clone();
        page.child(
            div()
                .id("live-system-access")
                .debug_selector(|| "live-system-access".into())
                .child(super::settings_pages::pref_link_row(
                    "live-system-access-link".to_owned(),
                    "System access",
                    access,
                    "System access",
                    compact,
                    palette,
                    Rc::new(move || {
                        let _ = setup.try_send(HostAction::Live(Action::OpenScreen(115)));
                    }),
                )),
        )
        .child(super::settings_pages::pref_link_row(
            "settings-live".to_owned(),
            "Open Live Control",
            "Move the pill and start or stop control.",
            "Open Live Control",
            compact,
            palette,
            Rc::new(move || {
                let _ = panel.try_send(HostAction::Live(Action::Toggle));
            }),
        ))
    }

    fn mac_setup_card(
        &self,
        view: Option<&View>,
        palette: presentation::ShellPalette,
    ) -> AnyElement {
        let machine = view
            .and_then(|v| v.report.as_ref())
            .and_then(|r| r.machine.as_deref())
            .unwrap_or("This Mac")
            .to_owned();
        let f = self.live.setup_features;
        let report = view
            .and_then(|v| v.report.as_ref())
            .cloned()
            .unwrap_or_default();
        let rows = report.rows_for(f.mac_control, f.voice, f.chrome);
        let sender = self.sender.clone();
        let toggle = |label: &'static str, feature: SetupFeature, active: bool| {
            let tx = sender.clone();
            super::panels::choice(
                gpui_view::action_button(
                    label.into(),
                    label.into(),
                    label.into(),
                    Some(active),
                    Rc::new(move || {
                        let _ = tx.try_send(HostAction::Live(Action::ToggleSetupFeature(feature)));
                    }),
                ),
                active,
                palette,
            )
        };
        let mut card = super::shell::overlay(column(), palette)
            .id("mac-setup-card")
            .debug_selector(|| "mac-setup-card".into())
            .role(Role::Dialog)
            .aria_label("Mac setup")
            .w_full()
            .max_w(px(560.))
            .mx_auto()
            .mt(px(72.))
            .p_6()
            .gap_4()
            .child(super::panels::page_head(
                &machine,
                "Set up Live Control",
                palette,
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(toggle(
                        "Mac control",
                        SetupFeature::MacControl,
                        f.mac_control,
                    ))
                    .child(toggle("Voice input", SetupFeature::Voice, f.voice))
                    .child(toggle("Chrome extension", SetupFeature::Chrome, f.chrome)),
            );
        if rows.is_empty() {
            let empty = "Select a feature to see its required capabilities.";
            card = card.child(
                div()
                    .id("mac-setup-empty")
                    .role(Role::Group)
                    .aria_label(empty)
                    .text_color(rgb(palette.secondary_ink))
                    .child(empty),
            );
        } else {
            for (capability, access) in rows {
                let mut row = div()
                    .id(capability.label())
                    .role(Role::Group)
                    .aria_label(format!(
                        "{}: {}. {}",
                        capability.label(),
                        access_label(access),
                        capability_detail(capability)
                    ))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .py_2()
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(rgb(palette.ink))
                                    .child(capability.label()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(capability_detail(capability)),
                            ),
                    )
                    .child(
                        div().flex().items_center().gap_2().child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(match access {
                                    Access::Granted => palette.success_ink,
                                    Access::Missing => palette.warning_ink,
                                    _ => palette.secondary_ink,
                                }))
                                .child(access_label(access)),
                        ),
                    );
                if access == Access::Missing
                    && let Some(url) = capability.settings_url()
                    && view.is_some_and(|v| super::interaction::allowed_settings_url(v, url))
                {
                    let tx = sender.clone();
                    row = row.child(super::shell::text_action(
                        gpui_view::action_button(
                            format!("mac-setup-open-{}", capability.label()),
                            "Open Settings".into(),
                            "Open Settings".into(),
                            None,
                            Rc::new(move || {
                                let _ = tx.try_send(HostAction::Live(Action::OpenSettings(url)));
                            }),
                        ),
                        palette,
                    ));
                } else if access != Access::Granted && capability.settings_url().is_some() {
                    let tx = sender.clone();
                    row = row.child(super::shell::text_action(
                        gpui_view::action_button(
                            format!("mac-setup-pane-{}", capability.label()),
                            "Open Settings".into(),
                            format!("Open {} settings", capability.label()),
                            None,
                            Rc::new(move || {
                                let _ = tx.try_send(HostAction::Live(Action::OpenPane(capability)));
                            }),
                        ),
                        palette,
                    ));
                }
                card = card.child(row);
            }
        }
        let tx_open = sender.clone();
        let tx_privacy = sender.clone();
        let tx_recheck = sender.clone();
        let tx_close = sender.clone();
        if let Some(stop) = card_stop("mac-setup-stop", &sender, view) {
            card = card.child(super::shell::text_action(stop, palette));
        }
        div()
            .absolute()
            .inset_0()
            .px_4()
            .child(
                card.child(
                    div()
                        .flex()
                        .gap_2()
                        .flex_wrap()
                        .justify_end()
                        .child(super::shell::text_action(
                            gpui_view::action_button(
                                "mac-setup-open-pill".into(),
                                "Open Live Control".into(),
                                "Open Live Control".into(),
                                None,
                                Rc::new(move || {
                                    let _ =
                                        tx_open.try_send(HostAction::Live(Action::OpenScreen(31)));
                                }),
                            ),
                            palette,
                        ))
                        .child(super::shell::text_action(
                            gpui_view::action_button(
                                "mac-setup-privacy".into(),
                                "Privacy settings".into(),
                                "Privacy settings".into(),
                                None,
                                Rc::new(move || {
                                    let _ =
                                        tx_privacy.try_send(HostAction::Live(Action::CloseSurface));
                                    let _ = tx_privacy.try_send(HostAction::OpenScreen(61));
                                }),
                            ),
                            palette,
                        ))
                        .child(super::shell::text_action(
                            gpui_view::action_button(
                                "mac-setup-recheck".into(),
                                "Recheck access".into(),
                                "Recheck access".into(),
                                None,
                                Rc::new(move || {
                                    let _ = tx_recheck
                                        .try_send(HostAction::Live(Action::RecheckAccess));
                                }),
                            ),
                            palette,
                        ))
                        .child(super::shell::text_action(
                            gpui_view::action_button(
                                "mac-setup-close".into(),
                                "Close".into(),
                                "Close".into(),
                                None,
                                Rc::new(move || {
                                    let _ =
                                        tx_close.try_send(HostAction::Live(Action::CloseSurface));
                                }),
                            ),
                            palette,
                        )),
                ),
            )
            .into_any_element()
    }

    fn mac_access_off_card(
        &self,
        view: Option<&View>,
        palette: presentation::ShellPalette,
    ) -> AnyElement {
        let sender = self.sender.clone();
        let notice = view.and_then(missing_capability_notice);
        let mut actions = div().flex().gap_2().flex_wrap().justify_end();
        if let Some((_, Some(url))) = notice
            && view.is_some_and(|v| super::interaction::allowed_settings_url(v, url))
        {
            let tx = sender.clone();
            actions = actions.child(super::shell::text_action(
                gpui_view::action_button(
                    "mac-access-open-settings".into(),
                    "Open Settings".into(),
                    "Open Settings".into(),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(HostAction::Live(Action::OpenSettings(url)));
                    }),
                ),
                palette,
            ));
        }
        let tx_recheck = sender.clone();
        let tx_setup = sender.clone();
        let tx_close = sender.clone();
        actions = actions
            .child(super::shell::text_action(
                gpui_view::action_button(
                    "mac-access-recheck".into(),
                    "Recheck access".into(),
                    "Recheck access".into(),
                    None,
                    Rc::new(move || {
                        let _ = tx_recheck.try_send(HostAction::Live(Action::RecheckAccess));
                    }),
                ),
                palette,
            ))
            .child(super::shell::text_action(
                gpui_view::action_button(
                    "mac-access-setup".into(),
                    "Mac setup".into(),
                    "Mac setup".into(),
                    None,
                    Rc::new(move || {
                        let _ = tx_setup.try_send(HostAction::Live(Action::OpenScreen(115)));
                    }),
                ),
                palette,
            ))
            .child(super::shell::text_action(
                gpui_view::action_button(
                    "mac-access-close".into(),
                    "Close".into(),
                    "Close".into(),
                    None,
                    Rc::new(move || {
                        let _ = tx_close.try_send(HostAction::Live(Action::CloseSurface));
                    }),
                ),
                palette,
            ));
        if let Some(stop) = card_stop("mac-access-stop", &sender, view) {
            actions = actions.child(super::shell::text_action(stop, palette));
        }
        let (title, message) =
            mac_access_copy(notice.map(|(text, _)| text), self.mac_access.grants());
        div()
            .absolute()
            .inset_0()
            .px_4()
            .child(
                super::shell::overlay(column(), palette)
                    .id("mac-access-off-card")
                    .debug_selector(|| "mac-access-off-card".into())
                    .role(Role::AlertDialog)
                    .aria_label(title)
                    .w_full()
                    .max_w(px(520.))
                    .mx_auto()
                    .mt(px(72.))
                    .p_6()
                    .gap_4()
                    .child(super::panels::page_head(
                        "Recovery · Permissions",
                        title,
                        palette,
                    ))
                    .child(div().text_color(rgb(palette.warning_ink)).child(message))
                    .child(actions),
            )
            .into_any_element()
    }

    fn manual_takeover_card(
        &self,
        view: Option<&View>,
        palette: presentation::ShellPalette,
    ) -> AnyElement {
        let sender = self.sender.clone();
        let takeover = view.and_then(|v| match &v.status {
            Read::Ready(Status::Paused {
                generation,
                reason: PauseReason::UserTakeover,
                ..
            }) => Some((v.owner.clone(), generation.clone(), task_detail(v))),
            _ => None,
        });
        let mut body = super::shell::overlay(column(), palette)
            .id("manual-takeover-card")
            .debug_selector(|| "manual-takeover-card".into())
            .role(Role::Dialog)
            .aria_label("Manual takeover")
            .w_full()
            .max_w(px(500.))
            .mx_auto()
            .mt(px(72.))
            .p_6()
            .gap_4()
            .child(super::panels::page_head(
                if takeover.is_some() {
                    "Live Control · Paused"
                } else {
                    "Live Control"
                },
                if takeover.is_some() {
                    "You have control"
                } else {
                    "Manual takeover"
                },
                palette,
            ));
        let mut actions = div().flex().gap_2().flex_wrap().justify_end();
        if let Some((owner, generation, step)) = takeover {
            if let Some(Read::Ready(Status::Paused { label, .. })) = view.map(|v| &v.status) {
                let target = view::safe_text(&String::from_utf16_lossy(
                    &label.code_units().collect::<Vec<_>>(),
                ));
                if !target.is_empty() {
                    body = body.child(div().text_color(rgb(palette.secondary_ink)).child(target));
                }
            }
            if let Some(step) = step {
                body = body.child(
                    div()
                        .text_color(rgb(palette.secondary_ink))
                        .child(format!("Last step · {step}")),
                );
            }
            let missing_notice = view.and_then(missing_capability_notice);
            let can_resume = view.is_some_and(|v| v.busy.is_none()) && missing_notice.is_none();
            if let Some((notice, url)) = missing_notice {
                body = body.child(div().text_color(rgb(palette.warning_ink)).child(notice));
                let tx = sender.clone();
                actions = actions.child(super::shell::text_action(
                    gpui_view::action_button(
                        "takeover-recheck".into(),
                        "Recheck access".into(),
                        "Recheck access".into(),
                        None,
                        Rc::new(move || {
                            let _ = tx.try_send(HostAction::Live(Action::RecheckAccess));
                        }),
                    ),
                    palette,
                ));
                if let Some(url) = url
                    && view.is_some_and(|v| super::interaction::allowed_settings_url(v, url))
                {
                    let tx_settings = sender.clone();
                    actions = actions.child(super::shell::text_action(
                        gpui_view::action_button(
                            "takeover-open-settings".into(),
                            "Open Settings".into(),
                            "Open Settings".into(),
                            None,
                            Rc::new(move || {
                                let _ = tx_settings
                                    .try_send(HostAction::Live(Action::OpenSettings(url)));
                            }),
                        ),
                        palette,
                    ));
                }
            }
            let tx_res = sender.clone();
            let o1 = owner.clone();
            let g1 = generation.clone();
            actions = actions.child(
                super::shell::text_action(
                    gpui_view::action_button(
                        "takeover-resume".into(),
                        "Resume".into(),
                        "Resume".into(),
                        None,
                        Rc::new(move || {
                            if can_resume {
                                let _ = tx_res.try_send(HostAction::Live(Action::Resume(
                                    o1.clone(),
                                    g1.clone(),
                                )));
                            }
                        }),
                    ),
                    palette,
                )
                .when(!can_resume, |btn| btn.opacity(0.55)),
            );
        } else {
            let status = view
                .map(pill_status_copy)
                .unwrap_or_else(|| "No active Live Control session.".into());
            body = body.child(
                div()
                    .text_color(rgb(palette.secondary_ink))
                    .child(format!("No manual takeover is active. {status}")),
            );
        }
        if let Some(stop) = card_stop("takeover-stop", &sender, view) {
            actions = actions.child(
                super::shell::text_action(stop, palette).text_color(rgb(palette.danger_ink)),
            );
        }
        let tx_return = sender.clone();
        let tx_setup = sender.clone();
        actions = actions
            .child(super::shell::text_action(
                gpui_view::action_button(
                    "takeover-return".into(),
                    "Return to Live Control".into(),
                    "Return to Live Control".into(),
                    None,
                    Rc::new(move || {
                        let _ = tx_return.try_send(HostAction::Live(Action::ReturnToTarget));
                    }),
                ),
                palette,
            ))
            .child(super::shell::text_action(
                gpui_view::action_button(
                    "takeover-setup".into(),
                    "Mac setup".into(),
                    "Mac setup".into(),
                    None,
                    Rc::new(move || {
                        let _ = tx_setup.try_send(HostAction::Live(Action::OpenScreen(115)));
                    }),
                ),
                palette,
            ));
        div()
            .absolute()
            .inset_0()
            .px_4()
            .child(body.child(actions))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod microphone_tests {
    use super::*;
    use crate::interaction::{Call, Flow, Output, claim_microphone};

    fn paused(session: &str) -> (Flow, VoiceTarget) {
        let owner = Owner {
            revision: 7,
            session: crate::session_tools::Session {
                id: session.into(),
                directory: "/synthetic".into(),
                workspace_id: None,
                parent_id: None,
                btw: false,
                standalone: false,
            },
        };
        let generation = Generation("cf3aa01e-85ca-42fd-af3a-dd706075cb34".into());
        let mut flow = Flow::new(owner.clone(), true);
        let status = flow.next().unwrap();
        let paused = Status::Paused {
            platform: Platform::Macos,
            generation: generation.clone(),
            label: "Selected window".into(),
            reason: PauseReason::UserTakeover,
        };
        flow.finish(status, Output::Status(Ok((paused, None))));
        assert!(flow.view.pill_action.is_none() && flow.next().is_none());
        flow.pill_notice(&generation, "listen", Some("evt_press"));
        let Some(read @ Call::Capabilities) = flow.next() else {
            panic!("expected the speech settings read");
        };
        let report = Report::parse(&serde_json::json!({
            "pill":true, "speech":{"input":"system","output":"silent"}
        }));
        flow.finish(read, Output::Capabilities(Some(report)));
        let (sequence, action) = flow.view.pill_action.clone().unwrap();
        assert_eq!(action, "listen");
        let target = VoiceTarget {
            owner,
            generation,
            attached: true,
            sequence,
        };
        assert!(target.current(&flow.view) && flow.view.background_pill());
        assert_eq!(pill_visual_state(&flow.view), PillVisual::Takeover);
        (flow, target)
    }

    fn watch(
        cx: &gpui::TestAppContext,
        target: &VoiceTarget,
    ) -> async_channel::Receiver<VoiceSignal> {
        let (sender, signals) = async_channel::bounded(1);
        cx.executor()
            .spawn(watch_microphone(target.clone(), sender, cx.executor()))
            .detach();
        cx.run_until_parked();
        signals
    }

    fn available(target: &VoiceTarget) -> bool {
        claim_microphone(&target.owner.session.id, &target.generation)
            .unwrap()
            .is_some()
    }

    #[gpui::test]
    fn attached_mic_cancel_before_admission_releases_the_voice_lease(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_, target) = paused("ses_cancel_mic");
        let signals = watch(cx, &target);
        assert_eq!(signals.len(), 1);
        assert!(!available(&target), "startup must already own the lease");
        drop(signals);
        cx.run_until_parked();
        assert!(
            available(&target),
            "cancel left the claim held before device admission"
        );
    }

    #[gpui::test]
    fn attached_mic_paused_feedback_keeps_listening_visible_and_never_resumes(
        cx: &mut gpui::TestAppContext,
    ) {
        let (mut flow, target) = paused("ses_paused_mic");
        let signals = watch(cx, &target);
        let VoiceSignal::Claimed(VoiceAdmission { start, .. }) = signals.try_recv().unwrap() else {
            panic!("missing listener claim");
        };
        let (device, events) = async_channel::bounded(2);
        assert!(start.send(events).is_ok());
        cx.run_until_parked();
        assert!(signals.is_empty() && !available(&target));
        device.try_send(LiveVoiceEvent::Listening).unwrap();
        cx.run_until_parked();
        assert!(matches!(
            signals.try_recv(),
            Ok(VoiceSignal::Device(LiveVoiceEvent::Listening))
        ));
        for level in [None, Some(0.25)] {
            let Intent::Interaction(owner, audio) = target.audio("listening", "", level) else {
                panic!()
            };
            assert_eq!(owner, flow.view.owner);
            flow.command(audio);
            let Some(Call::Mutation(Command::ActiveAudio(sent, phase, text, meter))) = flow.next()
            else {
                panic!("missing feedback")
            };
            assert_eq!(sent, target.generation);
            assert_eq!(phase, "listening");
            assert_eq!(meter, level);
            assert!(
                text.contains("Listening"),
                "the paused Mac pill prints the caption verbatim"
            );
            assert!(flow.next().is_none());
        }
        assert_eq!(pill_visual_state(&flow.view), PillVisual::Takeover);
        assert!(!available(&target), "listening released the lease early");
        drop(signals);
        cx.run_until_parked();
        assert!(device.is_closed() && available(&target));
    }
}

#[cfg(test)]
mod system_access_tests {
    use super::*;

    #[test]
    fn the_system_access_link_states_both_grants_without_inventing_one() {
        assert_eq!(
            system_access_summary(&Report::default()),
            format!(
                "Accessibility: {} · {}: {}",
                access_label(Access::Unknown),
                Capability::ScreenRecording.label(),
                access_label(Access::Unknown)
            )
        );
    }
}

#[cfg(test)]
mod mac_setup_tests {
    use super::*;

    #[test]
    fn mac_setup_lists_the_microphone_before_any_feature_is_chosen() {
        let features = MacSetupFeatures::default();
        let rows =
            Report::default().rows_for(features.mac_control, features.voice, features.chrome);
        assert!(
            rows.iter()
                .any(|(capability, _)| *capability == Capability::Microphone)
        );
    }
}
