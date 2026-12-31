use std::{rc::Rc, sync::Arc};

use gpui::{
    ClipboardItem, Context, Div, FontWeight, ObjectFit, Role, SharedString, Window, div, img,
    prelude::*, px, rgb,
};

use super::{Desktop, Root};
use crate::artifact::{self, SelectedFileState, ViewerContent};
use crate::companion::patch;
use crate::files::{
    self, Command, DiffFile, DiffLayout, DiffSnapshot, McpAppMode, McpAppTarget, RevisionMode,
    Screen,
};
use crate::gpui_view::SceneProbe as _;
use crate::presentation::{ShellPalette, tokens};
use crate::ui::{self, Intent, Page, Read};
use crate::view;

const FILE_SEARCH: &str = "workspace-file-search";
const MONO: &str = crate::fonts::MONO_FAMILY;
const CODE_RADIUS: f32 = 13.;
const ARTIFACT_FILTER_KINDS: [(&str, &str); 6] = [
    ("", "All"),
    ("report", "Reports"),
    ("image", "Images"),
    ("video", "Videos"),
    ("trace", "Traces"),
    ("file", "Files"),
];

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Panel {
    pub active: Option<Screen>,
    marks: Vec<(ReviewKey, Mark)>,
    owner: Option<crate::companion::Owner>,
    review_diff: Option<ReviewKey>,
    pub review: bool,
    pub diff_mode: RevisionMode,
    pub diff_layout: DiffLayout,
    pub selected_diff: Option<String>,
    pub selected_boundary: Option<String>,
    pub mcp_mode: McpAppMode,
    pub copy_status: Option<String>,
    restore_confirming: Option<(crate::companion::Owner, String)>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Action {
    SelectScreen(Option<Screen>),
    ListDir(String),
    Search,
    ClearSearch,
    OpenContainingFolder(String),
    ReadFile(String),
    OpenHtml(crate::companion::Owner, String),
    SetDiffMode(RevisionMode),
    SetDiffLayout(DiffLayout),
    SelectDiffFile(String),
    RefreshVcs,
    SelectBoundary(String),
    StageRevert(crate::companion::Owner, String),
    SetRestoreConfirming(Option<(crate::companion::Owner, String)>),
    OpenReview,
    InspectReview(Box<ReviewKey>),
    Decide(Box<ReviewKey>, Option<Mark>),
    CommitRevert(String),
    ClearRevert(crate::companion::Owner, String),
    SelectMcpTarget(McpAppTarget),
    SetMcpMode(McpAppMode),
    SetCopyStatus(Option<String>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ReviewKey {
    owner: crate::companion::Owner,
    message: String,
    path: String,
    status: String,
    additions: u64,
    deletions: u64,
    patches: Vec<(String, Option<String>)>,
}

impl ReviewKey {
    fn new(owner: &crate::companion::Owner, group: &crate::captured_origin::Group) -> Self {
        Self {
            owner: owner.clone(),
            message: group.message.clone(),
            path: group.path.clone(),
            status: group.status.clone(),
            additions: group.additions,
            deletions: group.deletions,
            patches: group
                .files
                .iter()
                .map(|file| (file.path.clone(), file.patch.clone()))
                .collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mark {
    Reviewed,
    NeedsWork,
}

fn current_files(state: &ui::State) -> Option<&files::State> {
    let revision = state.connection.revision()?;
    let session = state.chat.selected_session.as_ref()?;
    (state.files.revision == Some(revision) && state.files.session_id.as_ref() == Some(session))
        .then_some(state.files.as_ref())
}

fn review_source(state: &ui::State) -> Option<&crate::captured_origin::CapturedOrigins> {
    let data = crate::captured_origin::current(state)?;
    (crate::companion::Owner::current(state).as_ref() == Some(&data.owner)).then_some(data)
}

impl ReviewKey {
    fn current(&self, data: &crate::captured_origin::CapturedOrigins) -> bool {
        self.owner == data.owner
            && data.groups.iter().any(|group| {
                self.message == group.message
                    && self.path == group.path
                    && self.status == group.status
                    && self.additions == group.additions
                    && self.deletions == group.deletions
                    && self
                        .patches
                        .iter()
                        .map(|(path, patch)| (path, patch))
                        .eq(group.files.iter().map(|file| (&file.path, &file.patch)))
            })
    }
}

impl Panel {
    fn decide(
        &mut self,
        data: &crate::captured_origin::CapturedOrigins,
        key: &ReviewKey,
        mark: Option<Mark>,
    ) -> bool {
        if !key.current(data)
            || key.patches.is_empty()
            || key.patches.iter().any(|(_, patch)| patch.is_none())
        {
            return false;
        }
        let position = self.marks.iter().position(|(existing, _)| existing == key);
        match (position, mark) {
            (Some(index), None) => {
                self.marks.remove(index);
            }
            (None, Some(value)) => self.marks.push((key.clone(), value)),
            _ => return false,
        }
        true
    }

    fn reconcile(&mut self, data: Option<&crate::captured_origin::CapturedOrigins>) {
        if let Some(data) = data {
            self.marks.retain(|(key, _)| key.current(data));
            if self
                .review_diff
                .as_ref()
                .is_some_and(|key| !key.current(data))
            {
                self.review_diff = None;
            }
        }
    }
}

pub(super) fn jump_commands(
    screen: Screen,
    revision: u64,
    session_id: &str,
    state: &ui::State,
) -> Vec<Command> {
    if session_id.trim().is_empty() {
        return Vec::new();
    }
    match screen {
        Screen::WorkspaceFiles => {
            if matches!(state.files.entries, Read::Ready(_))
                && state.files.session_id.as_deref() == Some(session_id)
                && state.files.revision == Some(revision)
            {
                Vec::new()
            } else {
                vec![Command::ListDir {
                    revision,
                    session_id: session_id.to_owned(),
                    subpath: String::new(),
                }]
            }
        }
        Screen::CompareRevisions => {
            let same_scope = state.files.session_id.as_deref() == Some(session_id)
                && state.files.revision == Some(revision);
            if !same_scope || !matches!(state.files.working_diff, Read::Ready(_)) {
                vec![Command::LoadVcsDiff {
                    revision,
                    session_id: session_id.to_owned(),
                    mode: RevisionMode::Working,
                }]
            } else {
                Vec::new()
            }
        }
        Screen::RestoreChanges | Screen::ArtifactViewer => Vec::new(),
        Screen::McpApp => {
            let same_scope = state.files.session_id.as_deref() == Some(session_id)
                && state.files.revision == Some(revision);

            let Some(messages) = view::visible(&state.chat.transcript, Some(revision)) else {
                return Vec::new();
            };
            let targets = files::completed_mcp_targets(session_id, messages);
            if same_scope
                && matches!(state.files.mcp_view, Read::Ready(_) | Read::Loading)
                && state
                    .files
                    .mcp_target
                    .as_ref()
                    .is_some_and(|target| targets.contains(target))
            {
                return Vec::new();
            }
            let Some(target) = targets.into_iter().next() else {
                return Vec::new();
            };
            vec![Command::LoadMcpApp { revision, target }]
        }
    }
}

impl Desktop {
    pub(super) fn open_files_screen(
        &mut self,
        screen: Screen,
        review: bool,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        self.files_panel.review = review;
        self.files_panel.review_diff = None;
        if screen == Screen::CompareRevisions {
            self.files_panel.diff_mode = RevisionMode::Captured;
        }
        self.files_panel.active = Some(screen);
        self.files_panel.copy_status = None;
        self.files_panel.restore_confirming = None;
        if self.state.page == Page::Chat {
            self.handle_companion(
                super::companion::Action::Show(crate::companion::Tab::Changes),
                window,
                cx,
            );
        } else {
            if self.state.project_panel {
                self.write(Intent::ProjectPanel(false));
            }
            let _ = self.companion.state.show(crate::companion::Tab::Changes);
        }
        if !review
            && let (Some(revision), Some(session_id)) = (
                self.state.connection.revision(),
                self.state.chat.selected_session.clone(),
            )
        {
            for command in jump_commands(screen, revision, &session_id, &self.state) {
                self.dispatch(Intent::Files(command));
            }
        }
    }

    pub(super) fn files_action(&mut self, action: Action) {
        let revision = self.state.connection.revision();
        let session_id = self.state.chat.selected_session.clone();
        if matches!(
            action,
            Action::ListDir(_) | Action::ClearSearch | Action::OpenContainingFolder(_)
        ) {
            self.inputs.remove(FILE_SEARCH);
        }
        match action {
            Action::OpenReview => {
                self.files_panel.review = true;
                self.files_panel.review_diff = None;
                self.files_panel.active = Some(Screen::CompareRevisions);
            }
            Action::InspectReview(key) => {
                if review_source(&self.state).is_some_and(|data| key.current(data)) {
                    self.files_panel.review_diff =
                        if self.files_panel.review_diff.as_ref() == Some(key.as_ref()) {
                            None
                        } else {
                            Some(*key)
                        };
                }
            }
            Action::Decide(key, mark) => {
                if let Some(data) = review_source(&self.state) {
                    self.files_panel.decide(data, &key, mark);
                }
            }
            Action::SelectScreen(screen) => {
                if self.companion_page() {
                    self.screen_index.sidebar = screen.map(|selected| usize::from(selected.id()));
                    if screen.is_none() {
                        self.companion.page = None;
                    }
                }
                self.files_panel.review = false;
                self.files_panel.review_diff = None;
                self.files_panel.active = screen;
                self.files_panel.copy_status = None;
                self.files_panel.restore_confirming = None;
                if let (Some(screen), Some(revision), Some(session_id)) =
                    (screen, revision, session_id)
                {
                    for command in jump_commands(screen, revision, &session_id, &self.state) {
                        self.dispatch(Intent::Files(command));
                    }
                }
            }
            Action::Search => {
                if self.files_panel.active != Some(Screen::WorkspaceFiles) {
                    return;
                }
                let query = self.field_text(FILE_SEARCH).trim().to_owned();
                if query.is_empty() {
                    self.files_action(Action::ClearSearch);
                } else if let (Some(revision), Some(session_id)) = (revision, session_id) {
                    self.dispatch(Intent::Files(Command::FindFiles {
                        revision,
                        session_id,
                        query,
                    }));
                }
            }
            Action::ListDir(subpath) => {
                self.files_panel.copy_status = None;
                if let (Some(revision), Some(session_id)) = (revision, session_id) {
                    self.dispatch(Intent::Files(Command::ListDir {
                        revision,
                        session_id,
                        subpath,
                    }));
                }
            }
            Action::ClearSearch => {
                self.files_panel.copy_status = None;
                if let (Some(revision), Some(session_id)) = (revision, session_id) {
                    self.dispatch(Intent::Files(Command::ListDir {
                        revision,
                        session_id,
                        subpath: String::new(),
                    }));
                }
            }
            Action::OpenContainingFolder(path) => {
                self.files_panel.copy_status = None;
                if let (Some(folder), Some(revision), Some(session_id)) =
                    (files::parent_folder(&path), revision, session_id)
                {
                    self.dispatch(Intent::Files(Command::ListDir {
                        revision,
                        session_id,
                        subpath: folder,
                    }));
                }
            }
            Action::ReadFile(path) => {
                self.files_panel.copy_status = None;
                if let (Some(revision), Some(session_id)) = (revision, session_id) {
                    self.dispatch(Intent::Files(Command::ReadFile {
                        revision,
                        session_id,
                        path,
                    }));
                }
            }
            Action::OpenHtml(owner, path) => {
                if crate::companion::Owner::current(&self.state).as_ref() != Some(&owner)
                    || current_files(&self.state).and_then(|state| state.selected_path.as_deref())
                        != Some(path.as_str())
                {
                    return;
                }
                if let (Some(revision), Some(session_id)) = (revision, session_id)
                    && files::can_open_html_path(&path)
                {
                    self.dispatch(Intent::Files(Command::OpenHtml {
                        revision,
                        session_id,
                        path,
                    }));
                }
            }
            Action::SetDiffMode(mode) => {
                self.files_panel.diff_mode = mode;
                self.files_panel.selected_diff = None;
                self.files_panel.copy_status = None;
                if let (Some(revision), Some(session_id)) = (revision, session_id)
                    && mode != RevisionMode::Captured
                {
                    self.dispatch(Intent::Files(Command::LoadVcsDiff {
                        revision,
                        session_id,
                        mode,
                    }));
                }
            }
            Action::SetDiffLayout(layout) => {
                self.files_panel.diff_layout = layout;
            }
            Action::SelectDiffFile(path) => {
                self.files_panel.selected_diff = Some(path);
            }
            Action::RefreshVcs => {
                self.files_panel.copy_status = None;
                if let (Some(revision), Some(session_id)) = (revision, session_id)
                    && self.files_panel.diff_mode != RevisionMode::Captured
                {
                    self.dispatch(Intent::Files(Command::LoadVcsDiff {
                        revision,
                        session_id,
                        mode: self.files_panel.diff_mode,
                    }));
                }
            }
            Action::SelectBoundary(message_id) => {
                self.files_panel.selected_boundary = Some(message_id);
                self.files_panel.restore_confirming = None;
            }
            Action::StageRevert(owner, message_id) => {
                if crate::companion::Owner::current(&self.state).as_ref() != Some(&owner)
                    || !matches!(view::visible(&self.state.chat.revert, revision), Some(None))
                    || !view::visible(&self.state.chat.transcript, revision).is_some_and(
                        |messages| {
                            messages
                                .iter()
                                .any(|message| message.from_user && message.id == message_id)
                        },
                    )
                {
                    return;
                }
                self.files_panel.restore_confirming = None;
                if let (Some(revision), Some(session_id)) = (revision, session_id) {
                    let expected_revert = view::visible(&self.state.chat.revert, Some(revision))
                        .and_then(Clone::clone);
                    self.dispatch(Intent::Files(Command::StageRevert {
                        revision,
                        session_id,
                        message_id,
                        expected_revert,
                    }));
                }
            }
            Action::SetRestoreConfirming(confirming) => {
                if let (Some(revision), Some((owner, message_id))) = (revision, &confirming) {
                    self.dispatch(Intent::Files(Command::ReadStaged {
                        revision,
                        session_id: owner.session.clone(),
                        message_id: message_id.clone(),
                    }));
                }
                self.files_panel.restore_confirming = confirming;
            }
            Action::CommitRevert(expected_revert) => {
                let Some((owner, staged)) = self.files_panel.restore_confirming.take() else {
                    return;
                };
                if crate::companion::Owner::current(&self.state).as_ref() != Some(&owner)
                    || staged != expected_revert
                    || view::visible(&self.state.chat.revert, revision).and_then(Option::as_ref)
                        != Some(&staged)
                {
                    return;
                }
                if let (Some(revision), Some(session_id)) = (revision, session_id) {
                    self.dispatch(Intent::Files(Command::CommitRevert {
                        revision,
                        session_id,
                        expected_revert,
                    }));
                }
            }
            Action::ClearRevert(owner, expected_revert) => {
                if crate::companion::Owner::current(&self.state).as_ref() != Some(&owner)
                    || view::visible(&self.state.chat.revert, revision).and_then(Option::as_ref)
                        != Some(&expected_revert)
                {
                    return;
                }
                self.files_panel.restore_confirming = None;
                if let (Some(revision), Some(session_id)) = (revision, session_id) {
                    self.dispatch(Intent::Files(Command::ClearRevert {
                        revision,
                        session_id,
                        expected_revert,
                    }));
                }
            }
            Action::SelectMcpTarget(target) => {
                if session_id.as_ref() != Some(&target.session_id)
                    || !view::visible(&self.state.chat.transcript, revision).is_some_and(
                        |messages| {
                            files::completed_mcp_targets(&target.session_id, messages)
                                .contains(&target)
                        },
                    )
                {
                    return;
                }
                self.files_panel.copy_status = None;
                if let Some(revision) = revision {
                    self.dispatch(Intent::Files(Command::LoadMcpApp { revision, target }));
                }
            }
            Action::SetMcpMode(mode) => {
                self.files_panel.mcp_mode = mode;
                self.files_panel.copy_status = None;
            }
            Action::SetCopyStatus(status) => {
                self.files_panel.copy_status = status;
            }
        }
    }

    pub(super) fn files_panel_view(
        &mut self,
        palette: ShellPalette,
        available: f32,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> gpui::Stateful<Div> {
        let active = self.files_panel.active.unwrap_or(Screen::WorkspaceFiles);
        let owner = crate::companion::Owner::current(&self.state);
        if self.files_panel.owner != owner {
            self.inputs.remove(FILE_SEARCH);
            self.files_panel = Panel {
                owner,
                active: Some(active),
                review: self.files_panel.review,
                diff_layout: self.files_panel.diff_layout,
                ..Panel::default()
            };
        }
        self.files_panel.reconcile(review_source(&self.state));
        let artifacts = active == Screen::ArtifactViewer && self.sidebar_screen().is_none();
        let heading = if self.files_panel.review {
            "Review changes"
        } else if artifacts {
            "Artifacts"
        } else {
            active.label()
        };
        let plain = self.files_panel.review || artifacts;
        let sender = self.sender.clone();
        let tabs = render_screen_tabs(
            active,
            palette,
            Rc::new(move |screen| {
                let _ = sender.try_send(super::Action::Files(Action::SelectScreen(Some(screen))));
            }),
        );

        let body = match active {
            Screen::WorkspaceFiles => {
                let query = current_files(&self.state)
                    .map(|state| state.query.clone())
                    .unwrap_or_default();
                let search = self.field(
                    FILE_SEARCH,
                    "Search workspace files",
                    &query,
                    Some(super::Action::Files(Action::Search)),
                    window,
                    cx,
                );
                self.render_workspace_files(palette, search)
            }
            Screen::CompareRevisions if self.files_panel.review => self.render_file_review(palette),
            Screen::CompareRevisions => self.render_compare_revisions(palette, available),
            Screen::RestoreChanges => self.render_restore_changes(palette),
            Screen::ArtifactViewer => self.render_artifact_status(palette),
            Screen::McpApp => self.render_mcp_app(palette),
        };

        let close_sender = self.sender.clone();
        let header = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .when(!plain, |title| {
                                title.child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(11.))
                                        .text_color(rgb(palette.tertiary_ink))
                                        .child("FILES & RESULTS"),
                                )
                            })
                            .child(
                                div()
                                    .id("files-panel-heading")
                                    .role(Role::Heading)
                                    .aria_label(heading)
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child(heading),
                            ),
                    )
                    .child(
                        div()
                            .id("files-panel-close")
                            .debug_selector(|| "files-panel-close".into())
                            .role(Role::Button)
                            .aria_label("Hide files and results")
                            .cursor_pointer()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(tokens::RADIUS_DETAIL))
                            .text_xs()
                            .text_color(rgb(palette.secondary_ink))
                            .on_click(move |_, _, _| {
                                let _ = close_sender
                                    .try_send(super::Action::Files(Action::SelectScreen(None)));
                            })
                            .child("Hide"),
                    ),
            )
            .when(!plain, |header| header.child(tabs));
        let header = if self.sidebar_screen().is_some() {
            super::settings_pages::PrefMore::new(
                "files-more",
                vec![header.into_any_element()],
                palette,
            )
            .into_any_element()
        } else {
            header.into_any_element()
        };
        div()
            .id("native-files-panel")
            .debug_selector(|| "native-files-panel".into())
            .flex()
            .flex_col()
            .gap(px(10.))
            .pt(px(10.))
            .border_t_1()
            .border_color(rgb(palette.divider))
            .child(header)
            .child(body)
            .when(artifacts, |panel| {
                let open = self.sender.clone();
                panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .pt(px(8.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.ink))
                                .child("Local previews"),
                        )
                        .child(div().flex().child(small_button(
                            "artifact-open-file",
                            "Open file",
                            palette,
                            move || {
                                let _ = open.try_send(super::Action::Files(Action::SelectScreen(
                                    Some(Screen::WorkspaceFiles),
                                )));
                            },
                        ))),
                )
            })
    }

    fn render_workspace_files(
        &self,
        palette: ShellPalette,
        search: gpui::AnyElement,
    ) -> gpui::Stateful<Div> {
        let empty = files::State::default();
        let state = current_files(&self.state).unwrap_or(&empty);
        let current_folder = state.folder.clone();
        let directory = self
            .state
            .chat
            .session
            .as_ref()
            .and_then(|row| row.directory.as_deref())
            .filter(|dir| !dir.trim().is_empty())
            .map(view::safe_text);
        let crumbs = files::folder_breadcrumbs(&state.folder);
        let mut crumb_row = div().flex().flex_wrap().items_center().gap(px(4.));
        if let Some(dir) = directory {
            crumb_row = crumb_row.child(
                div()
                    .id("files-current-directory")
                    .font_family(MONO)
                    .text_xs()
                    .text_color(rgb(palette.tertiary_ink))
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .tooltip(super::icons::hint(&dir, palette))
                    .child(format!("{dir} /")),
            );
        }
        for (index, (label, path)) in crumbs.iter().enumerate() {
            if index > 0 {
                crumb_row = crumb_row.child(
                    div()
                        .font_family(MONO)
                        .text_xs()
                        .text_color(rgb(palette.tertiary_ink))
                        .child("/"),
                );
            }
            let target = path.clone();
            let sender = self.sender.clone();
            let is_current = index + 1 == crumbs.len();
            crumb_row = crumb_row.child(
                div()
                    .id(("files-crumb", index))
                    .role(Role::Button)
                    .aria_label(format!("Open folder {label}"))
                    .cursor_pointer()
                    .font_family(MONO)
                    .text_xs()
                    .font_weight(if is_current {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if is_current {
                        palette.ink
                    } else {
                        palette.secondary_ink
                    }))
                    .on_click(move |_, _, _| {
                        let _ =
                            sender.try_send(super::Action::Files(Action::ListDir(target.clone())));
                    })
                    .child(label.clone()),
            );
        }

        let mut toolbar = div().flex().flex_wrap().items_center().gap(px(6.));
        let find = self.sender.clone();
        toolbar = toolbar.child(small_button("files-find", "Search", palette, move || {
            let _ = find.try_send(super::Action::Files(Action::Search));
        }));
        let refresh_sender = self.sender.clone();
        toolbar = toolbar.child(small_button(
            "files-refresh",
            "Refresh",
            palette,
            move || {
                let _ = refresh_sender.try_send(super::Action::Files(Action::ListDir(
                    current_folder.clone(),
                )));
            },
        ));
        if let Some(parent) = files::parent_folder(&state.folder) {
            let sender = self.sender.clone();
            toolbar = toolbar.child(small_button("files-up", "Up", palette, move || {
                let _ = sender.try_send(super::Action::Files(Action::ListDir(parent.clone())));
            }));
        }
        if !state.query.is_empty() {
            let sender = self.sender.clone();
            toolbar = toolbar.child(small_button(
                "files-clear-search",
                "Clear search",
                palette,
                move || {
                    let _ = sender.try_send(super::Action::Files(Action::ClearSearch));
                },
            ));
        }

        let location_box = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(CODE_RADIUS))
            .bg(rgb(palette.recess))
            .border_1()
            .border_color(rgb(palette.divider))
            .child(crumb_row)
            .child(search)
            .child(toolbar);

        let mut panel = div()
            .id("screen-96-workspace-files")
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(location_box);

        match &state.entries {
            Read::Loading => {
                panel = panel.child(note("Loading authorized workspace files…", palette));
            }
            Read::Failed(error) => {
                panel = panel.child(alert(error, palette));
            }
            Read::Unavailable => {
                panel = panel.child(note("No file listing loaded for this Session.", palette));
            }
            Read::Ready(items) if items.is_empty() => {
                panel = panel.child(note(
                    if state.query.is_empty() {
                        "Directory is empty."
                    } else {
                        "No matching files."
                    },
                    palette,
                ));
            }
            Read::Ready(items) => {
                let mut list = div().flex().flex_col().gap(px(3.));
                for (index, item) in items.iter().enumerate() {
                    let selected = state.selected_path.as_deref() == Some(item.path.as_str());
                    let path = item.path.clone();
                    let is_dir = item.directory;
                    let kind = files::file_kind_label(&item.path, is_dir);
                    let display_name = if is_dir {
                        view::folder_label(&item.path)
                    } else {
                        view::safe_text(&item.path)
                    };
                    let sender = self.sender.clone();
                    list = list.child(
                        div()
                            .id(("workspace-file-row", index))
                            .role(Role::Button)
                            .aria_label(format!("{display_name}, {kind}"))
                            .aria_selected(selected)
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .px(px(10.))
                            .py(px(6.))
                            .rounded(px(tokens::RADIUS_DETAIL))
                            .bg(rgb(if selected {
                                palette.selected
                            } else {
                                palette.recess
                            }))
                            .border_1()
                            .border_color(rgb(if selected {
                                palette.accent_line
                            } else {
                                palette.divider
                            }))
                            .on_click(move |_, _, _| {
                                let action = if is_dir {
                                    Action::ListDir(path.clone())
                                } else {
                                    Action::ReadFile(path.clone())
                                };
                                let _ = sender.try_send(super::Action::Files(action));
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .font_family(MONO)
                                    .text_xs()
                                    .text_color(rgb(palette.ink))
                                    .child(display_name),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child(kind),
                            ),
                    );
                }
                panel = panel.child(list);
            }
        }

        if let Some(status) = &state.open_status {
            panel = panel.child(note(status, palette));
        }
        if let Some(status) = &self.files_panel.copy_status {
            panel = panel.child(note(status, palette));
        }

        match &state.preview {
            Read::Loading => {
                panel = panel.child(note("Reading file content…", palette));
            }
            Read::Failed(error) => {
                panel = panel.child(div().id("files-preview").child(alert(error, palette)));
            }
            Read::Unavailable => {}
            Read::Ready(preview) => {
                let mut actions = div().flex().flex_row().flex_wrap().gap(px(6.));
                if let Some(text) = &preview.text {
                    let copy_text = text.clone();
                    let sender_copy = self.sender.clone();
                    actions = actions.child(clipboard_button(
                        "files-copy-code",
                        "Copy code",
                        palette,
                        move |cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                            let _ = sender_copy.try_send(super::Action::Files(
                                Action::SetCopyStatus(Some("Copied code.".to_owned())),
                            ));
                        },
                    ));
                }
                let copy_path = preview.path.clone();
                let sender_path = self.sender.clone();
                actions = actions.child(clipboard_button(
                    "files-copy-path",
                    "Copy path",
                    palette,
                    move |cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
                        let _ = sender_path.try_send(super::Action::Files(Action::SetCopyStatus(
                            Some("Copied path.".to_owned()),
                        )));
                    },
                ));
                let folder_path = preview.path.clone();
                let sender_folder = self.sender.clone();
                actions = actions.child(small_button(
                    "files-containing-folder",
                    "Containing folder",
                    palette,
                    move || {
                        let _ = sender_folder.try_send(super::Action::Files(
                            Action::OpenContainingFolder(folder_path.clone()),
                        ));
                    },
                ));
                if files::can_open_html_path(&preview.path)
                    && let Some(owner) = crate::companion::Owner::current(&self.state)
                {
                    let html_path = preview.path.clone();
                    let sender_html = self.sender.clone();
                    actions = actions.child(small_button(
                        "files-open-html",
                        "Open HTML",
                        palette,
                        move || {
                            let _ = sender_html.try_send(super::Action::Files(Action::OpenHtml(
                                owner.clone(),
                                html_path.clone(),
                            )));
                        },
                    ));
                }
                let sender_diff = self.sender.clone();
                actions = actions.child(small_button(
                    "files-view-changes",
                    "View changes",
                    palette,
                    move || {
                        let _ = sender_diff.try_send(super::Action::Files(Action::SelectScreen(
                            Some(Screen::CompareRevisions),
                        )));
                    },
                ));
                let kind = files::file_kind_label(&preview.path, false);
                let mut card = div()
                    .id("workspace-file-preview")
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(tokens::RADIUS_CARD))
                    .bg(rgb(palette.sheet))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_family(MONO)
                                    .text_xs()
                                    .text_color(rgb(palette.ink))
                                    .child(format!(
                                        "{} · {} · {} B",
                                        view::safe_text(&preview.path),
                                        preview.origin.label(),
                                        preview.byte_count
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child(kind),
                            ),
                    )
                    .child(actions);
                if let Some((mime, bytes)) = &preview.picture
                    && let Some(format) = crate::gpui_view::image_format(mime)
                {
                    card = card.child(
                        div()
                            .id("workspace-file-picture")
                            .role(Role::Image)
                            .aria_label(format!("{}, picture", view::safe_text(&preview.path)))
                            .child(
                                img(Arc::new(gpui::Image::from_bytes(format, bytes.clone())))
                                    .id("workspace-file-image")
                                    .object_fit(ObjectFit::Contain)
                                    .w_full()
                                    .h(px(320.)),
                            ),
                    );
                } else if preview.binary {
                    card = card.child(note("Binary file preview is omitted.", palette));
                } else if let Some(text) = &preview.text {
                    card = card.child(code_box("workspace-file-code", text.clone(), palette));
                }
                if preview.truncated {
                    card = card.child(note("Preview truncated at 512 KiB.", palette));
                }
                panel = panel.child(card);
            }
        }
        panel
    }

    fn render_file_review(&self, palette: ShellPalette) -> gpui::Stateful<Div> {
        let team = self.sender.clone();
        let team_button = small_button("file-review-team", "Team review", palette, move || {
            let _ = team.try_send(super::Action::Companion(super::companion::Action::Show(
                crate::companion::Tab::Review,
            )));
        });
        let mut panel = div()
            .id("screen-22-file-review")
            .scene_probe("screen-22-file-review")
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(team_button);
        let Some(data) = review_source(&self.state) else {
            return match &self.state.chat.captured_origins {
                Read::Failed(error) => panel.child(alert(error, palette)),
                Read::Loading => panel.child(note("Reading captured changes…", palette)),
                _ => panel.child(note(
                    "Captured changes unavailable for this Session.",
                    palette,
                )),
            };
        };
        if data.partial {
            panel = panel.child(note("Showing a partial list of captured changes.", palette));
        }
        if data.groups.is_empty() {
            return panel.child(note(
                "No changed files to review in this revision.",
                palette,
            ));
        }
        for (index, group) in data.groups.iter().enumerate() {
            let key = ReviewKey::new(&data.owner, group);
            let mark = self
                .files_panel
                .marks
                .iter()
                .find(|(candidate, _)| candidate == &key)
                .map(|(_, mark)| *mark);
            let expanded = self.files_panel.review_diff.as_ref() == Some(&key);
            let mut card = div()
                .id(("file-review-row", index))
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(8.))
                .rounded(px(tokens::RADIUS_DETAIL))
                .bg(rgb(palette.recess))
                .child(note(
                    &format!(
                        "{} · +{} −{}",
                        view::safe_text(&group.path),
                        group.additions,
                        group.deletions
                    ),
                    palette,
                ));
            let mut actions = div().flex().flex_wrap().gap(px(6.));
            let action = |id, label, decision| {
                let sender = self.sender.clone();
                let owned = key.clone();
                small_button(id, label, palette, move || {
                    let _ = sender.try_send(super::Action::Files(Action::Decide(
                        Box::new(owned.clone()),
                        decision,
                    )));
                })
            };
            if let Some(mark) = mark {
                actions = actions
                    .child(note(
                        match mark {
                            Mark::Reviewed => "Reviewed",
                            Mark::NeedsWork => "Needs work",
                        },
                        palette,
                    ))
                    .child(action("file-review-undo", "Undo", None));
            } else if key.patches.iter().all(|(_, patch)| patch.is_some())
                && !key.patches.is_empty()
            {
                actions = actions
                    .child(action(
                        "file-review-needs-work",
                        "Needs work",
                        Some(Mark::NeedsWork),
                    ))
                    .child(action(
                        "file-review-approve",
                        "Mark reviewed",
                        Some(Mark::Reviewed),
                    ));
            }
            let sender = self.sender.clone();
            actions = actions.child(small_button(
                "file-review-diff",
                if expanded { "Hide diff" } else { "View diff" },
                palette,
                move || {
                    let _ = sender.try_send(super::Action::Files(Action::InspectReview(Box::new(
                        key.clone(),
                    ))));
                },
            ));
            card = card.child(actions);
            if expanded {
                if group.files.is_empty() {
                    card = card.child(note("Diff unavailable for this file.", palette));
                }
                for (part, file) in group.files.iter().enumerate() {
                    card = match &file.patch {
                        Some(text) => card.child(render_patch_preview(
                            ("file-review-patch", part),
                            text,
                            false,
                            palette,
                        )),
                        None => card.child(note("Diff unavailable for this file.", palette)),
                    };
                }
            }
            panel = panel.child(card);
        }
        panel.child(note(
            "Review marks stay in this window for the current revision. They do not answer approval requests.",
            palette,
        ))
    }

    fn render_compare_revisions(
        &self,
        palette: ShellPalette,
        _available: f32,
    ) -> gpui::Stateful<Div> {
        let empty = files::State::default();
        let state = current_files(&self.state).unwrap_or(&empty);
        let mode = self.files_panel.diff_mode;
        let layout = self.files_panel.diff_layout;
        let mode_sender = self.sender.clone();
        let mode_bar = render_mode_tabs(
            mode,
            palette,
            Rc::new(move |candidate| {
                let _ = mode_sender.try_send(super::Action::Files(Action::SetDiffMode(candidate)));
            }),
        );
        let layout_sender = self.sender.clone();
        let layout_bar = render_layout_tabs(
            layout,
            palette,
            Rc::new(move |candidate| {
                let _ =
                    layout_sender.try_send(super::Action::Files(Action::SetDiffLayout(candidate)));
            }),
        );

        let mut actions = div().flex().flex_wrap().items_center().gap(px(6.));
        if mode != RevisionMode::Captured {
            let sender = self.sender.clone();
            actions = actions.child(small_button(
                "compare-refresh-vcs",
                "Refresh diff",
                palette,
                move || {
                    let _ = sender.try_send(super::Action::Files(Action::RefreshVcs));
                },
            ));
        }
        let restore_sender = self.sender.clone();
        actions = actions.child(small_button(
            "compare-restore-changes",
            "Restore changes",
            palette,
            move || {
                let _ = restore_sender.try_send(super::Action::Files(Action::SelectScreen(Some(
                    Screen::RestoreChanges,
                ))));
            },
        ));
        let review_sender = self.sender.clone();
        actions = actions.child(small_button(
            "compare-open-review",
            "Open review",
            palette,
            move || {
                let _ = review_sender.try_send(super::Action::Files(Action::OpenReview));
            },
        ));

        let mut panel = div()
            .id("screen-97-compare-revisions")
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(mode_bar)
                    .child(layout_bar),
            )
            .child(actions);

        if let Some(status) = &self.files_panel.copy_status {
            panel = panel.child(note(status, palette));
        }

        let split = layout == DiffLayout::Split;
        match mode {
            RevisionMode::Captured => {
                let revision = self.state.connection.revision();
                match &self.state.chat.files {
                    Read::Loading => {
                        panel = panel.child(note("Reading captured changes…", palette));
                    }
                    Read::Failed(error) => {
                        panel = panel.child(alert(error, palette));
                    }
                    Read::Unavailable => {
                        panel = panel.child(note(
                            "Captured changes are unavailable for this revision.",
                            palette,
                        ));
                    }
                    Read::Ready(at) if revision != Some(at.revision) => {
                        panel = panel.child(note(
                            "Captured changes are unavailable for this revision.",
                            palette,
                        ));
                    }
                    Read::Ready(at) if at.value.is_empty() => {
                        panel = panel.child(note(
                            "No captured changes reported for this Session.",
                            palette,
                        ));
                    }
                    Read::Ready(at) => {
                        let converted = captured_diff_snapshot(&at.value);
                        panel = panel.child(self.render_diff_snapshot(&converted, split, palette));
                    }
                }
            }
            RevisionMode::Working => match &state.working_diff {
                Read::Loading => panel = panel.child(note("Reading working tree diff…", palette)),
                Read::Failed(error) => panel = panel.child(alert(error, palette)),
                Read::Unavailable => {
                    panel = panel.child(note("Working tree diff not loaded.", palette))
                }
                Read::Ready(snapshot) => {
                    panel = panel.child(self.render_diff_snapshot(snapshot, split, palette));
                }
            },
            RevisionMode::Branch => match &state.branch_diff {
                Read::Loading => panel = panel.child(note("Reading branch diff…", palette)),
                Read::Failed(error) => panel = panel.child(alert(error, palette)),
                Read::Unavailable => panel = panel.child(note("Branch diff not loaded.", palette)),
                Read::Ready(snapshot) => {
                    panel = panel.child(self.render_diff_snapshot(snapshot, split, palette));
                }
            },
        }
        panel
    }

    fn render_diff_snapshot(
        &self,
        snapshot: &DiffSnapshot,
        split: bool,
        palette: ShellPalette,
    ) -> Div {
        let mut body = div().flex().flex_col().gap(px(6.));
        let branch_meta = match (&snapshot.branch_current, &snapshot.branch_default) {
            (Some(current), Some(default)) => {
                format!("{} · {current} vs {default}", snapshot.origin.label())
            }
            (Some(current), None) => format!("{} · {current}", snapshot.origin.label()),
            _ => snapshot.origin.label().to_owned(),
        };
        let (total_add, total_del) = files::diff_totals(&snapshot.files);
        let mut summary = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .child(note(
                &format!(
                    "{branch_meta} · {} file{}",
                    snapshot.files.len(),
                    if snapshot.files.len() == 1 { "" } else { "s" }
                ),
                palette,
            ));
        if total_add.is_some() || total_del.is_some() {
            let mut counts = div()
                .flex()
                .flex_row()
                .gap(px(6.))
                .font_family(MONO)
                .text_xs();
            if let Some(add) = total_add {
                counts = counts.child(
                    div()
                        .text_color(rgb(palette.success_ink))
                        .child(format!("+{add}")),
                );
            }
            if let Some(del) = total_del {
                counts = counts.child(
                    div()
                        .text_color(rgb(palette.danger_ink))
                        .child(format!("−{del}")),
                );
            }
            summary = summary.child(counts);
        }
        if let Some(combined) = files::combined_diff_patch(&snapshot.files) {
            let sender = self.sender.clone();
            summary = summary.child(clipboard_button(
                "compare-copy-diff",
                "Copy diff",
                palette,
                move |cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(combined.clone()));
                    let _ = sender.try_send(super::Action::Files(Action::SetCopyStatus(Some(
                        "Copied diff.".to_owned(),
                    ))));
                },
            ));
        }
        body = body.child(summary);
        if snapshot.files.is_empty() {
            return body.child(note("No file differences reported.", palette));
        }
        let selected_path = self
            .files_panel
            .selected_diff
            .as_deref()
            .filter(|path| snapshot.files.iter().any(|file| file.path == *path))
            .or_else(|| snapshot.files.first().map(|file| file.path.as_str()));
        for (index, file) in snapshot.files.iter().enumerate() {
            let selected = selected_path == Some(file.path.as_str());
            let counts = match (file.additions, file.deletions) {
                (Some(add), Some(del)) => format!("+{add} −{del}"),
                (Some(add), None) => format!("+{add}"),
                (None, Some(del)) => format!("−{del}"),
                (None, None) => file
                    .status
                    .clone()
                    .unwrap_or_else(|| "No diff stats".to_owned()),
            };
            let path = file.path.clone();
            let safe_path = view::safe_text(&file.path);
            let sender = self.sender.clone();
            let mut row = div()
                .flex()
                .flex_col()
                .rounded(px(tokens::RADIUS_DETAIL))
                .border_1()
                .border_color(rgb(if selected {
                    palette.accent_line
                } else {
                    palette.divider
                }))
                .child(
                    div()
                        .id(("compare-diff-row", index))
                        .role(Role::Button)
                        .aria_label(format!("{safe_path}, {counts}"))
                        .aria_selected(selected)
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(5.))
                        .bg(rgb(if selected {
                            palette.selected
                        } else {
                            palette.recess
                        }))
                        .on_click(move |_, _, _| {
                            let _ = sender.try_send(super::Action::Files(Action::SelectDiffFile(
                                path.clone(),
                            )));
                        })
                        .child(
                            div()
                                .min_w_0()
                                .font_family(MONO)
                                .text_xs()
                                .text_color(rgb(palette.ink))
                                .child(safe_path),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family(MONO)
                                .text_xs()
                                .text_color(rgb(palette.secondary_ink))
                                .child(counts),
                        ),
                );
            if selected {
                if let Some(patch_text) = &file.patch {
                    row = row.child(render_patch_preview(
                        ("compare-patch-scroll", index),
                        patch_text,
                        split,
                        palette,
                    ));
                } else {
                    row = row.child(note("No text patch reported for this file.", palette));
                }
            }
            body = body.child(row);
        }
        body
    }

    fn render_restore_changes(&self, palette: ShellPalette) -> gpui::Stateful<Div> {
        let revision = self.state.connection.revision();
        let running = self
            .state
            .chat
            .session
            .as_ref()
            .is_some_and(|session| session.running);
        let known = self
            .state
            .chat
            .session
            .as_ref()
            .is_some_and(|session| session.status_known);
        let staged = view::visible(&self.state.chat.revert, revision).and_then(Clone::clone);
        let affected = view::visible(&self.state.chat.files, revision);
        let boundaries: Vec<(String, String)> =
            view::visible(&self.state.chat.transcript, revision)
                .map(|messages| {
                    messages
                        .iter()
                        .filter(|msg| msg.from_user && !msg.id.trim().is_empty())
                        .rev()
                        .take(10)
                        .map(|msg| {
                            (
                                msg.id.clone(),
                                restore_turn_title(&view::safe_text(&msg.text)),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
        let selected_boundary = self
            .files_panel
            .selected_boundary
            .clone()
            .filter(|id| boundaries.iter().any(|(candidate, _)| candidate == id))
            .or_else(|| boundaries.first().map(|(id, _)| id.clone()));
        let empty = files::State::default();
        let state = current_files(&self.state).unwrap_or(&empty);
        let busy = state.restore_busy;

        let mut panel = div()
            .id("screen-98-restore-changes")
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(note(
                "Inspect affected files and revision before restoring. Jumping here never mutates the Session.",
                palette,
            ));

        if running {
            panel = panel.child(alert(
                "Session is running. Restore controls are disabled until idle.",
                palette,
            ));
        }

        if !known {
            panel = panel.child(note("Restore requires a confirmed idle Session.", palette));
        }
        let mut actions = div().flex().flex_wrap().items_center().gap(px(6.));
        if let Some(files) = affected
            && let Some(combined) = files::combined_diff_patch(&captured_diff_snapshot(files).files)
        {
            let sender = self.sender.clone();
            actions = actions.child(clipboard_button(
                "restore-copy-diff",
                "Copy diff",
                palette,
                move |cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(combined.clone()));
                    let _ = sender.try_send(super::Action::Files(Action::SetCopyStatus(Some(
                        "Copied diff.".to_owned(),
                    ))));
                },
            ));
        }
        let back_sender = self.sender.clone();
        actions = actions.child(small_button(
            "restore-back-to-changes",
            "Back to changes",
            palette,
            move || {
                let _ = back_sender.try_send(super::Action::Files(Action::SelectScreen(Some(
                    Screen::CompareRevisions,
                ))));
            },
        ));
        panel = panel.child(actions);

        let Some(owner) = crate::companion::Owner::current(&self.state)
            .filter(|owner| self.state.chat.selected_session.as_ref() == Some(&owner.session))
        else {
            return panel.child(note(
                "Select a connected Session to restore changes.",
                palette,
            ));
        };
        if let Some(staged_id) = &staged {
            let commit_id = staged_id.clone();
            let clear_id = staged_id.clone();
            let sender_review = self.sender.clone();
            let sender_cancel = self.sender.clone();
            let sender_commit = self.sender.clone();
            let sender_clear = self.sender.clone();
            let enabled = known && !running && !busy;
            let mut card = div()
                .id("restore-staged-card")
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(10.))
                .rounded(px(tokens::RADIUS_CARD))
                .bg(rgb(palette.recess))
                .border_1()
                .border_color(rgb(palette.warning_graphic))
                .child(note(
                    &format!("Staged restore boundary · {staged_id}"),
                    palette,
                ));
            let confirm_key = crate::companion::Owner::current(&self.state)
                .map(|owner| (owner, staged_id.clone()));
            if confirm_key.is_some() && self.files_panel.restore_confirming == confirm_key {
                let staged_files = state
                    .staged
                    .as_ref()
                    .filter(|(id, _)| id == staged_id)
                    .map(|(_, read)| read);
                let listed = matches!(staged_files, Some(Read::Ready(_)));
                card = card
                    .child(
                        div()
                            .id("restore-confirm-title")
                            .role(Role::Alert)
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.danger_ink))
                            .aria_label(crate::gpui_view::said("Restore these files?"))
                            .child("Restore these files?"),
                    )
                    .child(note(
                        "The files have already been restored. Committing removes the later conversation history and cannot be undone here.",
                        palette,
                    ))
                    .child(match staged_files {
                        Some(Read::Ready(restore)) => {
                            let mut list = div().flex().flex_col().gap(px(2.));
                            if restore.restored.is_empty() {
                                list = list.child(note("No files were restored.", palette));
                            }
                            for path in &restore.restored {
                                list = list.child(note(
                                    &format!("Restored: {}", view::safe_text(path)),
                                    palette,
                                ));
                            }
                            for (path, reason) in &restore.skipped {
                                list = list.child(note(
                                    &format!(
                                        "Not restored: {} ({})",
                                        view::safe_text(path),
                                        view::safe_text(reason)
                                    ),
                                    palette,
                                ));
                            }
                            list
                        }
                        Some(Read::Failed(error)) => {
                            div().child(note(&view::safe_text(error), palette))
                        }
                        _ => div().child(note("Reading the restored files…", palette)),
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(small_button(
                                "restore-cancel",
                                "Cancel",
                                palette,
                                move || {
                                    let _ = sender_cancel.try_send(super::Action::Files(
                                        Action::SetRestoreConfirming(None),
                                    ));
                                },
                            ))
                            .child(danger_button(
                                "restore-commit",
                                "Commit restore",
                                enabled && listed,
                                palette,
                                move || {
                                    let _ = sender_commit.try_send(super::Action::Files(
                                        Action::CommitRevert(commit_id.clone()),
                                    ));
                                },
                            )),
                    );
            } else {
                card = card.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(danger_button(
                            "restore-review",
                            "Review restore",
                            enabled,
                            palette,
                            move || {
                                let _ = sender_review.try_send(super::Action::Files(
                                    Action::SetRestoreConfirming(confirm_key.clone()),
                                ));
                            },
                        ))
                        .child(gated_button(
                            "restore-clear",
                            "Redo / clear restore",
                            enabled,
                            palette,
                            move || {
                                let _ = sender_clear.try_send(super::Action::Files(
                                    Action::ClearRevert(owner.clone(), clear_id.clone()),
                                ));
                            },
                        )),
                );
            }
            panel = panel.child(card);
        } else if let Some(boundary_id) = &selected_boundary {
            let mut picker = div().flex().flex_col().gap(px(4.));
            for (index, (id, summary)) in boundaries.iter().enumerate() {
                let selected = id == boundary_id;
                let pick = id.clone();
                let sender = self.sender.clone();
                let title = summary.clone();
                picker = picker.child(
                    div()
                        .id(("restore-boundary", index))
                        .role(Role::Button)
                        .aria_label(title.clone())
                        .aria_selected(selected)
                        .cursor_pointer()
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(tokens::RADIUS_DETAIL))
                        .bg(rgb(if selected {
                            palette.selected
                        } else {
                            palette.recess
                        }))
                        .border_1()
                        .border_color(rgb(if selected {
                            palette.accent_line
                        } else {
                            palette.divider
                        }))
                        .text_xs()
                        .text_color(rgb(palette.ink))
                        .on_click(move |_, _, _| {
                            let _ = sender.try_send(super::Action::Files(Action::SelectBoundary(
                                pick.clone(),
                            )));
                        })
                        .child(title),
                );
            }
            let stage_id = boundary_id.clone();
            let sender_stage = self.sender.clone();
            panel = panel.child(picker).child(gated_button(
                "restore-stage",
                "Undo files from this turn",
                known
                    && !running
                    && !busy
                    && matches!(view::visible(&self.state.chat.revert, revision), Some(None)),
                palette,
                move || {
                    let _ = sender_stage.try_send(super::Action::Files(Action::StageRevert(
                        owner.clone(),
                        stage_id.clone(),
                    )));
                },
            ));
        } else {
            panel = panel.child(note(
                "No real turn boundary is available to restore.",
                palette,
            ));
        }

        panel = panel.child(note("Session changes are shown for context. Undo restores files from the chosen turn onward, including later turns.",palette));
        match affected {
            Some(files) if !files.is_empty() => {
                let mut list = div().flex().flex_col().gap(px(6.));
                for (index, file) in files.iter().enumerate() {
                    let mut card = div()
                        .flex()
                        .flex_col()
                        .rounded(px(tokens::RADIUS_DETAIL))
                        .bg(rgb(palette.recess))
                        .border_1()
                        .border_color(rgb(palette.divider))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .px(px(8.))
                                .py(px(5.))
                                .font_family(MONO)
                                .text_xs()
                                .text_color(rgb(palette.ink))
                                .child(restore_file_path(&file.path))
                                .child(crate::gpui_view::says(
                                    div().flex_none().text_color(rgb(palette.secondary_ink)),
                                    gpui::Role::Label,
                                    format!("+{} −{}", file.additions, file.deletions),
                                )),
                        );
                    if !file.patch.trim().is_empty() {
                        card = card.child(render_patch_preview(
                            ("restore-patch-scroll", index),
                            &file.patch,
                            false,
                            palette,
                        ));
                    }
                    list = list.child(card);
                }
                panel = panel.child(list);
            }
            Some(_) => {
                panel = panel.child(note(
                    "No captured files reported for this Session.",
                    palette,
                ));
            }
            None => {
                panel = panel.child(note(
                    &captured_files_missing(&self.state.chat.files),
                    palette,
                ));
            }
        }

        if let Some(status) = &self.files_panel.copy_status {
            panel = panel.child(note(status, palette));
        }
        if let Some(status) = &state.restore_status {
            panel = panel.child(note(status, palette));
        }
        if let Some(error) = &state.restore_error {
            panel = panel.child(div().id("files-restore-error").child(alert(error, palette)));
        }
        panel
    }

    fn render_artifact_status(&self, palette: ShellPalette) -> gpui::Stateful<Div> {
        let mut panel = div()
            .id("screen-99-artifact-viewer")
            .scene_probe("inline-artifact-viewer")
            .flex()
            .flex_col()
            .gap(px(8.));
        match self.state.chat.artifact.as_ref().filter(|viewer| {
            self.state.connection.revision() == Some(viewer.revision)
                && self.state.chat.selected_session.as_ref() == Some(&viewer.session_id)
        }) {
            Some(viewer) => {
                let mut actions = div().flex().flex_wrap().items_center().gap(px(6.));
                let can_back = matches!(
                    &viewer.content,
                    ViewerContent::Folder {
                        subpath, selected, ..
                    } if selected.is_some() || !subpath.is_empty()
                );
                if can_back {
                    let sender = self.sender.clone();
                    actions = actions.child(small_button(
                        "artifact-panel-back",
                        "Back",
                        palette,
                        move || {
                            let _ = sender.try_send(super::Action::Intent(Intent::Artifact(
                                artifact::Command::StepBack,
                            )));
                        },
                    ));
                }
                if let ViewerContent::Folder {
                    report_entry: Some(report_entry),
                    selected: None,
                    ..
                } = &viewer.content
                {
                    let report = report_entry.clone();
                    let session_id = viewer.session_id.clone();
                    let revision = viewer.revision;
                    let sender = self.sender.clone();
                    actions = actions.child(small_button(
                        "artifact-panel-report",
                        "Open report",
                        palette,
                        move || {
                            let _ = sender.try_send(super::Action::Intent(Intent::Artifact(
                                artifact::Command::OpenReport {
                                    revision,
                                    session_id: session_id.clone(),
                                    report_entry: report.clone(),
                                },
                            )));
                        },
                    ));
                }
                if let Some(source) = viewer.media_source() {
                    let sender = self.sender.clone();
                    actions = actions.child(small_button(
                        "artifact-panel-play",
                        "Play media",
                        palette,
                        move || {
                            let _ = sender.try_send(super::Action::Intent(Intent::Artifact(
                                artifact::Command::Play(source.clone()),
                            )));
                        },
                    ));
                }
                if let Some(target) = viewer.active_save_target() {
                    let session_id = viewer.session_id.clone();
                    let revision = viewer.revision;
                    let sender = self.sender.clone();
                    actions = actions.child(small_button(
                        "artifact-panel-save",
                        "Save original",
                        palette,
                        move || {
                            let _ = sender.try_send(super::Action::Intent(Intent::Artifact(
                                artifact::Command::PromptSaveOriginal {
                                    revision,
                                    session_id: session_id.clone(),
                                    target: target.clone(),
                                },
                            )));
                        },
                    ));
                }
                let close_sender = self.sender.clone();
                actions = actions.child(small_button(
                    "artifact-panel-close",
                    "Close artifact",
                    palette,
                    move || {
                        let _ = close_sender.try_send(super::Action::Intent(Intent::Artifact(
                            artifact::Command::Close,
                        )));
                    },
                ));

                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(tokens::RADIUS_CARD))
                    .bg(rgb(palette.recess))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child(view::safe_text(&viewer.title)),
                            )
                            .child(note(
                                &format!(
                                    "Task artifact · {}",
                                    view::safe_text(viewer.display_target())
                                ),
                                palette,
                            )),
                    )
                    .child(actions);

                match &viewer.content {
                    ViewerContent::Loading => {
                        card = card.child(note("Loading task artifact…", palette));
                    }
                    ViewerContent::Error(error) => {
                        card = card.child(alert(&error.message, palette));
                    }
                    ViewerContent::File(file) => {
                        card = card.child(note(
                            &format!("{} · {} B", view::safe_text(&file.mime), file.size),
                            palette,
                        ));
                    }
                    ViewerContent::Folder {
                        subpath,
                        entries,
                        kind_filter,
                        query,
                        selected,
                        ..
                    } => {
                        let mut filter_bar = div()
                            .id("files-artifact-filters")
                            .role(Role::TabList)
                            .aria_label("Artifact filters")
                            .flex()
                            .flex_wrap()
                            .gap(px(4.));
                        for (kind_key, label) in ARTIFACT_FILTER_KINDS {
                            let active = kind_filter == kind_key;
                            let owned_kind = kind_key.to_owned();
                            let owned_subpath = subpath.clone();
                            let owned_query = query.clone();
                            let session_id = viewer.session_id.clone();
                            let revision = viewer.revision;
                            let sender = self.sender.clone();
                            filter_bar = filter_bar.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "files-artifact-filter-{}",
                                        if kind_key.is_empty() { "all" } else { kind_key }
                                    )))
                                    .role(Role::Tab)
                                    .aria_label(label)
                                    .aria_selected(active)
                                    .cursor_pointer()
                                    .px(px(7.))
                                    .py(px(3.))
                                    .rounded(px(tokens::RADIUS_DETAIL))
                                    .bg(rgb(if active {
                                        palette.selected
                                    } else {
                                        palette.sheet
                                    }))
                                    .border_1()
                                    .border_color(rgb(if active {
                                        palette.accent_line
                                    } else {
                                        palette.divider
                                    }))
                                    .text_xs()
                                    .text_color(rgb(if active {
                                        palette.ink
                                    } else {
                                        palette.secondary_ink
                                    }))
                                    .on_click(move |_, _, _| {
                                        let _ = sender.try_send(super::Action::Intent(
                                            Intent::Artifact(artifact::Command::Browse {
                                                revision,
                                                session_id: session_id.clone(),
                                                subpath: owned_subpath.clone(),
                                                kind_filter: owned_kind.clone(),
                                                query: owned_query.clone(),
                                            }),
                                        ));
                                    })
                                    .child(label),
                            );
                        }
                        card = card.child(filter_bar);
                        if !subpath.is_empty() {
                            card = card.child(note(&format!("Folder · {subpath}"), palette));
                        }
                        if entries.is_empty() {
                            card = card.child(note("No matching artifact entries.", palette));
                        } else {
                            let mut list = div().flex().flex_col().gap(px(3.));
                            for (index, entry) in entries.iter().enumerate() {
                                let is_selected =
                                    selected.as_ref().is_some_and(|item| match item {
                                        SelectedFileState::Loading { entry: current }
                                        | SelectedFileState::Error { entry: current, .. } => {
                                            current.path == entry.path
                                        }
                                        SelectedFileState::Ready(file) => {
                                            file.rel_path == entry.path
                                        }
                                    });
                                let owned_entry = entry.clone();
                                let session_id = viewer.session_id.clone();
                                let revision = viewer.revision;
                                let sender = self.sender.clone();
                                let name = view::safe_text(&entry.name);
                                list = list.child(
                                    div()
                                        .id(("files-artifact-entry", index))
                                        .role(Role::Button)
                                        .aria_label(format!("{name}, {}", entry.kind))
                                        .aria_selected(is_selected)
                                        .cursor_pointer()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.))
                                        .px(px(8.))
                                        .py(px(5.))
                                        .rounded(px(tokens::RADIUS_DETAIL))
                                        .bg(rgb(if is_selected {
                                            palette.selected
                                        } else {
                                            palette.sheet
                                        }))
                                        .border_1()
                                        .border_color(rgb(if is_selected {
                                            palette.accent_line
                                        } else {
                                            palette.divider
                                        }))
                                        .on_click(move |_, _, _| {
                                            let _ = sender.try_send(super::Action::Intent(
                                                Intent::Artifact(artifact::Command::SelectEntry {
                                                    revision,
                                                    session_id: session_id.clone(),
                                                    entry: owned_entry.clone(),
                                                }),
                                            ));
                                        })
                                        .child(
                                            div()
                                                .min_w_0()
                                                .font_family(MONO)
                                                .text_xs()
                                                .text_color(rgb(palette.ink))
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_xs()
                                                .text_color(rgb(palette.tertiary_ink))
                                                .child(entry.kind.clone()),
                                        ),
                                );
                            }
                            card = card.child(list);
                        }
                    }
                }
                panel = panel.child(card);
            }
            None => {
                let revision = self.state.connection.revision();
                let session_id = self.state.chat.selected_session.clone();
                let directory = self
                    .state
                    .chat
                    .session
                    .as_ref()
                    .and_then(|row| row.directory.as_deref());
                let links = view::visible(&self.state.chat.transcript, revision)
                    .map(|messages| files::managed_artifact_links(messages, directory))
                    .unwrap_or_default();
                if links.is_empty() {
                    panel = panel.child(note(
                        "No task artifact is open in this Session. Open an artifact link from the transcript to browse its folder.",
                        palette,
                    ));
                } else {
                    panel = panel.child(note(
                        "Managed task artifacts reported in this Session:",
                        palette,
                    ));
                    let mut list = div().flex().flex_col().gap(px(4.));
                    for (index, path) in links.into_iter().enumerate() {
                        let safe_path = view::safe_text(&path);
                        let sender = self.sender.clone();
                        let open_session = session_id.clone();
                        let enabled = revision.is_some() && open_session.is_some();
                        let label = format!("Open artifact {safe_path}");
                        let mut row = div()
                            .id(("files-artifact-link", index))
                            .role(Role::Button)
                            .aria_label(if enabled {
                                label
                            } else {
                                format!("{label}, unavailable")
                            })
                            .px(px(8.))
                            .py(px(5.))
                            .rounded(px(tokens::RADIUS_DETAIL))
                            .bg(rgb(palette.recess))
                            .border_1()
                            .border_color(rgb(palette.divider))
                            .font_family(MONO)
                            .text_xs()
                            .text_color(rgb(if enabled {
                                palette.ink
                            } else {
                                palette.tertiary_ink
                            }))
                            .child(safe_path);
                        if enabled && let (Some(rev), Some(sid)) = (revision, open_session) {
                            row = row.cursor_pointer().on_click(move |_, _, _| {
                                let _ = sender.try_send(super::Action::Intent(Intent::Artifact(
                                    artifact::Command::Open {
                                        revision: rev,
                                        session_id: sid.clone(),
                                        path: path.clone(),
                                    },
                                )));
                            });
                        }
                        list = list.child(row);
                    }
                    panel = panel.child(list);
                }
            }
        }
        let browse_sender = self.sender.clone();
        panel.child(small_button(
            "artifact-open-files",
            "Open workspace files",
            palette,
            move || {
                let _ = browse_sender.try_send(super::Action::Files(Action::SelectScreen(Some(
                    Screen::WorkspaceFiles,
                ))));
            },
        ))
    }

    fn render_mcp_app(&self, palette: ShellPalette) -> gpui::Stateful<Div> {
        let revision = self.state.connection.revision();
        let session_id = self.state.chat.selected_session.as_deref().unwrap_or("");
        let targets = view::visible(&self.state.chat.transcript, revision)
            .map(|messages| files::completed_mcp_targets(session_id, messages))
            .unwrap_or_default();
        let mut panel = div()
            .id("screen-100-mcp-app")
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(note("MCP app · Completed tool result", palette));
        if targets.is_empty() {
            return panel
                .child(note(
                    "No completed MCP tool result is reported for this Session.",
                    palette,
                ))
                .child(small_button(
                    "mcp-open-files",
                    "Open workspace files",
                    palette,
                    {
                        let sender = self.sender.clone();
                        move || {
                            let _ = sender.try_send(super::Action::Files(Action::SelectScreen(
                                Some(Screen::WorkspaceFiles),
                            )));
                        }
                    },
                ));
        }
        let scoped = current_files(&self.state).filter(|state| {
            state
                .mcp_target
                .as_ref()
                .is_some_and(|target| targets.contains(target))
        });
        let mut target_list = div().flex().flex_col().gap(px(4.));
        for (index, target) in targets.iter().enumerate() {
            let selected = scoped.and_then(|state| state.mcp_target.as_ref()) == Some(target);
            let picked = target.clone();
            let sender = self.sender.clone();
            let label = format!(
                "{} · {} ({})",
                view::safe_text(&target.tool_name),
                target.call_id,
                target.message_id
            );
            target_list = target_list.child(
                div()
                    .id(("mcp-app-target", index))
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .aria_selected(selected)
                    .cursor_pointer()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(tokens::RADIUS_DETAIL))
                    .bg(rgb(if selected {
                        palette.selected
                    } else {
                        palette.recess
                    }))
                    .border_1()
                    .border_color(rgb(if selected {
                        palette.accent_line
                    } else {
                        palette.divider
                    }))
                    .text_xs()
                    .text_color(rgb(palette.ink))
                    .on_click(move |_, _, _| {
                        let _ = sender.try_send(super::Action::Files(Action::SelectMcpTarget(
                            picked.clone(),
                        )));
                    })
                    .child(label),
            );
        }
        panel = panel.child(target_list);

        if let Some(target) = scoped.and_then(|state| state.mcp_target.as_ref()) {
            panel = panel.child(
                div()
                    .debug_selector(|| "mcp-app-title".into())
                    .text_color(rgb(palette.ink))
                    .child(view::safe_text(&target.tool_name)),
            );
        }

        let mode_sender = self.sender.clone();
        let mode_bar = render_mcp_mode_tabs(
            self.files_panel.mcp_mode,
            palette,
            Rc::new(move |mode| {
                let _ = mode_sender.try_send(super::Action::Files(Action::SetMcpMode(mode)));
            }),
        );
        panel = panel.child(mode_bar);

        if let Some(status) = &self.files_panel.copy_status {
            panel = panel.child(note(status, palette));
        }

        let Some(state) = scoped else {
            return panel.child(note("Select a completed tool result to inspect.", palette));
        };
        match &state.mcp_view {
            Read::Loading => panel = panel.child(note("Loading scoped MCP app view…", palette)),
            Read::Failed(error) => panel = panel.child(alert(error, palette)),
            Read::Unavailable => {
                panel = panel.child(note(
                    "Select a completed MCP tool result to inspect.",
                    palette,
                ));
            }
            Read::Ready(None) => {
                panel = panel.child(note(
                    "This completed tool result has no MCP app view.",
                    palette,
                ));
            }
            Read::Ready(Some(app)) => {
                let perms = [
                    app.permissions.camera.then_some("camera"),
                    app.permissions.microphone.then_some("microphone"),
                    app.permissions.geolocation.then_some("geolocation"),
                    app.permissions.clipboard_write.then_some("clipboard-write"),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
                let perms_label = if perms.is_empty() {
                    "none".to_owned()
                } else {
                    perms.join(", ")
                };
                let mut csp_parts = Vec::new();
                if !app.csp.connect_domains.is_empty() {
                    csp_parts.push(format!("connect: {}", app.csp.connect_domains.join(", ")));
                }
                if !app.csp.resource_domains.is_empty() {
                    csp_parts.push(format!("resource: {}", app.csp.resource_domains.join(", ")));
                }
                if !app.csp.frame_domains.is_empty() {
                    csp_parts.push(format!("frame: {}", app.csp.frame_domains.join(", ")));
                }
                if !app.csp.base_uri_domains.is_empty() {
                    csp_parts.push(format!("base-uri: {}", app.csp.base_uri_domains.join(", ")));
                }
                let mut card = div()
                    .id("mcp-app-isolated-card")
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(10.))
                    .rounded(px(tokens::RADIUS_CARD))
                    .bg(rgb(palette.recess))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .child(note(
                        &format!(
                            "{} · {} · permissions: {perms_label}",
                            app.origin.label(),
                            view::safe_text(&app.resource_uri)
                        ),
                        palette,
                    ));
                if !csp_parts.is_empty() {
                    card = card.child(note(&format!("CSP · {}", csp_parts.join(" · ")), palette));
                }
                let mut footer = div().flex().flex_wrap().items_center().gap(px(6.));
                match self.files_panel.mcp_mode {
                    McpAppMode::Interactive => {
                        card = card.child(note(
                            "Isolated read-only view: untrusted HTML/scripts are not executed inside the native GPUI window.",
                            palette,
                        ));
                        card = card
                            .child(super::result_tiles::result_tiles(&app.output_text, palette));
                        let html_copy = app.html.clone();
                        let sender_copy = self.sender.clone();
                        footer = footer.child(clipboard_button(
                            "mcp-copy-html",
                            "Copy HTML",
                            palette,
                            move |cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(html_copy.clone()));
                                let _ = sender_copy.try_send(super::Action::Files(
                                    Action::SetCopyStatus(Some("Copied HTML.".to_owned())),
                                ));
                            },
                        ));
                    }
                    McpAppMode::Text => {
                        let text_summary = format!(
                            "Tool: {}\nInput: {}\nOutput: {}",
                            app.tool,
                            if app.input_text.is_empty() {
                                "none"
                            } else {
                                &app.input_text
                            },
                            if app.output_text.is_empty() {
                                "none"
                            } else {
                                &app.output_text
                            }
                        );
                        card = card.child(code_box("mcp-app-text", text_summary.clone(), palette));
                        let sender_copy = self.sender.clone();
                        footer = footer.child(clipboard_button(
                            "mcp-copy-output",
                            "Copy output",
                            palette,
                            move |cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    text_summary.clone(),
                                ));
                                let _ = sender_copy.try_send(super::Action::Files(
                                    Action::SetCopyStatus(Some("Copied output.".to_owned())),
                                ));
                            },
                        ));
                    }
                }
                let tool_source = state.mcp_target.as_ref().map(|target| {
                    let source_ref = files::mcp_reference_text(target);
                    let sender_ref = self.sender.clone();
                    div().flex().flex_col().w_full().child(clipboard_button(
                        "mcp-tool-source",
                        "Tool source",
                        palette,
                        move |cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(source_ref.clone()));
                            let _ =
                                sender_ref.try_send(super::Action::Files(Action::SetCopyStatus(
                                    Some("Copied tool source reference.".to_owned()),
                                )));
                        },
                    ))
                });
                panel = panel.child(card).child(footer).children(tool_source);
            }
        }
        panel
    }
}

