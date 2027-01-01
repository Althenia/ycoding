use super::*;

thread_local! {
    pub(super) static OVERLAY_HIDDEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn overlay_hidden() -> bool {
    OVERLAY_HIDDEN.get()
}

thread_local! {
    static ACTIVATION_REQUESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn request_activation() {
    ACTIVATION_REQUESTS.with(|requests| requests.set(requests.get() + 1));
}

pub(crate) fn activation_requests() -> usize {
    ACTIVATION_REQUESTS.with(std::cell::Cell::get)
}
use crate::{companion as model, workspace};
use std::{collections::BTreeMap, fs};

mod usage_journey;
pub(crate) use usage_journey::UsageControls;
pub use usage_journey::usage_journey;
mod voice_journey;
pub use voice_journey::voice_journey;

pub fn audition_check(output: PathBuf, audible: bool) -> Result<(), String> {
    crate::appkit::audition::check(&output, audible)
}
mod live_journey;
pub use live_journey::live_journey;
mod engineering_journey;
mod meeting_journey;
pub use engineering_journey::engineering_journey;

mod plugins;
pub use plugins::plugins_recovery;

mod evidence;
mod intelligent;
mod media;
mod parity;
pub use evidence::{evidence_journey, sent_context_journey};
pub use media::{media_journey, video_journey};
mod history;
pub use history::history_journey;
pub use intelligent::{intelligent_journey, lens_journey, probe_journey};
mod activity;
pub use activity::activity_journey;

mod focus;
mod foreground;
use foreground::Foreground;
mod goal;
pub use goal::goal_journey;
mod pages;
mod paging;
pub use paging::paging_journey;
mod real_backend;
pub use real_backend::real_backend_journey;
mod review;
pub use review::review_journey;
mod screens;
mod scroll;
pub use scroll::scroll_journey;
mod workbench_journey;
pub use workbench_journey::workbench_journey;

const REFERENCE: (u16, u16) = (1440, 900);

thread_local! {
    static SEALED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn seal() {
    SEALED.set(true);
}

pub(super) fn sealed() -> bool {
    SEALED.get()
}

pub(super) fn sample_account() -> ycoding_client::account::Overview {
    use ycoding_client::account::{Device, DeviceState, Overview};
    let device = |id: &str, name: &str, state| Device {
        id: id.into(),
        name: name.into(),
        alias: None,
        state,
        created_at: HOME_NOW - 86_400_000,
        last_seen_at: Some(HOME_NOW - 60_000),
        revoked_at: None,
    };
    Overview {
        account: "sample-owner".into(),
        session_expires_at: HOME_NOW + 86_400_000,
        devices: vec![
            device("dev_sample", "Studio Mac", DeviceState::Online),
            device("dev_laptop", "Travel laptop", DeviceState::Offline),
        ],
    }
}

type Geometry = BTreeMap<String, [f32; 4]>;
thread_local! {
    static TARGET_WINDOW: std::cell::Cell<Option<gpui::WindowId>> = const { std::cell::Cell::new(None) };
    static RECORD_FRAME: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    static GEOMETRY: RefCell<Option<Geometry>> = const { RefCell::new(None) };
    static JOURNEY_PHASE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MIRROR_COMPOSER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static WIRES: RefCell<BTreeMap<String, Vec<[f32; 2]>>> = const { RefCell::new(BTreeMap::new()) };
    static PAINTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn record_paint(name: &str) {
    if RECORD_FRAME.get() {
        PAINTS.with(|paints| paints.borrow_mut().push(name.to_owned()));
    }
}

pub(crate) fn record_wire(name: &str, points: &[(f32, f32)]) {
    if !RECORD_FRAME.get() {
        return;
    }
    WIRES.with(|wires| {
        wires.borrow_mut().insert(
            name.to_owned(),
            points.iter().map(|(x, y)| [*x, *y]).collect(),
        );
    });
}

pub(super) fn mirror_composer() -> bool {
    MIRROR_COMPOSER.get()
}

pub(crate) fn probing() -> bool {
    GEOMETRY.with(|geometry| geometry.borrow().is_some())
}

pub(super) fn start_frame(window: &Window) {
    scroll::render_started();
    let selected = TARGET_WINDOW
        .get()
        .is_none_or(|target| target == window.window_handle().window_id());
    RECORD_FRAME.set(selected);
    if !selected {
        return;
    }
    WIRES.with(|wires| wires.borrow_mut().clear());
    PAINTS.with(|paints| paints.borrow_mut().clear());
    GEOMETRY.with(|geometry| {
        if let Some(bounds) = geometry.borrow_mut().as_mut() {
            bounds.clear();
        }
    });
}

pub(crate) fn record(name: &str, bounds: Bounds<gpui::Pixels>) {
    if !RECORD_FRAME.get() {
        return;
    }
    GEOMETRY.with(|geometry| {
        if let Some(bounds_by_name) = geometry.borrow_mut().as_mut() {
            let mut selector = name.to_owned();
            if name.starts_with("decision-actions:")
                || matches!(name, "voice-lab-retry" | "recall-view-context")
            {
                let mut occurrence = 1;
                while bounds_by_name.contains_key(&selector) {
                    occurrence += 1;
                    selector = format!("{name}#{occurrence}");
                }
            }
            bounds_by_name.insert(
                selector,
                [
                    f32::from(bounds.origin.x),
                    f32::from(bounds.origin.y),
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                ],
            );
        }
    });
}

pub fn parse_viewport(value: &str) -> Result<(u16, u16), String> {
    let invalid = || "viewport must be WIDTHxHEIGHT within 480×360 and 2560×4000".to_owned();
    let (width, height) = value.split_once('x').ok_or_else(invalid)?;
    let width = width.parse().map_err(|_| invalid())?;
    let height = height.parse().map_err(|_| invalid())?;
    if !(480..=2560).contains(&width) || !(360..=4000).contains(&height) {
        return Err(invalid());
    }
    Ok((width, height))
}
const SESSION_ID: &str = "ses_test";
const SESSION_TITLE: &str = "Refactor session pagination";
const DIRECTORY: &str = "/synthetic/repo";
const PROMPT: &str = "Please execute the virtual scroll test suite and verify that cursor pagination does not break reverse sorting when filter tags are updated. Then run the build step to confirm tree-shaking works.";
const REPLY: &str = "Running regression test on virtual scroll indices. Waiting for the bundle compiler to confirm no duplicate DOM nodes are emitted.";
const DRAFT: &str = "Also inspect the SQLite journal mode after hot reload.";
const ATELIER_FIRST_PROMPT: &str =
    "Audit the cursor pagination of the Session list and report which page boundaries drop a row.";
const ATELIER_FIRST_ANSWER: &str = "Two boundaries drop a row: the first page when a filter tag changes, and the last page when the cursor equals the final sort key. Both are fixed in the paging module.";
const ATELIER_PROMPT: &str = "Fix the reverse-sort paging defect, run the virtual scroll test suite and confirm the bundle still tree-shakes.";
const ATELIER_REPLY: &str = "Reverse sorting now carries the cursor through filter changes. The suite is running and the bundle check waits on one permission.";
const ATELIER_PATCH: &str = "diff --git a/src/page.ts b/src/page.ts\n--- a/src/page.ts\n+++ b/src/page.ts\n@@ -41,3 +41,5 @@ export function nextPage(cursor: Cursor) {\n   const key = cursor.key\n-  return rows.filter((row) => row.key > key)\n+  return cursor.reverse\n+    ? rows.filter((row) => row.key < key)\n+    : rows.filter((row) => row.key > key)\n }";
const LEDGER: &str = "/synthetic/home/.ycoding/data/tasks/ses_atelier/ledger.md";
const LEDGER_PATCH: &str = "--- /synthetic/home/.ycoding/data/tasks/ses_atelier/ledger.md\n+++ /synthetic/home/.ycoding/data/tasks/ses_atelier/ledger.md\n@@ -1,2 +1,4 @@\n # Ledger\n-next: page\n+next: reverse\n+- cursor kept\n+- tests added";
const ATELIER_SECOND_PATCH: &str = "diff --git a/test/page.test.ts b/test/page.test.ts\n--- a/test/page.test.ts\n+++ b/test/page.test.ts\n@@ -12,1 +12,4 @@ describe(\"nextPage\", () => {\n+  test(\"reverse order keeps the cursor across a filter change\", () => {\n+    expect(nextPage({ key: 9, reverse: true })).toHaveLength(8)\n+  })\n })";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    Streaming,
    Settings,
    NewChat,
    ContextMeter,
    ContextBreakdown,
    AtelierDefault,
    AtelierCanvas,
    EvidenceBoard,
    ParityBoard,
    ParityFocus,
    ParityTimeline,
    FirstProject,
    Composition,
    IntelligentCooler,
    IntelligentBicycle,
    IntelligentLens,
    IntelligentLensBoard,
    IntelligentLensTimeline,
    IntelligentWorkers,
    IntelligentNewSubject,
    EvidenceFocus,
    EvidenceCompare,
    EvidenceCode,
    EvidenceTimeline,
    AtelierSending,
    AtelierModel,
    AtelierDaylight,
    ReadingFocus,
    ReadingProject,
    ReadingBoth,
    ReadingSessions,
    ReadingChanges,
    ReadingOutcomes,
    ReadingMenu,
    ReadingTimeline,
    ReadingInspector,
    AtelierFocus,
    AtelierImages,
    AtelierVideo,
    AtelierDeferred,
    AtelierFocusDetails,
    AtelierProcessing,
    AtelierProcessingBoard,
    AtelierCompanionWindow,
    MeetingSetup,
    MeetingJourney,
    MeetingRecapSync,
    MeetingReady,
    MeetingReview,
    MeetingLive,
    MeetingChat,
    MeetingWaiting,
    AtelierTimeline,
    TimelineContext,
    TimelineLag,
    TimelineGoal,
    GoalPalette,
    AtelierTimelineV2,
    AtelierTimelineGates,
    AtelierRecovery,
    AtelierHome,
    AtelierTools,
    AtelierHomeV2,
    AtelierSwitcher,
    AtelierSettings,
    SettingsDiagnostics,
    SettingsVoice,
    AtelierUsage,
    AtelierProjects,
    AtelierProjectsReconnect,
    AtelierProjectsError,
    AtelierWorkspaces,
    AtelierTeam,
    AtelierSessions,
    AtelierDots,
    AtelierGates,
    AtelierFloating,
    AtelierPalette,
    AtelierPaletteCalm,
    AtelierPaletteEmpty,
    AtelierOffline,
    AtelierSlash,
    AtelierSlashHome,
    AtelierSlashBoard,
    AtelierSlashTimeline,
}

const PALETTE_QUERIES: [&str; 6] = ["", "v", "vi", "vie", "view", "viewz"];

fn palette_listing(desktop: &Desktop) -> serde_json::Value {
    if !desktop.palette.is_open() {
        return serde_json::Value::Null;
    }
    let actions = desktop.palette_actions();
    let sections = palette::sections(&actions, &desktop.palette.query);
    serde_json::json!({
        "query": desktop.palette.query,
        "active": desktop.palette.active,
        "sections": sections.iter().map(|(group, rows)| serde_json::json!({
            "group": group.label(),
            "rows": rows.iter().map(|action| serde_json::json!({
                "id": action.id,
                "label": action.label,
                "shortcut": action.shortcut,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

impl Scene {
    fn palette_open(self) -> bool {
        matches!(
            self,
            Self::AtelierPalette
                | Self::AtelierPaletteCalm
                | Self::AtelierPaletteEmpty
                | Self::GoalPalette
        )
    }

    fn atelier(self) -> Option<Option<crate::atelier::View>> {
        match self {
            Self::AtelierDefault | Self::AtelierTeam => Some(None),
            Self::AtelierCanvas
            | Self::EvidenceBoard
            | Self::ParityBoard
            | Self::FirstProject
            | Self::AtelierSlashBoard
            | Self::AtelierSending
            | Self::AtelierModel
            | Self::AtelierDaylight
            | Self::AtelierProcessingBoard
            | Self::AtelierSwitcher
            | Self::AtelierFloating
            | Self::AtelierGates
            | Self::IntelligentLensBoard => Some(Some(crate::atelier::View::Canvas)),
            Self::ReadingFocus
            | Self::EvidenceFocus
            | Self::ParityFocus
            | Self::Composition
            | Self::IntelligentCooler
            | Self::IntelligentBicycle
            | Self::IntelligentLens
            | Self::IntelligentWorkers
            | Self::IntelligentNewSubject
            | Self::EvidenceCode
            | Self::EvidenceCompare
            | Self::ReadingProject
            | Self::ReadingBoth
            | Self::ReadingSessions
            | Self::ReadingChanges
            | Self::ReadingOutcomes
            | Self::ReadingMenu
            | Self::AtelierFocus
            | Self::AtelierImages
            | Self::AtelierVideo
            | Self::AtelierDeferred
            | Self::AtelierFocusDetails
            | Self::AtelierProcessing
            | Self::MeetingLive
            | Self::MeetingChat
            | Self::MeetingReady
            | Self::MeetingReview
            | Self::MeetingWaiting
            | Self::AtelierCompanionWindow
            | Self::AtelierPalette
            | Self::AtelierPaletteCalm
            | Self::AtelierPaletteEmpty
            | Self::AtelierSlash => Some(Some(crate::atelier::View::Focus)),
            Self::ReadingTimeline
            | Self::EvidenceTimeline
            | Self::ParityTimeline
            | Self::ReadingInspector
            | Self::AtelierTimeline
            | Self::TimelineContext
            | Self::TimelineLag
            | Self::TimelineGoal
            | Self::GoalPalette
            | Self::AtelierSlashTimeline
            | Self::AtelierTimelineV2
            | Self::AtelierTimelineGates
            | Self::AtelierRecovery
            | Self::IntelligentLensTimeline => Some(Some(crate::atelier::View::Timeline)),
            _ => None,
        }
    }

    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "streaming" => Ok(Self::Streaming),
            "settings" => Ok(Self::Settings),
            "new-chat" => Ok(Self::NewChat),
            "context-meter" => Ok(Self::ContextMeter),
            "context-breakdown" => Ok(Self::ContextBreakdown),
            "atelier-default" => Ok(Self::AtelierDefault),
            "atelier-sending" => Ok(Self::AtelierSending),
            "atelier-model" => Ok(Self::AtelierModel),
            "atelier-canvas" => Ok(Self::AtelierCanvas),
            "atelier-evidence-board" => Ok(Self::EvidenceBoard),
            "parity-board" => Ok(Self::ParityBoard),
            "parity-focus" => Ok(Self::ParityFocus),
            "parity-timeline" => Ok(Self::ParityTimeline),
            "atelier-first-project" => Ok(Self::FirstProject),
            "atelier-composition" => Ok(Self::Composition),
            "atelier-intelligent-cooler" => Ok(Self::IntelligentCooler),
            "atelier-intelligent-bicycle" => Ok(Self::IntelligentBicycle),
            "atelier-intelligent-lens" => Ok(Self::IntelligentLens),
            "atelier-intelligent-lens-board" => Ok(Self::IntelligentLensBoard),
            "atelier-intelligent-lens-timeline" => Ok(Self::IntelligentLensTimeline),
            "atelier-intelligent-workers" => Ok(Self::IntelligentWorkers),
            "atelier-intelligent-new-subject" => Ok(Self::IntelligentNewSubject),
            "atelier-evidence-focus" => Ok(Self::EvidenceFocus),
            "atelier-evidence-compare" => Ok(Self::EvidenceCompare),
            "atelier-evidence-code" => Ok(Self::EvidenceCode),
            "atelier-evidence-timeline" => Ok(Self::EvidenceTimeline),
            "atelier-daylight" => Ok(Self::AtelierDaylight),
            "reading-focus" => Ok(Self::ReadingFocus),
            "reading-project" => Ok(Self::ReadingProject),
            "reading-both" => Ok(Self::ReadingBoth),
            "reading-sessions" => Ok(Self::ReadingSessions),
            "reading-outcomes" => Ok(Self::ReadingOutcomes),
            "reading-changes" => Ok(Self::ReadingChanges),
            "reading-menu" => Ok(Self::ReadingMenu),
            "reading-timeline" => Ok(Self::ReadingTimeline),
            "reading-inspector" => Ok(Self::ReadingInspector),
            "atelier-deferred" => Ok(Self::AtelierDeferred),
            "atelier-focus" => Ok(Self::AtelierFocus),
            "atelier-images" => Ok(Self::AtelierImages),
            "atelier-video" => Ok(Self::AtelierVideo),
            "atelier-focus-details" => Ok(Self::AtelierFocusDetails),
            "atelier-processing" => Ok(Self::AtelierProcessing),
            "atelier-processing-board" => Ok(Self::AtelierProcessingBoard),
            "meeting-setup" => Ok(Self::MeetingSetup),
            "meeting-journey" => Ok(Self::MeetingJourney),
            "meeting-recap-sync" => Ok(Self::MeetingRecapSync),
            "meeting-ready" => Ok(Self::MeetingReady),
            "meeting-review" => Ok(Self::MeetingReview),
            "meeting-live" => Ok(Self::MeetingLive),
            "meeting-chat" => Ok(Self::MeetingChat),
            "meeting-waiting" => Ok(Self::MeetingWaiting),
            "atelier-companion-window" => Ok(Self::AtelierCompanionWindow),
            "atelier-timeline" => Ok(Self::AtelierTimeline),
            "atelier-timeline-context" => Ok(Self::TimelineContext),
            "atelier-timeline-lag" => Ok(Self::TimelineLag),
            "atelier-timeline-goal" => Ok(Self::TimelineGoal),
            "atelier-goal-palette" => Ok(Self::GoalPalette),
            "atelier-timeline-v2" => Ok(Self::AtelierTimelineV2),
            "atelier-timeline-gates" => Ok(Self::AtelierTimelineGates),
            "atelier-recovery" => Ok(Self::AtelierRecovery),
            "atelier-home" => Ok(Self::AtelierHome),
            "atelier-tools" => Ok(Self::AtelierTools),
            "atelier-home-v2" => Ok(Self::AtelierHomeV2),
            "atelier-switcher" => Ok(Self::AtelierSwitcher),
            "atelier-settings" => Ok(Self::AtelierSettings),
            "settings-diagnostics" => Ok(Self::SettingsDiagnostics),
            "settings-voice" => Ok(Self::SettingsVoice),
            "atelier-usage" => Ok(Self::AtelierUsage),
            "atelier-projects" => Ok(Self::AtelierProjects),
            "atelier-projects-reconnect" => Ok(Self::AtelierProjectsReconnect),
            "atelier-projects-error" => Ok(Self::AtelierProjectsError),
            "atelier-workspaces" => Ok(Self::AtelierWorkspaces),
            "atelier-team" => Ok(Self::AtelierTeam),
            "atelier-sessions" => Ok(Self::AtelierSessions),
            "atelier-dots" => Ok(Self::AtelierDots),
            "atelier-gates" => Ok(Self::AtelierGates),
            "atelier-floating" => Ok(Self::AtelierFloating),
            "atelier-palette" => Ok(Self::AtelierPalette),
            "atelier-palette-calm" => Ok(Self::AtelierPaletteCalm),
            "atelier-palette-empty" => Ok(Self::AtelierPaletteEmpty),
            "atelier-offline" => Ok(Self::AtelierOffline),
            "atelier-slash-board" => Ok(Self::AtelierSlashBoard),
            "atelier-slash-timeline" => Ok(Self::AtelierSlashTimeline),
            "atelier-slash" => Ok(Self::AtelierSlash),
            "atelier-slash-home" => Ok(Self::AtelierSlashHome),
            _ => Err("unknown visual scene".into()),
        }
    }

    fn themed(name: &str) -> Result<(Self, bool), String> {
        match Self::parse(name) {
            Ok(scene) => Ok((scene, scene == Self::AtelierDaylight)),
            Err(error) => name
                .strip_suffix("-daylight")
                .and_then(|base| Self::parse(base).ok())
                .map(|scene| (scene, true))
                .ok_or(error),
        }
    }

    fn state(self) -> State {
        match self {
            Self::MeetingJourney | Self::MeetingRecapSync => return Self::MeetingReady.state(),
            Self::AtelierImages => return generated_images(),
            Self::AtelierVideo => return media::generated_video(None),
            Self::MeetingChat => {
                let mut state = Self::AtelierFocus.state();
                let result = serde_json::json!({
                    "meeting": { "id": "meeting_1", "status": "recording", "title": "Design sync" },
                    "meet": "https://meet.google.com/abc-defg-hij",
                    "viewUrl": "http://127.0.0.1:4096/meeting",
                    "segments": [
                        { "id": "s1", "text": "Let's ship the shared voice schema first and remove the browser consent screen.", "source": "remote" },
                        { "id": "s2", "text": "Agreed, the CoreAudio Process Tap streams straight into this Session.", "source": "microphone" }
                    ],
                    "audio": { "native": true, "sources": { "remote": "capturing", "microphone": "enabled" } },
                    "config": { "transcription": { "provider": "google", "model": "gemini-4-live-translate" } }
                })
                .to_string();
                if let Read::Ready(transcript) = &mut state.chat.transcript {
                    let message = |id: &str, from_user: bool, text: &str, parts| ui::Message {
                        id: id.into(),
                        text: text.into(),
                        author: if from_user { "you" } else { "build" }.into(),
                        delivery: ui::DeliveryStatus::Sent,
                        from_user,
                        streaming: false,
                        created: 2_000,
                        parts,
                        rating: None,
                    };
                    transcript.value = vec![
                        message(
                            "msg_meeting_prompt",
                            true,
                            "Join https://meet.google.com/abc-defg-hij and keep notes here.",
                            vec![ui::MessagePart::Text(
                                "Join https://meet.google.com/abc-defg-hij and keep notes here."
                                    .into(),
                            )],
                        ),
                        message(
                            "msg_meeting",
                            false,
                            "",
                            vec![ui::MessagePart::Tool {
                                id: "part_meeting".into(),
                                name: "meeting".into(),
                                status: "completed".into(),
                                input: r#"{"action":"start","meet":"abc-defg-hij"}"#.into(),
                                content: Vec::new(),
                                executed: Some(true),
                                time: ui::ToolTime::default(),
                                structured: Some(result),
                                result: None,
                                error: None,
                            }],
                        ),
                    ];
                }
                return state;
            }
            Self::FirstProject => return evidence::project(),
            Self::ParityBoard | Self::ParityFocus | Self::ParityTimeline => {
                return parity::relay();
            }
            Self::Composition => return evidence::composition(),
            Self::IntelligentCooler => return intelligent::cooler(),
            Self::IntelligentBicycle => return intelligent::bicycle(),
            Self::IntelligentLens | Self::IntelligentLensBoard | Self::IntelligentLensTimeline => {
                return intelligent::lens();
            }
            Self::IntelligentWorkers => return intelligent::workers(),
            Self::IntelligentNewSubject => return intelligent::new_subject(),
            Self::EvidenceBoard
            | Self::EvidenceFocus
            | Self::EvidenceCode
            | Self::EvidenceCompare
            | Self::EvidenceTimeline => return evidence::recorded(),
            Self::MeetingSetup
            | Self::MeetingLive
            | Self::MeetingWaiting
            | Self::MeetingReady
            | Self::MeetingReview => {
                use crate::meeting::{Capabilities, Notes, Room, Segment};
                let mut state = if self == Self::MeetingSetup {
                    pages::connected(Page::Chat)
                } else {
                    Self::AtelierFocus.state()
                };
                state.meeting.directory = "/workspace/ycoding".into();
                state.meeting.connection = state.connection.revision();
                state.meeting.capabilities_revision = state.connection.revision();
                state.meeting.capabilities = Some(Capabilities {
                    enabled: true,
                    configured: true,
                    providers: vec!["openai".into(), "google".into()],
                    default_provider: Some("google".into()),
                    default_voice: Some("Kore".into()),
                    voice_enabled: Some(true),
                    voice_configured: Some(true),
                    voice_provider: Some("google".into()),
                    voice_profile: Some("work".into()),
                    ..Default::default()
                });
                if self == Self::MeetingSetup {
                    state.composer = Read::Ready(ui::AtRevision {
                        revision: 1,
                        value: crate::slash::ComposerCatalog {
                            agents: vec![crate::slash::CatalogAgent {
                                id: "engineer".into(),
                                name: "Engineer".into(),
                                mode: "primary".into(),
                                description: None,
                            }],
                            ..Default::default()
                        },
                    });
                } else {
                    let live = matches!(self, Self::MeetingLive | Self::MeetingReview);
                    let joined = self != Self::MeetingReady;
                    state.meeting.room = Some(Room {
                        meeting_id: Some("meeting-example".into()),
                        session_id: state.chat.selected_session.clone(),
                        phase: if live {
                            "listening"
                        } else if joined {
                            "waiting"
                        } else {
                            "ready"
                        }
                        .into(),
                        mode: "when-addressed".into(),
                        live_provider: Some("google".into()),
                        voice: Some("Kore".into()),
                        latency_ms: live.then_some(180),
                        dropped_audio_ms: if live { 40 } else { 0 },
                        partial_transcript: live.then(|| "The cursor should…".into()),
                        speaking_enabled: live,
                        ..Default::default()
                    });
                    state.meeting.notes = Some(Arc::new(Notes {
                        meeting_id: "meeting-example".into(),
                        segments: if live {
                            vec![Segment {
                                id: "first".into(),
                                text: "Can we check the pagination boundary before the review?"
                                    .into(),
                                start_ms: Some(32000),
                                source: Some("remote".into()),
                                ..Default::default()
                            }]
                        } else {
                            vec![]
                        },
                        summary: live
                            .then(|| "The team is reviewing pagination before release.".into()),
                        plan: live.then(|| "Check forward and reverse sorting.".into()),
                        findings: if live {
                            vec![crate::meeting::Finding {
                                text: "The cursor boundary needs verification.".into(),
                                status: "Unconfirmed".into(),
                                segment_ids: vec!["first".into()],
                            }]
                        } else {
                            vec![]
                        },
                        ..Default::default()
                    }));
                }
                return state;
            }
            Self::TimelineContext | Self::TimelineLag | Self::TimelineGoal | Self::GoalPalette => {
                let mut state = timeline_state();
                focus::timeline_context(&mut state, self == Self::TimelineLag);
                return state;
            }
            Self::AtelierHome | Self::AtelierSlashHome | Self::AtelierTools => {
                return pages::connected(Page::Chat);
            }
            Self::AtelierOffline => return pages::offline(),
            Self::AtelierHomeV2 => return home_state(),
            Self::AtelierSettings | Self::SettingsVoice | Self::SettingsDiagnostics => {
                return pages::settings();
            }
            Self::AtelierUsage => return pages::usage(),
            Self::AtelierProjects => return pages::projects(),
            Self::AtelierProjectsReconnect | Self::AtelierProjectsError => {
                let mut state = pages::projects();
                if self == Self::AtelierProjectsReconnect {
                    state.connection.phase = ui::ConnectionPhase::Reconnecting;
                    state.connection.cause = Some("The backend event stream disconnected.".into());
                    state.project_home.invalidate();
                } else {
                    state.project_home.projection.as_mut().unwrap().brief.error =
                        Some("The Project snapshot is temporarily unavailable.".into());
                }
                return state;
            }
            Self::AtelierWorkspaces => return pages::workspaces(),
            Self::AtelierSessions => return pages::sessions(),
            Self::AtelierDots => return pages::dots(),
            Self::AtelierTeam => {
                let mut state = atelier_state();
                state.page = Page::Team;
                return state;
            }
            _ => {}
        }
        if self == Self::AtelierSending {
            let mut state = atelier_state();
            state.chat.outbox.push(ui::OutboxMessage {
                id: "msg_sending".into(),
                session_id: SESSION_ID.into(),
                text: "Check one more case.".into(),
                status: ui::DeliveryStatus::Sending,
            });
            return state;
        }
        if self == Self::AtelierModel {
            let mut state = Self::AtelierPaletteCalm.state();
            state.chat.session.as_mut().unwrap().running = true;
            if let Read::Ready(catalog) = &mut state.models {
                catalog.value.running = true;
                let item = &mut catalog.value.items[0];
                item.profiles.push(ui::ModelProfile {
                    name: "Work".into(),
                    active: true,
                    variants: ["low", "medium", "high", "xhigh", "max"]
                        .map(String::from)
                        .into(),
                });
                catalog.value.current.as_mut().unwrap().profile = Some("Work".into());
            }
            return state;
        }
        if self == Self::AtelierDeferred {
            let mut state = Self::AtelierProcessing.state();
            let Read::Ready(context) = &mut state.companion.as_mut().unwrap().context else {
                unreachable!()
            };
            context.policy.as_mut().unwrap().deferred = true;
            state.chat.requests = Read::Ready(ui::AtRevision {
                revision: 1,
                value: vec![ui::PendingRequest {
                    id: "rvw_check".into(),
                    owner_session_id: SESSION_ID.into(),
                    title: "Check build".into(),
                    kind: ui::RequestKind::Review(ui::ReviewKind::Guardrail),
                    details: ui::DisplayValue::Text("Build output".into()),
                    created: Some(1),
                }],
            });
            return state;
        }
        if self == Self::AtelierFocus {
            let mut state = atelier_state();
            state.chat.context = Self::ContextMeter.state().chat.context;
            return state;
        }
        if self == Self::AtelierFocusDetails {
            return focus_details_state();
        }
        if matches!(
            self,
            Self::AtelierGates | Self::AtelierFloating | Self::AtelierTimelineGates
        ) {
            return gates_state();
        }
        if matches!(
            self,
            Self::AtelierPaletteCalm
                | Self::AtelierPaletteEmpty
                | Self::AtelierProcessing
                | Self::AtelierProcessingBoard
        ) {
            let mut state = atelier_state();
            if self == Self::AtelierProcessingBoard {
                state.chat.context = Self::ContextMeter.state().chat.context;
                if let Read::Ready(report) = &mut state.chat.context {
                    report.value.as_mut().unwrap().stale = Some("No current report");
                }
            }
            if matches!(self, Self::AtelierProcessing | Self::AtelierProcessingBoard) {
                if let Some(session) = state.chat.session.as_mut() {
                    session.waiting = false;
                }
                if let Read::Ready(page) = &mut state.sessions {
                    for row in &mut page.value.items {
                        row.waiting = false;
                    }
                }
            }
            state.chat.requests = Read::Ready(ui::AtRevision {
                revision: 1,
                value: Vec::new(),
            });
            return state;
        }
        if self == Self::ReadingOutcomes {
            let mut state = Self::ReadingChanges.state();
            state.chat.captured_origins = Read::Unavailable;
            if let Read::Ready(read) = &mut state.chat.transcript {
                read.value.retain(|message| {
                    message.id == "msg_atelier_prompt_2" || message.id == "msg_atelier_reply_2"
                });
                let reply = read.value.last_mut().unwrap();
                reply.parts = [
                    r#"{"exit":1}"#,
                    r#"{"exit":1.0}"#,
                    r#"{"timeout":true,"exit":0}"#,
                    r#"{"memoryLimit":true}"#,
                    r#"{"exit":0}"#,
                    r#"{"exit":0.0}"#,
                ]
                .iter()
                .enumerate()
                .map(|(index, result)| {
                    let mut part = tool(
                        &format!("check-{index}"),
                        if index % 2 == 0 { "shell" } else { "bash" },
                        &crate::workspace::display_tool_input(
                            "shell",
                            &serde_json::json!({"command":"cargo test"}),
                        ),
                    );
                    if let ui::MessagePart::Tool { structured, .. } = &mut part {
                        *structured = Some((*result).into());
                    }
                    part
                })
                .collect();
            }
            return state;
        }
        if matches!(
            self,
            Self::ReadingFocus
                | Self::ReadingProject
                | Self::ReadingBoth
                | Self::ReadingChanges
                | Self::ReadingSessions
                | Self::ReadingMenu
                | Self::ReadingTimeline
                | Self::ReadingInspector
        ) {
            let mut state = timeline_state();
            if self == Self::ReadingProject {
                state.project_panel = true;
                state.projects = pages::projects().projects;
                if let Read::Ready(groups) = &mut state.projects {
                    groups.value[0].master.session_id = SESSION_ID.into();
                }
            }
            if let Some(row) = state.chat.session.as_mut() {
                row.running = false;
                row.waiting = false;
            }
            state.chat.requests = Read::Ready(ui::AtRevision {
                revision: 1,
                value: vec![],
            });
            if let Read::Ready(read) = &mut state.chat.transcript {
                for msg in &mut read.value {
                    msg.streaming = false;
                    if msg.id == "msg_atelier_reply_2" {
                        msg.text="# The selected row now stays in view.\n\nThe list reverses by date. Rows with equal timestamps keep their original order.\n\n| Case | Before | Now |\n|---|---|---|\n| Reverse order | Jumps to first row | Keeps selection |\n| Equal dates | Changes their order | Preserves their order |".into();
                        for part in &mut msg.parts {
                            if let ui::MessagePart::Text(text) = part {
                                text.clone_from(&msg.text);
                            }
                        }
                    }
                }
            }
            return state;
        }
        if self == Self::AtelierTimelineV2 {
            return timeline_state();
        }
        if self == Self::AtelierRecovery {
            let mut state = atelier_state();
            let row = state.chat.session.as_mut().unwrap();
            row.running = false;
            row.waiting = false;
            state.chat.requests = Read::Ready(ui::AtRevision {
                revision: 1,
                value: Vec::new(),
            });
            state.chat.transcript = Read::Failed(
                workspace::WorkspaceError::SnapshotUnavailable("Session store unavailable".into())
                    .to_string(),
            );
            state.chat.pending_inputs = Read::Ready(ui::AtRevision {
                revision: 1,
                value: vec![
                    ui::PendingInput {
                        edit_revision: Some(0),
                        id: "msg_first".into(),
                        text: "Summarize the changes so far.".into(),
                        delivery: ui::PendingDelivery::Steer,
                    },
                    ui::PendingInput {
                        edit_revision: Some(0),
                        id: "msg_second".into(),
                        text: "Check the remaining items.".into(),
                        delivery: ui::PendingDelivery::Queue,
                    },
                ],
            });
            return state;
        }
        if self.atelier().is_some() {
            return atelier_state();
        }
        let mut state = State {
            page: if self == Self::Settings {
                Page::Settings
            } else {
                Page::Chat
            },
            ..Default::default()
        };
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 1,
            version: "synthetic fixture".into(),
            pid: 101,
        };
        let running = self == Self::Streaming;
        let session = ui::SessionRow {
            id: SESSION_ID.into(),
            title: SESSION_TITLE.into(),
            directory: Some(DIRECTORY.into()),
            parent_id: None,
            origin: None,
            activity: 2,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running,
            waiting: false,
        };
        state.sessions = Read::Ready(ui::AtRevision {
            revision: 1,
            value: ui::SessionPage {
                items: vec![session.clone()],
                next: None,
            },
        });
        if !matches!(
            self,
            Self::Streaming | Self::ContextMeter | Self::ContextBreakdown
        ) {
            return state;
        }
        state.chat.selected_session = Some(session.id.clone());
        state.chat.session = Some(session);
        if self == Self::ContextBreakdown {
            let fixture: serde_json::Value = serde_json::from_str(include_str!(
                "../../tests/fixtures/context-window-journey.json"
            ))
            .expect("Context window journey");
            state.chat.context = Read::Ready(ui::AtRevision {
                revision: 1,
                value: model::context_report(fixture["transcript"].as_array().expect("transcript"))
                    .expect("valid Context report"),
            });
            return state;
        }
        if self == Self::ContextMeter {
            state.chat.context = Read::Ready(ui::AtRevision {
                revision: 1,
                value: Some(model::ContextReport {
                    used: 84_000,
                    estimated_window: false,
                    limit: 200_000,
                    breakdown: Vec::new(),
                    retained_messages: 2,
                    model: "fixture-model".into(),
                    variant: Some("high".into()),
                    provider: "fixture-provider".into(),
                    stale: None,
                    history: Vec::new(),
                }),
            });
            return state;
        }
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![
                ui::Message {
                    id: "msg_prompt_239".into(),
                    created: 240,
                    streaming: false,
                    author: "You".into(),
                    text: PROMPT.into(),
                    from_user: true,
                    delivery: ui::DeliveryStatus::Read,
                    parts: vec![
                        ui::MessagePart::Text(PROMPT.into()),
                        ui::MessagePart::Attachment {
                            name: "restored-notes.txt".into(),
                            mime: "text/plain".into(),
                            digest: "a".repeat(64),
                            bytes: 4,
                        },
                    ],
                    rating: None,
                },
                ui::Message {
                    id: "msg_response".into(),
                    created: 500,
                    streaming: self == Self::Streaming,
                    author: "build".into(),
                    text: REPLY.into(),
                    from_user: false,
                    delivery: ui::DeliveryStatus::Sent,
                    parts: vec![
                        ui::MessagePart::Reasoning("Synthetic reasoning summary".into()),
                        tool("part_read", "read", r#"{"path":"src/a.ts"}"#),
                        tool("part_grep", "grep", r#"{"pattern":"synthetic"}"#),
                        ui::MessagePart::Text(REPLY.into()),
                    ],
                    rating: None,
                },
            ],
        });
        state.chat.requests = Read::Ready(ui::AtRevision {
            revision: 1,
            value: Vec::new(),
        });
        state.chat.pending_inputs = Read::Ready(ui::AtRevision {
            revision: 1,
            value: Vec::new(),
        });
        let owner = model::Owner::current(&state).expect("streaming fixture owner");
        let mut companion = model::Snapshot::new(owner);
        companion.activity = Read::Ready(workspace::Activity {
            children: vec![workspace::Child {
                run: None,
                session_id: "ses_child_a".into(),
                title: "ses_child_a".into(),
                status: "running".into(),
                agent: None,
                model: None,
                provider: None,
                variant: None,
                profile: None,
                created: None,
                updated: None,
                progress: Some("Waiting for the build.".into()),
                question: None,
                background: false,
            }],
            shells: vec![workspace::Shell {
                id: "bun test test/session-page.test.ts".into(),
                owner_session_id: SESSION_ID.into(),
                status: "running".into(),
                directory: DIRECTORY.into(),
                pid: None,
            }],
            total: 1,
            active_total: 1,
            subagent_next: None,
            unattributed_shell_count: 0,
        });
        companion.context = fixture_context();
        state.companion = Some(companion);
        state
    }
}

fn fixture_png() -> Vec<u8> {
    swatch([214, 112, 84])
}

fn swatch(color: [u8; 3]) -> Vec<u8> {
    const WIDTH: u32 = 320;
    const HEIGHT: u32 = 180;
    let mut raw = Vec::with_capacity((HEIGHT * (1 + WIDTH * 3)) as usize);
    for y in 0..HEIGHT {
        raw.push(0);
        for x in 0..WIDTH {
            let grid = x % 40 == 0 || y % 40 == 0;
            let inside = (x as i32 - 190).pow(2) + (y as i32 - 90).pow(2) < 52 * 52;
            let pixel = match (grid, inside) {
                (_, true) => color,
                (true, false) => [118, 140, 178],
                _ => [
                    (28 + x * 40 / WIDTH) as u8,
                    (44 + y * 50 / HEIGHT) as u8,
                    (82 + x * 60 / WIDTH) as u8,
                ],
            };
            raw.extend_from_slice(&pixel);
        }
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks = raw.chunks(65_535).collect::<Vec<_>>();
    for (index, block) in blocks.iter().enumerate() {
        zlib.push(u8::from(index + 1 == blocks.len()));
        zlib.extend_from_slice(&(block.len() as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    let (mut low, mut high) = (1u32, 0u32);
    for byte in &raw {
        low = (low + u32::from(*byte)) % 65_521;
        high = (high + low) % 65_521;
    }
    zlib.extend_from_slice(&((high << 16) | low).to_be_bytes());
    let chunk = |png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut crc = u32::MAX;
        for byte in kind.iter().chain(data) {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        png.extend_from_slice(&(!crc).to_be_bytes());
    };
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend_from_slice(&WIDTH.to_be_bytes());
    header.extend_from_slice(&HEIGHT.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &header);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    png
}

fn generated_images() -> State {
    use serde_json::json;
    let mut state = evidence::recorded();
    state.chat.captured_origins = Read::Unavailable;
    let session = state.chat.session.as_mut().unwrap();
    session.title = "Amber and blue studies".into();
    if let Read::Ready(sessions) = &mut state.sessions {
        sessions.value.items = vec![session.clone()];
    }
    let mut image = |bytes: Vec<u8>, provider: &str, operation: &str| {
        let digest: String = ring::digest::digest(&ring::digest::SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let result = json!({"image":{
            "uri":format!("ycoding-attachment://sha256/{digest}"),
            "file":{"name":"study.png","mime":"image/png","content":{
                "type":"managed","digest":digest,"bytes":bytes.len(),
                "path":format!("attachments/sha256/{}/{digest}",&digest[..2])}},
            "provider":provider,"operation":operation,"width":320,"height":180,"transparent":false
        }});
        state.chat.image_previews.push(ui::ImagePreview {
            revision: 1,
            session_id: SESSION_ID.into(),
            message_id: "msg_art".into(),
            digest,
            status: ui::ImageStatus::Ready {
                mime: "image/png".into(),
                bytes: bytes.into(),
            },
        });
        result
    };
    let original = image(fixture_png(), "gpt_image", "generate");
    let edit = image(swatch([46, 133, 238]), "nano_banana", "edit");
    let raw = json!({"session":{"id":SESSION_ID},"sourceEpoch":"images","watermark":{"aggregateID":SESSION_ID,"seq":2},"messages":[
        {"id":"msg_request","type":"user","time":{"created":1000},"text":"Create an amber sun on a grid with GPT Image. Use Nano Banana to make a blue copy."},
        {"id":"msg_art","type":"assistant","agent":"YCoding","time":{"created":2000,"completed":4000},"content":[
            {"type":"tool","name":"image_gen","id":"draw","executed":false,"state":{"status":"completed","input":{},"structured":original}},
            {"type":"tool","name":"execute","id":"code","executed":false,"state":{"status":"completed","input":{},"structured":{"toolCalls":[
                {"id":"edit","index":0,"name":"image_gen","tool":"image_gen","status":"completed","structured":edit}
            ]}}}
        ]}
    ]});
    let page = workspace::transcript_paging::Page::parse(&raw, SESSION_ID).unwrap();
    history::install(&mut state, page, 1, 0).unwrap();
    state
}

fn fixture_context() -> Read<model::Context> {
    Read::Ready(model::Context {
        completes_goal: true,
        policy: Ok(model::SessionPolicy {
            configured_modes: None,
            goal: None,
            goal_accepted: None,
            goal_request: None,
            revision: Some(1),
            permissions: "manual".into(),
            guardrails: "manual".into(),
            answers: "manual".into(),
            deferred: false,
            execution: ui::ExecutionMode::Sandboxed,
        }),
        defaults: Err("Defaults are not part of this fixture.".into()),
        guardrails: Err("Guardrails are not part of this fixture.".into()),
        tasks: Ok(Vec::new()),
        compactions: Ok(Default::default()),
    })
}

fn atelier_state() -> State {
    let png = fixture_png();
    let digest: String = ring::digest::digest(&ring::digest::SHA256, &png)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut state = State {
        page: Page::Chat,
        ..Default::default()
    };
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 1,
        version: "synthetic fixture".into(),
        pid: 101,
    };
    let session = ui::SessionRow {
        id: SESSION_ID.into(),
        title: SESSION_TITLE.into(),
        directory: Some(DIRECTORY.into()),
        parent_id: None,
        origin: None,
        activity: 2,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: true,
        waiting: true,
    };
    state.sessions = Read::Ready(ui::AtRevision {
        revision: 1,
        value: ui::SessionPage {
            items: pages::rows(),
            next: None,
        },
    });
    state.models = pages::models(ui::ModelSource::Session(SESSION_ID.into()));
    state.chat.selected_session = Some(session.id.clone());
    state.chat.session = Some(session);
    let prompt = |id: &str, created: u64, text: &str, parts: Vec<ui::MessagePart>| ui::Message {
        id: id.into(),
        created,
        streaming: false,
        author: "You".into(),
        text: text.into(),
        from_user: true,
        delivery: ui::DeliveryStatus::Read,
        parts: [vec![ui::MessagePart::Text(text.into())], parts].concat(),
        rating: None,
    };
    let reply =
        |id: &str, created: u64, streaming: bool, text: &str, parts: Vec<ui::MessagePart>| {
            ui::Message {
                id: id.into(),
                created,
                streaming,
                author: "build".into(),
                text: text.into(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: [parts, vec![ui::MessagePart::Text(text.into())]].concat(),
                rating: None,
            }
        };
    let delegated = |id: &str, child: &str| ui::MessagePart::Tool {
        id: id.into(),
        name: "subagent".into(),
        status: "completed".into(),
        input: r#"{"description":"Check the paging boundaries"}"#.into(),
        content: Vec::new(),
        executed: None,
        time: ui::ToolTime::default(),
        structured: Some(format!(r#"{{"sessionID":"{child}"}}"#)),
        result: None,
        error: None,
    };
    let shell = |id: &str, command: &str, status: &str| ui::MessagePart::Tool {
        id: id.into(),
        name: "shell".into(),
        status: status.into(),
        input: crate::workspace::display_tool_input(
            "shell",
            &serde_json::json!({"command":command}),
        ),
        content: Vec::new(),
        executed: None,
        time: ui::ToolTime::default(),
        structured: None,
        result: None,
        error: None,
    };
    state.chat.transcript = Read::Ready(ui::AtRevision {
        revision: 1,
        value: vec![
            prompt(
                "msg_atelier_prompt_1",
                100,
                ATELIER_FIRST_PROMPT,
                Vec::new(),
            ),
            reply(
                "msg_atelier_reply_1",
                140,
                false,
                ATELIER_FIRST_ANSWER,
                vec![delegated("part_audit", "ses_child_audit")],
            ),
            prompt(
                "msg_atelier_prompt_2",
                240,
                ATELIER_PROMPT,
                vec![
                    ui::MessagePart::Attachment {
                        name: "reverse-sort.png".into(),
                        mime: "image/png".into(),
                        digest: digest.clone(),
                        bytes: png.len() as u64,
                    },
                    ui::MessagePart::Attachment {
                        name: "restored-notes.txt".into(),
                        mime: "text/plain".into(),
                        digest: "a".repeat(64),
                        bytes: 4,
                    },
                ],
            ),
            reply(
                "msg_atelier_reply_2",
                300,
                true,
                ATELIER_REPLY,
                vec![
                    ui::MessagePart::Reasoning("Synthetic reasoning summary".into()),
                    tool("part_read", "read", r#"{"path":"src/page.ts"}"#),
                    delegated("part_build", "ses_child_build"),
                    shell("part_suite", "bun test test/page.test.ts", "completed"),
                    shell("part_bundle", "bun run build", "running"),
                ],
            ),
        ],
    });
    let child = |id: &str, title: &str, status: &str, created: u64, progress: &str| ui::TeamChild {
        session_id: id.into(),
        title: title.into(),
        status: status.into(),
        agent: Some("explore".into()),
        model: Some("fixture-model".into()),
        provider: Some("fixture-provider".into()),
        created: Some(created),
        updated: Some(created + 20),
        progress: Some(progress.into()),
        tokens: Some(12_400),
        ..Default::default()
    };
    state.team = Read::Ready(ui::AtRevision {
        revision: 1,
        value: ui::Team {
            session_id: SESSION_ID.into(),
            total: 3,
            active: 2,
            children: vec![
                child(
                    "ses_child_audit",
                    "Audit page boundaries",
                    "completed",
                    110,
                    "Two boundaries drop a row.",
                ),
                child(
                    "ses_child_build",
                    "Verify the bundle",
                    "running",
                    260,
                    "Waiting for the bundler.",
                ),
                child(
                    "ses_child_docs",
                    "Update paging notes",
                    "running",
                    270,
                    "Reading the paging guide.",
                ),
            ],
            ..Default::default()
        },
    });
    state.chat.captured_origins = Read::Ready(Arc::new(crate::captured_origin::CapturedOrigins {
        owner: model::Owner {
            revision: 1,
            generation: 1,
            session: SESSION_ID.into(),
        },
        groups: crate::captured_origin::page(
            &serde_json::json!({"data": [
                {"placementMessageID": "msg_atelier_reply_2", "path": LEDGER,
                 "status": "modified", "additions": 3, "deletions": 1, "files": [
                    {"path": LEDGER, "diff": LEDGER_PATCH}
                ]},
                {"placementMessageID": "msg_atelier_reply_2", "path": "src/page.ts",
                 "status": "modified", "additions": 4, "deletions": 1, "files": [
                    {"path": "src/page.ts", "diff": ATELIER_PATCH},
                    {"path": "test/page.test.ts", "diff": ATELIER_SECOND_PATCH}
                ]}
            ]}),
            Some(DIRECTORY),
        )
        .expect("atelier fixture captured changes"),
        partial: false,
    }));
    state.chat.cost = Read::Ready(ui::AtRevision {
        revision: 1,
        value: crate::usage::Spend::Priced(0.14),
    });
    state.chat.requests = Read::Ready(ui::AtRevision {
        revision: 1,
        value: vec![ui::PendingRequest {
            id: "req_bundle".into(),
            owner_session_id: "ses_child_build".into(),
            title: "Run bun run build".into(),
            details: ui::DisplayValue::Text("bun run build".into()),
            kind: ui::RequestKind::Permission { allow_always: true },
            created: Some(290),
        }],
    });
    state.chat.pending_inputs = Read::Ready(ui::AtRevision {
        revision: 1,
        value: Vec::new(),
    });
    state.chat.image_previews = vec![ui::ImagePreview {
        revision: 1,
        session_id: SESSION_ID.into(),
        message_id: "msg_atelier_prompt_2".into(),
        digest,
        status: ui::ImageStatus::Ready {
            mime: "image/png".into(),
            bytes: png.into(),
        },
    }];
    let owner = model::Owner::current(&state).expect("atelier fixture owner");
    let mut companion = model::Snapshot::new(owner);
    companion.context = fixture_context();
    state.companion = Some(companion);
    state
}

fn focus_details_state() -> State {
    let mut state = atelier_state();
    if let Read::Ready(transcript) = &mut state.chat.transcript {
        for message in &mut transcript.value {
            let prefix = match message.id.as_str() {
                "msg_atelier_prompt_2" => ATELIER_FIRST_PROMPT,
                "msg_atelier_reply_2" => ATELIER_FIRST_ANSWER,
                _ => continue,
            };
            message.text = format!("{prefix} {}", message.text);
            for part in &mut message.parts {
                if let ui::MessagePart::Text(text) = part {
                    text.clone_from(&message.text);
                }
            }
        }
        for part in transcript
            .value
            .iter_mut()
            .flat_map(|message| message.parts.iter_mut())
        {
            if let ui::MessagePart::Tool { id, time, .. } = part {
                *time = match id.as_str() {
                    "part_read" => ui::ToolTime {
                        created: Some(1_000),
                        ran: Some(1_020),
                        completed: Some(1_200),
                    },
                    "part_build" => ui::ToolTime {
                        created: Some(1_300),
                        ran: Some(1_300),
                        completed: Some(13_700),
                    },
                    "part_suite" => ui::ToolTime {
                        created: Some(13_800),
                        ran: Some(13_800),
                        completed: Some(15_600),
                    },
                    "part_bundle" => ui::ToolTime {
                        created: Some(15_700),
                        ran: Some(15_700),
                        completed: None,
                    },
                    _ => *time,
                };
            }
        }
    }
    state
}

const HOME_NOW: u64 = 1_765_526_400_000;
const HOME_HOUR: u32 = 19;

fn home_state() -> State {
    let mut state = pages::connected(Page::Chat);
    state.models = pages::models(ui::ModelSource::Directory(Some(
        "/workspace/ycoding".into(),
    )));
    if let Read::Ready(sessions) = &mut state.sessions {
        for (row, ago) in sessions.value.items.iter_mut().zip([
            40_000,
            14 * 60_000,
            3 * 3_600_000,
            26 * 3_600_000,
            4 * 86_400_000,
        ]) {
            row.activity = HOME_NOW - ago;
        }
    }
    state
}

const TIMELINE_START: u64 = 1_765_440_000_000;

fn timeline_state() -> State {
    let mut state = atelier_state();
    let at = |seconds: u64| TIMELINE_START + seconds * 1000;
    if let Read::Ready(transcript) = &mut state.chat.transcript {
        for message in &mut transcript.value {
            message.created = at(match message.id.as_str() {
                "msg_atelier_prompt_1" => 0,
                "msg_atelier_reply_1" => 40,
                "msg_atelier_prompt_2" => 120,
                _ => 190,
            });
            for part in &mut message.parts {
                if let ui::MessagePart::Tool {
                    id,
                    time,
                    structured,
                    ..
                } = part
                {
                    let started = match id.as_str() {
                        "part_read" => 128,
                        "part_suite" => 160,
                        "part_bundle" => 176,
                        _ => continue,
                    };
                    time.created = Some(at(started));
                    if id == "part_suite" {
                        time.completed = Some(at(174));
                        *structured = Some(r#"{"exit":0}"#.into());
                    }
                }
            }
        }
    }
    if let Read::Ready(team) = &mut state.team {
        for child in &mut team.value.children {
            let (created, updated) = match child.session_id.as_str() {
                "ses_child_audit" => (10, 30),
                "ses_child_build" => (140, 185),
                _ => (150, 172),
            };
            child.created = Some(at(created));
            child.updated = Some(at(updated));
            if child.session_id == "ses_child_docs" {
                child.status = "completed".into();
                child.progress = Some("Paging guide updated.".into());
            }
        }
    }
    if let Read::Ready(requests) = &mut state.chat.requests {
        for request in &mut requests.value {
            request.created = Some(at(181));
        }
    }
    state
}

fn gates_state() -> State {
    let mut state = atelier_state();
    let request = |id: &str, owner: &str, title: &str, kind, created| ui::PendingRequest {
        id: id.into(),
        owner_session_id: owner.into(),
        title: title.into(),
        details: ui::DisplayValue::Text(title.into()),
        kind,
        created: Some(created),
    };
    state.chat.requests = Read::Ready(ui::AtRevision {
        revision: 1,
        value: vec![
            request(
                "req_bundle",
                "ses_child_build",
                "Run bun run build",
                ui::RequestKind::Permission { allow_always: true },
                290,
            ),
            request(
                "req_secret",
                SESSION_ID,
                "Read .env to compare settings",
                ui::RequestKind::Guardrail,
                291,
            ),
            request(
                "req_scope",
                "ses_child_build",
                "Which package should the build target?",
                ui::RequestKind::ChildQuestion {
                    parent_id: "part_build".into(),
                },
                292,
            ),
        ],
    });
    state
}

fn tool(id: &str, name: &str, input: &str) -> ui::MessagePart {
    ui::MessagePart::Tool {
        id: id.into(),
        name: name.into(),
        status: "completed".into(),
        input: input.into(),
        content: Vec::new(),
        executed: None,
        time: ui::ToolTime::default(),
        structured: None,
        result: None,
        error: None,
    }
}

struct Fixture {
    state: RefCell<Arc<State>>,
    admissions: RefCell<Vec<Intent>>,
}

impl Fixture {
    fn new(state: State) -> Self {
        Self {
            state: RefCell::new(Arc::new(state)),
            admissions: RefCell::default(),
        }
    }
}

impl Application for Fixture {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        if let Intent::LoadScenarios { epoch, session, .. } = &intent {
            let mut snapshot = self.state.borrow_mut();
            let state = Arc::make_mut(&mut snapshot);
            state.scenarios_session = session.clone();
            state.scenarios_epoch = *epoch;
        }
        if let Intent::Scenario(change) = &intent {
            use crate::scenario_sync::{Action, Entry, Operation};
            let mut snapshot = self.state.borrow_mut();
            let state = Arc::make_mut(&mut snapshot);
            let block = state.scenarios.entry(change.key.clone()).or_default();
            let id = format!("scn_fixture_{}", block.entries.len() + 1);
            let created = block.entries.len() as u64 + 1;
            let entry = match &change.operation {
                Operation::Save {
                    label,
                    revision,
                    content,
                } => Some(Entry {
                    id: id.clone(),
                    action: Action::Save,
                    from: None,
                    label: label.clone(),
                    revision: *revision,
                    content: content.clone(),
                    created,
                }),
                Operation::Branch {
                    action,
                    from,
                    label,
                } => block
                    .entries
                    .iter()
                    .find(|entry| &entry.id == from)
                    .map(|source| Entry {
                        id: id.clone(),
                        action: *action,
                        from: Some(from.clone()),
                        label: label.clone(),
                        revision: source.revision,
                        content: source.content.clone(),
                        created,
                    }),
            };
            if let Some(entry) = entry {
                block.entries.push(entry);
                block.head += 1;
                block.current = Some(id);
            }
        }
        if let Intent::ReadComposer { revision, source } = &intent
            && matches!(
                self.state.borrow().composer,
                Read::Loading | Read::Failed(_)
            )
        {
            let mut snapshot = self.state.borrow_mut();
            let state = Arc::make_mut(&mut snapshot);
            assert_eq!(*revision, 1);
            assert_eq!(source, &ui::ModelSource::Directory(None));
            state.composer_source = Some(source.clone());
            state.composer_generation += 1;
            state.composer = match state.composer_generation {
                1 => Read::Failed("Synthetic command discovery failure".into()),
                2 => Read::Ready(ui::AtRevision {
                    revision: *revision,
                    value: slash::ComposerCatalog {
                        directory: "/work".into(),
                        commands: vec![slash::CatalogCommand {
                            name: "dev:check".into(),
                            description: None,
                        }],
                        ..Default::default()
                    },
                }),
                _ => panic!("discovery replayed"),
            };
        }
        if let Intent::SwitchModel {
            revision,
            session_id,
            choice,
        } = &intent
        {
            let mut snapshot = self.state.borrow_mut();
            let state = Arc::make_mut(&mut snapshot);
            assert_eq!(*revision, 1);
            assert_eq!(session_id, SESSION_ID);
            assert!(
                state
                    .model_changes
                    .insert(
                        session_id.clone(),
                        ui::ModelChange {
                            revision: *revision,
                            choice: Some(choice.clone()),
                            failure: (choice.identity.provider_id == REFUSED_PROVIDER).then(|| {
                                crate::workspace::WorkspaceError::Refused(REFUSED_MODEL.into())
                            }),
                        }
                    )
                    .is_none()
            );
        }
        if matches!(&intent, Intent::Send(draft) if draft.text == "rejected 🦀 draft") {
            return Err("Synthetic rejection");
        }
        if matches!(
            &intent,
            Intent::Send(_)
                | Intent::ManageSession { .. }
                | Intent::Stop { .. }
                | Intent::Answer(_)
                | Intent::RecoverGuardrail { .. }
        ) || matches!(&intent, Intent::Meeting(request) if request.command.writes())
        {
            self.admissions.borrow_mut().push(intent);
        }
        Ok(())
    }
    fn snapshot(&self) -> Arc<State> {
        self.state.borrow().clone()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.state.borrow().connection.clone(), Vec::new())
    }
    fn shutdown(&self) {}
}

fn validate_context_meter_geometry(geometry: &Geometry) -> Result<(), String> {
    let bounds = |id: &str| {
        geometry
            .get(id)
            .copied()
            .ok_or_else(|| format!("Context meter fixture is missing {id}"))
    };
    let footer = bounds("status-footer")?;
    let button = bounds("companion-context")?;
    let values = bounds("companion-context-values")?;
    let inside = |part: [f32; 4], outer: [f32; 4]| {
        part[0] >= outer[0]
            && part[1] >= outer[1]
            && part[0] + part[2] <= outer[0] + outer[2]
            && part[1] + part[3] <= outer[1] + outer[3]
    };
    if !inside(button, footer) || !inside(values, button) || values[2] <= 0. {
        return Err(format!(
            "Context meter geometry mismatch. Footer {footer:?}, button {button:?}, values {values:?}"
        ));
    }
    Ok(())
}

pub fn capture(scene_name: &str, output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    capture_frames(scene_name, output, viewport, None)
}

pub(super) fn scene_window(bounds: Bounds<gpui::Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..offscreen::options()
    }
}

pub(super) fn draw_scene(
    handle: gpui::AnyWindowHandle,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    cx.update_window(handle, |_, window, cx| {
        TARGET_WINDOW.set(Some(handle.window_id()));
        window.simulate_next_frame(cx);
        window.refresh();
        window.draw(cx).clear(cx);
    })
    .map_err(|error| error.to_string())
}

fn expand_more(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    body: &str,
    trigger: &str,
    details: &str,
) -> Result<(), String> {
    draw_scene(window.into(), cx)?;
    let bounds = |id: &str| {
        probe(id)
            .filter(|[_, _, w, h]| *w > 0. && *h > 0.)
            .ok_or_else(|| format!("Missing {id}"))
    };
    let [left, top, width, height] = bounds(body)?;
    let [_, y, _, h] = bounds(trigger)?;
    if y < top || y + h > top + height {
        cx.update_window(window.into(), |_, window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: gpui::point(px(left + 8.), px(top + height / 2.)),
                    delta: gpui::ScrollDelta::Pixels(gpui::point(
                        px(0.),
                        px(top + height / 4. - y),
                    )),
                    ..Default::default()
                }),
                cx,
            );
        })
        .map_err(|error| error.to_string())?;
        draw_scene(window.into(), cx)?;
    }
    let [x, y, w, h] = bounds(trigger)?;
    if x < left || x + w > left + width || y < top || y + h > top + height {
        return Err(format!("{trigger} is outside {body} after scrolling"));
    }
    cx.update_window(window.into(), |_, window, cx| {
        click_at(window, cx, x + w / 2., y + h / 2.);
    })
    .map_err(|error| error.to_string())?;
    draw_scene(window.into(), cx)?;
    bounds(details).map(|_| ())
}

fn open_diagnostics(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    if probe("toggle-latency-log").is_some() || probe("toggle-monitoring").is_some() {
        return Err("Application diagnostics appeared before opening More".into());
    }
    expand_more(
        window,
        cx,
        "settings-body",
        "settings-app-diagnostics-more",
        "toggle-latency-log",
    )
}

/// Writes `frame-NNN.png` for each of `frames` advancing animation clock values spaced `frame_ms`
/// apart (the pulse clock is driven directly, never by wall time) before the normal capture.
pub fn capture_frames(
    scene_name: &str,
    output: PathBuf,
    viewport: Option<&str>,
    frames: Option<(usize, f64)>,
) -> Result<(), String> {
    if let Some(scene) = scene_name.strip_prefix("focus-") {
        if frames.is_some() {
            return Err("Focus inspector scenes capture single native frames".into());
        }
        return focus::capture(scene, output, viewport);
    }
    if let Some(screen) = scene_name.strip_prefix("screen-") {
        if frames.is_some() {
            return Err("Screen scenes capture single native frames".into());
        }
        return screens::capture(screen, output, viewport);
    }
    let (base, animated) = scene_name
        .strip_suffix("-motion")
        .map_or((scene_name, false), |base| (base, true));
    let (base, large) = base
        .strip_suffix("-large")
        .map_or((base, false), |name| (name, true));
    let reduced = base == "atelier-processing-board-reduced";
    let (scene, light) = Scene::themed(if reduced {
        "atelier-processing-board"
    } else {
        base
    })?;
    let requested = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let (width, height) = requested;
    let window_size = size(px(f32::from(width)), px(f32::from(height)));
    let stem = if requested == REFERENCE {
        format!("stitch-{scene_name}")
    } else {
        format!("stitch-{scene_name}-{width}x{height}")
    };
    let scene_name = scene_name.to_owned();
    fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let outcome = Rc::new(RefCell::new(Err(
        "visual fixture exited before capture".into()
    )));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        MIRROR_COMPOSER.set(true);
        if reduced || matches!(scene, Scene::MeetingJourney | Scene::MeetingRecapSync) {
            cx.set_reduce_motion(true);
        }
        shell::fix_clock(HOME_HOUR, HOME_NOW);
        cx.set_quit_mode(QuitMode::Explicit);
        let app = Rc::new(Fixture::new(scene.state()));
        let source = app.clone();
        let bounds = Bounds::centered(None, window_size, cx);
        let layout = output.join("fixture-preferences").join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("YCoding Desktop".into()),
                    ..Default::default()
                }),
                ..scene_window(bounds)
            },
            move |window, cx| {
                cx.new(|cx| {
                    window.resize(window_size);
                    if large {
                        window.set_rem_size(px(20.));
                    }
                    let snapshot = app.snapshot();
                    let directory = &snapshot.meeting.directory;
                    let meeting = (!directory.is_empty())
                        .then(|| meeting::Panel::new(Some(directory.clone())));
                    crate::fonts::register(cx.text_system()).expect("fixture fonts");
                    match Desktop::new_window(app.clone(), layout, meeting, window, cx) {
                        Ok(mut desktop) => {
                            desktop.appearance = presentation::Presentation {
                                theme: if light { "light" } else { "dark" },
                                animations: animated,
                                ..Default::default()
                            };
                            desktop.companion.state.open = false;
                            desktop.companion.owner = model::Owner::current(&desktop.state);
                            desktop.apply_theme(cx);
                            if matches!(
                                scene,
                                Scene::MeetingSetup | Scene::MeetingReady | Scene::MeetingJourney
                            ) {
                                desktop.field(
                                    "meeting-url",
                                    "Google Meet link or code",
                                    "",
                                    None,
                                    window,
                                    cx,
                                );
                                desktop.inputs["meeting-url"].set_text(
                                    if matches!(scene, Scene::MeetingSetup | Scene::MeetingJourney)
                                    {
                                        "abc-defg-hij"
                                    } else {
                                        "https://meet.google.com/abc-defg-hij"
                                    },
                                );
                            }
                            if scene == Scene::MeetingReview {
                                desktop.meeting_action(meeting::Action::Voice, window, cx);
                                desktop.field(
                                    "meeting-speech",
                                    "Public speech draft",
                                    "Could you repeat the last question?",
                                    None,
                                    window,
                                    cx,
                                );
                                desktop.meeting_action(meeting::Action::Review, window, cx);
                            }
                            if let Some(Some(view)) = scene.atelier() {
                                desktop.atelier_view = view;
                            }
                            match scene {
                                Scene::SettingsDiagnostics => desktop.settings_page = 62,
                                Scene::SettingsVoice => desktop.settings_page = 56,
                                _ => {}
                            }
                            evidence::prepare(scene, &mut desktop);
                            if scene == Scene::ContextBreakdown {
                                desktop.companion.expanded.push("Estimated input");
                            }
                            if scene == Scene::AtelierModel {
                                desktop.pane = Pane::Models;
                                if let Read::Ready(catalog) = &desktop.state.models {
                                    desktop.select_model(catalog.value.current.clone().unwrap());
                                }
                            }
                            if scene == Scene::AtelierHomeV2 {
                                desktop.draft.directory = Some("/workspace/ycoding".into());
                            }
                            desktop.atelier_switcher = scene == Scene::AtelierSwitcher;
                            if scene == Scene::AtelierTools {
                                desktop.open_tools(
                                    palette::SessionTool::EditDraft,
                                    false,
                                    window,
                                    cx,
                                );
                            }
                            if scene.palette_open() {
                                desktop.palette.open();
                            }
                            if scene == Scene::AtelierPaletteEmpty {
                                desktop.palette.set_query("zzz".into());
                            }
                            if scene == Scene::GoalPalette {
                                desktop.palette.set_query("goal".into());
                            }
                            if matches!(scene, Scene::TimelineContext | Scene::TimelineLag) {
                                desktop.companion.state.show(model::Tab::Context);
                            }
                            if scene == Scene::TimelineGoal {
                                let objective =
                                    format!("Review all pages\n{}", "Verify Ω 🧪\n".repeat(500));
                                desktop
                                    .draft
                                    .paste_text(&format!("/goal {objective}"), 0, 0, true)
                                    .unwrap();
                                desktop.draft_sync = true;
                                desktop.update_inputs();
                                desktop.handle(Action::Compose, window, cx);
                                assert_eq!(desktop.draft.pastes().len(), 1);
                                assert_eq!(
                                    app.admissions.take(),
                                    [Intent::ManageSession {
                                        revision: 1,
                                        session_id: SESSION_ID.into(),
                                        change: ui::SessionManage::SetGoal {
                                            text: objective.trim().into(),
                                            previous: None,
                                            policy_revision: Some(1),
                                        },
                                    }]
                                );
                                desktop.draft.edit("/goal".into());
                                desktop.draft_sync = true;
                                desktop.handle(Action::Compose, window, cx);
                                assert!(app.admissions.borrow().is_empty());
                                desktop.update_inputs();
                            }
                            desktop.reading.left =
                                matches!(scene, Scene::ReadingSessions | Scene::ReadingBoth);
                            desktop.reading.right = matches!(
                                scene,
                                Scene::ReadingChanges
                                    | Scene::ReadingBoth
                                    | Scene::ReadingInspector
                                    | Scene::ReadingOutcomes
                            );
                            if matches!(scene, Scene::ReadingChanges | Scene::ReadingBoth) {
                                desktop.companion.path =
                                    crate::captured_origin::current(&desktop.state)
                                        .and_then(|origins| origins.groups.first())
                                        .map(|group| group.path.clone());
                            }
                            desktop.reading.menu = scene == Scene::ReadingMenu;
                            if matches!(
                                scene,
                                Scene::AtelierSlash
                                    | Scene::AtelierSlashBoard
                                    | Scene::AtelierSlashTimeline
                                    | Scene::AtelierSlashHome
                            ) {
                                let draft = if scene == Scene::AtelierSlashHome {
                                    "/session"
                                } else {
                                    "/"
                                };
                                desktop.draft.edit(draft.into());
                                desktop.caret = draft.len();
                                desktop.draft_sync = true;
                                desktop.update_inputs();
                            }
                            if scene == Scene::Streaming {
                                desktop.companion.state.open = true;
                                desktop.companion.state.tab = model::Tab::Running;
                                desktop.draft.edit(DRAFT.into());
                                desktop.draft_sync = true;
                                desktop.update_inputs();
                            }
                            Root(Some(desktop))
                        }
                        Err(error) => {
                            *init.borrow_mut() = Err(error);
                            Root(None)
                        }
                    }
                })
            },
        ) {
            Ok(window) => window,
            Err(error) => {
                *result.borrow_mut() = Err(format!("open fixture window: {error}"));
                cx.quit();
                return;
            }
        };
        cx.spawn(async move |cx| {
            if let Err(error) = draw_scene(window.into(), cx) {
                *result.borrow_mut() = Err(error);
                cx.update(|cx| cx.quit());
                return;
            }
            cx.background_executor()
                .timer(Duration::from_millis(750))
                .await;
            if scene == Scene::SettingsDiagnostics
                && let Err(error) = open_diagnostics(window, cx)
            {
                *result.borrow_mut() = Err(error);
                cx.update(|cx| cx.quit());
                return;
            }
            if scene == Scene::AtelierModel {
                MIRROR_COMPOSER.set(false);
                let checked = focus::setup_continuity(cx, &output).await;
                MIRROR_COMPOSER.set(true);
                if let Err(error) = checked {
                    *result.borrow_mut() = Err(error);
                    cx.update(|cx| cx.quit());
                    return;
                }
            }
            if scene == Scene::MeetingJourney
                && let Err(error) = meeting_journey::run(cx, window, source, &output).await
            {
                *result.borrow_mut() = Err(error);
                cx.update(|cx| cx.quit());
                return;
            }
            if scene == Scene::MeetingRecapSync
                && let Err(error) = meeting::verify_stopped_recap_sync(cx, &output)
            {
                *result.borrow_mut() = Err(error);
                cx.update(|cx| cx.quit());
                return;
            }
            let companion = if scene == Scene::AtelierCompanionWindow {
                let _ = window.update(cx, |root, window, cx| {
                    if let Some(desktop) = root.0.as_mut() {
                        desktop.open_companion_window(window, cx);
                    }
                });
                cx.background_executor().timer(Duration::from_millis(500)).await;
                match window.update(cx, |root, _, _| root.0.as_ref().and_then(|desktop| desktop.companion_window)) {
                    Ok(Some(handle)) => Some(handle),
                    _ => {
                        *result.borrow_mut() = Err("The companion window did not open".into());
                        cx.update(|cx| cx.quit());
                        return;
                    }
                }
            } else {
                None
            };
            if scene == Scene::AtelierFloating {
                let placed = window.update(cx, |root, window, _| position_floating_sheet(root.0.as_mut()?, window));
                if !matches!(placed, Ok(Some(()))) {
                    *result.borrow_mut() = Err("No shell sheet could scroll beneath the floating composer".into());
                    cx.update(|cx| cx.quit());
                    return;
                }
            }
            if scene == Scene::AtelierFocusDetails {
                let _ = window.update(cx, |root, window, _| {
                    if let Some(desktop) = root.0.as_ref() {
                        desktop.scroll.set_offset(gpui::point(px(0.), px(0.)));
                    }
                    window.refresh();
                });
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
            }
            if scene == Scene::ContextBreakdown {
                let pressed = window.update(cx, |_, window, cx| {
                    let meter = GEOMETRY.with(|geometry| {
                        geometry.borrow().as_ref()
                            .and_then(|items| items.get("companion-context").copied())
                    });
                    let Some([left, top, width, height]) = meter else {
                        return false;
                    };
                    click_at(window, cx, left + width / 2., top + height / 2.);
                    true
                });
                if !matches!(pressed, Ok(true)) {
                    *result.borrow_mut() = Err("Could not click the live Context meter".into());
                    cx.update(|cx| cx.quit());
                    return;
                }
                cx.background_executor().timer(Duration::from_millis(500)).await;
            }
            if let Some((count, frame_ms)) = frames {
                for index in 0..count {
                    motion::set_clock(Some(Duration::from_secs_f64(index as f64 * frame_ms / 1000.)));
                    let updated = window.update(cx, |root, _, cx| {
                        if let Some(desktop) = root.0.as_mut()
                            && scene.palette_open()
                        {
                            desktop.palette.set_query(
                                PALETTE_QUERIES[index * PALETTE_QUERIES.len() / count].into(),
                            );
                        }
                        cx.notify();
                    });
                    let image = updated.and_then(|()| {
                        cx.update_window(window.into(), |_, window, cx| {
                            window.refresh();
                            window.draw(cx).clear(cx);
                            window.render_to_image()
                        })
                    });
                    let saved = match image {
                        Ok(Ok(image)) => image
                            .save(output.join(format!("frame-{index:03}.png")))
                            .map_err(|error| error.to_string()),
                        Ok(Err(error)) => Err(error.to_string()),
                        Err(error) => Err(error.to_string()),
                    };
                    if let Err(error) = saved {
                        *result.borrow_mut() = Err(format!("capture frame {index}: {error}"));
                        cx.update(|cx| cx.quit());
                        return;
                    }
                }
                motion::set_clock(None);
            }
            if let Err(error) = draw_scene(companion.map_or(window.into(), Into::into), cx)
            {
                *result.borrow_mut() = Err(error);
                cx.update(|cx| cx.quit());
                return;
            }
            let capture = window.update(cx, |root, window, cx| {
                let desktop = root.0.as_ref()?;
                let docked = (scene == Scene::Streaming).then_some(desktop.companion.docked);
                let desktop_view = scene.atelier().map(|_| desktop.atelier_view.label());
                let listing = (
                    palette_listing(desktop),
                    format!("{:?}", desktop.glow).to_lowercase(),
                );
                let viewport = window.viewport_size();
                let scale = window.scale_factor();
                let display = window.display(cx).map(|display| {
                    let bounds = display.bounds();
                    let visible = display.visible_bounds();
                    serde_json::json!({
                        "size": [f32::from(bounds.size.width), f32::from(bounds.size.height)],
                        "visibleSize": [f32::from(visible.size.width), f32::from(visible.size.height)],
                    })
                });
                let text = cx.text_system();
                let mark_font = text
                    .get_font_for_id(text.resolve_font(&gpui::Font {
                        weight: gpui::FontWeight::SEMIBOLD,
                        ..gpui::font(crate::fonts::PIXEL_FAMILY)
                    }))
                    .map(|font| font.family.to_string());
                Some(
                    window
                        .render_to_image()
                        .map(|image| (viewport, scale, docked, desktop_view, display, listing, image, mark_font)),
                )
            });
            let capture = match (capture, companion) {
                (Ok(Some(Ok(mut parts))), Some(handle)) => {
                    match handle.update(cx, |_, window, _| (window.viewport_size(), window.render_to_image())) {
                        Ok((viewport, Ok(image))) => {
                            parts.0 = viewport;
                            parts.6 = image;
                            Ok(Some(Ok(parts)))
                        }
                        Ok((_, Err(error))) | Err(error) => Ok(Some(Err(error))),
                    }
                }
                (capture, _) => capture,
            };
            if let Ok(Some(capture)) = capture {
                *result.borrow_mut() = capture.map_err(|error| error.to_string()).and_then(
                    |(viewport, scale, docked, desktop_view, display, listing, image, mark_font)| {
                        let geometry = GEOMETRY.with(|geometry| geometry.borrow().clone());
                        if scene == Scene::AtelierImages {
                            let items = geometry.as_ref().ok_or("Missing image geometry")?;
                            for (call, expected) in [("draw", [214u8, 112, 84]), ("code", [46, 133, 238])] {
                                let [x, y, w, h] = *items.get(&format!("generated-image-msg_art-{call}-0")).ok_or("Missing generated thumbnail")?;
                                let pixel = image.get_pixel_checked(((x + w * 0.6) * scale) as u32, ((y + h / 2.) * scale) as u32).ok_or("Generated thumbnail outside the viewport")?;
                                if (0..3).any(|i| pixel[i].abs_diff(expected[i]) > 24) {
                                    return Err(format!("{call} did not paint its expected original: {pixel:?}"));
                                }
                            }
                        }
                        let gutter_dot = geometry.as_ref().and_then(|items| {
                            if scene != Scene::AtelierProcessingBoard {
                                return None;
                            }
                            let [left, top, _, height] = *items.get("composer-dock")?;
                            let x = super::atelier::desk_cell(left - 60.);
                            let y = super::atelier::desk_cell(top + height / 2.);
                            let sample = |x: f32| image.get_pixel_checked((x * scale) as u32, (y * scale) as u32);
                            let dot = sample(x)?;
                            let canvas = sample(x + 3.)?;
                            (0..3).map(|i| dot[i].abs_diff(canvas[i])).max()
                        });
                        let halo_ends = geometry.as_ref().and_then(|items| {
                            if scene != Scene::AtelierProcessingBoard || light {
                                return None;
                            }
                            let [left, top, width, height] = *items.get("processing-edge")?;
                            let y = ((top + height / 2.) * scale) as u32;
                            let end = |x: f32, direction: f32| {
                                let sample = |distance: f32| {
                                    image.get_pixel_checked(((x + direction * distance) * scale) as u32, y)
                                };
                                let near = sample(24.)?;
                                let far = sample(72.)?;
                                (0..3).map(|i| near[i].saturating_sub(far[i])).max()
                            };
                            Some([end(left, -1.)?, end(left + width, 1.)?])
                        });
                        let halo_peak = geometry.as_ref().and_then(|items| {
                            if scene != Scene::AtelierProcessing || light {
                                return None;
                            }
                            let [left, top, width, height] = *items.get("processing-edge")?;
                            let start = ((left + 18.) * scale).ceil() as u32;
                            let end = ((left + width - 18.) * scale).floor() as u32;
                            [top - 6., top + height + 6.].into_iter().flat_map(|y| {
                                let y = (y * scale).floor() as u32;
                                (start..end).map(move |x| (x, y))
                            }).filter_map(|(x, y)| {
                                let [r, g, b, _] = image.get_pixel_checked(x, y)?.0;
                                Some(r.max(g).max(b))
                            }).max()
                        });
                        if matches!(scene, Scene::ContextMeter | Scene::ContextBreakdown) {
                            let viewport = (f32::from(viewport.width), f32::from(viewport.height));
                            if viewport != (f32::from(width), f32::from(height)) {
                                return Err(format!(
                                    "Context meter requires a realized {width}×{height} viewport. Measured {viewport:?}"
                                ));
                            }
                            let geometry = geometry.as_ref().ok_or("Missing Context geometry")?;
                            let palette = presentation::shell_palette("dark", true);
                            let pixel_matches = |x: f32, y: f32, expected: u32| {
                                let x = (x * scale).floor() as u32;
                                let y = (y * scale).floor() as u32;
                                if x >= image.width() || y >= image.height() {
                                    return false;
                                }
                                let [r, g, b, _] = image.get_pixel(x, y).0;
                                [r, g, b].into_iter().zip([16, 8, 0]).all(|(actual, shift)| {
                                    actual.abs_diff((expected >> shift) as u8) <= 24
                                })
                            };
                            validate_context_meter_geometry(geometry)?;
                            if scene == Scene::ContextBreakdown {
                                let [left, top, width, height] = *geometry
                                    .get("companion-context-category-chart")
                                    .ok_or("Opening Context did not render the category chart")?;
                                let [_, legend_top, legend_width, _] = *geometry
                                    .get("companion-context-category-legend")
                                    .ok_or("Context category legend was missing")?;
                                if (width, height) != (104., 104.) || legend_top < top + height
                                    || legend_width <= 0.
                                    || !pixel_matches(left + 92., top + 52., palette.tool_graphic)
                                    || !pixel_matches(left + 12., top + 52., palette.accent_graphic)
                                {
                                    return Err("Context chart geometry or Tools and User segments did not match the fixture".into());
                                }
                            }
                        }
                        let manifest = serde_json::json!({
                            "scene": scene_name,
                            "atelierView": desktop_view,
                            "palette": listing.0,
                            "glow": listing.1,
                            "haloPeak": halo_peak,
                            "haloEnds": halo_ends,
                            "gutterDot": gutter_dot,
                            "markFont": mark_font,
                            "appearance": if light { "light" } else { "dark" },
                            "nativeComposerMirrored": true,
                            "animations": animated,
                            "pulsingWires": motion::pulsing(),
                            "animating": motion::running(),
                            "wires": WIRES.with(|wires| wires.borrow().clone()),
                            "paintOrder": PAINTS.with(|paints| paints.borrow().clone()),
                            "viewport": [f32::from(viewport.width), f32::from(viewport.height)],
                            "requestedViewport": [width, height],
                            "display": display,
                            "companionDocked": docked,
                            "geometry": geometry,
                            "backingScale": scale,
                            "rasterSize": [image.width(), image.height()],
                            "capture": "metal-content",
                        });
                        image
                            .save(output.join(format!("{stem}.png")))
                            .map_err(|error| error.to_string())?;
                        fs::write(output.join(format!("{stem}.json")), manifest.to_string())
                            .map_err(|error| error.to_string())?;
                        Ok(())
                    },
                );
            } else if let Err(error) = capture {
                *result.borrow_mut() = Err(format!("capture fixture window: {error}"));
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    outcome.replace(Ok(()))
}

/// Opt-in AppKit acceptance fixture for the production composer IDE toggle.
pub fn editor_focus(viewport: Option<&str>) -> Result<(), String> {
    use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, PlatformInput};
    const FOCUS_DRAFT: &str = "Draft 🧪 stays staged.";
    const FOCUS_SELECTION: (usize, usize) = (6, 2);

    struct EditorFixture {
        state: RefCell<Arc<State>>,
        toggles: RefCell<Vec<crate::editor_context::Owner>>,
    }
    impl Application for EditorFixture {
        fn submit(&self, intent: Intent) -> Result<(), &'static str> {
            if let Intent::ToggleEditor(owner) = intent {
                let mut snapshot = self.state.borrow_mut();
                let state = Arc::make_mut(&mut *snapshot);
                if !owner.matches(state) {
                    return Err("fixture rejected a stale editor toggle");
                }
                let report = state
                    .editor_context
                    .as_mut()
                    .ok_or("missing fixture selection")?;
                if report.owner != owner {
                    return Err("fixture rejected a mismatched editor toggle");
                }
                report.toggle();
                self.toggles.borrow_mut().push(owner);
            }
            Ok(())
        }

        fn snapshot(&self) -> Arc<State> {
            self.state.borrow().clone()
        }
        fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
            (self.state.borrow().connection.clone(), Vec::new())
        }
        fn shutdown(&self) {}
    }

    fn press(key: &'static str, window: &mut Window, cx: &mut App) {
        let keystroke = Keystroke::parse(key).expect("known fixture key");
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.on_next_frame(move |window, cx| {
            window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        });
    }

    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let window_size = size(px(f32::from(width)), px(f32::from(height)));
    let mut state = Scene::Streaming.state();
    if let Some(session) = &mut state.chat.session {
        session.running = false;
    }
    state.chat.tool_session = Some(crate::session_tools::Session {
        id: SESSION_ID.into(),
        directory: DIRECTORY.into(),
        workspace_id: None,
        parent_id: None,
        btw: false,
        standalone: false,
    });
    let owner =
        crate::editor_context::Owner::current(&state, None).ok_or("missing fixture owner")?;
    let mut selection = crate::editor_context::Report::new(owner.clone(), 1);
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/editor-focus-journey.json"
    ))
    .map_err(|error| error.to_string())?;
    selection.update("IDE connected", Some(fixture["selection"].clone()));
    state.editor_context = Some(selection);
    let fixture = Rc::new(EditorFixture {
        state: RefCell::new(Arc::new(state)),
        toggles: RefCell::new(Vec::new()),
    });
    let outcome = Rc::new(RefCell::new(Err("IDE focus fixture exited early".into())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        cx.set_quit_mode(QuitMode::Explicit);
        let backend: Rc<dyn Application> = fixture.clone();
        let bounds = Bounds::centered(None, window_size, cx);
        let layout = std::env::temp_dir()
            .join(format!("ycoding-editor-focus-{}", std::process::id()))
            .join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                Ok(mut desktop) => {
                    desktop.companion.state.open = false;
                    desktop.draft.edit(FOCUS_DRAFT.into());
                    desktop.draft_sync = true;
                    desktop.update_inputs();
                    Root(Some(desktop))
                }
                Err(error) => {
                    *init.borrow_mut() = Err(error);
                    Root(None)
                }
            })
        }) {
            Ok(window) => window,
            Err(error) => {
                *result.borrow_mut() = Err(format!("open IDE focus fixture: {error}"));
                cx.quit();
                return;
            }
        };
        cx.spawn(async move |cx| {
            let mut phase = 0;
            for _ in 0..60 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let mut queued_key = None;
                let step = window.update(cx, |root, window, cx| {
                    let Some(desktop) = root.0.as_mut() else {
                        return Some(Err("IDE focus fixture desktop did not initialize".into()));
                    };
                    let chip = GEOMETRY.with(|geometry| {
                        geometry
                            .borrow()
                            .as_ref()
                            .and_then(|items| items.get("composer-editor-context").copied())
                    });
                    match phase {
                        0 => {
                            let [left, top, width, height] = chip?;
                            if !desktop
                                .composer
                                .set_selection(FOCUS_SELECTION.0, FOCUS_SELECTION.1)
                            {
                                return Some(Err(
                                    "could not seed the native composer selection".into()
                                ));
                            }
                            window.blur(cx);
                            if desktop.composer.focus_handle(cx).is_focused(window) {
                                return Some(Err(
                                    "composer did not blur before the IDE click".into()
                                ));
                            }
                            click_at(window, cx, left + width / 2., top + height / 2.);
                            phase = 1;
                            None
                        }
                        1 => {
                            let toggles = fixture.toggles.borrow();
                            if toggles.is_empty() {
                                return None;
                            }
                            if toggles.as_slice() != [owner.clone()] {
                                return Some(Err("IDE chip submitted an unexpected owner".into()));
                            }
                            if !desktop
                                .state
                                .editor_context
                                .as_ref()
                                .is_some_and(|report| report.excluded())
                                || !desktop.composer.focus_handle(cx).is_focused(window)
                                || !desktop.composer.is_native_first_responder()
                            {
                                return None;
                            }
                            if desktop.composer.text() != FOCUS_DRAFT
                                || desktop.composer.selection() != FOCUS_SELECTION
                            {
                                return Some(Err(
                                    "IDE click changed the native draft or selection".into(),
                                ));
                            }
                            phase = 2;
                            None
                        }
                        2 => {
                            if desktop.editor_context_focus.is_focused(window) {
                                queued_key = Some("space");
                                phase = 3;
                            } else {
                                queued_key = Some("tab");
                            }
                            None
                        }
                        3 => {
                            let toggles = fixture.toggles.borrow();
                            if toggles.len() == 1 {
                                return None;
                            }
                            if toggles.as_slice() != [owner.clone(), owner.clone()] {
                                return Some(Err(
                                    format!("IDE keyboard action expected two matching toggles; received {}", toggles.len()),
                                ));
                            }
                            if !desktop
                                .state
                                .editor_context
                                .as_ref()
                                .is_some_and(|report| !report.excluded())
                                || !desktop.composer.focus_handle(cx).is_focused(window)
                                || !desktop.composer.is_native_first_responder()
                            {
                                return None;
                            }
                            if desktop.composer.text() != FOCUS_DRAFT
                                || desktop.composer.selection() != FOCUS_SELECTION
                            {
                                return Some(Err(
                                    "IDE keyboard action changed the native draft or selection"
                                        .into(),
                                ));
                            }
                            let mut state = fixture.state.borrow_mut();
                            Arc::make_mut(&mut *state).chat.selected_session =
                                Some("ses_changed".into());
                            phase = 4;
                            None
                        }
                        _ if desktop.state.chat.selected_session.as_deref()
                            == Some("ses_changed")
                            && chip.is_none() =>
                        {
                            Some(if fixture.toggles.borrow().len() == 2 {
                                Ok(())
                            } else {
                                Err("a stale IDE chip submitted another toggle".into())
                            })
                        }
                        _ => None,
                    }
                });
                match step {
                    Ok(Some(checked)) => {
                        if checked.is_ok() {
                            println!("IDE chip click and Tab then Space toggled the exact owner, restored the native composer, and retained its UTF-16 selection.");
                        }
                        *result.borrow_mut() = checked;
                        cx.update(|cx| cx.quit());
                        return;
                    }
                    Ok(None) => {
                        if let Some(key) = queued_key {
                            // A key handler can update Root synchronously. Release the
                            // typed Root borrow before dispatching native input.
                            let handle = gpui::AnyWindowHandle::from(window);
                            if let Err(error) =
                                handle.update(cx, |_, window, cx| press(key, window, cx))
                            {
                                *result.borrow_mut() =
                                    Err(format!("dispatch IDE focus fixture key: {error}"));
                                cx.update(|cx| cx.quit());
                                return;
                            }
                        }
                    }
                    Err(error) => {
                        *result.borrow_mut() = Err(format!("update IDE focus fixture: {error}"));
                        cx.update(|cx| cx.quit());
                        return;
                    }
                }
            }
            *result.borrow_mut() = Err(format!("IDE focus fixture did not finish phase {phase}"));
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    outcome.replace(Ok(()))
}

pub fn view_keys(viewport: Option<&str>) -> Result<(), String> {
    use crate::{
        atelier::View,
        keyboard::{self, Focus, KeyInput},
    };
    use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, PlatformInput};
    const KEPT_DRAFT: &str = "Keep this draft 🧪 untouched.";

    fn press(key: &'static str, window: &mut Window, cx: &mut App) {
        let keystroke = Keystroke::parse(key).expect("known fixture key");
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    }

    fn finish(checked: Result<(), String>) -> ! {
        match checked {
            Ok(()) => {
                println!(
                    "Cmd+1/2/3 and Cmd+[ / ] switched Board, Focus and Timeline from the focused composer without touching the draft; Right, End and Home moved the tab group."
                );
                std::process::exit(0)
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1)
            }
        }
    }

    let chord = |key: &str| KeyInput {
        key: key.into(),
        ctrl: false,
        meta: true,
        alt: false,
        shift: false,
        repeat: false,
        composing: false,
        default_prevented: false,
    };
    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let window_size = size(px(f32::from(width)), px(f32::from(height)));
    let state = Scene::AtelierPaletteCalm.state();
    let outcome = Rc::new(RefCell::new(Err("view key fixture exited early".into())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        cx.set_quit_mode(QuitMode::Explicit);
        let backend: Rc<dyn Application> = Rc::new(Fixture::new(state.clone()));
        let bounds = Bounds::centered(None, window_size, cx);
        let layout = std::env::temp_dir()
            .join(format!("ycoding-view-keys-{}", std::process::id()))
            .join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                Ok(mut desktop) => {
                    desktop.companion.state.open = false;
                    desktop.draft.edit(KEPT_DRAFT.into());
                    desktop.draft_sync = true;
                    desktop.update_inputs();
                    Root(Some(desktop))
                }
                Err(error) => {
                    *init.borrow_mut() = Err(error);
                    Root(None)
                }
            })
        }) {
            Ok(window) => window,
            Err(error) => {
                finish(Err(format!("open view key fixture: {error}")));
            }
        };
        cx.spawn(async move |cx| {
            let mut phase = 0;
            for _ in 0..80 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let mut queued_key = None;
                let step = window.update(cx, |root, window, cx| {
                    let Some(desktop) = root.0.as_mut() else {
                        return Some(Err("view key fixture desktop did not initialize".into()));
                    };
                    let composer = desktop.composer.focus_handle(cx);
                    match phase {
                        0 => {
                            window.focus(&composer, cx);
                            if !composer.is_focused(window)
                                || !desktop.composer.is_native_first_responder()
                            {
                                return None;
                            }
                            if desktop.footer_facts().model.as_deref() != Some("fixture/Fixture model") {
                                return Some(Err(format!("Footer did not resolve the model: {:?}",desktop.footer_facts().model)));
                            }
                            let native = desktop.composer.native_window().cast::<objc2::runtime::AnyObject>();
                            let handled: objc2::runtime::Bool = unsafe {
                                use objc2::{msg_send, sel};
                                let editor: *mut objc2::runtime::AnyObject = msg_send![native, firstResponder];
                                let delegate: *mut objc2::runtime::AnyObject = msg_send![editor, delegate];
                                msg_send![delegate, textView: editor, doCommandBySelector: sel!(cancelOperation:)]
                            };
                            if !handled.as_bool() || desktop.composer.text() != KEPT_DRAFT {
                                return Some(Err("Bare Escape escaped the composer or edited the draft".into()));
                            }
                            let editable = Focus {
                                editable: true,
                                modal: false,
                                palette: false,
                            };
                            for (key, expected) in [
                                ("2", View::Focus),
                                ("3", View::Timeline),
                                ("1", View::Canvas),
                                ("]", View::Focus),
                                ("]", View::Timeline),
                                ("]", View::Canvas),
                                ("[", View::Timeline),
                                ("[", View::Focus),
                            ] {
                                let Some(action) = keyboard::desktop_shortcut(
                                    &chord(key),
                                    editable,
                                    &keyboard::Overrides::new(),
                                ) else {
                                    return Some(Err(format!(
                                        "Cmd+{key} is not bound while the composer is focused"
                                    )));
                                };
                                desktop.handle(Action::RunShortcut(action), window, cx);
                                if desktop.atelier_view != expected {
                                    return Some(Err(format!(
                                        "Cmd+{key} ({action}) selected {:?}, expected {expected:?}",
                                        desktop.atelier_view
                                    )));
                                }
                                if desktop.composer.text() != KEPT_DRAFT {
                                    return Some(Err(format!("Cmd+{key} changed the draft")));
                                }
                                if !composer.is_focused(window) {
                                    return Some(Err(format!(
                                        "Cmd+{key} moved focus off the composer"
                                    )));
                                }
                            }
                            desktop.handle(Action::AtelierView(View::Canvas), window, cx);
                            window.focus(&desktop.atelier_tabs[0], cx);
                            phase = 1;
                            None
                        }
                        1 => {
                            if !desktop.atelier_tabs[0].is_focused(window) {
                                return None;
                            }
                            queued_key = Some("right");
                            phase = 2;
                            None
                        }
                        2 => {
                            if desktop.atelier_view != View::Focus {
                                return None;
                            }
                            if !desktop.atelier_tabs[1].is_focused(window) {
                                return Some(Err("Right did not move focus to Focus Sheet".into()));
                            }
                            queued_key = Some("end");
                            phase = 3;
                            None
                        }
                        3 => {
                            if desktop.atelier_view != View::Timeline {
                                return None;
                            }
                            if !desktop.atelier_tabs[2].is_focused(window) {
                                return Some(Err("End did not move focus to Timeline".into()));
                            }
                            queued_key = Some("home");
                            phase = 4;
                            None
                        }
                        _ => {
                            if desktop.atelier_view != View::Canvas {
                                return None;
                            }
                            if !desktop.atelier_tabs[0].is_focused(window) {
                                return Some(Err("Home did not move focus to Canvas".into()));
                            }
                            Some(if desktop.composer.text() == KEPT_DRAFT {
                                Ok(())
                            } else {
                                Err("tab navigation changed the draft".into())
                            })
                        }
                    }
                });
                match step {
                    Ok(Some(checked)) => finish(checked),
                    Ok(None) => {
                        if let Some(key) = queued_key {
                            let handle = gpui::AnyWindowHandle::from(window);
                            if let Err(error) =
                                handle.update(cx, |_, window, cx| press(key, window, cx))
                            {
                                finish(Err(format!("dispatch view key fixture key: {error}")));
                            }
                        }
                    }
                    Err(error) => {
                        finish(Err(format!("update view key fixture: {error}")));
                    }
                }
            }
            finish(Err(format!(
                "view key fixture did not finish phase {phase}"
            )));
        })
        .detach();
    });
    outcome.replace(Ok(()))
}

