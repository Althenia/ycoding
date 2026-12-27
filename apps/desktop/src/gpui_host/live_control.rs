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
            PauseReason::ForegroundRequired => "Paused · Waiting for window focus".into(),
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
    Listen(Owner),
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
    Listening,
    Speaking,
    Failed(String),
}

struct Active {
    route: Option<crate::voice_audio::VoiceRoute>,
    owner: Owner,
    listening: Box<dyn Listening>,
    narrator: crate::live_control::Narrator,
    grant: Option<Generation>,
    paused: bool,
    ready: bool,
    _reader: gpui::Task<()>,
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
        self.generation = self.generation.wrapping_add(1);
        self.transcript
            .observe(self.generation, &LiveVoiceEvent::Ended);
        if !matches!(self.voice, Voice::Failed(_)) {
            self.voice = Voice::Off;
        }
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
        let grant = view.and_then(View::engaged).cloned();
        let paused =
            view.is_some_and(|view| matches!(view.status, Read::Ready(Status::Paused { .. })));
        let missing = view.is_some_and(|view| !view.missing_control_access().is_empty());
        let interrupted = (paused && !self.last_paused) || (missing && !self.last_missing_caps);
        let changed = self.last_grant != grant;
        if self.last_owner != owner || changed && self.last_grant.is_some() || interrupted {
            self.clear_annotations();
        }
        if interrupted && self.active.is_some() {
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
    if !voice_ready {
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
        self.live.active.is_some() || self.live_view().and_then(View::stoppable).is_some()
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

    pub(super) fn sync_live(&mut self, _window: &mut Window, _cx: &mut App) {
        let view = self.live_view().cloned();
        if self.live.sync_target(view.as_ref()) {
            self.notice = self.live.send_highlights();
        }

        if self.live.active.as_ref().is_some_and(|active| {
            view.as_ref().map(|view| &view.owner) != Some(&active.owner)
                || active.route.as_ref().is_some_and(|route| {
                    !self
                        .voice_capabilities()
                        .is_some_and(|caps| route.available(caps))
                })
        }) {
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
                _ if !crate::interaction::takes_pill_actions(&view.owner.session.id) => None,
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
                        if self.live.active.is_some() {
                            self.live_action(Action::EndVoice, window, cx);
                        } else {
                            self.start_listening(view.owner, window, cx);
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
            _ => {}
        }
    }

    fn start_listening(&mut self, owner: Owner, window: &mut Window, cx: &mut Context<Root>) {
        if self
            .live_view()
            .and_then(|view| view.report.as_ref())
            .is_some_and(|report| report.access(Capability::Microphone) == Access::Missing)
        {
            let error = "Mac access is off: Microphone. Last uncertain action is not replayed.";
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
        let mut prefs = self.voice.prefs.clone();
        let active_route = if prefs.live_cloud {
            let Some(route) = self.voice_route() else {
                self.live.voice =
                    Voice::Failed("Choose an available account in Voice & audio.".into());
                return;
            };
            if route.token != prefs.route_token || prefs.source.cloud() != Some(route.cloud) {
                self.live.voice = Voice::Failed(
                    "Confirm the current account for Live Control in Voice & audio.".into(),
                );
                return;
            }
            prefs.bind_route(&route);
            Some(route)
        } else {
            None
        };
        let listening = match self.application.start_live_voice(&scope, &prefs) {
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
            route: active_route,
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
        let draw_mode = self.live.draw_mode;
        let strokes = self.live.ink.strokes.clone();
        let is_dragging = self.live.drag.is_some();
        let is_drawing = self.live.ink.drawing;
        let voice_listening = matches!(self.live.voice, Voice::Listening);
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
