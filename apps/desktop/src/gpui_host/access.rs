use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{App, Context, Div, FontWeight, Window, div, prelude::*, px, rgb};

use super::{
    Action, Desktop, Root, account, column, icons, live_control, panels, screen_index,
    settings_pages, shell, view,
};
use crate::gpui_input::InputCommand;
use crate::gpui_view::{self, SceneProbe as _};
use crate::interaction::{PauseReason, Status};
use crate::live_control::{Access, Capability};
use crate::management;
use crate::presentation::ShellPalette;
use crate::ui::{Connection, ConnectionPhase, Intent, Mode, Page, Read, SessionRow, State};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct MacGrants {
    pub(super) accessibility: Access,
    pub(super) screen_recording: Access,
    pub(super) microphone: Access,
}

impl MacGrants {
    pub(super) fn of(self, capability: Capability) -> Access {
        match capability {
            Capability::Accessibility => self.accessibility,
            Capability::ScreenRecording => self.screen_recording,
            Capability::Microphone => self.microphone,
            Capability::Helper | Capability::ChromeExtension => Access::Unknown,
        }
    }
}

pub(super) trait PermissionSource: Send + Sync {
    fn read(&self) -> MacGrants;
    fn request(&self, capability: Capability);
}

struct FixedPermissions(MacGrants);

impl PermissionSource for FixedPermissions {
    fn read(&self) -> MacGrants {
        self.0
    }
    fn request(&self, _: Capability) {}
}

struct SystemPermissions;

impl PermissionSource for SystemPermissions {
    fn read(&self) -> MacGrants {
        let (accessibility, screen_recording) = parse_report(ask_helper(&["--permission-report"]));
        MacGrants {
            accessibility,
            screen_recording,
            microphone: if ycoding_client::voice_device::microphone_granted() {
                Access::Granted
            } else {
                Access::Missing
            },
        }
    }

    fn request(&self, capability: Capability) {
        match capability {
            Capability::Accessibility => {
                ask_helper(&["--permission-request", "accessibility"]);
            }
            Capability::ScreenRecording => {
                ask_helper(&["--permission-request", "screenRecording"]);
            }
            Capability::Microphone => ycoding_client::voice_device::request_microphone(),
            Capability::Helper | Capability::ChromeExtension => {}
        }
    }
}

fn parse_report(report: Option<String>) -> (Access, Access) {
    let report = report
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .unwrap_or_default();
    let grant = |name: &str| match report[name].as_str() {
        Some("granted") => Access::Granted,
        Some("missing") => Access::Missing,
        _ => Access::Unknown,
    };
    (grant("accessibility"), grant("screenRecording"))
}

fn helper_application() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let application = executable
        .parent()?
        .parent()?
        .join("Helpers/YCoding Interaction.app");
    application.is_dir().then_some(application)
}

fn helper_command(
    application: &std::path::Path,
    output: &std::path::Path,
    arguments: &[&str],
) -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/open");
    command
        .args(["-n", "-g", "-j", "-W", "--stdout"])
        .arg(output)
        .arg(application)
        .arg("--args")
        .args(arguments);
    command
}

fn ask_helper(arguments: &[&str]) -> Option<String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let application = helper_application()?;
    let output = std::env::temp_dir().join(format!(
        "ycoding-mac-access-{}-{}.json",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut child = helper_command(&application, &output, arguments)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(4);
    let finished = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let report = std::fs::read_to_string(&output).ok();
    let _ = std::fs::remove_file(&output);
    report.filter(|_| finished)
}

pub(super) fn observe_window_return<T: 'static>(
    window: &mut Window,
    cx: &Context<T>,
    mut on_return: impl FnMut(&mut T) + 'static,
) {
    cx.observe_window_activation(window, move |host, window, cx| {
        if window.is_window_active() {
            on_return(host);
        }
        cx.notify();
    })
    .detach();
}

#[derive(Default)]
struct GrantRead {
    grants: Option<MacGrants>,
    reading: bool,
    recheck: bool,
}

pub(super) struct MacAccess {
    source: Arc<dyn PermissionSource>,
    state: Arc<Mutex<GrantRead>>,
}

impl Default for MacAccess {
    fn default() -> Self {
        #[cfg(feature = "visual-fixture")]
        if super::visual_fixture::sealed() {
            return Self::new(Arc::new(FixedPermissions(MacGrants {
                accessibility: Access::Granted,
                screen_recording: Access::Missing,
                microphone: Access::Granted,
            })));
        }
        if cfg!(test) {
            return Self::new(Arc::new(FixedPermissions(MacGrants {
                accessibility: Access::Unknown,
                screen_recording: Access::Unknown,
                microphone: Access::Unknown,
            })));
        }
        Self::new(Arc::new(SystemPermissions))
    }
}

impl MacAccess {
    fn new(source: Arc<dyn PermissionSource>) -> Self {
        Self {
            source,
            state: Arc::default(),
        }
    }

    pub(super) fn grants(&self) -> Option<MacGrants> {
        self.state.lock().ok().and_then(|state| state.grants)
    }

    pub(super) fn refresh_on_return(
        &self,
        card: Option<Card>,
        settings: Option<usize>,
        surface: Option<live_control::ScreenTarget>,
        wake: impl FnOnce() + Send + 'static,
    ) -> Option<std::thread::JoinHandle<()>> {
        if card != Some(Card::MacSetup)
            && settings != Some(61)
            && !matches!(
                surface,
                Some(
                    live_control::ScreenTarget::MacSetup | live_control::ScreenTarget::MacAccessOff
                )
            )
        {
            return None;
        }
        self.read(true, wake)
    }

    fn refresh(&self, wake: impl FnOnce() + Send + 'static) -> Option<std::thread::JoinHandle<()>> {
        self.read(false, wake)
    }

    fn read(
        &self,
        recheck: bool,
        wake: impl FnOnce() + Send + 'static,
    ) -> Option<std::thread::JoinHandle<()>> {
        {
            let mut state = self.state.lock().ok()?;
            if state.reading {
                state.recheck |= recheck;
                return None;
            }
            state.reading = true;
        }
        let source = self.source.clone();
        let shared = self.state.clone();
        Some(std::thread::spawn(move || {
            loop {
                let grants = source.read();
                let Ok(mut state) = shared.lock() else { return };
                if std::mem::take(&mut state.recheck) {
                    continue;
                }
                state.grants = Some(grants);
                state.reading = false;
                break;
            }
            wake();
        }))
    }