/// Opt-in AppKit journey: the Canvas shows `Needs you N` beside the prompt pager while gates are
/// pending, and activating it focuses the first gate sheet.
pub fn needs_you_journey(viewport: Option<&str>) -> Result<(), String> {
    fn finish(checked: Result<(), String>) -> ! {
        match checked {
            Ok(()) => {
                println!(
                    "Needs you 3 appeared beside the resident count and focused the first gate."
                );
                std::process::exit(0)
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1)
            }
        }
    }

    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let window_size = size(px(f32::from(width)), px(f32::from(height)));
    let state = Scene::AtelierGates.state();
    let outcome = Rc::new(RefCell::new(Err("needs you fixture exited early".into())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        MIRROR_COMPOSER.set(true);
        cx.set_quit_mode(QuitMode::Explicit);
        let backend: Rc<dyn Application> = Rc::new(Fixture::new(state.clone()));
        let bounds = Bounds::centered(None, window_size, cx);
        let layout = std::env::temp_dir()
            .join(format!("ycoding-needs-you-{}", std::process::id()))
            .join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                Ok(mut desktop) => {
                    desktop.appearance = presentation::Presentation {
                        theme: "dark",
                        animations: false,
                        ..Default::default()
                    };
                    desktop.companion.state.open = false;
                    desktop.apply_theme(cx);
                    desktop.atelier_view = crate::atelier::View::Canvas;
                    Root(Some(desktop))
                }
                Err(error) => {
                    *init.borrow_mut() = Err(error);
                    Root(None)
                }
            })
        }) {
            Ok(window) => window,
            Err(error) => finish(Err(format!("open needs you fixture: {error}"))),
        };
        cx.spawn(async move |cx| {
            let mut clicked = false;
            for _ in 0..80 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let step = window.update(cx, |root, window, cx| {
                    let Some(desktop) = root.0.as_mut() else {
                        return Some(Err("needs you fixture desktop did not initialize".into()));
                    };
                    let geometry = GEOMETRY.with(|geometry| geometry.borrow().clone())?;
                    let pill = geometry.get("atelier-needs-you-3").copied()?;
                    let mut gates = geometry
                        .iter()
                        .filter(|(name, _)| name.starts_with("atelier-sheet-gate:"))
                        .collect::<Vec<_>>();
                    gates.sort_by(|a, b| a.1[1].total_cmp(&b.1[1]));
                    let first = gates
                        .first()?
                        .0
                        .trim_start_matches("atelier-sheet-")
                        .to_owned();
                    let focused = |desktop: &Desktop, window: &Window| {
                        gates.iter().any(|(name, _)| {
                            desktop
                                .atelier_sheets
                                .get(name.trim_start_matches("atelier-sheet-"))
                                .is_some_and(|handle| handle.is_focused(window))
                        })
                    };
                    if !clicked {
                        if gates.len() != 3 {
                            return Some(Err(format!(
                                "expected 3 gate sheets, found {}",
                                gates.len()
                            )));
                        }
                        if focused(desktop, window) {
                            return Some(Err("a gate was focused before the pill was used".into()));
                        }
                        let [left, top, width, height] = pill;
                        click_at(window, cx, left + width / 2., top + height / 2.);
                        clicked = true;
                        return None;
                    }
                    let handle = desktop.atelier_sheets.get(&first)?;
                    if !handle.is_focused(window) {
                        return None;
                    }
                    let others = gates.iter().skip(1).any(|(name, _)| {
                        desktop
                            .atelier_sheets
                            .get(name.trim_start_matches("atelier-sheet-"))
                            .is_some_and(|other| other.is_focused(window))
                    });
                    Some(if others {
                        Err("the pill focused a gate other than the first".into())
                    } else {
                        Ok(())
                    })
                });
                match step {
                    Ok(Some(checked)) => finish(checked),
                    Ok(None) => {}
                    Err(error) => finish(Err(format!("update needs you fixture: {error}"))),
                }
            }
            finish(Err(format!(
                "needs you fixture did not finish (clicked: {clicked})"
            )));
        })
        .detach();
    });
    outcome.replace(Ok(()))
}

