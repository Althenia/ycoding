mod engineering;
mod idle;
mod visuals;

pub(super) use engineering::EngineeringAction;

use super::*;
use crate::{
    meeting::{
        CaptureChoice, CaptureState, Command, Control, Join, Language, Mode as Participation,
        Preferences, Request, Room, Setup, SourceKind, View, label, meet_url, reviewable,
    },
    presentation::ShellPalette,
};
use gpui::{FontWeight, Stateful};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Instant,
};

fn meeting_preferences_path(layout_path: &Path) -> PathBuf {
    layout_path.with_file_name("meeting.json")
}

type CachedPrefs = (Preferences, Option<String>);

fn preferences_cache() -> &'static Mutex<HashMap<PathBuf, CachedPrefs>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedPrefs>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_cached_preferences(path: &Path) -> CachedPrefs {
    if let Ok(guard) = preferences_cache().lock()
        && let Some(entry) = guard.get(path)
    {
        return entry.clone();
    }
    let loaded = match Preferences::load(path) {
        Ok(prefs) => (prefs, None),
        Err(notice) => (Preferences::default(), Some(notice.to_owned())),
    };
    if let Ok(mut guard) = preferences_cache().lock() {
        guard.insert(path.to_path_buf(), loaded.clone());
    }
    loaded
}

fn store_cached_preferences(path: &Path, entry: CachedPrefs) {
    if let Ok(mut guard) = preferences_cache().lock() {
        guard.insert(path.to_path_buf(), entry);
    }
}

