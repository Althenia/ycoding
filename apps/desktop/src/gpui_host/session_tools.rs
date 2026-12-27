use super::*;
use crate::{
    client::Cancellation,
    inspector::{self, Command as TerminalCommand, Content as Inspection, Kind},
    palette::SessionTool,
    presentation::{ShellPalette, tokens},
    session_tools::{
        Action as Operation, Memory, Output, Owner, Progress, Purpose, Request, Terminal, UndoDraft,
    },
    workspace::WorkspaceError,
};
use gpui::FontWeight;
use ycoding_client::terminal::{Control, Owner as TerminalOwner};

const TERMINAL_FONT: &str = crate::fonts::MONO_FAMILY;
const TERMINAL_GLYPH: f32 = 13.;
const TERMINAL_ROW: f32 = 16.;

mod manage;
mod pending;
mod prompt_map;
mod recall;
mod tool_details;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Tab {
    Manage,
    Pending,
    PromptMap,
    ToolDetails,
    Recall,
    Goal,
    Shell,
    Editor,
    SideChat,
    Parent,
    Assist,
    Terminals,
    Draft,
    Undo,
}

fn listed<'a>(state: &'a State, id: &str) -> Option<&'a ui::SessionRow> {
    match &state.sessions {
        ui::Read::Ready(page) => page.value.items.iter().find(|row| row.id == id),
        _ => None,
    }
}

pub(super) fn opening_title(state: &State, id: &str) -> String {
    manage::record_for(state.chat.session.as_ref(), id)
        .or_else(|| listed(state, id))
        .map(|row| row.title.clone())
        .unwrap_or_default()
}

impl Tab {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Manage => "Manage session",
            Self::Pending => "Pending messages",
            Self::PromptMap => "Prompt map",
            Self::ToolDetails => "Tool details",
            Self::Recall => "Cue & Recall",
            Self::Goal => "Session goal",
            Self::Shell => "Shell",
            Self::Editor => "Editor context",
            Self::SideChat => "Side chat",
            Self::Parent => "Message parent",
            Self::Assist => "Prompt assistance",
            Self::Terminals => "Terminals",
            Self::Draft => "Edit prompt draft",
            Self::Undo => "Undo last turn",
        }
    }

    fn field(self) -> Option<&'static str> {
        match self {
            Self::Manage => Some("Session title"),
            Self::Goal => Some("Goal"),
            Self::PromptMap => Some("Filter turns"),
            Self::Shell => Some("Shell command"),
            Self::Editor => Some("Editor context to send"),
            Self::SideChat => Some("Message"),
            Self::Parent => Some("Message for parent"),
            Self::Assist => Some("Prompt intent or prediction hint"),
            Self::Draft => Some("Prompt draft"),
            Self::Pending | Self::ToolDetails | Self::Recall | Self::Terminals | Self::Undo => None,
        }
    }

    pub(super) fn screen(self) -> Option<(usize, &'static str)> {
        match self {
            Self::Manage => Some((73, "Manage session")),
            Self::SideChat => Some((74, "Side chats")),
            Self::Pending => Some((75, "Pending messages")),
            Self::Goal => Some((76, "Session goal")),
            Self::PromptMap => Some((78, "Prompt map")),
            Self::ToolDetails => Some((79, "Tool details")),
            Self::Recall => Some((80, "Cue & Recall")),
            Self::Shell
            | Self::Editor
            | Self::Parent
            | Self::Assist
            | Self::Terminals
            | Self::Draft
            | Self::Undo => None,
        }
    }

    fn holds_draft(self) -> bool {
        matches!(
            self,
            Self::Shell | Self::Editor | Self::SideChat | Self::Parent | Self::Assist | Self::Draft
        )
    }
}

#[derive(Clone)]
pub(super) enum Event {
    Close,
    AddDraft,
    ReplyTarget(String),
    Reply(String),
    Tab(Tab),
    Changed,
    Submit,
    Assist(bool),
    Purpose(Purpose),
    Memory(Memory),
    UseDraft,
    Refresh,
    Terminal(String),
    TerminalInput(u64, u64, TerminalCommand),
    FitTerminal(u64, u64),
    CopyTerminal(u64),
    UseIdeSelection,
    ExternalEditor,
    Model(Option<ui::ModelIdentity>),
    Speed(ui::ModelChoice),
    Profile(Option<String>),
    Variant(Option<String>),
    CommitRevert(String),
    Manage(ui::SessionManage),
    SaveTitle,
    SelectMoveDir(String),
    MoveSession,
    PendingAction {
        message_id: String,
        action: ui::PendingInputAction,
    },
    CopyPending(ui::PendingInput),
    EditPending(ui::PendingInput),
    SavePending,
    CancelPending,
    JumpTurn {
        message_id: String,
        view: crate::atelier::View,
    },
    RestoreAnchor,
    OpenTimeline,
    InspectTurnTools(String),
    ToggleFailedTools,
    ClearToolTurnFilter,
    SelectToolCall(String, String),
    ToggleRecall(String),
    ToggleRecallWithheld(String),
    RecallPage(recall::RecallPage),
    CopyText(String, &'static str),
    OpenSessionsLibrary,
    ViewContext,
    OpenSession(String),
}

pub(super) struct Editor {
    owner: Owner,
    revision: Option<u64>,
    generation: u64,
    opener: Option<FocusHandle>,
    focus: FocusHandle,
    pub(super) tab: Tab,
    input: Option<Input>,
    pending_edit: Option<ui::PendingInput>,
    pending_ticket: Option<u64>,
    text: String,
    title_typed: bool,
    command: Option<String>,
    assist: Option<bool>,
    purpose: Purpose,
    memory: Vec<Memory>,
    model: Option<ui::ModelChoice>,
    ticket: Option<(u64, Operation)>,
    last_token: Option<u64>,
    drafted: Option<(String, bool)>,
    terminals: Vec<Terminal>,
    selected_terminal: Option<String>,
    terminal: Option<Terminal>,
    inspector: Option<Inspector>,
    terminal_focus: FocusHandle,
    terminal_scroll: ScrollHandle,
    editing_external: bool,
    undo: Option<UndoDraft>,
    notice: Option<String>,
    error: Option<String>,
    uncertain: bool,
    move_directory: Option<String>,
    tool_filter_failed: bool,
    tool_turn_filter: Option<String>,
    selected_tool_call: Option<(String, String)>,
    expanded_recalls: Vec<String>,
    recall_page: recall::RecallPage,
    reply_to: Option<String>,
    withheld_recalls: Vec<String>,
}

struct Inspector {
    token: u64,
    cancel: Cancellation,
}

impl Drop for Inspector {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Editor {
    fn current(&self, state: &State) -> bool {
        self.generation == state.connection.generation
            && self.revision == state.connection.revision()
            && state.page == Page::Chat
            && match &self.owner {
                Owner::Session(owner) => state.chat.tool_session.as_ref() == Some(owner),
                Owner::NewChat(_) => state.chat.session.is_none(),
            }
    }

    fn follow_reconnect(&mut self, state: &State) {
        if !keeps_place(self.tab, &self.owner, state) {
            return;
        }
        if let (Some(revision), Some(session), Owner::Session(owner)) = (
            state.connection.revision(),
            state.chat.tool_session.as_ref(),
            &mut self.owner,
        ) && owner.id == session.id
        {
            *owner = session.clone();
            self.generation = state.connection.generation;
            self.revision = Some(revision);
        }
    }

    fn record<'a>(&self, state: &'a State) -> Option<&'a ui::SessionRow> {
        match &self.owner {
            Owner::Session(owner) => manage::record_for(state.chat.session.as_ref(), &owner.id)
                .or_else(|| listed(state, &owner.id)),
            Owner::NewChat(_) => None,
        }
    }

    fn text(&self) -> String {
        self.input
            .as_ref()
            .map_or_else(|| self.text.clone(), Input::text)
    }

    fn field(&self) -> Option<&'static str> {
        if self.pending_edit.is_some() {
            Some("Edit queued message")
        } else {
            self.tab.field()
        }
    }

    fn parent(&self) -> Option<&str> {
        match &self.owner {
            Owner::Session(owner) if owner.btw => owner.parent_id.as_deref(),
            _ => None,
        }
    }

    fn busy(&self) -> bool {
        self.ticket.is_some() || self.pending_ticket.is_some() || self.editing_external
    }

    fn can_write(&self, state: &State, draft: &DraftEditor) -> bool {
        !self.busy()
            && !self.uncertain
            && !draft.locked()
            && !state.chat.pending_input_busy
            && !state.session_action.busy
            && state.session_action.uncertain.is_none()
    }

    fn inspection<'a>(&self, state: &'a State) -> Option<(u64, &'a Inspection)> {
        let inspector = self.inspector.as_ref()?;
        let (token, content) = state.inspector.as_ref()?;
        (*token == inspector.token).then_some((*token, content))
    }

    fn directory(&self) -> Option<&str> {
        let directory = match &self.owner {
            Owner::Session(owner) if !owner.standalone => Some(owner.directory.as_str()),
            Owner::NewChat(directory) => directory.as_deref(),
            _ => None,
        }?;
        std::path::Path::new(directory)
            .is_absolute()
            .then_some(directory)
    }
}

impl Desktop {
    pub(super) fn open_tools(
        &mut self,
        tool: SessionTool,
        from_composer: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.state.page == Page::Team {
            self.notice = Some("Open Chat to use Session tools.".into());
            return;
        }
        if self.tools.is_some()
            || self.state.page != Page::Chat
            || self.opening_session.is_some()
            || self.composer.is_composing()
        {
            return;
        }
        self.read_composer();
        let revision = self.state.connection.revision();
        let owner = match &self.state.chat.tool_session {
            Some(owner) => Owner::Session(owner.clone()),
            None if self.state.chat.session.is_none() => {
                Owner::NewChat(self.draft.directory.clone())
            }
            None => {
                self.notice = Some("Refresh this Session before opening its actions.".into());
                return;
            }
        };
        let mut assist = None;
        let (tab, text) = match tool {
            SessionTool::Assist => (
                Tab::Assist,
                if from_composer {
                    String::new()
                } else {
                    self.draft.text().into()
                },
            ),
            SessionTool::Terminals => (Tab::Terminals, String::new()),
            SessionTool::SideChat(text) => (Tab::SideChat, text),
            SessionTool::MessageParent(text) => (Tab::Parent, text),
            SessionTool::Prediction(text) => {
                assist = Some(true);
                (Tab::Assist, text)
            }
            SessionTool::Generation(text) => {
                assist = Some(false);
                (Tab::Assist, text)
            }
            SessionTool::EditDraft if !self.draft.locked() => {
                let draft = self.draft.text();
                let empty_command = from_composer
                    && matches!(crate::slash::composer_slash(draft, &[]), crate::slash::SlashAction::Local { name, args } if name == "editor" && args.is_empty());
                (
                    Tab::Draft,
                    if empty_command {
                        String::new()
                    } else {
                        draft.into()
                    },
                )
            }
            SessionTool::EditDraft => return,
            SessionTool::Undo => (Tab::Undo, String::new()),
        };
        if tab != Tab::Draft && revision.is_none() {
            self.notice = Some("Connect to a backend to open Session actions.".into());
            return;
        }
        if matches!(owner, Owner::NewChat(_))
            && !(tab == Tab::Draft || tab == Tab::Assist && assist == Some(false))
        {
            self.notice = Some(ui::NEEDS_SESSION.into());
            return;
        }
        let editor = Editor {
            owner,
            revision,
            generation: self.state.connection.generation,
            opener: window.focused(cx),
            focus: cx.focus_handle(),
            tab,
            input: None,
            pending_edit: None,
            pending_ticket: None,
            text,
            command: from_composer.then(|| self.draft.text().into()),
            assist,
            purpose: Purpose::Start,
            memory: Vec::new(),
            model: None,
            ticket: None,
            last_token: None,
            drafted: None,
            terminals: Vec::new(),
            selected_terminal: None,
            terminal: None,
            inspector: None,
            terminal_focus: cx.focus_handle(),
            terminal_scroll: ScrollHandle::new(),
            editing_external: false,
            undo: None,
            notice: None,
            error: None,
            uncertain: false,
            move_directory: None,
            title_typed: false,
            tool_filter_failed: false,
            tool_turn_filter: None,
            selected_tool_call: None,
            expanded_recalls: Vec::new(),
            recall_page: Default::default(),
            reply_to: None,
            withheld_recalls: Vec::new(),
        };
        if tab == Tab::Parent && editor.parent().is_none() {
            self.notice = Some("Only a BTW side chat can message its parent.".into());
            return;
        }
        self.tools = Some(editor);
        self.focus_tool_input(window, cx);
        self.load_tool_tab();
    }