fn captured_diff_snapshot(files: &[crate::workspace::FileChange]) -> DiffSnapshot {
    DiffSnapshot {
        mode: RevisionMode::Captured,
        branch_current: None,
        branch_default: None,
        origin: files::DataOrigin::CapturedTurn,
        files: files
            .iter()
            .map(|file| DiffFile {
                path: file.path.clone(),
                status: None,
                additions: Some(file.additions),
                deletions: Some(file.deletions),
                patch: (!file.patch.is_empty()).then(|| file.patch.clone()),
                origin: files::DataOrigin::CapturedTurn,
            })
            .collect(),
    }
}

fn render_screen_tabs(
    active: Screen,
    palette: ShellPalette,
    on_select: Rc<dyn Fn(Screen)>,
) -> gpui::Stateful<Div> {
    let mut tabs = div()
        .id("files-screen-tabs")
        .role(Role::TabList)
        .aria_label("Files and results")
        .flex()
        .flex_wrap()
        .gap(px(4.))
        .p(px(4.))
        .rounded(px(tokens::RADIUS_CONTROL))
        .bg(rgb(palette.recess))
        .border_1()
        .border_color(rgb(palette.divider));
    for screen in Screen::ALL {
        let selected = screen == active;
        let selector = format!("files-screen-tab-{}", screen.id());
        let on_select = on_select.clone();
        tabs = tabs.child(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .role(Role::Tab)
                .aria_label(screen.label())
                .aria_selected(selected)
                .cursor_pointer()
                .px(px(8.))
                .py(px(4.))
                .rounded(px(tokens::RADIUS_DETAIL))
                .bg(rgb(if selected {
                    palette.sheet
                } else {
                    palette.recess
                }))
                .border_1()
                .border_color(rgb(if selected {
                    palette.accent_line
                } else {
                    palette.recess
                }))
                .text_xs()
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(rgb(if selected {
                    palette.ink
                } else {
                    palette.secondary_ink
                }))
                .on_click(move |_, _, _| on_select(screen))
                .child(screen.label()),
        );
    }
    tabs
}