fn position_floating_sheet(desktop: &mut Desktop, window: &mut Window) -> Option<()> {
    let composer = probe("composer-dock")?;
    let scroll = &desktop.atelier_scroll;
    let offset = scroll.offset();
    let maximum = scroll.max_offset().y;
    let target = GEOMETRY.with(|geometry| {
        geometry
            .borrow()
            .as_ref()?
            .iter()
            .rev()
            .find_map(|(id, rect)| {
                if !id.starts_with("atelier-sheet-shell:")
                    || rect[0] >= composer[0] + composer[2]
                    || rect[0] + rect[2] <= composer[0]
                    || rect[3] <= 32.
                {
                    return None;
                }
                let y = (offset.y + px(composer[1] - rect[1] - (rect[3] - 24.) / 2.))
                    .clamp(-maximum, px(0.));
                let top = rect[1] + f32::from(y - offset.y);
                (top < composer[1] - 6. && top + rect[3] > composer[1] + 24.).then_some(y)
            })
    })?;
    desktop.atelier_board_anchor.borrow_mut().take();
    scroll.set_offset(gpui::point(offset.x, target));
    window.refresh();
    Some(())
}

/// Opt-in AppKit journey: a sheet that scrolls under the floating composer stays hit-testable
/// above it and is blocked by the composer where they overlap.
pub fn floating_journey(viewport: Option<&str>) -> Result<(), String> {
    fn finish(checked: Result<(), String>) -> ! {
        match checked {
            Ok(()) => {
                println!(
                    "A sheet under the floating composer takes clicks above it and the composer blocks clicks over it."
                );
                std::process::exit(0)
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1)
            }
        }
    }

    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let window_size = size(px(f32::from(width)), px(f32::from(height)));
    let state = Scene::AtelierGates.state();
    let outcome = Rc::new(RefCell::new(Err("floating fixture exited early".into())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        MIRROR_COMPOSER.set(true);
        cx.set_quit_mode(QuitMode::Explicit);
        let backend: Rc<dyn Application> = Rc::new(Fixture::new(state.clone()));
        let bounds = Bounds::centered(None, window_size, cx);
        let layout = std::env::temp_dir()
            .join(format!("ycoding-floating-{}", std::process::id()))
            .join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                Ok(mut desktop) => {
                    desktop.appearance = presentation::Presentation {
                        theme: "dark",
                        animations: false,
                        ..Default::default()
                    };
                    desktop.companion.state.open = false;
                    desktop.apply_theme(cx);
                    desktop.atelier_view = crate::atelier::View::Canvas;
                    Root(Some(desktop))
                }
                Err(error) => {
                    *init.borrow_mut() = Err(error);
                    Root(None)
                }
            })
        }) {
            Ok(window) => window,
            Err(error) => finish(Err(format!("open floating fixture: {error}"))),
        };
        cx.spawn(async move |cx| {
            let mut phase = 0;
            let mut settled = 0;
            let mut positioned = false;
            for _ in 0..80 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let step = window.update(cx, |root, window, cx| {
                    use crate::atelier::View;
                    let Some(desktop) = root.0.as_mut() else {
                        return Some(Err("floating fixture desktop did not initialize".into()));
                    };
                    if !positioned {
                        position_floating_sheet(desktop, window)?;
                        positioned = true;
                        return None;
                    }
                    match phase {
                        1 => {
                            settled += 1;
                            return if desktop.atelier_view != View::Canvas {
                                Some(Err(
                                    "a click on the composer reached the sheet beneath it".into()
                                ))
                            } else {
                                if settled >= 5 {
                                    phase = 2;
                                }
                                None
                            };
                        }
                        3 => {
                            return (desktop.atelier_view == View::Focus).then_some(Ok(()));
                        }
                        _ => {}
                    }
                    let geometry = GEOMETRY.with(|geometry| geometry.borrow().clone())?;
                    let composer = geometry.get("composer-dock").copied()?;
                    let (_, sheet) = geometry
                        .iter()
                        .filter(|(name, _)| name.starts_with("atelier-sheet-shell:"))
                        .find(|(_, rect)| {
                            rect[1] < composer[1] - 6.
                                && rect[1] + rect[3] > composer[1] + 24.
                                && rect[0] < composer[0] + composer[2]
                                && rect[0] + rect[2] > composer[0]
                        })?;
                    let x = (sheet[0].max(composer[0])
                        + (sheet[0] + sheet[2]).min(composer[0] + composer[2]))
                        / 2.;
                    if phase == 0 {
                        click_at(window, cx, x, composer[1] + 24.);
                        phase = 1;
                    } else {
                        click_at(window, cx, x, (sheet[1] + composer[1]) / 2.);
                        phase = 3;
                    }
                    None
                });
                match step {
                    Ok(Some(checked)) => finish(checked),
                    Ok(None) => {}
                    Err(error) => finish(Err(format!("update floating fixture: {error}"))),
                }
            }
            finish(Err(format!(
                "floating fixture did not finish phase {phase}"
            )));
        })
        .detach();
    });
    outcome.replace(Ok(()))
}