fn save_meeting_preferences(path: &Path, prefs: &Preferences) -> Option<String> {
    prefs.save(path).err().map(str::to_owned)
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Screen {
    Home,
    #[default]
    Live,
    Paused,
    Ask,
    Recap,
    Sources,
    Disconnected,
    Translation,
    Empty,
}

fn next_read(room: Option<&Room>) -> Command {
    if room.is_some_and(|room| room.active() && !room.capture()) {
        Command::Refresh
    } else {
        Command::Reload
    }
}

fn read_interval(room: Option<&Room>) -> Duration {
    Duration::from_secs(if room.is_some_and(|r| r.active() || r.offered()) {
        1
    } else {
        3
    })
}

impl Screen {
    pub(super) fn from_id(id: usize) -> Option<Self> {
        match id {
            23 => Some(Self::Home),
            24 => Some(Self::Live),
            25 => Some(Self::Paused),
            26 => Some(Self::Ask),
            27 => Some(Self::Recap),
            42 => Some(Self::Sources),
            47 => Some(Self::Disconnected),
            113 => Some(Self::Translation),
            114 => Some(Self::Empty),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Home => "Meeting home",
            Self::Live => "Live transcript",
            Self::Paused => "Pause & resume",
            Self::Ask => "Ask about meeting",
            Self::Recap => "Recap & actions",
            Self::Sources => "Meeting sources",
            Self::Disconnected => "Disconnected audio",
            Self::Translation => "Meeting translation",
            Self::Empty => "Meeting without speech",
        }
    }

    fn tab(self) -> Tab {
        match self {
            Self::Home | Self::Live | Self::Paused | Self::Disconnected | Self::Empty => {
                Tab::Transcript
            }
            Self::Ask | Self::Recap => Tab::Notes,
            Self::Sources => Tab::Settings,
            Self::Translation => Tab::Translation,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Tab {
    #[default]
    Transcript,
    Notes,
    Translation,
    Voice,
    Settings,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum TranslationMode {
    Original,
    Translation,
    #[default]
    Both,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum RecapTab {
    #[default]
    Transcript,
    Bookmarks,
}

#[derive(Clone)]
pub(super) enum Action {
    Engineering(EngineeringAction),
    ScopedEngineering(EngineeringAction, Arc<engineering::Scope>),
    Mode(Participation),
    Speaking,
    Transcript,
    Notes,
    Translation,
    Voice,
    Settings,
    OpenScreen(usize),
    SelectSegment(String),
    JumpToSegment(String),
    ToggleBookmark(String),
    RecapTab(RecapTab),
    ToggleSourcePicker,
    ToggleLinkEditor,
    ToggleExportMenu,
    ToggleTranscriptSearch,
    RenameEditor(bool),
    ToggleBookmarksOnly,
    JumpToLive,
    StartRecording,
    CopySummary,
    CopyTranscript,
    SubmitAsk,
    Close,
    Source(SourceKind),
    ToggleMic,
    Language(Language),
    ToggleFollow,
    ResetSettings,
    TranslationMode(TranslationMode),
    ListRecent,
    OpenRecent(crate::meeting::Recent),
    RenameRecent(String),
    Review,
    Cancel,
    Submit(Box<Request>),
}

#[derive(Default)]
struct RecordingClock {
    elapsed: Duration,
    since: Option<Instant>,
}

impl RecordingClock {
    fn elapsed(&self, now: Instant) -> Duration {
        self.elapsed
            + self
                .since
                .map_or(Duration::ZERO, |start| now.saturating_duration_since(start))
    }

    fn update(&mut self, recording: bool, now: Instant) {
        self.elapsed = self.elapsed(now);
        self.since = recording.then_some(now);
    }
}

pub(super) struct Panel {
    engineering: engineering::Reader,
    clock: RecordingClock,
    before_gap: Option<String>,
    pub directory: Option<String>,
    mode: Participation,
    speaking: bool,
    screen: Screen,
    tab: Tab,
    translation_mode: TranslationMode,
    recap_tab: RecapTab,
    bookmarks: HashSet<String>,
    source_picker_open: bool,
    link_editor_open: bool,
    export_menu_open: bool,
    transcript_search_open: bool,
    rename_open: bool,
    bookmarks_only: bool,
    ask_query: String,
    ask_notice: Option<String>,
    copy_notice: Option<String>,
    start_notice: Option<String>,
    selected_segment: Option<String>,
    pub review: Option<Box<Request>>,
    cancel_focus: Option<FocusHandle>,
    details: ScrollHandle,
    voice: ScrollHandle,
    loaded: Option<(String, u64)>,
    pending_recent: Option<crate::meeting::Recent>,
    poll: Instant,
    refresh_recap: bool,
    transcript: ScrollHandle,
    notes: ScrollHandle,
}

impl Panel {
    fn start_recording(&self, link: &str, prefs: &Preferences) -> Result<Command, &'static str> {
        let link = if self.link_editor_open { link } else { "" };
        Command::from_home(link, prefs, self.mode, self.speaking)
    }

    fn follow_meeting(&mut self, page: Screen) {
        if matches!(
            self.screen,
            Screen::Translation | Screen::Sources | Screen::Ask
        ) {
            return;
        }
        self.screen = page;
        self.tab = page.tab();
    }

    pub(super) fn new(directory: Option<String>) -> Self {
        Self {
            engineering: engineering::Reader::default(),
            clock: RecordingClock::default(),
            before_gap: None,
            directory,
            mode: Participation::default(),
            speaking: false,
            screen: Screen::default(),
            tab: Tab::Transcript,
            translation_mode: TranslationMode::default(),
            recap_tab: RecapTab::default(),
            bookmarks: HashSet::new(),
            source_picker_open: false,
            link_editor_open: false,
            export_menu_open: false,
            transcript_search_open: false,
            rename_open: false,
            bookmarks_only: false,
            ask_query: String::new(),
            ask_notice: None,
            copy_notice: None,
            start_notice: None,
            selected_segment: None,
            review: None,
            cancel_focus: None,
            details: ScrollHandle::new(),
            voice: ScrollHandle::new(),
            loaded: None,
            pending_recent: None,
            poll: Instant::now(),
            refresh_recap: false,
            transcript: ScrollHandle::new(),
            notes: ScrollHandle::new(),
        }
    }
}

pub(super) fn meeting_location(state: &State, draft: &DraftEditor) -> Option<String> {
    if state.chat.selected_session.is_some() {
        return selected_directory(state).map(str::to_owned);
    }
    draft.directory.clone().or_else(|| {
        state.connection.revision().and_then(|rev| {
            view::visible(&state.chat.directories, Some(rev))
                .and_then(|rows| rows.first().map(|row| row.path.clone()))
        })
    })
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

fn spoken_caption(text: &'static str, palette: ShellPalette) -> Div {
    shell::mono()
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(rgb(palette.secondary_ink))
        .child(crate::gpui_view::spoken(Role::Label, text, text))
}

fn capture_status(room: &Room, audio: bool) -> &'static str {
    if room.disconnected() {
        return "Audio disconnected";
    }
    if room.paused() {
        return "Paused";
    }
    match (room.phase.as_str(), room.capture_state) {
        ("ready", Some(CaptureState::Pending)) => "Awaiting host consent",
        ("ready", Some(CaptureState::Denied)) => "Sharing declined",
        ("ready", Some(CaptureState::Unavailable)) => "Audio unavailable",
        ("ready", None) => "Press Start on the capture page",
        ("listening", Some(CaptureState::Flowing)) if audio => "Live · listening",
        ("listening", _) => "Waiting for audio",
        ("leaving", _) => "Stopping…",
        _ => "Audio not verified",
    }
}

fn primary_action(room: &Room) -> Option<(&'static str, &'static str, Control)> {
    if room.offered() {
        if room.capture_state == Some(CaptureState::Pending) {
            return Some((
                "consent",
                "Open consent",
                Control::Capture(room.capture_choice()?),
            ));
        }
        return Some(("retry", "Retry", Control::Retry));
    }
    if room.disconnected() {
        return room.capture().then_some(("retry", "Retry", Control::Retry));
    }
    if room.paused() {
        Some(("resume", "Resume", Control::Resume))
    } else {
        Some(("pause", "Pause", Control::Pause))
    }
}

fn status(
    room: Option<&Room>,
    audio: bool,
    current: bool,
    palette: ShellPalette,
    motion: bool,
) -> Stateful<Div> {
    let (text, ink, active) = match room {
        Some(_) if !current => ("Last known · verifying", palette.warning_ink, false),
        Some(r) if r.capture() && !r.terminal() => {
            let alert = r.disconnected()
                || r.paused()
                || matches!(
                    r.capture_state,
                    Some(CaptureState::Denied | CaptureState::Unavailable)
                );
            let ink = if audio {
                palette.success_ink
            } else if alert {
                palette.warning_ink
            } else {
                palette.secondary_ink
            };
            (capture_status(r, audio), ink, audio)
        }
        Some(r) if r.disconnected() => ("Reconnecting", palette.warning_ink, false),
        Some(r) if r.paused() => ("Paused", palette.warning_ink, false),
        Some(r) if r.phase == "listening" && r.speaking => ("Speaking", palette.current_ink, true),
        Some(r) => match r.phase.as_str() {
            "ready" => ("Ready to join", palette.secondary_ink, false),
            "joining" => ("Joining", palette.current_ink, false),
            "waiting" => ("Waiting for admission", palette.warning_ink, false),
            "listening" if audio => ("Live · listening", palette.success_ink, true),
            "listening" => ("Waiting for audio", palette.secondary_ink, false),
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
    fn action(
        &self,
        id: &str,
        text: &str,
        action: Action,
        selected: Option<bool>,
    ) -> Stateful<Div> {
        let tx = self.tx.clone();
        gpui_view::action_button(
            format!("meeting-{id}"),
            text.into(),
            text.into(),
            selected,
            Rc::new(move || {
                let _ = tx.try_send(super::Action::Meeting(action.clone()));
            }),
        )
    }

    fn button(
        &self,
        id: &str,
        text: &str,
        action: Action,
        enabled: bool,
        selected: Option<bool>,
    ) -> Stateful<Div> {
        if !enabled {
            return gpui_view::disabled_button(format!("meeting-{id}"), text, text.into())
                .flex()
                .items_center()
                .min_h(px(presentation::tokens::CONTROL_SMALL))
                .py_0()
                .border_1()
                .border_color(gpui::transparent_black())
                .text_size(px(presentation::tokens::BODY.size))
                .line_height(px(16.));
        }
        shell::text_action(self.action(id, text, action, selected), self.palette)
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

    fn primary(&self, state: &State, room: &Room, prefix: &str) -> Option<Stateful<Div>> {
        let (id, label, action) = primary_action(room)?;
        let view = &state.meeting;
        Some(self.submit(
            &format!("{prefix}{id}"),
            label,
            request(state, &view.directory, Command::Control(action)),
            view.current(state.connection.revision())
                && !view.directory.is_empty()
                && room.permits(action),
        ))
    }

    fn capture_options(&self, state: &State, room: &Room) -> Div {
        let mut body = column()
            .gap_1()
            .child(spoken_caption("THIS MEETING", self.palette))
            .child(idle::meeting_words(format!(
                "Selected: {}",
                room.capture_label()
            )));
        let Some(choice) = room.capture_choice() else {
            return body;
        };
        let switch = |id: &str, text: &str, choice: CaptureChoice| {
            let action = Control::Capture(choice);
            self.submit(
                id,
                text,
                request(state, &state.meeting.directory, Command::Control(action)),
                state.meeting.current(state.connection.revision()) && room.permits(action),
            )
        };
        let source = match choice.source {
            SourceKind::MeetTab => SourceKind::SystemAudio,
            SourceKind::SystemAudio => SourceKind::MeetTab,
        };
        body = body.child(
            row()
                .child(switch(
                    "switch-source",
                    &format!("Switch to {}", source.label()),
                    CaptureChoice { source, ..choice },
                ))
                .child(switch(
                    "switch-mic",
                    if choice.include_mic {
                        "Turn mic off"
                    } else {
                        "Include mic"
                    },
                    CaptureChoice {
                        include_mic: !choice.include_mic,
                        ..choice
                    },
                )),
        );
        body.child(spoken_caption(
            "Changing audio asks for consent again on the runtime computer.",
            self.palette,
        ))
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
                enabled
                    && live.is_none_or(|state| {
                        engineering::speech_issue(
                            &state.meeting,
                            &Command::Control(Control::Mode(mode)),
                        )
                        .is_none()
                    }),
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
        prefs: Option<&Preferences>,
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
            source: prefs.map(|p| p.source),
            include_mic: prefs.map(|p| p.include_mic),
        };
        let command = match setup {
            Some(setup) => Command::Start(Box::new(setup), Some(join)),
            None => Command::Join(join),
        };
        let available = available && engineering::speech_issue(view, &command).is_none();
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
    pub(super) fn sync_meeting(&mut self, next: &State, window: &mut Window, cx: &mut App) {
        self.finish_preview_exit(next);
        let Some(panel) = &mut self.meeting else {
            return;
        };
        let previous = &self.state.meeting;
        let view = &next.meeting;
        panel.sync_engineering(previous, view, &mut self.inputs, window, cx);
        panel.sync_preview(next, window, cx);
        if self.state.connection.revision() != next.connection.revision()
            || view.id() != previous.id()
        {
            panel.review = None;
            panel.speaking = false;
            self.inputs.remove("meeting-speech");
        }
        if previous.id() != view.id() {
            if view.room.is_none() {
                panel.mode = Participation::default();
                self.inputs.retain(|k, _| {
                    !k.starts_with("meeting-")
                        || k.starts_with("meeting-engineering-")
                        || k == "meeting-recent-search"
                });
            } else {
                panel.follow_meeting(Screen::Live);
            }
            panel.refresh_recap = false;
            panel.clock = RecordingClock::default();
            panel.before_gap = None;
            panel.bookmarks.clear();
            panel.recap_tab = RecapTab::default();
            self.inputs.remove("meeting-home-url-input");
            self.inputs.remove("meeting-ask-input");
            self.inputs.remove("meeting-notes-ask-input");
            panel.ask_query.clear();
            panel.ask_notice = None;
            panel.copy_notice = None;
            panel.transcript_search_open = false;
            panel.source_picker_open = false;
            panel.selected_segment = None;
            panel.transcript = ScrollHandle::new();
            panel.notes = ScrollHandle::new();
            self.atelier_view = crate::atelier::View::Focus;
        }
        if view
            .room
            .as_ref()
            .is_some_and(|room| room.paused() || room.disconnected() || room.offered())
            && let Some(last) = view.notes.as_ref().and_then(|notes| notes.segments.last())
        {
            panel.before_gap = Some(last.id.clone());
        }
        panel.clock.update(
            view.current(next.connection.revision())
                && view.room.as_ref().is_some_and(|room| {
                    room.has_audio(view.notes.as_deref(), panel.before_gap.as_deref())
                }),
            Instant::now(),
        );
        if view.room.as_ref().is_some_and(Room::terminal)
            && (previous.id() != view.id() || !previous.room.as_ref().is_some_and(Room::terminal))
        {
            self.inputs.remove("meeting-speech");
            panel.follow_meeting(Screen::Recap);
            panel.refresh_recap = true;
        }
        if previous.room.is_some() && view.room.is_none() && !panel.engineering_open() {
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
        let (prefs, _) = load_cached_preferences(&meeting_preferences_path(&self.layout_path));
        anchor_transcript_with_follow(&panel.transcript, previous, view, prefs.follow_live);
    }

    pub(super) fn meeting_delay(&self) -> Option<Duration> {
        let panel = self.meeting.as_ref()?;
        let view = &self.state.meeting;
        if view.busy
            || view.reading
            || self.state.connection.revision().is_none()
            || !(panel.refresh_recap
                || panel.loaded.is_some()
                || view.room.as_ref().is_some_and(Room::active))
        {
            return None;
        }
        if (view.engineering.reload.is_some() || panel.pending_recent.is_some())
            && panel.engineering.queued.is_none()
            && !panel.engineering.read_failed
            && view.current(self.state.connection.revision())
            && panel.directory.as_ref() == Some(&view.directory)
        {
            return Some(Duration::ZERO);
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
        if panel.directory.is_none() && self.main_window.is_none() {
            panel.directory = meeting_location(&self.state, &self.draft);
        }
        let Some(directory) = panel.directory.clone() else {
            return;
        };
        let key = (directory.clone(), revision);
        let command = if panel.loaded.as_ref() != Some(&key) {
            panel.loaded = Some(key);
            if view.room.as_ref().is_some_and(Room::capture) {
                Command::Reload
            } else {
                Command::Load
            }
        } else if view.directory == directory
            && view.current(Some(revision))
            && let Some(item) = panel.pending_recent.take()
        {
            Command::OpenRecent(item)
        } else if view.directory == directory
            && view.current(Some(revision))
            && let Some(command) = panel.engineering.load(
                &view.engineering,
                matches!(panel.screen, Screen::Home | Screen::Sources),
            )
        {
            command
        } else if panel.refresh_recap && view.room.as_ref().is_some_and(Room::terminal) {
            panel.refresh_recap = false;
            next_read(view.room.as_ref())
        } else if Instant::now() >= panel.poll {
            next_read(view.room.as_ref())
        } else {
            return;
        };
        panel.poll = Instant::now() + read_interval(view.room.as_ref());
        let page = matches!(command, Command::Page(_));
        if !self.write(Intent::Meeting(Box::new(request(
            &self.state,
            &directory,
            command,
        )))) && page
            && let Some(panel) = self.meeting.as_mut()
        {
            panel
                .engineering
                .read_refused(self.state.meeting.engineering.reload.is_some());
        }
    }

    pub(super) fn poll_quick_recents(&mut self) {
        if self.quick_panel != Some(super::shell::quick_panel::Kind::Sessions) {
            self.quick_recents = None;
            return;
        }
        let view = &self.state.meeting;
        let (Some(revision), Some(directory)) = (
            self.state.connection.revision(),
            meeting_location(&self.state, &self.draft),
        ) else {
            return;
        };
        if view.reading || view.busy {
            return;
        }
        let key = (directory, revision);
        if self.quick_recents.as_ref() == Some(&key) {
            return;
        }
        let command = Command::ListRecent(String::new());
        if self.write(Intent::Meeting(Box::new(request(
            &self.state,
            &key.0,
            command,
        )))) {
            self.quick_recents = Some(key);
        }
    }

    fn launch_meeting(
        &mut self,
        id: usize,
        recent: Option<crate::meeting::Recent>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let directory = meeting_location(&self.state, &self.draft);
        let review = self.screen_index.review_at == Some(id);
        if let Some(handle) = self.meeting_window
            && handle
                .update(cx, |root, window, cx| {
                    if let Some(desktop) = &mut root.0 {
                        desktop.show_meeting(
                            id,
                            directory.as_deref(),
                            recent.clone(),
                            review,
                            window,
                            cx,
                        );
                        if !offscreen_fixture(cx) {
                            activate_interactive_window(window, cx);
                        }
                        cx.notify();
                    }
                })
                .is_ok()
        {
            return;
        }
        self.meeting_window = None;
        let Some(application) = self.application.meeting_window() else {
            self.notice = Some("Private Meeting window unavailable.".into());
            return;
        };
        let parent = window.window_handle().downcast::<Root>();
        let layout = self.layout_path.clone();
        let (bounds, display_id) =
            workbench::window_options(&layout, "meeting", crate::workbench::DEFAULT_WINDOW, cx);
        let mut failure = None;
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                display_id,
                window_min_size: Some(workbench::minimum_window()),
                show: !offscreen_fixture(cx),
                focus: !offscreen_fixture(cx),
                titlebar: Some(TitlebarOptions {
                    title: Some("YCoding Meeting".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    let snapshot = application.snapshot();
                    let bound = snapshot
                        .meeting
                        .room
                        .as_ref()
                        .filter(|room| !room.terminal())
                        .map(|_| snapshot.meeting.directory.clone())
                        .or_else(|| directory.clone());
                    match Desktop::new_window(
                        application,
                        layout,
                        Some(Panel::new(bound)),
                        window,
                        cx,
                    ) {
                        Ok(mut desktop) => {
                            desktop.main_window = parent;
                            desktop.show_meeting(
                                id,
                                directory.as_deref(),
                                recent,
                                review,
                                window,
                                cx,
                            );
                            Root(Some(desktop))
                        }
                        Err(error) => {
                            failure = Some(error);
                            Root(None)
                        }
                    }
                })
            },
        );
        match opened {
            Ok(handle) => {
                if let Some(error) = failure {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                    self.notice = Some(error);
                    return;
                }
                self.meeting_window = Some(handle);
            }
            Err(error) => self.notice = Some(format!("Could not open Meeting: {error}")),
        }
    }

    fn show_meeting(
        &mut self,
        id: usize,
        directory: Option<&str>,
        recent: Option<crate::meeting::Recent>,
        review: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(screen) = Screen::from_id(id) else {
            return;
        };
        let Some(panel) = self.meeting.as_mut() else {
            return;
        };
        if panel.directory.is_none() {
            panel.directory = directory.map(str::to_owned);
        }
        if panel.directory.as_deref() != directory && directory.is_some() {
            self.notice = Some("Meeting is open in another workspace. Close that window before switching workspaces.".into());
            return;
        }
        if panel.review.is_some() {
            self.notice = Some("Finish reviewing speech before changing the meeting view.".into());
            return;
        }
        if panel.engineering_open() && recent.is_none() && screen == Screen::Home && !review {
            return;
        }
        if panel.engineering_open() {
            self.dismiss_meeting_preview(window, cx);
        }
        let Some(panel) = self.meeting.as_mut() else {
            return;
        };
        if panel.engineering_open() {
            self.inputs
                .retain(|key, _| !key.starts_with("meeting-engineering-"));
            panel.engineering.reset();
        }
        if matches!(screen, Screen::Home | Screen::Sources)
            && self.state.meeting.engineering.history.is_none()
        {
            panel.engineering.recheck = true;
        }
        panel.screen = screen;
        panel.source_picker_open = screen == Screen::Sources;
        panel.tab = screen.tab();
        panel.pending_recent = recent;
        self.screen_index.review_at = review.then_some(id);
        self.poll_meeting();
    }

    pub(super) fn open_meeting_screen(&mut self, id: usize, window: &mut Window, cx: &mut App) {
        if let Some(panel) = self.meeting.as_ref() {
            let directory = panel.directory.clone();
            self.show_meeting(
                id,
                directory.as_deref(),
                None,
                self.screen_index.review_at.is_some(),
                window,
                cx,
            );
            return;
        }
        self.launch_meeting(id, None, window, cx);
    }

    pub(super) fn meeting_action(&mut self, action: Action, window: &mut Window, cx: &mut App) {
        match action {
            Action::ListRecent if self.state.meeting.engineering.enabled => {
                self.engineering_action(EngineeringAction::Search, None, window, cx);
                return;
            }
            Action::Engineering(event) => {
                self.engineering_action(event, None, window, cx);
                return;
            }
            Action::ScopedEngineering(event, scope) => {
                self.engineering_action(event, Some(&scope), window, cx);
                return;
            }
            Action::OpenScreen(id) => {
                self.open_meeting_screen(id, window, cx);
                return;
            }
            Action::Close => {
                self.dismiss_meeting_preview(window, cx);
                if let Some(main) = self.main_window
                    && main
                        .update(cx, |_, window, cx| {
                            if !offscreen_fixture(cx) {
                                activate_interactive_window(window, cx);
                            }
                        })
                        .is_ok()
                {
                    return;
                }
                window.remove_window();
                return;
            }
            Action::OpenRecent(ref item) if self.meeting.is_none() => {
                let history = &self.state.meeting;
                if !history.current(self.state.connection.revision())
                    || meeting_location(&self.state, &self.draft).as_ref()
                        != Some(&history.directory)
                    || !history.recents.contains(item)
                {
                    return;
                }
                self.launch_meeting(27, Some(item.clone()), window, cx);
                return;
            }
            _ => {}
        }
        let prefs_path = meeting_preferences_path(&self.layout_path);
        let is_pref_action = matches!(
            action,
            Action::Source(_)
                | Action::ToggleMic
                | Action::Language(_)
                | Action::ToggleFollow
                | Action::ResetSettings
        );
        if is_pref_action {
            let (mut prefs, _) = load_cached_preferences(&prefs_path);
            match action {
                Action::Source(source) => {
                    prefs.source = source;
                    if let Some(panel) = self.meeting.as_mut() {
                        panel.source_picker_open = false;
                    }
                }
                Action::ToggleMic => prefs.include_mic = !prefs.include_mic,
                Action::Language(language) => prefs.language = language,
                Action::ToggleFollow => prefs.follow_live = !prefs.follow_live,
                Action::ResetSettings => prefs = Preferences::default(),
                _ => {}
            }
            let notice = save_meeting_preferences(&prefs_path, &prefs);
            store_cached_preferences(&prefs_path, (prefs, notice));
            return;
        }
        let Some(mut panel) = self.meeting.take() else {
            return;
        };
        let state = self.state.clone();
        let view = &state.meeting;
        match action {
            Action::Speaking => {
                panel.start_notice = None;
                panel.speaking = !panel.speaking;
            }
            Action::Mode(mode) => {
                panel.start_notice = None;
                panel.mode = mode;
            }
            Action::Transcript => {
                panel.tab = Tab::Transcript;
                if view.room.as_ref().is_none_or(Room::terminal) && view.selected_recent.is_some() {
                    panel.screen = Screen::Recap;
                    panel.tab = Tab::Notes;
                    panel.recap_tab = RecapTab::Transcript;
                } else if !matches!(
                    panel.screen,
                    Screen::Paused | Screen::Disconnected | Screen::Empty
                ) {
                    panel.screen = Screen::Live;
                }
                panel.review = None;
            }
            Action::Notes => {
                panel.tab = Tab::Notes;
                if !matches!(panel.screen, Screen::Ask | Screen::Recap) {
                    panel.screen = Screen::Recap;
                }
                panel.review = None;
            }
            Action::Translation => {
                panel.tab = Tab::Translation;
                panel.screen = Screen::Translation;
                panel.review = None;
            }
            Action::Voice => {
                if view
                    .room
                    .as_ref()
                    .is_some_and(|room| room.active() && !room.capture())
                {
                    panel.tab = Tab::Voice;
                }
            }
            Action::Settings => {
                panel.tab = Tab::Settings;
                panel.screen = Screen::Sources;
                panel.review = None;
            }
            Action::SelectSegment(id) => {
                panel.selected_segment = Some(id);
            }
            Action::JumpToSegment(id) => {
                if let Some(index) = displayed_notes(view)
                    .and_then(|notes| notes.segments.iter().position(|seg| seg.id == id))
                {
                    panel.selected_segment = Some(id);
                    self.inputs.remove("meeting-transcript-search");
                    panel.transcript_search_open = false;
                    panel.bookmarks_only = false;
                    panel.recap_tab = RecapTab::Transcript;
                    panel.review = None;
                    if view.room.as_ref().is_some_and(Room::active) {
                        panel.tab = Tab::Transcript;
                        panel.screen = Screen::Live;
                        panel.transcript.scroll_to_item(index);
                    } else {
                        panel.screen = Screen::Recap;
                        panel.tab = Tab::Notes;
                        panel.notes.scroll_to_item(index);
                    }
                }
            }
            Action::ToggleBookmark(id) => {
                if !panel.bookmarks.insert(id.clone()) {
                    panel.bookmarks.remove(&id);
                }
            }
            Action::RecapTab(tab) => {
                panel.recap_tab = tab;
            }
            Action::ToggleSourcePicker => {
                panel.source_picker_open = !panel.source_picker_open;
            }
            Action::ToggleLinkEditor => {
                panel.link_editor_open = !panel.link_editor_open;
                panel.start_notice = None;
            }
            Action::ToggleExportMenu => {
                panel.export_menu_open = !panel.export_menu_open;
            }
            Action::ToggleTranscriptSearch => {
                panel.transcript_search_open = !panel.transcript_search_open;
            }
            Action::ToggleBookmarksOnly => {
                panel.bookmarks_only = !panel.bookmarks_only;
            }
            Action::JumpToLive => {
                panel.transcript.scroll_to_bottom();
                panel.selected_segment = None;
            }
            Action::StartRecording => {
                if view.room.as_ref().is_some_and(|room| !room.terminal()) || view.busy {
                    self.meeting = Some(panel);
                    return;
                }
                let Some(directory) = panel
                    .directory
                    .clone()
                    .or_else(|| meeting_location(&state, &self.draft))
                else {
                    panel.start_notice =
                        Some("Select a workspace location before starting a meeting.".to_owned());
                    self.meeting = Some(panel);
                    return;
                };
                if state.connection.revision().is_none() {
                    panel.start_notice =
                        Some("Connect to a runtime before starting a meeting.".to_owned());
                    self.meeting = Some(panel);
                    return;
                }
                if !self.meeting_ready() {
                    panel.start_notice = Some(self.meeting_setup_issue().to_owned());
                    self.meeting = Some(panel);
                    return;
                }
                let (prefs, _) = load_cached_preferences(&prefs_path);
                let command = match panel
                    .start_recording(&self.field_text("meeting-home-url-input"), &prefs)
                {
                    Ok(command) => command,
                    Err(issue) => {
                        panel.start_notice = Some(issue.into());
                        panel.link_editor_open = true;
                        self.meeting = Some(panel);
                        return;
                    }
                };
                if let Some(reason) = engineering::speech_issue(view, &command) {
                    panel.start_notice = Some(reason.into());
                    self.meeting = Some(panel);
                    return;
                }
                panel.start_notice = None;
                panel.link_editor_open = false;
                if !self.write(Intent::Meeting(Box::new(request(
                    &state, &directory, command,
                )))) {
                    panel.start_notice =
                        Some("Could not start the meeting. Check the connection.".into());
                    panel.link_editor_open = true;
                }
            }
            Action::CopySummary | Action::CopyTranscript => {
                let as_transcript = matches!(action, Action::CopyTranscript);
                let active_notes = displayed_notes(view);
                let heading = view
                    .room
                    .as_ref()
                    .filter(|room| !room.terminal())
                    .map(|room| room.title.as_deref().unwrap_or("Meeting"))
                    .or_else(|| view.selected_recent.as_ref().map(|r| r.title.as_str()))
                    .unwrap_or("Meeting");
                panel.export_menu_open = false;
                if let Some(notes) = active_notes {
                    let text = notes.export_text(heading, as_transcript);
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    panel.copy_notice = Some(
                        if as_transcript {
                            "Transcript copied"
                        } else {
                            "Summary copied"
                        }
                        .to_owned(),
                    );
                } else {
                    panel.copy_notice = Some("No notes loaded yet.".to_owned());
                }
            }
            Action::SubmitAsk => {
                let field = if view.room.as_ref().is_some_and(|room| !room.terminal()) {
                    "meeting-notes-ask-input"
                } else {
                    "meeting-ask-input"
                };
                panel.ask_query = self.field_text(field).trim().to_owned();
                let segments =
                    displayed_notes(view).map_or(&[][..], |notes| notes.segments.as_slice());
                panel.ask_notice = Some(if panel.ask_query.is_empty() {
                    "Enter a question about this meeting.".to_owned()
                } else if segments.is_empty() {
                    "No transcript evidence yet. Capture speech or Meet chat before asking."
                        .to_owned()
                } else if visuals::match_evidence(segments, &panel.ask_query).is_empty() {
                    "No matching speech or Meet chat in the loaded transcript.".to_owned()
                } else {
                    self.inputs.remove(field);
                    format!("{} · Recorded excerpts", panel.ask_query)
                });
            }
            Action::TranslationMode(mode) => panel.translation_mode = mode,
            Action::ListRecent => {
                if let Some(directory) = panel.directory.clone() {
                    let query = self.field_text("meeting-recent-search");
                    let _ = self.write(Intent::Meeting(Box::new(request(
                        &state,
                        &directory,
                        Command::ListRecent(query),
                    ))));
                }
            }
            Action::OpenRecent(item) => {
                if let Some(directory) = panel.directory.clone() {
                    if view
                        .selected_recent
                        .as_ref()
                        .is_none_or(|prior| prior.meeting_id != item.meeting_id)
                    {
                        panel.bookmarks.clear();
                        panel.selected_segment = None;
                        panel.ask_query.clear();
                        panel.ask_notice = None;
                        panel.copy_notice = None;
                        panel.recap_tab = RecapTab::Transcript;
                        self.inputs.remove("meeting-ask-input");
                        self.inputs.remove("meeting-transcript-search");
                        self.inputs.remove("meeting-rename-title");
                        panel.rename_open = false;
                    }
                    panel.screen = Screen::Recap;
                    panel.tab = Tab::Notes;
                    panel.review = None;
                    let _ = self.write(Intent::Meeting(Box::new(request(
                        &state,
                        &directory,
                        Command::OpenRecent(item),
                    ))));
                }
            }
            Action::RenameRecent(id) => {
                if let Some(directory) = panel.directory.clone() {
                    let title = self.field_text("meeting-rename-title");
                    if let Ok(command) = engineering::renamed(&id, &title)
                        && view
                            .selected_recent
                            .as_ref()
                            .is_some_and(|item| item.meeting_id == id)
                        && view.current(state.connection.revision())
                        && !view.reading
                        && self.write(Intent::Meeting(Box::new(request(
                            &state, &directory, command,
                        ))))
                    {
                        self.inputs.remove("meeting-rename-title");
                        panel.rename_open = false;
                    } else {
                        panel.copy_notice = Some("Check the selected meeting and enter a title of 1–120 characters on one line.".into());
                    }
                }
            }
            Action::RenameEditor(open) => {
                panel.rename_open = open;
                if !open {
                    self.inputs.remove("meeting-rename-title");
                }
            }
            Action::OpenScreen(_)
            | Action::Engineering(_)
            | Action::ScopedEngineering(..)
            | Action::Close
            | Action::Source(_)
            | Action::ToggleMic
            | Action::Language(_)
            | Action::ToggleFollow
            | Action::ResetSettings => unreachable!(),
            Action::Review => {
                let text = self.field_text("meeting-speech");
                if panel.tab == Tab::Voice
                    && reviewable(&text)
                    && engineering::speech_issue(view, &Command::Speak(text.clone())).is_none()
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
                if let Some(reason) = engineering::speech_issue(view, &req.command) {
                    self.notice = Some(reason.into());
                    panel.review = None;
                    self.meeting = Some(panel);
                    return;
                }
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
                let stopping = matches!(
                    req.command,
                    Command::Control(Control::Pause | Control::Capture(_)) | Command::Leave
                );
                if self.write(Intent::Meeting(req)) {
                    if stopping {
                        panel.clock.update(false, Instant::now());
                    }
                    if speech {
                        panel.review = None;
                        self.inputs.remove("meeting-speech");
                    }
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

    pub(super) fn meeting_shows_room(&self) -> bool {
        if self.meeting.as_ref().is_some_and(Panel::engineering_open) {
            return false;
        }
        let Some(room) = self.state.meeting.room.as_ref() else {
            return false;
        };
        !room.terminal()
            || self
                .meeting
                .as_ref()
                .is_some_and(|panel| panel.tab == Tab::Transcript && panel.screen == Screen::Recap)
    }

    pub(super) fn meeting_header(&self, p: ShellPalette, width: f32, animate: bool) -> Div {
        let state = &self.state;
        let view = &state.meeting;
        let controls = Controls {
            tx: &self.sender,
            palette: p,
        };
        let room = view.room.as_ref();
        let showing_room = self.meeting_shows_room();
        let current = view.current(state.connection.revision());
        let dir = self
            .meeting
            .as_ref()
            .and_then(|p| p.directory.as_deref())
            .unwrap_or_default();
        let req = |cmd| request(state, dir, cmd);
        let header_title = if self.meeting.as_ref().is_some_and(Panel::engineering_open) {
            "Engineering review"
        } else if showing_room {
            "Meeting"
        } else {
            self.meeting
                .as_ref()
                .map_or("Meeting", |panel| panel.screen.label())
        };
        let glyphs = width < 1000.;
        let tight = width < 720.;
        let gap = if tight { 4. } else { 12. };
        let lead = div()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .gap(px(gap))
            .child(shell::wordmark_for(p, width))
            .when(!showing_room, |header| {
                header.child(
                    div()
                        .id("meeting-breadcrumb")
                        .scene_probe("meeting-breadcrumb")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            shell::mono()
                                .text_size(px(14.))
                                .text_color(rgb(p.tertiary_ink))
                                .child("/"),
                        )
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(p.secondary_ink))
                                .child("Meetings"),
                        )
                        .child(
                            shell::mono()
                                .text_size(px(14.))
                                .text_color(rgb(p.tertiary_ink))
                                .child("/"),
                        ),
                )
            })
            .child(title(header_title))
            .child(status(
                room,
                room.is_some_and(|r| {
                    r.has_audio(
                        view.notes.as_deref(),
                        self.meeting
                            .as_ref()
                            .and_then(|panel| panel.before_gap.as_deref()),
                    )
                }) && !view.busy,
                state.connection.revision().is_some()
                    && view.connection == state.connection.revision(),
                p,
                animate,
            ))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(view.busy, |status| status.child("Sending…")),
            );
        let mut header = div()
            .flex()
            .flex_none()
            .h(px(presentation::tokens::SHELL_HEADER))
            .px(px(if tight { 8. } else { 16. }))
            .gap(px(gap))
            .items_center()
            .bg(rgb(p.chrome))
            .border_b_1()
            .border_color(rgb(p.divider))
            .child(lead);
        for (id, label, glyph, action) in [
            (
                "back-chat",
                "Workspace",
                super::icons::Icon::PanelsTopLeft,
                super::Action::Meeting(Action::Close),
            ),
            (
                "live-control",
                "Live Control",
                super::icons::Icon::Pointer,
                super::Action::OpenScreen(31),
            ),
            (
                "voice-audio",
                "Voice & audio",
                super::icons::Icon::Radio,
                super::Action::OpenScreen(28),
            ),
        ] {
            header = header.child(if glyphs {
                self.icon_button(&format!("meeting-{id}"), label, glyph, p, action)
            } else {
                self.button(format!("meeting-{id}"), label, None, action)
            });
        }
        let compact =
            |id: &str, label: &str, glyph: super::icons::Icon, command: Command, enabled: bool| {
                let id = format!("meeting-{id}");
                if enabled {
                    self.icon_button(
                        &id,
                        label,
                        glyph,
                        p,
                        super::Action::Meeting(Action::Submit(Box::new(req(command)))),
                    )
                } else {
                    gpui_view::disabled_button(id, "", label.into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(36.))
                        .p_0()
                        .child(super::icons::icon(glyph, 16., p.tertiary_ink))
                }
            };
        if let Some(room) = room.filter(|r| r.active() || (r.capture() && r.phase == "ready")) {
            header = header.children(controls.primary(state, room, ""));
            let mute_label = if room.muted { "Unmute" } else { "Mute" };
            let mute = Command::Control(Control::Mute(!room.muted));
            let can_mute = (current
                || !room.muted && engineering::can_interrupt(view, state.connection.revision()))
                && !room.paused()
                && room.phase != "leaving";
            let interrupt = Command::Control(Control::Interrupt);
            let can_interrupt = engineering::can_interrupt(view, state.connection.revision())
                && room.phase == "listening";
            header = if room.capture() {
                header
            } else if tight {
                header
                    .child(compact(
                        "mute",
                        mute_label,
                        if room.muted {
                            super::icons::Icon::EarOff
                        } else {
                            super::icons::Icon::Microphone
                        },
                        mute,
                        can_mute,
                    ))
                    .child(compact(
                        "interrupt",
                        "Interrupt",
                        super::icons::Icon::Hand,
                        interrupt,
                        can_interrupt,
                    ))
            } else {
                header
                    .child(
                        controls
                            .submit("mute", mute_label, req(mute), can_mute)
                            .w(px(80.)),
                    )
                    .child(controls.submit("interrupt", "Interrupt", req(interrupt), can_interrupt))
            };
        }
        if room.is_some_and(|r| r.phase == "ready" || r.active()) {
            header = header.child(
                controls
                    .submit(
                        "leave",
                        if room.is_some_and(Room::capture) {
                            "Stop"
                        } else {
                            "Leave"
                        },
                        req(Command::Leave),
                        engineering::can_interrupt(view, state.connection.revision())
                            && !room.is_some_and(|r| r.phase == "leaving"),
                    )
                    .text_color(rgb(p.danger_ink)),
            );
        }
        let can_refresh =
            !view.busy && !view.reading && !dir.is_empty() && state.connection.revision().is_some();
        header.child(if tight {
            compact(
                "refresh",
                "Refresh",
                super::icons::Icon::Refresh,
                Command::Reload,
                can_refresh,
            )
        } else {
            controls.submit("refresh", "Refresh", req(Command::Reload), can_refresh)
        })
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
                    .id(gpui::SharedString::from(id.to_owned()))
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
        if self.meeting.as_ref().is_some_and(Panel::engineering_open) {
            return self.engineering_surface(window, cx, p);
        }
        if !self.meeting_shows_room() {
            return self.meeting_idle_screen(window, cx, p);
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
                    .when(
                        view.engineering.enabled
                            && view.id().is_some()
                            && !view.room.as_ref().is_some_and(Room::offered),
                        |bar| bar.child(self.engineering_entry(view.id().unwrap_or_default(), p)),
                    )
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
        let short = window.viewport_size().height <= px(725.);
        let mut side = column()
            .when(short, |side| side.gap_1())
            .id("meeting-activity")
            .role(Role::Group)
            .aria_label(if room.capture() {
                "Audio sharing and meeting controls"
            } else {
                "Google Meet activity and participant controls"
            })
            .scene_probe("meeting-room")
            .w(px(self.meeting_width(window)))
            .flex_none()
            .min_h_0()
            .bg(rgb(p.sheet))
            .border_l_1()
            .border_color(rgb(p.divider))
            .p_3()
            .child(caption(
                if room.capture() {
                    "YCODING  /  AUDIO SHARING"
                } else {
                    "YCODING AI  /  GOOGLE MEET"
                },
                p,
            ))
            .child(reading_region(
                scroll_panel("meeting-details", notices(view, p))
                    .flex_none()
                    .max_h(px(if short { 44. } else { 112. })),
                &self.meeting.as_ref().unwrap().details,
                "Participant status and audio health",
                p,
            ));
        let has_evidence = view.has_evidence();
        let show_offer = !has_evidence
            || self
                .meeting
                .as_ref()
                .is_some_and(|p| p.tab == Tab::Settings);
        if room.joinable() && (!room.offered() || show_offer) {
            side = side.child(self.join_panel(window, cx, p));
        } else {
            let latest = view
                .notes
                .as_ref()
                .and_then(|notes| notes.segments.last())
                .map(|segment| segment.id.clone());
            let marked = latest.as_ref().is_some_and(|id| {
                self.meeting
                    .as_ref()
                    .is_some_and(|panel| panel.bookmarks.contains(id))
            });
            let heading = view::safe_text(room.title.as_deref().unwrap_or("Meeting"));
            side = side.child(
                div()
                    .flex()
                    .min_h(px(presentation::tokens::CONTROL_DENSE))
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .id("meeting-room-title")
                            .role(Role::Heading)
                            .aria_label(heading.clone())
                            .min_w_0()
                            .truncate()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.ink))
                            .child(heading),
                    )
                    .when_some(latest, |row, id| {
                        row.child(self.button(
                            "meeting-bookmark-latest",
                            "Bookmark",
                            Some(marked),
                            super::Action::Meeting(Action::ToggleBookmark(id)),
                        ))
                    }),
            );
            let (panel_tab, transcript_search_open) = {
                let panel = self.meeting.as_ref().unwrap();
                (panel.tab, panel.transcript_search_open)
            };
            let transcript_query = self.field_text("meeting-transcript-search");
            let active_search_field = (panel_tab == Tab::Transcript && transcript_search_open)
                .then(|| {
                    self.meeting_field(
                        "meeting-transcript-search",
                        "Filter transcript",
                        "",
                        p,
                        window,
                        cx,
                    )
                });
            let active_ask_field = (panel_tab == Tab::Notes).then(|| {
                self.meeting_field(
                    "meeting-notes-ask-input",
                    "Ask about this meeting",
                    "",
                    p,
                    window,
                    cx,
                )
            });
            let (prefs, pref_notice) =
                load_cached_preferences(&meeting_preferences_path(&self.layout_path));
            let panel = self.meeting.as_ref().unwrap();
            let controls = Controls {
                tx: &self.sender,
                palette: p,
            };
            let paused = room.paused();
            let lost = room.disconnected();
            let audio = view.current(state.connection.revision())
                && room.has_audio(view.notes.as_deref(), panel.before_gap.as_deref());
            let moving = audio && gpui_view::frame_motion();
            let current = view.current(state.connection.revision())
                && !view.busy
                && !view.directory.is_empty();
            let req = |command| request(&state, &view.directory, command);
            if room.active() || (room.capture() && room.phase == "ready") {
                let dot_color = if lost || paused {
                    p.warning_graphic
                } else if audio {
                    p.accent_graphic
                } else {
                    p.tertiary_ink
                };
                let bar_status = if view.busy {
                    "Updating…"
                } else if !current {
                    "Verifying…"
                } else if room.capture() {
                    capture_status(room, audio)
                } else if lost {
                    "Reconnecting…"
                } else if paused {
                    "Paused"
                } else if room.speaking {
                    "Speaking"
                } else if audio {
                    "Listening"
                } else {
                    match room.phase.as_str() {
                        "joining" => "Joining…",
                        "waiting" => "Waiting for admission",
                        "leaving" => "Stopping…",
                        _ => "Waiting for audio…",
                    }
                };
                let seconds = panel.clock.elapsed(Instant::now()).as_secs();
                let time = format!("{:02}:{:02}", seconds / 60, seconds % 60);
                side = side.child(
                    visuals::controls_card(p, paused, lost)
                        .when(short, |card| {
                            card.flex_nowrap().min_h(px(48.)).px_2().py_1().gap_2()
                        })
                        .id("meeting-live-controls-card")
                        .debug_selector(|| "meeting-live-controls-card".into())
                        .scene_probe("meeting-live-controls-card")
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(px(8.))
                                .child(shell::status_dot_colored(dot_color, moving))
                                .child(
                                    caption(
                                        if audio || paused {
                                            format!("{bar_status} · {time}")
                                        } else {
                                            bar_status.into()
                                        },
                                        p,
                                    )
                                    .min_w_0()
                                    .truncate(),
                                ),
                        )
                        .child(visuals::level_meter(
                            "meeting-active-meter",
                            20,
                            3,
                            short.then_some(48.),
                            24.,
                            p,
                            moving,
                            !audio,
                        ))
                        .child(
                            row()
                                .flex_nowrap()
                                .gap(px(6.))
                                .children(controls.primary(&state, room, "bar-"))
                                .child(
                                    controls
                                        .submit(
                                            "bar-stop",
                                            "Stop",
                                            req(Command::Leave),
                                            engineering::can_interrupt(
                                                view,
                                                state.connection.revision(),
                                            ) && room.phase != "leaving",
                                        )
                                        .text_color(rgb(p.danger_ink)),
                                ),
                        ),
                );
            }
            if room.terminal() {
                let summary = view
                    .notes
                    .as_deref()
                    .and_then(|notes| notes.summary.as_deref())
                    .filter(|text| !text.trim().is_empty());
                side = side.child(
                    row()
                        .child(
                            div().flex_1().min_w_0().truncate().child(
                                summary
                                    .unwrap_or(if room.phase == "left" {
                                        "Meeting ended"
                                    } else {
                                        "Meeting interrupted"
                                    })
                                    .to_owned(),
                            ),
                        )
                        .child(controls.button(
                            "open-recap",
                            "Full recap",
                            Action::OpenScreen(27),
                            true,
                            None,
                        )),
                );
            }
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
                    .child(controls.button(
                        "translation",
                        "Translation",
                        Action::Translation,
                        true,
                        Some(panel.tab == Tab::Translation),
                    ))
                    .child(controls.button(
                        "settings",
                        "Settings",
                        Action::Settings,
                        true,
                        Some(panel.tab == Tab::Settings),
                    ))
                    .when(room.active() && !room.capture(), |tabs| {
                        tabs.child(controls.button(
                            "voice-tab",
                            "Voice",
                            Action::Voice,
                            true,
                            Some(panel.tab == Tab::Voice),
                        ))
                    }),
            );
            side = match if room.capture() && panel.tab == Tab::Voice {
                Tab::Transcript
            } else {
                panel.tab
            } {
                Tab::Transcript => {
                    let footer = if lost {
                        div()
                            .flex()
                            .flex_none()
                            .h(px(22.))
                            .items_center()
                            .gap(px(8.))
                            .pt(px(6.))
                            .child(caption("Waiting for audio…", p))
                    } else if paused {
                        div()
                            .flex()
                            .flex_none()
                            .h(px(22.))
                            .items_center()
                            .gap(px(8.))
                            .pt(px(6.))
                            .child(caption("Paused", p))
                    } else if audio {
                        div()
                            .flex()
                            .flex_none()
                            .h(px(22.))
                            .items_center()
                            .gap(px(8.))
                            .pt(px(6.))
                            .child(visuals::level_meter(
                                "meeting-listening-meter",
                                7,
                                5,
                                Some(28.),
                                16.,
                                p,
                                moving,
                                false,
                            ))
                            .child(caption("Listening…", p))
                    } else {
                        div().flex().flex_none().h(px(22.))
                    };
                    side.child(transcript_with_tools(
                        view,
                        panel.screen,
                        TranscriptTools {
                            selected_segment: panel.selected_segment.as_deref(),
                            bookmarks: &panel.bookmarks,
                            language: prefs.language,
                            search_open: panel.transcript_search_open,
                            bookmarks_only: panel.bookmarks_only,
                            query: &transcript_query,
                            search_field: active_search_field,
                            follow_live: prefs.follow_live,
                        },
                        &panel.transcript,
                        &self.sender,
                        p,
                    ))
                    .child(footer)
                }
                Tab::Notes => side.child(notes_with_ask(
                    view,
                    panel.screen,
                    NotesAsk {
                        query: &panel.ask_query,
                        notice: panel.ask_notice.as_deref(),
                        field: active_ask_field,
                    },
                    &panel.notes,
                    &self.sender,
                    p,
                )),
                Tab::Translation => side.child(translation_panel(
                    view,
                    panel.translation_mode,
                    prefs.language,
                    &panel.notes,
                    &self.sender,
                    p,
                )),
                Tab::Voice => side.child(self.meeting_voice_panel(room, window, cx, p)),
                Tab::Settings => side.child(settings_panel(
                    &prefs,
                    pref_notice.as_deref(),
                    &state,
                    &self.sender,
                    p,
                )),
            };
            if room.active() && !room.capture() {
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
            } else if !room.capture() {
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
    pub(super) fn meeting_defaults(&self, compact: bool, palette: ShellPalette) -> Div {
        let (prefs, notice) = load_cached_preferences(&meeting_preferences_path(&self.layout_path));
        meeting_settings_page(&prefs, notice.as_deref(), &self.sender, compact, palette)
    }

    fn meeting_idle_screen(
        &mut self,
        window: &mut Window,
        cx: &mut App,
        p: ShellPalette,
    ) -> AnyElement {
        let (
            screen,
            translation_mode,
            has_directory,
            recap_tab,
            source_picker_open,
            link_editor_open,
            export_menu_open,
            transcript_search_open,
            rename_open,
            bookmarks,
            ask_query,
            ask_notice,
            copy_notice,
            start_notice,
        ) = {
            let panel = self.meeting.as_ref().unwrap();
            (
                panel.screen,
                panel.translation_mode,
                panel.directory.is_some(),
                panel.recap_tab,
                panel.source_picker_open,
                panel.link_editor_open,
                panel.export_menu_open,
                panel.transcript_search_open,
                panel.rename_open,
                panel.bookmarks.clone(),
                panel.ask_query.clone(),
                panel.ask_notice.clone(),
                panel.copy_notice.clone(),
                panel.start_notice.clone(),
            )
        };
        let ready = self.meeting_ready();
        let sender = self.sender.clone();
        let controls = Controls {
            tx: &sender,
            palette: p,
        };
        let (prefs, pref_notice) =
            load_cached_preferences(&meeting_preferences_path(&self.layout_path));
        let readiness = if ready {
            String::new()
        } else {
            self.meeting_setup_issue().to_owned()
        };
        let recents = self.state.meeting.recents.clone();
        let selected_recent = self.state.meeting.selected_recent.clone();
        let recent_notes = self.state.meeting.recent_notes.clone();
        let read_issue = self.state.meeting.read_issue.clone();
        let notice = self.state.meeting.notice.clone();
        let search_query = self.field_text("meeting-recent-search");
        let transcript_query = self.field_text("meeting-transcript-search");
        let busy = self.state.meeting.busy;
        let reading = self.state.meeting.reading;
        let connected = self.state.connection.revision().is_some();

        let home = matches!(screen, Screen::Home | Screen::Sources);
        let search_field = home.then(|| {
            self.meeting_field(
                "meeting-recent-search",
                "Search recent meetings",
                "",
                p,
                window,
                cx,
            )
        });
        let link_field = (home && link_editor_open).then(|| {
            self.meeting_field(
                "meeting-home-url-input",
                "Google Meet link (optional)",
                "",
                p,
                window,
                cx,
            )
        });
        let ask_field = (screen == Screen::Ask).then(|| {
            self.meeting_field(
                "meeting-ask-input",
                "Search transcript evidence",
                "",
                p,
                window,
                cx,
            )
        });
        let rename_field = if screen == Screen::Recap && rename_open {
            selected_recent.as_ref().map(|item| {
                self.meeting_field(
                    "meeting-rename-title",
                    "Rename meeting",
                    &item.title,
                    p,
                    window,
                    cx,
                )
            })
        } else {
            None
        };
        let recap_search_field = if screen == Screen::Recap && transcript_search_open {
            Some(self.meeting_field(
                "meeting-transcript-search",
                "Filter transcript",
                "",
                p,
                window,
                cx,
            ))
        } else {
            None
        };

        let engineering = home && self.state.meeting.engineering.enabled;
        let extra = engineering.then(|| self.engineering_home(&prefs, window, cx, p));
        let review = (screen == Screen::Recap && self.state.meeting.engineering.enabled)
            .then(|| {
                selected_recent
                    .as_ref()
                    .map(|item| self.engineering_entry(&item.meeting_id, p))
            })
            .flatten();
        let data = idle::IdleData {
            screen,
            prefs: &prefs,
            pref_notice: pref_notice.as_deref(),
            readiness: &readiness,
            recents: &recents,
            selected_recent: selected_recent.as_ref(),
            recent_notes: recent_notes.as_deref(),
            read_issue: read_issue.as_deref(),
            notice: notice.as_deref(),
            search_query: &search_query,
            transcript_query: &transcript_query,
            ask_query: &ask_query,
            ask_notice: ask_notice.as_deref(),
            copy_notice: copy_notice.as_deref(),
            start_notice: start_notice.as_deref(),
            recap_tab,
            source_picker_open,
            link_editor_open,
            export_menu_open,
            transcript_search_open,
            rename_open,
            bookmarks: &bookmarks,
            selected_segment: self
                .meeting
                .as_ref()
                .and_then(|panel| panel.selected_segment.as_deref()),
            ready,
            connected,
            has_directory,
            busy,
            reading,
            animate: motion_enabled(self.appearance.animations, window, cx),
        };

        let content: Div = match screen {
            Screen::Home | Screen::Sources => {
                idle::render_home(&data, search_field.unwrap(), link_field, &controls, extra)
            }
            Screen::Live => idle::render_live_idle(&data, &controls),
            Screen::Paused => idle::render_paused_idle(&data, &controls),
            Screen::Ask => idle::render_ask_idle(&data, ask_field.unwrap(), &controls),
            Screen::Recap => {
                let notes_scroll = self.meeting.as_ref().unwrap().notes.clone();
                idle::render_recap_idle(
                    &data,
                    rename_field,
                    recap_search_field,
                    &notes_scroll,
                    &controls,
                    review,
                )
            }
            Screen::Translation => {
                let panel_notes = &self.meeting.as_ref().unwrap().notes;
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(824.))
                    .mx_auto()
                    .px(px(24.))
                    .py(px(24.))
                    .gap(px(16.))
                    .child(translation_panel(
                        &self.state.meeting,
                        translation_mode,
                        prefs.language,
                        panel_notes,
                        &sender,
                        p,
                    ))
            }
            Screen::Disconnected => idle::render_disconnected_idle(&controls),
            Screen::Empty => idle::render_empty_idle(&data, &controls),
        };

        let page = scroll_panel("meeting-empty", content)
            .role(Role::Group)
            .when(home, |page| {
                page.track_scroll(self.meeting.as_ref().unwrap().history_scroll())
            })
            .when(screen == Screen::Recap, |page| {
                page.track_scroll(&self.meeting.as_ref().unwrap().engineering.recap)
            })
            .aria_label(screen.label());
        let listed = match screen {
            Screen::Translation => Some(113),
            Screen::Empty => Some(114),
            _ => None,
        };
        if let Some(listed) = listed {
            return div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(self.access_nav(listed, true, p))
                .child(page.flex_1().min_w_0())
                .into_any_element();
        }
        page.into_any_element()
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
        let (mut prefs, pref_notice) =
            load_cached_preferences(&meeting_preferences_path(&self.layout_path));
        let offer = view.room.as_ref().filter(|room| room.offered());
        if let Some(choice) = offer.and_then(Room::capture_choice) {
            prefs.source = choice.source;
            prefs.include_mic = choice.include_mic;
        }
        let body = column()
            .gap_2()
            .when_some(offer, |body, room| {
                body.when(view.has_evidence(), |body| {
                    body.child(controls.button(
                        "offer-transcript",
                        "Back to transcript",
                        Action::Transcript,
                        true,
                        None,
                    ))
                })
                .child(controls.capture_options(&self.state, room))
                .child(idle::meeting_words(
                    "Joining Google Meet replaces this sharing request.".into(),
                ))
            })
            .child(input)
            .when(!valid && !url.is_empty(), |b| {
                b.child("Enter a Google Meet link or a code like abc-defg-hij.")
            })
            .child(caption("PARTICIPATION", p))
            .child(controls.participation(panel, current))
            .when(offer.is_none(), |body| {
                body.child(caption(
                    format!(
                        "Next meeting defaults: {} · {} · {}",
                        prefs.source.label(),
                        if prefs.include_mic {
                            "Mic on"
                        } else {
                            "Mic off"
                        },
                        prefs.language.label()
                    ),
                    p,
                ))
            })
            .when_some(pref_notice, |b, notice| b.child(caption(notice, p)))
            .child("YCoding AI joins as a visible participant.")
            .when_some(engineering::join_issue(view, panel), |body, reason| {
                body.child(idle::meeting_words(reason.into()).text_color(rgb(p.warning_ink)))
            })
            .child(controls.join(&self.state, panel, url, None, current, Some(&prefs)));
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
        let issue = engineering::speech_issue(view, &Command::Control(Control::Speaking(true)));
        let mut body = column()
            .gap(px(if window.viewport_size().height <= px(725.) {
                4.
            } else {
                12.
            }))
            .child(caption("PARTICIPATION", p))
            .when_some(issue, |body, reason| {
                body.child(idle::meeting_words(reason.into()).text_color(rgb(p.warning_ink)))
            })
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
                current && (issue.is_none() || room.speaking_enabled),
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
                            ) && review.epoch == view.epoch
                                && issue.is_none(),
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
                ) && reviewable(&text)
                    && issue.is_none(),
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

fn displayed_notes(view: &View) -> Option<&crate::meeting::Notes> {
    if let Some(room) = view.room.as_ref().filter(|room| !room.terminal()) {
        return view
            .notes
            .as_deref()
            .filter(|notes| room.meeting_id.as_deref() == Some(notes.meeting_id.as_str()));
    }
    view.recent_notes.as_deref().filter(|notes| {
        view.selected_recent
            .as_ref()
            .is_none_or(|item| item.meeting_id == notes.meeting_id)
    })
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
        if room.capture() && !room.terminal() {
            let detail = match room.capture_state {
                Some(CaptureState::Pending) => {
                    "Confirm sharing on the runtime computer. No audio yet."
                }
                Some(CaptureState::Denied) => {
                    "Sharing was cancelled or denied. Retry to request consent again."
                }
                Some(CaptureState::Unavailable) => {
                    "No audio source available. Check access or switch sources."
                }
                Some(CaptureState::Silent) => "No sound detected. Check the selected audio source.",
                Some(CaptureState::Lost) => {
                    "Audio gap · earlier entries preserved. Retry to share again."
                }
                _ => "",
            };
            if !detail.is_empty() {
                body = body.child(idle::meeting_words(detail.into()));
            }
        }
        if let Some(reason) = &room.reason
            && room.capture_state.is_none()
        {
            body = body.child(idle::meeting_words(reason.clone()));
        }
        let mode = Participation::ALL
            .into_iter()
            .find(|m| m.wire() == room.mode)
            .map_or("Unknown mode", Participation::label);
        let mut health = vec![mode.to_owned(), room.capture_label()];
        if room.disconnected() && room.capture_state != Some(CaptureState::Lost) {
            health.push("Audio gap · earlier entries preserved".to_owned());
        }
        if let Some(ms) = room.latency_ms {
            health.push(format!("Latency {ms} ms"));
        }
        if room.dropped_audio_ms > 0 {
            health.push(format!("Gap {} ms", room.dropped_audio_ms));
        }
        body = body.child(idle::meeting_words(health.join(" · ")));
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

fn anchor_transcript_with_follow(
    scroll: &ScrollHandle,
    previous: &View,
    view: &View,
    follow_live: bool,
) {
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
    if follow_live && scroll.max_offset().y + scroll.offset().y <= px(2.) {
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

#[cfg(test)]
fn anchor_transcript(scroll: &ScrollHandle, previous: &View, view: &View) {
    anchor_transcript_with_follow(scroll, previous, view, true);
}

struct TranscriptTools<'a> {
    selected_segment: Option<&'a str>,
    bookmarks: &'a HashSet<String>,
    language: Language,
    search_open: bool,
    bookmarks_only: bool,
    query: &'a str,
    search_field: Option<Div>,
    follow_live: bool,
}

#[cfg(test)]
fn transcript(
    view: &View,
    screen: Screen,
    selected_segment: Option<&str>,
    bookmarks: &HashSet<String>,
    scroll: &ScrollHandle,
    tx: &Sender<super::Action>,
    p: ShellPalette,
) -> Div {
    transcript_with_tools(
        view,
        screen,
        TranscriptTools {
            selected_segment,
            bookmarks,
            language: Language::default(),
            search_open: false,
            bookmarks_only: false,
            query: "",
            search_field: None,
            follow_live: true,
        },
        scroll,
        tx,
        p,
    )
}

fn transcript_with_tools(
    view: &View,
    screen: Screen,
    tools: TranscriptTools<'_>,
    scroll: &ScrollHandle,
    tx: &Sender<super::Action>,
    p: ShellPalette,
) -> Div {
    let controls = Controls { tx, palette: p };
    let segments = view
        .notes
        .as_ref()
        .map_or(&[][..], |n| n.segments.as_slice());
    let mut toolbar = row()
        .gap(px(6.))
        .child(controls.button(
            "transcript-lang",
            tools.language.label(),
            Action::Translation,
            true,
            None,
        ))
        .child(controls.button(
            "transcript-search-toggle",
            "Search",
            Action::ToggleTranscriptSearch,
            true,
            Some(tools.search_open),
        ))
        .child(controls.button(
            "transcript-bookmarks",
            "Bookmarks",
            Action::ToggleBookmarksOnly,
            true,
            Some(tools.bookmarks_only),
        ));
    if !segments.is_empty() && !tools.follow_live {
        toolbar = toolbar.child(controls.button(
            "transcript-jump-live",
            "Jump to latest",
            Action::JumpToLive,
            true,
            None,
        ));
    }
    let mut body = column().gap_3();
    if let Some(room) = &view.room {
        if screen == Screen::Paused && !room.paused() {
            body = body.child(caption(
                "Showing Pause & resume controls — current meeting is not paused.",
                p,
            ));
        } else if screen == Screen::Disconnected && !room.disconnected() {
            body = body.child(caption("No disconnect reported for this meeting.", p));
        } else if room.disconnected() {
            body = body.child(
                div()
                    .id("meeting-recovery-alert")
                    .role(Role::Alert)
                    .text_color(rgb(p.warning_ink))
                    .child(
                        room.reason
                            .clone()
                            .unwrap_or_else(|| "Audio source disconnected; retrying".into()),
                    ),
            );
        }
    }
    let filtered: Vec<_> = segments
        .iter()
        .filter(|segment| {
            (!tools.bookmarks_only || tools.bookmarks.contains(&segment.id))
                && segment.matches(tools.query)
        })
        .collect();
    if segments.is_empty() {
        let ended = view.room.as_ref().is_some_and(Room::terminal);
        if view.read_issue.is_some() {
            body = body.child(caption(
                "Transcript unavailable. Refresh to check saved speech.",
                p,
            ));
        } else if ended {
            let has_notes = view.notes.as_ref().is_some_and(|n| n.has_recap_content());
            body = body
                .child(caption("MEETING ENDED", p))
                .child(title("No speech detected"))
                .child(if has_notes {
                    "No transcript was created, but saved meeting notes are preserved. Check the audio source before the next call."
                } else {
                    "No transcript was created. Check the audio source before the next call."
                })
                .child(row().child(controls.button(
                    "empty-sources",
                    "Audio sources",
                    Action::OpenScreen(42),
                    true,
                    None,
                )));
        } else {
            body = body.child(if view.notes.is_some() {
                "No final transcript yet."
            } else {
                "Transcript not yet available."
            });
        }
    } else if filtered.is_empty() {
        body = body.child(caption(
            if tools.bookmarks_only {
                "No bookmarked lines yet."
            } else {
                "No matching transcript lines."
            },
            p,
        ));
    }
    for segment in filtered {
        let is_selected = tools.selected_segment == Some(segment.id.as_str());
        let is_bookmarked = tools.bookmarks.contains(&segment.id);
        body = body.child(idle::render_segment_row(
            segment,
            is_selected,
            is_bookmarked,
            tx,
            p,
        ));
    }
    if let Some(room) = &view.room
        && !view.busy
        && !tools.bookmarks_only
        && tools.query.trim().is_empty()
        && let Some(partial) = room.live_partial(view.notes.as_deref())
    {
        if let Some(id) = &room.partial_segment_id {
            let key = format!("meeting-segment-{}", view::safe_text(id));
            let selector = key.clone();
            let marker = format!("meeting-partial-{}", view::safe_text(id));
            body = body.child(
                column()
                    .id(key)
                    .debug_selector(move || selector.clone())
                    .child(
                        caption(
                            format!(
                                "IN PROGRESS · {}",
                                visuals::clock_label(room.partial_start_ms)
                            ),
                            p,
                        )
                        .id("partial")
                        .debug_selector(move || marker.clone()),
                    )
                    .child(partial.to_owned()),
            );
        } else {
            body = body
                .child(caption("IN PROGRESS", p))
                .child(partial.to_owned());
        }
    }
    column()
        .flex_1()
        .min_h_0()
        .gap_2()
        .child(toolbar)
        .children(tools.search_field)
        .child(reading_region(
            body.id("meeting-transcript-scroll")
                .scene_probe("meeting-transcript-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll(),
            scroll,
            "Meeting transcript, read only",
            p,
        ))
}

fn translation_panel(
    view: &View,
    mode: TranslationMode,
    language: Language,
    scroll: &ScrollHandle,
    tx: &Sender<super::Action>,
    p: ShellPalette,
) -> Stateful<Div> {
    let controls = Controls { tx, palette: p };
    let live_translate = view.room.as_ref().is_some_and(|room| {
        room.live_translate_active()
            && (!room.terminal()
                || view.selected_recent.as_ref().is_some_and(|item| {
                    Some(item.meeting_id.as_str()) == room.meeting_id.as_deref()
                }))
    });
    let segments = displayed_notes(view).map_or(&[][..], |n| n.segments.as_slice());
    let translate_status = if segments
        .iter()
        .any(|line| line.speech() && line.translated_text.is_some())
    {
        "Showing recorded speech channels. Missing originals and translations are marked."
    } else if live_translate {
        "Active live model: google / gemini-4-live-translate (single-stream output to en)."
    } else {
        "Original speech is shown verbatim. Translation appears only when supplied by the runtime."
    };
    let mut body = column()
        .gap(px(14.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    visuals::section_kicker("AUDIO & ACCESS", p).text_color(rgb(p.accent_graphic)),
                )
                .child(
                    div()
                        .text_size(px(30.))
                        .line_height(px(36.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.ink))
                        .child("Meeting translation"),
                ),
        )
        .child(caption(translate_status, p))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .id("meeting-tr-segmented")
                        .debug_selector(|| "meeting-tr-segmented".into())
                        .scene_probe("meeting-tr-segmented")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .p(px(4.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(rgb(p.divider))
                        .bg(rgb(p.recess))
                        .child(
                            controls
                                .button(
                                    "tr-original",
                                    "Original",
                                    Action::TranslationMode(TranslationMode::Original),
                                    true,
                                    Some(mode == TranslationMode::Original),
                                )
                                .rounded(px(8.))
                                .px(px(13.))
                                .min_h(px(32.)),
                        )
                        .child(
                            controls
                                .button(
                                    "tr-translation",
                                    "Translation",
                                    Action::TranslationMode(TranslationMode::Translation),
                                    true,
                                    Some(mode == TranslationMode::Translation),
                                )
                                .rounded(px(8.))
                                .px(px(13.))
                                .min_h(px(32.)),
                        )
                        .child(
                            controls
                                .button(
                                    "tr-both",
                                    "Both",
                                    Action::TranslationMode(TranslationMode::Both),
                                    true,
                                    Some(mode == TranslationMode::Both),
                                )
                                .rounded(px(8.))
                                .px(px(13.))
                                .min_h(px(32.)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .p(px(4.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(rgb(p.divider))
                        .bg(rgb(p.recess))
                        .child(
                            controls
                                .button(
                                    "tr-lang-en",
                                    Language::English.label(),
                                    Action::Language(Language::English),
                                    true,
                                    Some(language == Language::English),
                                )
                                .rounded(px(8.))
                                .px(px(12.))
                                .min_h(px(32.)),
                        )
                        .child(
                            controls
                                .button(
                                    "tr-lang-th",
                                    Language::Thai.label(),
                                    Action::Language(Language::Thai),
                                    true,
                                    Some(language == Language::Thai),
                                )
                                .rounded(px(8.))
                                .px(px(12.))
                                .min_h(px(32.)),
                        ),
                ),
        );
    if segments.is_empty() {
        body = body.child(
            div()
                .p(px(18.))
                .rounded(px(18.))
                .border_1()
                .border_color(rgb(p.divider))
                .bg(rgb(p.sheet))
                .text_size(px(14.))
                .text_color(rgb(p.secondary_ink))
                .child("No transcript segments captured yet."),
        );
    } else {
        for segment in segments {
            let safe = view::safe_text(&segment.id);
            let jump_tx = tx.clone();
            let jump_id = segment.id.clone();
            let mut card = column()
                .flex_none()
                .bg(rgb(p.sheet))
                .border_1()
                .border_color(rgb(p.divider))
                .rounded(px(18.))
                .p(px(18.))
                .gap(px(8.))
                .child(
                    row()
                        .gap(px(8.))
                        .child(visuals::stamp_chip(
                            format!("meeting-jump-seg-{safe}"),
                            segment.stamp(),
                            Rc::new(move || {
                                let _ = jump_tx.try_send(super::Action::Meeting(
                                    Action::JumpToSegment(jump_id.clone()),
                                ));
                            }),
                            p,
                        ))
                        .child(caption(segment.source_label(), p)),
                );
            let (original, translation) = segment.channels(live_translate);
            let route = [segment.provider.as_deref(), segment.model.as_deref()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" / ");
            if !route.is_empty() {
                card = card.child(caption(route, p));
            }
            if mode != TranslationMode::Translation {
                card = match original {
                    Some(text) => card.child(idle::meeting_words(text.to_owned())),
                    None => card.child(caption("Separate original speech was not recorded.", p)),
                };
            }
            if mode != TranslationMode::Original {
                if let Some(text) = translation {
                    let target = segment.target_language.as_deref().unwrap_or(
                        if segment.translated_text.is_none() {
                            "en"
                        } else {
                            "language not reported"
                        },
                    );
                    card = card
                        .child(caption(
                            if segment.translated_text.is_none() {
                                format!("Single-stream translated output ({target})")
                            } else {
                                format!("Translation ({target})")
                            },
                            p,
                        ))
                        .child(idle::meeting_words(text.to_owned()));
                } else if segment.speech() {
                    card = card.child(caption(format!("Translation unavailable ({}) — runtime has not supplied translated text.", language.label()), p));
                } else {
                    card = card.child(caption("Not a translated speech channel.", p));
                }
            }
            body = body.child(card);
        }
    }
    body = body.child(
        settings_pages::pref_option_button(
            controls.action(
                "tr-open-transcript",
                "Open transcript",
                Action::Transcript,
                None,
            ),
            p,
        )
        .w_full()
        .justify_center()
        .line_height(px(16.))
        .min_h(px(39.))
        .rounded(px(10.)),
    );
    reading_region(
        scroll_panel("meeting-translation-scroll", body),
        scroll,
        "Meeting translation, read only",
        p,
    )
}

fn meeting_settings_page(
    prefs: &Preferences,
    notice: Option<&str>,
    tx: &Sender<super::Action>,
    compact: bool,
    palette: ShellPalette,
) -> Div {
    use super::settings_pages as pages;
    let send = |action: Action| -> Rc<dyn Fn()> {
        let tx = tx.clone();
        Rc::new(move || {
            let _ = tx.try_send(super::Action::Meeting(action.clone()));
        })
    };
    let choice = |id: &'static str, label: &'static str, selected: bool, action: Action| {
        let id = format!("meeting-{id}");
        pages::pref_segment_button(
            gpui_view::action_button(id, label.into(), label.into(), Some(selected), send(action)),
            selected,
            palette,
        )
    };
    let sources = pages::pref_segmented_group(
        "meeting-audio-source",
        Role::Group,
        "Audio source",
        220.,
        palette,
    )
    .children(SourceKind::ALL.map(|source| {
        let id = match source {
            SourceKind::SystemAudio => "source-system",
            SourceKind::MeetTab => "source-tab",
        };
        choice(
            id,
            source.label(),
            prefs.source == source,
            Action::Source(source),
        )
    }));
    let languages = pages::PrefMenu::new(
        "meeting-transcript-language",
        "Transcript language",
        prefs.language.label(),
        Language::ALL
            .map(|language| {
                let id = match language {
                    Language::English => "meeting-settings-lang-en",
                    Language::Thai => "meeting-settings-lang-th",
                };
                (
                    id.to_owned(),
                    language.label().to_owned(),
                    prefs.language == language,
                    send(Action::Language(language)),
                )
            })
            .into_iter()
            .collect(),
        palette,
    );
    let mut body = column()
        .w_full()
        .child(pages::pref_heading("Recording defaults", true, palette))
        .child(pages::pref_row(
            "Audio source",
            "Applies to your next meeting.",
            compact,
            palette,
            sources,
        ))
        .child(pages::pref_switch_row(
            "meeting-settings-mic".to_owned(),
            "Include my microphone",
            "Start with your microphone included.",
            prefs.include_mic,
            true,
            compact,
            palette,
            send(Action::ToggleMic),
        ))
        .child(pages::pref_row(
            "Transcript language",
            "",
            compact,
            palette,
            languages,
        ))
        .child(pages::pref_switch_row(
            "meeting-settings-follow".to_owned(),
            "Follow latest speech",
            "",
            prefs.follow_live,
            true,
            compact,
            palette,
            send(Action::ToggleFollow),
        ));
    if let Some(error) = notice {
        body = body.child(
            div()
                .id("meeting-defaults-alert")
                .role(Role::Alert)
                .text_color(rgb(palette.danger_ink))
                .child(error.to_owned()),
        );
    }
    body.child(meeting_settings_links(tx, compact, palette))
}

fn meeting_settings_links(tx: &Sender<super::Action>, compact: bool, palette: ShellPalette) -> Div {
    let row = |id: &'static str, name: &'static str, hint: &'static str, screen: usize| {
        let sender = tx.clone();
        super::settings_pages::pref_row(
            name,
            hint,
            compact,
            palette,
            super::settings_pages::pref_plain_link(
                id.to_owned(),
                String::new(),
                format!("Open {name}"),
                palette,
                Rc::new(move || {
                    let _ = sender.try_send(super::Action::Meeting(Action::OpenScreen(screen)));
                }),
            ),
        )
    };
    column()
        .w_full()
        .child(super::settings_pages::pref_heading(
            "History", false, palette,
        ))
        .child(row(
            "settings-meetings-history",
            "Meetings",
            "Start a meeting or reopen a recap.",
            23,
        ))
        .child(super::settings_pages::pref_heading(
            "Related pages",
            false,
            palette,
        ))
        .child(row(
            "settings-meetings-translation",
            "Meeting translation",
            "",
            113,
        ))
}

fn meeting_defaults_body(
    prefs: &Preferences,
    notice: Option<&str>,
    tx: &Sender<super::Action>,
    p: ShellPalette,
    show_panel_links: bool,
) -> Div {
    let controls = Controls { tx, palette: p };
    let mut body = column()
        .gap_3()
        .child(
            row()
                .child(title("Meetings"))
                .child(div().flex_1())
                .child(controls.button(
                    "settings-reset",
                    "Reset",
                    Action::ResetSettings,
                    true,
                    None,
                )),
        )
        .child(spoken_caption("RECORDING DEFAULTS", p))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(10.))
                .children(SourceKind::ALL.map(|source| {
                    let selected = prefs.source == source;
                    let card_id = format!("meeting-source-card-{}", source.wire());
                    let card_sel = card_id.clone();
                    let btn_id = match source {
                        SourceKind::SystemAudio => "source-system",
                        SourceKind::MeetTab => "source-tab",
                    };
                    let card_tx = tx.clone();
                    div()
                        .id(card_id.clone())
                        .debug_selector(move || card_sel.clone())
                        .scene_probe(&card_id)
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(210.))
                        .gap(px(8.))
                        .p(px(12.))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(if selected {
                            shell::alpha(p.accent_graphic, 0.5)
                        } else {
                            shell::alpha(p.divider, 1.)
                        })
                        .bg(if selected {
                            shell::alpha(p.accent_graphic, 0.08)
                        } else {
                            shell::alpha(p.recess, 1.)
                        })
                        .cursor_pointer()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(super::icons::icon(
                                    visuals::source_icon(source),
                                    16.,
                                    if selected {
                                        p.accent_graphic
                                    } else {
                                        p.secondary_ink
                                    },
                                ))
                                .child(controls.button(
                                    btn_id,
                                    source.label(),
                                    Action::Source(source),
                                    true,
                                    Some(selected),
                                )),
                        )
                        .child(spoken_caption(source.detail(), p))
                        .on_click(move |_, _, _| {
                            let _ =
                                card_tx.try_send(super::Action::Meeting(Action::Source(source)));
                        })
                })),
        )
        .child(spoken_caption("Applies to your next meeting.", p))
        .child(controls.toggle(
            "settings-mic",
            "Include my microphone",
            Action::ToggleMic,
            prefs.include_mic,
            true,
        ))
        .child(row().children(Language::ALL.map(|language| {
            controls.button(
                match language {
                    Language::English => "settings-lang-en",
                    Language::Thai => "settings-lang-th",
                },
                language.label(),
                Action::Language(language),
                true,
                Some(prefs.language == language),
            )
        })))
        .child(controls.toggle(
            "settings-follow",
            "Follow latest speech",
            Action::ToggleFollow,
            prefs.follow_live,
            true,
        ));
    if show_panel_links {
        body = body.child(caption("RELATED PAGES", p)).child(
            row()
                .child(controls.button(
                    "settings-open-transcript",
                    "Open transcript",
                    Action::Transcript,
                    true,
                    None,
                ))
                .child(controls.button(
                    "settings-open-translation",
                    "Meeting translation",
                    Action::Translation,
                    true,
                    None,
                )),
        );
    }
    if let Some(error) = notice {
        body = body.child(
            div()
                .id("meeting-defaults-alert")
                .role(Role::Alert)
                .text_color(rgb(p.danger_ink))
                .child(error.to_owned()),
        );
    } else {
        body = body.child(spoken_caption(
            "Source and microphone apply to the next meeting. System audio requires macOS 14.2+. Follow latest speech applies live; language applies to Translation.",
            p,
        ));
    }
    body
}

fn settings_panel(
    prefs: &Preferences,
    notice: Option<&str>,
    state: &State,
    tx: &Sender<super::Action>,
    p: ShellPalette,
) -> Stateful<Div> {
    let mut body = column().gap_3();
    if let Some(room) = state.meeting.room.as_ref().filter(|r| r.active()) {
        if room.capture() && room.capture_choice().is_some() {
            body = body.child(Controls { tx, palette: p }.capture_options(state, room));
        } else {
            body = body.child(caption(
                format!(
                    "Current source: {}. Defaults apply to the next meeting.",
                    room.capture_label()
                ),
                p,
            ));
        }
    }
    body = body.child(meeting_defaults_body(prefs, notice, tx, p, true));
    scroll_panel("meeting-settings-scroll", body)
}

struct NotesAsk<'a> {
    query: &'a str,
    notice: Option<&'a str>,
    field: Option<Div>,
}

#[cfg(test)]
fn notes(
    view: &View,
    screen: Screen,
    scroll: &ScrollHandle,
    tx: &Sender<super::Action>,
    p: ShellPalette,
) -> Stateful<Div> {
    notes_with_ask(
        view,
        screen,
        NotesAsk {
            query: "",
            notice: None,
            field: None,
        },
        scroll,
        tx,
        p,
    )
}

fn notes_with_ask(
    view: &View,
    screen: Screen,
    ask: NotesAsk<'_>,
    scroll: &ScrollHandle,
    tx: &Sender<super::Action>,
    p: ShellPalette,
) -> Stateful<Div> {
    let controls = Controls { tx, palette: p };
    let mut body = column().gap_3();
    if screen == Screen::Ask {
        body = body
            .child(caption("ASK ABOUT MEETING · READ ONLY", p))
            .child("Read-only answers quote the loaded transcript and Meet chat. No tools run.");
        if view.notes.as_ref().is_none_or(|n| n.segments.is_empty()) {
            body = body.child(
                "No transcript evidence yet. Missing evidence will be reported instead of guessed.",
            );
        }
    }
    if let Some(notes) = &view.notes {
        let segments = notes.segments.as_slice();
        body = body.child(caption("SUMMARY", p)).child(
            notes
                .summary
                .clone()
                .unwrap_or_else(|| "No summary reported.".into()),
        );
        let decisions: Vec<_> = notes
            .findings
            .iter()
            .filter(|item| !item.is_question())
            .collect();
        let questions: Vec<_> = notes
            .findings
            .iter()
            .filter(|item| item.is_question())
            .collect();
        let mut card_index = 0usize;
        for (label, items) in [
            ("DECISIONS · FINDINGS", decisions),
            (
                "ACTIONS · PROPOSALS",
                notes.proposals.iter().collect::<Vec<_>>(),
            ),
            ("OPEN QUESTIONS", questions),
        ] {
            body = body.child(caption(label, p));
            if items.is_empty() {
                body = body.child("None reported.");
            }
            for item in items {
                body = body.child(idle::render_note_card(card_index, item, segments, tx, p));
                card_index += 1;
            }
        }
        if let Some(plan) = &notes.plan {
            body = body
                .child(caption("PLAN", p))
                .child(idle::meeting_words(plan.clone()));
        }
    } else {
        body = body.child("No meeting notes available.");
    }
    if let Some(field) = ask.field {
        let segments = view
            .notes
            .as_ref()
            .map_or(&[][..], |n| n.segments.as_slice());
        let matches = visuals::match_evidence(segments, ask.query);
        let mut ask_box = column()
            .gap(px(8.))
            .pt(px(10.))
            .border_t_1()
            .border_color(rgb(p.divider))
            .child(caption("ASK ABOUT MEETING · READ ONLY", p))
            .child(
                row()
                    .gap(px(8.))
                    .child(div().flex_1().min_w(px(160.)).child(field))
                    .child(controls.button("ask-send", "Ask", Action::SubmitAsk, true, Some(true))),
            );
        if let Some(msg) = ask.notice {
            ask_box = ask_box.child(caption(msg.to_owned(), p));
        }
        for seg in matches {
            ask_box = ask_box.child(idle::answer_excerpt(seg, &controls));
        }
        body = body.child(ask_box);
    }
    reading_region(
        scroll_panel("meeting-notes-scroll", body),
        scroll,
        "Meeting notes, read only",
        p,
    )
}

#[cfg(feature = "visual-fixture")]
pub(super) fn verify_stopped_recap_sync(
    cx: &mut gpui::AsyncApp,
    output: &std::path::Path,
) -> Result<(), String> {
    use gpui::{Bounds, WindowHandle, px, size};

    struct TestApp(Arc<std::sync::Mutex<Arc<State>>>);
    impl Application for TestApp {
        fn submit(&self, _: Intent) -> Result<(), &'static str> {
            Ok(())
        }
        fn snapshot(&self) -> Arc<State> {
            self.0.lock().unwrap().clone()
        }
        fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
            (ui::Connection::default(), Vec::new())
        }
        fn shutdown(&self) {}
    }

    let test_root = output.join(format!(
        "meeting-recap-sync-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _ = std::fs::create_dir_all(&test_root);
    let dir = test_root.to_string_lossy().into_owned();
    let layout = test_root.join("layout.json");
    let active_state = State {
        page: Page::Chat,
        meeting: View {
            directory: dir.clone(),
            room: Some(Room {
                meeting_id: Some("meet_a".into()),
                session_id: Some("ses_a".into()),
                title: Some("Release sync".into()),
                phase: "listening".into(),
                ..Default::default()
            }),
            notes: Some(Arc::new(crate::meeting::Notes {
                meeting_id: "meet_a".into(),
                summary: Some("Live summary kept on stop.".into()),
                segments: vec![crate::meeting::Segment {
                    id: "seg-live".into(),
                    text: "Mac build is green.".into(),
                    source: Some("remote".into()),
                    start_ms: Some(12_000),
                    ..Default::default()
                }],
                ..Default::default()
            })),
            ..Default::default()
        },
        ..Default::default()
    };
    let shared = Arc::new(std::sync::Mutex::new(Arc::new(active_state.clone())));
    let app = Rc::new(TestApp(shared.clone()));
    let dir_for_panel = dir.clone();
    let bounds = cx.update(|cx| Bounds::centered(None, size(px(1000.), px(600.)), cx));
    let root: WindowHandle<Root> = cx
        .open_window(
            super::visual_fixture::scene_window(bounds),
            move |window, cx| {
                cx.new(|cx| {
                    crate::fonts::register(cx.text_system()).expect("fixture fonts");
                    let mut desktop = Desktop::new_window(
                        app,
                        layout,
                        Some(Panel::new(Some(dir_for_panel))),
                        window,
                        cx,
                    )
                    .expect("meeting desktop");
                    desktop.state = Arc::new(active_state);
                    desktop.companion.state.open = true;
                    if let Some(panel) = desktop.meeting.as_mut() {
                        panel.tab = Tab::Transcript;
                        panel.screen = Screen::Live;
                    }
                    Root(Some(desktop))
                })
            },
        )
        .map_err(|error| error.to_string())?;

    let outcome = (|| -> Result<(), String> {
        super::visual_fixture::draw_scene(root.into(), cx)?;
        if super::visual_fixture::probe("meeting-transcript").is_none() {
            return Err("live meeting missing meeting-transcript".into());
        }
        if super::visual_fixture::probe("meeting-notes").is_none() {
            return Err("live meeting missing meeting-notes".into());
        }

        root.update(cx, |root, window, cx| {
            let desktop = root.0.as_mut().unwrap();
            let mut stopped = (*desktop.state).clone();
            stopped.meeting.room.as_mut().unwrap().phase = "left".into();
            stopped.meeting.selected_recent = Some(crate::meeting::Recent {
                meeting_id: "meet_a".into(),
                session_id: Some("ses_a".into()),
                title: "Release sync".into(),
                status: "stopped".into(),
                created_at: "Today".into(),
                updated_at: "Now".into(),
                elapsed_ms: Some(12_000),
            });
            stopped.meeting.recent_notes = stopped.meeting.notes.clone();
            let next = Arc::new(stopped);
            *shared.lock().unwrap() = next.clone();
            desktop.sync_meeting(&next, window, cx);
            desktop.state = next;
            let panel = desktop.meeting.as_ref().unwrap();
            if panel.screen != Screen::Recap {
                return Err("stopped meeting did not default to Screen::Recap".into());
            }
            if !matches!(panel.tab, Tab::Notes) {
                return Err("stopped meeting did not default to Tab::Notes".into());
            }
            if !panel.refresh_recap {
                return Err("stopped meeting did not request recap refresh".into());
            }
            if desktop.shown_frames(window)[1].is_some() {
                return Err("stopped meeting left inspector frame open".into());
            }
            cx.notify();
            Ok::<_, String>(())
        })
        .map_err(|error| error.to_string())??;
        super::visual_fixture::draw_scene(root.into(), cx)?;
        if super::visual_fixture::probe("meeting-recap-summary").is_none() {
            return Err("stopped meeting missing meeting-recap-summary".into());
        }
        if super::visual_fixture::probe("meeting-open-recap").is_some() {
            return Err("stopped meeting exposed meeting-open-recap".into());
        }
        if super::visual_fixture::probe("meeting-transcript").is_some() {
            return Err("stopped meeting exposed meeting-transcript".into());
        }
        for required in [
            "meeting-back-chat",
            "meeting-recap-tab-transcript",
            "meeting-recap-tab-bookmarks",
            "meeting-recap-ask-bar",
            "meeting-notes-pane",
            "meeting-copy-summary",
            "meeting-recap-export",
        ] {
            if super::visual_fixture::probe(required).is_none() {
                return Err(format!("stopped meeting missing {required}"));
            }
        }
        if super::visual_fixture::probe("meeting-copy-transcript").is_some() {
            return Err("stopped meeting duplicated Copy transcript outside Export".into());
        }
        root.update(cx, |root, _, cx| {
            let desktop = root.0.as_mut().unwrap();
            desktop.meeting.as_mut().unwrap().export_menu_open = true;
            cx.notify();
        })
        .map_err(|error| error.to_string())?;
        super::visual_fixture::draw_scene(root.into(), cx)?;
        if super::visual_fixture::probe("meeting-export-transcript-txt").is_none() {
            return Err("stopped meeting missing Export > Full transcript".into());
        }
        root.update(cx, |root, _, cx| {
            let desktop = root.0.as_mut().unwrap();
            desktop.meeting.as_mut().unwrap().export_menu_open = false;
            cx.notify();
        })
        .map_err(|error| error.to_string())?;
        super::visual_fixture::draw_scene(root.into(), cx)?;
        let notes_rect = super::visual_fixture::probe("meeting-notes-pane").unwrap();
        let ask_rect = super::visual_fixture::probe("meeting-recap-ask-bar").unwrap();
        if ask_rect[0] < notes_rect[0] - 1.
            || ask_rect[0] + ask_rect[2] > notes_rect[0] + notes_rect[2] + 1.
        {
            return Err(format!(
                "stopped meeting ask bar outside right notes pane: ask={ask_rect:?} notes={notes_rect:?}"
            ));
        }
        for forbidden in [
            "meeting-url",
            "meeting-join",
            "meeting-start",
            "meeting-speak",
        ] {
            if super::visual_fixture::probe(forbidden).is_some() {
                return Err(format!("stopped meeting exposed {forbidden}"));
            }
        }

        root.update(cx, |root, window, cx| {
            let desktop = root.0.as_mut().unwrap();
            let mut other = (*desktop.state).clone();
            other.meeting.room = Some(Room {
                meeting_id: Some("meet_b".into()),
                session_id: Some("ses_b".into()),
                title: Some("Follow-up".into()),
                phase: "left".into(),
                ..Default::default()
            });
            other.meeting.notes = Some(Arc::new(crate::meeting::Notes {
                meeting_id: "meet_b".into(),
                summary: Some("Second meeting summary.".into()),
                ..Default::default()
            }));
            other.meeting.selected_recent = Some(crate::meeting::Recent {
                meeting_id: "meet_b".into(),
                session_id: Some("ses_b".into()),
                title: "Follow-up".into(),
                status: "stopped".into(),
                created_at: "Today".into(),
                updated_at: "Now".into(),
                elapsed_ms: Some(30_000),
            });
            other.meeting.recent_notes = other.meeting.notes.clone();
            let next = Arc::new(other);
            *shared.lock().unwrap() = next.clone();
            desktop.sync_meeting(&next, window, cx);
            desktop.state = next;
            let panel = desktop.meeting.as_ref().unwrap();
            if panel.screen != Screen::Recap {
                return Err("second stopped meeting did not default to Screen::Recap".into());
            }
            if !matches!(panel.tab, Tab::Notes) {
                return Err("second stopped meeting did not default to Tab::Notes".into());
            }
            if !panel.refresh_recap {
                return Err("second stopped meeting did not request recap refresh".into());
            }
            if desktop.shown_frames(window)[1].is_some() {
                return Err("second stopped meeting left inspector frame open".into());
            }
            cx.notify();
            Ok::<_, String>(())
        })
        .map_err(|error| error.to_string())??;
        super::visual_fixture::draw_scene(root.into(), cx)?;
        if super::visual_fixture::probe("meeting-recap-summary").is_none() {
            return Err("second stopped meeting missing meeting-recap-summary".into());
        }
        if super::visual_fixture::probe("meeting-open-recap").is_some() {
            return Err("second stopped meeting exposed meeting-open-recap".into());
        }

        root.update(cx, |root, window, cx| {
            let desktop = root.0.as_mut().unwrap();
            let mut explicit = (*desktop.state).clone();
            explicit.meeting.selected_recent = Some(crate::meeting::Recent {
                meeting_id: "meet_other".into(),
                session_id: Some("ses_other".into()),
                title: "Explicit history".into(),
                status: "stopped".into(),
                created_at: "Yesterday".into(),
                updated_at: "Now".into(),
                elapsed_ms: Some(45_000),
            });
            explicit.meeting.recent_notes = Some(Arc::new(crate::meeting::Notes {
                meeting_id: "meet_other".into(),
                summary: Some("Explicit history summary.".into()),
                ..Default::default()
            }));
            let next = Arc::new(explicit);
            *shared.lock().unwrap() = next.clone();
            desktop.state = next;
            let panel = desktop.meeting.as_mut().unwrap();
            panel.tab = Tab::Notes;
            panel.screen = Screen::Recap;
            if desktop.shown_frames(window)[1].is_some() {
                return Err("explicit selection left inspector frame open".into());
            }
            cx.notify();
            Ok::<_, String>(())
        })
        .map_err(|error| error.to_string())??;
        super::visual_fixture::draw_scene(root.into(), cx)?;
        if super::visual_fixture::probe("meeting-recap-summary").is_none() {
            return Err("explicit selection missing meeting-recap-summary".into());
        }
        root.update(cx, |root, _, _| {
            let desktop = root.0.as_ref().unwrap();
            let selected_id = desktop
                .state
                .meeting
                .selected_recent
                .as_ref()
                .map(|item| item.meeting_id.as_str());
            if selected_id != Some("meet_other") {
                return Err(format!(
                    "explicit selected_recent changed to {selected_id:?}"
                ));
            }
            let shown_id = displayed_notes(&desktop.state.meeting).map(|n| n.meeting_id.as_str());
            if shown_id != Some("meet_other") {
                return Err(format!("displayed_notes changed to {shown_id:?}"));
            }
            Ok::<_, String>(())
        })
        .map_err(|error| error.to_string())??;

        root.update(cx, |root, _, cx| {
            let desktop = root.0.as_mut().unwrap();
            let panel = desktop.meeting.as_mut().unwrap();
            panel.tab = Tab::Transcript;
            panel.screen = Screen::Recap;
            cx.notify();
        })
        .map_err(|error| error.to_string())?;
        super::visual_fixture::draw_scene(root.into(), cx)?;
        for required in [
            "meeting-transcript",
            "meeting-open-recap",
            "meeting-back-chat",
        ] {
            if super::visual_fixture::probe(required).is_none() {
                return Err(format!("recap transcript view missing {required}"));
            }
        }

        root.update(cx, |root, window, cx| {
            let desktop = root.0.as_mut().unwrap();
            let mut history = (*desktop.state).clone();
            history.meeting.room = None;
            history.meeting.notes = None;
            history.meeting.selected_recent = Some(crate::meeting::Recent {
                meeting_id: "meet_hist".into(),
                session_id: Some("ses_h".into()),
                title: "Historical sync".into(),
                status: "stopped".into(),
                created_at: "Today".into(),
                updated_at: "Now".into(),
                elapsed_ms: Some(60_000),
            });
            history.meeting.recent_notes = Some(Arc::new(crate::meeting::Notes {
                meeting_id: "meet_hist".into(),
                summary: Some("Saved history summary.".into()),
                ..Default::default()
            }));
            let next = Arc::new(history);
            *shared.lock().unwrap() = next.clone();
            desktop.state = next;
            let panel = desktop.meeting.as_mut().unwrap();
            panel.tab = Tab::Notes;
            panel.screen = Screen::Recap;
            if desktop.shown_frames(window)[1].is_some() {
                return Err("history-only recap left inspector frame open".into());
            }
            cx.notify();
            Ok::<_, String>(())
        })
        .map_err(|error| error.to_string())??;
        super::visual_fixture::draw_scene(root.into(), cx)?;
        if super::visual_fixture::probe("meeting-recap-summary").is_none() {
            return Err("history-only recap missing meeting-recap-summary".into());
        }
        if super::visual_fixture::probe("meeting-back-chat").is_none() {
            return Err("history-only recap missing meeting-back-chat".into());
        }
        Ok(())
    })();

    let _ = root.update(cx, |_, window, _| window.remove_window());
    let _ = std::fs::remove_dir_all(&test_root);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_uses_the_selected_session_not_the_first_repository_or_previous_session() {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.directories = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: ["/alpha", "/beta"]
                .map(|path| ui::Directory {
                    path: path.into(),
                    name: path.into(),
                })
                .to_vec(),
        });
        let mut draft = DraftEditor::default();
        draft.directory = Some("/alpha".into());
        state.chat.selected_session = Some("ses_b".into());
        state.chat.session = Some(ui::SessionRow {
            id: "ses_b".into(),
            title: "B".into(),
            directory: Some("/beta".into()),
            parent_id: None,
            origin: None,
            activity: 1,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        assert_eq!(meeting_location(&state, &draft).as_deref(), Some("/beta"));
        state.chat.selected_session = Some("ses_c".into());
        assert_eq!(meeting_location(&state, &draft), None);
        state.chat.selected_session = None;
        state.chat.session = None;
        assert_eq!(meeting_location(&state, &draft).as_deref(), Some("/alpha"));
    }

    #[test]
    fn start_recording_ignores_a_closed_meet_link_and_keeps_the_selected_host_source() {
        let mut panel = Panel::new(Some("/synthetic".into()));
        let prefs = Preferences {
            source: SourceKind::MeetTab,
            include_mic: true,
            ..Default::default()
        };
        let link = "abc-defg-hij";
        panel.link_editor_open = true;
        assert!(panel.start_recording("invalid", &prefs).is_err());
        assert!(matches!(
            panel.start_recording(link, &prefs),
            Ok(Command::Start(_, Some(join))) if join.url == "https://meet.google.com/abc-defg-hij"
        ));
        panel.link_editor_open = false;
        for hidden in [link, "invalid"] {
            assert!(matches!(
                panel.start_recording(hidden, &prefs),
                Ok(Command::StartCapture(CaptureChoice {
                    source: SourceKind::MeetTab,
                    include_mic: true,
                }))
            ));
        }
    }

    #[test]
    fn a_chosen_meeting_page_stays_when_an_ended_meeting_loads() {
        for (open, shown) in [
            (Screen::Translation, Screen::Translation),
            (Screen::Sources, Screen::Sources),
            (Screen::Ask, Screen::Ask),
            (Screen::Live, Screen::Recap),
            (Screen::Home, Screen::Recap),
        ] {
            let mut panel = Panel::new(None);
            panel.screen = open;
            panel.tab = open.tab();
            panel.follow_meeting(Screen::Live);
            panel.follow_meeting(Screen::Recap);
            assert_eq!(panel.screen.label(), shown.label(), "from {}", open.label());
            assert!(panel.tab == shown.tab(), "tab from {}", open.label());
        }
    }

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
                    None,
                ))
                .child(controls.button("speak", "Speak in Meet", Action::Review, false, None))
                .child(transcript(
                    &self.2,
                    Screen::Live,
                    None,
                    &HashSet::new(),
                    &self.1,
                    &self.0,
                    p,
                ))
        }
    }

    struct SettingsPage(Sender<super::super::Action>);

    impl Render for SettingsPage {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let p = presentation::shell_palette("dark", true);
            gpui_view::begin_frame(p, false);
            meeting_settings_page(&Preferences::default(), None, &self.0, false, p)
        }
    }

    #[gpui::test]
    fn the_settings_page_leads_to_meetings_recaps_and_translation(cx: &mut gpui::TestAppContext) {
        let (tx, rx) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| SettingsPage(tx.clone()));
        cx.run_until_parked();
        for (control, screen) in [
            ("settings-meetings-history", 23),
            ("settings-meetings-translation", 113),
        ] {
            let button = cx.debug_bounds(control).unwrap();
            cx.simulate_click(button.center(), gpui::Modifiers::none());
            let Ok(super::super::Action::Meeting(Action::OpenScreen(opened))) = rx.try_recv()
            else {
                panic!("{control} must open a meeting screen");
            };
            assert_eq!(opened, screen);
        }
        assert!(rx.is_empty());
    }

    #[gpui::test]
    fn the_meeting_settings_offer_segmented_sources_and_switches(cx: &mut gpui::TestAppContext) {
        let (tx, rx) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| SettingsPage(tx.clone()));
        cx.run_until_parked();
        let system = cx.debug_bounds("meeting-source-system").unwrap();
        let tab = cx.debug_bounds("meeting-source-tab").unwrap();
        assert_eq!(system.origin.y, tab.origin.y);
        cx.simulate_click(tab.center(), gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::Action::Meeting(Action::Source(
                SourceKind::MeetTab
            )))
        ));
        let microphone = cx.debug_bounds("meeting-settings-mic").unwrap();
        cx.simulate_click(microphone.center(), gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::Action::Meeting(Action::ToggleMic))
        ));
        let language = cx.debug_bounds("meeting-transcript-language").unwrap();
        cx.simulate_click(language.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let thai = cx.debug_bounds("meeting-settings-lang-th").unwrap();
        cx.simulate_click(thai.center(), gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::Action::Meeting(Action::Language(
                Language::Thai
            )))
        ));
    }

    #[test]
    fn meeting_host_consent_states_offer_only_meaningful_actions() {
        for (state, phase, label, action) in [
            (
                CaptureState::Pending,
                "ready",
                "Awaiting host consent",
                Some("Open consent"),
            ),
            (
                CaptureState::Denied,
                "ready",
                "Sharing declined",
                Some("Retry"),
            ),
            (
                CaptureState::Unavailable,
                "ready",
                "Audio unavailable",
                Some("Retry"),
            ),
            (
                CaptureState::Silent,
                "listening",
                "Waiting for audio",
                Some("Pause"),
            ),
            (
                CaptureState::Flowing,
                "listening",
                "Live · listening",
                Some("Pause"),
            ),
            (CaptureState::Paused, "listening", "Paused", Some("Resume")),
            (
                CaptureState::Lost,
                "reconnecting",
                "Audio disconnected",
                Some("Retry"),
            ),
        ] {
            let room = Room {
                meeting_id: Some("consent".into()),
                phase: phase.into(),
                mode: "listen".into(),
                capture_state: Some(state),
                source: Some("meet-tab".into()),
                include_mic: Some(false),
                ..Default::default()
            };
            assert_eq!(capture_status(&room, room.has_audio(None, None)), label);
            assert_eq!(primary_action(&room).map(|(_, label, _)| label), action);
        }
    }

    #[gpui::test]
    fn meeting_capture_source_and_microphone_actions_are_bound_to_the_current_room(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Sources(Sender<super::super::Action>, State);
        impl Render for Sources {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = presentation::shell_palette("dark", true);
                gpui_view::begin_frame(palette, false);
                let controls = Controls {
                    tx: &self.0,
                    palette,
                };
                let room = self.1.meeting.room.as_ref().unwrap();
                column()
                    .children(controls.primary(&self.1, room, ""))
                    .child(controls.capture_options(&self.1, room))
            }
        }
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 1,
        };
        state.meeting.connection = Some(5);
        state.meeting.directory = "/synthetic".into();
        state.meeting.room = Some(Room {
            meeting_id: Some("room-42".into()),
            session_id: Some("ses_active".into()),
            mode: "listen".into(),
            phase: "ready".into(),
            source: Some("meet-tab".into()),
            include_mic: Some(false),
            capture_state: Some(CaptureState::Pending),
            ..Default::default()
        });
        let (tx, rx) = async_channel::unbounded();
        let (scene, cx) = cx.add_window_view(move |_, _| Sources(tx, state));
        cx.run_until_parked();
        assert!(rx.is_empty());
        for (id, source, mic) in [
            ("meeting-consent", SourceKind::MeetTab, false),
            ("meeting-switch-source", SourceKind::SystemAudio, false),
            ("meeting-switch-mic", SourceKind::MeetTab, true),
        ] {
            let button = cx.debug_bounds(id).unwrap();
            cx.simulate_click(button.center(), gpui::Modifiers::none());
            let Ok(super::super::Action::Meeting(Action::Submit(req))) = rx.try_recv() else {
                panic!("one host offer expected")
            };
            assert_eq!(req.revision, 5);
            assert_eq!(req.id.as_deref(), Some("room-42"));
            assert!(
                matches!(req.command, Command::Control(Control::Capture(choice)) if choice.source==source && choice.include_mic==mic)
            );
            assert!(rx.is_empty());
        }
        scene.update(cx, |scene, cx| {
            scene.1.meeting.connection = None;
            cx.notify();
        });
        cx.run_until_parked();
        for id in [
            "meeting-consent",
            "meeting-switch-source",
            "meeting-switch-mic",
        ] {
            let button = cx.debug_bounds(id).unwrap();
            cx.simulate_click(button.center(), gpui::Modifiers::none());
            assert!(rx.is_empty());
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
                        ..Default::default()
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
                    ..Default::default()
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

    #[gpui::test]
    fn meeting_follow_live_off_holds_bottom_position_on_new_segments(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let scroll = ScrollHandle::new();
        let notes = |count: u64| crate::meeting::Notes {
            segments: (0..count)
                .map(|n| crate::meeting::Segment {
                    id: n.to_string(),
                    text: format!("Line {n}"),
                    source: Some("remote".into()),
                    start_ms: Some(n * 1000),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let initial = View {
            notes: Some(Arc::new(notes(80))),
            ..Default::default()
        };
        let (scene, cx) = cx.add_window_view(|_, _| Scene(tx, scroll.clone(), initial));
        cx.run_until_parked();
        scroll.scroll_to_bottom();
        scene.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let before = scroll.offset();
        let before_max = scroll.max_offset().y;
        assert!(
            before_max > px(0.) && before.y == -before_max,
            "transcript must start scrolled to the bottom"
        );
        scene.update(cx, |scene, cx| {
            let next = View {
                notes: Some(Arc::new(notes(100))),
                ..Default::default()
            };
            anchor_transcript_with_follow(&scene.1, &scene.2, &next, false);
            scene.2 = next;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            scroll.max_offset().y > before_max,
            "new segments must extend the transcript"
        );
        assert_eq!(scroll.offset(), before);
        assert!(rx.is_empty());
    }

    #[gpui::test]
    fn transcript_reuses_the_partial_identity_for_the_final_row_without_duplicate_controls(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let mut view = View {
            room: Some(Room {
                phase: "listening".into(),
                meeting_id: Some("meet_one".into()),
                partial_transcript: Some("First words".into()),
                partial_segment_id: Some("item1".into()),
                partial_start_ms: Some(78000),
                ..Default::default()
            }),
            ..Default::default()
        };
        let (scene, cx) = cx.add_window_view(|_, _| Scene(tx, ScrollHandle::new(), view.clone()));
        cx.run_until_parked();
        assert!(cx.debug_bounds("meeting-segment-item1").is_some());
        assert!(cx.debug_bounds("meeting-partial-item1").is_some());
        assert!(cx.debug_bounds("meeting-byline-item1").is_none());
        view.notes = Some(Arc::new(crate::meeting::Notes {
            meeting_id: "meet_one".into(),
            segments: vec![crate::meeting::Segment {
                id: "item1".into(),
                text: "First words finalized".into(),
                source: Some("remote".into()),
                start_ms: Some(78000),
                ..Default::default()
            }],
            ..Default::default()
        }));
        scene.update(cx, |scene, cx| {
            scene.2 = view;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("meeting-segment-item1").is_some());
        assert!(cx.debug_bounds("meeting-partial-item1").is_none());
        assert!(cx.debug_bounds("meeting-byline-item1").is_some());
        assert!(rx.is_empty());
    }

    #[test]
    fn meeting_screen_mapping_routes_all_meeting_ids_and_ignores_others() {
        let expected = [
            (23, Screen::Home, Tab::Transcript, "Meeting home"),
            (24, Screen::Live, Tab::Transcript, "Live transcript"),
            (25, Screen::Paused, Tab::Transcript, "Pause & resume"),
            (26, Screen::Ask, Tab::Notes, "Ask about meeting"),
            (27, Screen::Recap, Tab::Notes, "Recap & actions"),
            (42, Screen::Sources, Tab::Settings, "Meeting sources"),
            (
                47,
                Screen::Disconnected,
                Tab::Transcript,
                "Disconnected audio",
            ),
            (
                113,
                Screen::Translation,
                Tab::Translation,
                "Meeting translation",
            ),
            (
                114,
                Screen::Empty,
                Tab::Transcript,
                "Meeting without speech",
            ),
        ];
        for (id, screen, tab, label) in expected {
            let mapped = Screen::from_id(id).expect("meeting screen ID must map");
            assert_eq!(mapped, screen);
            assert!(mapped.tab() == tab);
            assert_eq!(mapped.label(), label);
        }
        for other in [0, 1, 22, 28, 41, 43, 46, 48, 57, 112, 115] {
            assert_eq!(Screen::from_id(other), None);
        }
    }

    #[test]
    fn recording_clock_excludes_pauses_and_disconnected_time() {
        let mut clock = RecordingClock::default();
        let now = Instant::now();
        clock.update(true, now);
        clock.update(false, now + Duration::from_secs(3));
        assert_eq!(
            clock.elapsed(now + Duration::from_secs(20)),
            Duration::from_secs(3)
        );
        clock.update(true, now + Duration::from_secs(21));
        clock.update(false, now + Duration::from_secs(23));
        assert_eq!(
            clock.elapsed(now + Duration::from_secs(30)),
            Duration::from_secs(5)
        );
    }

    #[test]
    fn meeting_capture_requires_current_speech_not_chat_or_a_gap() {
        let mut room = Room {
            meeting_id: Some("m_a".into()),
            phase: "listening".into(),
            ..Default::default()
        };
        let mut notes = crate::meeting::Notes {
            meeting_id: "m_a".into(),
            ..Default::default()
        };
        let segment = |source: &str| crate::meeting::Segment {
            id: source.into(),
            text: "Timing check".into(),
            source: Some(source.into()),
            start_ms: Some(10_000),
            ..Default::default()
        };
        assert!(!room.has_audio(Some(&notes), None));
        notes.segments.push(segment("chat"));
        assert!(!room.has_audio(Some(&notes), None));
        notes.segments.push(segment("remote"));
        assert!(room.has_audio(Some(&notes), None));
        assert!(!room.has_audio(Some(&notes), Some("remote")));
        notes.meeting_id = "m_b".into();
        assert!(!room.has_audio(Some(&notes), None));
        notes.meeting_id = "m_a".into();
        notes.segments.push(segment("gap"));
        assert!(!room.has_audio(Some(&notes), None));
        room.partial_transcript = Some("in progress".into());
        assert!(room.has_audio(None, Some("remote")));
        room.reason = Some("Paused".into());
        assert!(!room.has_audio(Some(&notes), None));
        assert!(room.live_partial(None).is_none());
        room.reason = None;
        room.phase = "left".into();
        assert!(room.live_partial(None).is_none());
    }

    #[test]
    fn meeting_live_translate_active_matches_only_gemini_translate() {
        let translate = Room {
            live_provider: Some("google".into()),
            live_model: Some("gemini-4-live-translate".into()),
            ..Default::default()
        };
        let other = Room {
            live_provider: Some("openai".into()),
            live_model: Some("gpt-realtime".into()),
            ..Default::default()
        };
        assert!(translate.live_translate_active());
        assert!(!other.live_translate_active());
        assert!(!Room::default().live_translate_active());
    }

    #[gpui::test]
    fn meeting_transcript_segment_click_selects_segment_without_writes(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let initial = View {
            notes: Some(Arc::new(crate::meeting::Notes {
                segments: vec![crate::meeting::Segment {
                    id: "seg-42".into(),
                    text: "Selected line".into(),
                    source: Some("remote".into()),
                    start_ms: Some(12_000),
                    ..Default::default()
                }],
                ..Default::default()
            })),
            ..Default::default()
        };
        let (_, cx) =
            cx.add_window_view(move |_, _| Scene(tx.clone(), ScrollHandle::new(), initial.clone()));
        cx.run_until_parked();
        let bounds = cx
            .debug_bounds("meeting-line-seg-42")
            .expect("segment button must render");
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        let Ok(super::super::Action::Meeting(Action::SelectSegment(id))) = rx.try_recv() else {
            panic!("clicking a transcript segment must select it");
        };
        assert_eq!(id, "seg-42");
        assert!(rx.is_empty());
    }

    #[gpui::test]
    fn meeting_v3_surface_exposes_source_cards_note_cards_and_segment_bookmarks(
        cx: &mut gpui::TestAppContext,
    ) {
        struct V3Check(Sender<super::super::Action>, ScrollHandle, ScrollHandle);
        impl Render for V3Check {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let p = presentation::shell_palette("dark", true);
                gpui_view::begin_frame(p, false);
                let prefs = Preferences::default();
                let view = View {
                    notes: Some(Arc::new(crate::meeting::Notes {
                        meeting_id: "m-1".into(),
                        segments: vec![crate::meeting::Segment {
                            id: "seg-1".into(),
                            text: "The Mac build passed the smoke test.".into(),
                            source: Some("remote".into()),
                            start_ms: Some(407_000),
                            ..Default::default()
                        }],
                        summary: Some("Mac beta starts Monday.".into()),
                        findings: vec![crate::meeting::Finding {
                            status: "Decision".into(),
                            text: "Wait for crash report.".into(),
                            segment_ids: vec!["seg-1".into()],
                        }],
                        ..Default::default()
                    })),
                    ..Default::default()
                };
                column()
                    .size_full()
                    .child(meeting_defaults_body(&prefs, None, &self.0, p, true))
                    .child(transcript(
                        &view,
                        Screen::Live,
                        None,
                        &HashSet::new(),
                        &self.1,
                        &self.0,
                        p,
                    ))
                    .child(notes(&view, Screen::Ask, &self.2, &self.0, p))
            }
        }
        let (tx, _rx) = async_channel::unbounded();
        let (_, cx) = cx.add_window_view(move |_, _| {
            V3Check(tx.clone(), ScrollHandle::new(), ScrollHandle::new())
        });
        cx.run_until_parked();
        for probe in [
            "meeting-source-card-system-audio",
            "meeting-source-card-meet-tab",
            "meeting-byline-seg-1",
            "meeting-bookmark-seg-1",
            "meeting-note-card-0",
        ] {
            assert!(
                cx.debug_bounds(probe).is_some(),
                "expected v3 meeting probe {probe}"
            );
        }
    }

    #[test]
    fn meeting_match_evidence_returns_only_real_matches_without_guessing() {
        let segments = vec![
            crate::meeting::Segment {
                id: "s1".into(),
                text: "The Mac build passed the smoke test.".into(),
                source: Some("remote".into()),
                start_ms: Some(407_000),
                ..Default::default()
            },
            crate::meeting::Segment {
                id: "s2".into(),
                text: "Mina will share the crash report by Friday.".into(),
                source: Some("chat".into()),
                start_ms: Some(458_000),
                ..Default::default()
            },
        ];
        let gap = crate::meeting::Segment {
            source: Some("gap".into()),
            ..segments[0].clone()
        };
        assert!(visuals::match_evidence(&[gap], "smoke test").is_empty());
        assert!(visuals::match_evidence(&segments, "s2").is_empty());
        let hits = visuals::match_evidence(&segments, "crash report");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "s2");
        let keyword_hits = visuals::match_evidence(&segments, "Who owns the crash report?");
        assert_eq!(keyword_hits.len(), 1);
        assert_eq!(keyword_hits[0].id, "s2");
        assert!(visuals::match_evidence(&segments, "pricing").is_empty());
        assert!(visuals::match_evidence(&segments, "   ").is_empty());
    }

    #[gpui::test]
    fn meeting_idle_v3_views_cover_home_live_paused_ask_recap_without_forbidden_d100_controls(
        cx: &mut gpui::TestAppContext,
    ) {
        struct IdleGallery {
            screen: Screen,
            tx: Sender<super::super::Action>,
            bookmarks: HashSet<String>,
            recap_tab: RecapTab,
            source_picker_open: bool,
            notes_scroll: ScrollHandle,
        }
        impl Render for IdleGallery {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let p = presentation::shell_palette("dark", true);
                gpui_view::begin_frame(p, false);
                let prefs = Preferences::default();
                let controls = Controls {
                    tx: &self.tx,
                    palette: p,
                };
                let recents = vec![crate::meeting::Recent {
                    meeting_id: "m-rec-1".into(),
                    session_id: Some("ses-1".into()),
                    title: "Release planning".into(),
                    status: "Ended".into(),
                    created_at: "Today, 10:00".into(),
                    updated_at: "Just now".into(),
                    elapsed_ms: Some(506_000),
                }];
                let recent_notes = crate::meeting::Notes {
                    meeting_id: "m-rec-1".into(),
                    segments: vec![
                        crate::meeting::Segment {
                            id: "seg-a".into(),
                            text: "The Mac build passed testing.".into(),
                            source: Some("remote".into()),
                            start_ms: Some(407_000),
                            ..Default::default()
                        },
                        crate::meeting::Segment {
                            id: "seg-b".into(),
                            text: "Mina will share the crash report by Friday.".into(),
                            source: Some("chat".into()),
                            start_ms: Some(458_000),
                            ..Default::default()
                        },
                    ],
                    summary: Some("Beta starts Monday after crash report review.".into()),
                    plan: Some("Review startup latency Tuesday.".into()),
                    findings: vec![crate::meeting::Finding {
                        status: "Decision".into(),
                        text: "Start Mac beta on Monday.".into(),
                        segment_ids: vec!["seg-a".into()],
                    }],
                    proposals: vec![crate::meeting::Finding {
                        status: "Action item".into(),
                        text: "Mina shares crash report Friday.".into(),
                        segment_ids: vec!["seg-b".into()],
                    }],
                };
                let data = idle::IdleData {
                    screen: self.screen,
                    prefs: &prefs,
                    pref_notice: None,
                    readiness: "",
                    recents: &recents,
                    selected_recent: Some(&recents[0]),
                    recent_notes: Some(&recent_notes),
                    read_issue: None,
                    notice: None,
                    search_query: "",
                    transcript_query: "",
                    ask_query: "crash report",
                    ask_notice: Some("Matched 1 transcript line(s) locally."),
                    copy_notice: None,
                    start_notice: None,
                    recap_tab: self.recap_tab,
                    source_picker_open: self.source_picker_open,
                    link_editor_open: false,
                    export_menu_open: false,
                    transcript_search_open: false,
                    rename_open: false,
                    bookmarks: &self.bookmarks,
                    selected_segment: None,
                    ready: true,
                    connected: true,
                    has_directory: true,
                    busy: false,
                    reading: false,
                    animate: false,
                };
                let content = match self.screen {
                    Screen::Home => idle::render_home(&data, div(), None, &controls, None),
                    Screen::Live => idle::render_live_idle(&data, &controls),
                    Screen::Paused => idle::render_paused_idle(&data, &controls),
                    Screen::Ask => idle::render_ask_idle(&data, div(), &controls),
                    Screen::Recap => idle::render_recap_idle(
                        &data,
                        Some(div()),
                        None,
                        &self.notes_scroll,
                        &controls,
                        None,
                    ),
                    _ => unreachable!(),
                };
                scroll_panel("meeting-empty", content)
                    .debug_selector(|| "meeting-empty".into())
                    .size_full()
            }
        }
        let (tx, rx) = async_channel::unbounded();
        let mut marks = HashSet::new();
        marks.insert("seg-b".to_owned());
        let (view, cx) = cx.add_window_view(move |_, _| IdleGallery {
            screen: Screen::Home,
            tx: tx.clone(),
            bookmarks: marks,
            recap_tab: RecapTab::Transcript,
            source_picker_open: true,
            notes_scroll: ScrollHandle::new(),
        });
        cx.run_until_parked();
        for probe in [
            "meeting-empty",
            "meeting-home-hero",
            "meeting-ribbon",
            "meeting-home-source",
            "meeting-home-mic",
            "meeting-source-popover",
            "meeting-recent-section",
            "meeting-recents-refresh",
        ] {
            assert!(cx.debug_bounds(probe).is_some(), "home missing {probe}");
        }
        for forbidden in [
            "meeting-url",
            "meeting-join",
            "meeting-start",
            "meeting-speak",
        ] {
            assert!(
                cx.debug_bounds(forbidden).is_none(),
                "home must not expose {forbidden}"
            );
        }
        let tab = cx.debug_bounds("meeting-pick-tab").unwrap();
        cx.simulate_click(tab.center(), gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::Action::Meeting(Action::Source(
                SourceKind::MeetTab
            )))
        ));
        view.update(cx, |scene, cx| {
            scene.source_picker_open = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(rx.is_empty());
        let start = cx.debug_bounds("meeting-home-start").unwrap();
        cx.simulate_click(start.center(), gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::Action::Meeting(Action::StartRecording))
        ));
        assert!(rx.is_empty());
        let mic = cx.debug_bounds("meeting-home-mic").unwrap();
        cx.simulate_click(mic.center(), gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::Action::Meeting(Action::ToggleMic))
        ));

        for (screen, expected) in [
            (
                Screen::Live,
                &[
                    "meeting-head",
                    "meeting-controls-card",
                    "meeting-live-grid",
                    "meeting-transcript-pane",
                    "meeting-notes-pane",
                ][..],
            ),
            (
                Screen::Paused,
                &[
                    "meeting-head",
                    "meeting-controls-card",
                    "meeting-transcript-pane",
                    "meeting-notes-pane",
                ][..],
            ),
            (
                Screen::Ask,
                &[
                    "meeting-head",
                    "meeting-controls-card",
                    "meeting-ask-send",
                    "meeting-ask-cite-seg-b",
                ][..],
            ),
        ] {
            view.update(cx, |g, cx| {
                g.screen = screen;
                cx.notify();
            });
            cx.run_until_parked();
            for probe in expected {
                assert!(
                    cx.debug_bounds(probe).is_some(),
                    "{screen:?} missing {probe}"
                );
            }
            for forbidden in [
                "meeting-url",
                "meeting-join",
                "meeting-start",
                "meeting-speak",
            ] {
                assert!(
                    cx.debug_bounds(forbidden).is_none(),
                    "{screen:?} exposed {forbidden}"
                );
            }
        }

        view.update(cx, |g, cx| {
            g.screen = Screen::Recap;
            g.recap_tab = RecapTab::Bookmarks;
            cx.notify();
        });
        cx.run_until_parked();
        for probe in [
            "meeting-recap-summary",
            "meeting-recap-tab-transcript",
            "meeting-recap-tab-bookmarks",
            "meeting-copy-summary",
            "meeting-bookmark-seg-b",
        ] {
            assert!(cx.debug_bounds(probe).is_some(), "recap missing {probe}");
        }
        assert!(cx.debug_bounds("meeting-copy-transcript").is_none());
        assert!(
            cx.debug_bounds("meeting-bookmark-seg-a").is_none(),
            "bookmarks tab must hide unbookmarked segments"
        );
        let mark = cx.debug_bounds("meeting-bookmark-seg-b").unwrap();
        cx.simulate_click(mark.center(), gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::Action::Meeting(Action::ToggleBookmark(id))) if id == "seg-b"
        ));
    }

    #[gpui::test]
    fn meeting_v3_home_recap_translation_empty_and_live_tools_match_acceptance(
        cx: &mut gpui::TestAppContext,
    ) {
        struct ParityCheck {
            screen: Screen,
            tx: Sender<super::super::Action>,
            transcript_scroll: ScrollHandle,
            notes_scroll: ScrollHandle,
            translation_scroll: ScrollHandle,
        }
        impl Render for ParityCheck {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let p = presentation::shell_palette("dark", true);
                gpui_view::begin_frame(p, false);
                let prefs = Preferences::default();
                let controls = Controls {
                    tx: &self.tx,
                    palette: p,
                };
                let recent = crate::meeting::Recent {
                    meeting_id: "m-parity-1".into(),
                    session_id: Some("ses-1".into()),
                    title: "Release planning".into(),
                    status: "Ended".into(),
                    created_at: "Today, 10:00".into(),
                    updated_at: "Just now".into(),
                    elapsed_ms: Some(240_000),
                };
                let recent_notes = crate::meeting::Notes {
                    meeting_id: "m-parity-1".into(),
                    segments: vec![crate::meeting::Segment {
                        id: "seg-tr-1".into(),
                        text: "Let's test both voice providers.".into(),
                        source: Some("remote".into()),
                        start_ms: Some(16_000),
                        ..Default::default()
                    }],
                    summary: Some("Mac build passed smoke test.".into()),
                    plan: None,
                    findings: vec![
                        crate::meeting::Finding {
                            status: "Decision".into(),
                            text: "Hold public launch.".into(),
                            segment_ids: vec!["seg-tr-1".into()],
                        },
                        crate::meeting::Finding {
                            status: "Open question".into(),
                            text: "Expand beta past 50 users?".into(),
                            segment_ids: vec!["seg-tr-1".into()],
                        },
                    ],
                    proposals: vec![crate::meeting::Finding {
                        status: "Action item".into(),
                        text: "Mina shares crash report.".into(),
                        segment_ids: vec!["seg-tr-1".into()],
                    }],
                };
                let empty_with_notes = crate::meeting::Notes {
                    meeting_id: "m-empty-1".into(),
                    segments: Vec::new(),
                    summary: Some("Manual note retained despite silence.".into()),
                    ..Default::default()
                };
                let data = idle::IdleData {
                    screen: self.screen,
                    prefs: &prefs,
                    pref_notice: None,
                    readiness: "Ready",
                    recents: std::slice::from_ref(&recent),
                    selected_recent: Some(&recent),
                    recent_notes: Some(if self.screen == Screen::Empty {
                        &empty_with_notes
                    } else {
                        &recent_notes
                    }),
                    read_issue: None,
                    notice: None,
                    search_query: "",
                    transcript_query: "",
                    ask_query: "",
                    ask_notice: None,
                    copy_notice: None,
                    start_notice: None,
                    recap_tab: RecapTab::Transcript,
                    source_picker_open: false,
                    link_editor_open: false,
                    export_menu_open: false,
                    transcript_search_open: false,
                    rename_open: false,
                    bookmarks: &HashSet::new(),
                    selected_segment: None,
                    ready: true,
                    connected: true,
                    has_directory: true,
                    busy: false,
                    reading: false,
                    animate: false,
                };
                let reopened_view = View {
                    recent_notes: Some(Arc::new(recent_notes.clone())),
                    ..Default::default()
                };
                let live_view = View {
                    room: Some(Room {
                        meeting_id: Some("m-live-1".into()),
                        session_id: Some("ses-1".into()),
                        phase: "listening".into(),
                        mode: "when-addressed".into(),
                        ..Default::default()
                    }),
                    notes: Some(Arc::new(recent_notes.clone())),
                    ..Default::default()
                };
                match self.screen {
                    Screen::Home => {
                        idle::render_home(&data, div(), None, &controls, None).into_any_element()
                    }
                    Screen::Recap => idle::render_recap_idle(
                        &data,
                        None,
                        None,
                        &self.notes_scroll,
                        &controls,
                        None,
                    )
                    .into_any_element(),
                    Screen::Empty => idle::render_empty_idle(&data, &controls).into_any_element(),
                    Screen::Translation => translation_panel(
                        &reopened_view,
                        TranslationMode::Both,
                        prefs.language,
                        &self.translation_scroll,
                        &self.tx,
                        p,
                    )
                    .into_any_element(),
                    _ => transcript(
                        &live_view,
                        Screen::Live,
                        None,
                        &HashSet::new(),
                        &self.transcript_scroll,
                        &self.tx,
                        p,
                    )
                    .into_any_element(),
                }
            }
        }
        let (tx, rx) = async_channel::unbounded();
        let (view, cx) = cx.add_window_view(move |_, _| ParityCheck {
            screen: Screen::Home,
            tx: tx.clone(),
            transcript_scroll: ScrollHandle::new(),
            notes_scroll: ScrollHandle::new(),
            translation_scroll: ScrollHandle::new(),
        });
        cx.run_until_parked();
        for probe in [
            "meeting-home-start",
            "meeting-home-link",
            "meeting-home-mic",
        ] {
            assert!(
                cx.debug_bounds(probe).is_some(),
                "Screen::Home missing {probe}"
            );
        }

        view.update(cx, |v, cx| {
            v.screen = Screen::Recap;
            cx.notify();
        });
        cx.run_until_parked();
        for probe in ["meeting-recap-open-questions", "meeting-recap-export"] {
            assert!(
                cx.debug_bounds(probe).is_some(),
                "Screen::Recap missing {probe}"
            );
        }
        assert!(
            cx.debug_bounds("meeting-copy-transcript").is_none(),
            "Screen::Recap offers the transcript copy only under Export"
        );

        view.update(cx, |v, cx| {
            v.screen = Screen::Empty;
            cx.notify();
        });
        cx.run_until_parked();
        for probe in [
            "meeting-empty-capture-meta",
            "meeting-empty-retained-notes",
            "meeting-empty-new",
            "meeting-empty-sources",
        ] {
            assert!(
                cx.debug_bounds(probe).is_some(),
                "Screen::Empty missing {probe}"
            );
        }

        view.update(cx, |v, cx| {
            v.screen = Screen::Translation;
            cx.notify();
        });
        cx.run_until_parked();
        for probe in [
            "meeting-tr-lang-en",
            "meeting-tr-lang-th",
            "meeting-jump-seg-seg-tr-1",
            "meeting-tr-open-transcript",
        ] {
            assert!(
                cx.debug_bounds(probe).is_some(),
                "Screen::Translation missing {probe}"
            );
        }
        let open = cx.debug_bounds("meeting-tr-open-transcript").unwrap();
        cx.simulate_mouse_move(open.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("meeting-tr-open-transcript"), Some(open));
        assert!(rx.is_empty());
        cx.simulate_click(open.center(), gpui::Modifiers::none());
        assert!(matches!(
            rx.try_recv(),
            Ok(super::super::Action::Meeting(Action::Transcript))
        ));
        assert!(rx.is_empty());

        view.update(cx, |v, cx| {
            v.screen = Screen::Live;
            cx.notify();
        });
        cx.run_until_parked();
        for probe in [
            "meeting-transcript-search-toggle",
            "meeting-transcript-bookmarks",
            "meeting-transcript-lang",
        ] {
            assert!(
                cx.debug_bounds(probe).is_some(),
                "Screen::Live transcript missing {probe}"
            );
        }
    }

    #[gpui::test]
    fn meeting_compare159_v3_layout_removes_subnav_and_aligns_controls(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Compare159Check {
            screen: Screen,
            tx: Sender<super::super::Action>,
            notes_scroll: ScrollHandle,
            translation_scroll: ScrollHandle,
        }
        impl Render for Compare159Check {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let p = presentation::shell_palette("dark", true);
                gpui_view::begin_frame(p, false);
                let prefs = Preferences::default();
                let controls = Controls {
                    tx: &self.tx,
                    palette: p,
                };
                let recent = crate::meeting::Recent {
                    meeting_id: "m-cmp-1".into(),
                    session_id: Some("ses-1".into()),
                    title: "Release planning".into(),
                    status: "Ended".into(),
                    created_at: "Today, 10:00".into(),
                    updated_at: "Just now".into(),
                    elapsed_ms: Some(240_000),
                };
                let recent_notes = crate::meeting::Notes {
                    meeting_id: "m-cmp-1".into(),
                    segments: vec![crate::meeting::Segment {
                        id: "seg-cmp-1".into(),
                        text: "Let's test both voice providers.".into(),
                        source: Some("remote".into()),
                        start_ms: Some(16_000),
                        ..Default::default()
                    }],
                    summary: Some("Mac build passed smoke test.".into()),
                    plan: None,
                    findings: vec![crate::meeting::Finding {
                        status: "Decision".into(),
                        text: "Hold public launch.".into(),
                        segment_ids: vec!["seg-cmp-1".into()],
                    }],
                    proposals: vec![crate::meeting::Finding {
                        status: "Action item".into(),
                        text: "Mina shares crash report.".into(),
                        segment_ids: vec!["seg-cmp-1".into()],
                    }],
                };
                let data = idle::IdleData {
                    screen: self.screen,
                    prefs: &prefs,
                    pref_notice: None,
                    readiness: "Ready",
                    recents: std::slice::from_ref(&recent),
                    selected_recent: Some(&recent),
                    recent_notes: Some(&recent_notes),
                    read_issue: None,
                    notice: None,
                    search_query: "",
                    transcript_query: "",
                    ask_query: "",
                    ask_notice: None,
                    copy_notice: None,
                    start_notice: None,
                    recap_tab: RecapTab::Transcript,
                    source_picker_open: false,
                    link_editor_open: false,
                    export_menu_open: false,
                    transcript_search_open: false,
                    rename_open: false,
                    bookmarks: &HashSet::new(),
                    selected_segment: None,
                    ready: true,
                    connected: true,
                    has_directory: true,
                    busy: false,
                    reading: false,
                    animate: false,
                };
                let tr_view = View {
                    recent_notes: Some(Arc::new(recent_notes.clone())),
                    ..Default::default()
                };
                let body: AnyElement = match self.screen {
                    Screen::Home => {
                        idle::render_home(&data, div(), None, &controls, None).into_any_element()
                    }
                    Screen::Live => idle::render_live_idle(&data, &controls).into_any_element(),
                    Screen::Paused => idle::render_paused_idle(&data, &controls).into_any_element(),
                    Screen::Ask => {
                        idle::render_ask_idle(&data, div(), &controls).into_any_element()
                    }
                    Screen::Recap => idle::render_recap_idle(
                        &data,
                        None,
                        None,
                        &self.notes_scroll,
                        &controls,
                        None,
                    )
                    .into_any_element(),
                    Screen::Translation => translation_panel(
                        &tr_view,
                        TranslationMode::Both,
                        prefs.language,
                        &self.translation_scroll,
                        &self.tx,
                        p,
                    )
                    .into_any_element(),
                    Screen::Empty => idle::render_empty_idle(&data, &controls).into_any_element(),
                    _ => unreachable!(),
                };
                div().size_full().child(body)
            }
        }

        let (tx, _rx) = async_channel::unbounded();
        let (view, cx) = cx.add_window_view(move |_, _| Compare159Check {
            screen: Screen::Home,
            tx: tx.clone(),
            notes_scroll: ScrollHandle::new(),
            translation_scroll: ScrollHandle::new(),
        });
        cx.run_until_parked();

        for screen in [
            Screen::Home,
            Screen::Live,
            Screen::Paused,
            Screen::Ask,
            Screen::Recap,
            Screen::Translation,
            Screen::Empty,
        ] {
            view.update(cx, |v, cx| {
                v.screen = screen;
                cx.notify();
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("meeting-subnav").is_none(),
                "{screen:?} must not render non-v3 meeting-subnav"
            );
        }

        view.update(cx, |v, cx| {
            v.screen = Screen::Home;
            cx.notify();
        });
        cx.run_until_parked();
        let source_bounds = cx
            .debug_bounds("meeting-home-source")
            .expect("home source bounds");
        let start_bounds = cx
            .debug_bounds("meeting-home-start")
            .expect("home start bounds");
        assert!(
            start_bounds.origin.y >= source_bounds.bottom(),
            "Start recording CTA must sit below the compact source row"
        );
        assert!(
            start_bounds.size.height >= px(50.),
            "Start recording CTA must match v3 54px height"
        );
        assert!(
            cx.debug_bounds("meeting-idle-open-sources").is_none()
                && cx.debug_bounds("meeting-idle-open-translation").is_none(),
            "Home hero must not render non-v3 Audio sources / Translation button row"
        );

        view.update(cx, |v, cx| {
            v.screen = Screen::Paused;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("meeting-paused-label").is_some(),
            "Paused controls must show explicit Paused label"
        );
        assert!(
            cx.debug_bounds("meeting-idle-meter").is_none(),
            "Paused controls must hide live meter bars like v3"
        );

        view.update(cx, |v, cx| {
            v.screen = Screen::Recap;
            cx.notify();
        });
        cx.run_until_parked();
        let recap_notes = cx
            .debug_bounds("meeting-notes-pane")
            .expect("Recap right notes pane bounds");
        let recap_ask = cx
            .debug_bounds("meeting-recap-ask-bar")
            .expect("Recap notes card must include the v3 Ask about this meeting bar");
        assert!(
            recap_ask.origin.x >= recap_notes.origin.x - px(1.)
                && recap_ask.right() <= recap_notes.right() + px(1.),
            "Ask bar must stay inside the right notes pane, not centered across the body"
        );

        view.update(cx, |v, cx| {
            v.screen = Screen::Translation;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("meeting-tr-segmented").is_some(),
            "Translation screen must render v3 segmented Original/Translation/Both control"
        );

        view.update(cx, |v, cx| {
            v.screen = Screen::Empty;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("meeting-empty-band").is_some(),
            "Meeting without speech must render v3 hero band"
        );
    }
}

#[cfg(test)]
mod watch_tests {
    use super::*;

    #[test]
    fn a_view_without_a_running_meeting_reads_the_current_one_again() {
        assert!(next_read(None) == Command::Reload);
        assert!(next_read(Some(&Room::default())) == Command::Reload);
        assert_eq!(read_interval(None), Duration::from_secs(3));
        let mut room = Room {
            meeting_id: Some("captured".into()),
            mode: "listen".into(),
            phase: "reconnecting".into(),
            ..Room::default()
        };
        assert!(next_read(Some(&room)) == Command::Reload);
        room.live_provider = Some("google".into());
        assert!(next_read(Some(&room)) == Command::Refresh);
    }
}