fn render_mode_tabs(
    active: RevisionMode,
    palette: ShellPalette,
    on_select: Rc<dyn Fn(RevisionMode)>,
) -> gpui::Stateful<Div> {
    let mut bar = div()
        .id("compare-mode-tabs")
        .role(Role::TabList)
        .aria_label("Revision source")
        .flex()
        .flex_row()
        .gap(px(4.));
    for candidate in RevisionMode::ALL {
        let selected = candidate == active;
        let selector = format!("compare-mode-{}", candidate.label());
        let on_select = on_select.clone();
        bar = bar.child(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .role(Role::Tab)
                .aria_label(candidate.label())
                .aria_selected(selected)
                .cursor_pointer()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(tokens::RADIUS_DETAIL))
                .bg(rgb(if selected {
                    palette.selected
                } else {
                    palette.recess
                }))
                .border_1()
                .border_color(rgb(if selected {
                    palette.accent_line
                } else {
                    palette.divider
                }))
                .text_xs()
                .text_color(rgb(if selected {
                    palette.ink
                } else {
                    palette.secondary_ink
                }))
                .on_click(move |_, _, _| on_select(candidate))
                .child(candidate.label()),
        );
    }
    bar
}

fn render_layout_tabs(
    active: DiffLayout,
    palette: ShellPalette,
    on_select: Rc<dyn Fn(DiffLayout)>,
) -> gpui::Stateful<Div> {
    let mut bar = div()
        .id("compare-layout-tabs")
        .role(Role::TabList)
        .aria_label("Diff layout")
        .flex()
        .flex_row()
        .gap(px(4.));
    for candidate in [DiffLayout::Split, DiffLayout::Unified] {
        let selected = candidate == active;
        let selector = format!("compare-layout-{}", candidate.label());
        let on_select = on_select.clone();
        bar = bar.child(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .role(Role::Tab)
                .aria_label(candidate.label())
                .aria_selected(selected)
                .cursor_pointer()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(tokens::RADIUS_DETAIL))
                .bg(rgb(if selected {
                    palette.selected
                } else {
                    palette.recess
                }))
                .border_1()
                .border_color(rgb(if selected {
                    palette.accent_line
                } else {
                    palette.divider
                }))
                .text_xs()
                .text_color(rgb(if selected {
                    palette.ink
                } else {
                    palette.secondary_ink
                }))
                .on_click(move |_, _, _| on_select(candidate))
                .child(candidate.label()),
        );
    }
    bar
}