fn defer_input<const N: usize>(window: &Window, cx: &mut App, events: [gpui::PlatformInput; N]) {
    window.defer(cx, move |window, cx| {
        for event in events {
            window.dispatch_event(event, cx);
        }
    });
}

fn click_at(window: &mut Window, cx: &mut App, x: f32, y: f32) {
    use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
    let position = gpui::point(px(x), px(y));
    defer_input(
        window,
        cx,
        [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                click_count: 1,
                ..Default::default()
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                click_count: 1,
                ..Default::default()
            }),
        ],
    );
}

fn run_click_journey(
    viewport: Option<&str>,
    state: State,
    success: &'static str,
    setup: fn(&mut Desktop),
    mut tick: impl FnMut(&mut Desktop, &mut Window, &mut App) -> Option<Result<(), String>> + 'static,
) -> Result<(), String> {
    fn finish(checked: Result<(), String>, success: &str) -> ! {
        match checked {
            Ok(()) => {
                println!("{success}");
                std::process::exit(0)
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1)
            }
        }
    }

    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let window_size = size(px(f32::from(width)), px(f32::from(height)));
    let outcome = Rc::new(RefCell::new(Err("click journey exited early".into())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        MIRROR_COMPOSER.set(true);
        shell::fix_clock(HOME_HOUR, HOME_NOW);
        cx.set_quit_mode(QuitMode::Explicit);
        let backend: Rc<dyn Application> = Rc::new(Fixture::new(state.clone()));
        let bounds = Bounds::centered(None, window_size, cx);
        let layout = std::env::temp_dir()
            .join(format!("ycoding-click-journey-{}", std::process::id()))
            .join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(scene_window(bounds), move |window, cx| {
            window.resize(window_size);
            cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                Ok(mut desktop) => {
                    desktop.appearance = presentation::Presentation {
                        theme: "dark",
                        animations: false,
                        ..Default::default()
                    };
                    desktop.companion.state.open = false;
                    desktop.apply_theme(cx);
                    setup(&mut desktop);
                    Root(Some(desktop))
                }
                Err(error) => {
                    *init.borrow_mut() = Err(error);
                    Root(None)
                }
            })
        }) {
            Ok(window) => window,
            Err(error) => finish(Err(format!("open click journey: {error}")), success),
        };
        cx.spawn(async move |cx| {
            for _ in 0..80 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if let Err(error) = cx.update_window(window.into(), |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                }) {
                    finish(Err(format!("draw click journey: {error}")), success);
                }
                let step = window.update(cx, |root, window, cx| {
                    let Some(desktop) = root.0.as_mut() else {
                        return Some(Err("click journey desktop did not initialize".into()));
                    };
                    let actual = window.viewport_size();
                    if actual != window_size {
                        return Some(Err(format!(
                            "Click journey requested {width}x{height}, got {actual:?}"
                        )));
                    }
                    tick(desktop, window, cx)
                });
                match step {
                    Ok(Some(checked)) => finish(checked, success),
                    Ok(None) => {}
                    Err(error) => finish(Err(format!("update click journey: {error}")), success),
                }
            }
            let probes = GEOMETRY.with(|geometry| {
                geometry
                    .borrow()
                    .as_ref()
                    .map(|geometry| {
                        geometry
                            .keys()
                            .filter(|name| name.contains("msg_candidate"))
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default()
            });
            finish(
                Err(format!(
                    "click journey did not finish at phase {}; probes: {probes}",
                    JOURNEY_PHASE.get()
                )),
                success,
            );
        })
        .detach();
    });
    outcome.replace(Ok(()))
}

