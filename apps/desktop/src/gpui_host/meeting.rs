mod idle;
mod visuals;

use super::*;
use crate::{
    meeting::{
        Command, Control, Join, Language, Mode as Participation, Preferences, Request, Room, Setup,
        SourceKind, View, label, meet_url, reviewable,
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
    ToggleTranscriptSearch,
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

pub(super) struct Panel {
    pub directory: Option<String>,
    mode: Participation,
    speaking: bool,
    screen: Screen,
    tab: Tab,
    translation_mode: TranslationMode,
    recap_tab: RecapTab,
    bookmarks: HashSet<String>,
    source_picker_open: bool,
    transcript_search_open: bool,
    ask_query: String,
    ask_notice: Option<String>,
    copy_notice: Option<String>,
    selected_segment: Option<String>,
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
            mode: Participation::default(),
            speaking: false,
            screen: Screen::default(),
            tab: Tab::Transcript,
            translation_mode: TranslationMode::default(),
            recap_tab: RecapTab::default(),
            bookmarks: HashSet::new(),
            source_picker_open: false,
            transcript_search_open: false,
            ask_query: String::new(),
            ask_notice: None,
            copy_notice: None,
            selected_segment: None,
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
        Some(r) if r.disconnected() => ("Reconnecting", palette.warning_ink, false),
        Some(r) if r.paused() => ("Paused", palette.warning_ink, false),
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
            return gpui_view::disabled_button(id, text, text.into())
                .flex()
                .items_center()
                .min_h(px(presentation::tokens::CONTROL_SMALL))
                .py_0()
                .border_1()
                .border_color(gpui::transparent_black())
                .text_size(px(presentation::tokens::BODY.size))
                .line_height(px(16.));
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
        if previous.id() != view.id() {
            if view.room.is_none() {
                panel.mode = Participation::default();
                self.inputs.retain(|k, _| !k.starts_with("meeting-"));
            } else {
                panel.tab = Tab::Transcript;
                panel.screen = Screen::Live;
            }
            panel.bookmarks.clear();
            panel.recap_tab = RecapTab::default();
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
        let (prefs, _) = load_cached_preferences(&meeting_preferences_path(&self.layout_path));
        anchor_transcript_with_follow(&panel.transcript, previous, view, prefs.follow_live);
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

    fn meeting_location(&self) -> Option<String> {
        self.draft.directory.clone().or_else(|| {
            self.state.connection.revision().and_then(|rev| {
                view::visible(&self.state.chat.directories, Some(rev))
                    .and_then(|rows| rows.first().map(|row| row.path.clone()))
            })
        })
    }

    pub(super) fn poll_quick_recents(&mut self) {
        if self.quick_panel != Some(super::shell::quick_panel::Kind::Sessions) {
            self.quick_recents = None;
            return;
        }
        let view = &self.state.meeting;
        let (Some(revision), Some(directory)) =
            (self.state.connection.revision(), self.meeting_location())
        else {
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

    pub(super) fn open_meeting_screen(&mut self, id: usize, _window: &mut Window, _cx: &mut App) {
        let Some(screen) = Screen::from_id(id) else {
            return;
        };
        if self.state.page != Page::Chat {
            self.dispatch(Intent::Show(Page::Chat));
        }
        self.set_atelier_view(crate::atelier::View::Focus);
        self.pane = Pane::Transcript;
        let directory = self.meeting_location();
        let panel = self.meeting.get_or_insert_with(|| Panel::new(directory));
        panel.screen = screen;
        panel.tab = screen.tab();
        panel.review = None;
    }

    pub(super) fn meeting_action(&mut self, action: Action, window: &mut Window, cx: &mut App) {
        match action {
            Action::OpenScreen(id) => {
                self.open_meeting_screen(id, window, cx);
                return;
            }
            Action::Close => {
                self.meeting = None;
                return;
            }
            Action::OpenRecent(_) if self.meeting.is_none() => {
                self.open_meeting_screen(27, window, cx);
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
            Action::Speaking => panel.speaking = !panel.speaking,
            Action::Mode(mode) => panel.mode = mode,
            Action::Transcript => {
                panel.tab = Tab::Transcript;
                if !matches!(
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
                if view.room.as_ref().is_some_and(Room::active) {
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
                panel.selected_segment = Some(id);
                panel.tab = Tab::Transcript;
                panel.screen = Screen::Live;
                panel.review = None;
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
            Action::ToggleTranscriptSearch => {
                panel.transcript_search_open = !panel.transcript_search_open;
            }
            Action::CopySummary | Action::CopyTranscript => {
                let as_transcript = matches!(action, Action::CopyTranscript);
                let active_notes = view.notes.as_deref().or(view.recent_notes.as_deref());
                let heading = view
                    .selected_recent
                    .as_ref()
                    .map(|r| r.title.as_str())
                    .or_else(|| view.room.as_ref().and_then(|r| r.title.as_deref()))
                    .unwrap_or("Meeting");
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
                let query = self.field_text("meeting-ask-input");
                let trimmed = query.trim().to_owned();
                panel.ask_query = trimmed.clone();
                let segments = view
                    .notes
                    .as_deref()
                    .or(view.recent_notes.as_deref())
                    .map_or(&[][..], |n| n.segments.as_slice());
                if trimmed.is_empty() {
                    panel.ask_notice = Some(
                        "Enter a keyword or question to search loaded transcript lines.".to_owned(),
                    );
                } else {
                    let matches = visuals::match_evidence(segments, &trimmed);
                    panel.ask_notice = Some(if matches.is_empty() {
                        "No matching transcript evidence found in the loaded notes. Missing evidence is reported instead of guessed.".to_owned()
                    } else {
                        format!(
                            "Matched {} transcript line(s) locally. Grounded Q&A synthesis requires a runtime meeting.ask endpoint.",
                            matches.len()
                        )
                    });
                }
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
                    let trimmed = title.trim();
                    if !trimmed.is_empty()
                        && trimmed.encode_utf16().count() <= 256
                        && self.write(Intent::Meeting(Box::new(request(
                            &state,
                            &directory,
                            Command::Rename {
                                id,
                                title: trimmed.to_owned(),
                            },
                        ))))
                    {
                        self.inputs.remove("meeting-rename-title");
                    }
                }
            }
            Action::OpenScreen(_)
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
        let header_title = if room.is_some() {
            "Meeting"
        } else {
            self.meeting
                .as_ref()
                .map_or("Meeting", |panel| panel.screen.label())
        };
        let mut header = div()
            .flex()
            .flex_none()
            .h(px(presentation::tokens::SHELL_HEADER))
            .px_4()
            .gap_3()
            .items_center()
            .bg(rgb(p.chrome))
            .border_b_1()
            .border_color(rgb(p.divider))
            .child(shell::wordmark(p))
            .when(room.is_none(), |header| {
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
            .child(controls.button("back-chat", "Back to chat", Action::Close, true, None))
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
            if room.disconnected() {
                header = header.child(controls.submit(
                    "retry",
                    "Retry",
                    req(Command::Control(Control::Retry)),
                    current && room.phase != "leaving",
                ));
            } else {
                let paused = room.paused();
                header = header.child(controls.submit(
                    if paused { "resume" } else { "pause" },
                    if paused { "Resume" } else { "Pause" },
                    req(Command::Control(if paused {
                        Control::Resume
                    } else {
                        Control::Pause
                    })),
                    current && room.phase != "leaving",
                ));
            }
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
                Tab::Transcript => {
                    let paused = room.paused();
                    let lost = room.disconnected();
                    let moving =
                        room.phase == "listening" && !paused && !lost && gpui_view::frame_motion();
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
                    } else if room.phase == "listening" {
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
                    side.child(transcript(
                        view,
                        panel.screen,
                        panel.selected_segment.as_deref(),
                        &panel.bookmarks,
                        &panel.transcript,
                        &self.sender,
                        p,
                    ))
                    .child(footer)
                }
                Tab::Notes => side.child(notes(view, panel.screen, &panel.notes, &self.sender, p)),
                Tab::Translation => {
                    let (prefs, _) =
                        load_cached_preferences(&meeting_preferences_path(&self.layout_path));
                    side.child(translation_panel(
                        view,
                        panel.translation_mode,
                        prefs.language,
                        &panel.notes,
                        &self.sender,
                        p,
                    ))
                }
                Tab::Voice => side.child(self.meeting_voice_panel(room, window, cx, p)),
                Tab::Settings => {
                    let (prefs, notice) =
                        load_cached_preferences(&meeting_preferences_path(&self.layout_path));
                    side.child(settings_panel(
                        &prefs,
                        notice.as_deref(),
                        view.room.as_ref(),
                        &self.sender,
                        p,
                    ))
                }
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
    pub(super) fn meeting_defaults(&self, palette: ShellPalette) -> Div {
        let (prefs, notice) = load_cached_preferences(&meeting_preferences_path(&self.layout_path));
        meeting_defaults_body(&prefs, notice.as_deref(), &self.sender, palette, false)
    }

    pub(super) fn meeting_entry(&self, palette: ShellPalette) -> Option<Stateful<Div>> {
        self.voice_scope()?;
        let ready = self.meeting_ready();
        let tooltip = if ready {
            "Meeting capture ready. Send a Google Meet link in chat to start."
        } else {
            self.meeting_setup_issue()
        };
        let label = if ready {
            "Meeting capture ready".to_owned()
        } else {
            format!("Meeting capture unavailable: {tooltip}")
        };
        Some(
            gpui_view::disabled_button("meeting-entry".into(), "", label)
                .flex()
                .items_center()
                .justify_center()
                .size(px(26.))
                .p_0()
                .rounded(px(6.))
                .bg(rgb(palette.sheet))
                .when(!ready, |button| button.opacity(0.5))
                .child(super::icons::icon(
                    super::icons::Icon::Lines,
                    16.,
                    if ready {
                        palette.success_graphic
                    } else {
                        palette.tertiary_ink
                    },
                ))
                .tooltip(super::icons::hint(tooltip, palette)),
        )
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
            transcript_search_open,
            bookmarks,
            ask_query,
            ask_notice,
            copy_notice,
        ) = {
            let panel = self.meeting.as_ref().unwrap();
            (
                panel.screen,
                panel.translation_mode,
                panel.directory.is_some(),
                panel.recap_tab,
                panel.source_picker_open,
                panel.transcript_search_open,
                panel.bookmarks.clone(),
                panel.ask_query.clone(),
                panel.ask_notice.clone(),
                panel.copy_notice.clone(),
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
            "Send a Google Meet link in chat to start a meeting.".to_owned()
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

        let search_field = (screen == Screen::Home).then(|| {
            self.meeting_field(
                "meeting-recent-search",
                "Search recent meetings",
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
        let rename_field = if screen == Screen::Recap {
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
            recap_tab,
            source_picker_open,
            transcript_search_open,
            bookmarks: &bookmarks,
            connected,
            has_directory,
            busy,
            reading,
            animate: motion_enabled(self.appearance.animations, window, cx),
        };

        let content: Div = match screen {
            Screen::Home => idle::render_home(&data, search_field.unwrap(), &controls),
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
                )
            }
            Screen::Sources => div()
                .flex()
                .flex_col()
                .w_full()
                .max_w(px(824.))
                .mx_auto()
                .px(px(24.))
                .py(px(24.))
                .gap(px(20.))
                .child(idle::render_subnav(screen, &controls))
                .child(
                    div()
                        .rounded(px(18.))
                        .border_1()
                        .border_color(rgb(p.divider))
                        .bg(rgb(p.sheet))
                        .p(px(24.))
                        .child(meeting_defaults_body(
                            &prefs,
                            pref_notice.as_deref(),
                            &sender,
                            p,
                            true,
                        )),
                ),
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
                    .gap(px(20.))
                    .child(idle::render_subnav(screen, &controls))
                    .child(
                        div()
                            .rounded(px(18.))
                            .border_1()
                            .border_color(rgb(p.divider))
                            .bg(rgb(p.sheet))
                            .p(px(24.))
                            .child(translation_panel(
                                &self.state.meeting,
                                translation_mode,
                                prefs.language,
                                panel_notes,
                                &sender,
                                p,
                            )),
                    )
            }
            Screen::Disconnected => idle::render_disconnected_idle(&data, &controls),
            Screen::Empty => idle::render_empty_idle(&data, &controls),
        };

        scroll_panel("meeting-empty", content)
            .role(Role::Group)
            .aria_label(screen.label())
            .into_any_element()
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
        let (prefs, pref_notice) =
            load_cached_preferences(&meeting_preferences_path(&self.layout_path));
        let body = column()
            .gap_2()
            .child(input)
            .when(!valid && !url.is_empty(), |b| {
                b.child("Enter a Google Meet link or a code like abc-defg-hij.")
            })
            .child(caption("PARTICIPATION", p))
            .child(controls.participation(panel, current))
            .child(caption(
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
            .when_some(pref_notice, |b, notice| b.child(caption(notice, p)))
            .child("YCoding AI joins as a visible participant.")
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

fn transcript(
    view: &View,
    screen: Screen,
    selected_segment: Option<&str>,
    bookmarks: &HashSet<String>,
    scroll: &ScrollHandle,
    tx: &Sender<super::Action>,
    p: ShellPalette,
) -> Stateful<Div> {
    let controls = Controls { tx, palette: p };
    let mut body = column().gap_3();
    if let Some(room) = &view.room {
        if screen == Screen::Paused && !room.paused() {
            body = body.child(caption(
                "Showing Pause & resume controls — current meeting is not paused.",
                p,
            ));
        } else if screen == Screen::Disconnected && !room.disconnected() {
            body = body.child(caption(
                "Audio source is connected — no disconnect reported.",
                p,
            ));
        } else if screen == Screen::Disconnected && room.disconnected() {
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
    let segments = view
        .notes
        .as_ref()
        .map_or(&[][..], |n| n.segments.as_slice());
    if segments.is_empty() {
        let ended = screen == Screen::Empty || view.room.as_ref().is_some_and(Room::terminal);
        if ended {
            body = body
                .child(caption("MEETING ENDED", p))
                .child(title("No speech detected"))
                .child("No transcript was created. Check the audio source before the next call.")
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
    }
    for segment in segments {
        let is_selected = selected_segment == Some(segment.id.as_str());
        let is_bookmarked = bookmarks.contains(&segment.id);
        body = body.child(idle::render_segment_row(
            segment,
            is_selected,
            is_bookmarked,
            tx,
            p,
        ));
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

fn translation_panel(
    view: &View,
    mode: TranslationMode,
    language: Language,
    scroll: &ScrollHandle,
    tx: &Sender<super::Action>,
    p: ShellPalette,
) -> Stateful<Div> {
    let controls = Controls { tx, palette: p };
    let live_translate = view.room.as_ref().is_some_and(Room::live_translate_active);
    let translate_status = if live_translate {
        "Active live model: google / gemini-4-live-translate (single-stream output to en). Separate original text is not retained in the current protocol."
    } else {
        "Paired transcript translation requires google / gemini-4-live-translate and translated segment fields in the meeting protocol. Showing recorded text verbatim."
    };
    let mut body = column()
        .gap_3()
        .child(caption("AUDIO & ACCESS", p))
        .child(title("Meeting translation"))
        .child(caption(translate_status, p))
        .child(
            row()
                .child(controls.button(
                    "tr-original",
                    "Original",
                    Action::TranslationMode(TranslationMode::Original),
                    true,
                    Some(mode == TranslationMode::Original),
                ))
                .child(controls.button(
                    "tr-translation",
                    "Translation",
                    Action::TranslationMode(TranslationMode::Translation),
                    true,
                    Some(mode == TranslationMode::Translation),
                ))
                .child(controls.button(
                    "tr-both",
                    "Both",
                    Action::TranslationMode(TranslationMode::Both),
                    true,
                    Some(mode == TranslationMode::Both),
                )),
        );
    let segments = view
        .notes
        .as_ref()
        .map_or(&[][..], |n| n.segments.as_slice());
    if segments.is_empty() {
        body = body.child("No transcript segments captured yet.");
    } else {
        for segment in segments {
            let mut card = column()
                .flex_none()
                .bg(rgb(p.recess))
                .rounded(px(6.))
                .p_3()
                .gap_1()
                .child(caption(
                    format!("{} · {}", segment.source_label(), segment.stamp()),
                    p,
                ));
            if matches!(mode, TranslationMode::Original | TranslationMode::Both) {
                card = card.child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .child(segment.text.clone()),
                );
            }
            if matches!(mode, TranslationMode::Translation | TranslationMode::Both) {
                card = card.child(caption(
                    if live_translate {
                        "Single-stream translated output (en); original text not retained separately."
                            .to_owned()
                    } else {
                        format!(
                            "Translation unavailable ({}) — runtime has not supplied translated text.",
                            language.label()
                        )
                    },
                    p,
                ));
            }
            body = body.child(card);
        }
    }
    body = body.child(controls.button(
        "tr-open-transcript",
        "Open transcript",
        Action::Transcript,
        true,
        None,
    ));
    reading_region(
        scroll_panel("meeting-translation-scroll", body),
        scroll,
        "Meeting translation, read only",
        p,
    )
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
        .child(caption("RECORDING DEFAULTS", p))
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
                        .child(caption(source.detail(), p))
                        .on_click(move |_, _, _| {
                            let _ =
                                card_tx.try_send(super::Action::Meeting(Action::Source(source)));
                        })
                })),
        )
        .child(caption("Applies to your next meeting.", p))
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
        body = body.child(caption(
            "Saved locally in meeting.json and sent with the next meeting join. System audio requires macOS 14.2+; follow latest speech applies live; language applies to Translation view.",
            p,
        ));
    }
    body
}

fn settings_panel(
    prefs: &Preferences,
    notice: Option<&str>,
    room: Option<&Room>,
    tx: &Sender<super::Action>,
    p: ShellPalette,
) -> Stateful<Div> {
    let mut body = column().gap_3();
    if let Some(room) = room.filter(|r| r.active()) {
        let source = match room.source.as_deref() {
            Some("system-audio") => "System audio",
            Some("meet-tab") => "Meet tab",
            Some(other) => other,
            None => "Not reported",
        };
        let mic = match room.include_mic {
            Some(true) => "Mic on",
            Some(false) => "Mic off",
            None => "Mic unreported",
        };
        body = body.child(caption(
            format!("Active capture: {source} · {mic}. Defaults below apply to your next meeting."),
            p,
        ));
    }
    body = body.child(meeting_defaults_body(prefs, notice, tx, p, true));
    scroll_panel("meeting-settings-scroll", body)
}

fn notes(
    view: &View,
    screen: Screen,
    scroll: &ScrollHandle,
    tx: &Sender<super::Action>,
    p: ShellPalette,
) -> Stateful<Div> {
    let mut body = column().gap_3();
    if screen == Screen::Ask {
        body = body
            .child(caption("ASK ABOUT MEETING · READ ONLY", p))
            .child("Read-only grounded answers cite transcript and Meet chat timestamps. Tools that modify work are disabled here.");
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
        let mut card_index = 0usize;
        for (label, items) in [
            ("DECISIONS · FINDINGS", &notes.findings),
            ("ACTIONS · PROPOSALS", &notes.proposals),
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
            },
            crate::meeting::Segment {
                id: "s2".into(),
                text: "Mina will share the crash report by Friday.".into(),
                source: Some("chat".into()),
                start_ms: Some(458_000),
            },
        ];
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
                        },
                        crate::meeting::Segment {
                            id: "seg-b".into(),
                            text: "Mina will share the crash report by Friday.".into(),
                            source: Some("chat".into()),
                            start_ms: Some(458_000),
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
                    readiness: "Send a Google Meet link in chat to start a meeting.",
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
                    recap_tab: self.recap_tab,
                    source_picker_open: self.source_picker_open,
                    transcript_search_open: false,
                    bookmarks: &self.bookmarks,
                    connected: true,
                    has_directory: true,
                    busy: false,
                    reading: false,
                    animate: false,
                };
                let content = match self.screen {
                    Screen::Home => idle::render_home(&data, div(), &controls),
                    Screen::Live => idle::render_live_idle(&data, &controls),
                    Screen::Paused => idle::render_paused_idle(&data, &controls),
                    Screen::Ask => idle::render_ask_idle(&data, div(), &controls),
                    Screen::Recap => idle::render_recap_idle(
                        &data,
                        Some(div()),
                        None,
                        &self.notes_scroll,
                        &controls,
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
            "meeting-copy-transcript",
            "meeting-bookmark-seg-b",
        ] {
            assert!(cx.debug_bounds(probe).is_some(), "recap missing {probe}");
        }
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
}