    pub(super) fn open_session_screen(
        &mut self,
        screen_id: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        let tab = match screen_id {
            73 => Tab::Manage,
            74 => Tab::SideChat,
            75 => Tab::Pending,
            76 => Tab::Goal,
            78 => Tab::PromptMap,
            79 => Tab::ToolDetails,
            80 => Tab::Recall,
            _ => return,
        };
        if self.state.chat.session.is_none() {
            self.dispatch(Intent::Show(Page::Sessions));
            self.notice = Some(format!("Open a Session to use {}.", tab.label()));
            return;
        }
        if self.tools.is_some() {
            let can_switch = self
                .tools
                .as_ref()
                .is_some_and(|editor| editor.current(&self.state) && !editor.busy());
            let holds_unsent_draft = self.tools.as_ref().is_some_and(|editor| {
                editor.pending_edit.is_some()
                    || editor.tab.holds_draft() && !editor.text().trim().is_empty()
            });
            if !can_switch || holds_unsent_draft {
                self.notice = Some(format!(
                    "Close or clear the open Session tool draft before switching to {}.",
                    tab.label()
                ));
                return;
            } else {
                self.switch_tool_tab(tab, window, cx);
                return;
            }
        }
        let Some(revision) = self.state.connection.revision() else {
            self.notice = Some("Connect to a backend to open Session actions.".into());
            return;
        };
        let Some(owner) = self.state.chat.tool_session.clone() else {
            self.notice = Some("Refresh this Session before opening its actions.".into());
            return;
        };
        self.pane = Pane::Transcript;
        let initial_text = if tab == Tab::Manage {
            opening_title(&self.state, &owner.id)
        } else if tab == Tab::Goal {
            self.current_goal_text()
        } else {
            String::new()
        };
        let editor = Editor {
            owner: Owner::Session(owner),
            revision: Some(revision),
            generation: self.state.connection.generation,
            opener: window.focused(cx),
            focus: cx.focus_handle(),
            tab,
            input: None,
            pending_edit: None,
            pending_ticket: None,
            text: initial_text,
            command: None,
            assist: None,
            purpose: Purpose::Start,
            memory: Vec::new(),
            model: None,
            ticket: None,
            last_token: None,
            drafted: None,
            terminals: Vec::new(),
            selected_terminal: None,
            terminal: None,
            inspector: None,
            terminal_focus: cx.focus_handle(),
            terminal_scroll: ScrollHandle::new(),
            editing_external: false,
            undo: None,
            notice: None,
            error: None,
            uncertain: false,
            move_directory: None,
            title_typed: false,
            tool_filter_failed: false,
            tool_turn_filter: None,
            selected_tool_call: None,
            expanded_recalls: Vec::new(),
            recall_page: Default::default(),
            reply_to: None,
            withheld_recalls: Vec::new(),
        };
        self.tools = Some(editor);
        self.focus_tool_input(window, cx);
        self.load_tool_tab();
    }

    pub(super) fn open_pending_edit(
        &mut self,
        item: ui::PendingInput,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        if item.edit_revision.is_none()
            || self.state.chat.pending_input_busy
            || !pending::current(&self.state, &item)
        {
            self.notice =
                Some("That pending message changed. Review the queue before editing.".into());
            return;
        }
        if self.tools.is_none() {
            self.open_session_screen(75, window, cx);
        }
        let Some(editor) = &mut self.tools else {
            return;
        };
        if editor.tab != Tab::Pending
            || editor.pending_edit.is_some()
            || editor.busy()
            || !editor.current(&self.state)
        {
            return;
        }
        editor.text.clone_from(&item.text);
        editor.pending_edit = Some(item);
        editor.error = None;
        editor.notice = None;
        self.focus_tool_input(window, cx);
    }

    fn finish_pending_edit(&mut self, window: &mut Window, cx: &mut App) {
        let Some(editor) = &mut self.tools else {
            return;
        };
        editor.pending_edit = None;
        editor.text.clear();
        editor.error = None;
        self.focus_tool_input(window, cx);
    }