pub fn composer_paste(viewport: Option<&str>) -> Result<(), String> {
    use objc2::{
        class, msg_send,
        runtime::{AnyObject, Bool},
    };
    let mut state = Scene::AtelierDefault.state();
    state.composer_files = Some(ui::FileSearch {
        revision: 1,
        source: ui::ModelSource::Session(SESSION_ID.into()),
        query: "shot".into(),
        read: Read::Ready(vec![slash::FileEntry {
            path: "shot.png".into(),
            directory: false,
        }]),
    });
    let mut phase = 0;
    run_click_journey(
        viewport,
        state,
        "The native composer accepted text and an image from private pasteboards.",
        |desktop| {
            MIRROR_COMPOSER.set(false);
            desktop.appearance.compact_paste = true;
            desktop.atelier_view = crate::atelier::View::Canvas;
        },
        move |desktop, window, cx| {
            let editor = &desktop.composer;
            if !editor.is_native_first_responder() {
                window.focus(&editor.focus_handle(cx), cx);
                return None;
            }
            if phase <= 1
                && let Err(error) = editor.check_composer_alignment()
            {
                return Some(Err(error));
            }
            if phase == 0 {
                let registered: Bool = unsafe {
                    let native = editor.native_window().cast::<AnyObject>();
                    let responder: *mut AnyObject = msg_send![native, firstResponder];
                    let types: *mut AnyObject = msg_send![responder, registeredDraggedTypes];
                    let kind: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c"public.file-url".as_ptr()];
                    msg_send![types, containsObject: kind]
                };
                if !registered.as_bool() {
                    return Some(Err("Native composer does not accept file drags".into()));
                }
            }
            if phase == 0 && !(editor.set_text("🧪replace!") && editor.set_selection(2, 7)) {
                return Some(Err("Cannot seed selection".into()));
            }
            if phase == 1 && (editor.text() != "🧪hi!" || editor.selection() != (4, 0)) {
                return Some(Err("Paste did not replace just the selection".into()));
            }
            if (2..=3).contains(&phase)
                && (editor.text() != "🧪hi[Image 1] !"
                    || !desktop.draft.has_images()
                    || desktop.draft.text() != editor.text())
            {
                return Some(Err("Image not retained in native draft".into()));
            }
            if phase == 2 {
                let [_, y, _, height] = probe("draft-image-0")?;
                if y + height > probe("composer-dock")?[1] {
                    return Some(Err("Thumbnail overlaps the composer card".into()));
                }
            }
            if phase == 3 && desktop.notice.is_none() {
                return Some(Err("Invalid PNG was not reported".into()));
            }
            if phase == 4 {
                let expanded = crate::paste::Expanded::new(&editor.text(), desktop.draft.pastes());
                if editor.text() != "🧪hi[Image 1] [Pasted ~3 lines]!"
                    || expanded.text != "🧪hi[Image 1] a\nb\nc!"
                {
                    return Some(Err(
                        "Multiline paste did not preserve the draft and caret".into()
                    ));
                }
                desktop.atelier_view = crate::atelier::View::Timeline;
                editor.set_selection(0, editor.text().encode_utf16().count());
            }
            if phase == 5 {
                let expanded = crate::paste::Expanded::new(&editor.text(), desktop.draft.pastes());
                if desktop.draft.has_images()
                    || probe("draft-image-0").is_none()
                    || !expanded.text.ends_with("ycoding-icon-192.png")
                {
                    return Some(Err(
                        "File URL did not replace the pasted image with a local thumbnail".into(),
                    ));
                }
                let [x, y, width, _] = probe("draft-image-0")?;
                phase += 1;
                click_at(window, cx, x + width - 10., y + 10.);
                return None;
            }
            if phase == 6
                && (!desktop.draft.text().is_empty()
                    || !editor.text().is_empty()
                    || !desktop.draft.pastes().is_empty()
                    || probe("draft-image-0").is_some())
            {
                return Some(Err(
                    "Remove left a thumbnail or pasted file in the draft".into()
                ));
            }
            if phase == 6 || phase == 8 {
                if phase == 8 {
                    if desktop.draft.text() != "@shot.png " || probe("draft-image-0").is_none() {
                        return Some(Err(
                            "Timeline file completion did not create a preview".into()
                        ));
                    }
                    desktop.set_atelier_view(crate::atelier::View::Canvas);
                }
                desktop.draft.edit("@shot".into());
                desktop.caret = 5;
                desktop.draft_sync = true;
                desktop.update_inputs();
                window.refresh();
                phase += 1;
                return None;
            }
            if phase == 7 || phase == 9 {
                let Some([x, y, width, height]) = probe("suggestion-0") else {
                    return Some(Err(format!("Missing file suggestion at phase {phase}")));
                };
                click_at(window, cx, x + width / 2., y + height / 2.);
                phase += 1;
                return None;
            }
            if phase == 10 {
                if editor.text() != "@shot.png "
                    || probe("draft-image-0").is_none()
                    || probe("composer-completion").is_some()
                {
                    return Some(Err("Board file completion did not create a preview".into()));
                }
                desktop
                    .draft
                    .edit("assets/shot.png\n/tmp/a.jpg /tmp/b.jpg".into());
                desktop.draft_sync = true;
                desktop.update_inputs();
                window.refresh();
                phase += 1;
                return None;
            }
            if phase == 11 {
                if desktop.thumbnails.len() != 3 || probe("draft-image-2").is_none() {
                    return Some(Err(
                        "Relative and adjacent file paths need separate previews".into(),
                    ));
                }
                editor.set_selection(0, editor.text().encode_utf16().count());
                let [x, y, _, h] = probe("composer-dock")?;
                let position = gpui::point(px(x + 10.), px(y + h / 2.));
                let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
                let paths = gpui::ExternalPaths(
                    [
                        root.join("../../assets/brand/ycoding-icon-192.png"),
                        root.join("Cargo.toml"),
                    ]
                    .into_iter()
                    .collect(),
                );
                defer_input(
                    window,
                    cx,
                    [
                        gpui::PlatformInput::FileDrop(gpui::FileDropEvent::Entered {
                            position,
                            paths,
                        }),
                        gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                            button: gpui::MouseButton::Left,
                            position,
                            click_count: 1,
                            ..Default::default()
                        }),
                    ],
                );
                phase += 1;
                return None;
            }
            if phase == 12 {
                let files = slash::prompt_mentions(desktop.draft.text(), desktop.draft.picks())
                    .unwrap()
                    .0;
                if files.len() != 2
                    || files[0]["name"] != "ycoding-icon-192.png"
                    || files[1]["name"] != "Cargo.toml"
                    || desktop.thumbnails.len() != 1
                    || probe("draft-image-0").is_none()
                    || desktop.draft.text().contains("shot.png")
                {
                    return Some(Err(
                        "Composer card did not accept both files at the selection".into(),
                    ));
                }
                editor.set_selection(0, editor.text().encode_utf16().count());
                let accepted: Bool = unsafe {
                    use objc2::{
                        rc::Retained,
                        runtime::{ClassBuilder, Sel},
                        sel,
                    };
                    thread_local! {
                        static BOARD: std::cell::Cell<*mut AnyObject> = const { std::cell::Cell::new(std::ptr::null_mut()) };
                    }
                    extern "C" fn pasteboard(_: &AnyObject, _: Sel) -> *mut AnyObject {
                        BOARD.get()
                    }
                    let mut info =
                        ClassBuilder::new(c"YCodingFixtureDrag", class!(NSObject)).unwrap();
                    info.add_method(
                        sel!(draggingPasteboard),
                        pasteboard as extern "C" fn(_, Sel) -> *mut AnyObject,
                    );
                    let info: Retained<AnyObject> = msg_send![info.register(), new];
                    let board: *mut AnyObject =
                        msg_send![class!(NSPasteboard), pasteboardWithUniqueName];
                    let _: isize = msg_send![board, clearContents];
                    let kind: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c"public.file-url".as_ptr()];
                    let path: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: c"file:///synthetic/two%20words.png".as_ptr()];
                    let stored: Bool = msg_send![board, setString: path, forType: kind];
                    BOARD.set(board);
                    let native = editor.native_window().cast::<AnyObject>();
                    let responder: *mut AnyObject = msg_send![native, firstResponder];
                    let dropped: Bool = msg_send![responder, performDragOperation: &*info];
                    BOARD.set(std::ptr::null_mut());
                    let _: () = msg_send![board, releaseGlobally];
                    Bool::new(stored.as_bool() && dropped.as_bool())
                };
                if !accepted.as_bool() {
                    return Some(Err("Native editor refused file drop".into()));
                }
                phase += 1;
                return None;
            }
            if phase == 13 {
                return Some(
                    if editor.text() == "@two words.png "
                        && desktop.draft.picks().len() == 1
                        && desktop.thumbnails.len() == 1
                    {
                        Ok(())
                    } else {
                        Err("Native editor did not replace the selection with one image".into())
                    },
                );
            }
            let ok: Bool = unsafe {
                let board: *mut AnyObject =
                    msg_send![class!(NSPasteboard), pasteboardWithUniqueName];
                let _: isize = msg_send![board, clearContents];
                let (kind, data) = match phase {
                    0 => (c"public.utf8-plain-text", b"hi".to_vec()),
                    1 => (c"public.png", fixture_png()),
                    2 => (c"public.png", b"bad".to_vec()),
                    3 => (c"public.utf8-plain-text", b"a\r\nb\nc".to_vec()),
                    _ => (
                        c"public.file-url",
                        url::Url::from_file_path(
                            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                                .join("../../assets/brand/ycoding-icon-192.png"),
                        )
                        .unwrap()
                        .to_string()
                        .into_bytes(),
                    ),
                };
                let kind: *mut AnyObject =
                    msg_send![class!(NSString), stringWithUTF8String: kind.as_ptr()];
                let bytes: *mut AnyObject = msg_send![class!(NSData), dataWithBytes: data.as_ptr().cast::<std::ffi::c_void>(), length: data.len()];
                let stored: Bool = msg_send![board, setData: bytes, forType: kind];
                let native = editor.native_window().cast::<AnyObject>();
                let responder: *mut AnyObject = msg_send![native, firstResponder];
                let read: Bool = msg_send![responder, readSelectionFromPasteboard: board];
                let _: () = msg_send![board, releaseGlobally];
                Bool::new(stored.as_bool() && read.as_bool())
            };
            if !ok.as_bool() {
                return Some(Err(format!(
                    "AppKit refused clipboard format in phase {phase}"
                )));
            }
            phase += 1;
            None
        },
    )
}

