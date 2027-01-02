use std::{cell::RefCell, collections::HashMap, path::PathBuf, rc::Rc, sync::Arc, time::Duration};

use async_channel::Sender;
use gpui::{
    AnimationExt as _, AnyElement, App, AppContext, Bounds, Context, Div, FocusHandle,
    PathPromptOptions, PromptButton, PromptLevel, QuitMode, Role, ScrollHandle, TitlebarOptions,
    Window, WindowAppearance, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};

use crate::{
    appkit::{self, AttentionOutput, MenuAction, WindowServices},
    attention, commands,
    gpui_input::{self, Input, InputCommand, InputEvent},
    gpui_view, keyboard, management, palette, preferences,
    presentation::{self, PresentationChange},
    settings,
    shortcuts::ShortcutEditor,
    slash, stash,
    ui::{self, Application, Intent, Mode, Page, Read, State},
    view::{self, ComposerAction, ConnectionEditor, DraftEditor, RailFilter, RequestKey},
};

use crate::gpui_view::SceneProbe as _;
use composer::composer_frame;

mod access;
mod account;
pub(crate) mod atelier;
mod atelier_image;
mod command_sheet;
mod companion;
mod companion_window;
mod component_states;
mod composer;
mod decision_history;
mod evidence;
mod files;
mod footer;
mod glow;
pub(crate) mod icons;
mod interaction;
mod invitation;
mod live_control;
mod management_console;
mod meeting;
pub(crate) mod motion;
mod office;
#[cfg(feature = "visual-fixture")]
mod offscreen;
mod panels;
mod quota_interval;
mod reading;
mod requests;
mod result_tiles;
mod screen_index;
#[cfg(test)]
mod screen_speech_tests;
mod services;
mod session_tools;
mod settings_pages;
pub(crate) mod shell;
#[cfg(feature = "visual-fixture")]
pub mod visual_fixture;
mod voice;
mod voice_lab;
mod workbench;

pub fn run(application: Box<dyn Application>, layout_path: PathBuf) -> Result<(), String> {
    let application: Rc<dyn Application> = application.into();
    let outcome = Rc::new(RefCell::new(Ok(())));
    let startup = outcome.clone();
    gpui_platform::application().run(move |cx| {
        let shutdown = application.clone();
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        let (window_bounds, display_id) =
            workbench::window_options(&layout_path, "main", crate::workbench::DEFAULT_WINDOW, cx);
        let init = startup.clone();
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(window_bounds),
                display_id,
                window_min_size: Some(workbench::minimum_window()),
                titlebar: Some(TitlebarOptions {
                    title: Some("YCoding Desktop".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    Root(match Desktop::new(application, layout_path, window, cx) {
                        Ok(desktop) => Some(desktop),
                        Err(error) => {
                            *init.borrow_mut() = Err(error);
                            None
                        }
                    })
                })
            },
        );
        let window = match window {
            Ok(window) => Some(window),
            Err(error) => {
                *startup.borrow_mut() = Err(format!("Could not open the Desktop window: {error}"));
                None
            }
        };
        cx.on_app_quit(move |cx| {
            if let Some(window) = window {
                let _ = window.update(cx, |root, window, cx| {
                    if let Some(desktop) = &mut root.0 {
                        desktop.voice.close();
                        desktop.save_window_state(window, cx);
                        desktop
                            .drafts
                            .keep_unsent(&desktop.draft, &desktop.unsent, &desktop.state);
                    }
                });
            }
            shutdown.shutdown();
            std::future::ready(())
        })
        .detach();
        if startup.borrow().is_err() {
            if let Err(error) = &*startup.borrow() {
                eprintln!("YCoding Desktop: {error}");
            }
            cx.quit();
        } else {
            cx.activate(true);
        }
    });
    outcome.replace(Ok(()))
}

pub(crate) fn offscreen_fixture(_cx: &App) -> bool {
    #[cfg(feature = "visual-fixture")]
    return _cx.has_global::<offscreen::Offscreen>();
    #[cfg(not(feature = "visual-fixture"))]
    false
}

fn motion_enabled(animations: bool, window: &Window, cx: &App) -> bool {
    animations
        && !cx.reduce_motion()
        && (offscreen_fixture(cx) || (window.is_window_active() && window.is_visible()))
}

fn activate_interactive_window(window: &mut Window, cx: &App) {
    if offscreen_fixture(cx) {
        #[cfg(feature = "visual-fixture")]
        visual_fixture::request_activation();
        return;
    }
    window.activate_window();
}

struct Root(Option<Desktop>);

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "visual-fixture")]
        visual_fixture::start_frame(window);
        gpui_view::begin_spoken_frame();
        self.0.as_mut().map_or_else(
            || div().into_any_element(),
            |root| {
                if root.screen_index.index_open
                    || root.screen_index.review_at.is_some()
                    || root.screen_index.guiding()
                {
                    if !root.screen_index.guiding() {
                        root.account_identity();
                    }
                    root.sync_screen_scope();
                }
                let Some(preview) = root
                    .screen_index
                    .preview()
                    .filter(|_| root.atelier_workspace())
                else {
                    return root.render(window, cx).into_any_element();
                };
                let previous = std::mem::replace(&mut root.atelier_view, preview);
                let content = root.render(window, cx).into_any_element();
                root.atelier_view = previous;
                content
            },
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Transcript,
    Requests,
    Models,
    Workspaces,
}