    fn switch_tool_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut App) {
        let Some(editor) = &mut self.tools else {
            return;
        };
        let initial_text = if tab == Tab::Manage {
            editor
                .record(&self.state)
                .map(|row| row.title.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        editor.title_typed = false;
        editor.inspector = None;
        editor.tab = tab;
        editor.text = initial_text;
        editor.assist = None;
        editor.drafted = None;
        editor.notice = None;
        if !editor.uncertain {
            editor.error = None;
        }
        self.focus_tool_input(window, cx);
        self.load_tool_tab();
    }

    fn focus_tool_input(&mut self, window: &mut Window, cx: &mut App) {
        let Some(editor) = &mut self.tools else {
            return;
        };
        editor.input = None;
        if let Some(label) = editor.field() {
            let sender = self.sender.clone();
            match Input::new(
                window,
                cx,
                label,
                Rc::new(move |event| match event {
                    InputEvent::Changed(_) => sender.try_send(Action::Tool(Event::Changed)).is_ok(),
                    InputEvent::Command {
                        command: InputCommand::Escape,
                        ..
                    } => sender.try_send(Action::Tool(Event::Close)).is_ok(),
                    InputEvent::Command {
                        command: command @ (InputCommand::Tab | InputCommand::Backtab),
                        shift,
                    } => sender
                        .try_send(Action::Traverse(shift || command == InputCommand::Backtab))
                        .is_ok(),
                    _ => false,
                }),
            ) {
                Ok(input) => {
                    input.set_text(&editor.text);
                    window.focus(&input.focus_handle(cx), cx);
                    editor.input = Some(input);
                }
                Err(error) => editor.error = Some(error),
            }
        }
        if editor.input.is_none() {
            window.focus(&editor.focus, cx);
        }
    }

    fn load_tool_tab(&mut self) {
        let Some(editor) = &self.tools else {
            return;
        };
        match editor.tab {
            Tab::Terminals => self.start_tool(Operation::Terminals),
            Tab::Editor if editor.directory().is_some() => self.start_inspector(Kind::Editor),
            Tab::Draft => self.open_external_editor(),
            Tab::Undo => self.start_tool(Operation::PreviewUndo),
            Tab::SideChat => {
                if let (Some(revision), Owner::Session(owner)) = (editor.revision, &editor.owner) {
                    self.write(Intent::ReadModels {
                        revision,
                        source: ui::ModelSource::Session(owner.id.clone()),
                    });
                }
            }
            _ => {}
        }
    }

    fn open_external_editor(&mut self) {
        let Some(editor) = self
            .tools
            .as_mut()
            .filter(|editor| editor.tab == Tab::Draft && !editor.busy() && !self.draft.locked())
        else {
            return;
        };
        let Some(directory) = editor.directory().map(str::to_owned) else {
            return;
        };
        let text = editor.text();
        editor.notice = None;
        editor.error = None;
        self.start_inspector(Kind::Draft { directory, text });
    }

    fn start_inspector(&mut self, kind: Kind) {
        let Some(editor) = self
            .tools
            .as_mut()
            .filter(|editor| editor.current(&self.state))
        else {
            return;
        };
        editor.inspector = None;
        self.tool_sequence = self.tool_sequence.wrapping_add(1);
        let token = self.tool_sequence;
        let cancel = Cancellation::default();
        let editing = matches!(kind, Kind::Draft { .. });
        let request = inspector::Request {
            token,
            revision: editor.revision,
            generation: editor.generation,
            owner: editor.owner.clone(),
            kind,
            cancel: cancel.clone(),
        };
        match self.application.submit(Intent::Inspect(request)) {
            Ok(()) => {
                editor.inspector = Some(Inspector { token, cancel });
                editor.editing_external = editing;
                if editing && let Some(input) = &editor.input {
                    input.set_editable(false);
                }
            }
            Err(error) => editor.error = Some(error.into()),
        }
    }

    fn current_goal_text(&self) -> String {
        self.current_companion_policy()
            .and_then(|policy| policy.goal.as_ref())
            .map(|(text, _)| text.clone())
            .unwrap_or_default()
    }

    pub(super) fn tool_page_open(&self) -> bool {
        self.tools
            .as_ref()
            .is_some_and(|editor| editor.tab.screen().is_some())
    }

    pub(super) fn leave_tool_page(&mut self, window: &mut Window, cx: &mut App) -> bool {
        let unsent = self.tools.as_ref().is_some_and(|editor| {
            editor.pending_edit.is_some()
                || editor.tab.holds_draft() && !editor.text().trim().is_empty()
        });
        if unsent {
            self.notice =
                Some("Close or clear the open Session tool draft before leaving this page.".into());
            return false;
        }
        self.close_tools(window, cx);
        true
    }

    fn close_tools(&mut self, window: &mut Window, cx: &mut App) {
        let Some(editor) = self.tools.take() else {
            return;
        };
        self.restoring_footer = None;
        if let Some(token) = editor.last_token {
            self.write(Intent::CloseSessionTool(token));
            if editor
                .ticket
                .is_some_and(|(_, operation)| operation.durable())
            {
                self.notice = Some(
                    "An action was already requested. Check the Session before trying it again."
                        .into(),
                );
            }
        }
        if let Some(opener) = editor.opener {
            window.focus(&opener, cx);
        } else {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
    }

    fn start_tool(&mut self, operation: Operation) {
        let Some(editor) = self.tools.as_ref() else {
            return;
        };
        let Some(revision) = editor.revision else {
            return;
        };
        if editor.busy()
            || !editor.current(&self.state)
            || operation.durable() && !editor.can_write(&self.state, &self.draft)
        {
            return;
        }
        self.tool_sequence = self.tool_sequence.wrapping_add(1);
        let token = self.tool_sequence;
        let request = Request {
            token,
            revision,
            owner: editor.owner.clone(),
            action: operation.clone(),
        };
        let accepted = self.application.submit(Intent::SessionTool(request));
        if let Some(editor) = &mut self.tools {
            editor.notice = None;
            editor.error = accepted.err().map(str::to_owned);
            if accepted.is_ok() {
                if matches!(
                    operation,
                    Operation::Predict { .. } | Operation::Generate { .. }
                ) {
                    editor.drafted = None;
                }
                if operation == Operation::Terminals {
                    editor.inspector = None;
                    editor.terminals.clear();
                    editor.terminal = None;
                }
                editor.last_token = Some(token);
                editor.ticket = Some((token, operation));
                if let Some(input) = &editor.input {
                    input.set_editable(false);
                }
            }
        }
    }

    pub(super) fn refresh_tools(&mut self, window: &mut Window, cx: &mut App) {
        if let Some((revision, id, _)) = &self.new_assistance {
            if self.state.connection.revision() != Some(*revision) || self.state.page != Page::Chat
            {
                self.new_assistance = None;
            } else if self
                .state
                .chat
                .tool_session
                .as_ref()
                .is_some_and(|owner| owner.id == *id)
            {
                if let Some((_, _, intent)) = self.new_assistance.take() {
                    self.open_tools(SessionTool::Generation(intent), false, window, cx);
                }
            } else if self.opening_session.is_none() {
                self.new_assistance = None;
            }
        }
        if let Some(editor) = &mut self.tools {
            editor.follow_reconnect(&self.state);
        }
        let Some(editor) = &self.tools else {
            return;
        };
        if !editor.current(&self.state) && !keeps_place(editor.tab, &editor.owner, &self.state) {
            self.close_tools(window, cx);
            return;
        }
        if editor.tab == Tab::Manage
            && let Some(title) = manage::title_fill(
                editor.record(&self.state),
                &editor.text(),
                &editor.text,
                editor.title_typed,
            )
            && editor
                .input
                .as_ref()
                .is_none_or(|input| input.set_text(&title))
            && let Some(editor) = &mut self.tools
        {
            editor.text = title;
        }
        let Some(editor) = &self.tools else {
            return;
        };
        if let Some(ticket) = editor.pending_ticket {
            let Some((token, result)) = &self.state.chat.pending_edit_result else {
                return;
            };
            if *token != ticket {
                return;
            }
            let Some(editor) = &mut self.tools else {
                return;
            };
            editor.pending_ticket = None;
            if let Err(error) = result {
                editor.error = Some(error.clone());
                if let Some(input) = &editor.input {
                    input.set_editable(true);
                    window.focus(&input.focus_handle(cx), cx);
                }
            } else {
                editor.notice = Some("Pending message updated.".into());
                self.finish_pending_edit(window, cx);
            }
            return;
        }
        if editor.editing_external
            && let Some((_, outcome)) = editor.inspection(&self.state)
        {
            let same_draft = !self.draft.locked()
                && editor
                    .command
                    .as_deref()
                    .is_none_or(|text| text == self.draft.text())
                && match &editor.owner {
                    Owner::Session(_) => true,
                    Owner::NewChat(directory) => directory == &self.draft.directory,
                };
            match outcome {
                Inspection::Draft(Some(text)) if same_draft => {
                    let text = text.clone();
                    self.use_tool_draft(text, window, cx);
                    return;
                }
                Inspection::Draft(_) | Inspection::Error(_) => {
                    let notice = match outcome {
                        Inspection::Draft(None) => {
                            "No external editor is configured. Continue editing here.".into()
                        }
                        Inspection::Error(error) => error.clone(),
                        _ => "The composer changed. The draft was not replaced.".into(),
                    };
                    let editor = self.tools.as_mut().expect("The draft dialog is open");
                    editor.editing_external = false;
                    editor.inspector = None;
                    editor.notice = Some(notice);
                    if let Some(input) = &editor.input {
                        input.set_editable(true);
                        if same_draft {
                            window.focus(&input.focus_handle(cx), cx);
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        let Some((expected, _)) = editor.ticket.as_ref() else {
            return;
        };
        let Some(Progress::Settled { token, outcome }) = &self.state.session_tool else {
            return;
        };
        if expected != token {
            return;
        }
        let outcome = outcome.clone();
        let Some(editor) = &mut self.tools else {
            return;
        };
        let Some((_, operation)) = editor.ticket.take() else {
            return;
        };
        if let Some(input) = &editor.input {
            input.set_editable(true);
        }
        match outcome {
            Err(error) => {
                editor.uncertain = operation.durable()
                    && matches!(
                        error,
                        WorkspaceError::NotConfirmed(_)
                            | WorkspaceError::Reported(_)
                            | WorkspaceError::SideChatSetup(_)
                    );
                editor.error = Some(error.to_string());
            }
            Ok(Output::Notice(message)) => {
                if let Some(input) = &editor.input {
                    input.set_text("");
                }
                editor.text.clear();
                editor.notice = Some(message);
                if editor.command.as_deref() == Some(self.draft.text())
                    || matches!(&operation, Operation::QueueDraft(text) if text == self.draft.text())
                {
                    self.draft.clear();
                    self.draft_sync = true;
                    self.caret = 0;
                    editor.command = None;
                }
            }
            Ok(Output::Opened(id)) => {
                let Some(revision) = editor.revision else {
                    return;
                };
                if editor.command.as_deref() == Some(self.draft.text()) {
                    self.draft.clear();
                    self.draft_sync = true;
                    self.caret = 0;
                }
                if operation == Operation::CreateSession {
                    self.new_assistance = Some((revision, id.clone(), editor.text()));
                }
                self.close_tools(window, cx);
                self.dispatch(Intent::SelectSession {
                    revision,
                    session_id: id,
                });
            }
            Ok(Output::Assistance(text)) => {
                editor.notice = text.is_none().then(|| "No suggestion is available.".into());
                editor.drafted = text.map(|text| {
                    (
                        text,
                        matches!(
                            operation,
                            Operation::Generate {
                                purpose: Purpose::Goal,
                                ..
                            }
                        ),
                    )
                });
            }
            Ok(Output::Terminals(terminals)) => {
                editor.terminals = terminals;
                editor.terminal = None;
                if let Some(id) = editor
                    .selected_terminal
                    .clone()
                    .filter(|id| editor.terminals.iter().any(|item| item.id == *id))
                {
                    self.start_tool(Operation::Terminal(id));
                } else {
                    editor.selected_terminal = None;
                }
            }
            Ok(Output::Terminal(terminal)) => {
                let id = terminal.id.clone();
                editor.terminal = Some(terminal);
                self.start_inspector(Kind::Terminal(id));
            }
            Ok(Output::Staged(undo, report)) => {
                if let Owner::Session(owner) = &editor.owner {
                    self.draft.restore_undo(owner.id.clone(), undo);
                    self.draft_sync = true;
                    self.caret = self.draft.text().encode_utf16().count();
                    self.close_tools(window, cx);
                    self.notice = Some(format!(
                        "{report} Review the restored draft before sending."
                    ));
                    window.focus(&self.composer.focus_handle(cx), cx);
                }
            }
            Ok(Output::Undo(undo)) => editor.undo = undo,
            Ok(Output::RevertCommitted) => editor.notice = Some("Revert committed.".into()),
        }
    }

    pub(super) fn handle_tool(
        &mut self,
        event: Event,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        if self.dialog {
            return;
        }
        if matches!(event, Event::Close) {
            if let Some(editor) = &self.tools
                && editor.pending_edit.is_some()
            {
                if !editor.busy() && !editor.input.as_ref().is_some_and(Input::is_composing) {
                    self.finish_pending_edit(window, cx);
                }
                return;
            }
            self.close_tools(window, cx);
            return;
        }
        let Some(editor) = &mut self.tools else {
            return;
        };
        if !editor.current(&self.state)
            || editor.busy()
            || editor.input.as_ref().is_some_and(Input::is_composing)
        {
            return;
        }
        if editor.pending_edit.is_some()
            && !matches!(
                event,
                Event::Changed | Event::SavePending | Event::CancelPending
            )
        {
            return;
        }
        let can_write = editor.can_write(&self.state, &self.draft);
        match event {
            Event::Changed if editor.pending_edit.is_some() => editor.error = None,
            Event::Changed => editor.title_typed = true,
            Event::Close => {}
            Event::Tab(tab) if editor.tab != tab && tabs(editor).contains(&tab) => {
                self.switch_tool_tab(tab, window, cx);
            }
            Event::Tab(_) => {}
            Event::Manage(change) => {
                self.manage_session(change, false, window, cx);
            }
            Event::SaveTitle => {
                let Some(current) = editor.record(&self.state).map(|row| row.title.clone()) else {
                    return;
                };
                let proposed = editor.text();
                match manage::rename_validation(&current, &proposed) {
                    Ok(title) => {
                        self.manage_session(ui::SessionManage::Rename(title), false, window, cx);
                    }
                    Err(message) => {
                        editor.error = Some(message.into());
                    }
                }
            }
            Event::SelectMoveDir(path) => {
                editor.move_directory = Some(path);
                editor.error = None;
            }
            Event::MoveSession => {
                let current_dir = self
                    .state
                    .chat
                    .session
                    .as_ref()
                    .and_then(|row| row.directory.as_deref());
                let dirs = view::visible(&self.state.chat.directories, editor.revision)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let targets = manage::move_targets(dirs, current_dir);
                let Some(path) = editor
                    .move_directory
                    .clone()
                    .filter(|path| targets.iter().any(|dir| dir.path == *path))
                else {
                    editor.error = Some("Select a registered workspace directory.".into());
                    return;
                };
                self.manage_session(ui::SessionManage::Move(path), false, window, cx);
            }
            Event::PendingAction { message_id, action } => {
                let Some((items, Some(revision))) =
                    view::displayable_at(&self.state.chat.pending_inputs, &self.state.connection)
                else {
                    editor.error = Some("Reconnect to update the pending message queue.".into());
                    return;
                };
                if !items.iter().any(|item| item.id == message_id) {
                    editor.error = Some("That queued message is no longer pending.".into());
                    return;
                }
                let Some(session_id) = self.state.chat.session.as_ref().map(|row| row.id.clone())
                else {
                    return;
                };
                if !self.state.chat.pending_input_busy {
                    let _ = self.write(Intent::ChangePendingInput {
                        revision,
                        session_id,
                        message_id,
                        action,
                    });
                }
            }
            Event::EditPending(item) => self.open_pending_edit(item, window, cx),
            Event::CancelPending if editor.pending_edit.is_some() => {
                self.finish_pending_edit(window, cx)
            }
            Event::CancelPending => {}
            Event::SavePending => {
                let (Some(item), Some(revision), Owner::Session(owner)) =
                    (&editor.pending_edit, editor.revision, &editor.owner)
                else {
                    return;
                };
                let Some(expected_revision) = item.edit_revision else {
                    return;
                };
                let text = editor.text();
                if self.state.chat.pending_input_busy
                    || editor.error.is_some()
                    || editor.input.is_none()
                    || text.trim().is_empty()
                    || text == item.text
                    || !pending::current(&self.state, item)
                {
                    return;
                }
                self.tool_sequence = self.tool_sequence.wrapping_add(1);
                let token = self.tool_sequence;
                let intent = Intent::ChangePendingInput {
                    revision,
                    session_id: owner.id.clone(),
                    message_id: item.id.clone(),
                    action: ui::PendingInputAction::Edit {
                        expected_revision,
                        text,
                        token,
                    },
                };
                match self.application.submit(intent) {
                    Ok(()) => {
                        editor.pending_ticket = Some(token);
                        editor.error = None;
                        if let Some(input) = &editor.input {
                            input.set_editable(false);
                        }
                    }
                    Err(error) => editor.error = Some(view::safe_text(error)),
                }
            }
            Event::CopyPending(item) => {
                let owner = editor.owner.clone();
                let draft = self.draft.text().to_owned();
                let copy = move |root: &mut Desktop,
                                 window: &mut Window,
                                 cx: &mut Context<Root>| {
                    let Some(editor) = root.tools.as_mut() else {
                        return;
                    };
                    if editor.owner != owner
                        || editor.tab != Tab::Pending
                        || !editor.current(&root.state)
                    {
                        return;
                    }
                    let current = matches!(pending::queue_state(&root.state), pending::QueueState::Ready {
                        actionable_revision: Some(_), items,
                    } if items.contains(&item));
                    if !current
                        || root.state.chat.pending_input_busy
                        || root.draft.locked()
                        || root.draft.text() != draft
                    {
                        editor.error =
                            Some("The queue or draft changed. Review both before copying.".into());
                        return;
                    }
                    root.use_tool_draft(item.text, window, cx);
                    root.notice = Some("Copied to composer. The original is still queued.".into());
                };
                if self.draft.text().is_empty() {
                    copy(self, window, cx);
                } else {
                    self.prompt(
                        "Replace the composer draft?",
                        "This copies the text only. The original stays queued.",
                        &["Cancel", "Copy text"],
                        window,
                        cx,
                        copy,
                    );
                }
            }
            Event::JumpTurn { message_id, view } => {
                if !view::displayable(&self.state.chat.transcript, &self.state.connection)
                    .is_some_and(|messages| {
                        messages
                            .iter()
                            .any(|message| message.from_user && message.id == message_id)
                    })
                {
                    editor.error =
                        Some("The chosen turn is no longer in the loaded history.".into());
                    return;
                }
                let prior_view = self.atelier_view;
                self.atelier_return = Some((prior_view, format!("prompt-map:{message_id}")));
                if view == crate::atelier::View::Focus {
                    self.focus_jump = Some(message_id);
                    self.set_atelier_view(crate::atelier::View::Focus);
                    self.scroll.set_offset(gpui::point(px(0.), px(0.)));
                } else {
                    *self.atelier_board_anchor.borrow_mut() = Some(message_id);
                    self.set_atelier_view(crate::atelier::View::Canvas);
                }
                self.close_tools(window, cx);
                window.focus(self.atelier_tab(), cx);
            }
            Event::RestoreAnchor => {
                if let Some((view, sheet)) = self.atelier_return.take() {
                    self.set_atelier_view(view);
                    if view == crate::atelier::View::Timeline && sheet.starts_with("shell:") {
                        self.reading.return_to_attempt(&sheet);
                    }
                    let focus = self
                        .atelier_sheets
                        .get(&sheet)
                        .unwrap_or(self.atelier_tab())
                        .clone();
                    self.close_tools(window, cx);
                    window.focus(&focus, cx);
                }
            }
            Event::OpenTimeline => {
                self.set_atelier_view(crate::atelier::View::Timeline);
                self.close_tools(window, cx);
                window.focus(self.atelier_tab(), cx);
            }
            Event::InspectTurnTools(turn_id) => {
                editor.tool_turn_filter = Some(turn_id);
                editor.tool_filter_failed = false;
                editor.selected_tool_call = None;
                self.switch_tool_tab(Tab::ToolDetails, window, cx);
            }
            Event::ToggleFailedTools => {
                editor.tool_filter_failed = !editor.tool_filter_failed;
                editor.selected_tool_call = None;
            }
            Event::ClearToolTurnFilter => {
                editor.tool_turn_filter = None;
                editor.selected_tool_call = None;
            }
            Event::SelectToolCall(message_id, call_id) => {
                editor.selected_tool_call = Some((message_id, call_id));
            }
            Event::ReplyTarget(session) => editor.reply_to = Some(session),
            Event::Reply(session) => {
                let text = editor.text();
                if !text.trim().is_empty() {
                    editor.command = None;
                    self.start_tool(Operation::Reply { session, text });
                }
            }
            Event::AddDraft => {
                if let Some(text) = queueable(&self.draft) {
                    self.start_tool(Operation::QueueDraft(text));
                }
            }
            Event::ToggleRecall(id) => {
                if let Some(pos) = editor.expanded_recalls.iter().position(|item| item == &id) {
                    editor.expanded_recalls.remove(pos);
                } else {
                    editor.expanded_recalls.push(id);
                }
            }
            Event::ToggleRecallWithheld(id) => {
                if let Some(pos) = editor.withheld_recalls.iter().position(|item| item == &id) {
                    editor.withheld_recalls.remove(pos);
                } else {
                    editor.withheld_recalls.push(id);
                }
            }
            Event::RecallPage(page) => editor.recall_page = page,
            Event::CopyText(text, note) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(view::safe_text(&text)));
                editor.notice = Some(note.into());
            }
            Event::ViewContext => {
                self.close_tools(window, cx);
                self.open_screen_destination(14, window, cx);
            }
            Event::OpenSessionsLibrary => {
                self.close_tools(window, cx);
                self.dispatch(Intent::Show(Page::Sessions));
            }
            Event::OpenSession(session_id) => {
                if let Some(revision) = editor.revision {
                    self.close_tools(window, cx);
                    self.dispatch(Intent::SelectSession {
                        revision,
                        session_id,
                    });
                }
            }
            Event::Refresh => {
                editor.uncertain = false;
                editor.error = None;
                self.write(Intent::Refresh);
                self.load_tool_tab();
            }
            Event::Terminal(id)
                if editor.tab == Tab::Terminals
                    && editor.terminals.iter().any(|item| item.id == id) =>
            {
                editor.inspector = None;
                editor.terminal_scroll = ScrollHandle::new();
                editor.selected_terminal = Some(id.clone());
                editor.terminal = None;
                self.start_tool(Operation::Terminal(id));
            }
            Event::Terminal(_) => {}
            Event::TerminalInput(token, epoch, command) => {
                if editor.tab == Tab::Terminals
                    && editor
                        .inspector
                        .as_ref()
                        .is_some_and(|inspector| inspector.token == token)
                {
                    if matches!(&command, TerminalCommand::Paste(text) if text.len() > 65_524) {
                        editor.error = Some("Paste less than 64 KiB at a time.".into());
                    } else if let Err(error) = self
                        .application
                        .submit(Intent::TerminalCommand(token, epoch, command))
                    {
                        editor.error = Some(error.into());
                    }
                }
            }
            Event::FitTerminal(token, epoch) if editor.tab == Tab::Terminals => {
                if let Some((current, Inspection::Terminal(terminal))) =
                    editor.inspection(&self.state)
                    && token == current
                    && terminal.epoch == epoch
                    && terminal.synchronized
                    && terminal.owner == TerminalOwner::User
                {
                    let bounds = editor.terminal_scroll.bounds().size;
                    let system = window.text_system();
                    let cell = system.advance(
                        system.resolve_font(&gpui::font(TERMINAL_FONT)),
                        px(TERMINAL_GLYPH),
                        '0',
                    );
                    let width: f32 = bounds.width.into();
                    let height: f32 = bounds.height.into();
                    if let Ok(cell) = cell
                        && cell.width > px(0.)
                        && width > 2.
                        && height > 2.
                    {
                        let cell_width: f32 = cell.width.into();
                        let rows = ((height - 2.) / TERMINAL_ROW).clamp(1., 200.) as u16;
                        let cols = ((width - 2.) / cell_width).clamp(1., 500.) as u16;
                        if let Err(error) = self.application.submit(Intent::TerminalCommand(
                            token,
                            epoch,
                            TerminalCommand::Fit { rows, cols },
                        )) {
                            editor.error = Some(error.into());
                        }
                    } else {
                        editor.error = Some("The terminal viewport could not be measured.".into());
                    }
                }
            }
            Event::FitTerminal(_, _) => {}
            Event::CopyTerminal(token) if editor.tab == Tab::Terminals => {
                if let Some((current, Inspection::Terminal(terminal))) =
                    editor.inspection(&self.state)
                    && token == current
                {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(view::safe_text(
                        &terminal.contents,
                    )));
                }
            }
            Event::CopyTerminal(_) => {}
            Event::UseIdeSelection if editor.tab == Tab::Editor => {
                if let Some((
                    _,
                    Inspection::Editor {
                        selection: Some(selection),
                        ..
                    },
                )) = editor.inspection(&self.state)
                    && let Some(text) = ycoding_client::editor::context(selection)
                    && text.encode_utf16().count() <= 200_000
                    && !text.contains('\0')
                    && let Some(input) = &editor.input
                    && input.text().trim().is_empty()
                {
                    input.set_text(&text);
                    editor.text = text;
                }
            }
            Event::UseIdeSelection => {}
            Event::ExternalEditor => self.open_external_editor(),
            Event::Purpose(purpose) => editor.purpose = purpose,
            Event::Memory(scope) => {
                if editor.memory.contains(&scope) {
                    editor.memory.retain(|item| *item != scope);
                } else {
                    editor.memory.push(scope);
                }
            }
            Event::Model(identity) => {
                editor.model = identity.map(|identity| ui::ModelChoice {
                    identity,
                    profile: None,
                    variant: None,
                });
            }
            Event::Speed(choice) => editor.model = Some(choice),
            Event::Profile(profile) => {
                if let Some(model) = &mut editor.model {
                    model.profile = profile;
                    model.variant = None;
                }
            }
            Event::Variant(variant) => {
                if let Some(model) = &mut editor.model {
                    model.variant = variant;
                }
            }
            Event::UseDraft if !self.draft.locked() => {
                let Some((text, goal)) = editor.drafted.clone() else {
                    return;
                };
                if goal && (self.draft.has_images() || !self.draft.picks().is_empty()) {
                    self.notice =
                        Some("Keep attachments in a message. A goal uses text only.".into());
                    return;
                }
                let draft = if goal { format!("/goal {text}") } else { text };
                if self.draft.text().trim().is_empty()
                    || editor.command.as_deref() == Some(self.draft.text())
                {
                    self.use_tool_draft(draft, window, cx);
                } else {
                    self.prompt(
                        "Replace the composer draft?",
                        "Using the generated text does not send it or change the Session goal.",
                        &["Cancel", "Use draft"],
                        window,
                        cx,
                        move |root, window, cx| root.use_tool_draft(draft, window, cx),
                    );
                }
            }
            Event::UseDraft => {}
            Event::Assist(predict)
                if matches!(editor.owner, Owner::Session(_)) && editor.tab == Tab::Assist =>
            {
                let text = editor.text();
                let sources = editor
                    .memory
                    .iter()
                    .map(|source| source.value())
                    .collect::<Vec<_>>()
                    .join(" and ");
                let title = if predict {
                    "Predict the next prompt?"
                } else {
                    "Generate a prompt draft?"
                };
                let operation = if predict {
                    Operation::Predict {
                        hint: text,
                        memory: editor.memory.clone(),
                    }
                } else if !text.trim().is_empty() {
                    Operation::Generate {
                        intent: text,
                        purpose: editor.purpose,
                        memory: editor.memory.clone(),
                    }
                } else {
                    return;
                };
                let detail = if sources.is_empty() {
                    "Use this Session without memory sources.".into()
                } else {
                    format!("Use this Session and {sources} memory.")
                };
                self.confirm_tool(title, &detail, operation, window, cx);
            }
            Event::Assist(_) => {}
            Event::CommitRevert(boundary) if can_write => self.confirm_tool(
                "Commit the staged revert?",
                "This removes the reverted turns. No message will be sent.",
                Operation::CommitRevert(boundary),
                window,
                cx,
            ),
            Event::CommitRevert(_) => {}
            Event::Submit if editor.tab == Tab::Draft && !self.draft.locked() => {
                if editor.input.is_some() {
                    let text = editor.text();
                    self.use_tool_draft(text, window, cx);
                }
            }
            Event::Submit if can_write => {
                let input = editor.text();
                let no_revert =
                    view::visible(&self.state.chat.revert, editor.revision) == Some(&None);
                let nonempty = !input.trim().is_empty();
                let (title, detail, operation) = match editor.tab {
                    Tab::Shell
                        if nonempty
                            && no_revert
                            && self
                                .state
                                .chat
                                .session
                                .as_ref()
                                .is_some_and(|row| row.status_known && !row.running) =>
                    {
                        (
                            "Run this shell command in the Session workspace?",
                            input.clone(),
                            Operation::Shell(input),
                        )
                    }
                    Tab::Editor if nonempty && no_revert => (
                        "Send this editor context to the Session?",
                        input.clone(),
                        Operation::EditorContext(input),
                    ),
                    Tab::SideChat if no_revert => {
                        let choice = editor.model.clone();
                        if choice
                            .as_ref()
                            .is_some_and(|choice| !valid_model(&self.state, editor, choice))
                        {
                            return;
                        }
                        let detail = choice.as_ref().map_or_else(
                            || "Use the parent model and profile.".into(),
                            |choice| {
                                format!(
                                    "Use {} / {}{}{}.",
                                    choice.identity.provider_id,
                                    side_catalog(&self.state, editor)
                                        .and_then(|catalog| catalog
                                            .items
                                            .iter()
                                            .find(|item| item.identity == choice.identity)
                                            .map(|item| crate::model_picker::display_name(
                                                &catalog.items,
                                                item
                                            )))
                                        .unwrap_or_else(|| choice.identity.id.clone()),
                                    choice
                                        .profile
                                        .as_ref()
                                        .map_or_else(String::new, |value| format!(" · {value}")),
                                    choice
                                        .variant
                                        .as_ref()
                                        .map_or_else(String::new, |value| format!(" · {value}"))
                                )
                            },
                        );
                        let detail = if nonempty {
                            format!("{detail}\n\nSend this optional message:\n{input}")
                        } else {
                            detail
                        };
                        (
                            "Open a BTW side chat?",
                            detail,
                            Operation::SideChat {
                                message: input,
                                model: choice,
                            },
                        )
                    }
                    Tab::Parent if nonempty && no_revert => {
                        let Some(parent) = editor.parent() else {
                            return;
                        };
                        (
                            "Send this message to the parent Session?",
                            format!("{parent}\n\n{input}"),
                            Operation::MessageParent(input),
                        )
                    }
                    Tab::Assist if matches!(editor.owner, Owner::NewChat(_)) => (
                        "Create a Session to generate a prompt draft?",
                        "No message is sent. Review the generated draft before submitting it."
                            .into(),
                        Operation::CreateSession,
                    ),
                    Tab::Undo
                        if self
                            .state
                            .chat
                            .session
                            .as_ref()
                            .is_some_and(|row| row.status_known && !row.running) =>
                    {
                        let Some(undo) = &editor.undo else {
                            return;
                        };
                        let detail = "Stage the previous turn’s revert and put its message back in the composer. This replaces the current draft.".into();
                        (
                            "Undo the selected turn?",
                            detail,
                            Operation::StageUndo {
                                message_id: undo.id.clone(),
                                previous: undo.previous.clone(),
                            },
                        )
                    }
                    _ => return,
                };
                self.confirm_tool(title, &detail, operation, window, cx);
            }
            Event::Submit => {}
        }
    }

    fn confirm_tool(
        &mut self,
        title: &str,
        detail: &str,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        self.prompt(
            title,
            &view::safe_text(detail),
            &["Cancel", "Confirm"],
            window,
            cx,
            move |root, _, _| root.start_tool(operation),
        );
    }

    fn use_tool_draft(&mut self, text: String, window: &mut Window, cx: &mut App) {
        if self.draft.locked()
            || !self
                .tools
                .as_ref()
                .is_some_and(|editor| editor.current(&self.state))
        {
            return;
        }
        self.draft.edit(text);
        self.draft_sync = true;
        self.caret = self.draft.text().encode_utf16().count();
        self.close_tools(window, cx);
        window.focus(&self.composer.focus_handle(cx), cx);
    }

    pub(super) fn tools_panel(&self, window: &mut Window, _: &mut App) -> AnyElement {
        let Some(editor) = &self.tools else {
            return div().into_any_element();
        };
        let palette = self.window_palette(window);
        let tx = self.sender.clone();
        let buttons = ToolControls {
            palette,
            emit: Rc::new(move |event| {
                let _ = tx.try_send(Action::Tool(event));
            }),
        };
        let busy = editor.busy();
        let can_write = editor.can_write(&self.state, &self.draft);
        let has_session = matches!(editor.owner, Owner::Session(_));
        let can_submit_work =
            can_write && view::visible(&self.state.chat.revert, editor.revision) == Some(&None);
        let mut content = column()
            .when(
                editor.tab != Tab::Draft && editor.tab.screen().is_none(),
                |body| body.child(panels::caps(editor.tab.label(), palette)),
            )
            .when_some(editor.error.as_deref(), |body, error| {
                body.child(
                    super::companion::status(error, true).text_color(rgb(palette.danger_ink)),
                )
            })
            .when_some(editor.notice.as_deref(), |body, note| {
                body.child(
                    super::companion::status(note, false).text_color(rgb(palette.secondary_ink)),
                )
            })
            .when(busy, |body| {
                body.child(
                    div()
                        .id("session-tool-working")
                        .role(Role::Status)
                        .text_color(rgb(palette.current_ink))
                        .child(if editor.editing_external {
                            "Waiting for the external editor…"
                        } else {
                            "Working…"
                        }),
                )
            })
            .when(
                has_session
                    && view::visible(&self.state.chat.revert, editor.revision)
                        .is_some_and(Option::is_some),
                |body| body.child("Resolve the staged revert before submitting new Session work."),
            )
            .when_some(
                editor.parent().filter(|_| editor.tab == Tab::Parent),
                |body, parent| body.child(format!("Target parent Session: {parent}")),
            )
            .when_some(
                editor
                    .input
                    .as_ref()
                    .filter(|_| !matches!(editor.tab, Tab::SideChat | Tab::Manage | Tab::Goal)),
                |body, input| {
                    body.child(panels::caps(editor.field().unwrap_or_default(), palette))
                        .child(
                            panels::field_frame(input.view().into_any_element(), palette)
                                .max_w_full()
                                .when(editor.tab == Tab::PromptMap, |frame| frame.h(px(38.)))
                                .when(editor.tab != Tab::PromptMap, |frame| {
                                    frame.h(px(130.)).py_2()
                                }),
                        )
                },
            );
        let nonempty = editor.input.is_some() && !editor.text().trim().is_empty();
        match editor.tab {
            Tab::Manage => {
                let dirs = view::visible(&self.state.chat.directories, editor.revision)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let has_revert = view::visible(&self.state.chat.revert, editor.revision)
                    .is_some_and(Option::is_some);
                content = content.child(manage::render(
                    editor.record(&self.state),
                    dirs,
                    &editor.text(),
                    editor.move_directory.as_deref(),
                    has_revert,
                    can_write,
                    editor.input.as_ref().map(|input| {
                        panels::field_frame(input.view().into_any_element(), palette)
                            .max_w_full()
                            .h(px(38.))
                            .into_any_element()
                    }),
                    &buttons,
                ));
            }
            Tab::Pending => {
                if let Some(item) = &editor.pending_edit {
                    let current = pending::current(&self.state, item);
                    content = content.when(!current && !busy, |body| body.child("That message changed or left the queue. Copy your changes before closing."))
                        .child(div().flex().gap_2().child(buttons.primary_action_id(
                            "pending-save-edit".into(), if busy { "Saving…" } else { "Save changes" },
                            current && !busy && editor.error.is_none() && !self.state.chat.pending_input_busy && nonempty && editor.text() != item.text,
                            Event::SavePending,
                        )).child(buttons.action_id("pending-cancel-edit".into(), "Cancel", !busy, Event::CancelPending)));
                } else {
                    content = content
                        .child(pending::render(&self.state, self.draft.locked(), &buttons))
                        .child(div().flex().gap_2().child(buttons.action_id(
                            "pending-add-draft".into(),
                            "Add draft",
                            !busy && can_submit_work && queueable(&self.draft).is_some(),
                            Event::AddDraft,
                        )));
                }
            }
            Tab::PromptMap => {
                content = content.child(prompt_map::render(
                    &self.state,
                    &editor.text(),
                    self.atelier_return.as_ref(),
                    can_write,
                    &buttons,
                ));
            }
            Tab::ToolDetails => {
                content = content.child(tool_details::render(
                    &self.state,
                    editor.tool_filter_failed,
                    editor.tool_turn_filter.as_deref(),
                    editor.selected_tool_call.as_ref(),
                    &buttons,
                ));
            }
            Tab::Recall => {
                content = content.child(recall::render(
                    &self.state,
                    &editor.expanded_recalls,
                    &editor.withheld_recalls,
                    &editor.recall_page,
                    &buttons,
                ));
            }
            Tab::Goal => {
                content = content.child(self.goal_body(editor, &buttons));
            }
            Tab::Shell => {
                let idle = self
                    .state
                    .chat
                    .session
                    .as_ref()
                    .is_some_and(|row| row.status_known && !row.running);
                let placed = matches!(&editor.owner, Owner::Session(owner) if !owner.standalone && !owner.directory.is_empty());
                content = content.when(!idle, |body| body.child("Stop the running response or refresh Session status before starting a shell command."))
                    .when(!placed, |body| body.child("This Session has no working folder for shell commands."))
                    .child(buttons.action("Run shell command", can_submit_work && nonempty && idle && placed, Event::Submit));
            }
            Tab::Editor => {
                content = content.child("Review IDE context here before sending it separately from the composer draft.")
                    .child(buttons.action("Send editor context", can_submit_work && nonempty, Event::Submit));
                match editor.inspection(&self.state) {
                    Some((_, Inspection::Editor { status, selection })) => {
                        content =
                            content.child(div().id("ide-status").role(Role::Status).child(*status));
                        if let Some(selection) = selection {
                            let path = selection["filePath"].as_str().unwrap_or_default();
                            let readable =
                                ycoding_client::editor::context(selection).is_some_and(|text| {
                                    text.encode_utf16().count() <= 200_000 && !text.contains('\0')
                                });
                            content = content
                                .child(title("IDE selection"))
                                .child(view::safe_text(path));
                            for range in selection["ranges"].as_array().into_iter().flatten() {
                                if let Some(text) =
                                    range["text"].as_str().filter(|text| !text.is_empty())
                                {
                                    content = content.child(view::safe_text(text));
                                }
                            }
                            if !readable {
                                content =
                                    content.child("Select less text in the IDE to send it here.");
                            }
                            content = content.child(buttons.action(
                                "Copy selection to context field",
                                readable && !busy && !nonempty && editor.input.is_some(),
                                Event::UseIdeSelection,
                            ));
                        }
                    }
                    Some((_, Inspection::Error(error))) => {
                        let error = view::safe_text(error);
                        content = content.child(crate::gpui_view::spoken(
                            gpui::Role::Alert,
                            error.clone(),
                            error,
                        ))
                    }
                    _ if editor.directory().is_none() => {
                        content = content.child("This Session has no folder for IDE discovery.")
                    }
                    _ => content = content.child("Connecting to IDE…"),
                }
                if let Some(Some(id)) = view::visible(&self.state.chat.revert, editor.revision) {
                    content = content
                        .child(
                            buttons.action(
                                "Commit staged revert",
                                can_write
                                    && self
                                        .state
                                        .chat
                                        .session
                                        .as_ref()
                                        .is_some_and(|row| row.status_known && !row.running),
                                Event::CommitRevert(id.clone()),
                            ),
                        )
                        .child("Use /redo to restore the reverted turns.");
                }
            }
            Tab::Parent => {
                content = content.child(buttons.action(
                    "Send to parent",
                    can_submit_work && nonempty,
                    Event::Submit,
                ))
            }
            Tab::SideChat => {
                let mut message = editor.input.as_ref().map(|input| {
                    column()
                        .gap_1()
                        .child(panels::caps(editor.field().unwrap_or_default(), palette))
                        .child(
                            panels::field_frame(input.view().into_any_element(), palette)
                                .max_w_full()
                                .h(px(38.)),
                        )
                        .scene_probe("side-chat-message")
                });
                if let Owner::Session(owner) = &editor.owner {
                    if let Some(parent_id) = owner.parent_id.as_deref().filter(|_| owner.btw) {
                        content = content.child(
                            card(palette)
                                .child(panels::caps("Parent conversation", palette))
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            shell::mono()
                                                .text_size(px(12.))
                                                .text_color(rgb(palette.secondary_ink))
                                                .child(view::safe_text(parent_id)),
                                        )
                                        .child(buttons.action_id(
                                            "side-chat-return-parent".into(),
                                            "Return to parent",
                                            editor.revision.is_some(),
                                            Event::OpenSession(parent_id.to_owned()),
                                        )),
                                ),
                        );
                    }
                    if !owner.btw {
                        let title = self.state.chat.session.as_ref().map_or_else(
                            || "Session".to_owned(),
                            |row| view::safe_text(&row.title),
                        );
                        content = content.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .pb_3()
                                .border_b_1()
                                .border_color(rgb(palette.divider))
                                .child(
                                    column()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(14.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(palette.ink))
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(rgb(palette.secondary_ink))
                                                .child("Parent conversation"),
                                        ),
                                )
                                .child(buttons.action_id(
                                    "side-chat-parent".into(),
                                    "Open",
                                    true,
                                    Event::Close,
                                )),
                        );
                    }
                    let existing = view::visible(&self.state.sessions, editor.revision)
                        .map(|page| {
                            page.items
                                .iter()
                                .filter(|row| row.parent_id.as_deref() == Some(owner.id.as_str()))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let ids = existing
                        .iter()
                        .map(|row| row.id.as_str())
                        .collect::<Vec<_>>();
                    let chosen = reply_target(&ids, editor.reply_to.as_deref());
                    for child in existing {
                        let label = if child.title.trim().is_empty() {
                            &child.id
                        } else {
                            &child.title
                        };
                        let selected = chosen.as_deref() == Some(child.id.as_str());
                        let mut thread = card(palette).child(
                            div()
                                .text_size(px(12.5))
                                .text_color(rgb(palette.secondary_ink))
                                .child(format!("{} · Side chat", view::safe_text(label))),
                        );
                        if selected {
                            thread = thread.children(message.take());
                        }
                        let actions = div().flex().flex_wrap().gap_2();
                        let actions = if selected {
                            actions.child(buttons.primary_action_id(
                                "side-chat-send".into(),
                                "Send",
                                can_submit_work && nonempty,
                                Event::Reply(child.id.clone()),
                            ))
                        } else {
                            actions.child(buttons.action_id(
                                format!("side-chat-reply-{}", child.id),
                                "Reply here",
                                !busy,
                                Event::ReplyTarget(child.id.clone()),
                            ))
                        };
                        content = content.child(thread.child(actions.child(buttons.action_id(
                            format!("side-chat-open-{}", child.id),
                            "Open",
                            editor.revision.is_some(),
                            Event::OpenSession(child.id.clone()),
                        ))));
                    }
                }
                let first = view::visible(&self.state.sessions, editor.revision).is_none_or(|page| {
                    !page.items.iter().any(|row| {
                        matches!(&editor.owner, Owner::Session(owner) if row.parent_id.as_deref() == Some(owner.id.as_str()))
                    })
                });
                content = content.children(message.take());
                content = content
                    .when(first, |body| body.child(self.side_models(editor, &buttons)))
                    .child(
                        buttons.action(
                            "Open side chat",
                            can_submit_work
                                && editor.input.is_some()
                                && editor
                                    .model
                                    .as_ref()
                                    .is_none_or(|choice| valid_model(&self.state, editor, choice)),
                            Event::Submit,
                        ),
                    );
            }
            Tab::Assist if has_session => {
                if let Some(predict) = editor.assist {
                    content = content.child(if predict {
                        "Choose memory sources, then predict the next prompt."
                    } else {
                        "Choose the purpose and memory sources, then generate a draft."
                    });
                }
                let mut purposes = div()
                    .id("prompt-purpose")
                    .role(Role::Group)
                    .aria_label("Generated prompt purpose")
                    .flex()
                    .gap_1()
                    .flex_wrap();
                for (purpose, label) in [
                    (Purpose::Start, "Start"),
                    (Purpose::Steer, "Steer"),
                    (Purpose::Queue, "Queue"),
                    (Purpose::Goal, "Goal"),
                ] {
                    purposes = purposes.child(buttons.choice(
                        label,
                        editor.purpose == purpose,
                        !busy,
                        Event::Purpose(purpose),
                    ));
                }
                let mut memory = div()
                    .id("prompt-memory")
                    .role(Role::Group)
                    .aria_label("Memory sources")
                    .flex()
                    .gap_1()
                    .flex_wrap();
                for (scope, label) in [
                    (Memory::Repository, "Repository memory"),
                    (Memory::Knowledge, "Shared knowledge"),
                ] {
                    memory = memory.child(buttons.choice(
                        label,
                        editor.memory.contains(&scope),
                        !busy,
                        Event::Memory(scope),
                    ));
                }
                content = content.child(purposes).child(memory).child(
                    div()
                        .flex()
                        .gap_1()
                        .flex_wrap()
                        .child(buttons.action(
                            "Predict next prompt",
                            !busy && editor.input.is_some(),
                            Event::Assist(true),
                        ))
                        .child(buttons.action(
                            "Generate prompt draft",
                            !busy && nonempty,
                            Event::Assist(false),
                        )),
                );
                if let Some((text, _)) = &editor.drafted {
                    content = content
                        .child(title("Generated draft"))
                        .child(view::safe_text(text))
                        .child("Using this draft does not send it or change the Session goal.")
                        .child(buttons.action(
                            "Use draft in composer",
                            !busy && !self.draft.locked(),
                            Event::UseDraft,
                        ));
                }
            }
            Tab::Assist => {
                content = content.child(buttons.action(
                    "Create Session",
                    can_write && editor.input.is_some(),
                    Event::Submit,
                ))
            }
            Tab::Draft => {
                content = content
                    .child(buttons.action(
                        "Apply to composer",
                        !busy && !self.draft.locked() && editor.input.is_some(),
                        Event::Submit,
                    ))
                    .child(buttons.action(
                        "Open external editor",
                        !busy && !self.draft.locked() && editor.directory().is_some(),
                        Event::ExternalEditor,
                    ));
                if editor.directory().is_none() {
                    content = content.child("Choose a working folder to open an external editor.");
                }
            }
            Tab::Terminals => {
                if editor.terminals.is_empty() && !busy && editor.error.is_none() {
                    content = content.child("No terminals are attached to this Session.");
                }
                for item in &editor.terminals {
                    let title = if item.title.is_empty() {
                        &item.command
                    } else {
                        &item.title
                    };
                    let status = match editor.inspection(&self.state) {
                        Some((_, Inspection::Terminal(current)))
                            if editor.selected_terminal.as_deref() == Some(&item.id) =>
                        {
                            if current.running { "running" } else { "exited" }
                        }
                        _ => item.status.as_str(),
                    };
                    let label =
                        view::safe_text(&format!("{title} · {status} · {}", item.directory));
                    content = content.child(buttons.choice(
                        &label,
                        editor.selected_terminal.as_ref() == Some(&item.id),
                        !busy,
                        Event::Terminal(item.id.clone()),
                    ));
                }
                if let Some(item) = &editor.terminal {
                    let command = std::iter::once(item.command.as_str())
                        .chain(item.args.iter().map(String::as_str))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let (status, cols, rows, exit_code) = match editor.inspection(&self.state) {
                        Some((_, Inspection::Terminal(current))) => (
                            if current.running { "running" } else { "exited" },
                            u64::from(current.cols),
                            u64::from(current.rows),
                            current.exit_code,
                        ),
                        _ => (item.status.as_str(), item.cols, item.rows, item.exit_code),
                    };
                    content = content.child(title("Terminal details"))
                        .child(heard_line(view::safe_text(&format!("Command: {command}\nDirectory: {}\nStatus: {status}\nProcess: {}\nSize: {cols} × {rows}", item.directory, item.pid))))
                        .when_some(exit_code, |body, code| body.child(heard_line(format!("Exit code: {code}"))))
                        .child(self.inspector_panel(editor, &buttons));
                }
            }
            Tab::Undo => {
                if let Some(undo) = &editor.undo {
                    let idle = self
                        .state
                        .chat
                        .session
                        .as_ref()
                        .is_some_and(|row| row.status_known && !row.running);
                    content = content
                        .child(view::safe_text(&undo.text))
                        .child(buttons.action(
                            "Stage revert and restore draft",
                            can_write && idle,
                            Event::Submit,
                        ));
                } else if !busy && editor.error.is_none() {
                    content = content.child("No earlier user message is available to undo.");
                }
            }
        }
        let content = motion::enter(content, format!("tool-in-{}", editor.tab.label()));
        if let Some((screen, title)) = editor.tab.screen() {
            let narrow = f32::from(window.viewport_size().width) < 760.;
            return self.tool_page(editor, screen, title, content, buttons, narrow);
        }
        tool_panel(
            &editor.focus,
            tabs(editor),
            editor.tab,
            !busy,
            has_session,
            content,
            buttons,
        )
        .into_any_element()
    }

    fn goal_body(&self, editor: &Editor, buttons: &ToolControls) -> Div {
        let palette = buttons.palette;
        let policy = self.current_companion_policy();
        let goal = policy.and_then(|policy| policy.goal.clone());
        let owner = crate::companion::Owner::current(&self.state);
        let allowed = |change: ui::SessionManage| {
            !editor.busy()
                && owner.as_ref().is_some_and(|owner| {
                    crate::companion::policy_intent(&self.state, owner, change).is_some()
                })
        };
        let update = policy.map(|policy| ui::SessionManage::SetGoal {
            text: editor.text().trim().to_owned(),
            previous: policy.goal.clone(),
            policy_revision: policy.revision,
        });
        let complete = goal
            .clone()
            .map(|(text, status)| ui::SessionManage::CompleteGoal { text, status });
        let clear = goal
            .clone()
            .map(|(text, status)| ui::SessionManage::StopGoal { text, status });
        let (eyebrow, headline) = match &goal {
            Some((text, status)) => (
                match status.as_str() {
                    "active" => "IN PROGRESS",
                    "completed" => "COMPLETE",
                    _ => "GOAL",
                },
                view::safe_text(text),
            ),
            None if policy.is_some() => ("NO GOAL", "Set a goal for this Session".to_owned()),
            None => ("GOAL", "Goal not read yet".to_owned()),
        };
        let can_update = update.clone().is_some_and(&allowed);
        let can_complete = complete.clone().is_some_and(&allowed);
        let can_clear = clear.clone().is_some_and(&allowed);
        let completes = self.current_companion_completes_goal();
        column()
            .gap(px(14.))
            .child(atelier::empty::scenery_banner(
                &atelier::empty::EmptySummary {
                    eyebrow,
                    headline,
                    detail: String::new(),
                    tone: shell::Tone::Idle,
                },
                palette,
                920.,
                false,
            ))
            .when_some(editor.input.as_ref(), |body, input| {
                body.child(panels::caps("Goal", palette)).child(
                    panels::field_frame(input.view().into_any_element(), palette)
                        .max_w_full()
                        .h(px(44.)),
                )
            })
            .when(policy.is_none(), |body| {
                body.child(
                    div()
                        .id("session-goal-status")
                        .role(Role::Status)
                        .text_color(rgb(palette.secondary_ink))
                        .child("Reading Session policy…"),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(buttons.primary_action_id(
                        "session-goal-update".into(),
                        if goal.is_some() {
                            "Update goal"
                        } else {
                            "Set goal"
                        },
                        can_update,
                        update.map_or(Event::Refresh, Event::Manage),
                    ))
                    .when(completes, |row| {
                        row.child(buttons.action_id(
                            "session-goal-complete".into(),
                            "Mark complete",
                            can_complete,
                            complete.map_or(Event::Refresh, Event::Manage),
                        ))
                    })
                    .child(buttons.action_id(
                        "session-goal-clear".into(),
                        "Clear",
                        can_clear,
                        clear.map_or(Event::Refresh, Event::Manage),
                    )),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child("The agent also marks a goal complete after it verifies the result."),
            )
    }

    fn tool_page(
        &self,
        editor: &Editor,
        screen: usize,
        title: &'static str,
        content: AnyElement,
        buttons: ToolControls,
        narrow: bool,
    ) -> AnyElement {
        let palette = buttons.palette;
        let busy = editor.busy();
        let header = div()
            .flex()
            .flex_wrap()
            .items_end()
            .justify_between()
            .gap_3()
            .child(
                column()
                    .gap(px(8.))
                    .child(panels::caps("Session tools", palette))
                    .child(
                        div()
                            .id("session-tool-title")
                            .role(Role::Heading)
                            .aria_label(title)
                            .text_size(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .child(title),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(
                        editor.error.is_some() && matches!(editor.owner, Owner::Session(_)),
                        |actions| {
                            actions.child(buttons.action(
                                "Refresh Session state",
                                !busy,
                                Event::Refresh,
                            ))
                        },
                    )
                    .child(self.button("session-tool-palette", "\u{2318}", None, Action::Palette)),
            );
        let escape = buttons.emit.clone();
        let body = div()
            .id("session-tools")
            .scene_probe("session-tools")
            .debug_selector(|| "session-tools".into())
            .role(Role::Dialog)
            .aria_label("Session actions")
            .track_focus(&editor.focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .on_key_down(
                move |event, window, cx| match event.keystroke.key.as_str() {
                    "escape" => {
                        escape(Event::Close);
                        cx.stop_propagation();
                    }
                    "tab" => {
                        if event.keystroke.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                },
            )
            .child(
                div()
                    .id("session-tool-content")
                    .debug_selector(|| "session-tool-body".into())
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_y_scroll()
                    .p(px(if narrow { 16. } else { 48. }))
                    .child(
                        column()
                            .w_full()
                            .max_w(px(920.))
                            .mx_auto()
                            .gap(px(24.))
                            .child(header)
                            .child(content)
                            .when(screen == 80, |page| {
                                page.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_2()
                                        .child(self.button(
                                            "recall-memory-settings",
                                            "Memory settings",
                                            None,
                                            Action::OpenScreen(55),
                                        ))
                                        .child(self.button(
                                            "recall-view-context",
                                            "View context",
                                            None,
                                            Action::OpenScreen(14),
                                        )),
                                )
                            }),
                    ),
            );
        div()
            .flex()
            .size_full()
            .min_h_0()
            .when(!narrow, |page| {
                page.child(self.access_nav(screen, false, palette))
            })
            .child(body)
            .into_any_element()
    }

    fn inspector_panel(&self, editor: &Editor, buttons: &ToolControls) -> AnyElement {
        let status = |text: &str| {
            div()
                .id("terminal-status")
                .role(Role::Status)
                .child(text.to_owned())
        };
        let Some((token, inspection)) = editor.inspection(&self.state) else {
            return status("Opening terminal output…").into_any_element();
        };
        let Inspection::Terminal(terminal) = inspection else {
            return match inspection {
                Inspection::Error(error) => status(&view::safe_text(error)),
                _ => status("Opening terminal output…"),
            }
            .into_any_element();
        };
        let epoch = terminal.epoch;
        let command = |command| Event::TerminalInput(token, epoch, command);
        let control = terminal.synchronized && terminal.owner == TerminalOwner::User;
        let sender = self.sender.clone();
        let focus = editor.terminal_focus.clone();
        let contents = view::safe_text(&terminal.contents);
        let viewport = terminal_screen(
            &focus,
            &editor.terminal_scroll,
            contents.clone(),
            control,
            buttons.palette,
            move |command| {
                let _ = sender.try_send(Action::Tool(Event::TerminalInput(token, epoch, command)));
            },
        );
        let controls = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(buttons.action(
                "Take control",
                terminal.synchronized && terminal.owner != TerminalOwner::User,
                command(TerminalCommand::Control(Control::Take)),
            ))
            .child(buttons.action(
                "Pause control",
                control,
                command(TerminalCommand::Control(Control::Pause)),
            ))
            .child(buttons.action(
                "Resume agent",
                terminal.synchronized && terminal.owner == TerminalOwner::Paused,
                command(TerminalCommand::Control(Control::Agent)),
            ))
            .child(buttons.action(
                "Fit terminal to pane",
                control,
                Event::FitTerminal(token, epoch),
            ))
            .child(buttons.action(
                "Scroll up",
                !contents.is_empty(),
                command(TerminalCommand::Scroll(12)),
            ))
            .child(buttons.action(
                "Scroll down",
                !contents.is_empty(),
                command(TerminalCommand::Scroll(-12)),
            ))
            .child(buttons.action(
                "Copy screen output",
                !contents.is_empty(),
                Event::CopyTerminal(token),
            ));
        column().child(status(&terminal.status))
            .child(match terminal.owner { TerminalOwner::Agent => "Agent control", TerminalOwner::User => "User control", TerminalOwner::Paused => "Control paused" })
            .when(control, |body| body.child("Focus the terminal to type. Ctrl+] pauses control and returns keyboard navigation."))
            .child(viewport).child(controls).into_any_element()
    }

    fn side_models(&self, editor: &Editor, buttons: &ToolControls) -> Div {
        let mut panel = column().child("The side chat inherits the parent model and profile unless you choose another model.")
            .child(buttons.choice("Inherit parent model", editor.model.is_none(), !editor.busy(), Event::Model(None)));
        let Some(catalog) = side_catalog(&self.state, editor) else {
            return match &self.state.models {
                Read::Failed(error) => panel.child(view::safe_text(error)),
                _ => panel.child("Reading side-chat models…"),
            };
        };
        let enabled = !editor.busy();
        let mut models = div().flex().flex_wrap().gap_1();
        for row in crate::model_picker::rows(&catalog.items, &[], "") {
            let item = row.item;
            if !item.enabled && item.profiles.is_empty() {
                continue;
            }
            let selected = editor
                .model
                .as_ref()
                .and_then(|choice| {
                    catalog
                        .items
                        .iter()
                        .find(|candidate| candidate.identity == choice.identity)
                })
                .is_some_and(|candidate| {
                    candidate.identity.provider_id == item.identity.provider_id
                        && crate::model_picker::family(candidate)
                            == crate::model_picker::family(item)
                });
            let label = view::safe_text(&format!(
                "{} · {}",
                crate::model_picker::display_name(&catalog.items, item),
                item.identity.provider_id
            ));
            models = models.child(buttons.choice(
                &label,
                selected,
                enabled,
                Event::Model(Some(item.identity.clone())),
            ));
        }
        panel = panel.child(models);
        if let Some(choice) = &editor.model
            && let Some(item) = catalog
                .items
                .iter()
                .find(|item| item.identity == choice.identity)
        {
            panel = side_model_options(panel, &catalog.items, item, choice, enabled, buttons);
        }
        panel
    }
}

fn side_model_options(
    mut panel: Div,
    items: &[ui::ModelItem],
    item: &ui::ModelItem,
    choice: &ui::ModelChoice,
    enabled: bool,
    buttons: &ToolControls,
) -> Div {
    let mut speeds = crate::model_picker::speeds(
        items,
        item,
        choice.profile.as_deref(),
        choice.variant.as_deref(),
    )
    .peekable();
    if speeds.peek().is_some() {
        let mut options = div().flex().flex_wrap().gap_1();
        for (label, active, next) in speeds {
            options = options.child(buttons.choice(label, active, enabled, Event::Speed(next)));
        }
        panel = panel
            .child("Model speed")
            .child(options.id("session-tool-speeds"));
    }
    let mut profiles = div().flex().flex_wrap().gap_1();
    if item.enabled {
        profiles = profiles.child(buttons.choice(
            "Default profile",
            choice.profile.is_none(),
            enabled,
            Event::Profile(None),
        ));
    }
    for profile in &item.profiles {
        profiles = profiles.child(buttons.choice(
            &view::safe_text(&profile.name),
            choice.profile.as_ref() == Some(&profile.name),
            enabled,
            Event::Profile(Some(profile.name.clone())),
        ));
    }
    panel = panel.child(profiles.id("session-tool-profiles"));
    if let Some(variants) = view::variants(item, choice.profile.as_deref()) {
        let mut options = div().flex().flex_wrap().gap_1().child(buttons.choice(
            "Default reasoning effort",
            choice.variant.is_none(),
            enabled,
            Event::Variant(None),
        ));
        for variant in variants {
            options = options.child(buttons.choice(
                &view::safe_text(&variant),
                choice.variant.as_ref() == Some(&variant),
                enabled,
                Event::Variant(Some(variant)),
            ));
        }
        panel = panel.child(options.id("session-tool-efforts"));
    }
    panel
}

fn terminal_screen(
    focus: &FocusHandle,
    scroll: &ScrollHandle,
    contents: String,
    control: bool,
    palette: ShellPalette,
    action: impl Fn(TerminalCommand) + 'static,
) -> impl IntoElement {
    let focus = focus.clone();
    let contents = gpui::SharedString::from(contents);
    div()
        .id("terminal-screen")
        .role(gpui::Role::Terminal)
        .aria_label("Terminal output and keyboard input")
        .aria_value(crate::gpui_view::said(contents.clone()))
        .track_focus(&focus)
        .tab_stop(true)
        .focus_visible(move |style| {
            style
                .border_color(rgb(palette.focus))
                .shadow(shell::glow(palette))
        })
        .border_1()
        .border_color(rgb(palette.field_edge))
        .rounded(px(6.))
        .bg(rgb(palette.recess))
        .text_color(rgb(palette.ink))
        .font_family(TERMINAL_FONT)
        .text_size(px(TERMINAL_GLYPH))
        .line_height(px(TERMINAL_ROW))
        .whitespace_nowrap()
        .overflow_scroll()
        .track_scroll(scroll)
        .h(px(290.))
        .child(contents)
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx)
        })
        .on_key_down(move |event, _, cx| {
            let key = &event.keystroke;
            let mods = key.modifiers;
            let text = key.key_char.clone();
            let command = if mods.shift
                && !mods.control
                && !mods.platform
                && !mods.alt
                && matches!(key.key.as_str(), "pageup" | "pagedown")
            {
                let lines = if key.key == "pageup" { 16 } else { -16 };
                TerminalCommand::Scroll(lines)
            } else if control && mods.control && !mods.platform && !mods.alt && key.key == "]" {
                TerminalCommand::Control(Control::Pause)
            } else if control && mods.platform && !mods.control && !mods.alt && key.key == "v" {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    return;
                };
                TerminalCommand::Paste(text)
            } else if control && !mods.platform {
                TerminalCommand::Key {
                    key: key.key.clone(),
                    text,
                    control: mods.control,
                    alt: mods.alt,
                    shift: mods.shift,
                }
            } else {
                return;
            };
            action(command);
            cx.stop_propagation();
        })
}

fn tabs(editor: &Editor) -> &[Tab] {
    if matches!(editor.tab, Tab::Draft | Tab::Undo) || matches!(editor.owner, Owner::NewChat(_)) {
        return &[];
    }
    if editor.parent().is_some() {
        &[
            Tab::Manage,
            Tab::Pending,
            Tab::PromptMap,
            Tab::ToolDetails,
            Tab::Recall,
            Tab::Shell,
            Tab::Editor,
            Tab::SideChat,
            Tab::Parent,
            Tab::Assist,
            Tab::Terminals,
        ]
    } else {
        &[
            Tab::Manage,
            Tab::Pending,
            Tab::PromptMap,
            Tab::ToolDetails,
            Tab::Recall,
            Tab::Shell,
            Tab::Editor,
            Tab::SideChat,
            Tab::Assist,
            Tab::Terminals,
        ]
    }
}

fn reply_target(ids: &[&str], chosen: Option<&str>) -> Option<String> {
    ids.iter()
        .find(|id| Some(**id) == chosen)
        .or_else(|| ids.first())
        .map(|id| (*id).to_owned())
}

fn queueable(draft: &DraftEditor) -> Option<String> {
    let text = draft.text();
    (!draft.locked()
        && draft.images().is_empty()
        && draft.pastes().is_empty()
        && draft.picks().is_empty()
        && !text.trim().is_empty()
        && !text.starts_with('/'))
    .then(|| text.to_owned())
}

fn side_catalog<'a>(state: &'a State, editor: &Editor) -> Option<&'a ui::ModelCatalog> {
    let Owner::Session(owner) = &editor.owner else {
        return None;
    };
    view::visible(&state.models, editor.revision).filter(
        |catalog| matches!(&catalog.source, ui::ModelSource::Session(id) if id == &owner.id),
    )
}

fn valid_model(state: &State, editor: &Editor, choice: &ui::ModelChoice) -> bool {
    side_catalog(state, editor).is_some_and(|catalog| {
        catalog.items.iter().any(|item| {
            item.identity == choice.identity
                && view::variants(item, choice.profile.as_deref()).is_some_and(|variants| {
                    choice
                        .variant
                        .as_ref()
                        .is_none_or(|variant| variants.contains(variant))
                })
        })
    })
}

struct ToolControls {
    palette: ShellPalette,
    emit: Rc<dyn Fn(Event)>,
}

#[derive(Clone, Copy)]
enum ButtonTone {
    Quiet,
    Primary,
    Danger,
}

pub(super) fn card(palette: ShellPalette) -> Div {
    shell::paper(div(), palette)
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .min_w_0()
        .w_full()
}

pub(super) fn offline_card(reason: &str, palette: ShellPalette) -> Div {
    card(palette)
        .child(status_badge("Offline", palette.warning_ink, palette))
        .child(crate::gpui_view::says(
            div(),
            gpui::Role::Status,
            reason.to_owned(),
        ))
}

pub(super) fn status_badge(text: &str, color: u32, palette: ShellPalette) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(2.))
        .rounded(px(tokens::RADIUS_DETAIL))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.recess))
        .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(rgb(color)))
        .child(crate::gpui_view::says(
            shell::mono().text_size(px(11.)).text_color(rgb(color)),
            gpui::Role::Label,
            view::safe_text(text),
        ))
}