pub(super) fn probe(name: &str) -> Option<[f32; 4]> {
    GEOMETRY.with(|geometry| geometry.borrow().as_ref()?.get(name).copied())
}

/// Opt-in AppKit journey: clicking an event on the Timeline opens its unit in the Focus Sheet
/// and records the event as the way back.
pub fn reading_journey(viewport: Option<&str>) -> Result<(), String> {
    use crate::atelier::View;
    let mut phase = 0;
    let mut initial = None;
    run_click_journey(
        viewport,
        Scene::ReadingTimeline.state(),
        "Panels open independently; inspecting an event and returning keeps the view, selection and draft.",
        |desktop| desktop.atelier_view = View::Timeline,
        move |desktop, window, cx| {
            let draft = initial.get_or_insert_with(|| desktop.draft.text().to_owned());
            if draft != desktop.draft.text() {
                return Some(Err("panel changed the draft".into()));
            }
            let target = match phase {
                0 => {
                    if desktop.reading.left || desktop.reading.right {
                        return Some(Err("panels opened without activation".into()));
                    }
                    "reading-toggle-sessions"
                }
                1 if probe("reading-sessions").is_some() && !desktop.reading.right => {
                    "reading-toggle-changes"
                }
                2 if probe("reading-inspector").is_some()
                    && probe("reading-sessions").is_some() =>
                {
                    "reading-close-sessions"
                }
                3 if !desktop.reading.left && desktop.reading.right => {
                    let id = "atelier-event-shell:msg_atelier_reply_2:part_suite";
                    let [_, y, _, height] = probe(id)?;
                    let [_, top, _, _] = probe("atelier-timeline-stack")?;
                    let [_, bottom, _, _] = probe("composer-dock")?;
                    let center = y + height / 2.;
                    if center <= top || center >= bottom {
                        let scroll = &desktop.atelier_timeline_scroll;
                        let mut offset = scroll.offset();
                        offset.y += px((top + bottom) / 2. - center);
                        scroll.set_offset(offset);
                        window.refresh();
                        return None;
                    }
                    id
                }
                4 if desktop.reading.selection.is_some()
                    && desktop.atelier_view == View::Timeline =>
                {
                    let [_, selected, _, _] = probe("reading-selected")?;
                    let [_, event, _, _] =
                        probe("atelier-event-shell:msg_atelier_reply_2:part_suite")?;
                    if (selected - event).abs() > 3. {
                        return Some(Err(
                            "selection does not identify the activated shell event".into()
                        ));
                    }
                    "reading-open-focus"
                }
                5 if desktop.atelier_view == View::Focus
                    && desktop.atelier_return.as_ref().is_some_and(|(view, key)| {
                        *view == View::Timeline && key == "shell:msg_atelier_reply_2:part_suite"
                    }) =>
                {
                    "atelier-back"
                }
                6 if desktop.atelier_view == View::Timeline
                    && probe("reading-selected").is_some() =>
                {
                    "reading-close-right"
                }
                7 if !desktop.reading.left
                    && !desktop.reading.right
                    && desktop.atelier_view == View::Timeline =>
                {
                    return Some(Ok(()));
                }
                _ => return None,
            };
            if target.starts_with("reading-toggle")
                && probe(target).is_none()
                && !desktop.reading.menu
            {
                let [x, y, w, h] = probe("reading-panels")?;
                click_at(window, cx, x + w / 2., y + h / 2.);
                return None;
            }
            let [x, y, w, h] = probe(target)?;
            click_at(window, cx, x + w / 2., y + h / 2.);
            phase += 1;
            None
        },
    )
}