fn render_mcp_mode_tabs(
    active: McpAppMode,
    palette: ShellPalette,
    on_select: Rc<dyn Fn(McpAppMode)>,
) -> gpui::Stateful<Div> {
    let mut bar = div()
        .id("mcp-mode-tabs")
        .role(Role::TabList)
        .aria_label("MCP app view mode")
        .flex()
        .flex_row()
        .gap(px(4.));
    for mode in [McpAppMode::Interactive, McpAppMode::Text] {
        let selected = mode == active;
        let selector = format!("mcp-mode-{}", mode.label());
        let on_select = on_select.clone();
        bar = bar.child(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .role(Role::Tab)
                .aria_label(mode.label())
                .aria_selected(selected)
                .cursor_pointer()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(tokens::RADIUS_DETAIL))
                .bg(rgb(if selected {
                    palette.selected
                } else {
                    palette.recess
                }))
                .border_1()
                .border_color(rgb(if selected {
                    palette.accent_line
                } else {
                    palette.divider
                }))
                .text_xs()
                .text_color(rgb(if selected {
                    palette.ink
                } else {
                    palette.secondary_ink
                }))
                .on_click(move |_, _, _| on_select(mode))
                .child(mode.label()),
        );
    }
    bar
}

const TURN_TITLE: usize = 40;