pub(super) fn heard_line(text: String) -> gpui::Stateful<Div> {
    crate::gpui_view::says(div(), gpui::Role::Label, text)
}

pub(super) fn read_failed(error: &str, palette: ShellPalette) -> Div {
    card(palette)
        .child(status_badge("Read failed", palette.danger_ink, palette))
        .child(crate::gpui_view::says(
            div()
                .text_size(px(12.5))
                .text_color(rgb(palette.danger_ink)),
            gpui::Role::Alert,
            view::safe_text(error),
        ))
}

pub(super) fn code_well(text: String, palette: ShellPalette) -> gpui::Stateful<Div> {
    let shown = view::safe_text(&text);
    let element = shell::mono()
        .w_full()
        .min_w_0()
        .p_3()
        .rounded(px(tokens::RADIUS_CONTROL))
        .bg(rgb(palette.recess))
        .border_1()
        .border_color(rgb(palette.field_edge))
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(palette.ink));
    crate::gpui_view::says(element, gpui::Role::Label, shown)
}

impl ToolControls {
    fn action(&self, label: &str, enabled: bool, event: Event) -> AnyElement {
        self.button(label, None, enabled, event)
    }

    fn action_id(&self, id: String, label: &str, enabled: bool, event: Event) -> AnyElement {
        self.button_with_id(id, label, None, enabled, ButtonTone::Quiet, event)
    }