pub fn timeline_click_journey(viewport: Option<&str>) -> Result<(), String> {
    let mut collapsed = false;
    let mut reviewed = false;
    let mut clicked = false;
    run_click_journey(
        viewport,
        Scene::AtelierTimelineV2.state(),
        "A Timeline event opens its unit in the Focus Sheet and remembers the event.",
        |desktop| desktop.atelier_view = crate::atelier::View::Timeline,
        move |desktop, window, cx| {
            use crate::atelier::View;
            if !collapsed {
                JOURNEY_PHASE.set(1);
                let [x, y, width, height] = probe("close-request")?;
                click_at(window, cx, x + width / 2., y + height / 2.);
                collapsed = true;
                return None;
            }
            if !reviewed {
                JOURNEY_PHASE.set(2);
                let [left, top, width, height] = probe("atelier-event-gate:req_bundle")?;
                let [x, y, w, h] = probe("reopen-decision-dock")?;
                if probe("decision-dock").is_some()
                    || probe("timeline-gate-actions").is_some()
                    || x < left
                    || y < top
                    || x + w > left + width
                    || y + h > top + height
                    || !desktop.collapsed_decision.as_ref().is_some_and(|key| {
                        key.id == "req_bundle"
                            && key.owner_session_id == "ses_child_build"
                            && key.revision == 1
                    })
                {
                    return Some(Err("The collapsed gate must replace its editor without leaving any decision actions".into()));
                }
                click_at(window, cx, x + w / 2., y + h / 2.);
                reviewed = true;
                return None;
            }
            if !clicked
                && (desktop.atelier_view != View::Timeline
                    || probe("decision-dock").is_none()
                    || probe("timeline-gate-actions").is_none()
                    || probe("decision-dock-collapsed").is_some()
                    || !desktop.request.as_ref().is_some_and(|editor| {
                        editor.key.revision == 1
                            && editor.key.id == "req_bundle"
                            && editor.key.owner_session_id == "ses_child_build"
                    }))
            {
                return Some(Err(
                    "The pending gate must open in Timeline for its original owner".into(),
                ));
            }
            if !clicked {
                JOURNEY_PHASE.set(3);
                let [x, y, width, height] =
                    probe("atelier-event-shell:msg_atelier_reply_2:part_suite")?;
                let [_, top, _, _] = probe("atelier-timeline-stack")?;
                let [_, bottom, _, _] = probe("composer-dock")?;
                let center = y + height / 2.;
                if center <= top || center >= bottom {
                    let scroll = &desktop.atelier_timeline_scroll;
                    let mut offset = scroll.offset();
                    offset.y += px((top + bottom) / 2. - center);
                    scroll.set_offset(offset);
                    window.refresh();
                    return None;
                }
                click_at(window, cx, x + width / 2., center);
                clicked = true;
                return None;
            }
            if desktop.atelier_view != View::Focus {
                JOURNEY_PHASE.set(4);
                return None;
            }
            JOURNEY_PHASE.set(5);
            let [_, y, _, height] = probe("focus-tool-msg_atelier_reply_2-part_suite-chip")?;
            let [_, top, _, _] = probe("transcript-scroll")?;
            let [_, bottom, _, _] = probe("composer-dock")?;
            if y + height <= top || y >= bottom {
                return None;
            }
            Some(match &desktop.atelier_return {
                Some((View::Timeline, key)) if key == "shell:msg_atelier_reply_2:part_suite" => {
                    Ok(())
                }
                other => Err(format!("unexpected Focus target: {other:?}")),
            })
        },
    )
}