fn restore_turn_title(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty());
    match line {
        None => "Turn without text".into(),
        Some(line) if line.chars().count() <= TURN_TITLE => line.into(),
        Some(line) => format!(
            "{}…",
            line.chars().take(TURN_TITLE).collect::<String>().trim_end()
        ),
    }
}

fn captured_files_missing<T>(read: &crate::ui::Read<T>) -> String {
    match read {
        crate::ui::Read::Loading => "Reading the captured files…".into(),
        crate::ui::Read::Failed(error) => {
            format!(
                "Captured files could not be read: {}",
                view::safe_text(error)
            )
        }
        _ => "Captured file list unavailable.".into(),
    }
}

fn render_patch_preview(
    id: (&'static str, usize),
    patch_text: &str,
    split: bool,
    palette: ShellPalette,
) -> gpui::Stateful<Div> {
    let mut container = div()
        .id(id)
        .role(Role::Label)
        .aria_label(crate::gpui_view::said(patch_text.to_owned()))
        .w_full()
        .min_w_0()
        .overflow_x_scroll();
    if let Some(parsed) = patch::parse(patch_text) {
        let rows = if split { parsed.split } else { parsed.unified };
        let mut diff_box = div()
            .flex()
            .flex_col()
            .font_family(MONO)
            .text_size(px(12.))
            .child(super::companion::diff_heading(split, true, palette));
        for line in rows {
            diff_box = diff_box.child(super::companion::diff_row(line, split, true, palette));
        }
        container = container.child(diff_box);
    } else {
        container = container.child(
            div()
                .p(px(8.))
                .font_family(MONO)
                .text_xs()
                .text_color(rgb(palette.ink))
                .child(patch_text.to_owned()),
        );
    }
    container
}

fn code_box(id: &'static str, text: String, palette: ShellPalette) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(Role::Label)
        .aria_label(crate::gpui_view::said(text.clone()))
        .w_full()
        .min_w_0()
        .overflow_x_scroll()
        .px(px(10.))
        .py(px(8.))
        .rounded(px(CODE_RADIUS))
        .bg(rgb(palette.recess))
        .border_1()
        .border_color(rgb(palette.divider))
        .font_family(MONO)
        .text_xs()
        .text_color(rgb(palette.ink))
        .child(text)
}

fn restore_file_path(path: &str) -> gpui::Stateful<Div> {
    crate::gpui_view::says(div(), gpui::Role::Label, view::safe_text(path))
}

fn note(text: &str, palette: ShellPalette) -> Div {
    div()
        .text_xs()
        .text_color(rgb(palette.secondary_ink))
        .child(crate::gpui_view::spoken(
            Role::Label,
            text.to_owned(),
            text.to_owned(),
        ))
}

fn alert(text: &str, palette: ShellPalette) -> gpui::Stateful<Div> {
    div()
        .id("files-alert")
        .role(Role::Alert)
        .text_xs()
        .text_color(rgb(palette.danger_ink))
        .aria_label(crate::gpui_view::said(text.to_owned()))
        .child(text.to_owned())
}

fn small_button(
    id: &'static str,
    label: &'static str,
    palette: ShellPalette,
    on_click: impl Fn() + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(label)
        .cursor_pointer()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(tokens::RADIUS_DETAIL))
        .bg(rgb(palette.sheet))
        .border_1()
        .border_color(rgb(palette.divider))
        .text_xs()
        .text_color(rgb(palette.ink))
        .on_click(move |_, _, _| on_click())
        .child(label)
}