    fn primary_action_id(
        &self,
        id: String,
        label: &str,
        enabled: bool,
        event: Event,
    ) -> AnyElement {
        self.button_with_id(id, label, None, enabled, ButtonTone::Primary, event)
    }

    fn danger_action_id(&self, id: String, label: &str, enabled: bool, event: Event) -> AnyElement {
        self.button_with_id(id, label, None, enabled, ButtonTone::Danger, event)
    }

    fn choice(&self, label: &str, active: bool, enabled: bool, event: Event) -> AnyElement {
        self.button(label, Some(active), enabled, event)
    }

    fn choice_id(
        &self,
        id: String,
        label: &str,
        active: bool,
        enabled: bool,
        event: Event,
    ) -> AnyElement {
        self.button_with_id(id, label, Some(active), enabled, ButtonTone::Quiet, event)
    }

    fn disclosure_id(
        &self,
        id: String,
        text: String,
        name: String,
        open: bool,
        event: Event,
    ) -> AnyElement {
        let emit = self.emit.clone();
        let button = gpui_view::action_button(
            id,
            text,
            name,
            Some(open),
            Rc::new(move || emit(event.clone())),
        );
        panels::choice(button, open, self.palette)
            .whitespace_normal()
            .h_auto()
            .min_h(px(28.))
            .self_start()
            .max_w_full()
            .into_any_element()
    }