#[derive(Clone)]
enum Action {
    DismissNotice,
    Board(atelier::board::Action),
    Evidence(evidence::Action),
    Meeting(meeting::Action),
    AtelierView(crate::atelier::View),
    AtelierSheet(String, String),
    AtelierBack,
    AtelierGate(RequestKey),
    Reading(reading::Action),
    TimelineLatest,
    ToggleLatencyLog,
    ToggleMonitoring,
    Voice(voice::Action),
    Live(live_control::Action),
    Management(management_console::Action),
    Account(account::Action),
    Invitation(invitation::Action),
    CloseIndexPage,
    OpsNav(shell::OpsNavTarget),
    AtelierZoom(u8),
    AtelierCycle(bool),
    AtelierTab(usize),
    ComposerMenu(usize),
    ProviderModels(String),
    CustomModel(bool),
    ConfiguredModel(ui::ModelIdentity),
    ComposerDestination(usize),
    WorkspaceTool(usize),
    ScreenIndex(screen_index::Action),
    Files(files::Action),
    SettingsPage(usize),
    OpenScreen(usize),
    OpenWeb(String),
    MarkNotificationsRead,
    WorkspaceNewChat(String),
    Office(office::OfficeAction),
    OpenOffice,
    Mention,
    RemoveImage(String),
    ReferenceImage(ui::ImageSelection),
    Prefill(&'static str),
    Picker,
    Waiting,
    Companion(companion::Action),
    CompanionFollowUp {
        session: String,
        text: String,
    },
    Intent(Intent),
    Interaction(interaction::Action),
    Workbench(crate::workbench::Command),
    WorkbenchMenu(Option<crate::workbench::PanelId>),
    WorkbenchKey(String),
    Pane(Pane),
    Filter(RailFilter),
    Search,
    Mode(Mode),
    Connect,
    ChooseFolder,
    Directory(Option<String>),
    Autonomy(Option<ui::Autonomy>),
    ToggleEditor(crate::editor_context::Owner),
    Compose,
    InterruptSession,
    Input(InputEvent),
    Traverse(bool),
    RetryComposer,
    Suggest(usize),
    ScrollSuggestions(f32),
    Changed(String),
    FocusComposer,
    FocusRailSearch,
    OpenRequest(RequestKey),
    CloseRequest,
    Recover(RequestKey, ui::GuardrailRecovery),
    Answer(RequestKey, ui::Decision),
    Form(RequestKey),
    RequestChoice(usize, String, bool),
    RequestValue(usize, ui::AnswerValue),
    Save(u64, String, String, String),
    Find(Option<String>),
    ClearFind,
    CloseFind,
    OpenMatch,
    Palette,
    PaletteKey(InputCommand),
    PaletteChoose(palette::Run),
    Shortcut(keyboard::KeyInput),
    RunShortcut(&'static str),
    RecordShortcut,
    SelectShortcut(&'static str),
    ShortcutChange(keyboard::Change),
    ResetShortcuts,
    ToggleSwitcher,
    CloseSwitcher,
    SearchDotThreads,
    SessionFilter(panels::LibraryFilter),
    ManageSessionRow {
        revision: u64,
        session_id: String,
    },
    PinMode,
    Presentation(PresentationChange),
    OpenAppearance,
    CloseAppearance,
    Attention(preferences::Attention),
    NotificationAccess {
        request: bool,
    },
    AppPreferences(preferences::App),
    Model(ui::ModelChoice),
    ModelSpeed(ui::ModelChoice),
    ModelKey(InputCommand),
    CloseModels,
    BackToModels,
    Profile(Option<String>),
    Variant(Option<String>),
    ApplyModel,
    DefaultModel,
    ConversationMenu,
    ConversationModel(ui::ModelChoice),
    ConversationAuto,
    AutoModel,
    ServiceForm(services::Form),
    OpenDesktopRelease,
    FinishDesktopUpdate,
    ShowUpdates,
    BackendSettingsRefresh,
    BackendSettingsChange(ui::BackendSettingsChange),
    System(management::Tab),
    RefreshSystem(management::Tab),
    CloseSystem,
    SystemChange(u64, ui::ModelSource, ui::SystemChange),
    Pairing(u64, ui::ModelSource, ui::Pairing, bool),
    Tool(session_tools::Event),
    DotThreadQuestionOption {
        request_id: String,
        question_id: String,
        label: String,
    },
    DotThreadAnswer {
        thread_id: String,
        request_id: String,
    },
}

#[derive(Default)]
struct KeyboardState {
    shortcuts: keyboard::Overrides,
    palette: bool,
    recording: bool,
    tools: bool,
    workbench: bool,
    plain: bool,
}

type CompletionAnchor = Rc<std::cell::Cell<Option<(Bounds<gpui::Pixels>, Bounds<gpui::Pixels>)>>>;
const SUGGESTION_HEIGHT: f32 = 36.;
const SUGGESTION_PADDING: f32 = 8.;
const SUGGESTION_TITLE: f32 = 22.;
const SUGGESTION_HINTS: f32 = 24.;

struct Desktop {
    _window_services: WindowServices,
    meeting: Option<meeting::Panel>,
    meeting_window: Option<gpui::WindowHandle<Root>>,
    main_window: Option<gpui::WindowHandle<Root>>,
    _events: gpui::Task<()>,
    _snapshots: gpui::Task<()>,
    _escape: gpui::Subscription,
    application: Rc<dyn Application>,
    state: Arc<State>,
    sender: Sender<Action>,
    focus: FocusHandle,
    mode_focus: FocusHandle,
    composer: Input,
    editor_context_focus: FocusHandle,
    inputs: HashMap<String, Input>,
    keyboard: Rc<RefCell<KeyboardState>>,
    completion_keys: Rc<RefCell<CompletionKeys>>,
    update_relaunch: ui::UpdateRelaunch,
    draft: DraftEditor,
    media_player: Option<appkit::media::Player>,
    thumbnails: Vec<atelier_image::Thumbnail>,
    drafts: DraftSlots,
    unsent: crate::unsent::Store,
    queued_answer_drafts: QueuedAnswerDrafts,
    dot_question_choices: HashMap<(String, String), Vec<String>>,
    reset_composer_undo: bool,
    caret: usize,
    selection: usize,
    composing: bool,
    draft_sync: bool,
    completion: slash::Completion,
    suggestion_scroll: f32,
    files: view::FileSearchRequest,
    requested_composer: Option<(u64, ui::ModelSource)>,
    requested_editor: Option<crate::editor_context::Owner>,
    requested_models: Option<(u64, ui::ModelSource)>,
    dismissed_notice: Option<String>,
    opening_session: Option<(u64, String)>,
    pending_manage_row: Option<PendingManageRow>,
    chosen_folder: Option<(u64, String)>,
    connection: ConnectionEditor,
    searched: bool,
    pane: Pane,
    rail_filter: RailFilter,
    rail_scroll: [shell::RailScroll; 2],
    session_filter: panels::LibraryFilter,
    pin_mode: bool,
    model: Option<ui::ModelIdentity>,
    model_cursor: Option<crate::model_picker::Key>,
    model_profile_pending: bool,
    custom_model: bool,
    conversation_menu: bool,
    model_stage_focus: FocusHandle,
    model_scroll: ScrollHandle,
    palette_scroll: ScrollHandle,
    model_return_focus: Option<FocusHandle>,
    profile: Option<String>,
    variant: Option<String>,
    requested_backend_settings: Option<(u64, ui::ModelSource)>,
    requested_settings_system: Option<(u64, ui::ModelSource, management::Tab)>,
    system: Option<management::Tab>,
    revealed_pairing: Option<(u64, ui::ModelSource, ui::Pairing)>,
    suppressed_pairing: Option<(u64, ui::ModelSource, ui::Pairing)>,
    pairing_copy: Option<((u64, ui::ModelSource, ui::Pairing), management::PairingCopy)>,
    services: services::Editor,
    management_console: management_console::State,
    decision_history: Option<String>,
    account: account::State,
    invitation: invitation::Form,
    system_opener: Option<FocusHandle>,
    system_close_focus: FocusHandle,
    settings_service_focus: FocusHandle,
    remote_poll: std::time::Instant,
    request: Option<requests::RequestEditor>,
    collapsed_decision: Option<RequestKey>,
    review_drafts: Vec<requests::ReviewDraft>,
    review_submissions: Vec<requests::ReviewSubmission>,
    sent_requests: Vec<RequestKey>,
    sent_child_answers: Vec<RequestKey>,
    kept_answers: requests::KeptAnswers,
    prompted_child_answer: Option<RequestKey>,
    suspended_answer: Option<requests::RequestEditor>,
    suspended_answer_field: Option<Input>,
    find: bool,
    atelier_view: crate::atelier::View,
    board: atelier::board::State,
    evidence: evidence::Workbench,
    evidence_focus: FocusHandle,
    focus_jump: Option<String>,
    atelier_return: Option<(crate::atelier::View, String)>,
    atelier_sheets: HashMap<String, FocusHandle>,
    atelier_tabs: [FocusHandle; 3],
    atelier_switcher: bool,
    picker_open: bool,
    composer_menu: Option<usize>,
    composer_menu_focus: FocusHandle,
    approval_focus: FocusHandle,
    screen_index: screen_index::ReviewStore,
    guide_focus: FocusHandle,
    component_page: Option<usize>,
    files_panel: files::Panel,
    team_ops_route: Option<screen_index::TeamOpsRoute>,
    tab_slide: (usize, usize, usize),
    tab_glide: motion::Glide,
    send_glide: motion::Glide,
    reveals: motion::Reveals,
    glow: glow::Glow,
    switcher_return: Option<FocusHandle>,
    reading: reading::Panels,
    reading_focus: FocusHandle,
    sessions_focus: FocusHandle,
    panel_switches: [FocusHandle; 4],
    atelier_zoom: u8,
    atelier_floating: Rc<std::cell::Cell<f32>>,
    viewport: Rc<std::cell::Cell<(f32, f32)>>,
    atelier_scroll: ScrollHandle,
    atelier_board_newest: bool,
    atelier_board_anchor: Rc<RefCell<Option<String>>>,
    atelier_timeline_scroll: ScrollHandle,
    atelier_fit: Rc<std::cell::Cell<[f32; 2]>>,
    find_page: Option<Intent>,
    /// The Session and message last named to the application as the reading position.
    reported: Option<(String, Option<String>)>,
    /// A message to show as soon as its part of the history is loaded.
    reader_jump: Option<String>,
    scroll: ScrollHandle,
    transcript_ui: gpui_view::TranscriptUi,
    retained_transcript: Option<Arc<State>>,
    restoring_footer: Option<footer::Items>,
    palette: palette::PaletteState,
    return_focus: Option<FocusHandle>,
    shortcuts: ShortcutEditor,
    layout_path: PathBuf,
    appearance: presentation::Presentation,
    appearance_dialog: Option<panels::AppearanceDialog>,
    presentation_notice: Option<&'static str>,
    settings_appearance_focus: FocusHandle,
    settings_scroll: ScrollHandle,
    settings_body_focus: FocusHandle,
    settings_motion_focus: FocusHandle,
    office_store: office::OfficeStore,
    settings_page: usize,
    settings_list_open: bool,
    access_card: Option<access::Card>,
    mac_access: access::MacAccess,
    read_notifications: std::collections::HashSet<String>,
    latency_log_open: bool,
    monitoring_open: bool,
    updates_anchor: gpui::ScrollAnchor,
    updates_focus: FocusHandle,
    focus_updates_on_settings_entry: bool,
    companion: companion::Panel,
    quick_panel: Option<shell::quick_panel::Kind>,
    quick_recents: Option<(String, u64)>,
    companion_window: Option<gpui::WindowHandle<companion_window::CompanionWindow>>,
    workbench: workbench::Bench,
    voice: voice::Voice,
    live: live_control::Panel,
    attention: attention::Attention,
    attention_output: AttentionOutput,
    app_preferences: preferences::App,
    app_preferences_notice: Option<String>,
    attention_scope: (u64, Option<u64>),
    notice: Option<String>,
    announced: String,
    dialog: bool,
    tools: Option<session_tools::Editor>,
    chrome_proposal: Option<interaction::Proposal>,
    interaction_image: Option<interaction::RenderedImage>,
    tool_sequence: u64,
    new_assistance: Option<(u64, String, String)>,
}

#[derive(Default)]
struct CompletionKeys {
    open: bool,
    has_items: bool,
    dismissible: bool,
    pasted_labels: Vec<String>,
}

type Marks = (usize, usize);

#[derive(Default)]
struct DraftSlots {
    owner: Option<String>,
    parked: HashMap<Option<String>, (DraftEditor, Marks)>,
    loaded: HashMap<String, crate::unsent::Unsent>,
    waiting: std::collections::HashSet<String>,
}

fn selected_directory(state: &State) -> Option<&str> {
    let row = state.chat.session.as_ref()?;
    if state.chat.selected_session.as_ref() != Some(&row.id) {
        return None;
    }
    row.directory.as_deref()
}

fn set_folder(draft: &mut DraftEditor, directory: Option<String>) {
    if draft.directory != directory {
        draft.model = None;
    }
    draft.directory = directory;
}

fn missing_folder(directory: &str) -> Option<String> {
    (!std::path::Path::new(directory).is_dir()).then(|| {
        view::safe_text(&format!(
            "The folder {directory} no longer exists. Choose another folder."
        ))
    })
}

fn holds_kept(draft: &DraftEditor) -> bool {
    !draft.kept.is_empty()
}

fn has_draft_content(draft: &DraftEditor) -> bool {
    !draft.blank() || draft.locked() || draft.model.is_some() || draft.autonomy.is_some()
}

fn prefill_empty_draft(
    draft: &mut DraftEditor,
    caret: &mut usize,
    draft_sync: &mut bool,
    text: &str,
) -> bool {
    if draft.locked() || !draft.text().is_empty() || !draft.blank() {
        return false;
    }
    *caret = text.encode_utf16().count();
    draft.edit(text.into());
    *draft_sync = true;
    true
}

fn holds_work(draft: &DraftEditor) -> bool {
    draft.directory.is_some() || holds_kept(draft) || has_draft_content(draft)
}

fn clamp_marks((caret, selection): Marks, text: &str) -> Marks {
    let length = text.encode_utf16().count();
    let caret = caret.min(length);
    (caret, selection.min(length - caret))
}

fn unsent_store(layout_path: &std::path::Path, meeting: bool) -> crate::unsent::Store {
    if meeting {
        crate::unsent::Store::of_meeting(layout_path)
    } else {
        crate::unsent::Store::beside(layout_path)
    }
}

fn keep_draft(store: &crate::unsent::Store, mut message: crate::unsent::Unsent) -> Result<(), ()> {
    let id = message.id.clone();
    let written = match store.read(&id) {
        Ok(stored) => {
            if message.session.is_none() {
                if message.directory.is_none() || message.directory == stored.directory {
                    message.model = message.model.or(stored.model);
                }
                message.directory = message.directory.or(stored.directory);
                message.autonomy = message.autonomy.or(stored.autonomy);
                if message.session_id.is_empty() {
                    message.session_id = stored.session_id;
                }
            }
            let written = store.keep(&message);
            match crate::unsent::successor(&id) {
                Some(beside) if written.is_err() => {
                    store.release(&beside);
                    Ok(())
                }
                _ => written,
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => store.write(&message),
        Err(_) => {
            message.id = format!("{id}_kept");
            let written = store.keep(&message);
            store.release(&message.id);
            written
        }
    };
    store.release(&id);
    written
}

impl DraftSlots {
    fn show_unsent(
        &mut self,
        unsent: &[crate::unsent::Unsent],
        active: &mut DraftEditor,
        store: &crate::unsent::Store,
    ) -> Option<String> {
        let message = unsent.iter().find(|message| {
            message.session == self.owner && !self.loaded.contains_key(&message.id)
        })?;
        if has_draft_content(active) {
            return self.waiting.insert(message.id.clone()).then(|| {
                "A message that was not sent is waiting. Send or clear this draft to see it.".into()
            });
        }
        for id in std::mem::take(&mut active.kept) {
            if store.forget(&id).is_err() {
                eprintln!("YCoding Desktop: a discarded message could not be removed");
            }
        }
        *active = DraftEditor::from_unsent(message.clone());
        self.loaded.insert(
            message.id.clone(),
            active.to_unsent(message.id.clone(), message.session.clone()),
        );
        Some(format!(
            "Not sent. {}",
            message
                .held_back()
                .unwrap_or_else(|| "Review it, then send it again.".into())
        ))
    }

    fn keep_unsent(&self, active: &DraftEditor, store: &crate::unsent::Store, state: &State) {
        let parked = self
            .parked
            .iter()
            .map(|(session, (draft, _))| (session, draft));
        for (session, draft) in std::iter::once((&self.owner, active)).chain(parked) {
            let Some((id, absorbed)) = draft.kept.split_first() else {
                continue;
            };
            let written = if draft.blank() {
                draft.kept.iter().try_for_each(|id| store.forget(id))
            } else {
                let mut message = draft.to_unsent(id.clone(), session.clone());
                if absorbed.is_empty() && self.loaded.get(id) == Some(&message) {
                    store.release(id);
                    Ok(())
                } else {
                    store.absorb(id, absorbed);
                    message.backend = message.backend.or_else(|| store.backend());
                    if let Some(session) = session {
                        message.directory = crate::application::session_folder(state, session)
                            .or_else(|| draft.written_in());
                    }
                    keep_draft(store, message)
                }
            };
            if written.is_err() {
                eprintln!("YCoding Desktop: an unsent message could not be kept");
            }
        }
    }

    fn pick(&mut self, shown: &mut DraftEditor, directory: String) {
        let target = if self.owner.is_none() {
            shown
        } else {
            &mut self.parked.entry(None).or_default().0
        };
        if !target.locked() {
            set_folder(target, Some(directory));
        }
    }

    fn start_in(&mut self, directory: String) {
        let (next, _) = self.parked.entry(None).or_default();
        let unset = next.directory.is_none() && next.model.is_none() && !next.locked();
        if unset || !has_draft_content(next) {
            set_folder(next, Some(directory));
        }
    }

    fn sync(&mut self, draft: &mut DraftEditor, state: &State, marks: &mut Marks) -> bool {
        draft.sync(state);
        self.parked.retain(|_, (draft, _)| {
            draft.sync(state);
            holds_work(draft)
        });
        let owner = &state.chat.selected_session;
        if state.connection.revision().is_none() || self.owner == *owner {
            return false;
        }
        let (next, next_marks) = self.parked.remove(owner).unwrap_or_default();
        let prior = std::mem::replace(draft, next);
        let prior_marks = std::mem::replace(marks, clamp_marks(next_marks, draft.text()));
        if holds_work(&prior) {
            self.parked.insert(self.owner.clone(), (prior, prior_marks));
        }
        self.owner.clone_from(owner);
        true
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PendingManageRow {
    revision: u64,
    session_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ManageRowPoll {
    Wait,
    Open,
    Clear,
}

impl PendingManageRow {
    fn poll(&self, state: &State, opening_session: Option<&(u64, String)>) -> ManageRowPoll {
        if state.connection.revision() != Some(self.revision)
            || !matches!(state.page, Page::Sessions | Page::Chat)
            || state.dot_thread.is_some()
        {
            return ManageRowPoll::Clear;
        }
        let opening_matches = opening_session
            .is_some_and(|(rev, id)| *rev == self.revision && id == &self.session_id);
        if opening_session.is_some() && !opening_matches {
            return ManageRowPoll::Clear;
        }
        if state.chat.selected_session.as_deref() == Some(self.session_id.as_str())
            && matches!(state.chat.transcript, Read::Failed(_))
        {
            return ManageRowPoll::Clear;
        }
        if state.page == Page::Chat
            && state.chat.selected_session.as_deref() != Some(self.session_id.as_str())
            && !opening_matches
        {
            return ManageRowPoll::Clear;
        }
        if state.page == Page::Chat
            && state.chat.selected_session.as_deref() == Some(self.session_id.as_str())
            && let Some(row) = state
                .chat
                .session
                .as_ref()
                .filter(|row| row.id == self.session_id)
        {
            if row.parent_id.is_some() {
                return ManageRowPoll::Clear;
            }
            if let Some(tool) = state.chat.tool_session.as_ref() {
                if tool.id == self.session_id {
                    return if tool.parent_id.is_none() {
                        ManageRowPoll::Open
                    } else {
                        ManageRowPoll::Clear
                    };
                }
                if !opening_matches {
                    return ManageRowPoll::Clear;
                }
            }
        }
        ManageRowPoll::Wait
    }
}

#[derive(Clone)]
struct PendingAnswerDraft {
    session_id: String,
    message_id: String,
    draft: DraftEditor,
    asks: Vec<gpui_view::intelligent::Ask>,
    bindings: Vec<(String, crate::scenario_sync::Key)>,
    targets: Vec<ui::AnswerTarget>,
}

#[derive(Default)]
struct StaleRestoreOutcome {
    restored_active: bool,
    notice: Option<String>,
}

#[derive(Default)]
struct QueuedAnswerDrafts {
    pending: Vec<PendingAnswerDraft>,
    handled_stale: std::collections::HashSet<(String, u64)>,
    deferred: HashMap<String, std::collections::VecDeque<(PendingAnswerDraft, String)>>,
    session_notices: HashMap<Option<String>, String>,
    new_chats: std::collections::HashSet<String>,
    returned: HashMap<Option<String>, String>,
}

impl QueuedAnswerDrafts {
    fn record(&mut self, draft: PendingAnswerDraft) {
        self.pending
            .retain(|item| item.message_id != draft.message_id);
        self.pending.push(draft);
        if self.pending.len() > 256 {
            self.pending.remove(0);
        }
    }

    #[cfg(test)]
    fn has_deferred(&self, session_id: &str) -> bool {
        self.deferred
            .get(session_id)
            .is_some_and(|queue| !queue.is_empty())
    }

    #[cfg(test)]
    fn deferred_len(&self, session_id: &str) -> usize {
        self.deferred.get(session_id).map_or(0, |queue| queue.len())
    }

    #[cfg(test)]
    fn pending_len(&self) -> usize {
        self.pending.len()
    }

    #[cfg(test)]
    fn handled_stale_len(&self) -> usize {
        self.handled_stale.len()
    }

    fn take_session_notice(&mut self, session_id: &Option<String>) -> Option<String> {
        self.session_notices.remove(session_id)
    }

    fn reconcile(
        &mut self,
        state: &State,
        drafts: &mut DraftSlots,
        active: &mut DraftEditor,
        marks: &mut Marks,
        transcript_ui: &gpui_view::TranscriptUi,
    ) -> StaleRestoreOutcome {
        let selected = state.chat.selected_session.as_deref();
        let revision = state.connection.revision();
        let transcript = view::visible(&state.chat.transcript, revision);
        let pending_inputs = view::visible(&state.chat.pending_inputs, revision);
        self.handled_stale.retain(|(id, earlier)| {
            state
                .stale_sends
                .iter()
                .any(|item| &item.ids.message_id == id && item.earlier == *earlier)
        });
        self.pending.retain(|item| {
            let confirmed = revision.is_some_and(|rev| {
                state.send.as_ref().is_some_and(|result| {
                    result.revision == rev
                        && result.ids.session_id == item.session_id
                        && result.ids.message_id == item.message_id
                        && result.outcome == ui::SendOutcome::Confirmed
                })
            });
            if confirmed {
                return false;
            }
            if selected == Some(item.session_id.as_str()) {
                let in_transcript = transcript
                    .is_some_and(|messages| messages.iter().any(|msg| msg.id == item.message_id));
                let in_pending = pending_inputs
                    .is_some_and(|items| items.iter().any(|p| p.id == item.message_id));
                if in_transcript || in_pending {
                    return false;
                }
            }
            true
        });

        let mut outcome = StaleRestoreOutcome::default();
        let mut active_stale_notice = None;
        for stale in &state.stale_sends {
            if !self
                .handled_stale
                .insert((stale.ids.message_id.clone(), stale.earlier))
            {
                continue;
            }
            let refused = stale.reason != view::STALE_ANSWER;
            let Some(position) = self.pending.iter().position(|item| {
                item.message_id == stale.ids.message_id
                    && (refused
                        || (item.session_id == stale.ids.session_id
                            && (stale.targets.is_empty() || item.targets == stale.targets)))
            }) else {
                continue;
            };
            let saved = self.pending.remove(position);
            if refused {
                let owner =
                    (!stale.ids.session_id.is_empty()).then(|| stale.ids.session_id.clone());
                drafts
                    .loaded
                    .insert(saved.message_id.clone(), Default::default());
                let new_chat = self.new_chats.remove(&stale.ids.message_id);
                let shown = drafts.owner == owner;
                let elsewhere = |draft: &DraftEditor| {
                    draft.directory.is_some()
                        && saved.draft.directory.is_some()
                        && draft.directory != saved.draft.directory
                };
                let target = if shown {
                    Some(&*active)
                } else {
                    drafts.parked.get(&owner).map(|(draft, _)| draft)
                };
                let another_new_chat = owner.is_none()
                    && target.is_some_and(|draft| {
                        has_draft_content(draft)
                            && (elsewhere(draft)
                                || (!draft.kept.is_empty()
                                    && !draft.kept.contains(&saved.message_id)))
                    });
                if another_new_chat {
                    drafts.loaded.remove(&saved.message_id);
                    if shown {
                        outcome.notice = Some(stale.reason.clone());
                    } else {
                        self.session_notices.insert(owner, stale.reason.clone());
                    }
                    continue;
                }
                let typed_before_the_session = (new_chat
                    && owner.is_some()
                    && drafts
                        .parked
                        .get(&None)
                        .is_some_and(|(typed, _)| typed.kept.is_empty() && !elsewhere(typed)))
                .then(|| drafts.parked.remove(&None))
                .flatten();
                let target = if shown {
                    &mut *active
                } else {
                    &mut drafts.parked.entry(owner.clone()).or_default().0
                };
                if let Some((typed, _)) = typed_before_the_session {
                    *target = typed.followed_by(std::mem::take(target));
                }
                let after = self
                    .returned
                    .get(&owner)
                    .filter(|earlier| target.text().starts_with(earlier.as_str()))
                    .map_or(0, String::len);
                let end = target.restore_refused(saved.draft, after);
                if !target.kept.contains(&saved.message_id) {
                    target.kept.push(saved.message_id.clone());
                }
                self.returned
                    .insert(owner.clone(), target.text()[..end].to_owned());
                let caret = (target.text().encode_utf16().count(), 0);
                gpui_view::intelligent::restore_stale_asks(
                    transcript_ui,
                    &saved.session_id,
                    saved.asks,
                    saved.bindings,
                    None,
                );
                if shown {
                    *marks = caret;
                    outcome.restored_active = true;
                    outcome.notice = Some(stale.reason.clone());
                } else {
                    if let Some((_, parked_marks)) = drafts.parked.get_mut(&owner) {
                        *parked_marks = caret;
                    }
                    self.session_notices.insert(owner, stale.reason.clone());
                }
                continue;
            }
            if drafts.owner.as_deref() == Some(saved.session_id.as_str()) {
                active_stale_notice = Some(stale.reason.clone());
            }
            self.deferred
                .entry(saved.session_id.clone())
                .or_default()
                .push_back((saved, stale.reason.clone()));
        }

        if let Some(active_session) = drafts.owner.clone() {
            let safe = !has_draft_content(active)
                && !gpui_view::intelligent::has_asks_for_session(transcript_ui, &active_session);
            if safe
                && let Some((saved, reason)) = self
                    .deferred
                    .get_mut(&active_session)
                    .and_then(|queue| queue.pop_front())
            {
                drafts
                    .loaded
                    .insert(saved.message_id.clone(), Default::default());
                *active = saved.draft;
                active.kept = vec![saved.message_id];
                *marks = clamp_marks((active.text().encode_utf16().count(), 0), active.text());
                gpui_view::intelligent::restore_stale_asks(
                    transcript_ui,
                    &saved.session_id,
                    saved.asks,
                    saved.bindings,
                    Some(view::STALE_ANSWER),
                );
                outcome.restored_active = true;
                outcome.notice = Some(reason);
            } else if let Some(reason) = active_stale_notice {
                outcome.notice = Some(reason);
            }
        }

        let other_sessions: Vec<String> = self
            .deferred
            .keys()
            .filter(|id| drafts.owner.as_deref() != Some(id.as_str()))
            .cloned()
            .collect();
        for session_id in other_sessions {
            let key = Some(session_id.clone());
            let parked_busy = drafts
                .parked
                .get(&key)
                .is_some_and(|(parked, _)| has_draft_content(parked))
                || gpui_view::intelligent::has_asks_for_session(transcript_ui, &session_id);
            if !parked_busy
                && let Some((saved, reason)) = self
                    .deferred
                    .get_mut(&session_id)
                    .and_then(|queue| queue.pop_front())
            {
                let end = clamp_marks(
                    (saved.draft.text().encode_utf16().count(), 0),
                    saved.draft.text(),
                );
                drafts.parked.insert(key, (saved.draft, end));
                gpui_view::intelligent::restore_stale_asks(
                    transcript_ui,
                    &saved.session_id,
                    saved.asks,
                    saved.bindings,
                    Some(view::STALE_ANSWER),
                );
                self.session_notices.insert(Some(saved.session_id), reason);
            }
        }
        self.deferred.retain(|_, queue| !queue.is_empty());
        let pending = &self.pending;
        self.new_chats
            .retain(|id| pending.iter().any(|item| &item.message_id == id));
        outcome
    }
}

fn due_system_read(
    requested: Option<&(u64, ui::ModelSource, management::Tab)>,
    revision: Option<u64>,
    panel: Option<management::Tab>,
    settings: Option<management::Tab>,
    source: ui::ModelSource,
) -> Option<(u64, ui::ModelSource, management::Tab)> {
    let tab = match panel {
        Some(management::Tab::RemotePairing) => None,
        panel => panel.or(settings),
    };
    revision
        .zip(tab)
        .map(|(revision, tab)| (revision, source, tab))
        .filter(|wanted| requested != Some(wanted))
}

fn shown_system(
    open: Option<management::Tab>,
    page: Page,
    settings_page: usize,
    management_open: bool,
) -> Option<management::Tab> {
    open.or(match settings_page {
        59 if page == Page::Settings && !management_open => Some(management::Tab::RemotePairing),
        60 if page == Page::Settings && !management_open => Some(management::Tab::Dots),
        _ => None,
    })
}

impl Desktop {
    fn system_shown(&self) -> Option<management::Tab> {
        shown_system(
            self.system,
            self.state.page,
            self.settings_page,
            self.management_console.open.is_some(),
        )
    }

    fn sync_settings_system(&mut self) {
        let revision = self.state.connection.revision();
        if self.system.is_none()
            && revision.is_some()
            && let Some(tab) = self.management_console.open.and_then(|page| page.tab())
        {
            self.open_system(tab);
            return;
        }
        let settings = self.system_shown().filter(|_| self.system.is_none());
        if revision.is_none() || self.system.or(settings).is_none() {
            self.requested_settings_system = None;
            return;
        }
        let Some(wanted) = due_system_read(
            self.requested_settings_system.as_ref(),
            revision,
            self.system,
            settings,
            self.system_source(),
        ) else {
            return;
        };
        if self.state.system_busy {
            return;
        }
        let (revision, source, tab) = wanted.clone();
        let intent = if self.system.is_none() {
            Intent::ReadSystem { revision, source }
        } else {
            tab.read_intent(revision, source)
        };
        if self.write(intent) {
            self.requested_settings_system = Some(wanted);
        }
    }

    fn new(
        application: Rc<dyn Application>,
        layout_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) -> Result<Self, String> {
        crate::fonts::register(cx.text_system())?;
        Self::new_window(application, layout_path, None, window, cx)
    }

    fn new_window(
        application: Rc<dyn Application>,
        layout_path: PathBuf,
        meeting: Option<meeting::Panel>,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) -> Result<Self, String> {
        let meeting_window = meeting.is_some();
        let (wake, changes) = async_channel::bounded(1);
        let watching = application.watch(wake.clone());
        let state = application.snapshot();
        let (sender, receiver) = async_channel::unbounded();
        let completion_keys = Rc::new(RefCell::new(CompletionKeys::default()));
        let dispatch = sender.clone();
        let keys = completion_keys.clone();
        let composer = Input::composer(
            window,
            cx,
            "Message draft. Enter sends. Shift-Enter inserts a line break.",
            Rc::new(move |event| {
                if let InputEvent::CopyPasted { selected, .. } = &event
                    && !keys
                        .borrow()
                        .pasted_labels
                        .iter()
                        .any(|label| selected.contains(label))
                {
                    return false;
                }
                if let InputEvent::Command { command, shift } = event {
                    let keys = keys.borrow();
                    let consumed = match command {
                        InputCommand::Enter => !shift,
                        InputCommand::Tab | InputCommand::Backtab => true,
                        InputCommand::Escape => keys.open || keys.dismissible,
                        InputCommand::Up | InputCommand::Down => keys.has_items && !shift,
                        InputCommand::Home | InputCommand::End => false,
                    };
                    if !consumed {
                        return false;
                    }
                }
                dispatch.try_send(Action::Input(event)).is_ok()
            }),
        )?
        .with_placeholder("Message YCoding…");
        let keyboard = Rc::new(RefCell::new(KeyboardState::default()));
        let key_state = keyboard.clone();
        let keys = sender.clone();
        let menu = sender.clone();
        let window_services = WindowServices::install(
            composer.native_window(),
            meeting.is_none().then_some(Box::new(move |action| {
                let action = match action {
                    MenuAction::LiveControl => Action::Live(live_control::Action::Toggle),
                    MenuAction::Find => Action::Find(None),
                    MenuAction::Settings => Action::Intent(Intent::Show(Page::Settings)),
                    MenuAction::NewChat => Action::Intent(Intent::NewChat),
                };
                let _ = menu.try_send(action);
            })),
            Rc::new(move |input, editable, modal| {
                let state = key_state.borrow();
                if state.workbench
                    && matches!(
                        input.key.as_str(),
                        "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Enter" | "Escape"
                    )
                {
                    return keys.try_send(Action::WorkbenchKey(input.key)).is_ok();
                }
                let modal = modal || state.tools;
                let recording = state.recording && !modal;
                if recording {
                    let traverse = matches!(input.key.as_str(), "Escape" | "Tab");
                    return keys.try_send(Action::Shortcut(input)).is_ok() && !traverse;
                }
                let focus = keyboard::Focus {
                    editable,
                    modal,
                    palette: state.palette,
                };
                keyboard::desktop_shortcut(&input, focus, &state.shortcuts)
                    .or_else(|| keyboard::plain_shortcut(&input, focus, state.plain))
                    .is_some_and(|action| keys.try_send(Action::RunShortcut(action)).is_ok())
            }),
        )?;
        let focus = cx.focus_handle();
        let mode_focus = cx.focus_handle().tab_stop(true);
        let settings_scroll = ScrollHandle::new();
        let transcript_scroll = ScrollHandle::new();
        let initial_focus = match state.page {
            Page::Chat => composer.focus_handle(cx),
            Page::Settings => mode_focus.clone(),
            _ => focus.clone(),
        };
        window.focus(&initial_focus, cx);
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        access::observe_window_return(window, cx, |root| {
            if let Some(desktop) = &mut root.0 {
                desktop.attention_output.clear_notifications();
                desktop.attention_output.check_access(false);
                desktop.on_window_focus_recheck();
            }
        });
        cx.observe_window_activation(window, |root, window, cx| {
            if !window.is_window_active()
                && let Some(desktop) = &mut root.0
                && desktop.screen_index.guiding()
            {
                desktop.screen_index.end_guide();
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_visibility(window, |root, _, window, cx| {
            if !window.is_visible()
                && let Some(desktop) = &mut root.0
            {
                desktop.screen_index.end_guide();
            }
            cx.notify();
        })
        .detach();
        let closing = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = closing.update(cx, |root, cx| {
                if let Some(desktop) = &mut root.0 {
                    desktop.voice.close();
                    desktop.dismiss_meeting_preview(window, cx);
                    desktop.save_window_state(window, cx);
                    desktop
                        .drafts
                        .keep_unsent(&desktop.draft, &desktop.unsent, &desktop.state);
                }
            });
            true
        });
        cx.observe_window_bounds(window, |root, window, _| {
            if let Some(desktop) = &mut root.0 {
                desktop.track_window_bounds(window);
            }
        })
        .detach();
        let tick = wake.clone();
        let events = cx.spawn_in(window, async move |root, cx| {
            while let Ok(action) = receiver.recv().await {
                if root
                    .update_in(cx, |root, window, cx| {
                        if let Some(root) = &mut root.0 {
                            root.refresh(window, cx);
                            let committing = matches!(
                                &action,
                                Action::ApplyModel
                                    | Action::ConversationModel(_)
                                    | Action::Compose
                                    | Action::Input(InputEvent::Command {
                                        command: InputCommand::Enter,
                                        ..
                                    })
                                    | Action::RetryComposer
                            );
                            root.handle(action, window, cx);
                            if committing {
                                root.refresh(window, cx);
                            }
                            root.sync_voice_scope();
                            root.sync_live(window, cx);
                            root.sync_workbench();
                            root.page_find();
                            root.report_reader();
                            root.page_reader();
                            root.update_inputs();
                            if root.next_tick(watching).is_some() {
                                let _ = tick.try_send(());
                            }
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let snapshots = cx.spawn_in(window, async move |root, cx| {
            let mut timeout = Some(Duration::ZERO);
            let mut next_frame = cx.background_executor().now();
            loop {
                if let Some(delay) = timeout {
                    let timer = cx.background_executor().timer(delay);
                    let _ =
                        futures_util::future::select(std::pin::pin!(changes.recv()), timer).await;
                } else if changes.recv().await.is_err() {
                    break;
                }
                let delay = next_frame.saturating_duration_since(cx.background_executor().now());
                if !delay.is_zero() {
                    cx.background_executor().timer(delay).await;
                    let _ = changes.try_recv();
                }
                next_frame = cx.background_executor().now() + ui::STREAM_FRAME;
                let Ok(Some(next)) = root.update_in(cx, |root, window, cx| {
                    let root = root.0.as_mut()?;
                    if root.refresh(window, cx) {
                        root.update_inputs();
                        cx.notify();
                    }
                    root.page_find();
                    root.report_reader();
                    if root.page_reader() {
                        cx.notify();
                    }
                    root.poll_remote();
                    root.poll_meeting();
                    root.poll_quick_recents();
                    root.service_tick();
                    if root
                        .pairing_identity()
                        .is_some_and(|(_, _, pairing)| !pairing.active_at(management::now_ms()))
                    {
                        root.clear_pairing_disclosure();
                        cx.notify();
                    }
                    Some(root.next_tick(watching))
                }) else {
                    break;
                };
                timeout = next;
            }
        });
        let live = live_control::Panel::load(layout_path.with_file_name("live-control.json"));
        cx.set_global(crate::project_notify::Store::load(
            layout_path.with_file_name("project-notify.json"),
        ));
        let (attention, attention_notice) =
            match preferences::Attention::load(&layout_path.with_file_name("attention.json")) {
                Ok(value) => (value, None),
                Err(error) => (preferences::Attention::default(), Some(error.to_owned())),
            };
        let (app_preferences, app_preferences_notice) =
            match preferences::App::load(&layout_path.with_file_name("app.json")) {
                Ok(value) => (value, None),
                Err(error) => (preferences::App::default(), Some(error.to_owned())),
            };
        let (voice_prefs, voice_notice) =
            match crate::voice_audio::Prefs::load(&layout_path.with_file_name("voice.json")) {
                Ok(prefs) => (prefs, None),
                Err(error) => (crate::voice_audio::Prefs::default(), Some(error.to_owned())),
            };
        let settings_path = layout_path.with_file_name("settings.json");
        let (appearance, presentation_notice) = settings::load_presentation(&settings_path);
        if meeting.is_none() {
            for image in settings_pages::scheme_art() {
                image.clone().get_render_image(window, cx);
            }
        }
        let mut companion = companion::Panel::new(&appearance, window, cx);
        let workbench = workbench::Bench::load(
            &layout_path,
            workbench::scope(&state, meeting.is_some()),
            companion.state.open,
        );
        companion.state.open = workbench.state.layout.companion.open
            && appearance.companion == presentation::CompanionLaunch::Auto;
        if let Some(tab) = workbench.companion_tab() {
            companion.state.tab = tab;
        }
        let drafts = DraftSlots {
            owner: state.chat.selected_session.clone(),
            ..Default::default()
        };
        let mut root = Self {
            _window_services: window_services,
            meeting,
            meeting_window: None,
            main_window: None,
            _events: events,
            _snapshots: snapshots,
            _escape: live_control::watch_escape(
                sender.clone(),
                crate::gpui_input::window_escape_is_spent,
                crate::gpui_input::current_key_press,
                cx,
            ),
            application,
            state,
            sender,
            focus,
            mode_focus,
            composer,
            editor_context_focus: cx.focus_handle().tab_stop(true),
            keyboard,
            completion_keys,
            inputs: HashMap::new(),
            update_relaunch: ui::UpdateRelaunch::default(),
            draft: DraftEditor::default(),
            media_player: None,
            thumbnails: Vec::new(),
            drafts,
            unsent: unsent_store(&layout_path, meeting_window),
            queued_answer_drafts: QueuedAnswerDrafts::default(),
            dot_question_choices: HashMap::new(),
            reset_composer_undo: false,
            caret: 0,
            selection: 0,
            composing: false,
            draft_sync: false,
            completion: Default::default(),
            suggestion_scroll: 0.,
            files: Default::default(),
            requested_composer: None,
            requested_editor: None,
            requested_models: None,
            dismissed_notice: None,
            opening_session: None,
            pending_manage_row: None,
            chosen_folder: None,
            connection: Default::default(),
            searched: false,
            pane: Pane::Transcript,
            rail_filter: RailFilter::All,
            rail_scroll: Default::default(),
            session_filter: panels::LibraryFilter::default(),
            pin_mode: false,
            model: None,
            model_cursor: None,
            model_profile_pending: false,
            custom_model: false,
            conversation_menu: false,
            model_stage_focus: cx.focus_handle().tab_stop(true),
            model_scroll: ScrollHandle::new(),
            palette_scroll: ScrollHandle::new(),
            model_return_focus: None,
            profile: None,
            variant: None,
            requested_backend_settings: None,
            requested_settings_system: None,
            system: None,
            revealed_pairing: None,
            suppressed_pairing: None,
            pairing_copy: None,
            services: Default::default(),
            management_console: management_console::State::default(),
            decision_history: None,
            account: account::State::default(),
            invitation: invitation::Form::default(),
            system_opener: None,
            system_close_focus: cx.focus_handle(),
            settings_service_focus: cx.focus_handle(),
            remote_poll: std::time::Instant::now(),
            request: None,
            collapsed_decision: None,
            review_drafts: Vec::new(),
            review_submissions: Vec::new(),
            sent_requests: Vec::new(),
            sent_child_answers: Vec::new(),
            kept_answers: Default::default(),
            prompted_child_answer: None,
            suspended_answer: None,
            suspended_answer_field: None,
            find: false,
            atelier_view: crate::atelier::View::Focus,
            focus_jump: None,
            board: Default::default(),
            evidence: Default::default(),
            evidence_focus: cx.focus_handle().tab_stop(true),
            atelier_return: None,
            atelier_sheets: HashMap::new(),
            atelier_tabs: [
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ],
            atelier_switcher: false,
            picker_open: false,
            composer_menu: None,
            composer_menu_focus: cx.focus_handle().tab_stop(true),
            approval_focus: cx.focus_handle().tab_stop(true),
            component_page: None,
            screen_index: screen_index::ReviewStore::load(
                layout_path.with_file_name("screen-review-v3.json"),
                String::new(),
            ),
            guide_focus: cx.focus_handle(),
            files_panel: files::Panel::default(),
            team_ops_route: None,
            tab_slide: (0, 0, 0),
            tab_glide: motion::Glide::new(0.),
            send_glide: motion::Glide::new(0.),
            reveals: motion::Reveals::default(),
            glow: glow::Glow::Off,
            switcher_return: None,
            reading: reading::Panels::default(),
            reading_focus: cx.focus_handle(),
            sessions_focus: cx.focus_handle(),
            panel_switches: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            atelier_zoom: 100,
            atelier_floating: Rc::new(std::cell::Cell::new(168.)),
            viewport: Rc::new(std::cell::Cell::new((1440., 900.))),
            atelier_scroll: ScrollHandle::new(),
            atelier_board_newest: true,
            atelier_board_anchor: Rc::default(),
            atelier_timeline_scroll: ScrollHandle::new(),
            atelier_fit: Rc::default(),
            find_page: None,
            reported: None,
            reader_jump: None,
            scroll: transcript_scroll.clone(),
            transcript_ui: gpui_view::TranscriptUi::new(transcript_scroll),
            retained_transcript: None,
            restoring_footer: None,
            palette: Default::default(),
            return_focus: None,
            shortcuts: ShortcutEditor::load(settings_path.clone()),
            layout_path,
            appearance,
            appearance_dialog: None,
            presentation_notice,
            settings_appearance_focus: cx.focus_handle().tab_stop(true),
            updates_anchor: gpui::ScrollAnchor::for_handle(settings_scroll.clone()),
            settings_scroll,
            settings_body_focus: cx.focus_handle().tab_stop(true),
            settings_motion_focus: cx.focus_handle().tab_stop(true),
            office_store: office::OfficeStore::load(settings_path.with_file_name("office.json")),
            settings_page: 49,
            settings_list_open: false,
            access_card: None,
            mac_access: access::MacAccess::default(),
            read_notifications: Default::default(),
            latency_log_open: false,
            monitoring_open: false,
            updates_focus: cx.focus_handle().tab_stop(true),
            focus_updates_on_settings_entry: false,
            companion,
            quick_panel: None,
            quick_recents: None,
            companion_window: None,
            workbench,
            voice: voice::Voice::new(voice_prefs, cx),
            live,
            attention_output: AttentionOutput::new(attention, wake),
            app_preferences,
            app_preferences_notice,
            attention: Default::default(),
            attention_scope: (0, None),
            notice: attention_notice.or(voice_notice),
            announced: String::new(),
            dialog: false,
            tools: None,
            chrome_proposal: None,
            interaction_image: None,
            tool_sequence: 0,
            new_assistance: None,
        };
        root.track_window_bounds(window);
        root.reading.left = root.workbench.state.layout.sessions.open;
        let inspect = root.sender.clone();
        root.transcript_ui.inspect = Some(Rc::new(move |key| {
            let _ = inspect.try_send(Action::Evidence(evidence::Action::Inspect(key)));
        }));
        let reuse = root.sender.clone();
        root.transcript_ui.reuse_image = Some(Rc::new(move |selection| {
            let _ = reuse.try_send(Action::ReferenceImage(selection));
        }));
        gpui_view::intelligent::persist_scenarios(
            &root.transcript_ui,
            root.layout_path.with_file_name("scenarios.json"),
        );
        if root.meeting.is_some() {
            root.atelier_view = crate::atelier::View::Focus;
            root.draft.directory = root
                .meeting
                .as_ref()
                .and_then(|panel| panel.directory.clone());
            if root.state.meeting.room.is_none() {
                root.focus_field("meeting-url", window, cx);
            }
            root.application.submit(Intent::MeetingWindow(true))?;
            let application = root.application.clone();
            cx.on_release(move |_, _| {
                let _ = application.submit(Intent::MeetingWindow(false));
            })
            .detach();
        } else {
            root.apply_theme(cx);
        }
        root.sync_decision_dock(window, cx);
        root.update_inputs();
        Ok(root)
    }

    fn write(&mut self, intent: Intent) -> bool {
        match self.application.submit(intent) {
            Ok(()) => true,
            Err(message) => {
                self.notice = Some(view::safe_text(message));
                false
            }
        }
    }

    fn open_office(&mut self) {
        self.dispatch(Intent::Show(Page::Team));
        self.office_store.set_visible(true);
    }

    fn office_handler(&self) -> Rc<dyn Fn(office::OfficeAction)> {
        let tx = self.sender.clone();
        Rc::new(move |action| {
            let _ = tx.try_send(Action::Office(action));
        })
    }

    fn folder_is_there(&mut self, directory: &str) -> bool {
        let missing = missing_folder(directory);
        let there = missing.is_none();
        if let Some(message) = missing {
            self.notice = Some(message);
        }
        there
    }

    fn new_chat_in(&mut self, directory: String) {
        if !self.folder_is_there(&directory) {
            return;
        }
        self.notice = None;
        self.dispatch(Intent::NewChat);
        self.drafts.pick(&mut self.draft, directory);
    }

    fn dispatch(&mut self, intent: Intent) {
        if matches!(intent, Intent::Show(_)) {
            self.decision_history = None;
            self.component_page = None;
            self.screen_index.decision = None;
            self.screen_index.sidebar = None;
            self.screen_index.new_chat_location = false;
        }
        let new_directory = if intent == Intent::NewChat
            && self.quick_panel == Some(shell::quick_panel::Kind::Sessions)
        {
            selected_directory(&self.state).map(str::to_owned)
        } else {
            None
        };
        if let Some(directory) = &new_directory
            && !self.folder_is_there(directory)
        {
            return;
        }
        if matches!(
            &intent,
            Intent::Show(_)
                | Intent::NewChat
                | Intent::SelectSession { .. }
                | Intent::OpenTeamChild { .. }
                | Intent::OpenProjectConversation(_)
                | Intent::OpenDotThread(_)
                | Intent::Disconnect
        ) {
            self.pending_manage_row = None;
        }
        if matches!(
            &intent,
            Intent::Show(_) | Intent::NewChat | Intent::SelectSession { .. }
        ) {
            if matches!(&intent, Intent::NewChat | Intent::SelectSession { .. }) {
                self.inputs.remove("workspace-file-search");
            }
            self.quick_panel = None;
            self.office_store.set_visible(false);
            self.screen_index.cancel_workspace();
            match &intent {
                Intent::Show(page) => self
                    .companion
                    .pending_open
                    .begin_page_intent(*page, self.state.page),
                _ => self.companion.pending_open.clear(),
            }
        }
        if let Intent::OpenProjectConversation(target) = &intent
            && !target.matches(&self.state)
        {
            return;
        }
        if let Intent::OpenTeamChild {
            revision,
            master_id,
            child_id,
        } = &intent
            && !crate::team::current(&self.state).is_some_and(|(team, current)| {
                current == *revision
                    && team.session_id == *master_id
                    && team
                        .children
                        .iter()
                        .any(|child| child.session_id == *child_id)
            })
        {
            return;
        }
        if !matches!(
            intent,
            Intent::ReadSystem { .. }
                | Intent::ManageSystem { .. }
                | Intent::LoadMeetingCapabilities(_)
        ) {
            if self.system.is_some() {
                self.reset_service_form();
            }
            self.system = None;
            self.clear_pairing_disclosure();
            self.system_opener = None;
        }
        let switching_project_conversation = matches!(&intent,
            Intent::OpenProjectConversation(target)
                if self.state.chat.selected_session.as_ref() != Some(&target.master_session_id));
        if switching_project_conversation
            || matches!(
                intent,
                Intent::SelectSession { .. }
                    | Intent::OpenTeamChild { .. }
                    | Intent::NewChat
                    | Intent::OpenDotThread(_)
            )
        {
            self.pane = Pane::Transcript;
            self.park_review();
            self.close_request();
            self.find = false;
            self.inputs.remove("find");
            self.scroll.scroll_to_bottom();
            self.dot_question_choices.clear();
        }
        if matches!(intent, Intent::TeamShellControl { .. }) {
            self.dismissed_notice = None;
        }
        if intent == Intent::Refresh {
            self.sent_requests.clear();
            self.requested_models = None;
            self.requested_composer = None;
        }
        let opening = match &intent {
            Intent::SelectSession {
                revision,
                session_id,
            } => Some((*revision, session_id.clone())),
            Intent::OpenTeamChild {
                revision, child_id, ..
            } => Some((*revision, child_id.clone())),
            Intent::OpenProjectConversation(target) if switching_project_conversation => {
                Some((target.revision, target.master_session_id.clone()))
            }
            _ => None,
        };
        let navigating =
            opening.is_some() || matches!(intent, Intent::NewChat | Intent::OpenDotThread(_));
        if self.write(intent) && navigating {
            if let Some(directory) = new_directory {
                self.drafts.start_in(directory);
            }
            if opening.as_ref().map(|(_, id)| id) != self.state.chat.selected_session.as_ref() {
                self.voice.close();
            }
            self.opening_session = opening;
        }
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut App) -> bool {
        if let Some(markdown) = self.application.take_transcript_copy() {
            self.transcript_ui.copy(markdown, cx);
        }
        let (event_scope, events) = self.application.drain_attention();
        let snapshot = self.application.snapshot();
        let revision = snapshot.connection.revision();
        let scope = (snapshot.connection.generation, revision);
        if self.attention_scope != scope {
            self.attention
                .reset(|effect| self.attention_output.effect(effect, None));
            self.attention_output.reset();
            self.attention_scope = scope;
        }
        if let Some((groups, _)) = view::displayable_at(&snapshot.projects, &snapshot.connection)
            && cx
                .try_global::<crate::project_notify::Store>()
                .is_some_and(|store| store.stale(groups))
        {
            cx.global_mut::<crate::project_notify::Store>()
                .follow(groups);
        }
        if (event_scope.generation, event_scope.revision()) == scope {
            for event in &events {
                if let Some(session) = attention::session_of(event)
                    && let Some(store) = cx.try_global::<crate::project_notify::Store>()
                    && !store.delivers(session, |id| parent_session(&snapshot, id))
                {
                    continue;
                }
                self.attention.event(
                    event,
                    self.attention_output.settings,
                    window.is_window_active(),
                    |effect| {
                        self.attention_output
                            .effect(effect, Some((&snapshot, event)));
                    },
                );
            }
        }
        let attention_changed =
            self.attention_output.drain(window.is_window_active()) | !events.is_empty();
        let composing = self.composer.is_composing();
        let composition_ended = self.composing && !composing;
        self.composing = composing;
        if composition_ended {
            self.read_composer();
        }
        if Arc::ptr_eq(&self.state, &snapshot) {
            return attention_changed || composition_ended;
        }
        let update_installed =
            snapshot.desktop_update.installed.is_some() && !self.update_relaunch.attempted();
        self.follow_tool_footer(&snapshot);
        if self.state.sessions_search != snapshot.sessions_search {
            for scroll in &mut self.rail_scroll {
                scroll.follow_search(&snapshot.sessions_search);
            }
        }
        let prior_page = self.state.page;
        if self.state.model_catalog_epoch != snapshot.model_catalog_epoch {
            self.requested_models = None;
            self.model = None;
            self.model_cursor = None;
            self.profile = None;
            self.variant = None;
        }
        if let (Some(before), Some(after)) = (&self.state.chat.session, &snapshot.chat.session)
            && before.id == after.id
            && before.running
            && !after.running
        {
            self.requested_models = None;
        }
        if self.state.connection.revision() != revision {
            self.review_drafts.clear();
            self.sent_requests.clear();
            self.sent_child_answers.clear();
            self.collapsed_decision = None;
            self.close_request();
            self.draft.model = None;
            self.draft.autonomy = None;
            self.requested_models = None;
            self.requested_composer = None;
            self.opening_session = None;
            self.pending_manage_row = None;
            self.chosen_folder = None;
            self.model = None;
            self.model_cursor = None;
            self.profile = None;
            self.variant = None;
        }
        if requests::review_scope(&self.state) != requests::review_scope(&snapshot) {
            self.review_drafts.clear();
            if self
                .request
                .as_ref()
                .is_some_and(|request| matches!(request.item.kind, ui::RequestKind::Review(_)))
            {
                self.close_request();
            }
        }
        if self.state.connection.generation != snapshot.connection.generation
            || self.state.settings != snapshot.settings
            || self.state.connection.revision() != revision
        {
            self.screen_index.set_scope(String::new());
            self.screen_index.end_guide();
        }
        let revision_changed = self.state.connection.revision() != revision;
        let session_changed = session_scope_changed(&self.state, &snapshot);
        if revision_changed || session_changed {
            self.screen_index.end_guide();
            self.screen_index.cancel_workspace();
            self.companion.pending_open.clear();
            self.composer_menu = None;
            self.suppressed_pairing = None;
            self.reset_service_form();
            self.prompted_child_answer = None;
            self.collapsed_decision = None;
            self.suspended_answer = None;
            self.suspended_answer_field = None;
            self.close_request();
        }
        if self.state.page == Page::Settings && snapshot.page != Page::Settings {
            self.access_card = None;
        }
        if revision_changed || snapshot.page != Page::Settings {
            self.latency_log_open = false;
            self.monitoring_open = false;
        }
        if prior_page != snapshot.page {
            self.composer_menu = None;
            if snapshot.page != Page::Team {
                self.team_ops_route = None;
            }
            if snapshot.page != Page::Chat {
                self.companion.pending_open.clear();
            }
        }
        if revision_changed {
            self.find_page = None;
        }
        if self
            .state
            .chat
            .tool_session
            .as_ref()
            .map(|session| (&session.id, &session.directory, &session.workspace_id))
            != snapshot
                .chat
                .tool_session
                .as_ref()
                .map(|session| (&session.id, &session.directory, &session.workspace_id))
            && self.state.chat.tool_session.is_some()
        {
            self.requested_composer = None;
        }
        if session_changed {
            self.model = None;
            self.model_cursor = None;
            self.profile = None;
            self.variant = None;
            gpui_view::intelligent::BlockView::reset_focus_stage_reveal(window, cx);
            if latest_has_interactive(&snapshot) {
                self.scroll.set_offset(gpui::point(px(0.), px(0.)));
            } else {
                self.scroll.scroll_to_bottom();
            }
            self.find = false;
            self.inputs.remove("find");
            self.retained_transcript = None;
            self.focus_jump = None;
            self.reader_jump = None;
            self.reported = None;
            self.atelier_return = None;
            self.atelier_sheets.clear();
            self.transcript_ui.reset_reading();
            self.board = Default::default();
            self.evidence = Default::default();
            self.reading.follow_latest();
            self.reading.menu = false;
            self.atelier_scroll.set_offset(gpui::point(px(0.), px(0.)));
            self.atelier_board_newest = true;
            self.atelier_board_anchor.borrow_mut().take();
            self.atelier_timeline_scroll.scroll_to_bottom();
        } else if matches!(snapshot.chat.transcript, Read::Loading) {
            if view::displayable(&self.state.chat.transcript, &self.state.connection).is_some() {
                self.retained_transcript = Some(self.state.clone());
            }
        } else {
            self.retained_transcript = None;
            if self.atelier_view == crate::atelier::View::Canvas {
                self.anchor_board(&snapshot);
            }
            if self.atelier_view == crate::atelier::View::Focus
                && self.focus_jump.is_none()
                && self.scroll.max_offset().y + self.scroll.offset().y <= px(24.)
                && !self
                    .state
                    .chat
                    .transcript_pages
                    .as_ref()
                    .zip(snapshot.chat.transcript_pages.as_ref())
                    .is_some_and(|(old, new)| {
                        old.prepend != new.prepend
                            && old.page.first().is_some_and(|id| {
                                new.page.first() != Some(id) && new.page.holds(id)
                            })
                    })
                && self.state.chat.transcript != snapshot.chat.transcript
                && !latest_has_interactive(&snapshot)
            {
                self.scroll.scroll_to_bottom();
            }
        }
        if let Some(id) = &self.evidence.following
            && view::visible(&snapshot.chat.transcript, revision).is_some_and(|messages| {
                messages
                    .iter()
                    .any(|message| message.from_user && &message.id == id)
            })
        {
            if self.atelier_view == crate::atelier::View::Focus
                && self.scroll.max_offset().y + self.scroll.offset().y <= px(24.)
            {
                self.scroll.scroll_to_bottom();
            }
            self.evidence.following = None;
        }
        let child_result = (self.state.chat.child_answer_result
            != snapshot.chat.child_answer_result)
            .then(|| snapshot.chat.child_answer_result.clone())
            .flatten();
        let review_result = (self.state.review_answer_result != snapshot.review_answer_result)
            .then(|| snapshot.review_answer_result.clone())
            .flatten();
        let outbox_grew = snapshot.chat.outbox.len() > self.state.chat.outbox.len();
        self.sync_meeting(&snapshot, window, cx);
        if self
            .media_player
            .as_ref()
            .is_some_and(|player| !player.source.current(&snapshot))
            || self
                .transcript_ui
                .video
                .as_ref()
                .is_some_and(|(selection, _)| selection.current(&snapshot).is_none())
        {
            self.media_player = None;
            self.transcript_ui.video = None;
        }
        self.state = snapshot;
        self.sync_voice_scope();
        self.sync_live(window, cx);
        if outbox_grew {
            self.scroll.scroll_to_bottom();
        }
        if let Some(result) = review_result {
            self.settle_review_answer(result);
        }
        self.reconcile_reviews();
        self.kept_answers.settle(&self.state);
        if self
            .suppressed_pairing
            .as_ref()
            .is_some_and(|(revision, source, pairing)| {
                view::pairing(&self.state, *revision, source) != Some(pairing)
            })
        {
            self.suppressed_pairing = None;
        }
        if self
            .pairing_identity()
            .is_some_and(|(revision, source, pairing)| {
                &self.system_source() != source
                    || view::pairing(&self.state, *revision, source) != Some(pairing)
                    || !pairing.active_at(management::now_ms())
            })
        {
            self.clear_pairing_disclosure();
        }
        if let Some(result) = child_result {
            self.settle_child_answer(result, window, cx);
        }
        self.sync_companion(window, cx);
        self.sync_interaction(window, cx);
        self.read_composer();
        let prior_draft = self.draft.text().to_owned();
        let mut marks = (self.caret, self.selection);
        let changed_owner = self.drafts.sync(&mut self.draft, &self.state, &mut marks);
        if changed_owner
            && let Some(notice) = self
                .queued_answer_drafts
                .take_session_notice(&self.state.chat.selected_session)
        {
            self.notice = Some(notice);
        }
        let stale_restore = self.queued_answer_drafts.reconcile(
            &self.state,
            &mut self.drafts,
            &mut self.draft,
            &mut marks,
            &self.transcript_ui,
        );
        if let Some(notice) = stale_restore.notice {
            self.notice = Some(notice);
        }
        if let Some(notice) =
            self.drafts
                .show_unsent(&self.state.unsent, &mut self.draft, &self.unsent)
        {
            self.notice = Some(notice);
            marks = clamp_marks(
                (self.draft.text().encode_utf16().count(), 0),
                self.draft.text(),
            );
        }
        if changed_owner || stale_restore.restored_active || self.draft.text() != prior_draft {
            self.draft_sync = true;
            self.reset_composer_undo |= changed_owner;
            (self.caret, self.selection) = if changed_owner || stale_restore.restored_active {
                clamp_marks(marks, self.draft.text())
            } else {
                (0, 0)
            };
        }
        if self
            .opening_session
            .as_ref()
            .is_some_and(|(revision, id)| opening_settled(&self.state, *revision, id))
        {
            self.opening_session = None;
        }
        if let Some(pending) = &self.pending_manage_row {
            match pending.poll(&self.state, self.opening_session.as_ref()) {
                ManageRowPoll::Wait => {}
                ManageRowPoll::Open => {
                    self.pending_manage_row = None;
                    self.open_session_screen(73, window, cx);
                }
                ManageRowPoll::Clear => {
                    self.pending_manage_row = None;
                }
            }
        }
        if let Some((revision, chosen)) = &self.chosen_folder
            && self
                .state
                .opened_directory
                .as_ref()
                .is_some_and(|result| result.revision == *revision && &result.value.path == chosen)
        {
            self.drafts.pick(&mut self.draft, chosen.clone());
            self.chosen_folder = None;
            if let Some(tab) = self.system.filter(|tab| tab.service().is_some()) {
                self.reset_service_form();
                self.open_system(tab);
            }
        }
        if matches!(self.state.chat.requests, Read::Ready(_))
            && !self.inline_child_answer_open()
            && self
                .request
                .as_ref()
                .is_some_and(|request| request.key.current(&self.state) != Some(&request.item))
        {
            let docked = self.request.as_ref().is_some_and(|request| request.docked);
            self.dismiss_request(window, cx);
            if !docked {
                self.notice = Some("The request changed. Open it again before answering.".into());
            }
        }
        if self.state.page != prior_page {
            if self.state.page == Page::Settings && self.focus_updates_on_settings_entry {
                self.focus_updates_on_settings_entry = false;
                self.focus_updates(window, cx);
            } else if self.state.page == Page::Settings && !self.settings_list_open {
                window.focus(&self.settings_body_focus, cx);
            } else if view::focus_connection_mode(Some(prior_page), self.state.page) {
                window.focus(&self.mode_focus, cx);
            } else if self.state.page == Page::Chat && !self.palette.is_open() {
                if self.state.project_home.conversation.is_some() {
                    self.set_atelier_view(crate::atelier::View::Focus);
                }
                window.focus(&self.composer.focus_handle(cx), cx);
            } else if self.state.page == Page::Projects
                || (prior_page == Page::Chat && self.composer.focus_handle(cx).is_focused(window))
            {
                window.focus(&self.focus, cx);
            }
        }
        self.sync_backend_settings(false);
        self.sync_settings_system();
        self.sync_decision_dock(window, cx);
        self.refresh_tools(window, cx);
        if self.state.page == Page::Chat {
            if let Some(id) = self.screen_index.take_workspace(&self.state) {
                if matches!(id, 34..=38 | 44) {
                    self.composer_menu = Some(id);
                } else if id == decision_history::SCREEN_ID {
                    self.open_decision_history();
                } else {
                    self.open_session_screen(id, window, cx);
                }
            }
            if let Some(action) = self.companion.pending_open.take_on_chat() {
                self.apply_companion_open(action, window, cx);
            }
        }
        if update_installed {
            self.finish_desktop_update(cx);
        }
        true
    }

    fn sync_backend_settings(&mut self, force: bool) {
        let Some(revision) = self.state.connection.revision().filter(|_| {
            self.state.page == Page::Settings
                || self.state.page == Page::Usage
                    && self.state.usage_query.view == crate::usage::View::Usage
                || self.management_console.reads_diagnostics()
        }) else {
            self.requested_backend_settings = None;
            return;
        };
        if self.state.backend_settings_busy {
            return;
        }
        let source = self.system_source();
        if !force
            && self
                .requested_backend_settings
                .as_ref()
                .is_some_and(|(current, owner)| *current == revision && owner == &source)
        {
            return;
        }
        if self.write(Intent::ReadBackendSettings {
            revision,
            source: source.clone(),
        }) {
            self.requested_backend_settings = Some((revision, source));
        }
    }

    fn backend_settings_current(
        &self,
        revision: u64,
        source: &ui::ModelSource,
        change: &ui::BackendSettingsChange,
    ) -> bool {
        self.state.page == Page::Settings
            && self.system.is_none()
            && self.state.connection.revision() == Some(revision)
            && self.system_source() == *source
            && !self.state.backend_settings_busy
            && !self.state.backend_settings_review
            && view::visible(&self.state.backend_settings, Some(revision)).is_some_and(|current| {
                &current.source == source
                    && match change {
                        ui::BackendSettingsChange::QuotaRefreshInterval(seconds) => {
                            crate::quota_interval::allows_local_change(
                                self.state.connection.mode,
                                &current.quota_refresh,
                                *seconds,
                            )
                        }
                        _ => settings::allows_backend_change(current, change),
                    }
            })
    }

    fn confirm_backend_settings(
        &mut self,
        change: ui::BackendSettingsChange,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        use ui::BackendSettingsChange;
        let Some(revision) = self.state.connection.revision() else {
            return;
        };
        let source = self.system_source();
        if !self.backend_settings_current(revision, &source, &change) {
            self.notice =
                Some("Refresh the current backend settings before making a change.".into());
            return;
        }
        let message = match &change {
            BackendSettingsChange::KeepAwake(true) => {
                "Enable manual keep awake on this backend?".to_owned()
            }
            BackendSettingsChange::KeepAwake(false) => {
                "Disable manual keep awake on this backend?".to_owned()
            }
            BackendSettingsChange::Telemetry(true) => {
                "Allow the backend to retain latency diagnostics?".to_owned()
            }
            BackendSettingsChange::Telemetry(false) => {
                "Stop retaining latency diagnostics on this backend?".to_owned()
            }
            BackendSettingsChange::RemovePermission(id) => {
                let item = view::visible(&self.state.backend_settings, Some(revision)).and_then(
                    |current| {
                        if let Read::Ready(items) = &current.saved_permissions {
                            items.iter().find(|item| &item.id == id)
                        } else {
                            None
                        }
                    },
                );
                let Some(item) = item else {
                    return;
                };
                format!(
                    "Remove the saved permission for {} on {}?",
                    view::safe_text(&item.action),
                    view::safe_text(&item.resource)
                )
            }
            BackendSettingsChange::Plugins(true) => {
                "Turn plugins on? Configured extensions load again.".to_owned()
            }
            BackendSettingsChange::Plugins(false) => {
                "Turn plugins off? Configured extensions stop. Their settings are kept.".to_owned()
            }
            BackendSettingsChange::McpServers(true) => {
                "Turn MCP servers on? Enabled servers connect again.".to_owned()
            }
            BackendSettingsChange::McpServers(false) => {
                "Turn MCP servers off? Every server disconnects. Their settings are kept."
                    .to_owned()
            }
            BackendSettingsChange::DefaultAgent(agent) => {
                format!("Use {} as the default agent?", view::safe_text(agent))
            }
            BackendSettingsChange::SkillActivation(true) => "Turn skills on?".to_owned(),
            BackendSettingsChange::SkillActivation(false) => "Turn skills off?".to_owned(),
            BackendSettingsChange::ProjectMemory(true) => "Turn project memory on?".to_owned(),
            BackendSettingsChange::ProjectMemory(false) => "Turn project memory off?".to_owned(),
            BackendSettingsChange::AgentDefaults => {
                "Reset the default agent, skills and memory?".to_owned()
            }
            BackendSettingsChange::AutonomyDefault(true) => {
                "Start new Sessions with Approve for me? Open Sessions keep their modes.".to_owned()
            }
            BackendSettingsChange::AutonomyDefault(false) => {
                "Start new Sessions with Manual approval? Open Sessions keep their modes."
                    .to_owned()
            }
            BackendSettingsChange::SandboxDefault(true) => {
                "Start new Sessions Sandboxed? Open Sessions keep their mode.".to_owned()
            }
            BackendSettingsChange::SandboxDefault(false) => {
                "Start new Sessions with Full Access? Open Sessions keep their mode.".to_owned()
            }
            BackendSettingsChange::QuotaRefreshInterval(seconds) => {
                format!(
                    "Change quota refresh interval to {}?",
                    crate::quota_interval::format_interval(*seconds)
                )
            }
        };
        self.prompt(
            "Confirm backend settings change",
            &message,
            &["Cancel", "Confirm"],
            window,
            cx,
            move |root, _, _| {
                if root.backend_settings_current(revision, &source, &change) {
                    root.write(Intent::ChangeBackendSettings {
                        revision,
                        source,
                        change,
                    });
                }
            },
        );
    }

    fn model_source(&self) -> ui::ModelSource {
        self.state
            .chat
            .selected_session
            .as_ref()
            .or_else(|| self.state.chat.session.as_ref().map(|s| &s.id))
            .map_or_else(
                || ui::ModelSource::Directory(self.draft.directory.clone()),
                |id| ui::ModelSource::Session(id.clone()),
            )
    }

    fn system_source(&self) -> ui::ModelSource {
        self.state.chat.session.as_ref().map_or_else(
            || ui::ModelSource::Directory(self.draft.directory.clone()),
            |s| ui::ModelSource::Session(s.id.clone()),
        )
    }

    fn update_inputs(&mut self) {
        let editable = !self.inline_child_answer_open();
        let composing = self.composer.is_composing();
        self.composing = composing;
        if self.draft_sync && self.composer.set_text(self.draft.text()) {
            (self.caret, self.selection) =
                clamp_marks((self.caret, self.selection), self.draft.text());
            self.composer.set_selection(self.caret, self.selection);
            if std::mem::take(&mut self.reset_composer_undo) {
                self.composer.clear_undo();
            }
            self.draft_sync = false;
        }
        self.composer.set_editable(editable);
        if self.connection.changed
            && self.connection.mode == self.state.settings.mode
            && self.connection.endpoint.trim().trim_end_matches('/')
                == self
                    .state
                    .settings
                    .shared_endpoint
                    .as_deref()
                    .unwrap_or_default()
                    .trim_end_matches('/')
        {
            self.connection.changed = false;
        }
        self.connection.sync(&self.state.settings);
        if let Some(endpoint) = self.inputs.get("endpoint")
            && !self.connection.changed
        {
            endpoint.set_text(&self.connection.endpoint);
        }
        let editor =
            crate::editor_context::Owner::current(&self.state, self.draft.directory.as_deref());
        if editor != self.requested_editor && self.write(Intent::WatchEditor(editor.clone())) {
            self.requested_editor = editor;
        }
        if self.state.page == Page::Settings
            && let Some(revision) = self.state.connection.revision()
        {
            let source = self.model_source();
            if self.requested_models.as_ref() != Some(&(revision, source.clone()))
                && self.write(Intent::ReadModels {
                    revision,
                    source: source.clone(),
                })
            {
                self.requested_models = Some((revision, source));
            }
        }
        if composer_on_page(&self.state)
            && let Some(revision) = self.state.connection.revision()
        {
            let source = self.model_source();
            if self.requested_composer.as_ref() != Some(&(revision, source.clone()))
                && self.write(Intent::ReadComposer {
                    revision,
                    source: source.clone(),
                })
            {
                self.requested_composer = Some((revision, source.clone()));
            }
            if self.requested_models.as_ref() != Some(&(revision, source.clone()))
                && self.write(Intent::ReadModels {
                    revision,
                    source: source.clone(),
                })
            {
                self.requested_models = Some((revision, source.clone()));
            }
            let mention = self
                .completion_items()
                .0
                .filter(|trigger| trigger.kind == slash::TriggerKind::Mention);
            if let Some(trigger) = mention {
                let directory = self.mention_directory().to_owned();
                if let Some(intent) =
                    self.files
                        .next(&self.state, &source, &directory, &trigger.query)
                {
                    self.write(intent);
                }
            }
        }
        let (trigger, items) = self.completion_items();
        self.completion.update(trigger.as_ref());
        if trigger.is_none() {
            self.suggestion_scroll = 0.;
        }
        let shown = self.completion.is_open(trigger.as_ref());
        *self.completion_keys.borrow_mut() = CompletionKeys {
            open: shown,
            has_items: shown && !items.is_empty(),
            dismissible: self.request.is_some()
                || self.find
                || self.composer_menu.is_some()
                || self.screen_index.index_open
                || self.voice.open()
                || self.voice.gate.is_some()
                || self.live_holds_voice()
                || self.can_interrupt_session(),
            pasted_labels: self
                .draft
                .pastes()
                .iter()
                .map(|paste| paste.label.clone())
                .collect(),
        };
        *self.keyboard.borrow_mut() = KeyboardState {
            shortcuts: self.shortcuts.overrides().clone(),
            palette: self.palette.is_open(),
            recording: self.shortcuts.recording() && self.state.page == Page::Settings,
            tools: self.tools.is_some() || self.appearance_dialog.is_some(),
            workbench: self.workbench.state.keyboard(),
            plain: self.state.page == Page::Chat
                && self.pane == Pane::Transcript
                && commands::Scope::of(&self.state).session.is_some()
                && !self.palette.is_open()
                && !self.atelier_switcher
                && !self.picker_open
                && self.composer_menu.is_none()
                && !self.screen_index.index_open
                && !self.find
                && !self.voice.open()
                && self.voice.gate.is_none()
                && self.request.is_none(),
        };
        let (announcement, error) = view::connection_announcement(
            &self.state.connection,
            self.state.preferences_error.as_deref(),
            self.notice().unwrap_or_default(),
        );
        if announcement != self.announced {
            if !announcement.is_empty() {
                appkit::announce(self.composer.native_window(), &announcement, error);
            }
            self.announced = announcement;
        }
    }

    fn update_relaunch_blocked(&self) -> bool {
        self.composer.is_composing()
            || self.draft.blocks_update_relaunch()
            || !self.state.work_idle()
            || !self.state.chat.outbox.is_empty()
            || self
                .state
                .dot_thread
                .as_ref()
                .is_some_and(|dot| !dot.outbox.is_empty())
            || self
                .drafts
                .parked
                .values()
                .any(|(draft, _)| draft.blocks_update_relaunch())
            || self.connection.changed
            || self.appearance_dialog.is_some()
            || self.tools.is_some()
            || self.chrome_proposal.is_some()
            || self.request.is_some()
    }

    fn finish_desktop_update(&mut self, cx: &mut App) {
        self.read_composer();
        let blocked = self.update_relaunch_blocked();
        self.update_relaunch
            .restart_once(&self.state.desktop_update, blocked, |bundle| {
                cx.set_restart_path(bundle);
                cx.set_restart_arguments(Vec::new());
                cx.restart();
            });
    }

    fn read_composer(&mut self) {
        if !self.draft_sync && !self.composer.is_composing() {
            self.draft.edit(self.composer.text());
            (self.caret, self.selection) = self.composer.selection();
        }
    }

    fn notice(&self) -> Option<&str> {
        self.notice
            .as_deref()
            .or(self.presentation_notice)
            .or(self.attention_output.notice.as_deref())
            .or(self.draft.notice(&self.state))
            .or(self.state.session_action.note.as_deref())
            .or(self.refused_model_change())
            .or(self
                .state
                .notice
                .as_deref()
                .filter(|notice| self.dismissed_notice.as_deref() != Some(*notice)))
    }

    fn refused_model_change(&self) -> Option<&str> {
        use crate::workspace::WorkspaceError;
        let session = self.state.chat.selected_session.as_deref()?;
        let failure = self.state.model_changes.get(session)?.failure.as_ref()?;
        Some(match failure {
            WorkspaceError::Refused(reason) | WorkspaceError::Reported(reason) => reason.as_str(),
            WorkspaceError::NotSent(reason) | WorkspaceError::NotConfirmed(reason) => reason,
            _ => "The model was not changed.",
        })
    }

    fn mention_directory(&self) -> &str {
        self.state
            .chat
            .session
            .as_ref()
            .map_or(self.draft.directory.as_deref(), |session| {
                session.directory.as_deref()
            })
            .unwrap_or_default()
    }

    fn catalog_failed(&self) -> bool {
        let source = self.model_source();
        self.state.composer_source.as_ref() == Some(&source)
            && (matches!(self.state.composer, ui::Read::Failed(_))
                || view::scoped_catalog(&self.state, &source, self.mention_directory())
                    .is_some_and(|c| c.command_error.is_some()))
    }

    fn completion_items(&self) -> (Option<slash::Trigger>, Vec<slash::Suggestion>) {
        if !composer_on_page(&self.state)
            || self.draft.locked()
            || self.selection != 0
            || self.composer.is_composing()
        {
            return (None, Vec::new());
        }
        let text = self.draft.text();
        let Some(trigger) = slash::composer_trigger(text, slash::byte_offset(text, self.caret))
        else {
            return (None, Vec::new());
        };
        if trigger.kind == slash::TriggerKind::Mention {
            let (items, _) = view::mention_items(
                &self.state,
                &self.model_source(),
                self.mention_directory(),
                &trigger.query,
            );
            return (Some(trigger), items);
        }
        let catalog =
            view::scoped_catalog(&self.state, &self.model_source(), self.mention_directory());
        let items = slash::composer_suggestions(
            &trigger,
            catalog.map_or(&[], |catalog| &catalog.commands[..]),
            catalog
                .filter(|c| {
                    trigger.kind != slash::TriggerKind::Command
                        || (!c.commands_loading && c.command_error.is_none())
                })
                .map_or(&[], |catalog| &catalog.skills[..]),
        );
        (Some(trigger), items)
    }

    fn suggest(&mut self, index: usize, window: &mut Window, cx: &mut App) {
        if self.composer.is_composing() {
            return;
        }
        let (trigger, items) = self.completion_items();
        let (Some(trigger), Some(item)) = (trigger, items.get(index)) else {
            return;
        };
        let text = self.draft.text();
        let (next, at) = slash::insert_completion(
            text,
            trigger.start,
            slash::byte_offset(text, self.caret),
            &item.insert,
        );
        if !item.keep_open {
            self.completion.chosen(Some(&trigger));
        }
        self.caret = slash::utf16_offset(&next, at);
        self.draft.edit(next);
        if let Some(pick) = &item.pick {
            self.draft.pick(pick.clone());
        }
        self.draft_sync = true;
        window.focus(&self.composer.focus_handle(cx), cx);
    }

    fn select_completion(
        &mut self,
        command: InputCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let key = match command {
            InputCommand::Enter => "Enter",
            InputCommand::Tab => "Tab",
            InputCommand::Backtab => return false,
            InputCommand::Escape => "Escape",
            InputCommand::Up => "ArrowUp",
            InputCommand::Down => "ArrowDown",
            InputCommand::Home => "Home",
            InputCommand::End => "End",
        };
        let (trigger, items) = self.completion_items();
        if key == "Enter"
            && items.is_empty()
            && trigger
                .as_ref()
                .is_some_and(|trigger| trigger.kind == slash::TriggerKind::Command)
            && self.catalog_failed()
        {
            return true;
        }
        if key == "Enter"
            && (self.draft.goal().is_some()
                || (trigger
                    .as_ref()
                    .is_some_and(|t| t.kind == slash::TriggerKind::Command)
                    && (items.is_empty()
                        || items.get(self.completion.active).is_some_and(|item| {
                            matches!(
                                item.kind,
                                slash::SuggestionKind::Backend | slash::SuggestionKind::Skill
                            ) && item.label.eq_ignore_ascii_case(self.draft.text())
                        }))))
        {
            self.completion.chosen(trigger.as_ref());
            return false;
        }
        match self
            .completion
            .key(key, trigger.as_ref(), items.len(), false)
        {
            slash::Keyed::Pass => false,
            slash::Keyed::Handled => true,
            slash::Keyed::Choose(index) => {
                self.suggest(index, window, cx);
                true
            }
        }
    }

    fn apply_theme(&self, cx: &App) {
        let appearance = (self.appearance.theme != "system").then(|| {
            match presentation::resolve_theme(self.appearance.theme, false).0 {
                presentation::Appearance::Light => WindowAppearance::Light,
                presentation::Appearance::Dark => WindowAppearance::Dark,
            }
        });
        cx.set_window_appearance(appearance);
    }

    fn apply_presentation(&mut self, change: PresentationChange, cx: &App) {
        if self
            .appearance_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.closing)
        {
            return;
        }
        let (next, notice) = settings::save_presentation(
            &self.layout_path.with_file_name("settings.json"),
            self.appearance,
            change,
        );
        self.appearance = next;
        self.presentation_notice = notice;
        self.apply_theme(cx);
    }

    fn button(
        &self,
        id: impl Into<String>,
        label: impl Into<String>,
        pressed: Option<bool>,
        action: Action,
    ) -> gpui::Stateful<Div> {
        let sender = self.sender.clone();
        let label = label.into();
        gpui_view::action_button(
            id.into(),
            label.clone(),
            label,
            pressed,
            Rc::new(move || {
                let _ = sender.try_send(action.clone());
            }),
        )
    }

    fn field(
        &mut self,
        id: &str,
        label: &str,
        initial: &str,
        enter: Option<Action>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let multiline = matches!(
            id,
            "request-field-child"
                | companion::GOAL_FIELD
                | "meeting-engineering-paths"
                | "meeting-engineering-correction"
                | "meeting-engineering-question"
        );
        if !self.inputs.contains_key(id) {
            let sender = self.sender.clone();
            let id = id.to_owned();
            let field = id.clone();
            let input = Input::attach(
                window,
                cx,
                label,
                multiline,
                Rc::new(move |event| match event {
                    InputEvent::Changed(_) => {
                        sender.try_send(Action::Changed(field.clone())).is_ok()
                    }
                    InputEvent::Command {
                        command: InputCommand::Enter,
                        shift,
                    } => {
                        if field == companion::GOAL_FIELD
                            || field == "request-field-child" && shift
                            || matches!(
                                field.as_str(),
                                "meeting-engineering-paths"
                                    | "meeting-engineering-correction"
                                    | "meeting-engineering-question"
                            )
                        {
                            return false;
                        }
                        if field == "meeting-recent-search" {
                            return sender
                                .try_send(Action::Meeting(meeting::Action::ListRecent))
                                .is_ok();
                        }
                        if field == "palette" {
                            let _ = sender.try_send(Action::PaletteKey(InputCommand::Enter));
                        } else if field == "model-search" {
                            let _ = sender.try_send(Action::ModelKey(InputCommand::Enter));
                        } else if field == "screen-index-search" {
                            let _ = sender.try_send(Action::ScreenIndex(
                                screen_index::Action::JumpFirstMatch,
                            ));
                        }
                        if let Some(action) = enter.as_ref() {
                            let _ = sender.try_send(action.clone());
                        }
                        true
                    }
                    InputEvent::Command {
                        command: command @ (InputCommand::Tab | InputCommand::Backtab),
                        shift,
                    } => sender
                        .try_send(Action::Traverse(shift || command == InputCommand::Backtab))
                        .is_ok(),
                    InputEvent::Command {
                        command: InputCommand::Escape,
                        ..
                    } if field.starts_with("meeting-engineering-") => sender
                        .try_send(Action::Meeting(meeting::Action::Engineering(
                            meeting::EngineeringAction::Back,
                        )))
                        .is_ok(),
                    InputEvent::Command {
                        command: InputCommand::Escape,
                        ..
                    } if field == "settings-search" => sender
                        .try_send(Action::SettingsPage(settings_pages::CLEAR))
                        .is_ok(),
                    InputEvent::Command {
                        command: InputCommand::Escape,
                        ..
                    } if field == "find" => sender.try_send(Action::CloseFind).is_ok(),
                    InputEvent::Command {
                        command: InputCommand::Escape,
                        ..
                    } if field == "screen-index-search" => sender
                        .try_send(Action::ScreenIndex(screen_index::Action::Close))
                        .is_ok(),
                    InputEvent::Command {
                        command: InputCommand::Escape,
                        ..
                    } if field == "browser-url" => sender.try_send(Action::CloseSystem).is_ok(),
                    InputEvent::Command {
                        command: InputCommand::Escape,
                        ..
                    } if field == "interaction-url" => sender
                        .try_send(Action::Interaction(interaction::Action::Cancel))
                        .is_ok(),
                    InputEvent::Command {
                        command: InputCommand::Escape,
                        ..
                    } if field.starts_with("request-field-") => {
                        sender.try_send(Action::CloseRequest).is_ok()
                    }
                    InputEvent::Command {
                        command:
                            InputCommand::Escape
                            | InputCommand::Up
                            | InputCommand::Down
                            | InputCommand::Home
                            | InputCommand::End,
                        ..
                    } if field == "model-search" => {
                        if let InputEvent::Command { command, .. } = event {
                            let _ = sender.try_send(Action::ModelKey(command));
                        }
                        true
                    }
                    InputEvent::Command {
                        command:
                            InputCommand::Escape
                            | InputCommand::Up
                            | InputCommand::Down
                            | InputCommand::Home
                            | InputCommand::End,
                        ..
                    } if field == "palette" => {
                        if let InputEvent::Command { command, .. } = event {
                            let _ = sender.try_send(Action::PaletteKey(command));
                        }
                        true
                    }
                    _ => false,
                }),
            );
            match input {
                Ok(input) => {
                    let kept = self
                        .request
                        .as_ref()
                        .and_then(|request| request.typed.get(&id));
                    input.set_text(kept.map_or(initial, String::as_str));
                    let hint = field_hint(&id);
                    if framed_field(&id) {
                        input.on_glass(hint);
                    }
                    self.inputs.insert(id, input.with_placeholder(hint));
                }
                Err(error) => {
                    return div()
                        .id(format!("input-attachment-error-{id}"))
                        .role(Role::Alert)
                        .child(error)
                        .into_any_element();
                }
            }
        }
        let engineering = id.starts_with("meeting-engineering-");
        let scale = if engineering {
            f32::from(window.rem_size()) / 16.
        } else {
            1.
        };
        let size = 13. * scale;
        if engineering
            && let Some(input) = self.inputs.get_mut(id)
            && let Err(error) = input.set_field_size(size, multiline)
        {
            return div()
                .id(format!("input-size-error-{id}"))
                .role(Role::Alert)
                .child(error)
                .into_any_element();
        }
        div()
            .flex_none()
            .w_full()
            .h(px(if multiline {
                44. * scale
            } else {
                gpui_input::FIELD_HEIGHT
            }))
            .when(self.appearance_dialog.is_none(), |field| {
                if self.mirror_inputs() {
                    let dark = matches!(
                        window.appearance(),
                        WindowAppearance::Dark | WindowAppearance::VibrantDark
                    );
                    let palette = self.appearance.palette(dark);
                    let text = self.inputs[id].text();
                    let hint = self.inputs[id].placeholder_text();
                    let shown = div()
                        .scene_probe(&format!("app-field-{id}"))
                        .truncate()
                        .text_size(px(size))
                        .when(engineering, |text| text.line_height(px(20. * scale)))
                        .text_color(rgb(if text.is_empty() {
                            palette.tertiary_ink
                        } else {
                            palette.ink
                        }))
                        .child(if text.is_empty() { hint } else { text.clone() });
                    if id.starts_with("request-field-") {
                        return field.child(
                            gpui_input::labelled_field(
                                gpui::SharedString::from(format!("mirrored-{id}")),
                                Role::TextInput,
                                label,
                                shown,
                            )
                            .aria_value(text),
                        );
                    }
                    return field.child(shown);
                }
                field.child(self.inputs[id].view())
            })
            .into_any_element()
    }

    fn field_text(&self, id: &str) -> String {
        self.inputs.get(id).map_or_else(String::new, Input::text)
    }

    fn focus_field(&mut self, id: &'static str, window: &mut Window, cx: &mut App) {
        if !self.inputs.contains_key(id) {
            let (label, initial, enter) = match id {
                "endpoint" => (
                    "Shared backend endpoint",
                    self.connection.endpoint.clone(),
                    Some(Action::Connect),
                ),
                "settings-search" => (
                    "Search settings",
                    String::new(),
                    Some(Action::SettingsPage(usize::MAX)),
                ),
                "sessions-search" => ("Search sessions", String::new(), Some(Action::Search)),
                "find" => ("Find in conversation", String::new(), None),
                "palette" => ("Search commands", String::new(), None),
                "screen-index-search" => ("Search screens by number or name", String::new(), None),
                "model-search" => ("Search models", String::new(), None),
                "meeting-url" => ("Google Meet link or code", String::new(), None),
                "service-provider-search" => ("Search providers", String::new(), None),
                _ => return,
            };
            self.field(id, label, &initial, enter, window, cx);
        }
        if let Some(input) = self.inputs.get(id) {
            window.focus(&input.focus_handle(cx), cx);
        }
    }
}

impl Desktop {
    fn handle(&mut self, action: Action, window: &mut Window, cx: &mut Context<Root>) {
        if let Action::Intent(
            intent @ Intent::Video(
                crate::video::Command::Watch(..) | crate::video::Command::Leave(..),
            ),
        ) = action
        {
            self.write(intent);
            return;
        }
        if let Action::Account(account::Action::Arrived) = action {
            self.account_action(account::Action::Arrived, cx);
            return;
        }
        if self.screen_index.guiding()
            && matches!(
                &action,
                Action::Input(_)
                    | Action::Changed(_)
                    | Action::Shortcut(_)
                    | Action::RunShortcut(_)
                    | Action::OpenScreen(_)
                    | Action::OpsNav(_)
                    | Action::Account(account::Action::SignOut | account::Action::SignIn)
            )
        {
            self.screen_index.end_guide();
        }
        if self.appearance_dialog.is_some()
            && !matches!(
                action,
                Action::Presentation(_) | Action::CloseAppearance | Action::Traverse(_)
            )
        {
            return;
        }
        if self.tools.is_some() && !matches!(action, Action::Tool(_) | Action::Traverse(_)) {
            let navigates = matches!(
                action,
                Action::OpenScreen(_)
                    | Action::Palette
                    | Action::ScreenIndex(_)
                    | Action::OpsNav(_)
                    | Action::AtelierTab(_)
                    | Action::ComposerDestination(_)
                    | Action::Waiting
                    | Action::ToggleSwitcher
                    | Action::Companion(companion::Action::Show(_))
                    | Action::Pane(Pane::Requests)
            );
            if !navigates || !self.tool_page_open() || !self.leave_tool_page(window, cx) {
                return;
            }
        }
        if self.chrome_proposal.is_some()
            && !matches!(
                action,
                Action::Interaction(_) | Action::Traverse(_) | Action::Changed(_)
            )
        {
            return;
        }
        if !matches!(
            action,
            Action::Input(_) | Action::Changed(_) | Action::Traverse(_) | Action::Voice(_)
        ) {
            self.notice = None;
        }
        if matches!(self.composer_menu, Some(36 | 37))
            && matches!(&action, Action::ComposerDestination(id) if meeting::Screen::from_id(*id).is_some())
        {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
        if matches!(
            &action,
            Action::ComposerDestination(_)
                | Action::Live(live_control::Action::Toggle)
                | Action::Intent(_)
                | Action::Pane(_)
                | Action::Mention
                | Action::RetryComposer
                | Action::ToggleSwitcher
                | Action::Palette
                | Action::OpenRequest(_)
                | Action::OpenAppearance
                | Action::System(_)
                | Action::Management(_)
                | Action::Account(_)
                | Action::Invitation(_)
                | Action::OpsNav(_)
                | Action::AtelierView(_)
                | Action::AtelierTab(_)
                | Action::ScreenIndex(_)
                | Action::Files(_)
                | Action::SettingsPage(_)
                | Action::Compose
                | Action::Picker
                | Action::Reading(_)
                | Action::Companion(_)
                | Action::Model(_)
                | Action::CustomModel(_)
                | Action::ConfiguredModel(_)
                | Action::CloseModels
                | Action::Workbench(_)
                | Action::WorkbenchMenu(_)
        ) {
            self.composer_menu = None;
        }
        match action {
            Action::ComposerMenu(id) => self.open_composer_screen(id, window, cx),
            Action::CustomModel(false) => {
                self.composer_menu = None;
                self.handle(Action::Pane(Pane::Models), window, cx);
                self.custom_model = true;
                self.focus_field("custom-model-provider", window, cx);
            }
            Action::ConfiguredModel(identity) => {
                if self.apply_named_model(identity) {
                    self.custom_model = false;
                    self.handle(Action::CloseModels, window, cx);
                }
            }
            Action::CustomModel(true) => {
                if self.apply_custom_model() {
                    self.custom_model = false;
                    self.handle(Action::CloseModels, window, cx);
                }
            }
            Action::ProviderModels(provider) => {
                self.composer_menu = None;
                self.handle(Action::Pane(Pane::Models), window, cx);
                self.field("model-search", "Search models", &provider, None, window, cx);
                if let Some(input) = self.inputs.get("model-search") {
                    input.set_text(&provider);
                }
            }
            Action::ComposerDestination(id) => self.open_screen_destination(id, window, cx),
            Action::WorkspaceTool(id) => {
                if self.composer_menu != Some(38) || self.state.page != Page::Chat {
                    return;
                }
                window.focus(&self.composer.focus_handle(cx), cx);
                self.route_screen(id, screen_index::Origin::WorkspaceTool, window, cx);
            }
            Action::ScreenIndex(action) => self.screen_index_action(action, window, cx),
            Action::Files(action) => self.files_action(action),
            Action::SettingsPage(id) => self.open_settings_page(id, window, cx),
            Action::OpenScreen(id) => {
                if self.meeting.is_some() && meeting::Screen::from_id(id).is_none() {
                    self.dismiss_meeting_preview(window, cx);
                }
                self.open_screen_destination(id, window, cx);
            }
            Action::OpenWeb(url) => cx.open_url(&url),
            Action::WorkspaceNewChat(directory) => {
                self.new_chat_in(directory);
                self.update_inputs();
                cx.notify();
            }
            Action::Office(action) => self.office_action(action, window, cx),
            Action::OpenOffice => {
                self.management_console.open = None;
                self.open_office();
            }
            Action::Board(action) => self.board_action(action),
            Action::Evidence(action) => self.evidence_action(action, window, cx),
            Action::Meeting(action) => self.meeting_action(action, window, cx),
            Action::Voice(action) => self.voice_action(action, window, cx),
            Action::Live(action) => self.live_action(action, window, cx),
            Action::Management(action) => self.management_action(action, window, cx),
            Action::Account(action) => self.account_action(action, cx),
            Action::Invitation(action) => self.invitation_action(action, cx),
            Action::OpsNav(target) => self.handle_ops_nav(target, window, cx),
            Action::CloseIndexPage => self.close_index_page(window, cx),
            Action::AtelierView(view) => {
                self.set_atelier_view(view);
                self.sync_evidence_tab();
                self.pane = Pane::Transcript;
            }
            Action::AtelierTab(index) => {
                if matches!(self.state.page, Page::Team | Page::Projects) {
                    self.dispatch(Intent::Show(Page::Chat));
                }
                self.set_atelier_view(crate::atelier::View::ALL[index]);
                self.sync_evidence_tab();
                self.pane = Pane::Transcript;
                window.focus(&self.atelier_tabs[index], cx);
            }
            Action::Picker => self.picker_open = !self.picker_open,
            Action::Workbench(command) => self.workbench_command(command, window, cx),
            Action::WorkbenchMenu(panel) => self.workbench_menu(panel),
            Action::WorkbenchKey(key) => self.workbench_key(&key, window, cx),
            Action::Waiting => {
                self.rail_filter = RailFilter::Waiting;
                if !self.atelier_switcher {
                    self.handle(Action::ToggleSwitcher, window, cx);
                }
            }
            Action::Prefill(text) => {
                if prefill_empty_draft(&mut self.draft, &mut self.caret, &mut self.draft_sync, text)
                {
                    window.focus(&self.composer.focus_handle(cx), cx);
                }
            }
            Action::AtelierSheet(unit, sheet) => {
                self.evidence.close();
                self.focus_jump = Some(unit);
                self.atelier_return = Some((self.atelier_view, sheet));
                self.set_atelier_view(crate::atelier::View::Focus);
                self.scroll.set_offset(gpui::point(px(0.), px(0.)));
                window.focus(self.atelier_tab(), cx);
            }
            Action::AtelierBack => {
                self.evidence.close();
                let (view, sheet) = self
                    .atelier_return
                    .take()
                    .unwrap_or((crate::atelier::View::Canvas, String::new()));
                self.set_atelier_view(view);
                if view == crate::atelier::View::Timeline && sheet.starts_with("shell:") {
                    self.reading.return_to_attempt(&sheet);
                }
                let focus = self
                    .atelier_sheets
                    .get(&sheet)
                    .unwrap_or(self.atelier_tab())
                    .clone();
                window.focus(&focus, cx);
            }
            Action::AtelierGate(key) => {
                self.evidence.close();
                self.atelier_board_anchor.borrow_mut().take();
                self.focus_jump = None;
                self.atelier_return = None;
                let sheet = format!("gate:{}", key.id);
                self.open_request(key, window, cx);
                if self.atelier_view == crate::atelier::View::Timeline {
                    self.atelier_timeline_scroll.scroll_to_bottom();
                } else {
                    if let Some(handle) = self.atelier_sheets.get(&sheet) {
                        window.focus(handle, cx);
                    }
                    self.atelier_scroll.scroll_to_bottom();
                }
            }
            Action::ToggleMonitoring => self.monitoring_open = !self.monitoring_open,
            Action::ToggleLatencyLog => self.latency_log_open = !self.latency_log_open,
            Action::Reading(action) => self.reading_action(action, window, cx),
            Action::TimelineLatest => {
                self.evidence.close();
                self.atelier_return = None;
                self.reading.follow_latest();
                self.atelier_timeline_scroll.scroll_to_bottom();
            }
            Action::AtelierCycle(forward) => {
                let views = crate::atelier::View::ALL;
                let index = views
                    .iter()
                    .position(|view| *view == self.atelier_view)
                    .unwrap_or_default();
                let next = if forward {
                    (index + 1) % views.len()
                } else {
                    (index + views.len() - 1) % views.len()
                };
                self.handle(Action::AtelierView(views[next]), window, cx);
            }
            Action::ReferenceImage(selection) => {
                if self.dialog
                    || !composer_on_page(&self.state)
                    || self.composer.is_composing()
                    || self.inline_child_answer_open()
                {
                    return;
                }
                self.read_composer();
                match self.draft.reference_image(&self.state, &selection) {
                    Ok(()) => {
                        self.caret = self.draft.text().encode_utf16().count();
                        self.selection = 0;
                        self.draft_sync = true;
                        window.focus(&self.composer.focus_handle(cx), cx);
                    }
                    Err(reason) => self.notice = Some(reason.into()),
                }
            }
            Action::RemoveImage(marker) => {
                if self.composer.is_composing() || self.draft.locked() {
                    return;
                }
                self.read_composer();
                if let Some(start) = self.draft.text().find(&marker) {
                    let text = self.draft.text();
                    let end = start + marker.len();
                    let end = end + usize::from(text[end..].starts_with(' '));
                    let first = slash::utf16_offset(text, start);
                    let last = slash::utf16_offset(text, end);
                    self.draft
                        .edit(format!("{}{}", &text[..start], &text[end..]));
                    self.caret -= self.caret.min(last).saturating_sub(first);
                    self.selection = 0;
                    self.draft_sync = true;
                    window.focus(&self.composer.focus_handle(cx), cx);
                }
            }
            Action::Mention => {
                let mut text = self.draft.text().to_owned();
                if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                    text.push(' ');
                }
                text.push('@');
                self.caret = text.encode_utf16().count();
                self.draft.edit(text);
                self.draft_sync = true;
                window.focus(&self.composer.focus_handle(cx), cx);
            }
            Action::ToggleSwitcher if self.atelier_switcher => self.close_switcher(window, cx),
            Action::ToggleSwitcher => {
                self.switcher_return = window.focused(cx);
                self.atelier_switcher = true;
                self.focus_field("sessions-search", window, cx);
            }
            Action::CloseSwitcher => self.close_switcher(window, cx),
            Action::AtelierZoom(zoom) => {
                self.atelier_board_anchor.borrow_mut().take();
                self.atelier_zoom = zoom.clamp(85, 130);
                if zoom <= 100 {
                    let mut offset = self.atelier_scroll.offset();
                    offset.x = px(0.);
                    self.atelier_scroll.set_offset(offset);
                }
            }
            Action::Companion(action) => {
                self.quick_panel = None;
                self.handle_companion(action, window, cx);
            }
            Action::CompanionFollowUp { session, text } => {
                let outcome = self.follow_up(&session, &text, window, cx);
                if let Some(handle) = self.companion_window {
                    let _ = handle.update(cx, |companion, _, cx| {
                        companion.settle(outcome);
                        cx.notify();
                    });
                }
            }
            Action::Interaction(action) => self.handle_interaction(action, window, cx),
            Action::Intent(Intent::DeleteProject {
                revision,
                project,
                name,
            }) => {
                let name = view::safe_text(&name);
                let intent = Intent::DeleteProject {
                    revision,
                    project,
                    name: name.clone(),
                };
                self.prompt(
                    &format!("Delete the Project {name}?"),
                    "Only the Project grouping is removed. Its Sessions, histories and files are kept.",
                    &["Cancel", "Delete Project"],
                    window,
                    cx,
                    move |root, _, _| root.dispatch(intent),
                );
            }
            Action::Intent(Intent::Video(command)) => self.video_action(command, window, cx),
            Action::Intent(Intent::Artifact(crate::artifact::Command::Play(source))) => {
                self.transcript_ui.video = None;
                self.media_player = appkit::media::Player::open(source, self.application.clone());
                if self.media_player.is_none() {
                    self.notice = Some(
                        "Playback unavailable. Reopen the preview or save the original.".into(),
                    );
                }
            }
            Action::Intent(Intent::Artifact(crate::artifact::Command::PromptSaveOriginal {
                revision,
                session_id,
                target,
            })) => {
                self.save_artifact(revision, session_id, target, window, cx);
            }
            Action::Intent(intent) => {
                if matches!(&intent, Intent::InstallDesktopUpdate(_)) {
                    self.read_composer();
                    if self.update_relaunch_blocked() {
                        self.notice = Some(
                            "Finish or stash unsaved work before installing the update.".into(),
                        );
                        return;
                    }
                }
                if intent == Intent::CheckForUpdates {
                    if self.state.page == Page::Settings {
                        self.focus_updates(window, cx);
                    } else {
                        self.focus_updates_on_settings_entry = true;
                    }
                }
                let new_chat = intent == Intent::NewChat;
                if matches!(
                    intent,
                    Intent::NewChat
                        | Intent::SelectSession { .. }
                        | Intent::OpenTeamChild { .. }
                        | Intent::OpenProjectConversation(_)
                        | Intent::SelectProject(_)
                        | Intent::Show(_)
                ) {
                    self.management_console.open = None;
                }
                if matches!(
                    intent,
                    Intent::NewChat
                        | Intent::SelectSession { .. }
                        | Intent::OpenTeamChild { .. }
                        | Intent::OpenProjectConversation(_)
                        | Intent::SelectProject(_)
                        | Intent::Show(Page::Team)
                ) || matches!(intent, Intent::Show(page) if page != Page::Chat)
                {
                    self.hide_companion_preview();
                }
                if intent == Intent::Show(Page::Team) && self.companion.state.open {
                    self.handle_companion(companion::Action::Close, window, cx);
                }
                if matches!(intent, Intent::Show(page) if page != Page::Team) {
                    self.team_ops_route = None;
                }
                if self.atelier_switcher
                    && matches!(
                        intent,
                        Intent::OpenDotThread(_)
                            | Intent::Show(_)
                            | Intent::SelectSession { .. }
                            | Intent::NewChat
                    )
                {
                    self.close_switcher(window, cx);
                }
                if matches!(intent, Intent::NewChat | Intent::Show(_))
                    || matches!(intent, Intent::SelectProject(_))
                        && self.state.page != Page::Projects
                {
                    self.reading = reading::Panels::default();
                }
                if new_chat {
                    self.evidence = evidence::Workbench::default();
                }
                if matches!(intent, Intent::SelectSession { .. })
                    && self.state.page == Page::Chat
                    && self.state.chat.session.is_none()
                {
                    window.focus(&self.focus, cx);
                }
                self.dispatch(intent);
                if new_chat {
                    window.focus(&self.composer.focus_handle(cx), cx);
                }
            }
            Action::Pane(pane) => {
                if pane == Pane::Models && self.pane != Pane::Models {
                    self.model_return_focus = window.focused(cx);
                    self.custom_model = false;
                    self.model = None;
                    self.model_cursor = None;
                    self.focus_field("model-search", window, cx);
                } else if pane != Pane::Models {
                    self.model_return_focus = None;
                }
                self.pane = pane;
                if !self
                    .request
                    .as_ref()
                    .is_some_and(|editor| matches!(editor.item.kind, ui::RequestKind::Review(_)))
                {
                    self.close_request();
                }
                self.find = false;
            }
            Action::Filter(filter) => self.rail_filter = filter,
            Action::SearchDotThreads if self.state.connection.revision().is_some() => {
                match view::search_term(&self.field_text("dot-threads-search")) {
                    Ok(search) => self.dispatch(Intent::SearchDotThreads(search)),
                    Err(error) => self.notice = Some(error.into()),
                }
            }
            Action::SearchDotThreads => (),
            Action::Search if self.state.connection.revision().is_some() => {
                match view::search_term(&self.field_text("sessions-search")) {
                    Ok(search) => {
                        self.searched = !search.is_empty();
                        self.dispatch(Intent::FindSessions(search));
                    }
                    Err(error) => self.notice = Some(error.into()),
                }
            }
            Action::Search => (),
            Action::Mode(mode) => {
                if self.connection.mode != mode {
                    self.connection
                        .select_mode(Some(usize::from(mode == Mode::Own)));
                    window.focus(&self.mode_focus, cx);
                }
            }
            Action::Connect => {
                if self.connection.mode == Mode::Shared {
                    self.edit_endpoint();
                }
                let phase = &self.state.connection.phase;
                if matches!(phase, ui::ConnectionPhase::Disconnecting)
                    || (!self.connection.changed
                        && matches!(
                            phase,
                            ui::ConnectionPhase::Connecting
                                | ui::ConnectionPhase::Reconnecting
                                | ui::ConnectionPhase::Ready { .. }
                        ))
                {
                    return;
                }
                match self
                    .connection
                    .connect(matches!(phase, ui::ConnectionPhase::Failed(_)))
                {
                    Ok(intent) => self.dispatch(intent),
                    Err(error) => {
                        self.notice = Some(error.into());
                        self.focus_field("endpoint", window, cx);
                    }
                }
            }
            Action::ChooseFolder => self.choose_folder(window, cx),
            Action::Directory(directory)
                if !self.draft.locked() && self.state.chat.session.is_none() =>
            {
                if directory
                    .as_deref()
                    .is_none_or(|directory| self.folder_is_there(directory))
                {
                    set_folder(&mut self.draft, directory);
                    self.pane = Pane::Transcript;
                    window.focus(&self.composer.focus_handle(cx), cx);
                }
            }
            Action::ToggleEditor(owner) => {
                if !self.draft.locked()
                    && !self.composer.is_composing()
                    && self.write(Intent::ToggleEditor(owner))
                {
                    window.focus(&self.composer.focus_handle(cx), cx);
                }
            }
            Action::Autonomy(mode) if !self.draft.locked() && self.state.chat.session.is_none() => {
                self.draft.autonomy = mode
            }
            Action::Directory(_) | Action::Autonomy(_) => (),
            Action::Compose
                if !composer_on_page(&self.state) || self.inline_child_answer_open() => {}
            Action::Compose if self.state.page == Page::Chat && self.state.dot_thread.is_some() => {
                self.send_dot_thread()
            }
            Action::Compose if self.has_tool_command() => self.send(window, cx),
            Action::Compose => match self.draft.action(&self.state) {
                ComposerAction::Stop => {
                    if let Some((revision, session)) = self
                        .state
                        .connection
                        .revision()
                        .zip(self.state.chat.session.as_ref())
                    {
                        self.notice = None;
                        self.write(Intent::Stop {
                            revision,
                            session_id: session.id.clone(),
                        });
                    }
                }
                ComposerAction::Send => self.send(window, cx),
            },
            Action::InterruptSession => self.interrupt_running_session(),
            Action::Input(event) => match event {
                InputEvent::Changed(_) | InputEvent::SelectionChanged { .. } => {
                    self.read_composer()
                }
                InputEvent::FilesDropped(paths) => {
                    if self.draft_sync
                        || !composer_on_page(&self.state)
                        || self.inline_child_answer_open()
                        || self.composer.is_composing()
                        || self.state.dot_thread.is_some()
                    {
                        return;
                    }
                    self.read_composer();
                    match self.draft.drop_files(&paths, self.caret, self.selection) {
                        Ok(caret) => {
                            self.notice = None;
                            self.draft_sync = true;
                            self.caret = caret;
                            self.selection = 0;
                            window.focus(&self.composer.focus_handle(cx), cx);
                        }
                        Err(message) => self.notice = Some(message.into()),
                    }
                }
                InputEvent::TextPasted(text) => {
                    if self.draft_sync || !composer_on_page(&self.state) {
                        return;
                    }
                    self.read_composer();
                    if let Some(caret) = self.draft.paste_text(
                        &text,
                        self.caret,
                        self.selection,
                        self.appearance.compact_paste,
                    ) {
                        self.draft_sync = true;
                        self.caret = caret;
                        self.selection = 0;
                    }
                }
                InputEvent::CopyPasted { selected, cut } => {
                    let expanded = crate::paste::Expanded::new(&selected, self.draft.pastes());
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(expanded.text));
                    if cut
                        && !self.draft_sync
                        && !self.draft.locked()
                        && !self.composer.is_composing()
                    {
                        self.read_composer();
                        let start = self.caret;
                        let length = self.selection;
                        let text = self.draft.text();
                        let first = slash::byte_offset(text, start);
                        let last = slash::byte_offset(text, start.saturating_add(length));
                        if text.get(first..last) == Some(selected.as_str())
                            && let Some(caret) = self.draft.paste_text("", start, length, false)
                        {
                            self.draft_sync = true;
                            self.caret = caret;
                            self.selection = 0;
                        }
                    }
                }
                InputEvent::ImagePasted(image) => {
                    if self.draft_sync || !composer_on_page(&self.state) {
                        return;
                    }
                    self.read_composer();
                    match image
                        .and_then(|image| self.draft.paste_image(image, self.caret, self.selection))
                    {
                        Ok(caret) => {
                            self.notice = None;
                            self.draft_sync = true;
                            self.caret = caret;
                            self.selection = 0;
                        }
                        Err(error) => self.notice = Some(error.into()),
                    }
                }
                InputEvent::Command { command, shift } => {
                    self.read_composer();
                    if self.composer.is_composing() || (command == InputCommand::Enter && shift) {
                        return;
                    }
                    if matches!(command, InputCommand::Backtab)
                        || (command == InputCommand::Tab && shift)
                    {
                        window.focus_prev(cx);
                    } else if !self.select_completion(command, window, cx) {
                        match command {
                            InputCommand::Enter
                                if self.state.page == Page::Chat
                                    && self.state.dot_thread.is_some() =>
                            {
                                self.send_dot_thread()
                            }
                            InputCommand::Enter
                                if self.draft.unsendable()
                                    && self.reopen_collapsed_decision(window, cx) => {}
                            InputCommand::Enter
                                if !self.draft.unsendable() || self.has_tool_command() =>
                            {
                                self.send(window, cx)
                            }
                            InputCommand::Tab => window.focus_next(cx),
                            InputCommand::Escape if self.screen_index.index_open => {
                                self.screen_index.index_open = false;
                            }
                            InputCommand::Escape if self.live.more_open => {
                                self.live_action(live_control::Action::Escape, window, cx);
                            }
                            InputCommand::Escape if self.composer_menu.is_some() => {
                                self.composer_menu = None;
                            }
                            InputCommand::Escape if self.voice.gate.is_some() => {
                                self.voice_action(voice::Action::Dismiss, window, cx);
                            }
                            InputCommand::Escape if self.voice.open() => {
                                self.voice_action(voice::Action::Close, window, cx);
                            }
                            InputCommand::Escape
                                if self.live_holds_voice()
                                    || self.live.more_open
                                    || self
                                        .live_view()
                                        .is_some_and(|view| view.stoppable().is_some())
                                    || self.live.open_surface.is_some()
                                    || self.live.draw_mode =>
                            {
                                self.live_action(live_control::Action::Escape, window, cx);
                            }
                            InputCommand::Escape if self.request.is_some() => {
                                self.collapse_or_dismiss_request(window, cx, true);
                            }
                            InputCommand::Escape if self.find => {
                                self.handle(Action::CloseFind, window, cx);
                            }
                            InputCommand::Escape if self.can_interrupt_session() => {
                                self.interrupt_running_session();
                            }
                            _ => (),
                        }
                    }
                }
            },
            Action::Traverse(backwards) => {
                if backwards {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
            }
            Action::DismissNotice => {
                self.dismissed_notice = self.state.notice.clone();
            }
            Action::RetryComposer => {
                if let Some(revision) = self.state.connection.revision() {
                    let source = self.model_source();
                    if self.catalog_failed()
                        || view::scoped_catalog(&self.state, &source, self.mention_directory())
                            .is_some_and(|catalog| {
                                catalog.skill_error.is_some() || catalog.agent_error.is_some()
                            })
                    {
                        self.write(Intent::ReadComposer { revision, source });
                    }
                    window.focus(&self.composer.focus_handle(cx), cx);
                }
            }
            Action::Suggest(index) => self.suggest(index, window, cx),
            Action::ScrollSuggestions(delta) => {
                let (trigger, items) = self.completion_items();
                if self.completion.is_open(trigger.as_ref()) && !items.is_empty() {
                    self.suggestion_scroll -= delta;
                    let steps = (self.suggestion_scroll / SUGGESTION_HEIGHT) as isize;
                    self.suggestion_scroll %= SUGGESTION_HEIGHT;
                    self.completion.active = self
                        .completion
                        .active
                        .saturating_add_signed(steps)
                        .min(items.len() - 1);
                }
            }
            Action::Changed(field) => {
                if self.inputs.get(&field).is_some_and(Input::is_composing) {
                    return;
                }
                match field.as_str() {
                    "endpoint" => self.edit_endpoint(),
                    "palette" => {
                        self.palette.set_query(self.field_text(&field));
                        self.palette_scroll.scroll_to_top_of_item(0);
                    }
                    "screen-index-search" => {
                        self.screen_index.set_query(self.field_text(&field));
                    }
                    "model-search" => {
                        self.model_cursor = None;
                        self.model_scroll.scroll_to_top_of_item(0);
                    }
                    "interaction-url" => self.clear_chrome_error(),
                    "meeting-engineering-filter" => self.dismiss_meeting_preview(window, cx),
                    live_control::PILL_INPUT_FIELD => self.sync_pill_draft(&field),
                    field if field.starts_with("request-field-") => self.keep_answer(),
                    _ => (),
                }
            }
            Action::FocusComposer => window.focus(&self.composer.focus_handle(cx), cx),
            Action::FocusRailSearch => self.focus_field(panels::RAIL_SEARCH_FIELD, window, cx),
            Action::OpenRequest(key) => self.open_request(key, window, cx),
            Action::CloseRequest => self.collapse_or_dismiss_request(window, cx, true),
            Action::Recover(key, action) => {
                if !self.sent_requests.contains(&key)
                    && self.request.as_ref().is_some_and(|request| {
                        request.key == key && key.current(&self.state) == Some(&request.item)
                    })
                    && let Some(intent) = view::recover_guardrail(&self.state, &key, action)
                    && self.write(intent)
                {
                    self.sent_requests.push(key);
                    self.notice = Some("Recovery action submitted. Refresh requests if the result is not confirmed.".into());
                    self.dismiss_request(window, cx);
                }
            }
            Action::Answer(key, decision) => self.answer(key, decision, window, cx),
            Action::Form(key) => self.submit_form(key, window, cx),
            Action::RequestChoice(index, choice, multiple) => {
                self.request_choice(index, choice, multiple)
            }
            Action::RequestValue(index, value) => self.request_value(index, value),
            Action::Save(revision, session, message, digest) => {
                self.save_attachment(revision, session, message, digest, window, cx)
            }
            Action::Find(text) => self.open_find(text, window, cx),
            Action::ClearFind => {
                if let Some(field) = self.inputs.get("find") {
                    field.set_text("");
                }
                self.focus_field("find", window, cx);
            }
            Action::OpenMatch => {
                let query = self.field_text("find");
                let target = self
                    .state
                    .chat
                    .transcript_pages
                    .as_ref()
                    .and_then(|history| {
                        let loaded =
                            view::displayable(&self.state.chat.transcript, &self.state.connection)?;
                        let found = history.matches(loaded, &query);
                        let shown = gpui_view::transcript_reading(&history.page.session)
                            .flatten()
                            .filter(|id| found.iter().any(|message| &message.id == id));
                        shown.or_else(|| found.last().map(|message| message.id.clone()))
                    });
                if let Some(target) = target {
                    self.handle(Action::CloseFind, window, cx);
                    self.evidence.close();
                    self.reader_jump = Some(target);
                    self.set_atelier_view(crate::atelier::View::Focus);
                    if self.page_reader() {
                        cx.notify();
                    }
                }
            }
            Action::CloseFind => {
                self.find = false;
                self.inputs.remove("find");
                window.focus(&self.composer.focus_handle(cx), cx);
            }
            Action::Palette => self.toggle_palette(window, cx),
            Action::PaletteKey(command) => self.palette_key(command, window, cx),
            Action::PaletteChoose(run) => {
                let actions = self.palette_actions();
                if let Some(run) = self.palette.click(
                    &actions,
                    &run,
                    self.state.chat.session.as_ref().map(|row| row.id.as_str()),
                ) {
                    self.choose_palette(run, window, cx);
                }
            }
            Action::Shortcut(key) => {
                self.shortcuts.capture(&key, true);
                self.shortcut_notice();
            }
            Action::RunShortcut("focus-composer") => {
                window.focus(&self.composer.focus_handle(cx), cx);
            }
            Action::RunShortcut(action) => {
                if let Some(effect) =
                    palette::shortcut_effect(action, &commands::Scope::of(&self.state))
                {
                    self.effect(effect, window, cx);
                }
            }
            Action::RecordShortcut => {
                if self.shortcuts.recording() {
                    self.shortcuts.stop_recording();
                } else {
                    self.shortcuts.start_recording();
                }
            }
            Action::SelectShortcut(action) => {
                self.shortcuts.select(action);
            }
            Action::ShortcutChange(change) => {
                match change {
                    keyboard::Change::Reset => self.shortcuts.use_default(),
                    keyboard::Change::Unbind => self.shortcuts.unbind(),
                    keyboard::Change::Bind(_) => unreachable!(),
                }
                self.shortcut_notice();
            }
            Action::ResetShortcuts => {
                self.shortcuts.reset_all();
                self.shortcut_notice();
            }
            Action::SessionFilter(filter) => self.session_filter = filter,
            Action::MarkNotificationsRead => {
                self.read_notifications
                    .extend(access::waiting(&self.state).map(|row| row.id.clone()));
            }
            Action::ManageSessionRow {
                revision,
                session_id,
            } => {
                if self.state.connection.revision() != Some(revision) {
                    self.pending_manage_row = None;
                    return;
                }
                let pending = PendingManageRow {
                    revision,
                    session_id: session_id.clone(),
                };
                if pending.poll(&self.state, None) == ManageRowPoll::Open {
                    self.pending_manage_row = None;
                    self.open_session_screen(73, window, cx);
                    return;
                }
                self.dispatch(Intent::SelectSession {
                    revision,
                    session_id: session_id.clone(),
                });
                if self.opening_session.as_ref() == Some(&(revision, session_id)) {
                    self.pending_manage_row = Some(pending);
                } else {
                    self.pending_manage_row = None;
                }
            }
            Action::PinMode => self.pin_mode = !self.pin_mode,
            Action::Presentation(change) => self.apply_presentation(change, cx),
            Action::AppPreferences(next) => {
                match next.save(&self.layout_path.with_file_name("app.json")) {
                    Ok(()) => {
                        if next.automatic_updates != self.app_preferences.automatic_updates {
                            let _ = self
                                .sender
                                .try_send(Action::Intent(Intent::AutomaticUpdates(
                                    next.automatic_updates,
                                )));
                        }
                        self.app_preferences = next;
                        self.app_preferences_notice = None;
                    }
                    Err(error) => self.app_preferences_notice = Some(error.to_string()),
                }
            }
            Action::NotificationAccess { request } => self.attention_output.check_access(request),
            Action::Attention(settings) => {
                let previous = self.attention_output.settings;
                self.attention_output.settings = settings;
                if !settings.enabled
                    || !settings.notifications
                    || settings.show_session_title != previous.show_session_title
                {
                    self.attention_output.clear_notifications();
                }
                if settings.enabled
                    && settings.notifications
                    && (!previous.enabled || !previous.notifications)
                {
                    self.attention_output.check_access(false);
                }
                attention::Attention::settings_changed(settings, |effect| {
                    self.attention_output.effect(effect, None)
                });
                if settings
                    .save(&self.layout_path.with_file_name("attention.json"))
                    .is_err()
                {
                    self.notice = Some(
                        "Attention preferences could not be saved. They apply only to this window."
                            .into(),
                    );
                }
            }
            Action::Model(choice) => {
                self.select_model(choice);
                if self.model.is_some() {
                    window.focus(&self.model_stage_focus, cx);
                }
            }
            Action::ModelSpeed(choice) => {
                self.select_model(choice);
                self.model_profile_pending = false;
                window.focus(&self.model_stage_focus, cx);
            }
            Action::ModelKey(InputCommand::Escape) | Action::CloseModels => {
                if self.pane == Pane::Models {
                    self.pane = Pane::Transcript;
                    let focus = self
                        .model_return_focus
                        .take()
                        .unwrap_or_else(|| self.composer.focus_handle(cx));
                    window.focus(&focus, cx);
                }
            }
            Action::ModelKey(command) => {
                if self.pane == Pane::Models {
                    self.model_key(command);
                    if self.model.is_some() {
                        window.focus(&self.model_stage_focus, cx);
                    }
                }
            }
            Action::BackToModels => {
                self.model = None;
                self.focus_field("model-search", window, cx);
            }
            Action::Profile(profile) => {
                if self.profile != profile {
                    self.variant = None;
                }
                self.profile = profile;
                self.model_profile_pending = false;
            }
            Action::Variant(variant) => self.variant = variant,
            Action::ApplyModel => {
                if self.pane == Pane::Models && self.apply_model() {
                    self.handle(Action::CloseModels, window, cx);
                }
            }
            Action::AutoModel => {
                if let (Some(revision), ui::ModelSource::Session(session)) =
                    (self.state.connection.revision(), self.model_source())
                    && let Some(intent) = view::auto_model(&self.state, revision, &session)
                {
                    self.write(intent);
                }
            }
            Action::ConversationMenu => self.conversation_menu = !self.conversation_menu,
            Action::ConversationModel(choice) => {
                self.conversation_menu = false;
                self.model = Some(choice.identity);
                self.profile = choice.profile;
                self.variant = choice.variant;
                self.model_profile_pending = false;
                self.apply_model();
                self.model = None;
                self.profile = None;
                self.variant = None;
            }
            Action::ConversationAuto => {
                self.conversation_menu = false;
                let action = if matches!(self.model_source(), ui::ModelSource::Session(_)) {
                    Action::AutoModel
                } else {
                    Action::DefaultModel
                };
                self.handle(action, window, cx);
            }
            Action::DefaultModel => {
                self.draft.model = None;
                self.model = None;
                self.profile = None;
                self.variant = None;
            }
            Action::FinishDesktopUpdate => self.finish_desktop_update(cx),
            Action::ShowUpdates if self.state.page == Page::Settings => {
                self.focus_updates(window, cx)
            }
            Action::ShowUpdates => {
                self.focus_updates_on_settings_entry = true;
                self.handle(Action::Intent(Intent::Show(Page::Settings)), window, cx);
            }
            Action::OpenDesktopRelease => {
                if self.state.page == Page::Settings
                    && let Some(release) = &self.state.desktop_update.latest
                {
                    cx.open_url(&release.release_url);
                }
            }
            Action::OpenAppearance => {
                self.management_console.open = None;
                self.open_appearance(Some(self.settings_appearance_focus.clone()), window, cx);
            }
            Action::CloseAppearance => self.close_appearance(window, cx),
            Action::BackendSettingsRefresh => self.sync_backend_settings(true),
            Action::BackendSettingsChange(change) => {
                self.confirm_backend_settings(change, window, cx)
            }
            Action::ServiceForm(form) => self.handle_service_form(form, window, cx),
            Action::System(tab) => {
                let opening = self.system.is_none();
                let switching = self.system != Some(tab);
                if opening {
                    self.system_opener = match (self.state.page, tab) {
                        (Page::Settings, management::Tab::Providers) => {
                            Some(self.settings_service_focus.clone())
                        }
                        _ => window.focused(cx),
                    };
                }
                self.open_system(tab);
                if switching && self.system == Some(management::Tab::Providers) {
                    self.focus_field("service-provider-search", window, cx);
                } else if opening && self.system.is_some() {
                    window.focus(&self.system_close_focus, cx);
                }
            }
            Action::RefreshSystem(tab) => {
                if self.system != Some(tab) {
                    return;
                }
                if tab == management::Tab::RemotePairing {
                    if let Some(revision) = self.state.connection.revision() {
                        self.refresh_remote_pairing(revision);
                    }
                } else if tab == management::Tab::Providers {
                    if !self.state.system_busy
                        && let Some(revision) = self.state.connection.revision()
                    {
                        self.write(Intent::ReadService {
                            revision,
                            source: self.system_source(),
                            service: ui::Service::Providers,
                            refresh: true,
                        });
                    }
                } else {
                    self.open_system(tab);
                }
            }
            Action::CloseSystem => {
                self.management_console.open = None;
                self.system = None;
                self.clear_pairing_disclosure();
                self.inputs.remove("browser-url");
                self.reset_service_form();
                let focus = self
                    .system_opener
                    .take()
                    .unwrap_or_else(|| self.focus.clone());
                window.focus(&focus, cx);
            }
            Action::SystemChange(revision, source, change) => {
                self.change_system(revision, source, change, window, cx)
            }
            Action::Pairing(revision, source, expected, copy) => {
                if !matches!(
                    self.system,
                    Some(management::Tab::Browser | management::Tab::RemotePairing)
                ) || source != self.system_source()
                {
                    return;
                }
                let Some(pairing) = view::current_pairing(
                    &self.state,
                    revision,
                    &source,
                    &expected,
                    management::now_ms(),
                )
                .filter(|pairing| !self.pairing_suppressed(revision, &source, pairing)) else {
                    self.notice =
                        Some("Refresh pairing before revealing or copying its secret.".into());
                    return;
                };
                if copy {
                    let outcome = management::PairingCopy::write(
                        &pairing.secret,
                        appkit::copy_pairing_secret,
                    );
                    self.pairing_copy = Some(((revision, source, pairing.clone()), outcome));
                } else {
                    let reveal = !self.pairing_revealed(revision, &source, pairing);
                    self.revealed_pairing = reveal.then(|| (revision, source, pairing.clone()));
                }
            }
            Action::Tool(event) => self.handle_tool(event, window, cx),
            Action::DotThreadQuestionOption {
                request_id,
                question_id,
                label,
            } => {
                let entry = self
                    .dot_question_choices
                    .entry((request_id, question_id))
                    .or_default();
                if let Some(pos) = entry.iter().position(|existing| existing == &label) {
                    entry.remove(pos);
                } else {
                    entry.push(label);
                }
            }
            Action::DotThreadAnswer {
                thread_id,
                request_id,
            } => {
                let Some(dot) = &self.state.dot_thread else {
                    return;
                };
                let Some(request) = dot
                    .requests
                    .iter()
                    .find(|item| item.request_id == request_id)
                else {
                    return;
                };
                let mut answers = std::collections::BTreeMap::new();
                for question in &request.questions {
                    let mut values = self
                        .dot_question_choices
                        .get(&(request_id.clone(), question.question_id.clone()))
                        .cloned()
                        .unwrap_or_default();
                    let typed = self
                        .field_text(&format!(
                            "dot-question-{}-{}",
                            request_id, question.question_id
                        ))
                        .trim()
                        .to_owned();
                    if !typed.is_empty() && !values.contains(&typed) {
                        values.push(typed);
                    }
                    if !values.is_empty() {
                        answers.insert(question.question_id.clone(), values);
                    }
                }
                if answers.is_empty() {
                    self.notice =
                        Some("Choose an option or enter an answer before sending.".into());
                    return;
                }
                self.dispatch(Intent::RespondDotThreadRequest {
                    thread_id,
                    request_id,
                    decision: None,
                    answers: Some(answers),
                });
            }
        }
    }

    fn send_dot_thread(&mut self) {
        self.read_composer();
        let Some(thread_id) = self
            .state
            .dot_thread
            .as_ref()
            .map(|dot| dot.thread_id.clone())
        else {
            return;
        };
        let text = self.draft.text().to_owned();
        if text.trim().is_empty() {
            return;
        }
        self.draft.clear();
        self.draft_sync = true;
        self.caret = 0;
        self.selection = 0;
        let _ = self
            .application
            .submit(Intent::SendDotThreadMessage { thread_id, text });
    }

    fn edit_endpoint(&mut self) {
        let value = self.field_text("endpoint");
        self.connection.changed |= value != self.connection.endpoint;
        self.connection.endpoint = value;
    }

    fn shortcut_notice(&mut self) {
        self.notice = self
            .shortcuts
            .error()
            .or(self.shortcuts.notice())
            .map(str::to_owned);
    }

    fn prompt(
        &mut self,
        title: &str,
        detail: &str,
        buttons: &[&str],
        window: &mut Window,
        cx: &mut Context<Root>,
        accept: impl FnOnce(&mut Self, &mut Window, &mut Context<Root>) + 'static,
    ) {
        if self.dialog {
            return;
        }
        let opener = window.focused(cx);
        let answers = buttons
            .iter()
            .enumerate()
            .map(|(index, label)| {
                if index == 0 && buttons.len() > 1 {
                    PromptButton::cancel(*label)
                } else {
                    PromptButton::ok(*label)
                }
            })
            .collect::<Vec<_>>();
        let result = window.prompt(PromptLevel::Info, title, Some(detail), &answers, cx);
        self.dialog = true;
        cx.spawn_in(window, async move |root, cx| {
            let result = result.await;
            let _ = root.update_in(cx, |root, window, cx| {
                if let Some(root) = &mut root.0 {
                    root.dialog = false;
                    root.refresh(window, cx);
                    if let Some(opener) = opener {
                        window.focus(&opener, cx);
                    }
                    if services::confirms(result.ok()) {
                        accept(root, window, cx);
                    }
                    root.update_inputs();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        if self.dialog
            || !composer_on_page(&self.state)
            || self.inline_child_answer_open()
            || self.composer.is_composing()
        {
            return;
        }
        self.read_composer();
        if self.draft.unsendable() {
            return;
        }
        if let Some(problem) = self.draft.evidence_problem(&self.state) {
            self.notice = Some(problem.into());
            return;
        }
        if let Some(error) = self.draft.image_prompt_error() {
            self.notice = Some(error.into());
            return;
        }
        if self.draft.command_pending(&self.state) {
            return;
        }
        if let Some(objective) = self.draft.goal() {
            self.effect(palette::Effect::Goal(objective), window, cx);
            return;
        }
        if let Some(change) = self.draft.command() {
            self.manage_session(change, true, window, cx);
            return;
        }
        if let Some(effect) =
            commands::composer(self.draft.text(), self.draft.locked(), &self.state)
        {
            if let palette::Effect::SessionTool(tool) = effect {
                self.open_tools(tool, true, window, cx);
                return;
            }
            if effect.clears_composer() {
                self.draft.clear();
                self.draft_sync = true;
                self.caret = 0;
            }
            if matches!(effect, palette::Effect::Appearance) {
                let opener = self.composer.focus_handle(cx);
                self.open_appearance(Some(opener), window, cx);
            } else {
                self.effect(effect, window, cx);
            }
            return;
        }
        if let Some(reason) =
            self.draft
                .slash_wait(&self.state, &self.model_source(), self.mention_directory())
        {
            self.notice = Some(reason.into());
            return;
        }
        if self.state.chat.session.is_some()
            && let Some(Some(boundary)) =
                view::visible(&self.state.chat.revert, self.state.connection.revision())
        {
            let boundary = boundary.clone();
            let owner = self.state.chat.tool_session.clone();
            let revision = self.state.connection.revision();
            let text = self.draft.text().to_owned();
            self.prompt("Commit the staged revert and send this draft?", "The reverted turns will be removed. Cancel to keep the draft and review the revert.", &["Cancel", "Commit and send"], window, cx, move |root, _, _| {
                if root.state.connection.revision() == revision && root.state.chat.tool_session == owner
                    && root.draft.text() == text
                    && view::visible(&root.state.chat.revert, revision) == Some(&Some(boundary.clone()))
                {
                    root.send_draft(Some(boundary));
                }
            });
            return;
        }
        if self.state.chat.session.is_none()
            && self.state.chat.selected_session.is_none()
            && let Some(mode) = self.draft.autonomy
        {
            let revision = self.state.connection.revision();
            let draft = self.draft.text().to_owned();
            self.prompt(
                &format!("Use {} for the new Session?", mode.label()),
                "The selected mode applies to permissions, guardrails and answers.",
                &["Cancel", "Confirm"],
                window,
                cx,
                move |root, _, _| {
                    if root.state.connection.revision() == revision
                        && root.state.chat.session.is_none()
                        && root.state.chat.selected_session.is_none()
                        && root.draft.autonomy == Some(mode)
                        && root.draft.text() == draft
                    {
                        root.send_draft(None);
                    }
                },
            );
        } else {
            self.send_draft(None);
        }
    }

    fn open_companion_window(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        if let Some(handle) = self.companion_window
            && handle
                .update(cx, |_, window, cx| activate_interactive_window(window, cx))
                .is_ok()
        {
            return;
        }
        let root = cx.entity();
        let main = window.window_handle();
        let sender = self.sender.clone();
        let (window_bounds, display_id) = workbench::window_options(
            &self.layout_path,
            "companion",
            crate::workbench::Size {
                width: 560.,
                height: 460.,
            },
            cx,
        );
        let layout = self.layout_path.clone();
        // Opening a window builds and draws its root view; defer so the companion's first
        // render can read this Root after the current update releases it.
        cx.defer(move |cx| {
            let owner = root.clone();
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(window_bounds),
                    display_id,
                    window_min_size: Some(size(px(420.), px(360.))),
                    show: !offscreen_fixture(cx),
                    focus: !offscreen_fixture(cx),
                    titlebar: Some(TitlebarOptions {
                        title: Some("YCoding Companion".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    cx.new(|cx| {
                        companion_window::CompanionWindow::new(owner, main, sender, window, cx)
                    })
                },
            );
            let (handle, notice) = match opened {
                Ok(handle) => match handle.update(cx, |companion, window, cx| {
                    window.on_window_should_close(cx, move |window, cx| {
                        let _ = workbench::persist_window(&layout, "companion", None, window, cx);
                        true
                    });
                    companion.ready()
                }) {
                    Ok(Ok(())) => (Some(handle), None),
                    Ok(Err(error)) => {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                        (None, Some(error))
                    }
                    Err(error) => (None, Some(error.to_string())),
                },
                Err(error) => (None, Some(error.to_string())),
            };
            root.update(cx, |root, cx| {
                if let Some(desktop) = root.0.as_mut() {
                    desktop.companion_window = handle;
                    if let Some(error) = notice {
                        desktop.notice =
                            Some(format!("Could not open the companion window: {error}"));
                    }
                    cx.notify();
                }
            });
        });
    }

    /// Sends a companion follow-up through the main composer when its draft is free, so the
    /// prompt takes the same outbox, slash and revert paths as a typed one.
    fn follow_up(
        &mut self,
        session: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) -> Result<(), &'static str> {
        self.read_composer();
        if self.state.chat.session.as_ref().map(|row| row.id.as_str()) != Some(session) {
            return Err("The main window now shows another Session.");
        }
        if !self.draft.blank() {
            return Err("Send or clear the draft in the main window first.");
        }
        self.draft.edit(text.to_owned());
        self.caret = text.encode_utf16().count();
        self.selection = 0;
        self.draft_sync = true;
        self.send(window, cx);
        if self.dialog || self.draft.text() != text {
            return Ok(());
        }
        self.draft.clear();
        self.caret = 0;
        self.draft_sync = true;
        Err("The main window could not send this follow-up.")
    }

    fn has_tool_command(&self) -> bool {
        matches!(
            commands::composer(self.draft.text(), self.draft.locked(), &self.state),
            Some(palette::Effect::SessionTool(_))
        )
    }

    fn send_draft(&mut self, revert: Option<String>) {
        if self.meeting.is_some()
            && !self.state.meeting.private_ready(
                self.state.connection.revision(),
                self.state.chat.selected_session.as_deref(),
            )
        {
            self.notice =
                Some("Draft kept. Verify the private Meeting Session before sending.".into());
            return;
        }
        let original_draft = self.draft.clone();
        let (saved_asks, saved_bindings) =
            gpui_view::intelligent::snapshot_asks(&self.transcript_ui);
        let mut next = self.draft.clone();
        let saved = self.evidence.snapshot(self.atelier_return.clone());
        let (intent, had_asks) =
            prepare_send_draft(&mut next, &self.state, revert, &self.transcript_ui, || {
                ui::DraftIds {
                    session_id: appkit::uuid("ses_"),
                    message_id: appkit::uuid("msg_"),
                }
            });
        if intent.is_none() && had_asks {
            self.notice = Some(view::STALE_ANSWER.into());
            return;
        }
        if let Some(intent) = intent {
            if let Intent::Send(sent) = &intent
                && let Some((_, absorbed)) = self.draft.kept.split_first()
            {
                self.unsent.absorb(&sent.ids.message_id, absorbed);
            }
            let follow = match &intent {
                Intent::Send(draft) if !self.draft.evidence.is_empty() => {
                    Some(draft.ids.message_id.clone())
                }
                _ => None,
            };
            let new_chat = matches!(&intent, Intent::Send(draft) if matches!(draft.target, ui::DraftTarget::New { .. }));
            let sent = match &intent {
                Intent::Send(draft) => Some((
                    draft.ids.session_id.clone(),
                    draft.ids.message_id.clone(),
                    draft.answer_targets.clone(),
                )),
                _ => None,
            };
            if !self.write(intent) {
                return;
            }
            if let Some((session_id, message_id, targets)) = &sent {
                let answers = had_asks && !targets.is_empty();
                if new_chat {
                    self.queued_answer_drafts
                        .new_chats
                        .insert(message_id.clone());
                }
                self.queued_answer_drafts.record(PendingAnswerDraft {
                    session_id: session_id.clone(),
                    message_id: message_id.clone(),
                    draft: original_draft,
                    asks: if answers { saved_asks } else { Vec::new() },
                    bindings: if answers { saved_bindings } else { Vec::new() },
                    targets: targets.clone(),
                });
            }
            if had_asks {
                match &sent {
                    Some((_, message_id, _)) => {
                        gpui_view::intelligent::record_submission(&self.transcript_ui, message_id)
                    }
                    None => gpui_view::intelligent::store(&self.transcript_ui).clear_asks(),
                }
            }
            self.draft = next;
            self.draft_sync = true;
            self.caret = 0;
            self.selection = 0;
            self.scroll.scroll_to_bottom();
            if new_chat || follow.is_some() {
                let followed = (!new_chat && follow.is_some()).then_some(saved).flatten();
                self.evidence = evidence::Workbench::default();
                self.evidence.following = follow;
                self.evidence.followed = followed;
                self.reading.follow_latest();
                self.atelier_return = None;
                self.focus_jump = None;
                self.set_atelier_view(crate::atelier::View::Focus);
            }
        }
    }

    fn manage_session(
        &mut self,
        change: ui::SessionManage,
        from_draft: bool,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        let intent = match view::manage_session(&self.state, change.clone()) {
            Ok(intent) => intent,
            Err(notice) => {
                self.notice = notice.map(str::to_owned);
                return;
            }
        };
        if matches!(
            change,
            ui::SessionManage::Background
                | ui::SessionManage::Defer
                | ui::SessionManage::Sandbox
                | ui::SessionManage::SetExecution { .. }
                | ui::SessionManage::SetApproval(_)
                | ui::SessionManage::ApplyAutonomy { .. }
        ) {
            self.notice = None;
            if self.write(intent) && from_draft {
                self.draft.await_command(&self.state);
            }
            return;
        }
        let text = self.draft.text().to_owned();
        self.prompt(
            "Confirm Session action",
            &change.prompt(),
            &["Cancel", "Confirm"],
            window,
            cx,
            move |root, _, _| {
                let deleted = (change == ui::SessionManage::Delete)
                    .then(|| root.state.chat.session.as_ref().map(|row| row.id.clone()))
                    .flatten();
                if view::manage_session(&root.state, change).as_ref() == Ok(&intent)
                    && (!from_draft || root.draft.text() == text)
                {
                    root.notice = None;
                    if root.write(intent) {
                        if let Some(session) = deleted {
                            gpui_view::intelligent::forget_session(&root.transcript_ui, &session);
                        }
                        if from_draft {
                            root.draft.await_command(&root.state);
                        }
                    }
                }
            },
        );
    }

    fn can_interrupt_session(&self) -> bool {
        self.state.page == Page::Chat
            && self.state.dot_thread.is_none()
            && self.state.connection.revision().is_some()
            && (self
                .state
                .chat
                .session
                .as_ref()
                .is_some_and(|row| row.running)
                || self.state.just_sent_target().is_some())
    }

    fn interrupt_running_session(&mut self) {
        let running = self
            .state
            .chat
            .session
            .as_ref()
            .filter(|row| row.running)
            .map(|row| row.id.clone());
        if let Some((revision, session_id)) = self
            .state
            .connection
            .revision()
            .zip(running.or_else(|| self.state.just_sent_target().map(str::to_owned)))
            .filter(|_| self.state.dot_thread.is_none())
        {
            self.notice = None;
            self.write(Intent::Stop {
                revision,
                session_id,
            });
        }
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        let Some(revision) = self.state.connection.revision().filter(|_| !self.dialog) else {
            return;
        };
        let opener = window.focused(cx);
        let response = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose workspace folder".into()),
        });
        self.dialog = true;
        cx.spawn_in(window, async move |root, cx| {
            let response = response.await;
            let _ = root.update_in(cx, |root, window, cx| if let Some(root) = &mut root.0 {
                root.dialog = false;
                root.refresh(window, cx);
                if let Some(opener) = opener { window.focus(&opener, cx); }
                if let Ok(Ok(Some(paths))) = response && let Some(path) = paths.first() {
                    if root.state.connection.revision() != Some(revision) {
                        root.notice = Some("The connection changed while choosing a folder. Choose it again when connected.".into());
                    } else if let Some(directory) = path.to_str().filter(|path| path.starts_with('/') && path.len() <= 4096 && !path.contains('\0')) {
                        if root.write(Intent::OpenDirectory { revision, directory: directory.into() }) {
                            root.chosen_folder = Some((revision, directory.into()));
                        }
                    } else { root.notice = Some("Choose an absolute folder path of up to 4096 UTF-8 bytes.".into()); }
                }
                root.update_inputs();
                cx.notify();
            });
        }).detach();
    }

    fn save_attachment(
        &mut self,
        revision: u64,
        session_id: String,
        message_id: String,
        digest: String,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        if self.dialog
            || self.state.connection.revision() != Some(revision)
            || self
                .state
                .chat
                .session
                .as_ref()
                .is_none_or(|row| row.id != session_id)
        {
            return;
        }
        let name = view::visible(&self.state.chat.transcript, Some(revision))
            .and_then(|messages| messages.iter().find(|row| row.id == message_id))
            .and_then(|message| {
                message.parts.iter().find_map(|part| match part {
                    ui::MessagePart::Attachment {
                        name,
                        digest: found,
                        ..
                    } if *found == digest => std::path::Path::new(name)
                        .file_name()
                        .and_then(|name| name.to_str()),
                    ui::MessagePart::GeneratedImage(image) if image.digest == digest => {
                        Some(match image.mime {
                            "image/jpeg" => "Image.jpg",
                            "image/webp" => "Image.webp",
                            _ => "Image.png",
                        })
                    }
                    _ => None,
                })
            });
        let opener = window.focused(cx);
        let directory = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let response = cx.prompt_for_new_path(&directory, name);
        self.dialog = true;
        cx.spawn_in(window, async move |root, cx| {
            let response = response.await;
            let _ = root.update_in(cx, |root, window, cx| {
                if let Some(root) = &mut root.0 {
                    root.dialog = false;
                    root.refresh(window, cx);
                    if let Some(opener) = opener {
                        window.focus(&opener, cx);
                    }
                    if let Ok(Ok(Some(path))) = response
                        && root.state.connection.revision() == Some(revision)
                        && root
                            .state
                            .chat
                            .session
                            .as_ref()
                            .is_some_and(|row| row.id == session_id)
                    {
                        if let Some(path) = path.to_str() {
                            root.write(Intent::ExportAttachment {
                                revision,
                                session_id,
                                message_id,
                                digest,
                                path: path.into(),
                            });
                        } else {
                            root.notice =
                                Some("Choose a file path that can be saved as UTF-8.".into());
                        }
                    }
                    root.update_inputs();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn video_action(
        &mut self,
        command: crate::video::Command,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        use crate::video::Command;
        match command {
            Command::Draft(selection, action) => {
                if self.dialog
                    || !composer_on_page(&self.state)
                    || self.composer.is_composing()
                    || self.inline_child_answer_open()
                {
                    return;
                }
                self.read_composer();
                match self
                    .draft
                    .reference_video(&self.application.snapshot(), &selection, action)
                {
                    Ok(()) => {
                        self.draft_sync = true;
                        window.focus(&self.composer.focus_handle(cx), cx);
                    }
                    Err(reason) => self.notice = Some(reason.into()),
                }
            }
            Command::Play(selection) => {
                let state = self.application.snapshot();
                let Some(source) = selection.current(&state).and_then(|p| p.source.clone()) else {
                    return;
                };
                let muted = offscreen_fixture(cx);
                self.media_player = appkit::media::Player::inline(
                    source,
                    self.application.clone(),
                    window,
                    cx,
                    muted,
                );
                self.transcript_ui.video = self
                    .media_player
                    .as_ref()
                    .and_then(|p| p.native.clone())
                    .map(|native| (selection, native));
                if self.transcript_ui.video.is_none() {
                    self.notice =
                        Some("Playback unavailable. Save the original to watch it locally.".into());
                }
            }
            Command::StopPlayback(selection) => {
                if self
                    .transcript_ui
                    .video
                    .as_ref()
                    .is_some_and(|(current, _)| selection == *current)
                {
                    self.media_player = None;
                    self.transcript_ui.video = None;
                }
            }
            Command::Download(selection) => {
                let state = self.application.snapshot();
                if self.dialog
                    || selection.current(&state).is_none_or(|p| {
                        p.saving
                            || p.source
                                .as_ref()
                                .is_none_or(|source| !source.current(&state))
                    })
                {
                    return;
                }
                let opener = window.focused(cx);
                let directory = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
                let response = cx.prompt_for_new_path(&directory, Some("video.mp4"));
                self.dialog = true;
                cx.spawn_in(window, async move |root, cx| {
                    let response = response.await;
                    let _ = root.update_in(cx, |root, window, cx| {
                        if let Some(root) = &mut root.0 {
                            root.dialog = false;
                            root.refresh(window, cx);
                            if let Some(opener) = opener {
                                window.focus(&opener, cx);
                            }
                            if let Ok(Ok(Some(path))) = response
                                && selection.current(&root.state).is_some()
                            {
                                root.write(Intent::Video(Command::Save(selection, path)));
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            command => {
                self.write(Intent::Video(command));
            }
        }
    }

    fn save_artifact(
        &mut self,
        revision: u64,
        session_id: String,
        target: crate::artifact::SaveTarget,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        if self.dialog
            || self.state.connection.revision() != Some(revision)
            || self
                .state
                .chat
                .session
                .as_ref()
                .is_none_or(|row| row.id != session_id)
            || self.state.chat.artifact.as_ref().is_none_or(|artifact| {
                artifact.revision != revision
                    || artifact.session_id != session_id
                    || artifact.active_save_target().as_ref() != Some(&target)
            })
        {
            return;
        }
        let suggested = crate::artifact::sanitize_save_filename(&target.name);
        let opener = window.focused(cx);
        let directory = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let response = cx.prompt_for_new_path(&directory, Some(&suggested));
        self.dialog = true;
        cx.spawn_in(window, async move |root, cx| {
            let response = response.await;
            let _ = root.update_in(cx, |root, window, cx| {
                if let Some(root) = &mut root.0 {
                    root.dialog = false;
                    root.refresh(window, cx);
                    if let Some(opener) = opener {
                        window.focus(&opener, cx);
                    }
                    if let Ok(Ok(Some(path))) = response
                        && root.state.connection.revision() == Some(revision)
                        && root
                            .state
                            .chat
                            .session
                            .as_ref()
                            .is_some_and(|row| row.id == session_id)
                        && root.state.chat.artifact.as_ref().is_some_and(|artifact| {
                            artifact.revision == revision
                                && artifact.session_id == session_id
                                && artifact.resolved.as_ref().is_some_and(|resolved| {
                                    resolved.artifact_id == target.artifact_id
                                })
                        })
                    {
                        if let Some(path) = path.to_str() {
                            root.write(Intent::Artifact(crate::artifact::Command::SaveOriginal {
                                revision,
                                session_id,
                                target,
                                destination: path.into(),
                            }));
                        } else {
                            root.notice =
                                Some("Choose a file path that can be saved as UTF-8.".into());
                        }
                    }
                    root.update_inputs();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Keeps the prompt the Board shows in place when the loaded rows around it change.
    fn anchor_board(&self, next: &State) {
        let Some((old, new)) = self
            .state
            .chat
            .transcript_pages
            .as_ref()
            .zip(next.chat.transcript_pages.as_ref())
            .filter(|(old, new)| {
                old.page.session == new.page.session && old.prepend != new.prepend
            })
        else {
            return;
        };
        let held = [old.page.first(), old.page.gap.as_deref()]
            .into_iter()
            .flatten()
            .find(|id| new.page.first() != Some(id) && new.page.holds(id));
        let Read::Ready(messages) = &next.chat.transcript else {
            return;
        };
        let unit = held
            .and_then(|id| messages.value.iter().position(|message| message.id == id))
            .and_then(|at| {
                messages.value[..=at]
                    .iter()
                    .rfind(|message| message.from_user)
            });
        let mut anchor = self.atelier_board_anchor.borrow_mut();
        if anchor.is_none() {
            *anchor = unit.map(|message| message.id.clone());
        }
    }

    /// The message the view shows at its top; `Some(None)` while it follows the newest rows.
    fn reading_position(&self, history: &ui::TranscriptPages) -> Option<Option<String>> {
        if let Some(id) = &self.reader_jump {
            return Some(Some(id.clone()));
        }
        if let Some(key) = &self.evidence.selected {
            return crate::atelier::attempt_message(key).map(|id| Some(id.to_owned()));
        }
        match self.atelier_view {
            crate::atelier::View::Focus => gpui_view::transcript_reading(&history.page.session),
            crate::atelier::View::Timeline => self.reading.position(),
            crate::atelier::View::Canvas => {
                let messages =
                    view::displayable(&self.state.chat.transcript, &self.state.connection)?;
                let max = f32::from(self.atelier_scroll.max_offset().y);
                let below = max + f32::from(self.atelier_scroll.offset().y);
                if below <= 24. {
                    return Some(None);
                }
                let at = ((1. - below / max) * messages.len() as f32) as usize;
                messages.get(at).map(|message| Some(message.id.clone()))
            }
        }
    }

    /// Names the reading position to the application, which keeps the rows around it loaded.
    fn report_reader(&mut self) {
        if self.find {
            return;
        }
        let Some(history) = self.state.chat.transcript_pages.as_ref().filter(|history| {
            self.state.chat.selected_session.as_deref() == Some(&history.page.session)
        }) else {
            return;
        };
        let Some(message) = self.reading_position(history) else {
            return;
        };
        if message.as_ref().is_some_and(|id| !history.page.holds(id)) {
            return;
        }
        let position = (history.page.session.clone(), message);
        if self.reported.as_ref() == Some(&position) {
            return;
        }
        let intent = Intent::ReadTranscript {
            revision: history.revision,
            session_id: position.0.clone(),
            message: position.1.clone(),
        };
        if self.application.submit(intent).is_ok() {
            self.reported = Some(position);
        }
    }

    /// Loads the place the reader is at, or wants to go to, when it is missing. Returns whether
    /// the view has to be drawn again.
    fn page_reader(&mut self) -> bool {
        let Some(history) = &self.state.chat.transcript_pages else {
            return false;
        };
        let session = history.page.session.clone();
        if history.error.is_some() && !history.loading {
            self.reader_jump = None;
            self.reported = None;
            return false;
        }
        if let Some(id) = self.reader_jump.take_if(|id| history.page.holds(id)) {
            self.focus_jump = Some(id);
            return true;
        }
        let reader = self.reader_jump.clone().or_else(|| {
            self.reported
                .as_ref()
                .filter(|(owner, _)| *owner == session)
                .and_then(|(_, message)| message.clone())
        });
        if let Some(intent) = reader.and_then(|reader| ui::reader_page(&self.state, &reader)) {
            let _ = self.application.submit(intent);
        }
        false
    }

    fn page_find(&mut self) {
        let query = self.field_text("find");
        if !self.find || query.trim().is_empty() || self.opening_session.is_some() {
            self.find_page = None;
            return;
        }
        if self.inputs.get("find").is_some_and(Input::is_composing) {
            return;
        }
        if let Some(intent) = ui::find_transcript_page(&self.state, &query)
            && self.find_page.as_ref() != Some(&intent)
        {
            self.find_page = Some(intent.clone());
            self.write(intent);
        }
    }

    fn open_find(&mut self, query: Option<String>, window: &mut Window, cx: &mut Context<Root>) {
        if self.state.page == Page::Chat && self.state.chat.session.is_some() {
            self.find = true;
            self.pane = Pane::Transcript;
            if let Some(query) = query {
                self.field("find", "Find in conversation", &query, None, window, cx);
                if let Some(input) = self.inputs.get("find") {
                    input.set_text(&query);
                }
            }
            self.focus_field("find", window, cx);
        }
    }

    fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Root>) {
        if self.palette.is_open() {
            self.close_palette(window, cx);
        } else {
            self.return_focus = window.focused(cx);
            self.palette.open();
            self.focus_field("palette", window, cx);
        }
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut App) {
        self.palette.close();
        self.inputs.remove("palette");
        if let Some(opener) = self.return_focus.take() {
            window.focus(&opener, cx);
        }
    }

    fn palette_actions(&self) -> Vec<palette::Action> {
        let scope = commands::Scope::of(&self.state);
        let rows = view::visible(&self.state.sessions, scope.revision)
            .map_or(&[][..], |page| page.items.as_slice());
        let owner = (self.state.page == Page::Chat).then(|| palette::Owner {
            session_id: scope.session.map(|session| session.id.clone()),
            can_send_to_parent: self
                .state
                .chat
                .tool_session
                .as_ref()
                .is_some_and(|owner| owner.btw && owner.parent_id.is_some()),
            interactions: self.interaction_actions(),
            gates: self.palette_gates(),
        });
        let bindings = keyboard::bindings(self.shortcuts.overrides());
        let chords = |name: &str| {
            let chords = bindings
                .iter()
                .filter(|entry| entry.action == name)
                .map(|entry| keyboard::shortcut_label(&entry.binding, true))
                .collect::<Vec<_>>()
                .join(", ");
            (!chords.is_empty()).then_some(chords)
        };
        let mut actions = palette::native_actions(
            palette::actions(&palette::Context {
                page: self.state.page,
                selected_session: scope.session.map(|s| s.id.as_str()),
                sessions: rows,
                owner: owner.as_ref(),
                theme: self.appearance.theme,
                animations: self.appearance.animations,
                switcher_open: self.atelier_switcher,
                chords: &chords,
            }),
            &scope,
        );
        if composer_on_page(&self.state)
            && !self.inline_child_answer_open()
            && !self.draft.locked()
            && !self.draft.unsendable()
        {
            actions.extend(palette::steer_draft(&scope));
        }
        actions
    }

    fn palette_key(&mut self, command: InputCommand, window: &mut Window, cx: &mut Context<Root>) {
        if command == InputCommand::Enter
            && !self.palette.is_open()
            && self.access_card == Some(access::Card::Command)
        {
            self.run_first_command(window, cx);
            return;
        }
        if !self.palette.is_open() {
            return;
        }
        if command == InputCommand::Escape {
            self.close_palette(window, cx);
            return;
        }
        let actions = self.palette_actions();
        let flat = palette::sections(&actions, &self.palette.query)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .collect::<Vec<_>>();
        if command == InputCommand::Enter {
            if let Some(run) = self.palette.choose(
                &flat,
                self.state.chat.session.as_ref().map(|s| s.id.as_str()),
            ) {
                self.choose_palette(run, window, cx);
            }
        } else {
            let key = match command {
                InputCommand::Up => "ArrowUp",
                InputCommand::Down => "ArrowDown",
                InputCommand::Home => "Home",
                InputCommand::End => "End",
                _ => return,
            };
            self.palette.key(key, flat.len());
            self.palette_scroll.scroll_to_item(palette::child_index(
                &palette::sections(&actions, &self.palette.query),
                self.palette.active,
            ));
        }
    }

    fn choose_palette(&mut self, run: palette::Run, window: &mut Window, cx: &mut Context<Root>) {
        self.close_palette(window, cx);
        if let Some(effect) = palette::effect(&run, &commands::Scope::of(&self.state)) {
            self.effect(effect, window, cx);
        }
    }

    fn effect(&mut self, effect: palette::Effect, window: &mut Window, cx: &mut Context<Root>) {
        match effect {
            palette::Effect::Documentation => cx.open_url("https://ycoding.althenia.app/docs"),
            palette::Effect::Intent(intent) => self.handle(Action::Intent(*intent), window, cx),
            palette::Effect::Palette => self.toggle_palette(window, cx),
            palette::Effect::Find(query) => {
                self.open_find((!query.is_empty()).then_some(query), window, cx)
            }
            palette::Effect::ToggleThinking => self.handle(
                Action::Presentation(PresentationChange::Thinking(!self.appearance.thinking)),
                window,
                cx,
            ),
            palette::Effect::SteerDraft if !self.draft.locked() => self.send(window, cx),
            palette::Effect::SteerDraft => (),
            palette::Effect::ToggleAnimations => self.handle(
                Action::Presentation(PresentationChange::Animations(!self.appearance.animations)),
                window,
                cx,
            ),
            palette::Effect::Theme(theme) => self.handle(
                Action::Presentation(PresentationChange::Theme(theme)),
                window,
                cx,
            ),
            palette::Effect::Appearance => self.open_appearance(window.focused(cx), window, cx),
            palette::Effect::Note(text) => self.notice = Some(text),
            palette::Effect::Panel(management::Tab::Providers) => {
                self.handle(Action::System(management::Tab::Providers), window, cx);
            }
            palette::Effect::Panel(tab) => self.open_system(tab),
            palette::Effect::Processes => self.dispatch(Intent::Show(Page::Team)),
            palette::Effect::Stash => self.stash(window, cx),
            palette::Effect::CopyTranscript => self.copy_transcript(),
            palette::Effect::ComposeCommand(name) => {
                if self.draft.locked() || !self.draft.blank() || self.composer.is_composing() {
                    self.notice =
                        Some("Keep or clear the current draft before entering a command.".into());
                } else {
                    self.draft.edit(format!("/{name} "));
                    self.caret = self.draft.text().encode_utf16().count();
                    self.draft_sync = true;
                    window.focus(&self.composer.focus_handle(cx), cx);
                }
            }
            palette::Effect::SessionTool(tool) => self.open_tools(tool, false, window, cx),
            palette::Effect::Interaction(run) => self.interaction_palette(run, window, cx),
            palette::Effect::Gate { key, answer } => self.decide_gate(key, answer, window, cx),
            palette::Effect::Models => {
                if self.state.page == Page::Chat {
                    self.handle(Action::Pane(Pane::Models), window, cx);
                }
            }
            palette::Effect::ToggleSwitcher => self.handle(Action::ToggleSwitcher, window, cx),
            palette::Effect::AtelierView(view) => {
                self.handle(Action::AtelierView(view), window, cx)
            }
            palette::Effect::AtelierCycle(forward) => {
                self.handle(Action::AtelierCycle(forward), window, cx)
            }
            palette::Effect::ToggleCompanion => {
                self.handle_companion(companion::Action::Toggle, window, cx)
            }
            palette::Effect::ToggleLiveControl => {
                self.live_action(live_control::Action::Toggle, window, cx)
            }
            palette::Effect::CompanionWindow => self.open_companion_window(window, cx),
            palette::Effect::Mention => self.handle(Action::Mention, window, cx),
            palette::Effect::OpenScreenIndex => {
                self.screen_index_action(screen_index::Action::OpenIndex, window, cx)
            }
            palette::Effect::Workbench(command) => self.workbench_command(command, window, cx),
            palette::Effect::Goal(objective) => self.goal_command(objective, window, cx),
            palette::Effect::ManageSession(change) => {
                self.manage_session(change, false, window, cx)
            }
            palette::Effect::ConfirmQuit => self.prompt(
                "Quit YCoding Desktop?",
                "A shared backend keeps running. A private backend stops with this window.",
                &["Cancel", "Quit"],
                window,
                cx,
                |_, _, cx| cx.quit(),
            ),
        }
    }

    fn copy_transcript(&mut self) {
        let (Some(session_id), ui::Read::Ready(messages)) = (
            &self.state.chat.selected_session,
            &self.state.chat.transcript,
        ) else {
            self.notice = Some("Open a Session with a loaded transcript to copy it.".into());
            return;
        };
        self.write(Intent::CopyTranscript {
            revision: messages.revision,
            session_id: session_id.clone(),
        });
    }

    fn stash(&mut self, window: &mut Window, cx: &mut App) {
        if self.draft.locked() || self.composer.is_composing() {
            return;
        }
        self.read_composer();
        if !self.draft.evidence.is_empty() {
            self.notice =
                Some("Send or remove the attached evidence before stashing this draft.".into());
            return;
        }
        if self.draft.has_images() {
            self.notice =
                Some("Send the images or remove their markers before stashing this draft.".into());
            return;
        }
        let file = self.layout_path.with_file_name("settings.json");
        let entries = settings::load_stashes(&file);
        let directory = self
            .state
            .chat
            .session
            .as_ref()
            .and_then(|session| session.directory.clone());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        let (next, restored) = stash::toggle(
            &entries,
            self.draft.text(),
            self.draft.picks(),
            self.draft.pastes(),
            directory,
            appkit::uuid("stash_"),
            now,
        );
        if next == entries {
            self.notice = Some(stash::EMPTY.into());
            return;
        }
        if settings::save_stashes(&file, &next).is_err() {
            self.notice = Some(
                if restored.is_some() {
                    stash::NOT_RESTORED
                } else {
                    stash::NOT_SAVED
                }
                .into(),
            );
            return;
        }
        match restored {
            Some(entry) => self.draft.restore_stash(entry),
            None => self.draft.clear(),
        }
        self.caret = self.draft.text().encode_utf16().count();
        self.draft_sync = true;
        window.focus(&self.composer.focus_handle(cx), cx);
    }

    fn next_tick(&self, watching: bool) -> Option<Duration> {
        if !watching || self.composing || self.inputs.get("find").is_some_and(Input::is_composing) {
            return Some(Duration::from_millis(80));
        }
        let expires = self.pairing_identity().map(|(_, _, pairing)| {
            Duration::from_millis(pairing.expires_at.saturating_sub(management::now_ms()))
        });
        let remote = (self.system_shown() == Some(management::Tab::RemotePairing)
            && self.state.remote_pending.is_none()
            && self.state.connection.revision().is_some())
        .then(|| {
            self.remote_poll
                .saturating_duration_since(std::time::Instant::now())
        });
        [expires, remote, self.service_delay(), self.meeting_delay()]
            .into_iter()
            .flatten()
            .min()
    }

    fn poll_remote(&mut self) {
        let now = std::time::Instant::now();
        if self.system_shown() == Some(management::Tab::RemotePairing)
            && self.state.remote_pending.is_none()
            && now >= self.remote_poll
            && let Some(revision) = self.state.connection.revision()
        {
            self.remote_poll = now + Duration::from_secs(2);
            let _ = self.application.submit(Intent::RefreshRemote {
                revision,
                source: self.system_source(),
                discard_pairing: false,
            });
        }
    }

    fn open_system(&mut self, tab: management::Tab) {
        if let Some(revision) = self.state.connection.revision() {
            if self.system != Some(tab) {
                self.reset_service_form();
                self.clear_pairing_disclosure();
            }
            let opening = self.system.is_none();
            self.system = Some(tab);
            self.remote_poll = std::time::Instant::now() + Duration::from_secs(2);
            if opening && tab == management::Tab::RemotePairing {
                self.refresh_remote_pairing(revision);
            } else {
                let source = self.system_source();
                if self.write(tab.read_intent(revision, source.clone())) {
                    self.requested_settings_system = Some((revision, source, tab));
                }
            }
        } else {
            self.notice = Some("Connect to a backend first.".into());
        }
    }

    fn refresh_remote_pairing(&mut self, revision: u64) {
        if self.state.system_busy || self.state.remote_pending.is_some() {
            return;
        }
        let source = self.system_source();
        let pairing = view::pairing(&self.state, revision, &source).cloned();
        if self.write(Intent::RefreshRemote {
            revision,
            source: source.clone(),
            discard_pairing: true,
        }) {
            self.clear_pairing_disclosure();
            if let Some(pairing) = pairing {
                self.suppressed_pairing = Some((revision, source, pairing));
            }
        }
    }

    fn pairing_suppressed(
        &self,
        revision: u64,
        source: &ui::ModelSource,
        pairing: &ui::Pairing,
    ) -> bool {
        self.suppressed_pairing
            .as_ref()
            .is_some_and(|(r, s, issued)| *r == revision && s == source && issued == pairing)
    }

    fn clear_pairing_disclosure(&mut self) {
        self.revealed_pairing = None;
        self.pairing_copy = None;
    }

    fn pairing_identity(&self) -> Option<&(u64, ui::ModelSource, ui::Pairing)> {
        self.revealed_pairing
            .as_ref()
            .or_else(|| self.pairing_copy.as_ref().map(|(owner, _)| owner))
    }

    fn pairing_copy_feedback(
        &self,
        revision: u64,
        source: &ui::ModelSource,
        pairing: &ui::Pairing,
    ) -> Option<management::PairingCopy> {
        let ((held_revision, held_source, held_pairing), outcome) = self.pairing_copy.as_ref()?;
        (*held_revision == revision && held_source == source && held_pairing == pairing)
            .then_some(*outcome)
    }

    fn pairing_revealed(
        &self,
        revision: u64,
        source: &ui::ModelSource,
        pairing: &ui::Pairing,
    ) -> bool {
        self.revealed_pairing.as_ref().is_some_and(
            |(shown_revision, shown_source, shown_pairing)| {
                *shown_revision == revision && shown_source == source && shown_pairing == pairing
            },
        )
    }

    fn system_current(&self, revision: u64, source: &ui::ModelSource) -> bool {
        self.state.connection.revision() == Some(revision)
            && &self.system_source() == source
            && !self.state.system_busy
            && view::visible(&self.state.system, Some(revision))
                .is_some_and(|system| &system.source == source)
    }

    fn change_system(
        &mut self,
        revision: u64,
        source: ui::ModelSource,
        change: ui::SystemChange,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        if !self.system_current(revision, &source) {
            self.notice = Some("The system view changed. Refresh before trying again.".into());
            return;
        }
        let change = if matches!(change, ui::SystemChange::IsolatedBrowserStart { .. }) {
            ui::SystemChange::IsolatedBrowserStart {
                url: self.field_text("browser-url").trim().into(),
            }
        } else {
            change
        };
        let (title, accept) = match &change {
            ui::SystemChange::DotsAccess(change) => {
                let label = management::dots_access_label(change);
                (format!("{label} for Dots?"), label)
            }
            _ => ("Confirm system action".into(), "Confirm"),
        };
        self.prompt(
            &title,
            &management::prompt(&change),
            &["Cancel", accept],
            window,
            cx,
            move |root, _, _| {
                let current = view::visible(&root.state.system, Some(revision));
                let exact = match &change {
                    ui::SystemChange::ResolveSkillConflict { .. } => {
                        root.system == Some(management::Tab::AgentsSkills)
                            && current.is_some_and(|system| {
                                management::skill_choices(
                                    system,
                                    root.state.chat.selected_session.as_deref(),
                                )
                                .iter()
                                .any(|item| item.enabled && item.change == change)
                            })
                    }
                    ui::SystemChange::BrowserStart => {
                        matches!(&source, ui::ModelSource::Session(id)
                        if root.state.chat.selected_session.as_ref() == Some(id))
                    }
                    ui::SystemChange::RemoteSet(_) => {
                        root.system_shown() == Some(management::Tab::RemotePairing)
                            && current
                                .and_then(|view| {
                                    management::remote_action(view, root.state.remote_pending)
                                })
                                .as_ref()
                                == Some(&change)
                    }
                    ui::SystemChange::DotsAccess(access) => {
                        root.system_shown() == Some(management::Tab::Dots)
                            && current.is_some_and(|view| {
                                management::dots_access_actions(view).contains(access)
                            })
                    }
                    ui::SystemChange::DotsComputer(_) => {
                        root.system == Some(management::Tab::Dots)
                            && current
                                .is_some_and(|view| management::dots_computer_allows(view, &change))
                    }
                    ui::SystemChange::IsolatedBrowserControl(control) => {
                        root.system == Some(management::Tab::Browser)
                            && matches!(&source, ui::ModelSource::Session(id)
                                if root.state.chat.selected_session.as_ref() == Some(id))
                            && current.is_some_and(|view| {
                                management::isolated_browser_allows(view, *control)
                            })
                    }
                    _ => true,
                };
                if root.system_current(revision, &source) && exact {
                    if change == ui::SystemChange::BrowserStart {
                        root.clear_pairing_disclosure();
                    }
                    root.write(Intent::ManageSystem {
                        revision,
                        source,
                        change,
                    });
                } else if matches!(change, ui::SystemChange::DotsAccess(_)) {
                    root.notice =
                        Some("The Dots status changed. Refresh it before trying again.".into());
                }
            },
        );
    }
}

fn dot_request_facts(
    reason: Option<&str>,
    command: Option<&str>,
    cwd: Option<&str>,
    palette: crate::presentation::ShellPalette,
) -> Vec<gpui::Stateful<Div>> {
    let mut facts = Vec::new();
    if let Some(reason) = reason {
        facts.push(gpui_view::says(
            div().text_size(px(13.)).text_color(rgb(palette.ink)),
            Role::Label,
            view::safe_text(reason),
        ));
    }
    if let Some(command) = command {
        facts.push(gpui_view::says(
            div()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .bg(rgb(palette.canvas))
                .border_1()
                .border_color(rgb(palette.divider))
                .text_size(px(12.))
                .text_color(rgb(palette.ink)),
            Role::Label,
            format!("Command: {}", view::safe_text(command)),
        ));
    }
    if let Some(cwd) = cwd {
        facts.push(gpui_view::says(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink)),
            Role::Label,
            format!("Directory: {}", view::safe_text(cwd)),
        ));
    }
    facts
}

fn column() -> Div {
    div().flex().flex_col().min_w_0().gap_2()
}

fn reading_track(margin: f32, full_width: bool, tool_page: bool) -> Div {
    column()
        .scene_probe("reading-track")
        .relative()
        .w_full()
        .min_w_0()
        .min_h_0()
        .flex_1()
        .when(!full_width && !tool_page, |page| page.px(px(margin)).pt_3())
}

fn title(text: &str) -> Div {
    div()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text.to_owned())
}

fn reading_region(
    region: gpui::Stateful<Div>,
    scroll: &ScrollHandle,
    label: &'static str,
    p: presentation::ShellPalette,
) -> gpui::Stateful<Div> {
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

fn parent_session(state: &ui::State, session: &str) -> Option<String> {
    view::displayable_at(&state.sessions, &state.connection)?
        .0
        .items
        .iter()
        .find(|row| row.id == session)?
        .parent_id
        .clone()
}

fn scroll_viewport(panel: Div, id: &'static str) -> gpui::Stateful<Div> {
    #[cfg(feature = "visual-fixture")]
    let panel = panel.when(visual_fixture::probing(), |panel| {
        panel.on_children_prepainted(move |_, window, _| {
            visual_fixture::record(id, window.content_mask().bounds);
        })
    });
    panel.id(id).flex_1().min_h_0().overflow_y_scroll()
}

fn scroll_panel(id: &'static str, body: impl IntoElement) -> gpui::Stateful<Div> {
    scroll_viewport(div(), id).min_w_0().child(body)
}

impl Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Root>) -> impl IntoElement {
        self.sync_companion(window, cx);
        self.sync_thumbnails(cx);
        motion::begin_frame();
        if self.state.page != Page::Settings || self.access_card != Some(access::Card::Invitation) {
            self.invitation.close();
        }
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let palette = self.appearance.palette(dark);
        let animate = motion_enabled(self.appearance.animations, window, cx);
        gpui_view::begin_frame(palette, animate);
        let presentation::ShellPalette {
            canvas: background,
            ink: foreground,
            ..
        } = palette;
        let width = f32::from(window.viewport_size().width);
        self.viewport
            .set((width, f32::from(window.viewport_size().height)));
        if self.tools.is_some() && !self.tool_page_open() {
            return div()
                .font_family(crate::fonts::SANS_FAMILY)
                .font_weight(crate::fonts::body_weight())
                .flex()
                .flex_col()
                .size_full()
                .bg(rgb(background))
                .relative()
                .child(atelier::dotted_desk(palette))
                .text_color(rgb(foreground))
                .child(div().flex_1().min_h_0().child(self.tools_panel(window, cx)))
                .child(self.status_footer(palette, width))
                .into_any_element();
        }
        let state = self.state.clone();
        let atelier = self.atelier_workspace();
        let margin = shell::margin(width);
        let glow = glow::mode(
            composer_on_page(&state)
                && state.connection.revision().is_some()
                && state
                    .chat
                    .session
                    .as_ref()
                    .is_some_and(|row| row.status_known && row.running),
            state.chat.session.as_ref().is_some_and(|row| row.waiting)
                || !view::dockable_requests(&state).is_empty(),
            animate,
        );
        self.glow = glow;
        let tx = self.sender.clone();
        let submit: Rc<dyn Fn(Intent)> = Rc::new(move |intent| {
            let _ = tx.try_send(Action::Intent(intent));
        });
        let index_page = self.index_page();
        let frames = if index_page.is_some() {
            [None, None]
        } else {
            self.shown_frames(window)
        };
        let show_companion = frames[1].is_some();
        let docked = frames[1].is_some_and(|frame| frame.dock.is_some() && !frame.overlay);
        let bar_width = crate::workbench::center_width(width, &frames);
        let top_bar = if self.meeting.is_some() {
            self.meeting_header(palette, width, animate)
                .into_any_element()
        } else {
            self.top_bar(&state, palette, width, animate)
                .into_any_element()
        };
        let anchor = CompletionAnchor::default();
        cx.set_global(gpui_view::HostRail);
        let body = if self.chrome_proposal.is_some() {
            self.chrome_panel(window, cx)
        } else if self.tools.is_some() {
            self.tools_panel(window, cx)
        } else if let Some(screen) = self
            .component_page
            .filter(|_| self.management_console.open.is_none() && self.system.is_none())
        {
            self.component_panel(screen, palette, window, cx)
        } else if self.decision_history_visible() {
            let rail = self.pages_rail(decision_history::SCREEN_ID, window, cx, palette);
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .children(rail)
                .child(self.decision_history_panel(palette, window, cx))
                .into_any_element()
        } else if let Some(page) = self.management_console.open {
            self.management_panel(page, window, cx, palette)
                .into_any_element()
        } else if let Some(tab) = self.system {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .when(
                    width >= 1100. && self.screen_index.decision != Some(95),
                    |body| body.child(self.system_index(tab, palette)),
                )
                .children(
                    (self.screen_index.decision == Some(95))
                        .then(|| self.pages_rail(95, window, cx, palette))
                        .flatten(),
                )
                .child(scroll_panel(
                    "system-panel",
                    self.system_panel(tab, window, cx),
                ))
                .into_any_element()
        } else if let Some((id, line)) = self
            .screen_index
            .decision
            .filter(|_| state.page == Page::Chat && self.pane == Pane::Transcript)
            .and_then(|id| {
                screen_index::page_without_session(id, state.chat.selected_session.as_deref())
                    .map(|line| (id, line))
            })
        {
            self.session_page(id, line, window, cx, palette)
                .into_any_element()
        } else if let Some(id) = self.screen_index.decision.filter(|id| {
            screen_index::page_without_session(*id, None).is_none()
                && state.page == Page::Chat
                && self.pane == Pane::Transcript
        }) {
            self.decision_page(id, window, cx, palette)
                .into_any_element()
        } else if matches!(index_page, Some(96..=100)) && self.companion_page() {
            let available = width - panels::page_rail_width(width) - 2. * margin;
            self.companion_panel(palette, available.min(924.), window, cx)
                .into_any_element()
        } else {
            match state.page {
                Page::Chat if self.meeting.is_some() => {
                    self.meeting_body(window, cx, submit.clone(), palette, &anchor)
                }
                Page::Chat => {
                    self.transcript_ui.show_drawer_inline(
                        self.inspector_open()
                            && self.files_panel.active
                                == Some(crate::files::Screen::ArtifactViewer),
                    );
                    self.chat(window, cx, submit.clone(), palette, &anchor)
                }
                Page::Settings => match self.access_card {
                    Some(card) => self
                        .access_panel(card, window, cx, palette)
                        .into_any_element(),
                    None => self.settings_panel(window, cx, palette).into_any_element(),
                },
                Page::Team if self.office_store.is_rendering() => {
                    self.office_body(palette, submit.clone(), window, cx)
                }
                Page::Sessions => self
                    .sessions_panel(&state, window, cx, palette)
                    .into_any_element(),
                Page::DotThreads => scroll_panel(
                    "dot-threads-overview",
                    self.dot_threads_panel(&state, window, cx, palette),
                )
                .into_any_element(),
                Page::Workspaces => {
                    let add_tx = self.sender.clone();
                    let chat_tx = self.sender.clone();
                    let screen_tx = self.sender.clone();
                    let new_chat_location = self.screen_index.new_chat_location;
                    let rail = if new_chat_location {
                        Some(self.access_nav(72, false, palette).into_any_element())
                    } else {
                        self.pages_rail(81, window, cx, palette)
                    };
                    gpui_view::workspace_catalog(
                        &state,
                        submit.clone(),
                        rail,
                        gpui_view::WorkspaceActions {
                            add_folder: Some(Rc::new(move || {
                                let _ = add_tx.try_send(Action::ChooseFolder);
                            })),
                            new_chat: Some(Rc::new(move |directory| {
                                let _ = chat_tx.try_send(Action::WorkspaceNewChat(directory));
                            })),
                            open_screen: Some(Rc::new(move |id| {
                                let _ = screen_tx.try_send(Action::OpenScreen(id));
                            })),
                            new_chat_location,
                        },
                        palette,
                    )
                }
                _ => {
                    let composer =
                        (state.page == Page::Team && composer_on_page(&state)).then(|| {
                            let focused = self.composer_focused(window, cx);
                            column()
                                .flex_none()
                                .w_full()
                                .max_w(px(840.))
                                .mx_auto()
                                .pb_4()
                                .child(gpui_view::pending_inputs(
                                    &state,
                                    palette,
                                    submit.clone(),
                                    &self.transcript_ui,
                                ))
                                .children(self.inline_child_answer(window, cx))
                                .child(self.composer(palette, focused, &anchor, false))
                                .into_any_element()
                        });
                    let tx = self.sender.clone();
                    let open_request: Rc<dyn Fn(RequestKey)> = Rc::new(move |key| {
                        let _ = tx.try_send(Action::OpenRequest(key));
                    });
                    gpui_view::workspace_rows(
                        &state,
                        submit.clone(),
                        self.screen_index.take_workspace(&state),
                        composer,
                        Some(open_request),
                        palette,
                        animate,
                    )
                }
            }
        };
        let sidebar = self.sidebar_screen();
        let railed = sidebar.is_some() || matches!(state.page, Page::Sessions | Page::Workspaces);
        let body = match sidebar {
            Some(id) => {
                let rail = self.pages_rail(id, window, cx, palette);
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .children(rail)
                    .child(
                        column()
                            .scene_probe("railed-content")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .px(px(margin))
                            .pt_3()
                            .child(body),
                    )
                    .into_any_element()
            }
            None => body,
        };
        let strip = index_page
            .is_none()
            .then(|| self.session_strip(&state, palette))
            .flatten();
        let office = state.page == Page::Team
            && self.office_store.is_rendering()
            && self.chrome_proposal.is_none()
            && self.management_console.open.is_none()
            && self.system.is_none();
        let top_bar = if office {
            self.pages_bar(
                width,
                palette,
                "Project coordination",
                Action::Intent(Intent::Show(Page::Chat)),
            )
        } else if let Some(entry) = index_page.and_then(screen_index::entry) {
            self.pages_bar(width, palette, entry.group, Action::CloseIndexPage)
        } else {
            top_bar
        };
        let page = reading_track(
            margin,
            atelier || state.page == Page::Settings || railed || office,
            self.tool_page_open(),
        )
        .children(strip)
        .when_some(self.notice(), |view, notice| {
            view.child(
                div()
                    .id("desktop-notice")
                    .role(Role::Alert)
                    .mx(px(if atelier { margin } else { 0. }))
                    .mt_2()
                    .px_3()
                    .py_2()
                    .rounded(px(8.))
                    .bg(rgb(palette.sheet))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .shadow(shell::paper_shadow(palette))
                    .text_size(px(13.))
                    .child(crate::view::safe_text(notice))
                    .children(crate::team_control::is_shell_gone_notice(notice).then(|| {
                        self.button("dismiss-notice", "Dismiss", None, Action::DismissNotice)
                    })),
            )
        })
        .when_some(
            state.connection.revision().and_then(|revision| {
                state.deleting.iter().find_map(|(session_id, pending)| {
                    match pending.status {
                        crate::ui::DeletionStatus::Unconfirmed { attempts } => {
                            Some((revision, session_id.clone(), attempts))
                        }
                        _ => None,
                    }
                })
            }),
            |view, (revision, session_id, attempts)| {
                let unconfirmed_count = state
                    .deleting
                    .values()
                    .filter(|pending| {
                        matches!(
                            pending.status,
                            crate::ui::DeletionStatus::Unconfirmed { .. }
                        )
                    })
                    .count();
                let label = if unconfirmed_count > 1 {
                    format!(
                        "{unconfirmed_count} Session deletions unconfirmed ({attempts} checks). Next: {session_id}"
                    )
                } else {
                    format!("Deletion unconfirmed for {session_id} after {attempts} checks.")
                };
                view.child(
                    div()
                        .id("deletion-recovery-bar")
                        .role(Role::Alert)
                        .mx(px(if atelier { margin } else { 0. }))
                        .mt_2()
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .bg(rgb(palette.sheet))
                        .border_1()
                        .border_color(rgb(palette.divider))
                        .shadow(shell::paper_shadow(palette))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .text_size(px(13.))
                        .text_color(rgb(palette.ink))
                        .child(crate::view::safe_text(&label))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(self.button(
                                    "deletion-recovery-retry",
                                    "Retry",
                                    None,
                                    Action::Intent(Intent::ResolveDeletion {
                                        revision,
                                        session_id: session_id.clone(),
                                        action: crate::ui::DeletionRecovery::Retry,
                                    }),
                                ))
                                .child(self.button(
                                    "deletion-recovery-check",
                                    "Check",
                                    None,
                                    Action::Intent(Intent::ResolveDeletion {
                                        revision,
                                        session_id: session_id.clone(),
                                        action: crate::ui::DeletionRecovery::Check,
                                    }),
                                ))
                                .child(self.button(
                                    "deletion-recovery-restore",
                                    "Restore",
                                    None,
                                    Action::Intent(Intent::ResolveDeletion {
                                        revision,
                                        session_id,
                                        action: crate::ui::DeletionRecovery::Restore,
                                    }),
                                )),
                        ),
                )
            },
        )
        .child(body)
        .children(self.completion_overlay(anchor, palette));
        let page = if self.chrome_proposal.is_some() {
            motion::enter(page, "interaction-in")
        } else if let Some(screen) = self.management_console.open {
            motion::enter(page, format!("management-in-{}", screen.screen_id()))
        } else if let Some(tab) = self.system {
            motion::enter(page, format!("system-in-{}", tab.page()))
        } else if state.page != Page::Chat && !office {
            motion::enter(page, format!("page-in-{:?}", state.page))
        } else {
            page.into_any_element()
        };
        let show_ops_nav = self.shows_ops_nav() && !office && index_page.is_none();
        let ops_nav = show_ops_nav.then(|| self.ops_nav(&state, palette, width));
        let content = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(
                state.page != Page::Projects
                    || state.connection.phase != ui::ConnectionPhase::Reconnecting,
                |content| {
                    content.child(div().mx(px(margin)).child(gpui_view::connection_banner(
                        &state,
                        palette,
                        submit.clone(),
                    )))
                },
            )
            .child(page)
            .children(self.panel_menu(bar_width, palette));
        let sessions = frames[0].map(|frame| {
            (
                frame,
                self.reading_sessions(&state, palette, window, cx)
                    .size_full()
                    .into_any_element(),
            )
        });
        let companion = frames[1].map(|frame| {
            if let Some(kind) = self.quick_panel {
                let panel = self.quick_panel_view(kind, &state, palette);
                return (frame, panel.size_full().into_any_element());
            }
            let panel = self
                .companion_panel(palette, frame.rect.width, window, cx)
                .size_full();
            let panel = if self.companion.reading && !self.companion.state.open {
                column()
                    .size_full()
                    .gap_0()
                    .scene_probe("reading-changes")
                    .child(panel)
                    .into_any_element()
            } else {
                panel.into_any_element()
            };
            (frame, panel)
        });
        let content = self.workbench_view(
            content.into_any_element(),
            [sessions, companion],
            palette,
            window,
            cx,
        );
        let tx = self.sender.clone();
        let escape_target = tx.clone();
        let escape = if self.live.more_open {
            None
        } else if self.workbench.state.gesture().is_some() {
            Some(Action::WorkbenchKey("Escape".into()))
        } else if self.workbench.menu.is_some() {
            Some(Action::WorkbenchMenu(None))
        } else if self.chrome_proposal.is_some() {
            Some(Action::Interaction(interaction::Action::Cancel))
        } else if self.lab_open() {
            Some(Action::Voice(voice::Action::Lab(voice_lab::Action::Cancel)))
        } else if self.palette.is_open() {
            Some(Action::PaletteKey(InputCommand::Escape))
        } else if self
            .meeting
            .as_ref()
            .is_some_and(|panel| panel.review.is_some())
        {
            Some(Action::Meeting(meeting::Action::Cancel))
        } else if self
            .meeting
            .as_ref()
            .is_some_and(meeting::Panel::engineering_open)
        {
            Some(Action::Meeting(meeting::Action::Engineering(
                meeting::EngineeringAction::Back,
            )))
        } else if self.meeting.is_some() && self.state.meeting.room.is_none() {
            Some(Action::Meeting(meeting::Action::Close))
        } else if self.reading.menu {
            Some(Action::Reading(reading::Action::Menu))
        } else if self.screen_index.index_open {
            Some(Action::ScreenIndex(screen_index::Action::Close))
        } else if self.composer_menu.is_some() {
            Some(Action::ComposerMenu(0))
        } else if self.atelier_switcher {
            Some(Action::CloseSwitcher)
        } else if self.voice.gate.is_some() {
            Some(Action::Voice(voice::Action::Dismiss))
        } else if self.voice.open() {
            Some(Action::Voice(voice::Action::Close))
        } else if self.request.is_some() {
            Some(Action::CloseRequest)
        } else if self.find {
            Some(Action::CloseFind)
        } else if self.management_console.open.is_some() {
            Some(Action::Management(management_console::Action::Close))
        } else if self.system.is_some() {
            Some(Action::CloseSystem)
        } else if index_page.is_some() {
            Some(Action::CloseIndexPage)
        } else if show_companion
            && (self.quick_panel.is_some()
                || self.companion.focus.contains_focused(window, cx)
                || !docked)
        {
            Some(Action::Companion(companion::Action::Close))
        } else if state.page == Page::Chat && self.pane == Pane::Models {
            Some(Action::CloseModels)
        } else if state.page == Page::Chat && self.picker_open {
            Some(Action::Picker)
        } else if atelier && state.project_panel {
            Some(Action::Reading(reading::Action::Project))
        } else if atelier && self.reading.right && self.reading_focus.contains_focused(window, cx) {
            Some(Action::Reading(reading::Action::Right))
        } else if atelier && self.reading.left && self.sessions_focus.contains_focused(window, cx) {
            Some(Action::Reading(reading::Action::Left))
        } else if atelier && self.evidence.choosing {
            Some(Action::Evidence(evidence::Action::CancelChoose))
        } else if atelier && self.evidence.expanded {
            Some(Action::Evidence(evidence::Action::Expand))
        } else if atelier && self.evidence.selected.is_some() {
            Some(Action::Evidence(evidence::Action::Close))
        } else if !self.live_holds_voice() && self.can_interrupt_session() {
            Some(Action::InterruptSession)
        } else if atelier
            && self.atelier_return.is_some()
            && !self.composer.focus_handle(cx).contains_focused(window, cx)
        {
            Some(Action::AtelierBack)
        } else {
            None
        };
        let reopen_key = self
            .collapsed_decision
            .as_ref()
            .filter(|key| self.request.is_none() && key.current(&self.state).is_some())
            .cloned();
        let reopen_target = tx.clone();
        let switcher = self
            .atelier_switcher
            .then(|| self.switcher_sheet(&state, palette, dark, animate, window, cx));
        let commands = self
            .palette
            .is_open()
            .then(|| self.palette_overlay(palette, animate, window, cx));
        if self.pane != Pane::Models {
            self.screen_index.model_page = false;
        }
        let models = (state.page == Page::Chat && self.pane == Pane::Models)
            .then(|| self.models_overlay(palette, animate, window, cx));
        let voice_lab = self.voice_lab_sheet(palette, animate, window);
        let composer_backdrop = self.composer_menu.is_some().then(|| {
            div()
                .id("composer-menu-backdrop")
                .debug_selector(|| "composer-menu-backdrop".into())
                .absolute()
                .inset_0()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|root, _, window, cx| {
                        if let Some(desktop) = &mut root.0 {
                            desktop.open_composer_screen(0, window, cx);
                            window.prevent_default();
                        }
                        cx.stop_propagation();
                    }),
                )
        });
        let screen_review_bar = self.screen_review_bar(palette);
        let screen_index = self
            .screen_index
            .index_open
            .then(|| self.screen_index_overlay(palette, animate, window, cx));
        let live_overlay = self.live_overlay(palette, window, cx);
        div()
            .size_full()
            .relative()
            .bg(rgb(background))
            .child(atelier::dotted_desk(palette))
            .font_family(crate::fonts::SANS_FAMILY)
            .font_weight(crate::fonts::body_weight())
            .text_color(rgb(foreground))
            .text_size(px(13.))
            .line_height(px(20.))
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                let Some(desktop) = &mut root.0 else { return };
                if !desktop.screen_index.guiding() || event.keystroke.key == "tab" {
                    return;
                }
                let escape = event.keystroke.key == "escape";
                if escape || !desktop.guide_focus.contains_focused(window, cx) {
                    desktop.screen_index.end_guide();
                    cx.notify();
                    if escape {
                        cx.stop_propagation();
                    }
                }
            }))
            .on_key_down(
                cx.listener(move |root, event: &gpui::KeyDownEvent, window, cx| {
                    let Some(desktop) = &root.0 else {
                        return;
                    };
                    let modifiers = event.keystroke.modifiers;
                    if event.keystroke.key == "tab" {
                        if modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    if event.keystroke.key == "/"
                        && !modifiers.modified()
                        && matches!(desktop.state.page, Page::Workspaces | Page::Sessions)
                        && !desktop.palette.is_open()
                        && !desktop.atelier_switcher
                        && !desktop.screen_index.index_open
                        && desktop.inputs.contains_key(panels::RAIL_SEARCH_FIELD)
                    {
                        let _ = desktop.sender.try_send(Action::FocusRailSearch);
                        cx.stop_propagation();
                        return;
                    }
                    if desktop.workbench.state.keyboard() {
                        let key = match event.keystroke.key.as_str() {
                            "left" => Some("ArrowLeft"),
                            "right" => Some("ArrowRight"),
                            "up" => Some("ArrowUp"),
                            "down" => Some("ArrowDown"),
                            "enter" => Some("Enter"),
                            "escape" => Some("Escape"),
                            _ => None,
                        };
                        if let Some(key) = key {
                            let _ = escape_target.try_send(Action::WorkbenchKey(key.into()));
                            cx.stop_propagation();
                            return;
                        }
                    }
                    if event.keystroke.key == "enter"
                        && !modifiers.alt
                        && !modifiers.control
                        && !modifiers.platform
                        && !modifiers.shift
                        && let Some(key) = reopen_key.clone()
                    {
                        let _ = reopen_target.try_send(Action::OpenRequest(key));
                        cx.stop_propagation();
                        return;
                    }
                    if event.keystroke.key == "escape"
                        && keyboard::plain_escape(
                            desktop.inputs.values().any(Input::is_composing),
                            [
                                modifiers.alt,
                                modifiers.control,
                                modifiers.platform,
                                modifiers.shift,
                            ],
                        )
                    {
                        if !event.is_held {
                            let _ =
                                escape_target.try_send(Action::Live(live_control::Action::Escape));
                        }
                        if let Some(action) = escape.clone().filter(|_| !event.is_held) {
                            let _ = escape_target.try_send(action);
                        }
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .capture_any_mouse_down(cx.listener(|root, _, _, cx| {
                                if let Some(desktop) = &mut root.0
                                    && desktop.screen_index.guiding()
                                {
                                    desktop.screen_index.end_guide();
                                    cx.notify();
                                }
                            }))
                            .on_scroll(cx.listener(|root, _, _, cx| {
                                if let Some(desktop) = &mut root.0
                                    && desktop.screen_index.guiding()
                                {
                                    desktop.screen_index.end_guide();
                                    cx.notify();
                                }
                            }))
                            .child(top_bar)
                            .children(ops_nav)
                            .child(div().flex().flex_col().flex_1().min_h_0().child(content))
                            .child(self.status_footer(palette, width))
                            .children(composer_backdrop)
                            .children(switcher)
                            .children(models)
                            .children(commands)
                            .children(voice_lab)
                            .children(live_overlay),
                    )
                    .children(screen_review_bar),
            )
            .children(screen_index)
            .when_some(self.appearance_dialog.as_ref(), |root, dialog| {
                root.child(div().absolute().inset_0().child(panels::appearance_panel(
                    dialog,
                    self.appearance,
                    dark,
                    self.presentation_notice,
                    self.sender.clone(),
                )))
            })
            .into_any_element()
    }

    fn chat(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Root>,
        submit: Rc<dyn Fn(Intent)>,
        palette: presentation::ShellPalette,
        anchor: &CompletionAnchor,
    ) -> AnyElement {
        let state = self.state.clone();
        self.transcript_ui.observe(&state);
        gpui_view::intelligent::observe_runtime(&self.transcript_ui, &state);
        gpui_view::intelligent::sync_retry(&self.transcript_ui, &state, &submit);
        if let Some(item) = self.transcript_ui.take_pending_edit() {
            self.open_pending_edit(item, window, cx);
        }
        if let Some(dot) = state.dot_thread.clone()
            && (state.connection.revision() == Some(dot.revision)
                || matches!(state.connection.phase, ui::ConnectionPhase::Reconnecting)
                || !dot.outbox.is_empty())
        {
            return self.dot_thread_chat(&dot, window, cx, palette);
        }
        let mut body = column().flex_1().min_h_0();
        let animate = gpui_view::frame_motion();
        let focused = self.composer_focused(window, cx);
        // The model picker floats over the page it was opened from.
        let base = match self.pane {
            Pane::Models => Pane::Transcript,
            pane => pane,
        };
        if base != Pane::Transcript {
            body = body.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .h(px(36.))
                    .child(
                        self.button(
                            "conversation-back",
                            "← Conversation",
                            None,
                            Action::Pane(Pane::Transcript),
                        )
                        .aria_label("Back to the conversation"),
                    )
                    .child(
                        title(match self.pane {
                            Pane::Requests => "Requests",
                            Pane::Workspaces => "Workspace folder",
                            Pane::Transcript | Pane::Models => "",
                        })
                        .id("pane-title"),
                    ),
            );
        }
        body = body
            .when_some(self.interaction_panel(), |body, panel| body.child(panel))
            .when(!self.companion.docked, |body| {
                body.when_some(self.interaction_preview(), |body, preview| {
                    body.child(preview)
                })
            });
        if base == Pane::Transcript
            && state.chat.session.is_none()
            && state.chat.outbox.is_empty()
            && self.opening_session.is_none()
            && state.chat.selected_session.is_none()
        {
            return body
                .child(self.landing(
                    &state,
                    palette,
                    focused,
                    animate,
                    f32::from(window.viewport_size().width),
                    anchor,
                ))
                .into_any_element();
        }
        let mut visible = self.retained_transcript.as_ref().map(|retained| {
            let mut display = (*state).clone();
            display.chat.transcript = retained.chat.transcript.clone();
            display
        });
        if self.find {
            let query = self.field_text("find");
            let source_transcript = &visible.as_ref().unwrap_or(&state).chat.transcript;
            let source_revision = match source_transcript {
                Read::Ready(data) => Some(data.revision),
                _ => None,
            };
            let filtered = view::displayable(source_transcript, &state.connection).map(
                |messages| match &state.chat.transcript_pages {
                    Some(history) if !query.trim().is_empty() => history.matches(messages, &query),
                    _ => {
                        let mut messages = messages.clone();
                        view::filter_transcript(&mut messages, &query);
                        messages
                    }
                },
            );
            let older = state
                .chat
                .transcript_pages
                .as_ref()
                .filter(|_| !query.trim().is_empty())
                .and_then(|history| Some((history, history.search_on(&query)?)));
            let full = older.as_ref().is_some_and(|(history, _)| {
                history
                    .reading
                    .search
                    .as_ref()
                    .is_some_and(|search| search.query == query.trim() && search.full())
            });
            let status = older.as_ref().and_then(|(history, _)| {
                if history.error.is_some() {
                    Some("Search stopped: older history could not be read")
                } else if full && !history.loading {
                    None
                } else {
                    Some("Searching…")
                }
            });
            let older = older
                .filter(|(history, _)| (full || history.error.is_some()) && !history.loading)
                .map(|(_, intent)| intent);
            let matching = filtered
                .as_ref()
                .is_some_and(|items| !query.trim().is_empty() && !items.is_empty());
            let field = self.field("find", "Find in conversation", "", None, window, cx);
            body = body.child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(div().min_w_0().flex_1().child(field))
                    .when_some(status, |bar, status| bar.child(status))
                    .when_some(
                        filtered.as_ref().filter(|_| status.is_none()),
                        |bar, items| bar.child(format!("{} matching turns", items.len())),
                    )
                    .children(older.map(|intent| {
                        self.button(
                            "older-matches",
                            "Older matches",
                            None,
                            Action::Intent(intent),
                        )
                    }))
                    .when(matching, |bar| {
                        bar.child(self.button("open-match", "Open match", None, Action::OpenMatch))
                    })
                    .child(self.button("clear-find", "Clear", None, Action::ClearFind))
                    .child(self.button("close-find", "Close find", None, Action::CloseFind)),
            );
            if let Some(messages) = filtered
                && let Some(transcript_revision) = source_revision
            {
                let mut filtered = (*state).clone();
                if !query.trim().is_empty() {
                    filtered.chat.transcript_history = None;
                }
                filtered.chat.transcript = Read::Ready(ui::AtRevision {
                    revision: transcript_revision,
                    value: messages,
                });
                visible = Some(filtered);
            }
        }
        let tx = self.sender.clone();
        let open = Rc::new(move |key| {
            let _ = tx.try_send(Action::OpenRequest(key));
        });
        let available = crate::workbench::center_width(
            f32::from(window.viewport_size().width) - self.meeting_width(window),
            &self.shown_frames(window),
        );
        let inline =
            self.viewport.get().1 <= 725. && available >= 720. && state.chat.session.is_some();
        let composer = self.composer(palette, focused, anchor, inline);
        if self
            .request
            .as_ref()
            .is_some_and(|editor| !matches!(editor.item.kind, ui::RequestKind::Review(_)))
            && self.pane == Pane::Requests
            && !self.inline_child_answer_open()
        {
            return body
                .child(scroll_panel(
                    "request-detail",
                    self.request_panel(window, cx),
                ))
                .child(composer)
                .into_any_element();
        }
        if let Some(error) = &state.chat.transcript_refresh_error {
            body = body.child(gpui_view::transcript_failure(
                &format!("{error} Showing the last confirmed conversation."),
                palette,
                submit.clone(),
            ));
        }
        if self.atelier_workspace() && !self.find && self.opening_session.is_none() {
            return body
                .child(self.atelier_group(
                    visible.as_ref().unwrap_or(&state),
                    window,
                    cx,
                    palette,
                    submit,
                    composer.into_any_element(),
                ))
                .into_any_element();
        }
        let dock = self.decision_dock(palette, window, cx);
        let composer = column().flex_none().children(dock).child(composer);
        let pane = match base {
            Pane::Transcript | Pane::Models
                if self.opening_session.is_some() && state.chat.outbox.is_empty() =>
            {
                div()
                    .flex_1()
                    .px_4()
                    .child(gpui_view::transcript_loading(palette, animate))
                    .into_any_element()
            }
            Pane::Transcript | Pane::Models => {
                let tx = self.sender.clone();
                let save = Rc::new(move |revision, session, message, digest| {
                    let _ = tx.try_send(Action::Save(revision, session, message, digest));
                });
                let content = gpui_view::chat(
                    visible.as_ref().unwrap_or(&state),
                    self.appearance,
                    palette,
                    animate,
                    submit,
                    save,
                    open,
                    composer.into_any_element(),
                    &self.transcript_ui,
                );
                return body
                    .child(div().flex_1().min_h_0().child(content))
                    .into_any_element();
            }
            Pane::Requests => gpui_view::requests(&state, open).into_any_element(),
            Pane::Workspaces => {
                scroll_panel("draft-dirs", self.directories_panel(&state)).into_any_element()
            }
        };
        body.child(div().flex_1().min_h_0().flex().flex_col().child(pane))
            .child(gpui_view::pending_inputs(
                &state,
                palette,
                submit,
                &self.transcript_ui,
            ))
            .child(composer)
            .into_any_element()
    }

    fn dot_thread_chat(
        &mut self,
        dot: &ui::DotThreadView,
        window: &mut Window,
        cx: &mut Context<Root>,
        palette: presentation::ShellPalette,
    ) -> AnyElement {
        let mut body = column()
            .id("dot-thread-view")
            .scene_probe("dot-thread-view")
            .debug_selector(|| "dot-thread-view".into())
            .flex_1()
            .min_h_0()
            .gap_2();
        if let Some(error) = &dot.error {
            body = body.child(
                gpui_view::conversation_inset().child(
                    div()
                        .id("dot-thread-error")
                        .role(Role::Status)
                        .px_3()
                        .py_2()
                        .rounded(px(6.))
                        .bg(rgb(palette.sheet))
                        .border_1()
                        .border_color(rgb(palette.danger_graphic))
                        .text_size(px(13.))
                        .text_color(rgb(palette.ink))
                        .aria_label(gpui_view::said(view::safe_text(error)))
                        .child(view::safe_text(error)),
                ),
            );
        }
        if let Some(notice) = &dot.notice {
            body = body.child(
                gpui_view::conversation_inset().child(
                    div()
                        .id("dot-thread-notice")
                        .role(Role::Status)
                        .aria_label(gpui_view::said(view::safe_text(notice)))
                        .px_3()
                        .py_2()
                        .rounded(px(6.))
                        .bg(rgb(palette.sheet))
                        .border_1()
                        .border_color(rgb(palette.subtle))
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(view::safe_text(notice)),
                ),
            );
        }
        let animate = gpui_view::frame_motion();
        body = body.child(gpui_view::dot_thread_turns(
            dot,
            self.appearance.theme,
            palette,
            animate,
        ));
        if !dot.requests.is_empty() {
            let mut cards = div()
                .id("dot-thread-requests")
                .scene_probe("dot-thread-requests")
                .debug_selector(|| "dot-thread-requests".into())
                .role(Role::Group)
                .aria_label("Pending Dot requests")
                .flex()
                .flex_col()
                .gap_2()
                .max_h(px(260.))
                .overflow_y_scroll();
            for request in &dot.requests {
                let busy = dot.responding_request_id.is_some();
                let heading = match request.kind.as_str() {
                    "command-approval" => "Command approval".to_owned(),
                    "file-change-approval" => "File change approval".to_owned(),
                    "permissions-approval" => "Permissions approval".to_owned(),
                    "user-input" => "Input requested".to_owned(),
                    other => view::safe_text(other),
                };
                let mut card = div()
                    .id(format!("dot-request-{}", request.request_id))
                    .debug_selector({
                        let id = format!("dot-request-{}", request.request_id);
                        move || id.clone()
                    })
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.))
                    .bg(rgb(palette.sheet))
                    .border_1()
                    .border_color(rgb(palette.warning_graphic))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(gpui_view::says(
                                div()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink)),
                                Role::Label,
                                heading,
                            ))
                            .child(
                                gpui_view::named(
                                    div()
                                        .font_family(crate::fonts::MONO_FAMILY)
                                        .text_size(px(12.))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(rgb(palette.danger_ink)),
                                    Role::Label,
                                    "Action required",
                                )
                                .child("▲ Action required"),
                            ),
                    );
                card = card.children(dot_request_facts(
                    request.reason.as_deref(),
                    request.command.as_deref(),
                    request.cwd.as_deref(),
                    palette,
                ));
                match request.kind.as_str() {
                    "command-approval" | "file-change-approval" => {
                        let mut actions = div().flex().flex_wrap().gap_1();
                        for (decision, label) in [
                            ("accept", "Accept"),
                            ("acceptForSession", "Accept for session"),
                            ("decline", "Decline"),
                            ("cancel", "Cancel"),
                        ] {
                            let id = format!("dot-request-{}-{decision}", request.request_id);
                            if busy {
                                actions = actions.child(disabled(label));
                            } else {
                                let button = self.button(
                                    id,
                                    label,
                                    None,
                                    Action::Intent(Intent::RespondDotThreadRequest {
                                        thread_id: dot.thread_id.clone(),
                                        request_id: request.request_id.clone(),
                                        decision: Some(decision.into()),
                                        answers: None,
                                    }),
                                );
                                let button = match decision {
                                    "accept" => button
                                        .bg(rgb(palette.current))
                                        .text_color(rgb(palette.current_ink)),
                                    "decline" => button.text_color(rgb(palette.danger_graphic)),
                                    _ => button,
                                };
                                actions = actions.child(button);
                            }
                        }
                        card = card.child(actions);
                    }
                    "permissions-approval" => {
                        card = card.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(
                                    "Permission profile approvals cannot be answered from YCoding.",
                                ),
                        );
                    }
                    "user-input" => {
                        for question in &request.questions {
                            let mut qbox = div().flex().flex_col().gap_1();
                            if let Some(header) = &question.header {
                                qbox = qbox.child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(rgb(palette.secondary_ink))
                                        .child(view::safe_text(header)),
                                );
                            }
                            qbox = qbox.child(view::safe_text(&question.question));
                            if !question.options.is_empty() {
                                let selected = self
                                    .dot_question_choices
                                    .get(&(
                                        request.request_id.clone(),
                                        question.question_id.clone(),
                                    ))
                                    .cloned()
                                    .unwrap_or_default();
                                let mut options = div().flex().flex_wrap().gap_1();
                                for (index, option) in question.options.iter().enumerate() {
                                    let pressed = selected.contains(&option.label);
                                    options = options.child(self.button(
                                        format!(
                                            "dot-question-opt-{}-{}-{index}",
                                            request.request_id, question.question_id
                                        ),
                                        view::safe_text(&option.label),
                                        Some(pressed),
                                        Action::DotThreadQuestionOption {
                                            request_id: request.request_id.clone(),
                                            question_id: question.question_id.clone(),
                                            label: option.label.clone(),
                                        },
                                    ));
                                }
                                qbox = qbox.child(options);
                            }
                            let field_id = format!(
                                "dot-question-{}-{}",
                                request.request_id, question.question_id
                            );
                            qbox = qbox.child(self.field(
                                &field_id,
                                "Enter answer",
                                "",
                                Some(Action::DotThreadAnswer {
                                    thread_id: dot.thread_id.clone(),
                                    request_id: request.request_id.clone(),
                                }),
                                window,
                                cx,
                            ));
                            card = card.child(qbox);
                        }
                        let submit_button = if busy {
                            disabled("Sending answer…").into_any_element()
                        } else {
                            self.button(
                                format!("dot-request-{}-answer", request.request_id),
                                "Send answers",
                                None,
                                Action::DotThreadAnswer {
                                    thread_id: dot.thread_id.clone(),
                                    request_id: request.request_id.clone(),
                                },
                            )
                            .bg(rgb(palette.current))
                            .text_color(rgb(palette.current_ink))
                            .into_any_element()
                        };
                        card = card.child(submit_button);
                    }
                    _ => {}
                }
                cards = cards.child(card);
            }
            body = body.child(gpui_view::conversation_inset().child(cards));
        }
        let input = if self.mirror_inputs() {
            div()
                .truncate()
                .child(view::safe_text(self.draft.text()))
                .into_any_element()
        } else {
            self.composer.view().into_any_element()
        };
        let send_enabled = !self.draft.unsendable();
        let composer = column()
            .scene_probe("composer-dock")
            .flex_none()
            .border_t_1()
            .border_color(rgb(palette.divider))
            .pt_2()
            .pb_2()
            .child(composer_frame(input, palette.field_edge).bg(rgb(palette.sheet)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_1()
                    .child(self.button(
                        "focus-composer",
                        "Message draft",
                        None,
                        Action::FocusComposer,
                    ))
                    .child({
                        let sender = self.sender.clone();
                        gpui_view::composer_button(
                            "compose",
                            gpui_view::ComposerButton::Send,
                            send_enabled,
                            palette,
                            Rc::new(move || {
                                let _ = sender.try_send(Action::Compose);
                            }),
                        )
                    }),
            );
        body.child(gpui_view::conversation_inset().child(composer))
            .into_any_element()
    }

    fn completion_overlay(
        &self,
        anchor: CompletionAnchor,
        palette: presentation::ShellPalette,
    ) -> Option<AnyElement> {
        let (trigger, suggestions) = self.completion_items();
        let trigger = trigger.filter(|trigger| self.completion.is_open(Some(trigger)))?;
        let source = self.model_source();
        let catalog = match view::scoped_catalog(&self.state, &source, self.mention_directory()) {
            Some(catalog) => slash::CatalogRead::Ready(catalog),
            None if self.state.composer_source.as_ref() == Some(&source)
                && matches!(self.state.composer, ui::Read::Failed(_)) =>
            {
                slash::CatalogRead::Failed
            }
            _ => slash::CatalogRead::Loading,
        };
        let files_failed = trigger.kind == slash::TriggerKind::Mention
            && view::mention_items(
                &self.state,
                &source,
                self.mention_directory(),
                &trigger.query,
            )
            .1;
        let status = slash::completion_status(&trigger, suggestions.len(), catalog, files_failed);
        let active = self
            .completion
            .active
            .min(suggestions.len().saturating_sub(1));
        let landing = self.state.chat.session.is_none();
        let sender = self.sender.clone();
        Some(
            gpui::canvas(
                move |page, window, cx| {
                    let (dock, mask) = anchor.get()?;
                    let area = page.intersect(&mask);
                    if !dock.intersects(&area) {
                        return None;
                    }
                    let gap = px(8.);
                    let capacity = |room: gpui::Pixels| {
                        let chrome =
                            SUGGESTION_TITLE + SUGGESTION_HINTS + 2. * (SUGGESTION_PADDING + 1.);
                        let usable = f32::from(room - 2. * gap) - chrome;
                        (usable / SUGGESTION_HEIGHT).floor() as usize
                    };
                    let above = capacity(dock.top() - area.top()).min(if landing { 4 } else { 8 });
                    let below =
                        capacity(area.bottom() - dock.bottom()).min(if landing { 3 } else { 8 });
                    let flip = above < 3 && below > above;
                    let visible = if flip { below } else { above };
                    if visible == 0 {
                        return None;
                    }
                    let width = dock.size.width.min(area.size.width);
                    let mut menu = Self::completion_menu(
                        &trigger,
                        &suggestions,
                        status,
                        palette,
                        sender,
                        active,
                        visible,
                    )
                    .w(width)
                    .into_any_element();
                    let measured = menu.layout_as_root(
                        size(width.into(), gpui::AvailableSpace::MaxContent),
                        window,
                        cx,
                    );
                    let y = if flip {
                        dock.bottom() + gap
                    } else {
                        dock.top() - gap - measured.height
                    };
                    let x = dock.left().clamp(area.left(), area.right() - width);
                    menu.prepaint_at(gpui::point(x, y), window, cx);
                    Some(menu)
                },
                |_, menu, window, cx| {
                    if let Some(mut menu) = menu {
                        menu.paint(window, cx);
                    }
                },
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }

    fn completion_menu(
        trigger: &slash::Trigger,
        suggestions: &[slash::Suggestion],
        status: Option<&'static str>,
        palette: presentation::ShellPalette,
        sender: Sender<Action>,
        active: usize,
        visible: usize,
    ) -> gpui::Stateful<Div> {
        let first = active.saturating_sub(visible - 1);
        let group = match trigger.kind {
            slash::TriggerKind::Command => "COMMANDS",
            slash::TriggerKind::Skill => "SKILLS",
            slash::TriggerKind::Mention => "MENTIONS",
        };
        let caps = |text: String| {
            div()
                .font_family(crate::fonts::MONO_FAMILY)
                .text_size(px(10.))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(palette.tertiary_ink))
                .child(text)
        };
        let rows = suggestions
            .iter()
            .enumerate()
            .skip(first)
            .take(visible)
            .map(|(index, suggestion)| {
                let selected = index == active;
                let kind = match suggestion.kind {
                    slash::SuggestionKind::Local | slash::SuggestionKind::Backend => "command",
                    slash::SuggestionKind::Skill => "skill",
                    slash::SuggestionKind::File => "file",
                    slash::SuggestionKind::Directory => "folder",
                    slash::SuggestionKind::Agent => "agent",
                };
                let tx = sender.clone();
                let label = view::safe_text(&suggestion.label);
                gpui_view::action_button(
                    format!("suggestion-{index}"),
                    label.clone(),
                    label,
                    Some(selected),
                    Rc::new(move || {
                        let _ = tx.try_send(Action::Suggest(index));
                    }),
                )
                .relative()
                .flex()
                .items_center()
                .gap_3()
                .h(px(SUGGESTION_HEIGHT))
                .px_3()
                .py_0()
                .rounded(px(6.))
                .font_family(crate::fonts::MONO_FAMILY)
                .text_size(px(13.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(rgb(if selected {
                    palette.current_ink
                } else {
                    palette.ink
                }))
                .when(selected, |row| {
                    row.bg(rgb(palette.current)).child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(7.))
                            .bottom(px(7.))
                            .w(px(2.))
                            .rounded_full()
                            .bg(rgb(palette.accent_graphic)),
                    )
                })
                .when(!selected, |row| {
                    row.hover(move |style| crate::gpui_host::shell::raise(style, palette))
                })
                .when_some(suggestion.description.as_deref(), |row, description| {
                    row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(crate::fonts::SANS_FAMILY)
                            .font_weight(crate::fonts::body_weight())
                            .text_color(rgb(palette.secondary_ink))
                            .child(view::safe_text(description)),
                    )
                })
                .when(suggestion.description.is_none(), |row| {
                    row.child(div().flex_1())
                })
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .font_weight(gpui::FontWeight::NORMAL)
                        .text_color(rgb(palette.tertiary_ink))
                        .child(kind),
                )
            });
        div()
            .id("composer-completion")
            .scene_probe("composer-completion")
            .debug_selector(|| "composer-completion".into())
            .role(Role::Group)
            .aria_label("Composer suggestions")
            .on_scroll({
                let tx = sender.clone();
                move |event, _, cx| {
                    let delta = event.delta.pixel_delta(px(SUGGESTION_HEIGHT));
                    let _ = tx.try_send(Action::ScrollSuggestions(f32::from(delta.y)));
                    cx.stop_propagation();
                }
            })
            .flex()
            .flex_col()
            .p(px(SUGGESTION_PADDING))
            .rounded(px(10.))
            .bg(rgb(palette.sheet))
            .border_1()
            .border_color(rgb(palette.divider))
            .shadow(shell::paper_shadow(palette))
            .occlude()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .scene_probe("composer-completion-title")
                    .h(px(SUGGESTION_TITLE))
                    .px_3()
                    .border_b_1()
                    .border_color(rgb(palette.divider))
                    .child(caps(group.into()))
                    .when(suggestions.len() > visible, |header| {
                        header.child(caps(format!("{} of {}", active + 1, suggestions.len())))
                    }),
            )
            .when_some(status, |menu, status| {
                menu.child(
                    div()
                        .px_3()
                        .h(px(SUGGESTION_HEIGHT))
                        .flex()
                        .items_center()
                        .text_size(px(13.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(status)
                        .when(status.contains("unavailable"), |row| {
                            let sender = sender.clone();
                            row.justify_between().child(gpui_view::action_button(
                                "retry-composer".into(),
                                "Retry".into(),
                                "Retry".into(),
                                None,
                                Rc::new(move || {
                                    let _ = sender.try_send(Action::RetryComposer);
                                }),
                            ))
                        }),
                )
            })
            .children(rows)
            .child(
                div()
                    .scene_probe("composer-completion-hints")
                    .h(px(SUGGESTION_HINTS))
                    .flex()
                    .items_center()
                    .px_3()
                    .border_t_1()
                    .border_color(rgb(palette.divider))
                    .child(caps("↑↓ MOVE   ⏎ INSERT   ESC CLOSE".into())),
            )
    }

    fn icon_chip(
        &self,
        id: &str,
        label: &str,
        glyph: icons::Icon,
        palette: presentation::ShellPalette,
        action: Action,
    ) -> gpui::Stateful<Div> {
        let sender = self.sender.clone();
        gpui_view::action_button_with_body(
            id.into(),
            icons::icon(glyph, 16., palette.secondary_ink),
            label.into(),
            None,
            Rc::new(move || {
                let _ = sender.try_send(action.clone());
            }),
        )
        .flex()
        .items_center()
        .justify_center()
        .size(px(26.))
        .p_0()
        .rounded(px(6.))
        .bg(rgb(palette.sheet))
        .hover(move |style| crate::gpui_host::shell::raise(style, palette))
        .focus_visible(move |style| style.shadow(shell::glow(palette)))
    }
}

fn prepare_send_draft(
    draft: &mut view::DraftEditor,
    state: &State,
    revert: Option<String>,
    transcript_ui: &gpui_view::TranscriptUi,
    ids: impl FnOnce() -> ui::DraftIds,
) -> (Option<Intent>, bool) {
    let store = gpui_view::intelligent::store(transcript_ui);
    let Some(targets) = store.answer_targets(state) else {
        return (None, true);
    };
    let had_asks = !targets.is_empty();
    let Some(mut intent) = draft.send(state, revert, ids) else {
        return (None, false);
    };
    if had_asks && let Intent::Send(sent) = &mut intent {
        sent.answer_targets = targets;
        sent.text = format!("{}\n\n{}", sent.text, store.answer_context());
    }
    (Some(intent), had_asks)
}

fn opening_settled(state: &State, revision: u64, id: &str) -> bool {
    state.connection.revision() == Some(revision)
        && state.chat.selected_session.as_deref() == Some(id)
        && (state.chat.session.as_ref().is_some_and(|row| row.id == id)
            || matches!(state.chat.transcript, Read::Failed(_) | Read::Ready(_)))
}

fn session_scope_changed(previous: &State, next: &State) -> bool {
    previous.chat.selected_session != next.chat.selected_session
        || previous.chat.session.as_ref().map(|row| &row.id)
            != next.chat.session.as_ref().map(|row| &row.id)
        || previous.chat.transcript_pages.as_ref().is_some_and(|old| {
            next.chat.transcript_pages.as_ref().is_none_or(|new| {
                old.page.epoch != new.page.epoch || old.page.origin != new.page.origin
            })
        })
}

fn latest_has_interactive(state: &State) -> bool {
    view::displayable(&state.chat.transcript, &state.connection).is_some_and(|messages| {
        crate::atelier::units(
            messages.as_slice(),
            state.chat.session.as_ref().is_some_and(|row| row.running),
        )
        .last()
        .is_some_and(|unit| !unit.blocks.is_empty())
    })
}

fn composer_on_page(state: &State) -> bool {
    state.page == Page::Chat || state.page == Page::Team && state.chat.session.is_some()
}

fn disabled(label: &str) -> impl IntoElement {
    div()
        .id(format!("disabled-{label}"))
        .scene_probe(&format!("disabled-{label}"))
        .role(Role::Button)
        .aria_label(format!("{label}, unavailable"))
        .px_2()
        .py_1()
        .opacity(0.6)
        .child(label.to_owned())
}

fn framed_field(id: &str) -> bool {
    matches!(
        id,
        "settings-search"
            | "sessions-search"
            | "management-plugin-search"
            | access::COMMAND_FIELD
            | panels::RAIL_SEARCH_FIELD
    )
}

fn field_hint(id: &str) -> &'static str {
    match id {
        "sessions-search" => "Search Sessions…",
        panels::RAIL_SEARCH_FIELD => "Find a page",
        "workspace-file-search" => "Search workspace files…",
        "dot-threads-search" => "Search Dot threads…",
        "model-search" => "Search models…",
        "service-provider-search" => "Search providers…",
        "palette" => "Search commands…",
        access::COMMAND_FIELD => "Search commands",
        "settings-search" => "Search settings",
        "screen-index-search" => "Search screens by number or name…",
        "find" => "Find in conversation…",
        "meeting-url" => "https://meet.google.com/abc-defg-hij",
        "meeting-speech" => "Type only what everyone should hear…",
        "meeting-engineering-question" => "What changed, and where does the code disagree?",
        "meeting-engineering-paths" => "src/api.ts#L1-L24",
        "meeting-engineering-filter" => "Find a speaker or phrase…",
        "meeting-profile" => "Stored profile label · not a key",
        "meeting-model" | "meeting-voice" => "Runtime default",
        "management-mcp-search" => "Search MCP servers",
        "management-skill-search" => "Search skills",
        "management-plugin-search" => "Search plugins",
        "management-browser-search" => "Search browser",
        "account-device-search" => "Search devices",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_palette_page_says_what_its_search_looks_for() {
        assert_eq!(field_hint(access::COMMAND_FIELD), "Search commands");
        assert!(framed_field(access::COMMAND_FIELD));
    }

    #[test]
    fn settings_pages_59_and_60_confirm_against_their_own_system_view_while_shown() {
        use management::Tab;
        assert_eq!(
            shown_system(None, Page::Settings, 59, false),
            Some(Tab::RemotePairing)
        );
        assert_eq!(
            shown_system(None, Page::Settings, 60, false),
            Some(Tab::Dots)
        );
        assert_eq!(shown_system(None, Page::Settings, 59, true), None);
        assert_eq!(shown_system(None, Page::Chat, 60, false), None);
        assert_eq!(shown_system(None, Page::Settings, 61, false), None);
        assert_eq!(
            shown_system(Some(Tab::Mcp), Page::Settings, 59, false),
            Some(Tab::Mcp)
        );
    }

    #[test]
    fn an_open_page_is_read_again_for_the_chat_that_loaded_and_for_a_new_connection() {
        use management::Tab;
        let folder = ui::ModelSource::Directory(Some("/synthetic".into()));
        let chat = ui::ModelSource::Session("ses_synthetic".into());
        let panel = Some(Tab::AgentsSkills);
        let first = due_system_read(None, Some(1), panel, None, folder.clone()).unwrap();
        assert_eq!(
            due_system_read(Some(&first), Some(1), panel, None, folder),
            None
        );
        let loaded = due_system_read(Some(&first), Some(1), panel, None, chat.clone()).unwrap();
        assert_eq!(loaded, (1, chat.clone(), Tab::AgentsSkills));
        assert_eq!(
            due_system_read(Some(&loaded), Some(1), panel, None, chat.clone()),
            None
        );
        assert_eq!(
            due_system_read(Some(&loaded), None, panel, None, chat.clone()),
            None
        );
        assert_eq!(
            due_system_read(Some(&loaded), Some(2), panel, None, chat.clone()),
            Some((2, chat.clone(), Tab::AgentsSkills))
        );
        assert_eq!(
            due_system_read(None, Some(2), Some(Tab::RemotePairing), None, chat),
            None
        );
    }

    const REFUSED: &str =
        "Not sent: less than 256 MB free on this disk. Free some space, then send again.";

    #[test]
    fn the_window_and_its_meeting_window_never_share_a_claim() {
        let (root, application_store) = kept_folder("claims");
        let layout = root.join("layout.json");
        let main = unsent_store(&layout, false);
        let meeting = unsent_store(&layout, true);
        let message = kept_message("msg_one", Some("ses_one"));
        application_store.keep(&message).unwrap();
        assert!(main.holds("msg_one"));
        assert!(!meeting.holds("msg_one"));
        meeting.release("msg_one");
        assert!(meeting.keep(&message).is_err());
        assert!(main.holds("msg_one"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_kept_picture_returns_with_the_draft_and_a_lost_one_is_named() {
        let (_, mut drafts, _) = refused_fixture("ses_one");
        let store = crate::unsent::Store::beside(&std::env::temp_dir().join("none"));
        let mut active = DraftEditor::default();
        drafts.show_unsent(
            &[crate::unsent::Unsent {
                id: "msg_one".into(),
                session: Some("ses_one".into()),
                text: "look [Image 1]".into(),
                pictures: vec![crate::unsent::Picture {
                    marker: "[Image 1]".into(),
                    png: vec![1],
                    ..Default::default()
                }],
                lost: vec!["@gone.txt".into()],
                ..Default::default()
            }],
            &mut active,
            &store,
        );
        assert_eq!(active.text(), "look [Image 1]\n\nNot restored: @gone.txt");
        assert_eq!(active.kept, ["msg_one"]);
        let kept = active.to_unsent("msg_one".into(), Some("ses_one".into()));
        assert_eq!(kept.pictures.len(), 1);
    }

    fn kept_folder(name: &str) -> (std::path::PathBuf, crate::unsent::Store) {
        let root = std::env::temp_dir().join(format!(
            "ycoding-drafts-{name}-{}-{}",
            std::process::id(),
            appkit::uuid("")
        ));
        std::fs::create_dir_all(&root).unwrap();
        let store = crate::unsent::Store::beside(&root.join("preferences.json"));
        (root, store)
    }

    fn kept_message(id: &str, session: Option<&str>) -> crate::unsent::Unsent {
        crate::unsent::Unsent {
            id: id.into(),
            session_id: session.unwrap_or("ses_new").into(),
            session: session.map(Into::into),
            backend: Some("own".into()),
            directory: Some("/work".into()),
            refused: true,
            ..Default::default()
        }
    }

    fn picture(bytes: u8) -> crate::unsent::Picture {
        crate::unsent::Picture {
            marker: "[Image 1]".into(),
            size: 1,
            png: vec![bytes],
            ..Default::default()
        }
    }

    fn reopen(store: &crate::unsent::Store, owner: Option<&str>) -> (DraftSlots, DraftEditor) {
        let mut drafts = DraftSlots {
            owner: owner.map(Into::into),
            ..Default::default()
        };
        let mut active = DraftEditor::default();
        drafts.show_unsent(&store.take("own", false).messages, &mut active, store);
        (drafts, active)
    }

    #[test]
    fn a_refused_picture_without_text_survives_two_quits() {
        let (root, store) = kept_folder("picture");
        let mut message = kept_message("msg_one", Some("ses_one"));
        message.pictures = vec![picture(1)];
        store.keep(&message).unwrap();
        store.release("msg_one");
        for _ in 0..2 {
            let (drafts, active) = reopen(&store, Some("ses_one"));
            assert_eq!(active.text(), "[Image 1]");
            drafts.keep_unsent(&active, &store, &State::default());
            assert_eq!(store.read("msg_one").unwrap().pictures[0].png, [1]);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_changed_picture_with_the_same_text_is_kept_at_quit() {
        let (root, store) = kept_folder("changed");
        let mut message = kept_message("msg_one", Some("ses_one"));
        message.text = "[Image 1] ".into();
        message.pictures = vec![picture(1)];
        store.keep(&message).unwrap();
        store.release("msg_one");
        let (drafts, mut active) = reopen(&store, Some("ses_one"));
        active.edit(String::new());
        active.paste_image(vec![2, 2].into(), 0, 0).unwrap();
        assert_eq!(active.text(), "[Image 1] ");
        drafts.keep_unsent(&active, &store, &State::default());
        assert_eq!(store.read("msg_one").unwrap().pictures[0].png, [2, 2]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_unreadable_record_at_quit_stays_untouched_and_the_draft_is_saved_beside_it() {
        let (root, store) = kept_folder("unreadable");
        let mut message = kept_message("msg_one", Some("ses_one"));
        message.text = "before".into();
        store.keep(&message).unwrap();
        store.release("msg_one");
        let (drafts, mut active) = reopen(&store, Some("ses_one"));
        std::fs::write(root.join("unsent/msg_one.json"), b"{").unwrap();
        active.edit("after".into());
        drafts.keep_unsent(&active, &store, &State::default());
        assert_eq!(
            std::fs::read(root.join("unsent/msg_one.json")).unwrap(),
            b"{"
        );
        assert_eq!(store.read("msg_one_kept").unwrap().text, "after");
        assert_eq!(store.take("own", false).unreadable, ["msg_one.json"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_draft_written_before_the_session_moved_is_kept_beside_the_stored_one_and_nothing_is_sent()
    {
        let (root, store) = kept_folder("session-moved");
        let mut message = kept_message("msg_moved_ui", Some("ses_one"));
        message.text = "before".into();
        message.refused = false;
        store.keep(&message).unwrap();
        store.release("msg_moved_ui");
        let record = root.join("unsent/msg_moved_ui.json");
        let before = std::fs::read(&record).unwrap();
        let drafts = DraftSlots {
            owner: Some("ses_one".into()),
            ..Default::default()
        };
        let mut active = DraftEditor::from_unsent(store.take("own", true).messages.remove(0));
        active.edit("after".into());
        let (mut state, ..) = refused_fixture("ses_one");
        state.chat.session = Some(ui::SessionRow {
            id: "ses_one".into(),
            title: "Moved".into(),
            directory: Some("/moved".into()),
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        drafts.keep_unsent(&active, &store, &state);
        drafts.keep_unsent(&active, &store, &state);
        assert_eq!(std::fs::read(&record).unwrap(), before);
        let beside = store.read("msg_moved_ui_2").unwrap();
        assert_eq!(
            (beside.text.as_str(), beside.directory.as_deref()),
            ("after", Some("/moved"))
        );
        assert!(store.take("own", true).messages.is_empty());
        let mut held = store.take("own", false).messages;
        assert_eq!(held.len(), 2);
        for draft in &held {
            let reason = draft.held_back().unwrap();
            assert!(
                reason.contains("/work") && reason.contains("/moved"),
                "{reason}"
            );
        }
        let mut shown = DraftEditor::from_unsent(held.remove(1));
        let Some(Intent::Send(sent)) = shown.send(&state, None, || ui::DraftIds {
            session_id: "ses_other".into(),
            message_id: "msg_other".into(),
        }) else {
            panic!("a held draft can be sent by hand");
        };
        assert_eq!(
            (sent.ids.session_id.as_str(), sent.ids.message_id.as_str()),
            ("ses_one", "msg_moved_ui_2")
        );
        assert_eq!(std::fs::read(&record).unwrap(), before);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_unsent_new_chat_reopens_with_its_folder_model_and_identity() {
        let (root, store) = kept_folder("new-chat");
        let mut message = kept_message("msg_one", None);
        message.text = "start here".into();
        message.model = Some(ui::ModelChoice {
            identity: ui::ModelIdentity {
                provider_id: "provider".into(),
                id: "model".into(),
            },
            profile: None,
            variant: None,
        });
        store.keep(&message).unwrap();
        store.release("msg_one");
        let (drafts, mut active) = reopen(&store, None);
        assert_eq!(active.directory.as_deref(), Some("/work"));
        drafts.keep_unsent(&active, &store, &State::default());
        let kept = store.read("msg_one").unwrap();
        assert_eq!(
            (kept.directory, kept.model, kept.session_id, kept.backend),
            (
                message.directory.clone(),
                message.model.clone(),
                "ses_new".to_owned(),
                message.backend.clone()
            )
        );
        let (state, ..) = refused_fixture("unused");
        let state = State {
            chat: Default::default(),
            ..state
        };
        let Some(Intent::Send(sent)) = active.send(&state, None, || ui::DraftIds {
            session_id: "ses_other".into(),
            message_id: "msg_other".into(),
        }) else {
            panic!("the restored chat can be sent");
        };
        assert_eq!(
            (sent.ids.session_id.as_str(), sent.ids.message_id.as_str()),
            ("ses_new", "msg_one")
        );
        assert!(matches!(
            sent.target,
            ui::DraftTarget::New { directory, model, .. }
                if directory == message.directory && model == message.model
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_draft_refused_twice_is_not_removed_as_its_own_duplicate() {
        let (root, store) = kept_folder("twice");
        let mut message = kept_message("msg_one", Some("ses_one"));
        message.text = "again".into();
        store.keep(&message).unwrap();
        store.release("msg_one");
        let (drafts, mut active) = reopen(&store, Some("ses_one"));
        let same = active.clone();
        active = DraftEditor::default().followed_by(active).followed_by(same);
        assert_eq!(active.kept, ["msg_one"]);
        drafts.keep_unsent(&active, &store, &State::default());
        assert!(store.read("msg_one").is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_kept_message_never_replaces_or_joins_a_draft_that_is_already_there() {
        let (_, mut drafts, _) = refused_fixture("ses_one");
        let store = crate::unsent::Store::beside(&std::env::temp_dir().join("none"));
        let unsent = [crate::unsent::Unsent {
            id: "msg_one".into(),
            session: Some("ses_one".into()),
            text: "waited".into(),
            refused: true,
            ..Default::default()
        }];
        let mut active = DraftEditor::default();
        active.edit("typed".into());
        assert!(drafts.show_unsent(&unsent, &mut active, &store).is_some());
        assert!(drafts.show_unsent(&unsent, &mut active, &store).is_none());
        assert_eq!(active.text(), "typed");
        active.edit(String::new());
        assert!(drafts.show_unsent(&unsent, &mut active, &store).is_some());
        assert_eq!(active.text(), "waited");
    }

    fn refused_fixture(shown: &str) -> (State, DraftSlots, gpui_view::TranscriptUi) {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 3,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some(shown.into());
        let drafts = DraftSlots {
            owner: Some(shown.into()),
            ..DraftSlots::default()
        };
        (state, drafts, gpui_view::TranscriptUi::default())
    }

    fn record_sent(queued: &mut QueuedAnswerDrafts, message_id: &str, draft: DraftEditor) {
        queued.record(PendingAnswerDraft {
            session_id: "ses_one".into(),
            message_id: message_id.into(),
            draft,
            asks: Vec::new(),
            bindings: Vec::new(),
            targets: Vec::new(),
        });
    }

    fn refuse(state: &mut State, message_id: &str) {
        state.stale_sends.push(ui::StaleSend {
            earlier: 0,
            ids: ui::DraftIds {
                session_id: "ses_one".into(),
                message_id: message_id.into(),
            },
            targets: Vec::new(),
            reason: REFUSED.into(),
        });
    }

    fn typed(text: &str) -> DraftEditor {
        let mut draft = DraftEditor::default();
        draft.edit(text.into());
        draft
    }

    #[test]
    fn a_refused_new_chat_never_joins_a_new_chat_of_another_folder_or_record() {
        for (folder, kept) in [("/other", None), ("/work", Some("msg_other"))] {
            let (mut state, mut drafts, transcript_ui) = refused_fixture("ses_one");
            state.chat.selected_session = None;
            drafts.owner = None;
            let mut queued = QueuedAnswerDrafts::default();
            let mut sent = typed("first");
            sent.directory = Some("/work".into());
            record_sent(&mut queued, "msg_1", sent);
            let mut draft = typed("second");
            draft.directory = Some(folder.into());
            draft.kept.extend(kept.map(String::from));
            let mut marks = (0, 0);
            state.stale_sends.push(ui::StaleSend {
                earlier: 0,
                ids: ui::DraftIds {
                    session_id: String::new(),
                    message_id: "msg_1".into(),
                },
                targets: Vec::new(),
                reason: REFUSED.into(),
            });

            let outcome =
                queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);

            assert_eq!(draft.text(), "second");
            assert!(!draft.kept.iter().any(|id| id == "msg_1"));
            assert!(!drafts.loaded.contains_key("msg_1"));
            assert_eq!(outcome.notice.as_deref(), Some(REFUSED));
        }
    }

    #[test]
    fn a_prompt_sent_again_and_refused_again_returns_again() {
        let (mut state, mut drafts, transcript_ui) = refused_fixture("ses_one");
        let mut queued = QueuedAnswerDrafts::default();
        let mut draft = typed("look");
        for earlier in 0..3 {
            record_sent(&mut queued, "msg_1", std::mem::take(&mut draft));
            queued.reconcile(&state, &mut drafts, &mut draft, &mut (0, 0), &transcript_ui);
            assert_eq!(draft.text(), "", "nothing returns before the next refusal");
            state.stale_sends.clear();
            refuse(&mut state, "msg_1");
            state.stale_sends[0].earlier = earlier;
            queued.reconcile(&state, &mut drafts, &mut draft, &mut (0, 0), &transcript_ui);
            assert_eq!(
                (draft.text(), &draft.kept[..]),
                ("look", &["msg_1".to_owned()][..])
            );
        }
    }

    #[test]
    fn a_refused_prompt_returns_ahead_of_newer_text_and_keeps_both_attachments() {
        let (mut state, mut drafts, transcript_ui) = refused_fixture("ses_one");
        let mut queued = QueuedAnswerDrafts::default();
        let mut sent = typed("look ");
        sent.paste_image(std::sync::Arc::from([1u8].as_slice()), 5, 0)
            .unwrap();
        record_sent(&mut queued, "msg_1", sent);
        let mut draft = typed("and ");
        draft
            .paste_image(std::sync::Arc::from([2u8].as_slice()), 4, 0)
            .unwrap();
        let mut marks = (0, 0);
        refuse(&mut state, "msg_1");

        let outcome = queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);

        assert_eq!(draft.text(), "look [Image 1] \n\nand [Image 2] ");
        assert_eq!(
            draft
                .images()
                .iter()
                .map(|image| (image.marker.as_str(), image.png[0]))
                .collect::<Vec<_>>(),
            [("[Image 1]", 1), ("[Image 2]", 2)]
        );
        assert_eq!(outcome.notice.as_deref(), Some(REFUSED));
        assert!(outcome.restored_active);

        queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert_eq!(draft.text(), "look [Image 1] \n\nand [Image 2] ");
    }

    #[test]
    fn prompts_refused_one_after_another_keep_their_send_order_above_newer_text() {
        let (mut state, mut drafts, transcript_ui) = refused_fixture("ses_one");
        let mut queued = QueuedAnswerDrafts::default();
        record_sent(&mut queued, "msg_1", typed("first"));
        record_sent(&mut queued, "msg_2", typed("second"));
        let mut draft = typed("newer");
        let mut marks = (0, 0);

        refuse(&mut state, "msg_1");
        queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert_eq!(draft.text(), "first\n\nnewer");
        refuse(&mut state, "msg_2");
        queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert_eq!(draft.text(), "first\n\nsecond\n\nnewer");
    }

    #[test]
    fn a_prompt_refused_for_another_session_joins_that_sessions_draft() {
        let (mut state, mut drafts, transcript_ui) = refused_fixture("ses_other");
        let mut queued = QueuedAnswerDrafts::default();
        record_sent(&mut queued, "msg_1", typed("refused"));
        drafts
            .parked
            .insert(Some("ses_one".into()), (typed("newer"), (0, 0)));
        let mut draft = typed("unrelated");
        let mut marks = (0, 0);
        refuse(&mut state, "msg_1");

        let outcome = queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);

        assert_eq!(draft.text(), "unrelated");
        assert!(outcome.notice.is_none());
        assert_eq!(
            drafts.parked[&Some("ses_one".to_owned())].0.text(),
            "refused\n\nnewer"
        );
    }

    #[test]
    fn an_empty_management_search_field_names_what_it_searches() {
        assert_eq!(field_hint("management-plugin-search"), "Search plugins");
        assert_eq!(field_hint("management-mcp-search"), "Search MCP servers");
        assert_eq!(field_hint("management-skill-search"), "Search skills");
        assert_eq!(field_hint("browser-url"), "");
    }

    #[cfg(feature = "visual-fixture")]
    #[gpui::test]
    fn only_fixture_apps_can_animate_hidden_windows(cx: &mut gpui::TestAppContext) {
        struct Scene;
        impl Render for Scene {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        let options = offscreen::options();
        assert!(!options.show && !options.focus);
        let (_, cx) = cx.add_window_view(|_, _| Scene);
        cx.deactivate_window();
        cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
        cx.update(|window, cx| {
            assert!(!offscreen_fixture(cx));
            assert!(!motion_enabled(true, window, cx));
            cx.set_global(offscreen::Offscreen);
            assert!(motion_enabled(true, window, cx));
            assert!(!motion_enabled(false, window, cx));
            cx.set_reduce_motion(true);
            assert!(!motion_enabled(true, window, cx));
            activate_interactive_window(window, cx);
            assert!(!window.is_window_active());
        });
    }

    #[test]
    fn sessions_panel_starts_in_the_current_repository_without_moving_a_parked_draft() {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 1,
        };
        for parked in [false, true] {
            let mut drafts = DraftSlots::default();
            let mut draft = DraftEditor::default();
            let mut marks = (0, 0);
            if parked {
                draft.directory = Some("/previous".into());
                draft.edit("Unsent notes".into());
            }
            state.chat.selected_session = Some("ses_current".into());
            drafts.sync(&mut draft, &state, &mut marks);
            drafts.start_in("/current".into());
            state.chat.selected_session = None;
            drafts.sync(&mut draft, &state, &mut marks);
            if !parked {
                draft.edit("New question".into());
            }
            let Some(Intent::Send(sent)) = draft.send(&state, None, || ui::DraftIds {
                session_id: "ses_next".into(),
                message_id: "msg_next".into(),
            }) else {
                panic!("expected a new Session prompt")
            };
            assert_eq!(
                sent.text,
                if parked {
                    "Unsent notes"
                } else {
                    "New question"
                }
            );
            let expected = if parked { "/previous" } else { "/current" };
            assert_eq!(
                sent.target,
                ui::DraftTarget::New {
                    directory: Some(expected.into()),
                    model: None,
                    autonomy: None,
                }
            );
        }
    }

    fn picked_state() -> State {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 1,
        };
        state
    }

    fn first_prompt(draft: &mut DraftEditor, state: &State) -> (String, Option<String>) {
        let Some(Intent::Send(sent)) = draft.send(state, None, || ui::DraftIds {
            session_id: "ses_next".into(),
            message_id: "msg_next".into(),
        }) else {
            panic!("expected a new Session prompt")
        };
        let ui::DraftTarget::New { directory, .. } = sent.target else {
            panic!("expected a new Session target")
        };
        (sent.text, directory)
    }

    #[test]
    fn a_picked_folder_reaches_the_new_chat_already_shown_and_keeps_its_text() {
        for (before, typed_first) in [
            (None, ""),
            (None, "Unsent notes"),
            (Some("/previous"), "Unsent notes"),
        ] {
            let state = picked_state();
            let mut drafts = DraftSlots::default();
            let mut draft = typed(typed_first);
            draft.directory = before.map(String::from);
            let mut marks = (0, 0);
            drafts.pick(&mut draft, "/picked".into());
            drafts.sync(&mut draft, &state, &mut marks);
            assert_eq!(draft.directory.as_deref(), Some("/picked"));
            if typed_first.is_empty() {
                draft.edit("New question".into());
            }
            let text = draft.text().to_owned();
            assert_eq!(
                first_prompt(&mut draft, &state),
                (text, Some("/picked".into()))
            );
        }
    }

    #[test]
    fn a_folder_picked_while_a_chat_is_open_replaces_the_waiting_new_chat_folder() {
        let mut state = picked_state();
        let mut drafts = DraftSlots::default();
        let mut draft = typed("Unsent notes");
        draft.directory = Some("/previous".into());
        let mut marks = (0, 0);
        state.chat.selected_session = Some("ses_current".into());
        drafts.sync(&mut draft, &state, &mut marks);
        drafts.pick(&mut draft, "/picked".into());
        assert_eq!(draft.directory, None);
        state.chat.selected_session = None;
        drafts.sync(&mut draft, &state, &mut marks);
        assert_eq!(
            first_prompt(&mut draft, &state),
            ("Unsent notes".into(), Some("/picked".into()))
        );
    }

    #[test]
    fn an_inherited_folder_fills_a_waiting_new_chat_that_has_none() {
        let mut state = picked_state();
        let mut drafts = DraftSlots::default();
        let mut draft = typed("Unsent notes");
        let mut marks = (0, 0);
        state.chat.selected_session = Some("ses_current".into());
        drafts.sync(&mut draft, &state, &mut marks);
        drafts.start_in("/current".into());
        state.chat.selected_session = None;
        drafts.sync(&mut draft, &state, &mut marks);
        assert_eq!(
            first_prompt(&mut draft, &state),
            ("Unsent notes".into(), Some("/current".into()))
        );
    }

    #[test]
    fn a_folder_that_is_gone_is_named_instead_of_being_used() {
        let folder = std::env::temp_dir().join(format!("new-chat-folder-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.to_string_lossy().into_owned();
        assert_eq!(missing_folder(&path), None);
        std::fs::remove_dir(&folder).unwrap();
        let message = missing_folder(&path).expect("a removed folder is reported");
        assert!(message.contains(&path) && message.contains("no longer exists"));
    }

    #[test]
    fn child_conversation_keeps_its_draft_separate_from_the_master() {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 1,
        };
        let mut drafts = DraftSlots::default();
        let mut draft = DraftEditor::default();
        let mut marks = (0, 0);
        state.chat.selected_session = Some("ses_master".into());
        assert!(drafts.sync(&mut draft, &state, &mut marks));
        draft.edit("Unsent master draft".into());
        state.page = Page::Team;
        assert!(!drafts.sync(&mut draft, &state, &mut marks));
        assert_eq!(draft.text(), "Unsent master draft");

        state.page = Page::Chat;
        state.chat.selected_session = Some("ses_child".into());
        assert!(drafts.sync(&mut draft, &state, &mut marks));
        assert!(draft.text().is_empty());
        draft.edit("Unsent child draft".into());

        state.chat.selected_session = Some("ses_master".into());
        assert!(drafts.sync(&mut draft, &state, &mut marks));
        assert_eq!(draft.text(), "Unsent master draft");
        state.chat.selected_session = Some("ses_child".into());
        assert!(drafts.sync(&mut draft, &state, &mut marks));
        assert_eq!(draft.text(), "Unsent child draft");
    }

    #[test]
    fn switching_sessions_a_b_a_restores_each_caret_and_selection() {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 1,
        };
        let mut drafts = DraftSlots::default();
        let mut draft = DraftEditor::default();
        let mut marks = (0, 0);
        state.chat.selected_session = Some("ses_a".into());
        assert!(drafts.sync(&mut draft, &state, &mut marks));
        draft.edit("alpha draft text".into());
        marks = (6, 5);

        state.chat.selected_session = Some("ses_b".into());
        assert!(drafts.sync(&mut draft, &state, &mut marks));
        assert_eq!(marks, (0, 0));
        draft.edit("beta".into());
        marks = (2, 1);

        state.chat.selected_session = Some("ses_a".into());
        assert!(drafts.sync(&mut draft, &state, &mut marks));
        assert_eq!((draft.text(), marks), ("alpha draft text", (6, 5)));

        state.chat.selected_session = Some("ses_b".into());
        assert!(drafts.sync(&mut draft, &state, &mut marks));
        assert_eq!((draft.text(), marks), ("beta", (2, 1)));
    }

    #[test]
    fn restored_marks_stay_inside_a_draft_that_shrank_while_parked() {
        assert_eq!(clamp_marks((9, 4), "abc"), (3, 0));
        assert_eq!(clamp_marks((1, 9), "abc"), (1, 2));
        assert_eq!(clamp_marks((2, 1), "a😀"), (2, 1));
    }

    #[test]
    fn opening_settles_on_selected_snapshot_failure_without_waiting_for_header() {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 1,
            version: "fixture".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_selected".into());
        state.chat.transcript = Read::Failed("Unavailable".into());
        assert!(!opening_settled(&state, 1, "ses_other"));
        assert!(!opening_settled(&state, 2, "ses_selected"));
        assert!(opening_settled(&state, 1, "ses_selected"));
    }

    #[test]
    fn prepare_send_draft_appends_answer_context_only_when_attached() {
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 3,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_bike".into());

        let transcript_ui = gpui_view::TranscriptUi::default();
        let ids = || ui::DraftIds {
            session_id: "ses_new".into(),
            message_id: "msg_1".into(),
        };

        let mut plain = view::DraftEditor::default();
        plain.edit("Explain the gear ratio".into());
        let (intent, had_asks) = prepare_send_draft(&mut plain, &state, None, &transcript_ui, ids);
        assert!(!had_asks);
        assert!(matches!(
            intent,
            Some(Intent::Send(draft)) if draft.text == "Explain the gear ratio"
        ));

        let markdown = include_str!("../../schema/tests/fixtures/ui-v2/bicycle.md");
        let block = ycoding_client::atelier::compile(markdown)
            .block("bike")
            .unwrap()
            .clone();
        let store = gpui_view::intelligent::store(&transcript_ui);
        store.enter("ses_bike");
        let key = store.key_for("msg_assembly", 0, "bike");
        store.prepare(&key, &block.spec, block.revision);
        store.ask_part(&key, &block, "sprocket-7");
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 3,
            value: vec![ui::Message {
                id: "msg_assembly".into(),
                created: 1,
                streaming: false,
                author: "assistant".into(),
                text: markdown.into(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: vec![ui::MessagePart::Text(markdown.into())],
                rating: None,
            }],
        });
        let expected_context = store.answer_context();
        assert!(!expected_context.is_empty());

        let mut empty = view::DraftEditor::default();
        let (intent, had_asks) = prepare_send_draft(&mut empty, &state, None, &transcript_ui, ids);
        assert!(intent.is_none());
        assert!(!had_asks);
        assert_eq!(store.asks().len(), 1);

        let mut missing = state.clone();
        missing.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 3,
            value: Vec::new(),
        });
        let mut retained = view::DraftEditor::default();
        retained.edit("Why this sprocket?".into());
        let (queued, _) = prepare_send_draft(&mut retained, &missing, None, &transcript_ui, ids);
        assert!(
            queued.is_none(),
            "a vanished interactive answer must not enter the outbox"
        );
        assert_eq!(retained.text(), "Why this sprocket?");
        assert_eq!(store.asks().len(), 1);
        store.remove_ask(&store.asks()[0].key);
        let (released, _) = prepare_send_draft(&mut retained, &missing, None, &transcript_ui, ids);
        assert!(
            matches!(&released, Some(Intent::Send(draft)) if draft.text == "Why this sprocket?" && draft.answer_targets.is_empty()),
            "removing the stale reference releases the retained draft without context"
        );
        store.ask_part(&key, &block, "sprocket-7");

        let mut with_ask = view::DraftEditor::default();
        with_ask.edit("Why this sprocket?".into());
        let (intent, had_asks) =
            prepare_send_draft(&mut with_ask, &state, None, &transcript_ui, ids);
        assert!(had_asks);
        assert!(matches!(
            intent,
            Some(Intent::Send(draft))
                if draft.text == format!("Why this sprocket?\n\n{expected_context}")
        ));
    }

    #[gpui::test]
    fn session_tool_track_stays_put_while_the_session_row_reloads(cx: &mut gpui::TestAppContext) {
        struct Track {
            loaded: bool,
            tool: bool,
        }
        impl Render for Track {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let width = f32::from(window.viewport_size().width);
                column().size_full().child(
                    reading_track(shell::margin(width), self.loaded, self.tool)
                        .child(div().debug_selector(|| "tool-origin".into()).size(px(8.))),
                )
            }
        }
        let (track, cx) = cx.add_window_view(|_, _| Track {
            loaded: true,
            tool: true,
        });
        for width in [950., 1440.] {
            cx.simulate_resize(size(px(width), px(816.)));
            for (loaded, tool) in [(true, true), (false, true), (true, true), (false, false)] {
                cx.update(|_, cx| {
                    track.update(cx, |view, cx| {
                        *view = Track { loaded, tool };
                        cx.notify();
                    })
                });
                let bounds = cx.debug_bounds("tool-origin").unwrap();
                assert_eq!(
                    bounds.left(),
                    px(if tool { 0. } else { shell::margin(width) })
                );
                if tool {
                    assert_eq!(bounds.top(), px(0.));
                } else {
                    assert!(bounds.top() > px(0.));
                }
            }
        }
    }

    #[test]
    fn same_session_reconnect_does_not_change_session_scope() {
        let mut previous = State::default();
        previous.connection.phase = ui::ConnectionPhase::Ready {
            revision: 1,
            version: "test".into(),
            pid: 1,
        };
        previous.chat.selected_session = Some("ses_same".into());
        previous.chat.session = Some(ui::SessionRow {
            id: "ses_same".into(),
            title: "Same".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: true,
            waiting: false,
        });

        previous.chat.transcript_pages = Some(ui::TranscriptPages {
            revision: 1,
            generation: 0,
            loading: false,
            error: None,
            prepend: 0,
            reading: Default::default(),
            page: crate::workspace::transcript_paging::Page::parse(
                &serde_json::json!({
                    "session":{"id":"ses_same"}, "sourceEpoch":"primary",
                    "watermark":{"aggregateID":"ses_same", "seq":1}, "messages":[]
                }),
                "ses_same",
            )
            .unwrap(),
        });
        let mut reconnecting = previous.clone();
        reconnecting.connection.phase = ui::ConnectionPhase::Reconnecting;
        reconnecting.connection.generation += 1;
        reconnecting.chat.session.as_mut().unwrap().status_known = false;
        reconnecting.chat.session.as_mut().unwrap().running = false;
        assert!(!session_scope_changed(&previous, &reconnecting));

        let mut ready_next = reconnecting.clone();
        ready_next.connection.phase = ui::ConnectionPhase::Ready {
            revision: 2,
            version: "test".into(),
            pid: 1,
        };
        assert!(!session_scope_changed(&reconnecting, &ready_next));

        let mut changed = ready_next.clone();
        changed.chat.transcript_pages.as_mut().unwrap().page.epoch = "other".into();
        assert!(session_scope_changed(&reconnecting, &changed));
        changed.chat.transcript_pages = None;
        changed.chat.transcript = Read::Loading;
        assert!(session_scope_changed(&reconnecting, &changed));

        let mut switched = ready_next.clone();
        switched.chat.selected_session = Some("ses_other".into());
        assert!(session_scope_changed(&ready_next, &switched));
    }

    #[gpui::test]
    fn composer_field_stays_at_26_points_across_desktop_widths(cx: &mut gpui::TestAppContext) {
        struct Conversation;

        impl Render for Conversation {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                column()
                    .size_full()
                    .child(composer_frame(div().child("A scheduled update"), 0x818e7b))
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| Conversation);
        for viewport in [size(px(1000.), px(600.)), size(px(1440.), px(900.))] {
            cx.simulate_resize(viewport);
            let field = cx.debug_bounds("composer input").unwrap();
            assert_eq!(field.size.height, px(26.));
            assert_eq!(field.size.width, viewport.width);
        }
    }

    #[gpui::test]
    fn session_tool_commands_open_from_keyboard(cx: &mut gpui::TestAppContext) {
        struct Conversation {
            state: ui::State,
            opened: Rc<RefCell<Vec<palette::Effect>>>,
        }

        impl Render for Conversation {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let mut form = div().flex().flex_col();
                for command in [
                    "/btw Review this",
                    "/btw-send My conclusion",
                    "/suggest A hint",
                    "/prompt An intent",
                    "/terminal",
                    "/session-actions",
                    "/editor",
                    "/undo",
                ] {
                    let state = self.state.clone();
                    let opened = self.opened.clone();
                    form = form.child(gpui_view::action_button(
                        command.into(),
                        command.into(),
                        command.into(),
                        None,
                        Rc::new(move || {
                            opened
                                .borrow_mut()
                                .extend(commands::composer(command, false, &state))
                        }),
                    ));
                }
                form
            }
        }

        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "test".into(),
            pid: 1,
        };
        state.chat.session = Some(ui::SessionRow {
            id: "ses_example".into(),
            title: "Session".into(),
            directory: Some("/synthetic".into()),
            parent_id: Some("ses_parent".into()),
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        state.chat.tool_session = Some(crate::session_tools::Session {
            id: "ses_example".into(),
            directory: "/synthetic".into(),
            workspace_id: None,
            parent_id: Some("ses_parent".into()),
            btw: true,
            standalone: false,
        });
        let opened = Rc::new(RefCell::new(Vec::new()));
        let output = opened.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Conversation {
            state,
            opened: output,
        });
        for _ in 0..8 {
            cx.update(|window, cx| window.focus_next(cx));
            cx.simulate_keystrokes("enter");
        }
        use palette::SessionTool::*;
        assert_eq!(
            &*opened.borrow(),
            &[
                SideChat("Review this".into()),
                MessageParent("My conclusion".into()),
                Prediction("A hint".into()),
                Generation("An intent".into()),
                Terminals,
                Assist,
                EditDraft,
                Undo,
            ]
            .map(palette::Effect::SessionTool)
        );
    }

    #[test]
    fn queued_stale_answer_restores_raw_draft_attachments_and_allows_explicit_retarget() {
        let bike_v1 = include_str!("../../schema/tests/fixtures/ui-v2/bicycle.md");
        let bike_v2 = bike_v1.replace(
            "{\"v\":2,\"op\":\"finalize\",\"id\":\"bike\",\"base\":1}",
            "{\"v\":2,\"op\":\"patch\",\"id\":\"bike\",\"base\":1,\"title\":\"Revised drivetrain\"}\n```\n```ycoding-ui\n{\"v\":2,\"op\":\"finalize\",\"id\":\"bike\",\"base\":2}",
        );
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 3,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_bike".into());
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 3,
            value: vec![ui::Message {
                id: "msg_assembly".into(),
                created: 1,
                streaming: false,
                author: "assistant".into(),
                text: bike_v1.into(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: vec![ui::MessagePart::Text(bike_v1.into())],
                rating: None,
            }],
        });

        let block_v1 = ycoding_client::atelier::compile(bike_v1)
            .block("bike")
            .unwrap()
            .clone();
        let transcript_ui = gpui_view::TranscriptUi::default();
        let store = gpui_view::intelligent::store(&transcript_ui);
        store.enter("ses_bike");
        let key = store.key_for("msg_assembly", 0, "bike");
        store.prepare(&key, &block_v1.spec, block_v1.revision);
        store.ask_part(&key, &block_v1, "sprocket-7");

        let mut drafts = DraftSlots::default();
        let mut draft = DraftEditor::default();
        let mut marks = (0, 0);
        drafts.sync(&mut draft, &state, &mut marks);
        draft.edit("Explain sprocket torque ".into());
        let pasted_caret = draft
            .paste_text(
                "line one\nline two\nline three\nline four",
                draft.text().encode_utf16().count(),
                0,
                true,
            )
            .unwrap();
        let _ = draft
            .paste_image(
                std::sync::Arc::from(vec![0x89, b'P', b'N', b'G']),
                pasted_caret,
                0,
            )
            .unwrap();
        let raw_before = draft.text().to_owned();
        let pastes_before = draft.pastes().to_vec();
        let images_before = draft.images().to_vec();

        let original_draft = draft.clone();
        let (saved_asks, saved_bindings) = gpui_view::intelligent::snapshot_asks(&transcript_ui);
        let mut next = draft.clone();
        let (intent, had_asks) =
            prepare_send_draft(&mut next, &state, None, &transcript_ui, || ui::DraftIds {
                session_id: "ses_new".into(),
                message_id: "msg_q1".into(),
            });
        assert!(had_asks);
        let Some(Intent::Send(sent)) = intent else {
            panic!("expected queued Intent::Send");
        };
        let mut queued = QueuedAnswerDrafts::default();
        queued.record(PendingAnswerDraft {
            session_id: sent.ids.session_id.clone(),
            message_id: sent.ids.message_id.clone(),
            draft: original_draft,
            asks: saved_asks,
            bindings: saved_bindings,
            targets: sent.answer_targets.clone(),
        });
        gpui_view::intelligent::record_submission(&transcript_ui, &sent.ids.message_id);
        draft = next;
        assert!(draft.text().is_empty());
        assert!(store.asks().is_empty());

        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 3,
            value: vec![ui::Message {
                id: "msg_assembly".into(),
                created: 1,
                streaming: false,
                author: "assistant".into(),
                text: bike_v2.clone(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: vec![ui::MessagePart::Text(bike_v2.clone())],
                rating: None,
            }],
        });
        state.stale_sends.push(ui::StaleSend {
            earlier: 0,
            ids: sent.ids.clone(),
            targets: sent.answer_targets.clone(),
            reason: view::STALE_ANSWER.into(),
        });

        let outcome = queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(outcome.restored_active);
        assert_eq!(outcome.notice.as_deref(), Some(view::STALE_ANSWER));
        assert_eq!(draft.text(), raw_before);
        assert_eq!(draft.pastes(), pastes_before.as_slice());
        assert_eq!(draft.images(), images_before.as_slice());
        let restored_asks = store.asks();
        assert_eq!(restored_asks.len(), 1);
        assert_eq!(restored_asks[0].revision, 1);
        assert_eq!(restored_asks[0].part.as_deref(), Some("sprocket-7"));
        assert_eq!(restored_asks[0].stale.as_deref(), Some(view::STALE_ANSWER));

        let mut blocked = draft.clone();
        let (retry_intent, retry_asks) =
            prepare_send_draft(&mut blocked, &state, None, &transcript_ui, || {
                ui::DraftIds {
                    session_id: "ses_new".into(),
                    message_id: "msg_q2".into(),
                }
            });
        assert!(retry_intent.is_none());
        assert!(retry_asks);

        let block_v2 = ycoding_client::atelier::compile(&bike_v2)
            .block("bike")
            .unwrap()
            .clone();
        store.prepare(&key, &block_v2.spec, block_v2.revision);
        store.ask_part(&key, &block_v2, "sprocket-7");
        let mut retargeted = draft.clone();
        let (retargeted_intent, retargeted_asks) =
            prepare_send_draft(&mut retargeted, &state, None, &transcript_ui, || {
                ui::DraftIds {
                    session_id: "ses_new".into(),
                    message_id: "msg_q3".into(),
                }
            });
        assert!(retargeted_asks);
        let Some(Intent::Send(resent)) = retargeted_intent else {
            panic!("expected retargeted Intent::Send");
        };
        assert_eq!(resent.ids.message_id, "msg_q1");
        assert_eq!(resent.answer_targets.len(), 1);
        assert_eq!(resent.answer_targets[0].revision, 2);
    }

    #[test]
    fn queued_stale_answer_protects_newer_edits_and_isolates_sessions() {
        let bike_v1 = include_str!("../../schema/tests/fixtures/ui-v2/bicycle.md");
        let block_v1 = ycoding_client::atelier::compile(bike_v1)
            .block("bike")
            .unwrap()
            .clone();
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_one".into());
        let transcript_ui = gpui_view::TranscriptUi::default();
        let store = gpui_view::intelligent::store(&transcript_ui);
        store.enter("ses_one");
        let key = store.key_for("msg_assembly", 0, "bike");
        store.prepare(&key, &block_v1.spec, block_v1.revision);
        store.ask_part(&key, &block_v1, "sprocket-7");
        let (asks_one, bindings_one) = gpui_view::intelligent::snapshot_asks(&transcript_ui);
        let target_one = vec![ui::AnswerTarget {
            key: crate::scenario_sync::Key {
                message: "msg_assembly".into(),
                part: 0,
                block: "bike".into(),
            },
            revision: 1,
            part: Some("sprocket-7".into()),
        }];

        let mut drafts = DraftSlots::default();
        let mut draft = DraftEditor::default();
        let mut marks = (0, 0);
        drafts.sync(&mut draft, &state, &mut marks);

        let mut queued = QueuedAnswerDrafts::default();
        let mut saved_one = DraftEditor::default();
        saved_one.edit("Original queued prompt".into());
        queued.record(PendingAnswerDraft {
            session_id: "ses_one".into(),
            message_id: "msg_newer".into(),
            draft: saved_one.clone(),
            asks: asks_one.clone(),
            bindings: bindings_one.clone(),
            targets: target_one.clone(),
        });
        store.clear_asks();
        draft.edit("Newer user edit".into());
        state.stale_sends.push(ui::StaleSend {
            earlier: 0,
            ids: ui::DraftIds {
                session_id: "ses_one".into(),
                message_id: "msg_newer".into(),
            },
            targets: target_one.clone(),
            reason: view::STALE_ANSWER.into(),
        });
        let outcome = queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(!outcome.restored_active);
        assert_eq!(draft.text(), "Newer user edit");
        assert_eq!(outcome.notice.as_deref(), Some(view::STALE_ANSWER));
        assert!(queued.has_deferred("ses_one"));

        draft.clear();
        queued.record(PendingAnswerDraft {
            session_id: "ses_one".into(),
            message_id: "msg_cross".into(),
            draft: saved_one,
            asks: asks_one,
            bindings: bindings_one,
            targets: target_one.clone(),
        });
        state.chat.selected_session = Some("ses_two".into());
        drafts.sync(&mut draft, &state, &mut marks);
        store.enter("ses_two");
        draft.edit("Session two unsent draft".into());
        state.stale_sends.push(ui::StaleSend {
            earlier: 0,
            ids: ui::DraftIds {
                session_id: "ses_one".into(),
                message_id: "msg_cross".into(),
            },
            targets: target_one,
            reason: view::STALE_ANSWER.into(),
        });
        let cross = queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(!cross.restored_active);
        assert!(cross.notice.is_none());
        assert_eq!(draft.text(), "Session two unsent draft");
        assert!(store.asks().is_empty());

        state.chat.selected_session = Some("ses_one".into());
        drafts.sync(&mut draft, &state, &mut marks);
        store.enter("ses_one");
        assert_eq!(draft.text(), "Original queued prompt");
        assert_eq!(store.asks().len(), 1);
        assert_eq!(
            queued
                .take_session_notice(&Some("ses_one".into()))
                .as_deref(),
            Some(view::STALE_ANSWER)
        );
    }

    #[test]
    fn queued_stale_answer_recovers_multiple_parked_drafts_in_order_and_prunes_settled() {
        let bike_v1 = include_str!("../../schema/tests/fixtures/ui-v2/bicycle.md");
        let block_v1 = ycoding_client::atelier::compile(bike_v1)
            .block("bike")
            .unwrap()
            .clone();
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_one".into());
        let transcript_ui = gpui_view::TranscriptUi::default();
        let store = gpui_view::intelligent::store(&transcript_ui);
        store.enter("ses_one");
        let key = store.key_for("msg_assembly", 0, "bike");
        store.prepare(&key, &block_v1.spec, block_v1.revision);
        store.ask_part(&key, &block_v1, "sprocket-7");
        let (asks_one, bindings_one) = gpui_view::intelligent::snapshot_asks(&transcript_ui);
        let target_one = vec![ui::AnswerTarget {
            key: crate::scenario_sync::Key {
                message: "msg_assembly".into(),
                part: 0,
                block: "bike".into(),
            },
            revision: 1,
            part: Some("sprocket-7".into()),
        }];

        let mut drafts = DraftSlots::default();
        let mut draft = DraftEditor::default();
        let mut marks = (0, 0);
        drafts.sync(&mut draft, &state, &mut marks);

        let mut queued = QueuedAnswerDrafts::default();
        let mut first = DraftEditor::default();
        first.edit("First stale draft".into());
        let mut second = DraftEditor::default();
        second.edit("Second stale draft".into());
        let mut settled = DraftEditor::default();
        settled.edit("Settled valid draft".into());
        queued.record(PendingAnswerDraft {
            session_id: "ses_one".into(),
            message_id: "msg_s1".into(),
            draft: first,
            asks: asks_one.clone(),
            bindings: bindings_one.clone(),
            targets: target_one.clone(),
        });
        queued.record(PendingAnswerDraft {
            session_id: "ses_one".into(),
            message_id: "msg_s2".into(),
            draft: second,
            asks: asks_one.clone(),
            bindings: bindings_one.clone(),
            targets: target_one.clone(),
        });
        queued.record(PendingAnswerDraft {
            session_id: "ses_one".into(),
            message_id: "msg_ok".into(),
            draft: settled,
            asks: asks_one,
            bindings: bindings_one,
            targets: target_one.clone(),
        });
        store.clear_asks();
        draft.edit("Newer composer edit".into());

        state.send = Some(ui::SendResult {
            revision: 4,
            attempt: 1,
            ids: ui::DraftIds {
                session_id: "ses_one".into(),
                message_id: "msg_ok".into(),
            },
            outcome: ui::SendOutcome::Confirmed,
        });
        state.stale_sends.push(ui::StaleSend {
            earlier: 0,
            ids: ui::DraftIds {
                session_id: "ses_one".into(),
                message_id: "msg_s1".into(),
            },
            targets: target_one.clone(),
            reason: view::STALE_ANSWER.into(),
        });
        state.stale_sends.push(ui::StaleSend {
            earlier: 0,
            ids: ui::DraftIds {
                session_id: "ses_one".into(),
                message_id: "msg_s2".into(),
            },
            targets: target_one,
            reason: view::STALE_ANSWER.into(),
        });

        let protected =
            queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(!protected.restored_active);
        assert_eq!(draft.text(), "Newer composer edit");
        assert_eq!(protected.notice.as_deref(), Some(view::STALE_ANSWER));
        assert_eq!(queued.deferred_len("ses_one"), 2);
        assert_eq!(queued.pending_len(), 0);

        draft.clear();
        let first_recovery =
            queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(first_recovery.restored_active);
        assert_eq!(draft.text(), "First stale draft");
        assert_eq!(first_recovery.notice.as_deref(), Some(view::STALE_ANSWER));
        assert_eq!(store.asks().len(), 1);
        assert_eq!(queued.deferred_len("ses_one"), 1);

        let mut blocked = draft.clone();
        let (retry_intent, retry_asks) =
            prepare_send_draft(&mut blocked, &state, None, &transcript_ui, || {
                ui::DraftIds {
                    session_id: "ses_one".into(),
                    message_id: "msg_retry".into(),
                }
            });
        assert!(retry_intent.is_none());
        assert!(retry_asks);

        draft.clear();
        store.clear_asks();
        state.stale_sends.clear();
        let second_recovery =
            queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(second_recovery.restored_active);
        assert_eq!(draft.text(), "Second stale draft");
        assert_eq!(second_recovery.notice.as_deref(), Some(view::STALE_ANSWER));
        assert_eq!(store.asks().len(), 1);
        assert_eq!(queued.deferred_len("ses_one"), 0);
        assert_eq!(queued.handled_stale_len(), 0);
    }

    #[test]
    fn manage_on_a_session_whose_read_is_slow_or_failed_never_opens_without_its_title() {
        let pending = PendingManageRow {
            revision: 5,
            session_id: "ses_other".into(),
        };
        let opening = Some((5, "ses_other".to_owned()));
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 1,
        };
        state.page = Page::Chat;
        state.chat.selected_session = Some("ses_other".into());
        state.chat.transcript = Read::Loading;
        assert_eq!(pending.poll(&state, opening.as_ref()), ManageRowPoll::Wait);

        let mut failed = state.clone();
        failed.chat.transcript = Read::Failed("Unavailable".into());
        assert_eq!(
            pending.poll(&failed, opening.as_ref()),
            ManageRowPoll::Clear
        );

        state.chat.session = Some(ui::SessionRow {
            id: "ses_other".into(),
            title: "Release notes".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        state.chat.tool_session = Some(crate::session_tools::Session {
            id: "ses_other".into(),
            directory: "/synthetic".into(),
            workspace_id: None,
            parent_id: None,
            btw: false,
            standalone: false,
        });
        assert_eq!(pending.poll(&state, None), ManageRowPoll::Open);
        assert_eq!(
            session_tools::opening_title(&state, "ses_other"),
            "Release notes"
        );
    }

    #[test]
    fn manage_session_row_opens_once_on_settled_root_and_clears_on_invalid_state() {
        let pending = PendingManageRow {
            revision: 5,
            session_id: "ses_root".into(),
        };
        let opening = Some((5, "ses_root".to_owned()));
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 1,
        };
        state.page = Page::Sessions;
        assert_eq!(pending.poll(&state, opening.as_ref()), ManageRowPoll::Wait);

        state.page = Page::Chat;
        state.chat.selected_session = Some("ses_root".into());
        state.chat.session = Some(ui::SessionRow {
            id: "ses_root".into(),
            title: "Root".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        assert_eq!(pending.poll(&state, opening.as_ref()), ManageRowPoll::Wait);

        state.chat.tool_session = Some(crate::session_tools::Session {
            id: "ses_root".into(),
            directory: "/synthetic".into(),
            workspace_id: None,
            parent_id: None,
            btw: false,
            standalone: false,
        });
        assert_eq!(pending.poll(&state, None), ManageRowPoll::Open);

        let mut child_state = state.clone();
        child_state.chat.tool_session.as_mut().unwrap().parent_id = Some("ses_parent".into());
        assert_eq!(pending.poll(&child_state, None), ManageRowPoll::Clear);

        let mut failed = state.clone();
        failed.chat.tool_session = None;
        failed.chat.transcript = Read::Failed("Unavailable".into());
        assert_eq!(
            pending.poll(&failed, opening.as_ref()),
            ManageRowPoll::Clear
        );

        let mut navigated = state.clone();
        navigated.page = Page::Settings;
        assert_eq!(pending.poll(&navigated, None), ManageRowPoll::Clear);

        let mut switched = state.clone();
        switched.chat.selected_session = Some("ses_other".into());
        assert_eq!(pending.poll(&switched, None), ManageRowPoll::Clear);

        let mut stale_rev = state;
        stale_rev.connection.phase = ui::ConnectionPhase::Ready {
            revision: 6,
            version: "test".into(),
            pid: 1,
        };
        assert_eq!(pending.poll(&stale_rev, None), ManageRowPoll::Clear);
    }

    #[test]
    fn two_quick_sends_before_outbox_snapshot_preserve_both_when_first_goes_stale() {
        let bike_v1 = include_str!("../../schema/tests/fixtures/ui-v2/bicycle.md");
        let block_v1 = ycoding_client::atelier::compile(bike_v1)
            .block("bike")
            .unwrap()
            .clone();
        let mut state = State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "test".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_one".into());
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 4,
            value: vec![ui::Message {
                id: "msg_assembly".into(),
                created: 1,
                streaming: false,
                author: "assistant".into(),
                text: bike_v1.into(),
                from_user: false,
                delivery: ui::DeliveryStatus::Sent,
                parts: vec![ui::MessagePart::Text(bike_v1.into())],
                rating: None,
            }],
        });

        let transcript_ui = gpui_view::TranscriptUi::default();
        let store = gpui_view::intelligent::store(&transcript_ui);
        store.enter("ses_one");
        let key = store.key_for("msg_assembly", 0, "bike");
        store.prepare(&key, &block_v1.spec, block_v1.revision);
        store.ask_part(&key, &block_v1, "sprocket-7");
        let (asks_one, bindings_one) = gpui_view::intelligent::snapshot_asks(&transcript_ui);
        let target_one = vec![ui::AnswerTarget {
            key: crate::scenario_sync::Key {
                message: "msg_assembly".into(),
                part: 0,
                block: "bike".into(),
            },
            revision: 1,
            part: Some("sprocket-7".into()),
        }];

        let mut drafts = DraftSlots::default();
        let mut draft = DraftEditor::default();
        let mut marks = (0, 0);
        drafts.sync(&mut draft, &state, &mut marks);
        store.clear_asks();

        let mut queued = QueuedAnswerDrafts::default();
        let mut d1 = DraftEditor::default();
        d1.edit("First quick send".into());
        let mut d2 = DraftEditor::default();
        d2.edit("Second quick send".into());
        queued.record(PendingAnswerDraft {
            session_id: "ses_one".into(),
            message_id: "msg_fast_1".into(),
            draft: d1,
            asks: asks_one.clone(),
            bindings: bindings_one.clone(),
            targets: target_one.clone(),
        });
        queued.record(PendingAnswerDraft {
            session_id: "ses_one".into(),
            message_id: "msg_fast_2".into(),
            draft: d2,
            asks: asks_one,
            bindings: bindings_one,
            targets: target_one.clone(),
        });

        state.send = Some(ui::SendResult {
            revision: 4,
            attempt: 1,
            ids: ui::DraftIds {
                session_id: "ses_one".into(),
                message_id: "msg_fast_2".into(),
            },
            outcome: ui::SendOutcome::Pending,
        });
        assert!(state.chat.outbox.is_empty());

        let before_outbox =
            queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(!before_outbox.restored_active);
        assert_eq!(queued.pending_len(), 2);

        state.send = Some(ui::SendResult {
            revision: 3,
            attempt: 1,
            ids: ui::DraftIds {
                session_id: "ses_one".into(),
                message_id: "msg_fast_1".into(),
            },
            outcome: ui::SendOutcome::Confirmed,
        });
        let stale_rev_confirm =
            queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(!stale_rev_confirm.restored_active);
        assert_eq!(queued.pending_len(), 2);

        state.send = Some(ui::SendResult {
            revision: 4,
            attempt: 1,
            ids: ui::DraftIds {
                session_id: "ses_other".into(),
                message_id: "msg_fast_1".into(),
            },
            outcome: ui::SendOutcome::Confirmed,
        });
        let wrong_session_confirm =
            queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(!wrong_session_confirm.restored_active);
        assert_eq!(queued.pending_len(), 2);

        state.stale_sends.push(ui::StaleSend {
            earlier: 0,
            ids: ui::DraftIds {
                session_id: "ses_one".into(),
                message_id: "msg_fast_1".into(),
            },
            targets: target_one.clone(),
            reason: view::STALE_ANSWER.into(),
        });
        let first_stale =
            queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(first_stale.restored_active);
        assert_eq!(draft.text(), "First quick send");
        assert_eq!(first_stale.notice.as_deref(), Some(view::STALE_ANSWER));
        assert_eq!(queued.pending_len(), 1);

        state.stale_sends.push(ui::StaleSend {
            earlier: 0,
            ids: ui::DraftIds {
                session_id: "ses_one".into(),
                message_id: "msg_fast_2".into(),
            },
            targets: target_one,
            reason: view::STALE_ANSWER.into(),
        });
        let second_stale =
            queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(!second_stale.restored_active);
        assert_eq!(draft.text(), "First quick send");
        assert_eq!(queued.pending_len(), 0);
        assert_eq!(queued.deferred_len("ses_one"), 1);

        draft.clear();
        store.clear_asks();
        let recovered_second =
            queued.reconcile(&state, &mut drafts, &mut draft, &mut marks, &transcript_ui);
        assert!(recovered_second.restored_active);
        assert_eq!(draft.text(), "Second quick send");
        assert_eq!(recovered_second.notice.as_deref(), Some(view::STALE_ANSWER));
        assert_eq!(queued.deferred_len("ses_one"), 0);
    }

    #[test]
    fn prefill_fills_empty_draft_once_and_preserves_existing_or_whitespace_text() {
        let mut draft = DraftEditor::default();
        let mut caret = 0;
        let mut draft_sync = false;

        assert!(prefill_empty_draft(
            &mut draft,
            &mut caret,
            &mut draft_sync,
            "Explain this repository",
        ));
        assert_eq!(draft.text(), "Explain this repository");
        assert_eq!(caret, "Explain this repository".encode_utf16().count());
        assert!(draft_sync);

        draft_sync = false;
        assert!(!prefill_empty_draft(
            &mut draft,
            &mut caret,
            &mut draft_sync,
            "Review my diff",
        ));
        assert_eq!(draft.text(), "Explain this repository");
        assert_eq!(caret, "Explain this repository".encode_utf16().count());
        assert!(!draft_sync);

        let mut whitespace_draft = DraftEditor::default();
        whitespace_draft.edit("   ".into());
        let mut whitespace_caret = 3;
        let mut whitespace_sync = false;
        assert!(!prefill_empty_draft(
            &mut whitespace_draft,
            &mut whitespace_caret,
            &mut whitespace_sync,
            "Fix the failing test",
        ));
        assert_eq!(whitespace_draft.text(), "   ");
        assert_eq!(whitespace_caret, 3);
        assert!(!whitespace_sync);
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::*;
    use crate::gpui_view::spoken_log;

    #[test]
    fn a_dot_approval_is_heard_with_its_reason_command_and_directory() {
        spoken_log::take();
        let facts = dot_request_facts(
            Some("Needs network access"),
            Some("bun install"),
            Some("/work/app"),
            crate::presentation::shell_palette("dark", true),
        );
        assert_eq!(facts.len(), 3);
        assert_eq!(
            spoken_log::names(),
            [
                "Needs network access",
                "Command: bun install",
                "Directory: /work/app"
            ]
        );
    }
}