fn clipboard_button(
    id: &'static str,
    label: &'static str,
    palette: ShellPalette,
    on_click: impl Fn(&mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(label)
        .cursor_pointer()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(tokens::RADIUS_DETAIL))
        .bg(rgb(palette.sheet))
        .border_1()
        .border_color(rgb(palette.divider))
        .text_xs()
        .text_color(rgb(palette.ink))
        .on_click(move |_, _, cx| on_click(cx))
        .child(label)
}

fn gated_button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    palette: ShellPalette,
    on_click: impl Fn() + 'static,
) -> gpui::Stateful<Div> {
    let mut button = div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(if enabled {
            label.to_owned()
        } else {
            format!("{label}, unavailable")
        })
        .px(px(8.))
        .py(px(4.))
        .rounded(px(tokens::RADIUS_DETAIL))
        .bg(rgb(palette.sheet))
        .border_1()
        .border_color(rgb(palette.divider))
        .text_xs()
        .text_color(rgb(if enabled {
            palette.ink
        } else {
            palette.tertiary_ink
        }))
        .child(label);
    if enabled {
        button = button.cursor_pointer().on_click(move |_, _, _| on_click());
    }
    button
}

fn danger_button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    palette: ShellPalette,
    on_click: impl Fn() + 'static,
) -> gpui::Stateful<Div> {
    let mut button = div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(if enabled {
            label.to_owned()
        } else {
            format!("{label}, unavailable")
        })
        .px(px(8.))
        .py(px(4.))
        .rounded(px(tokens::RADIUS_DETAIL))
        .bg(rgb(palette.sheet))
        .border_1()
        .border_color(rgb(if enabled {
            palette.danger_ink
        } else {
            palette.divider
        }))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(if enabled {
            palette.danger_ink
        } else {
            palette.tertiary_ink
        }))
        .child(label);
    if enabled {
        button = button.cursor_pointer().on_click(move |_, _, _| on_click());
    }
    button
}