    fn button(
        &self,
        label: &str,
        selected: Option<bool>,
        enabled: bool,
        event: Event,
    ) -> AnyElement {
        let id = match &event {
            Event::Terminal(id) => format!("session-tool-terminal-{id}"),
            Event::Model(Some(identity)) => format!(
                "session-tool-model-{}-{}",
                identity.provider_id, identity.id
            ),
            _ => format!("session-tool-{label}"),
        };
        self.button_with_id(id, label, selected, enabled, ButtonTone::Quiet, event)
    }

    fn button_with_id(
        &self,
        id: String,
        label: &str,
        selected: Option<bool>,
        enabled: bool,
        tone: ButtonTone,
        event: Event,
    ) -> AnyElement {
        if enabled {
            let emit = self.emit.clone();
            let button = gpui_view::action_button(
                id,
                label.into(),
                label.into(),
                selected,
                Rc::new(move || emit(event.clone())),
            );
            if let Some(active) = selected {
                panels::choice(button, active, self.palette)
                    .whitespace_normal()
                    .h_auto()
                    .min_h(px(28.))
            } else {
                match tone {
                    ButtonTone::Quiet => shell::text_action(button, self.palette),
                    ButtonTone::Primary => {
                        let palette = self.palette;
                        shell::text_action(
                            button,
                            ShellPalette {
                                hover: palette.accent_solid_hover,
                                selected: palette.accent_solid_hover,
                                ..palette
                            },
                        )
                        .bg(rgb(palette.accent_solid))
                        .text_color(rgb(palette.on_accent))
                    }
                    ButtonTone::Danger => {
                        let palette = self.palette;
                        shell::text_action(button, palette)
                            .text_color(rgb(palette.danger_ink))
                            .border_color(rgb(palette.danger_ink))
                    }
                }
            }
            .into_any_element()
        } else {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(format!("{label}, unavailable"))
                .text_color(rgb(self.palette.tertiary_ink))
                .min_h(px(32.))
                .flex()
                .items_center()
                .when_some(selected, |button, selected| {
                    button.aria_toggled(if selected {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                })
                .px_2()
                .py_1()
                .child(label.to_owned())
                .into_any_element()
        }
    }
}

fn tool_panel(
    focus: &FocusHandle,
    tabs: &[Tab],
    selected: Tab,
    enabled: bool,
    refresh: bool,
    content: AnyElement,
    buttons: ToolControls,
) -> impl IntoElement {
    let name = if selected == Tab::Draft {
        selected.label()
    } else {
        "Session actions"
    };
    let mut navigation = div()
        .id("session-tool-tabs")
        .role(Role::Group)
        .aria_label("Session action")
        .flex()
        .flex_col()
        .w(px(184.))
        .flex_none()
        .min_h_0()
        .overflow_y_scroll()
        .gap_1();
    for &tab in tabs {
        navigation = navigation.child(buttons.choice(
            tab.label(),
            selected == tab,
            enabled,
            Event::Tab(tab),
        ));
    }
    let escape = buttons.emit.clone();
    let palette = buttons.palette;
    div().size_full().flex().flex_col().p_4().child(
        shell::overlay(div(), palette)
            .relative()
            .id("session-tools")
            .scene_probe("session-tools")
            .debug_selector(|| "session-tools".into())
            .role(Role::Dialog)
            .aria_label(name.to_owned())
            .track_focus(focus)
            .w_full()
            .max_w(px(880.))
            .mx_auto()
            .flex_1()
            .flex()
            .flex_col()
            .min_h_0()
            .gap_3()
            .on_key_down(
                move |event, window, cx| match event.keystroke.key.as_str() {
                    "escape" => {
                        escape(Event::Close);
                        cx.stop_propagation();
                    }
                    "tab" => {
                        if event.keystroke.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                },
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_6()
                    .pr(px(104.))
                    .pt_4()
                    .min_h(px(52.))
                    .child(
                        div()
                            .pl_3()
                            .border_l_2()
                            .border_color(rgb(palette.accent_graphic))
                            .text_size(px(18.))
                            .text_color(rgb(palette.ink))
                            .child(name.to_owned()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .border_t_1()
                    .border_color(rgb(palette.divider))
                    .when(!tabs.is_empty(), |row| {
                        row.child(
                            navigation
                                .p_3()
                                .bg(rgb(palette.chrome))
                                .border_r_1()
                                .border_color(rgb(palette.divider)),
                        )
                    })
                    .child(
                        div()
                            .id("session-tool-content")
                            .debug_selector(|| "session-tool-body".into())
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_y_scroll()
                            .p_4()
                            .child(content),
                    ),
            )
            .when(refresh, |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_none()
                        .justify_end()
                        .px_6()
                        .py_2()
                        .bg(rgb(palette.chrome))
                        .border_t_1()
                        .border_color(rgb(palette.divider))
                        .child(buttons.action("Refresh Session state", enabled, Event::Refresh)),
                )
            })
            .child(div().absolute().right_6().top_4().child(buttons.action(
                "Close",
                true,
                Event::Close,
            ))),
    )
}

fn keeps_place(tab: Tab, owner: &Owner, state: &State) -> bool {
    tab == Tab::Recall
        && state.page == Page::Chat
        && matches!(owner, Owner::Session(owner) if state.chat.selected_session.as_ref() == Some(&owner.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reconnect_keeps_the_recall_view_of_the_same_session_and_no_other_sheet() {
        let owner = Owner::Session(crate::session_tools::Session {
            id: "ses_a".into(),
            directory: "/work".into(),
            workspace_id: None,
            parent_id: None,
            btw: false,
            standalone: false,
        });
        let mut state = ui::State {
            page: ui::Page::Chat,
            ..ui::State::default()
        };
        state.connection.phase = ui::ConnectionPhase::Reconnecting;
        state.chat.selected_session = Some("ses_a".into());
        assert!(keeps_place(Tab::Recall, &owner, &state));
        assert!(!keeps_place(Tab::Manage, &owner, &state));
        state.chat.selected_session = Some("ses_b".into());
        assert!(!keeps_place(Tab::Recall, &owner, &state));
        state.chat.selected_session = None;
        assert!(!keeps_place(Tab::Recall, &owner, &state));
    }

    #[test]
    fn a_reply_keeps_its_chosen_side_chat_and_only_a_plain_draft_queues() {
        assert_eq!(reply_target(&["a", "b"], Some("b")), Some("b".into()));
        assert_eq!(reply_target(&["a", "b"], Some("gone")), Some("a".into()));
        assert_eq!(reply_target(&[], None), None);
        let mut draft = DraftEditor::default();
        assert_eq!(queueable(&draft), None);
        draft.edit("Run the voice tests".into());
        assert_eq!(queueable(&draft), Some("Run the voice tests".into()));
        draft.edit("/pending".into());
        assert_eq!(queueable(&draft), None);
    }

    #[gpui::test]
    fn an_offline_session_tool_says_why_to_a_screen_reader(cx: &mut gpui::TestAppContext) {
        struct Offline;
        impl Render for Offline {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let state = State::default();
                let buttons = ToolControls {
                    palette: presentation::shell_palette("dark", true),
                    emit: Rc::new(|_| {}),
                };
                column()
                    .child(pending::render(&state, false, &buttons))
                    .child(tool_details::render(&state, false, None, None, &buttons))
                    .child(prompt_map::render(&state, "", None, true, &buttons))
            }
        }
        crate::gpui_view::spoken_log::take();
        let (_, cx) = cx.add_window_view(|_, _| Offline);
        cx.run_until_parked();
        let names = crate::gpui_view::spoken_log::names();
        for reason in [
            "Reconnect to inspect or modify the pending message queue.",
            "Reconnect to inspect tool inputs, outputs, and statuses.",
            "Reconnect to inspect turns in the Prompt map.",
        ] {
            assert!(
                names.iter().any(|name| name == reason),
                "{reason}: {names:?}"
            );
        }
    }

    #[test]
    fn a_refusal_line_is_named_for_accessibility_by_its_text() {
        use gpui::{Element as _, IntoElement as _};
        for (text, error, role) in [
            (
                "Nothing was undone. Not restored: the folder is not a Git repository",
                true,
                Role::Alert,
            ),
            ("Pending message updated.", false, Role::Status),
        ] {
            let line = crate::gpui_host::companion::status(text, error).into_element();
            assert_eq!(line.a11y_role(), Some(role));
            let mut node = gpui::accesskit::Node::new(role);
            line.write_a11y_info(&mut node);
            assert_eq!(node.label(), Some(text));
        }
    }

    #[gpui::test]
    fn terminal_screen_keys_require_user_control(cx: &mut gpui::TestAppContext) {
        struct Screen {
            focus: FocusHandle,
            scroll: ScrollHandle,
            control: bool,
            sent: Rc<RefCell<Vec<TerminalCommand>>>,
        }
        impl Render for Screen {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let sent = self.sent.clone();
                terminal_screen(
                    &self.focus,
                    &self.scroll,
                    "Synthetic replay".into(),
                    self.control,
                    presentation::shell_palette("dark", true),
                    move |command| sent.borrow_mut().push(command),
                )
            }
        }
        for control in [false, true] {
            let sent = Rc::new(RefCell::new(Vec::new()));
            let output = sent.clone();
            let (_, cx) = cx.add_window_view(move |window, cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                Screen {
                    focus,
                    scroll: ScrollHandle::new(),
                    control,
                    sent: output,
                }
            });
            cx.simulate_keystrokes("x enter");
            let trace = sent.borrow();
            let keys: Vec<&str> = trace
                .iter()
                .filter_map(|command| match command {
                    TerminalCommand::Key { key, .. } => Some(key.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                keys,
                if control {
                    &["x", "enter"][..]
                } else {
                    &[][..]
                }
            );
        }
    }

    #[gpui::test]
    fn a_profile_named_like_a_reasoning_effort_keeps_two_side_chat_buttons_apart(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture;

        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::gpui_view::node_log::take();
                let identity = ui::ModelIdentity {
                    id: "model".into(),
                    provider_id: "provider".into(),
                };
                let item = ui::ModelItem {
                    identity: identity.clone(),
                    name: "Model".into(),
                    enabled: true,
                    context_limit: 1,
                    variants: vec!["high".into()],
                    profiles: vec![ui::ModelProfile {
                        name: "high".into(),
                        active: true,
                        variants: vec!["high".into()],
                    }],
                    speed: None,
                };
                let choice = ui::ModelChoice {
                    identity,
                    profile: None,
                    variant: None,
                };
                let buttons = ToolControls {
                    palette: presentation::shell_palette("dark", true),
                    emit: Rc::new(|_| {}),
                };
                side_model_options(
                    div(),
                    std::slice::from_ref(&item),
                    &item,
                    &choice,
                    true,
                    &buttons,
                )
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| Fixture);
        cx.run_until_parked();
        let nodes = crate::gpui_view::node_log::take();
        let shared = nodes
            .iter()
            .filter(|node| node.contains("session-tool-high"))
            .count();
        assert_eq!(shared, 2, "{nodes:?}");
        let distinct: std::collections::HashSet<_> = nodes.iter().collect();
        assert_eq!(distinct.len(), nodes.len(), "{nodes:?}");
    }

    #[gpui::test]
    fn session_tool_dialog_keys_select_tools_and_cancel(cx: &mut gpui::TestAppContext) {
        struct Dialog {
            focus: FocusHandle,
            selected: Rc<RefCell<Vec<Tab>>>,
            cancelled: Rc<RefCell<bool>>,
        }
        impl Render for Dialog {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let selected = self.selected.clone();
                let cancelled = self.cancelled.clone();
                tool_panel(
                    &self.focus,
                    &[
                        Tab::Shell,
                        Tab::Editor,
                        Tab::SideChat,
                        Tab::Parent,
                        Tab::Assist,
                        Tab::Terminals,
                    ],
                    Tab::Assist,
                    true,
                    true,
                    div().into_any_element(),
                    ToolControls {
                        palette: presentation::shell_palette("dark", true),
                        emit: Rc::new(move |event| match event {
                            Event::Tab(tab) => selected.borrow_mut().push(tab),
                            Event::Close => *cancelled.borrow_mut() = true,
                            _ => panic!("Unexpected action"),
                        }),
                    },
                )
            }
        }
        let selected = Rc::new(RefCell::new(Vec::new()));
        let cancelled = Rc::new(RefCell::new(false));
        let (tabs, close) = (selected.clone(), cancelled.clone());
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Dialog {
                focus,
                selected: tabs,
                cancelled: close,
            }
        });
        cx.run_until_parked();
        let sheet = cx
            .debug_bounds("session-tools")
            .expect("Session action sheet");
        let body = cx
            .debug_bounds("session-tool-body")
            .expect("scrolling body");
        let close = cx.debug_bounds("session-tool-Close").expect("Close action");
        assert!(sheet.size.width <= px(880.));
        assert!(sheet.top() <= close.top() && close.bottom() < body.top());
        assert!(body.bottom() <= sheet.bottom());
        cx.simulate_keystrokes(
            "tab enter tab space tab enter tab space tab enter tab space escape",
        );
        assert_eq!(
            &*selected.borrow(),
            &[
                Tab::Shell,
                Tab::Editor,
                Tab::SideChat,
                Tab::Parent,
                Tab::Assist,
                Tab::Terminals
            ]
        );
        assert!(*cancelled.borrow());
    }