    fn label(&self, capability: Capability) -> &'static str {
        grant_label(self.grants().map(|grants| grants.of(capability)))
    }

    fn request(&self, capability: Capability) -> std::thread::JoinHandle<()> {
        let source = self.source.clone();
        std::thread::spawn(move || source.request(capability))
    }
}

fn grant_label(grant: Option<Access>) -> &'static str {
    match grant {
        None => "Checking\u{2026}",
        Some(Access::Granted) => "Available",
        Some(Access::Missing) => "Off",
        Some(Access::Unsupported) => "Unsupported",
        Some(Access::Unknown) => "No status from runtime",
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Card {
    Start,
    SignIn,
    Invitation,
    Pairing,
    Recovery,
    Command,
    Notifications,
    NoSpeech,
    Takeover,
    MacSetup,
}

pub(super) fn waiting(state: &State) -> impl Iterator<Item = &SessionRow> {
    match &state.sessions {
        Read::Ready(page) => Some(&page.value.items),
        _ => None,
    }
    .into_iter()
    .flatten()
    .filter(|row| row.waiting && !row.removed && !row.archived)
}

pub(super) const COMMAND_FIELD: &str = "access-commands";

fn command_icon(group: crate::palette::Group) -> icons::Icon {
    use crate::palette::Group;
    match group {
        Group::Gate => icons::Icon::Radio,
        Group::View => icons::Icon::PanelsTopLeft,
        Group::Session => icons::Icon::MessageSquare,
        Group::Model | Group::Usage => icons::Icon::Gauge,
        Group::Autonomy => icons::Icon::Goal,
        Group::WorkspaceGit => icons::Icon::FolderGit,
        Group::ProvidersMcp | Group::Results => icons::Icon::Layers,
        Group::Navigation => icons::Icon::FolderOpen,
        Group::Customize => icons::Icon::Edit,
        Group::Settings => icons::Icon::Command,
        Group::System => icons::Icon::Monitor,
    }
}

const ACCESS_PAGES: [(usize, &str); 7] = [
    (64, "Start YCoding"),
    (65, "Sign in"),
    (66, "Workspace invitation"),
    (67, "Pair a device"),
    (68, "Connection recovery"),
    (69, "Command palette"),
    (70, "Notifications inbox"),
];
const AUDIO_PAGES: [(usize, &str); 5] = [
    (112, "Voice conversation"),
    (113, "Meeting translation"),
    (114, "Meeting without speech"),
    (115, "Mac setup"),
    (116, "Manual takeover"),
];
const SESSION_PAGES: [(usize, &str); 10] = [
    (71, "Session library"),
    (72, "New chat location"),
    (73, "Manage session"),
    (74, "Side chats"),
    (75, "Pending messages"),
    (76, "Session goal"),
    (77, "Profile & effort"),
    (78, "Prompt map"),
    (79, "Tool details"),
    (80, "Cue & Recall"),
];

impl Card {
    pub(super) fn group(self) -> &'static str {
        match self {
            Self::NoSpeech | Self::Takeover | Self::MacSetup => "Audio & access",
            _ => "Access & navigation",
        }
    }

    fn screen(self) -> usize {
        match self {
            Self::Start => 64,
            Self::SignIn => 65,
            Self::Invitation => 66,
            Self::Pairing => 67,
            Self::Recovery => 68,
            Self::Command => 69,
            Self::Notifications => 70,
            Self::NoSpeech => 114,
            Self::MacSetup => 115,
            Self::Takeover => 116,
        }
    }

    pub(super) fn for_screen(id: usize, connection: &Connection) -> Option<Self> {
        match id {
            64 => Some(Self::Start),
            65 => Some(Self::SignIn),
            66 => Some(Self::Invitation),
            67 => Some(Self::Pairing),
            68 if matches!(
                connection.phase,
                ConnectionPhase::Reconnecting | ConnectionPhase::Failed(_)
            ) =>
            {
                Some(Self::Recovery)
            }
            69 => Some(Self::Command),
            70 => Some(Self::Notifications),
            114 => Some(Self::NoSpeech),
            115 => Some(Self::MacSetup),
            116 => Some(Self::Takeover),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Identity {
    Loading,
    SignedOut,
    SigningIn,
    SignedIn,
    Failed(String),
    Unreadable(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Step {
    Workspace,
    SignIn,
    CancelSignIn,
    RetryAccount,
    RefreshAccount,
    Account,
    Machine,
    Reconnect,
    RemotePairing,
    NewMeeting,
    AudioSources,
    LiveControl,
}

impl Step {
    fn id(self) -> &'static str {
        match self {
            Self::Workspace => "access-workspace",
            Self::SignIn => "access-sign-in",
            Self::CancelSignIn => "access-cancel-sign-in",
            Self::RetryAccount => "access-retry-account",
            Self::RefreshAccount => "access-refresh-account",
            Self::Account => "access-account",
            Self::Machine => "access-machine",
            Self::Reconnect => "access-reconnect",
            Self::RemotePairing => "access-remote-pairing",
            Self::NewMeeting => "access-new-meeting",
            Self::AudioSources => "access-audio-sources",
            Self::LiveControl => "access-live-control",
        }
    }

    fn action(self) -> Action {
        match self {
            Self::Workspace => Action::Intent(Intent::Show(Page::Chat)),
            Self::SignIn => Action::Account(account::Action::SignIn),
            Self::CancelSignIn => Action::Account(account::Action::CancelSignIn),
            Self::RetryAccount => Action::Account(account::Action::Retry),
            Self::RefreshAccount => Action::Account(account::Action::Refresh),
            Self::Account => Action::SettingsPage(63),
            Self::Machine => Action::SettingsPage(59),
            Self::Reconnect => Action::Intent(Intent::RetryConnection),
            Self::RemotePairing => Action::System(management::Tab::RemotePairing),
            Self::NewMeeting => Action::OpenScreen(23),
            Self::AudioSources => Action::OpenScreen(42),
            Self::LiveControl => Action::OpenScreen(31),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Face {
    pub(super) title: &'static str,
    pub(super) heading: &'static str,
    pub(super) detail: String,
    pub(super) steps: Vec<(Step, &'static str)>,
}

pub(super) fn face(
    card: Card,
    connection: &Connection,
    identity: &Identity,
    pairing_issued: bool,
) -> Face {
    let connected = connection.revision().is_some();
    let (title, heading, detail, steps) = match card {
        Card::Start => {
            let backend = match connection.mode {
                Some(Mode::Own) => "Own backend",
                Some(Mode::Shared) => "Shared backend",
                None => "No backend",
            };
            let status = match &connection.phase {
                ConnectionPhase::Ready { .. } => "connected",
                ConnectionPhase::Connecting => "connecting\u{2026}",
                ConnectionPhase::Reconnecting => "reconnecting\u{2026}",
                ConnectionPhase::Disconnecting => "disconnecting\u{2026}",
                ConnectionPhase::Failed(_) => "connection failed",
                ConnectionPhase::Idle => "not connected",
            };
            let mut steps = vec![(Step::Workspace, "Open workspace")];
            if *identity == Identity::SignedOut {
                steps.push((Step::SignIn, "Sign in"));
            }
            steps.push((Step::Machine, "Machine & pairing"));
            (
                "Start YCoding",
                "Where are you working?",
                format!("This device \u{b7} {backend} \u{b7} {status}"),
                steps,
            )
        }
        Card::SignIn => {
            let (heading, detail, mut steps) = match identity {
                Identity::Loading => (
                    "Sign in",
                    "Reading your account\u{2026}".to_owned(),
                    Vec::new(),
                ),
                Identity::SignedOut => (
                    "Sign in to YCoding",
                    "Continue in your browser to connect this workspace.".to_owned(),
                    vec![(Step::SignIn, "Continue in browser")],
                ),
                Identity::SigningIn => (
                    "Waiting for the browser",
                    "Press Allow on the page that opened. It expires after 5 minutes.".to_owned(),
                    vec![(Step::CancelSignIn, "Cancel")],
                ),
                Identity::SignedIn => (
                    "Signed in",
                    "This device is signed in to YCoding Remote.".to_owned(),
                    vec![(Step::Account, "Account & devices")],
                ),
                Identity::Failed(reason) => (
                    "Account unavailable",
                    reason.clone(),
                    vec![(Step::RefreshAccount, "Refresh")],
                ),
                Identity::Unreadable(reason) => (
                    "Account unavailable",
                    reason.clone(),
                    vec![(Step::RetryAccount, "Retry")],
                ),
            };
            steps.push((Step::Workspace, "Cancel"));
            ("Sign in", heading, detail, steps)
        }
        Card::Invitation => (
            "Workspace invitation",
            "Join a workspace",
            "Review the issuer and destination before you accept.".to_owned(),
            vec![
                (Step::Account, "Account & devices"),
                (Step::Workspace, "Return to workspace"),
            ],
        ),
        Card::Pairing => {
            let (detail, mut steps) = if !connected {
                (
                    "Connect to a backend before pairing.",
                    vec![(Step::Machine, "Machine & pairing")],
                )
            } else if pairing_issued {
                (
                    "Enter this code on the other device.",
                    vec![(Step::RemotePairing, "Remote & pairing")],
                )
            } else {
                (
                    "No pairing code has been issued on this backend.",
                    vec![(Step::RemotePairing, "Remote & pairing")],
                )
            };
            steps.push((Step::Workspace, "Cancel"));
            (
                "Pair a device",
                "Pair this device",
                detail.to_owned(),
                steps,
            )
        }
        Card::NoSpeech => (
            "Meeting without speech",
            "No speech detected",
            "Check the audio source before the next call.".to_owned(),
            vec![
                (Step::NewMeeting, "New meeting"),
                (Step::AudioSources, "Audio sources"),
            ],
        ),
        Card::MacSetup => (
            "Mac setup",
            "Set up Live Control",
            String::new(),
            Vec::new(),
        ),
        Card::Takeover => (
            "Manual takeover",
            "Manual takeover",
            "Taking over pauses automation until you resume it or stop.".to_owned(),
            vec![(Step::LiveControl, "Open Live Control")],
        ),
        Card::Command => ("Command palette", "Commands", String::new(), Vec::new()),
        Card::Notifications => (
            "Notifications inbox",
            "Notifications",
            String::new(),
            Vec::new(),
        ),
        Card::Recovery => {
            let (heading, detail) = match &connection.phase {
                ConnectionPhase::Failed(reason) => ("Connection failed", reason.clone()),
                ConnectionPhase::Ready { .. } => {
                    ("Connected", "The connection is back.".to_owned())
                }
                ConnectionPhase::Reconnecting => (
                    "Connection interrupted",
                    connection.cause.as_ref().map_or_else(
                        || "Your draft is saved. Checking the last confirmed action.".to_owned(),
                        |cause| format!("Your draft is saved. {cause}"),
                    ),
                ),
                ConnectionPhase::Connecting
                | ConnectionPhase::Disconnecting
                | ConnectionPhase::Idle => (
                    "Connection interrupted",
                    "Your draft is saved. Waiting for the backend\u{2026}".to_owned(),
                ),
            };
            let steps = if connected {
                vec![(Step::Workspace, "Open workspace")]
            } else {
                vec![(Step::Reconnect, "Reconnect"), (Step::Workspace, "Cancel")]
            };
            ("Connection recovery", heading, detail, steps)
        }
    };
    Face {
        title,
        heading,
        detail,
        steps,
    }
}

impl Desktop {
    pub(super) fn access_panel(
        &mut self,
        card: Card,
        window: &mut Window,
        cx: &mut App,
        palette: ShellPalette,
    ) -> Div {
        let identity = match card {
            Card::Start | Card::SignIn => self.account_identity(),
            Card::Invitation
            | Card::Pairing
            | Card::Recovery
            | Card::Command
            | Card::Notifications
            | Card::NoSpeech
            | Card::Takeover
            | Card::MacSetup => Identity::Loading,
        };
        let state = self.state.clone();
        let source = self.system_source();
        let pairing = state.connection.revision().and_then(|revision| {
            view::pairing(&state, revision, &source)
                .filter(|pairing| !self.pairing_suppressed(revision, &source, pairing))
                .filter(|pairing| pairing.active_at(management::now_ms()))
                .map(|pairing| (revision, pairing.clone()))
        });
        let face = face(card, &state.connection, &identity, pairing.is_some());
        let mut sheet = column()
            .w_full()
            .max_w(px(475.))
            .items_center()
            .gap(px(16.))
            .p(px(32.))
            .rounded(px(16.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.recess))
            .child(shell::brand_mark(28., palette))
            .child(
                div()
                    .id("access-heading")
                    .role(gpui::Role::Heading)
                    .aria_label(face.heading)
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(face.heading),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(super::panels::spoken(
                        gpui::Role::Label,
                        face.detail.clone(),
                        face.detail,
                    )),
            );
        if card == Card::Invitation {
            sheet = sheet.child(self.invitation_sheet(window, cx, palette));
        }
        if card == Card::Pairing
            && let Some((revision, pairing)) = pairing
        {
            let revealed = self.pairing_revealed(revision, &source, &pairing);
            sheet = sheet
                .child(
                    div()
                        .font_family(crate::fonts::MONO_FAMILY)
                        .text_size(px(28.))
                        .text_color(rgb(palette.ink))
                        .child(if revealed {
                            view::safe_text(&pairing.secret)
                        } else {
                            "\u{2022}".repeat(16)
                        }),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(settings_pages::pref_option_button(
                            self.button(
                                "access-show-pairing",
                                if revealed { "Hide code" } else { "Reveal code" },
                                Some(revealed),
                                Action::Pairing(revision, source.clone(), pairing.clone(), false),
                            ),
                            palette,
                        ))
                        .child(settings_pages::pref_option_button(
                            self.button(
                                "access-copy-pairing",
                                "Copy code",
                                None,
                                Action::Pairing(revision, source.clone(), pairing, true),
                            ),
                            palette,
                        )),
                );
        }
        if card == Card::Takeover {
            let takeover = self.live_view().and_then(|view| match &view.status {
                Read::Ready(Status::Paused {
                    generation,
                    reason: PauseReason::UserTakeover,
                    ..
                }) if view.busy.is_none() => Some((
                    view.owner.clone(),
                    generation.clone(),
                    view.missing_control_access().is_empty(),
                )),
                _ => None,
            });
            if let Some((owner, generation, resumable)) = takeover {
                sheet = sheet
                    .child(panels::spoken(
                        gpui::Role::Status,
                        "You have control",
                        "You have control",
                    ))
                    .when(resumable, |sheet| {
                        sheet.child(settings_pages::pref_option_button(
                            self.button(
                                "access-resume",
                                "Resume",
                                None,
                                Action::Live(live_control::Action::Resume(
                                    owner.clone(),
                                    generation.clone(),
                                )),
                            ),
                            palette,
                        ))
                    })
                    .child(settings_pages::pref_option_button(
                        self.button(
                            "access-stop",
                            "Stop",
                            None,
                            Action::Live(live_control::Action::Stop(owner, generation)),
                        ),
                        palette,
                    ));
            }
        }
        if card == Card::Pairing {
            sheet = sheet.child(
                match account::pairing_page(&state.system, state.connection.revision()) {
                    Some(url) => settings_pages::pref_option_button(
                        self.button("access-new-code", "New code", None, Action::OpenWeb(url)),
                        palette,
                    )
                    .bg(rgb(palette.accent_solid))
                    .text_color(rgb(palette.on_accent))
                    .into_any_element(),
                    None => panels::spoken(
                        gpui::Role::Status,
                        "New code page: not reported",
                        "New code page: not reported",
                    )
                    .into_any_element(),
                },
            );
        }
        for (step, label) in face.steps {
            let button = settings_pages::pref_option_button(
                self.button(step.id(), label, None, step.action()),
                palette,
            );
            sheet = sheet.child(if matches!(step, Step::SignIn | Step::Reconnect) {
                button
                    .bg(rgb(palette.accent_solid))
                    .text_color(rgb(palette.on_accent))
            } else {
                button
            });
        }
        let main = column()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(24.))
            .p(px(48.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_end()
                    .justify_between()
                    .child(
                        column()
                            .gap(px(8.))
                            .child(panels::caps(card.group(), palette))
                            .child(
                                div()
                                    .text_size(px(28.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child(face.title),
                            ),
                    )
                    .child(self.button("access-palette", "\u{2318}", None, Action::Palette)),
            )
            .child(match card {
                Card::Command => self.command_list(window, cx, palette),
                Card::Notifications => self.notification_list(palette),
                Card::Start => self.start_list(&identity, palette),
                Card::MacSetup => self.mac_setup_list(palette),
                _ => sheet,
            });
        div()
            .flex()
            .size_full()
            .min_h_0()
            .child(self.access_nav(card.screen(), card.group() == "Audio & access", palette))
            .child(main)
    }

    fn start_list(&mut self, identity: &Identity, palette: ShellPalette) -> Div {
        let mode = self.state.connection.mode;
        let status = view::connection_status(&self.state.connection);
        let source = self.system_source();
        let runtime = view::visible(
            &self.state.backend_settings,
            self.state.connection.revision(),
        )
        .filter(|settings| settings.source == source)
        .and_then(|settings| match &settings.runtime_kind {
            Read::Ready(kind) => Some(match kind.as_str() {
                "shared" => "Shared runtime",
                "private" => "Own runtime",
                "standalone" => "Standalone runtime",
                _ => "Runtime sent no mode",
            }),
            _ => None,
        })
        .unwrap_or("Runtime sent no value");
        let machine = column()
            .flex_1()
            .min_w_0()
            .items_start()
            .child(div().text_size(px(16.)).child("This device"))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(format!("Local \u{b7} {runtime} \u{b7} {status}")),
            );
        let row = || {
            div()
                .flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .py(px(12.))
                .border_b_1()
                .border_color(rgb(palette.divider))
        };
        column()
            .w_full()
            .max_w(px(920.))
            .gap(px(14.))
            .child(super::atelier::empty::scenery_banner(
                &super::atelier::empty::EmptySummary {
                    eyebrow: "WELCOME BACK",
                    headline: "Where are you working?".into(),
                    detail: String::new(),
                    tone: shell::Tone::Idle,
                },
                palette,
                920.,
                false,
            ))
            .child(
                div().flex().child(
                    settings_pages::pref_segmented_group(
                        "access-place",
                        gpui::Role::Group,
                        "Where you work",
                        232.,
                        palette,
                    )
                    .child(settings_pages::pref_segment_button(
                        self.button(
                            "access-this-device",
                            "This device",
                            Some(true),
                            Action::OpenScreen(64),
                        ),
                        true,
                        palette,
                    ))
                    .child(settings_pages::pref_segment_button(
                        self.button(
                            "access-remote",
                            "Remote",
                            Some(false),
                            Action::System(management::Tab::RemotePairing),
                        ),
                        false,
                        palette,
                    )),
                ),
            )
            .child(self.glyph_row(
                Step::Machine.id(),
                icons::Icon::Monitor,
                machine,
                format!("This device, {runtime}, {status}. Machine & pairing"),
                Step::Machine.action(),
                palette,
            ))
            .child(
                row()
                    .child(icons::icon(icons::Icon::Gauge, 16., palette.current_ink))
                    .child(div().flex_1().text_size(px(16.)).child("Runtime"))
                    .child(settings_pages::PrefMenu::new(
                        "access-runtime",
                        "Runtime",
                        match mode {
                            Some(Mode::Own) => "Own",
                            Some(Mode::Shared) => "Shared",
                            None => "Choose",
                        },
                        [(Mode::Shared, "Shared"), (Mode::Own, "Own")]
                            .map(|(choice, label)| {
                                let sender = self.sender.clone();
                                let activate: Rc<dyn Fn()> = Rc::new(move || {
                                    let _ = sender.try_send(Action::Mode(choice));
                                });
                                (
                                    format!("access-runtime-{}", label.to_lowercase()),
                                    label.to_owned(),
                                    mode == Some(choice),
                                    activate,
                                )
                            })
                            .into(),
                        palette,
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        settings_pages::pref_option_button(
                            self.button(
                                Step::Workspace.id(),
                                "\u{2192} Open workspace",
                                None,
                                Step::Workspace.action(),
                            ),
                            palette,
                        )
                        .bg(rgb(palette.accent_solid))
                        .text_color(rgb(palette.on_accent)),
                    )
                    .when(*identity == Identity::SignedOut, |actions| {
                        actions.child(settings_pages::pref_option_button(
                            self.button(Step::SignIn.id(), "Sign in", None, Step::SignIn.action()),
                            palette,
                        ))
                    }),
            )
    }

    pub(super) fn read_mac_access(&mut self) {
        let wake = self.sender.clone();
        self.mac_access.refresh(move || {
            let _ = wake.try_send(Action::Live(live_control::Action::AccessRead));
        });
    }

    pub(super) fn mac_grant_label(&mut self, capability: Capability) -> &'static str {
        if self.mac_access.grants().is_none() {
            self.read_mac_access();
        }
        self.mac_access.label(capability)
    }

    pub(super) fn request_mac_access(&mut self, capability: Capability) {
        self.mac_access.request(capability);
    }

    pub(super) fn taken_over(&self) -> bool {
        matches!(
            self.live_view().map(|view| &view.status),
            Some(Read::Ready(Status::Paused {
                reason: PauseReason::UserTakeover,
                ..
            }))
        )
    }

    fn mac_setup_list(&mut self, palette: ShellPalette) -> Div {
        if self.mac_access.grants().is_none() {
            self.read_mac_access();
        }
        let grants = self.mac_access.grants();
        let mut list = column().w_full().max_w(px(920.)).gap(px(4.)).child(
            super::atelier::empty::scenery_banner(
                &super::atelier::empty::EmptySummary {
                    eyebrow: "THIS MAC",
                    headline: "Set up Live Control".into(),
                    detail: String::new(),
                    tone: shell::Tone::Idle,
                },
                palette,
                920.,
                false,
            ),
        );
        for (capability, title, hint) in [
            (
                Capability::Accessibility,
                "Accessibility",
                "Control the pointer and keyboard",
            ),
            (
                Capability::ScreenRecording,
                "Screen & system audio",
                "Read the selected screen",
            ),
            (Capability::Microphone, "Microphone", "Optional voice input"),
        ] {
            let state = grant_label(grants.map(|grants| grants.of(capability)));
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        column()
                            .items_start()
                            .child(div().text_size(px(16.)).child(title))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(hint),
                            ),
                    )
                    .child(settings_pages::pref_option_button(
                        self.button(
                            format!("access-capability-{capability:?}"),
                            format!("{state} \u{203a}"),
                            None,
                            Action::Live(live_control::Action::OpenPane(capability)),
                        ),
                        palette,
                    )),
            );
        }
        list.child(
            div()
                .pt(px(8.))
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child("Screen recording applies when the Mac helper next starts: stop and start a running Live Control. If macOS asks to quit and reopen YCoding for the microphone, do so."),
        )
        .child(
            div()
                .flex()
                .gap(px(8.))
                .pt(px(12.))
                .child(
                    settings_pages::pref_option_button(
                        self.button(
                            Step::LiveControl.id(),
                            "Open Live Control",
                            None,
                            Step::LiveControl.action(),
                        ),
                        palette,
                    )
                    .bg(rgb(palette.accent_solid))
                    .text_color(rgb(palette.on_accent)),
                )
                .child(settings_pages::pref_option_button(
                    self.button(
                        "access-privacy-settings",
                        "Privacy settings",
                        None,
                        Action::Live(live_control::Action::OpenPane(Capability::Accessibility)),
                    ),
                    palette,
                )),
        )
    }

    fn glyph_row(
        &self,
        id: impl Into<String>,
        glyph: icons::Icon,
        body: Div,
        label: String,
        action: Action,
        palette: ShellPalette,
    ) -> gpui::Stateful<Div> {
        let id = id.into();
        let selector = id.clone();
        let sender = self.sender.clone();
        gpui_view::action_button_with_body(
            id,
            div()
                .flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .child(icons::icon(glyph, 16., palette.current_ink))
                .child(body)
                .child(settings_pages::chevron_right(16., palette.tertiary_ink)),
            label,
            None,
            Rc::new(move || {
                let _ = sender.try_send(action.clone());
            }),
        )
        .debug_selector(move || selector.clone())
        .w_full()
        .flex_none()
        .px(px(4.))
        .py(px(12.))
        .rounded(px(8.))
        .bg(gpui::transparent_black())
        .shadow(Vec::new())
        .border_b_1()
        .border_color(rgb(palette.divider))
        .hover(move |style| style.bg(rgb(palette.hover)))
    }

    fn command_list(&mut self, window: &mut Window, cx: &mut App, palette: ShellPalette) -> Div {
        let search = self.field(
            COMMAND_FIELD,
            "Search commands",
            "",
            Some(Action::PaletteKey(InputCommand::Enter)),
            window,
            cx,
        );
        let actions = self.palette_actions();
        let query = self.field_text(COMMAND_FIELD);
        let rows: Vec<_> = crate::palette::sections(&actions, &query)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .collect();
        let mut list = column()
            .w_full()
            .max_w(px(920.))
            .gap(px(4.))
            .child(panels::search_frame(search, palette).max_w_full());
        if rows.is_empty() {
            return list.child(panels::spoken(
                gpui::Role::Status,
                "Nothing by that name",
                "Nothing by that name",
            ));
        }
        for action in rows {
            let group = action.group.label();
            let body = column()
                .flex_1()
                .min_w_0()
                .items_start()
                .child(
                    div()
                        .text_size(px(16.))
                        .text_color(rgb(palette.ink))
                        .child(action.label.clone()),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(group),
                );
            list = list.child(self.glyph_row(
                format!("access-command-{}", action.id),
                command_icon(action.group),
                body,
                format!("{}, {group}", action.label),
                Action::PaletteChoose(action.run.clone()),
                palette,
            ));
        }
        list
    }

    pub(super) fn run_first_command(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        let actions = self.palette_actions();
        let first = crate::palette::sections(&actions, &self.field_text(COMMAND_FIELD))
            .first()
            .and_then(|(_, rows)| rows.first())
            .map(|action| action.run.clone());
        if let Some(run) = first {
            self.choose_palette(run, window, cx);
        }
    }

    fn notification_list(&mut self, palette: ShellPalette) -> Div {
        let revision = self.state.connection.revision();
        let mut list = column().w_full().gap(px(8.)).child(
            div()
                .flex()
                .gap_2()
                .child(settings_pages::pref_option_button(
                    self.button(
                        "notifications-read",
                        "Mark all read",
                        None,
                        Action::MarkNotificationsRead,
                    ),
                    palette,
                ))
                .child(settings_pages::pref_option_button(
                    self.button(
                        "notifications-settings",
                        "Notification settings",
                        None,
                        Action::OpenScreen(51),
                    ),
                    palette,
                )),
        );
        let unread: Vec<(String, String, String)> = waiting(&self.state)
            .filter(|row| !self.read_notifications.contains(&row.id))
            .map(|row| {
                (
                    row.id.clone(),
                    view::safe_text(&row.title),
                    view::safe_text(row.directory.as_deref().unwrap_or_default()),
                )
            })
            .collect();
        let empty = match (&self.state.sessions, revision) {
            (_, None) => Some("Connect to a backend to see notifications."),
            (Read::Ready(_), _) => unread.is_empty().then_some("No unread notifications."),
            (Read::Failed(_), _) => Some("Notifications could not be read."),
            _ => Some("Reading notifications\u{2026}"),
        };
        if let Some(text) = empty {
            return list.child(panels::spoken(gpui::Role::Status, text, text));
        }
        let Some(revision) = revision else {
            return list;
        };
        for (session_id, title, directory) in unread {
            let label = format!("{title} needs an answer");
            let body = column()
                .flex_1()
                .min_w_0()
                .items_start()
                .child(
                    div()
                        .text_size(px(16.))
                        .text_color(rgb(palette.ink))
                        .child(label.clone()),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(directory),
                );
            list = list.child(self.glyph_row(
                format!("notification-{session_id}"),
                icons::Icon::Radio,
                body,
                label,
                Action::Intent(Intent::SelectSession {
                    revision,
                    session_id,
                }),
                palette,
            ));
        }
        list
    }

    pub(super) fn access_nav(&self, current: usize, audio: bool, palette: ShellPalette) -> Div {
        let mut nav = column()
            .w(px(240.))
            .flex_none()
            .min_h_0()
            .overflow_hidden()
            .gap(px(4.))
            .p(px(12.))
            .border_r_1()
            .border_color(rgb(palette.divider))
            .child(self.nav_row(
                "access-find-page",
                icons::Icon::Search,
                "Find a page",
                false,
                true,
                Action::Palette,
                palette,
            ));
        let access = ("Access & navigation", &ACCESS_PAGES[..]);
        let session = ("Session tools", &SESSION_PAGES[..]);
        let groups = if audio {
            [("Audio & access", &AUDIO_PAGES[..]), access]
        } else if SESSION_PAGES.iter().any(|(id, _)| *id == current) {
            [session, access]
        } else {
            [access, session]
        };
        let mut links = column()
            .id("access-nav-pages")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(4.));
        for (heading, pages) in groups {
            links = links.child(panels::caps(heading, palette));
            for (id, label) in pages {
                let glyph =
                    screen_index::entry(*id).map_or(icons::Icon::Grid, screen_index::entry_icon);
                links = links.child(self.nav_row(
                    format!("access-nav-{id}"),
                    glyph,
                    label,
                    *id == current,
                    false,
                    Action::OpenScreen(*id),
                    palette,
                ));
            }
        }
        nav = nav.child(links);
        nav.child(self.nav_row(
            "access-screen-index",
            icons::Icon::Grid,
            "Screen index",
            false,
            false,
            Action::ScreenIndex(screen_index::Action::OpenIndex),
            palette,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn nav_row(
        &self,
        id: impl Into<String>,
        glyph: icons::Icon,
        label: &'static str,
        selected: bool,
        framed: bool,
        action: Action,
        palette: ShellPalette,
    ) -> gpui::Stateful<Div> {
        let color = if selected {
            palette.current_ink
        } else {
            palette.secondary_ink
        };
        let id = id.into();
        let selector = id.clone();
        let sender = self.sender.clone();
        gpui_view::action_button_with_body(
            id,
            div()
                .flex()
                .w_full()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .scene_probe(&format!("nav-icon-{selector}"))
                        .flex_none()
                        .child(icons::icon(glyph, 16., color)),
                )
                .child(div().flex_1().child(label))
                .when(framed, |body| {
                    body.child(div().text_size(px(11.)).child("/"))
                }),
            label.into(),
            None,
            Rc::new(move || {
                let _ = sender.try_send(action.clone());
            }),
        )
        .debug_selector(move || selector.clone())
        .aria_selected(selected)
        .flex_none()
        .flex()
        .items_center()
        .h(px(if framed { 40. } else { 36. }))
        .px(px(10.))
        .rounded(px(8.))
        .text_size(px(14.))
        .text_color(rgb(color))
        .when(framed, |button| {
            button.border_1().border_color(rgb(palette.divider))
        })
        .when(selected, |button| {
            button
                .bg(rgb(palette.current))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .hover(move |style| style.bg(rgb(palette.hover)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection(phase: ConnectionPhase) -> Connection {
        Connection {
            generation: 1,
            mode: Some(Mode::Shared),
            phase,
            cause: None,
        }
    }

    fn ready() -> Connection {
        connection(ConnectionPhase::Ready {
            revision: 1,
            version: "test".into(),
            pid: 1,
        })
    }

    fn steps(face: &Face) -> Vec<Step> {
        face.steps.iter().map(|(step, _)| *step).collect()
    }

    #[test]
    fn every_access_card_is_listed_in_its_sidebar_under_its_own_title() {
        for card in [
            Card::Start,
            Card::SignIn,
            Card::Invitation,
            Card::Pairing,
            Card::Recovery,
            Card::Command,
            Card::Notifications,
            Card::NoSpeech,
            Card::Takeover,
            Card::MacSetup,
        ] {
            let title = face(card, &ready(), &Identity::SignedOut, false).title;
            assert!(
                ACCESS_PAGES.contains(&(card.screen(), title))
                    || AUDIO_PAGES.contains(&(card.screen(), title))
            );
        }
    }

    #[test]
    fn access_screens_open_their_card_and_recovery_only_while_interrupted() {
        assert_eq!(Card::for_screen(70, &ready()), Some(Card::Notifications));
        assert_eq!(Card::for_screen(64, &ready()), Some(Card::Start));
        assert_eq!(Card::for_screen(65, &ready()), Some(Card::SignIn));
        assert_eq!(Card::for_screen(66, &ready()), Some(Card::Invitation));
        assert_eq!(Card::for_screen(67, &ready()), Some(Card::Pairing));
        assert_eq!(Card::for_screen(68, &ready()), None);
        assert_eq!(Card::for_screen(69, &ready()), Some(Card::Command));
        for phase in [
            ConnectionPhase::Reconnecting,
            ConnectionPhase::Failed("refused".into()),
        ] {
            assert_eq!(
                Card::for_screen(68, &connection(phase)),
                Some(Card::Recovery)
            );
        }
    }

    #[test]
    fn sign_in_card_states_loading_signed_out_waiting_and_failed() {
        let of = |identity| face(Card::SignIn, &ready(), &identity, false);
        assert_eq!(steps(&of(Identity::Loading)), [Step::Workspace]);
        assert_eq!(
            steps(&of(Identity::SignedOut)),
            [Step::SignIn, Step::Workspace]
        );
        assert_eq!(
            steps(&of(Identity::SigningIn)),
            [Step::CancelSignIn, Step::Workspace]
        );
        assert_eq!(of(Identity::Failed("offline".into())).detail, "offline");
    }

    #[test]
    fn invitation_card_asks_for_a_review_before_accepting() {
        let card = face(Card::Invitation, &ready(), &Identity::Loading, false);
        assert_eq!(card.heading, "Join a workspace");
        assert!(card.detail.starts_with("Review the issuer"));
        assert_eq!(steps(&card), [Step::Account, Step::Workspace]);
    }

    #[test]
    fn pairing_and_recovery_cards_offer_only_what_the_connection_allows() {
        let offline = connection(ConnectionPhase::Failed("refused".into()));
        let unpaired = face(Card::Pairing, &offline, &Identity::Loading, false);
        assert_eq!(steps(&unpaired), [Step::Machine, Step::Workspace]);
        let empty = face(Card::Pairing, &ready(), &Identity::Loading, false);
        assert_eq!(
            empty.detail,
            "No pairing code has been issued on this backend."
        );
        let failed = face(Card::Recovery, &offline, &Identity::Loading, false);
        assert_eq!(failed.heading, "Connection failed");
        assert_eq!(failed.detail, "refused");
        assert_eq!(steps(&failed), [Step::Reconnect, Step::Workspace]);
    }

    #[test]
    fn every_session_tool_page_is_listed_in_the_rail_under_its_own_title() {
        use super::super::session_tools::Tab;
        for tab in [
            Tab::Manage,
            Tab::SideChat,
            Tab::Pending,
            Tab::Goal,
            Tab::PromptMap,
            Tab::ToolDetails,
            Tab::Recall,
        ] {
            assert!(
                tab.screen()
                    .is_some_and(|page| SESSION_PAGES.contains(&page))
            );
        }
        assert_eq!(Tab::Terminals.screen(), None);
    }
}

#[cfg(test)]
mod mac_access_tests {
    use super::*;

    struct Fake {
        grants: Mutex<MacGrants>,
        requests: Mutex<Vec<Capability>>,
    }

    impl PermissionSource for Fake {
        fn read(&self) -> MacGrants {
            *self.grants.lock().unwrap()
        }
        fn request(&self, capability: Capability) {
            self.requests.lock().unwrap().push(capability);
        }
    }

    fn all(access: Access) -> MacGrants {
        MacGrants {
            accessibility: access,
            screen_recording: access,
            microphone: access,
        }
    }

    fn read(access: &MacAccess) -> [&'static str; 3] {
        access.refresh(|| {}).unwrap().join().unwrap();
        [
            Capability::Accessibility,
            Capability::ScreenRecording,
            Capability::Microphone,
        ]
        .map(|capability| grant_label(access.grants().map(|grants| grants.of(capability))))
    }

    #[test]
    fn an_open_card_follows_the_source_and_reading_never_asks_macos() {
        let fake = Arc::new(Fake {
            grants: Mutex::new(all(Access::Granted)),
            requests: Mutex::default(),
        });
        let access = MacAccess::new(fake.clone());
        assert_eq!(
            grant_label(access.grants().map(|grants| grants.accessibility)),
            "Checking\u{2026}"
        );
        assert_eq!(read(&access), ["Available"; 3]);
        *fake.grants.lock().unwrap() = all(Access::Missing);
        assert_eq!(read(&access), ["Off"; 3]);
        *fake.grants.lock().unwrap() = all(Access::Unknown);
        assert_eq!(read(&access), ["No status from runtime"; 3]);
        assert!(fake.requests.lock().unwrap().is_empty());
        access.request(Capability::ScreenRecording).join().unwrap();
        assert_eq!(
            *fake.requests.lock().unwrap(),
            [Capability::ScreenRecording]
        );
    }

    #[gpui::test]
    fn returning_to_mac_setup_rereads_revoked_access_without_prompting(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Setup {
            access: MacAccess,
            card: Option<Card>,
            read: Option<std::thread::JoinHandle<()>>,
        }
        impl gpui::Render for Setup {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                div().child(self.access.label(Capability::ScreenRecording))
            }
        }
        let source = Arc::new(Fake {
            grants: Mutex::new(all(Access::Granted)),
            requests: Mutex::default(),
        });
        let access = MacAccess::new(source.clone());
        assert_eq!(read(&access), ["Available"; 3]);
        let (setup, cx) = cx.add_window_view(move |window, cx| {
            observe_window_return(window, cx, |setup: &mut Setup| {
                setup.read = setup
                    .access
                    .refresh_on_return(setup.card, None, None, || {});
            });
            Setup {
                access,
                card: None,
                read: None,
            }
        });
        cx.run_until_parked();
        cx.deactivate_window();
        setup.update(cx, |setup, _| setup.card = Some(Card::MacSetup));
        source.grants.lock().unwrap().screen_recording = Access::Missing;
        setup.update(cx, |setup, _| {
            assert!(setup.read.is_none());
            assert_eq!(setup.access.label(Capability::ScreenRecording), "Available");
        });
        for (grant, expected) in [(Access::Missing, "Off"), (Access::Granted, "Available")] {
            source.grants.lock().unwrap().screen_recording = grant;
            cx.update(|window, _| window.activate_window());
            cx.run_until_parked();
            setup.update(cx, |setup, _| {
                setup
                    .read
                    .take()
                    .expect("missing focus-return read")
                    .join()
                    .unwrap();
                assert_eq!(setup.access.label(Capability::ScreenRecording), expected);
                assert_eq!(setup.access.label(Capability::Accessibility), "Available");
            });
            cx.deactivate_window();
            setup.update(cx, |setup, _| assert!(setup.read.is_none()));
        }
        setup.update(cx, |setup, _| setup.card = Some(Card::Start));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        setup.update(cx, |setup, _| assert!(setup.read.is_none()));
        assert!(source.requests.lock().unwrap().is_empty());
    }

    #[test]
    fn returning_during_a_grant_read_discards_the_old_answer_and_coalesces_rechecks() {
        use std::sync::mpsc;
        struct Delayed {
            started: mpsc::Sender<()>,
            answers: Mutex<mpsc::Receiver<Access>>,
        }
        impl PermissionSource for Delayed {
            fn read(&self) -> MacGrants {
                self.started.send(()).unwrap();
                all(self
                    .answers
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap())
            }
            fn request(&self, _: Capability) {
                panic!("an activation must not ask macOS")
            }
        }
        let (started, reads) = mpsc::channel();
        let (send, answers) = mpsc::channel();
        let access = MacAccess::new(Arc::new(Delayed {
            started,
            answers: Mutex::new(answers),
        }));
        let read = access.refresh(|| {}).unwrap();
        reads.recv_timeout(Duration::from_secs(2)).unwrap();
        for _ in 0..2 {
            assert!(
                access
                    .refresh_on_return(
                        None,
                        None,
                        Some(live_control::ScreenTarget::MacSetup),
                        || {}
                    )
                    .is_none()
            );
        }
        send.send(Access::Granted).unwrap();
        reads.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(access.grants().is_none());
        send.send(Access::Missing).unwrap();
        read.join().unwrap();
        assert_eq!(access.label(Capability::ScreenRecording), "Off");
        assert!(reads.try_recv().is_err());
    }

    #[test]
    fn permission_check_starts_hidden_and_leaves_prompts_to_explicit_requests() {
        let app = std::path::Path::new("/synthetic/YCoding Interaction.app");
        let output = std::path::Path::new("/synthetic/report");
        for arguments in [
            &["--permission-report"][..],
            &["--permission-request", "accessibility"],
            &["--permission-request", "screenRecording"],
        ] {
            let command = helper_command(app, output, arguments);
            assert_eq!(command.get_program(), "/usr/bin/open");
            let args: Vec<_> = command.get_args().collect();
            assert_eq!(args[..5], ["-n", "-g", "-j", "-W", "--stdout"]);
            assert_eq!(args[5], output);
            assert_eq!(args[6], app);
            assert_eq!(args[7], "--args");
            assert_eq!(&args[8..], arguments);
        }
    }

    #[test]
    fn a_helper_that_gives_no_answer_is_not_reported_rather_than_off() {
        assert_eq!(parse_report(None), (Access::Unknown, Access::Unknown));
        assert_eq!(
            parse_report(Some(
                r#"{"accessibility":"granted","screenRecording":"missing"}"#.into()
            )),
            (Access::Granted, Access::Missing)
        );
    }

    #[test]
    fn a_privacy_row_shows_the_grant_of_this_mac_for_its_own_capability() {
        let access = MacAccess::new(Arc::new(Fake {
            grants: Mutex::new(MacGrants {
                accessibility: Access::Granted,
                screen_recording: Access::Missing,
                microphone: Access::Unsupported,
            }),
            requests: Mutex::default(),
        }));
        assert_eq!(access.label(Capability::Accessibility), "Checking\u{2026}");
        access.refresh(|| {}).unwrap().join().unwrap();
        assert_eq!(access.label(Capability::Accessibility), "Available");
        assert_eq!(access.label(Capability::ScreenRecording), "Off");
        assert_eq!(access.label(Capability::Microphone), "Unsupported");
    }
}