pub fn landing_slash_journey(viewport: Option<&str>) -> Result<(), String> {
    use objc2::{
        msg_send,
        runtime::{AnyObject, Bool},
        sel,
    };
    let mut phase = 0;
    let mut dock = None;
    let mut initial = Scene::AtelierSlashHome.state();
    initial.composer = Read::Loading;
    run_click_journey(
        viewport,
        initial,
        "Landing slash keeps the active row visible, scrolls, dismisses and inserts.",
        |desktop| {
            MIRROR_COMPOSER.set(false);
            desktop.draft.edit("/session".into());
            desktop.caret = 8;
            desktop.draft_sync = true;
            desktop.update_inputs();
        },
        move |desktop, window, cx| {
            if !desktop.composer.is_native_first_responder() {
                window.focus(&desktop.composer.focus_handle(cx), cx);
                return None;
            }
            let draft = probe("composer-dock")?;
            if phase < 6 && *dock.get_or_insert(draft) != draft {
                return Some(Err("The composer moved while navigating suggestions".into()));
            }
            if phase == 3 {
                if probe("composer-completion").is_some() || desktop.composer.text() != "/session" {
                    return Some(Err(
                        "Escape must close suggestions and keep the draft".into()
                    ));
                }
                for text in ["", "/session"] {
                    desktop.draft.edit(text.into());
                    desktop.caret = text.len();
                    desktop.draft_sync = true;
                    desktop.update_inputs();
                }
                phase += 1;
                return None;
            }
            if phase == 6 {
                if desktop.composer.text() != "rejected 🦀 draft"
                    || desktop.composer.selection() != (9, 2)
                    || desktop.notice() != Some("Synthetic rejection")
                {
                    return Some(Err(
                        "Rejected input must retain the native draft, selection and error".into(),
                    ));
                }
                desktop.composer.set_text("/dev:ch");
                desktop.composer.set_selection(7, 0);
                desktop.read_composer();
                desktop.update_inputs();
                phase += 1;
                return None;
            }
            if phase == 7 {
                let [x, y, w, h] = probe("retry-composer")?;
                if desktop.state.composer_generation != 1 || !desktop.catalog_failed() {
                    return Some(Err("Expected a failed discovery before retry".into()));
                }
                click_at(window, cx, x + w / 2., y + h / 2.);
                phase += 1;
                return None;
            }
            if phase == 8 {
                let [x, y, w, h] = probe("suggestion-0")?;
                if desktop.state.composer_generation != 2 || desktop.composer.text() != "/dev:ch" {
                    return Some(Err(
                        "Retry must preserve the draft and discover commands once".into(),
                    ));
                }
                click_at(window, cx, x + w / 2., y + h / 2.);
                phase += 1;
                return None;
            }
            if phase == 9 {
                if desktop.composer.text() != "/dev:check " {
                    return Some(Err("Retry did not insert the scoped command".into()));
                }
                desktop.composer.set_text("/goal");
                desktop.composer.set_selection(5, 0);
                desktop.read_composer();
                desktop.update_inputs();
                let native = desktop.composer.native_window().cast::<AnyObject>();
                let handled: Bool = unsafe {
                    let editor: *mut AnyObject = msg_send![native, firstResponder];
                    let delegate: *mut AnyObject = msg_send![editor, delegate];
                    msg_send![delegate,textView:editor,doCommandBySelector:sel!(insertNewline:)]
                };
                if !handled.as_bool() {
                    return Some(Err("Enter was not consumed".into()));
                }
                phase += 1;
                return None;
            }
            if phase == 10 {
                return Some(
                    if desktop.notice() == Some(ui::NEEDS_SESSION)
                        && desktop.composer.text() == "/goal"
                    {
                        Ok(())
                    } else {
                        Err("Enter must run Goal directly and keep its text on landing".into())
                    },
                );
            }
            if phase == 5 {
                if desktop.composer.text() == "/status " && probe("composer-completion").is_none() {
                    desktop.composer.set_text("rejected 🦀 draft");
                    desktop.composer.set_selection(9, 2);
                    desktop.read_composer();
                    desktop.send_draft(None);
                    desktop.update_inputs();
                    phase += 1;
                    return None;
                }
                return Some(
                    if desktop.composer.text() == "/status "
                        && probe("composer-completion").is_none()
                    {
                        Ok(())
                    } else {
                        Err("Clicking a suggestion must insert it and dismiss the menu".into())
                    },
                );
            }
            let expected = [0, 11, 9, 0, 0][phase];
            let [_, top, _, height] = probe("composer-completion")?;
            let Some([x, y, w, h]) = probe(&format!("suggestion-{expected}")) else {
                return Some(Err(format!(
                    "Selected suggestion {expected} missing at phase {phase}"
                )));
            };
            if desktop.completion.active != expected || y < top || y + h > top + height {
                return Some(Err(format!(
                    "Expected visible row {expected}, got {} at phase {phase}",
                    desktop.completion.active
                )));
            }
            match phase {
                0 | 2 => {
                    let selector = if phase == 0 {
                        sel!(moveUp:)
                    } else {
                        sel!(cancelOperation:)
                    };
                    let native = desktop.composer.native_window().cast::<AnyObject>();
                    let handled: Bool = unsafe {
                        let editor: *mut AnyObject = msg_send![native, firstResponder];
                        let delegate: *mut AnyObject = msg_send![editor, delegate];
                        msg_send![delegate, textView: editor, doCommandBySelector: selector]
                    };
                    if !handled.as_bool() {
                        return Some(Err("Native suggestion key was not consumed".into()));
                    }
                }
                1 => {
                    defer_input(
                        window,
                        cx,
                        [gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                            position: gpui::point(px(x + w / 2.), px(y + h / 2.)),
                            delta: gpui::ScrollDelta::Lines(gpui::point(0., 2.)),
                            ..Default::default()
                        })],
                    );
                }
                _ => {
                    let [left, top, width, height] = probe("suggestion-1")?;
                    click_at(window, cx, left + width / 2., top + height / 2.);
                }
            }
            phase += 1;
            None
        },
    )
}

/// Opt-in AppKit journey: clicking a starter card fills the draft and focuses the composer.
pub fn library_more_journey(viewport: Option<&str>) -> Result<(), String> {
    let mut phase = 0;
    run_click_journey(
        viewport,
        Scene::AtelierSessions.state(),
        "More shows Edit pins and Search Sessions, and both work.",
        |_| {},
        move |desktop, window, cx| {
            let click = |name: &str, window: &mut Window, cx: &mut App| {
                let [x, y, width, height] = probe(name)?;
                let [_, top, _, visible] = probe("reading-track")?;
                let (x, center) = (x + width / 2., y + height / 2.);
                if y < top || y + height > top + visible {
                    let middle = top + visible / 2.;
                    defer_input(
                        window,
                        cx,
                        [gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                            position: gpui::point(px(x), px(middle)),
                            delta: gpui::ScrollDelta::Pixels(gpui::point(
                                px(0.),
                                px(middle - center),
                            )),
                            ..Default::default()
                        })],
                    );
                    return None;
                }
                click_at(window, cx, x, center);
                Some(())
            };
            match phase {
                0 => {
                    if probe("pin-mode").is_some() || probe("search-sessions").is_some() {
                        return Some(Err("Edit pins or Search shows before More".into()));
                    }
                    click("session-library-more", window, cx)?;
                }
                1 => {
                    let (pin, search) = (probe("pin-mode")?, probe("search-sessions")?);
                    click("pin-mode", window, cx)?;
                    println!(
                        "{}",
                        serde_json::json!({"pin-mode": pin, "search-sessions": search})
                    );
                }
                2 => {
                    if !desktop.pin_mode {
                        return Some(Err("Edit pins did not start pin editing".into()));
                    }
                    probe("session-pin-ses_test")?;
                    desktop.inputs.get("sessions-search")?.set_text("carrier");
                    click("search-sessions", window, cx)?;
                }
                _ => return desktop.searched.then_some(Ok(())),
            }
            phase += 1;
            window.refresh();
            None
        },
    )
}

pub fn landing_click_journey(viewport: Option<&str>) -> Result<(), String> {
    let mut clicked = false;
    run_click_journey(
        viewport,
        Scene::AtelierHomeV2.state(),
        "A starter card fills the draft.",
        |desktop| {
            MIRROR_COMPOSER.set(false);
            desktop.draft.directory = Some("/workspace/ycoding".into());
            desktop.update_inputs();
        },
        move |desktop, window, cx| {
            if let Err(error) = desktop.composer.check_composer_alignment() {
                return Some(Err(error));
            }
            if !clicked {
                let facts = desktop.footer_facts();
                if facts.model.as_deref() != Some("Auto · fixture/Fixture model")
                    || facts.effort.as_deref() != Some("high")
                    || desktop.requested_models.as_ref() != Some(&(1, desktop.model_source()))
                {
                    return Some(Err("Missing landing model request".into()));
                }
                let [x, y, width, height] = probe("landing-suggestion-1")?;
                click_at(window, cx, x + width / 2., y + height / 2.);
                clicked = true;
                return None;
            }
            if desktop.draft.text() != "Fix the failing test" {
                return None;
            }
            desktop.atelier_view = crate::atelier::View::Canvas;
            desktop.send_draft(None);
            Some(if desktop.atelier_view == crate::atelier::View::Focus {
                Ok(())
            } else {
                Err("New chat did not enter Focus".into())
            })
        },
    )
}

pub fn first_send(viewport: Option<&str>) -> Result<(), String> {
    use crate::atelier::View;
    let mut state = Scene::AtelierPaletteCalm.state();
    if let Read::Ready(messages) = &mut state.chat.transcript {
        messages.value.clear();
    }
    state.models = Read::Unavailable;
    state.chat.outbox = Scene::AtelierSending.state().chat.outbox;
    run_click_journey(
        viewport,
        state,
        "First send keeps the selected view.",
        |desktop| desktop.atelier_view = View::Canvas,
        |desktop, window, _| {
            probe("delivery-status-msg_sending")?;
            if desktop.requested_models.as_ref()
                != Some(&(1, ui::ModelSource::Session(SESSION_ID.into())))
            {
                return Some(Err(
                    "The chat footer did not request its model catalog before opening Models"
                        .into(),
                ));
            }
            let (surface, next) = match desktop.atelier_view {
                View::Canvas => ("atelier-desk", Some(View::Timeline)),
                View::Timeline => ("atelier-timeline-stack", Some(View::Focus)),
                View::Focus => ("focus-prompt-text", None),
            };
            if probe(surface).is_none() {
                return Some(Err(format!("First send lost {surface}")));
            }
            if let Some(next) = next {
                desktop.set_atelier_view(next);
                window.refresh();
                return None;
            }
            Some(Ok(()))
        },
    )
}

const REFUSED_PROVIDER: &str = "refused";
const REFUSED_MODEL: &str =
    "Target model is unavailable. Refresh the model catalog and select an available model.";

pub fn custom_model_journey(viewport: Option<&str>) -> Result<(), String> {
    const EMPTY: &str = "Enter the provider ID and the model ID.";
    let mut phase = 0;
    run_click_journey(
        viewport,
        Scene::AtelierModel.state(),
        "A typed provider and model ID reaches the Session as entered, and a refusal says why.",
        |desktop| {
            MIRROR_COMPOSER.set(false);
            desktop.atelier_view = crate::atelier::View::Canvas;
            let _ = desktop.sender.try_send(Action::CustomModel(false));
        },
        move |desktop, window, cx| {
            let apply = |window: &mut Window, cx: &mut App| {
                let [x, y, width, height] = probe("custom-model-apply")?;
                click_at(window, cx, x + width / 2., y + height / 2.);
                Some(())
            };
            match phase {
                0 => apply(window, cx)?,
                1 => {
                    if desktop.notice() != Some(EMPTY) {
                        return None;
                    }
                    if !desktop.custom_model || !desktop.state.model_changes.is_empty() {
                        return Some(Err("An empty entry closed the form or was sent".into()));
                    }
                    desktop
                        .inputs
                        .get("custom-model-provider")?
                        .set_text(REFUSED_PROVIDER);
                    desktop
                        .inputs
                        .get("custom-model-id")?
                        .set_text("  acme/code-9 ");
                    apply(window, cx)?;
                }
                _ => {
                    let change = desktop.state.model_changes.get(SESSION_ID)?;
                    if desktop.pane != Pane::Transcript {
                        return None;
                    }
                    let entered = ui::ModelChoice {
                        identity: ui::ModelIdentity {
                            id: "acme/code-9".into(),
                            provider_id: REFUSED_PROVIDER.into(),
                        },
                        profile: None,
                        variant: None,
                    };
                    if change.choice.as_ref() != Some(&entered) {
                        return Some(Err(format!("Sent {:?}", change.choice)));
                    }
                    let footer = desktop.footer_facts().model.unwrap_or_default();
                    return Some(
                        if desktop.notice() == Some(REFUSED_MODEL)
                            && footer.starts_with("Not applied · Retry:")
                        {
                            Ok(())
                        } else {
                            Err(format!(
                                "The refusal shows {:?} and {footer:?}",
                                desktop.notice()
                            ))
                        },
                    );
                }
            }
            phase += 1;
            window.refresh();
            None
        },
    )
}

pub fn model_apply(viewport: Option<&str>) -> Result<(), String> {
    let mut clicked = false;
    run_click_journey(
        viewport,
        Scene::AtelierModel.state(),
        "Switch model returns to the composer.",
        |desktop| {
            MIRROR_COMPOSER.set(false);
            desktop.atelier_view = crate::atelier::View::Canvas;
            desktop.pane = Pane::Models;
            if let Read::Ready(catalog) = &desktop.state.models {
                desktop.select_model(catalog.value.current.clone().unwrap());
            }
        },
        move |desktop, window, cx| {
            if !clicked {
                let [x, y, width, height] = probe("apply-model")?;
                clicked = true;
                click_at(window, cx, x + width / 2., y + height / 2.);
                return None;
            }
            (desktop.pane == Pane::Transcript
                && desktop.composer.is_native_first_responder()
                && probe("atelier-desk").is_some()
                && desktop
                    .footer_facts()
                    .model
                    .is_some_and(|model| model.starts_with("Applying:"))
                && probe("composer-model").is_some())
            .then_some(Ok(()))
        },
    )
}

pub fn decision_feedback(viewport: Option<&str>) -> Result<(), String> {
    let mut sent = false;
    run_click_journey(
        viewport,
        gates_state(),
        "Pending decision suppresses repeated activation.",
        |desktop| desktop.atelier_view = crate::atelier::View::Focus,
        move |desktop, window, cx| {
            if !sent {
                let [x, y, w, h] = probe("Deny")?;
                let [_, bottom, _, _] = probe("composer-dock")?;
                if y + h > bottom {
                    desktop.transcript_ui.scroll().scroll_to_bottom();
                    window.refresh();
                    return None;
                }
                sent = true;
                for _ in 0..2 {
                    click_at(window, cx, x + w / 2., y + h / 2.);
                }
                return None;
            }
            probe("decision-feedback")?;
            Some(
                if desktop
                    .request
                    .as_ref()
                    .and_then(|request| request.review_status.as_deref())
                    == Some("Submitting decision…")
                    && desktop.sent_child_answers.len() == 1
                    && probe("Deny").is_none()
                {
                    Ok(())
                } else {
                    Err(
                        "Expected one pending decision without an acceptance or a second action"
                            .into(),
                    )
                },
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::Scene;
    use crate::atelier::View;

    #[test]
    fn the_lens_default_scenes_open_the_same_answer_in_focus_board_and_timeline() {
        let parse = |name: &str| Scene::parse(name).unwrap();
        assert!(matches!(
            parse("atelier-intelligent-lens").atelier(),
            Some(Some(View::Focus))
        ));
        assert!(matches!(
            parse("atelier-intelligent-lens-board").atelier(),
            Some(Some(View::Canvas))
        ));
        assert!(matches!(
            parse("atelier-intelligent-lens-timeline").atelier(),
            Some(Some(View::Timeline))
        ));
    }
}