    #[test]
    fn session_tool_tabs_expose_distinct_73_75_78_79_80_workflows() {
        for tab in [
            Tab::Manage,
            Tab::Pending,
            Tab::PromptMap,
            Tab::ToolDetails,
            Tab::Recall,
        ] {
            assert!(!tab.holds_draft(), "{tab:?} must not block screen jumps");
        }
        for tab in [
            Tab::Shell,
            Tab::Editor,
            Tab::SideChat,
            Tab::Parent,
            Tab::Assist,
            Tab::Draft,
        ] {
            assert!(tab.holds_draft(), "{tab:?} must preserve unsent drafts");
        }
        assert_eq!(Tab::Manage.field(), Some("Session title"));
        assert_eq!(Tab::PromptMap.field(), Some("Filter turns"));
        assert_eq!(Tab::Pending.field(), None);
        assert_eq!(Tab::ToolDetails.field(), None);
        assert_eq!(Tab::Recall.field(), None);
    }
}

#[cfg(test)]
mod managed_row_tests {
    use super::*;

    fn row(id: &str, title: &str) -> ui::SessionRow {
        ui::SessionRow {
            id: id.into(),
            title: title.into(),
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
        }
    }

    #[test]
    fn a_managed_session_that_is_not_selected_is_read_from_the_session_list() {
        let mut state = ui::State::default();
        state.chat.session = Some(row("ses_selected", "Selected"));
        state.sessions = ui::Read::Ready(ui::AtRevision {
            revision: 1,
            value: ui::SessionPage {
                items: vec![
                    row("ses_selected", "Selected"),
                    row("ses_managed", "Managed"),
                ],
                next: None,
            },
        });
        let record = manage::record_for(state.chat.session.as_ref(), "ses_managed")
            .or_else(|| listed(&state, "ses_managed"));
        assert_eq!(record.map(|row| row.title.as_str()), Some("Managed"));
    }
}

#[cfg(test)]
mod spoken_tests {
    use super::*;
    use crate::gpui_view::spoken_log;

    #[gpui::test]
    fn terminal_tool_and_command_text_is_heard(cx: &mut gpui::TestAppContext) {
        let palette = crate::presentation::shell_palette("dark", true);
        let focus = cx.update(|cx| cx.focus_handle());
        spoken_log::take();
        let scroll = gpui::ScrollHandle::new();
        let _screen = terminal_screen(
            &focus,
            &scroll,
            "$ bun test\n1 fail".into(),
            false,
            palette,
            |_| {},
        );
        let _output = code_well("Command: bun test\nexit 1".into(), palette);
        let _facts = heard_line("Exit code: 1".into());
        assert_eq!(
            spoken_log::names(),
            [
                "$ bun test\n1 fail",
                "Command: bun test\nexit 1",
                "Exit code: 1"
            ]
        );
    }

    #[test]
    fn a_failed_session_tool_read_is_heard_with_its_reason() {
        spoken_log::take();
        let _card = read_failed(
            "The pending queue could not be read",
            crate::presentation::shell_palette("dark", true),
        );
        assert_eq!(
            spoken_log::names(),
            ["Read failed", "The pending queue could not be read"]
        );
    }
}