#[cfg(test)]
mod restore_row_tests {
    use super::*;

    #[test]
    fn a_turn_row_is_a_short_line_of_what_was_asked() {
        assert_eq!(restore_turn_title("Add the changelog"), "Add the changelog");
        assert_eq!(restore_turn_title("\n  Fix it \nmore"), "Fix it");
        assert_eq!(restore_turn_title("  "), "Turn without text");
        let long = restore_turn_title(&"word ".repeat(40));
        assert!(long.ends_with('…') && long.chars().count() <= 41, "{long}");
    }

    #[test]
    fn a_missing_file_list_says_why() {
        use crate::ui::Read;
        assert_eq!(
            captured_files_missing::<()>(&Read::Loading),
            "Reading the captured files…"
        );
        assert!(
            captured_files_missing::<()>(&Read::Failed("Session changes read timed out.".into()))
                .ends_with("timed out.")
        );
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::presentation::shell_palette;

    #[test]
    fn files_scope_rejects_prior_session_revision_and_missing_selection() {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "v5".into(),
            pid: 1,
        };
        state.chat.selected_session = Some("ses_active".into());
        state.files.reset_for_scope(4, "ses_other");
        assert!(current_files(&state).is_none());
        state.files.reset_for_scope(3, "ses_active");
        assert!(current_files(&state).is_none());
        state.files.reset_for_scope(4, "ses_active");
        assert!(current_files(&state).is_some());
        state.chat.selected_session = None;
        assert!(current_files(&state).is_none());
    }

    #[test]
    fn files_review_is_local_to_the_exact_turn_patch_and_owner_with_single_undo() {
        let mut panel = Panel::default();
        let mut data = crate::captured_origin::CapturedOrigins {
            owner: crate::companion::Owner {
                revision: 7,
                generation: 3,
                session: "ses_a".into(),
            },
            groups: vec![crate::captured_origin::Group {
                message: "msg_1".into(),
                path: "src/main.rs".into(),
                status: "modified".into(),
                additions: 1,
                deletions: 1,
                files: vec![crate::captured_origin::File {
                    path: "src/main.rs".into(),
                    patch: Some("@@ -1 +1 @@\n-a\n+b".into()),
                }],
            }],
            partial: false,
        };
        let key = ReviewKey::new(&data.owner, &data.groups[0]);
        assert!(panel.decide(&data, &key, Some(Mark::Reviewed)));
        assert!(!panel.decide(&data, &key, Some(Mark::NeedsWork)));
        assert!(panel.decide(&data, &key, None));
        assert!(!panel.decide(&data, &key, None));
        assert!(panel.decide(&data, &key, Some(Mark::NeedsWork)));
        data.groups[0].message = "msg_2".into();
        assert!(!panel.decide(&data, &key, None));
        data.groups[0].message = "msg_1".into();
        data.groups[0].files[0].patch = Some("replacement".into());
        assert!(!panel.decide(&data, &key, None));
        panel.reconcile(Some(&data));
        assert!(panel.marks.is_empty());
        data.groups[0].files[0].patch = Some("@@ -1 +1 @@\n-a\n+b".into());
        data.owner.generation += 1;
        assert!(!panel.decide(&data, &key, Some(Mark::Reviewed)));
    }

    #[test]
    fn jump_commands_never_mutate_for_any_files_screen() {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "test".into(),
            pid: 1,
        };
        for screen in Screen::ALL {
            let commands = jump_commands(screen, 7, "ses_owner", &state);
            assert!(
                commands.iter().all(|cmd| !cmd.is_mutation()),
                "screen {:?} emitted a mutation on jump: {commands:?}",
                screen
            );
        }
        assert!(jump_commands(Screen::RestoreChanges, 7, "ses_owner", &state).is_empty());
        assert!(jump_commands(Screen::ArtifactViewer, 7, "ses_owner", &state).is_empty());
    }

    #[test]
    fn jump_commands_skip_when_session_is_empty() {
        let state = ui::State::default();
        for screen in Screen::ALL {
            assert!(jump_commands(screen, 1, "", &state).is_empty());
        }
    }

    #[gpui::test]
    fn screen_tabs_route_clicks_across_all_five_screens(cx: &mut gpui::TestAppContext) {
        struct Tabs {
            active: Screen,
            picked: Rc<RefCell<Vec<Screen>>>,
        }
        impl gpui::Render for Tabs {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let picked = self.picked.clone();
                render_screen_tabs(
                    self.active,
                    shell_palette("light", false),
                    Rc::new(move |screen| picked.borrow_mut().push(screen)),
                )
            }
        }
        let picked = Rc::new(RefCell::new(Vec::new()));
        let observed = picked.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Tabs {
            active: Screen::WorkspaceFiles,
            picked: observed,
        });
        for selector in [
            "files-screen-tab-96",
            "files-screen-tab-97",
            "files-screen-tab-98",
            "files-screen-tab-99",
            "files-screen-tab-100",
        ] {
            let bounds = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(bounds.center(), Default::default());
        }
        assert_eq!(*picked.borrow(), Screen::ALL);
    }

    #[gpui::test]
    fn compare_and_mcp_segmented_controls_route_clicks(cx: &mut gpui::TestAppContext) {
        struct Controls {
            modes: Rc<RefCell<Vec<RevisionMode>>>,
            layouts: Rc<RefCell<Vec<DiffLayout>>>,
            mcp: Rc<RefCell<Vec<McpAppMode>>>,
        }
        impl gpui::Render for Controls {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = shell_palette("dark", true);
                let modes = self.modes.clone();
                let layouts = self.layouts.clone();
                let mcp = self.mcp.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(render_mode_tabs(
                        RevisionMode::Captured,
                        palette,
                        Rc::new(move |mode| modes.borrow_mut().push(mode)),
                    ))
                    .child(render_layout_tabs(
                        DiffLayout::Split,
                        palette,
                        Rc::new(move |layout| layouts.borrow_mut().push(layout)),
                    ))
                    .child(render_mcp_mode_tabs(
                        McpAppMode::Interactive,
                        palette,
                        Rc::new(move |mode| mcp.borrow_mut().push(mode)),
                    ))
            }
        }
        let modes = Rc::new(RefCell::new(Vec::new()));
        let layouts = Rc::new(RefCell::new(Vec::new()));
        let mcp = Rc::new(RefCell::new(Vec::new()));
        let (m, l, a) = (modes.clone(), layouts.clone(), mcp.clone());
        let (_, cx) = cx.add_window_view(move |_, _| Controls {
            modes: m,
            layouts: l,
            mcp: a,
        });
        for selector in [
            "compare-mode-Captured",
            "compare-mode-Working",
            "compare-mode-Branch",
        ] {
            let bounds = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(bounds.center(), Default::default());
        }
        for selector in ["compare-layout-Split", "compare-layout-Unified"] {
            let bounds = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(bounds.center(), Default::default());
        }
        for selector in ["mcp-mode-Interactive", "mcp-mode-Text"] {
            let bounds = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(bounds.center(), Default::default());
        }
        assert_eq!(*modes.borrow(), RevisionMode::ALL);
        assert_eq!(
            *layouts.borrow(),
            vec![DiffLayout::Split, DiffLayout::Unified]
        );
        assert_eq!(
            *mcp.borrow(),
            vec![McpAppMode::Interactive, McpAppMode::Text]
        );
    }

    #[test]
    fn files_screen_tabs_and_controls_declare_explicit_accessible_labels() {
        let source = include_str!("files.rs");
        let production = source.split("#[cfg(test)]").next().unwrap_or(source);
        let missing: Vec<_> = production
            .lines()
            .enumerate()
            .filter(|(_, line)| {
                line.contains(".role(Role::Tab)") || line.contains(".role(Role::Button)")
            })
            .filter(|(idx, _)| {
                let window = production
                    .lines()
                    .skip(*idx)
                    .take(5)
                    .collect::<Vec<_>>()
                    .join(" ");
                !window.contains(".aria_label(")
            })
            .map(|(idx, line)| format!("{}: {}", idx + 1, line.trim()))
            .collect();
        assert!(
            missing.is_empty(),
            "interactive tabs/buttons missing .aria_label: {missing:?}"
        );
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::*;
    use crate::gpui_view::spoken_log;

    #[test]
    fn file_content_and_patches_are_heard_as_shown() {
        let palette = crate::presentation::shell_palette("dark", true);
        spoken_log::take();
        let _content = code_box("file-content", "def greet(name):".into(), palette);
        let patch = "@@ -1 +1 @@\n-old line\n+new line";
        let _patch = render_patch_preview(("restore-patch-scroll", 0), patch, false, palette);
        let names = spoken_log::names();
        assert!(
            names.iter().any(|name| name == "def greet(name):"),
            "{names:?}"
        );
        assert!(names.iter().any(|name| name == patch), "{names:?}");
    }

    #[test]
    fn a_file_error_and_the_files_to_restore_are_heard() {
        let palette = crate::presentation::shell_palette("dark", true);
        spoken_log::take();
        let _alert = alert(
            "Restore failed: the folder is not a Git repository",
            palette,
        );
        let _path = restore_file_path("src/app.py");
        assert_eq!(
            spoken_log::names(),
            [
                "Restore failed: the folder is not a Git repository",
                "src/app.py"
            ]
        );
    }
}
