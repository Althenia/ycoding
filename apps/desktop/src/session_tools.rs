use crate::{
    application::{native_model, new_id},
    client::Cancellation,
    ui::ModelChoice,
    workspace::{
        INVALID_DATA, Lease, SessionRecord, Source, Workspace, WorkspaceError, array,
        check_location, field, integer, location_request, location_scope, not_confirmed, not_sent,
        optional_text, session_params, session_record, session_scope, text, validate_directory,
        validate_session,
    },
};
use serde_json::{Value, json};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    pub id: String,
    pub directory: String,
    pub workspace_id: Option<String>,
    pub parent_id: Option<String>,
    pub btw: bool,
    pub standalone: bool,
}

impl From<&SessionRecord> for Session {
    fn from(record: &SessionRecord) -> Self {
        Self {
            id: record.item.id.clone(),
            directory: record.item.directory.clone(),
            workspace_id: record.workspace_id.clone(),
            parent_id: record.item.parent_id.clone(),
            btw: record.item.agent.as_deref() == Some("btw"),
            standalone: record.standalone,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Owner {
    Session(Session),
    NewChat(Option<String>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Memory {
    Repository,
    Knowledge,
}

impl Memory {
    pub fn value(self) -> &'static str {
        match self {
            Self::Repository => "repository",
            Self::Knowledge => "knowledge",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Purpose {
    #[default]
    Start,
    Steer,
    Queue,
    Goal,
}

impl Purpose {
    fn value(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Steer => "steer",
            Self::Queue => "queue",
            Self::Goal => "goal",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Shell(String),
    EditorContext(String),
    SideChat {
        message: String,
        model: Option<ModelChoice>,
    },
    MessageParent(String),
    Reply {
        session: String,
        text: String,
    },
    QueueDraft(String),
    Predict {
        hint: String,
        memory: Vec<Memory>,
    },
    Generate {
        intent: String,
        purpose: Purpose,
        memory: Vec<Memory>,
    },
    Terminals,
    Terminal(String),
    CreateSession,
    PreviewUndo,
    StageUndo {
        message_id: String,
        previous: Option<String>,
    },
    CommitRevert(String),
}

impl Action {
    pub(crate) fn durable(&self) -> bool {
        !matches!(
            self,
            Self::Predict { .. }
                | Self::Generate { .. }
                | Self::Terminals
                | Self::Terminal(_)
                | Self::PreviewUndo
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub token: u64,
    pub revision: u64,
    pub owner: Owner,
    pub action: Action,
}

impl Request {
    pub(crate) fn current(&self, state: &crate::ui::State) -> bool {
        state.connection.revision() == Some(self.revision)
            && state.page == crate::ui::Page::Chat
            && match &self.owner {
                Owner::Session(owner) => state.chat.tool_session.as_ref() == Some(owner),
                Owner::NewChat(_) => state.chat.session.is_none(),
            }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Working(u64),
    Settled {
        token: u64,
        outcome: Result<Output, WorkspaceError>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    Notice(String),
    Opened(String),
    Assistance(Option<String>),
    Terminals(Vec<Terminal>),
    Terminal(Terminal),
    Undo(Option<UndoDraft>),
    Staged(UndoDraft, String),
    RevertCommitted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UndoDraft {
    pub id: String,
    pub previous: Option<String>,
    pub text: String,
    pub files: Vec<Value>,
    pub agents: Vec<Value>,
}

impl UndoDraft {
    pub(crate) fn append_context(
        &self,
        draft: &str,
        files: &mut Vec<Value>,
        agents: &mut Vec<Value>,
    ) {
        for (source, output) in [(&self.files, files), (&self.agents, agents)] {
            for original in source {
                let mut item = original.clone();
                if let Some(mention) = item.get("mention") {
                    let Some(label) = mention
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|label| !label.is_empty())
                    else {
                        continue;
                    };
                    let mut matches = draft
                        .match_indices(label)
                        .map(|(index, _)| draft[..index].encode_utf16().count());
                    let Some(first) = matches.next() else {
                        continue;
                    };
                    let prior = mention.get("start").and_then(Value::as_u64);
                    let start = std::iter::once(first)
                        .chain(matches)
                        .find(|index| Some(*index as u64) == prior)
                        .unwrap_or(first);
                    item["mention"] = json!({"start":start,"end":start + label.encode_utf16().count(), "text":label});
                }
                if !output.contains(&item) {
                    output.push(item);
                }
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Terminal {
    pub id: String,
    pub title: String,
    pub command: String,
    pub args: Vec<String>,
    pub directory: String,
    pub status: String,
    pub pid: u64,
    pub cols: u64,
    pub rows: u64,
    pub exit_code: Option<u64>,
}

impl Workspace {
    pub async fn session_tool(
        &self,
        request: &Request,
        cancellation: &Cancellation,
    ) -> Result<Output, WorkspaceError> {
        let action = &request.action;
        check_cancel(cancellation)?;
        let lease = self.lease(Some(request.revision), action.durable())?;
        if let (Owner::NewChat(directory), Action::CreateSession) = (&request.owner, action) {
            if let Some(directory) = directory {
                self.admit_directory(&lease, directory)
                    .await
                    .map_err(not_sent)?;
            }
            let id = new_id("ses_")?;
            check_cancel(cancellation)?;
            self.create_bound(&lease, &id, directory.as_deref(), None)
                .await?;
            return Ok(Output::Opened(id));
        }
        let Owner::Session(owner) = &request.owner else {
            return Err(WorkspaceError::NotSent("Open a Session first."));
        };
        let id = owner.id.as_str();
        validate_session(id)?;
        let record = self.session_at(&lease, id).await.map_err(|error| {
            if action.durable() {
                not_sent(error)
            } else {
                error
            }
        })?;
        if Session::from(&record) != *owner {
            return Err(WorkspaceError::NotSent(
                "The Session changed. Reopen Session actions.",
            ));
        }
        if record.item.revert.is_some()
            && matches!(
                action,
                Action::Shell(_)
                    | Action::EditorContext(_)
                    | Action::SideChat { .. }
                    | Action::MessageParent(_)
                    | Action::Reply { .. }
                    | Action::QueueDraft(_)
            )
        {
            return Err(WorkspaceError::NotSent(
                "Resolve the staged revert before submitting new Session work.",
            ));
        }
        match action {
            Action::Shell(command) => {
                check_input(
                    command,
                    65_536,
                    "Enter a shell command of at most 64 KiB without NUL characters.",
                )?;
                if owner.standalone || validate_directory(&owner.directory).is_err() {
                    return Err(WorkspaceError::NotSent(
                        "This Session has no working folder for shell commands.",
                    ));
                }
                if self.running_at(&lease, id).await.map_err(not_sent)? {
                    return Err(WorkspaceError::NotSent(
                        "Stop the running response before starting a shell command.",
                    ));
                }
                check_cancel(cancellation)?;
                self.mutate(
                    &lease,
                    "session.shell",
                    session_scope(id),
                    json!({"params":{"sessionID":id},"payload":{"command":command}}),
                )
                .await?;
                Ok(Output::Notice(
                    "Shell command requested. Check Activity for its outcome.".into(),
                ))
            }
            Action::EditorContext(context) => {
                check_input(context, 200_000, "Enter valid editor context.")?;
                let message_id = new_id("msg_")?;
                check_cancel(cancellation)?;
                let outcome = self.mutate(&lease, "session.synthetic", session_scope(id), json!({"params":{"sessionID":id},"payload":{"id":message_id,"text":context,"resume":false}})).await?;
                Ok(Output::Notice(format!(
                    "Editor context admitted for {}.",
                    admission(&outcome, id, &message_id, "synthetic")?
                )))
            }
            Action::SideChat { message, model } => {
                if owner.standalone || validate_directory(&owner.directory).is_err() {
                    return Err(WorkspaceError::NotSent(
                        "This Session has no working folder for a side chat.",
                    ));
                }
                self.open_side_chat(&lease, owner, message, model.as_ref(), cancellation)
                    .await
                    .map(Output::Opened)
            }
            Action::MessageParent(message) => {
                check_input(
                    message,
                    200_000,
                    "Enter a valid message for the parent Session.",
                )?;
                let parent = owner.parent_id.as_deref().filter(|_| owner.btw).ok_or(
                    WorkspaceError::NotSent("Only a BTW side chat can message its parent."),
                )?;
                let parent_record = self.session_at(&lease, parent).await.map_err(not_sent)?;
                if parent_record.item.revert.is_some() {
                    return Err(WorkspaceError::NotSent(
                        "Resolve the parent Session’s staged revert before sending.",
                    ));
                }
                check_cancel(cancellation)?;
                let delivery = self
                    .tool_prompt(&lease, parent, message, Some("steer"))
                    .await?;
                Ok(Output::Notice(format!(
                    "Parent message admitted for {delivery}."
                )))
            }
            Action::Reply { session, text } => {
                check_input(text, 200_000, "Enter a valid reply for the side chat.")?;
                validate_session(session)?;
                let child = self.session_at(&lease, session).await.map_err(not_sent)?;
                if child.item.parent_id.as_deref() != Some(id)
                    || child.item.agent.as_deref() != Some("btw")
                {
                    return Err(WorkspaceError::NotSent(
                        "Choose a side chat of this Session.",
                    ));
                }
                if child.item.revert.is_some() {
                    return Err(WorkspaceError::NotSent(
                        "Resolve the side chat’s staged revert before sending.",
                    ));
                }
                check_cancel(cancellation)?;
                self.tool_prompt(&lease, session, text, None).await?;
                Ok(Output::Notice("Reply sent.".into()))
            }
            Action::QueueDraft(text) => {
                check_input(text, 200_000, "Write a draft in the composer first.")?;
                check_cancel(cancellation)?;
                self.tool_prompt(&lease, id, text, Some("queue")).await?;
                Ok(Output::Notice("Draft queued.".into()))
            }
            Action::Predict { hint, memory } => {
                let mut payload =
                    json!({"memory": memory.iter().map(|scope| scope.value()).collect::<Vec<_>>()});
                if !hint.trim().is_empty() {
                    check_input(
                        hint,
                        2_000,
                        "Use a prediction hint of at most 2000 characters without NUL characters.",
                    )?;
                    payload["hint"] = json!(hint);
                }
                check_cancel(cancellation)?;
                self.assist(&lease, id, "session.prediction", payload, "suggested")
                    .await
            }
            Action::Generate {
                intent,
                purpose,
                memory,
            } => {
                check_input(
                    intent,
                    4_000,
                    "Enter a prompt intent of at most 4000 characters without NUL characters.",
                )?;
                check_cancel(cancellation)?;
                self.assist(&lease, id, "session.promptGenerate", json!({"intent":intent,"mode":purpose.value(),"memory":memory.iter().map(|scope| scope.value()).collect::<Vec<_>>() }), "generated").await
            }
            Action::Terminals | Action::Terminal(_) => {
                if owner.standalone || validate_directory(&owner.directory).is_err() {
                    return Err(WorkspaceError::Read(
                        "This Session has no terminal Location.",
                    ));
                }
                self.session_terminals(&lease, owner, action).await
            }
            Action::PreviewUndo => self
                .undo_draft(&lease, owner, record.item.revert)
                .await
                .map(Output::Undo),
            Action::StageUndo {
                message_id,
                previous,
            } => {
                if record.item.revert != *previous
                    || self.running_at(&lease, id).await.map_err(not_sent)?
                {
                    return Err(WorkspaceError::NotSent(
                        "The Session is running or its staged revert changed. Refresh before undoing.",
                    ));
                }
                let draft = self
                    .undo_draft(&lease, owner, previous.clone())
                    .await
                    .map_err(not_sent)?
                    .filter(|draft| draft.id == *message_id)
                    .ok_or(WorkspaceError::NotSent(
                        "The previous user message changed. Refresh before undoing.",
                    ))?;
                check_cancel(cancellation)?;
                let result = self.mutate(&lease, "session.revert.stage", session_scope(id), json!({"params":{"sessionID":id},"payload":{"messageID":message_id,"files":true}})).await?;
                let data = field(&result, "data").map_err(not_confirmed)?;
                if text(data, "messageID").ok() != Some(message_id) {
                    return Err(WorkspaceError::NotConfirmed(
                        "The backend returned a different revert.",
                    ));
                }
                Ok(Output::Staged(
                    draft,
                    ycoding_client::wording::revert_report(true, data),
                ))
            }
            Action::CommitRevert(expected) => {
                if record.item.revert.as_ref() != Some(expected)
                    || self.running_at(&lease, id).await.map_err(not_sent)?
                {
                    return Err(WorkspaceError::NotSent(
                        "The Session is running or its staged revert changed. Refresh before committing.",
                    ));
                }
                check_cancel(cancellation)?;
                self.mutate(
                    &lease,
                    "session.revert.commit",
                    session_scope(id),
                    session_params(id),
                )
                .await?;
                Ok(Output::RevertCommitted)
            }
            Action::CreateSession => Err(WorkspaceError::NotSent("A Session is already open.")),
        }
    }

    async fn assist(
        &self,
        lease: &Lease,
        id: &str,
        operation: &'static str,
        payload: Value,
        expected: &str,
    ) -> Result<Output, WorkspaceError> {
        let result = self
            .mutate(
                lease,
                operation,
                session_scope(id),
                json!({"params":{"sessionID":id},"payload":payload}),
            )
            .await;
        let result = result.map_err(|_| {
            WorkspaceError::Read(
                "Prompt assistance could not be completed. Try again on the current Session.",
            )
        })?;
        let data = field(field(&result, "data")?, "data")?;
        match text(data, "status")? {
            "unavailable" => Ok(Output::Assistance(None)),
            status if status == expected => {
                Ok(Output::Assistance(Some(text(data, "text")?.into())))
            }
            _ => Err(INVALID_DATA),
        }
    }

    async fn open_side_chat(
        &self,
        lease: &Lease,
        owner: &Session,
        message: &str,
        model: Option<&ModelChoice>,
        cancellation: &Cancellation,
    ) -> Result<String, WorkspaceError> {
        if !message.trim().is_empty() {
            check_input(message, 200_000, "Enter a valid side-chat message.")?;
        }
        let model = model.cloned().map(native_model);
        if let Some(choice) = &model {
            let list = self
                .models_at(lease, &Source::Session(owner.id.clone()))
                .await
                .map_err(not_sent)?;
            if !list.items.iter().any(|item| item.accepts(choice)) {
                return Err(WorkspaceError::NotSent(
                    "Choose a listed model, profile and variant.",
                ));
            }
        }
        let snapshot = self
            .tool_snapshot(lease, owner, None)
            .await
            .map_err(not_sent)?;
        if field(&snapshot, "session")?.get("revert").is_some() {
            return Err(WorkspaceError::NotSent(
                "Resolve the staged revert before opening a side chat.",
            ));
        }
        let mut recent = Vec::new();
        for message in array(field(&snapshot, "messages")?)? {
            match text(message, "type")? {
                "user" => recent.push(("User", text(message, "text")?)),
                "synthetic" => recent.push(("Context", text(message, "text")?)),
                "assistant" => {
                    for part in array(field(message, "content")?)? {
                        if text(part, "type")? == "text" {
                            recent.push(("Assistant", text(part, "text")?));
                        }
                    }
                }
                _ => {}
            }
        }
        let mut context = "Recent parent Session history (latest projected window):".to_owned();
        for (role, body) in &recent[recent.len().saturating_sub(12)..] {
            context.push_str(&format!("\n\n{role}:\n{body}"));
        }
        let id = new_id("ses_")?;
        let context_id = new_id("msg_")?;
        let mut payload = json!({"id":id,"parentID":owner.id,"agent":"btw"});
        if let Some(model) = model {
            payload["model"] = json!(model);
        }
        check_cancel(cancellation)?;
        let result = self
            .mutate(
                lease,
                "session.create",
                location_scope(&owner.directory),
                json!({"payload":payload}),
            )
            .await?;
        let created = Session::from(
            &session_record(field(&result, "data").map_err(not_confirmed)?)
                .map_err(not_confirmed)?,
        );
        if created.id != id
            || !created.btw
            || created.standalone
            || created.parent_id.as_deref() != Some(&owner.id)
            || created.directory != owner.directory
            || created.workspace_id != owner.workspace_id
        {
            return Err(WorkspaceError::NotConfirmed(
                "The backend returned a different side chat or Location.",
            ));
        }
        let setup = async {
            check_cancel(cancellation)?;
            let result = self.mutate(lease, "session.synthetic", session_scope(&id), json!({"params":{"sessionID":id},"payload":{"id":context_id,"text":context,"description":"Parent session history snapshot","delivery":"steer","resume":false}})).await?;
            admission(&result, &id, &context_id, "synthetic")?;
            if !message.trim().is_empty() {
                check_cancel(cancellation)?;
                self.tool_prompt(lease, &id, message, None).await?;
            }
            Ok::<_, WorkspaceError>(())
        }.await;
        setup.map_err(|_| WorkspaceError::SideChatSetup(id.clone()))?;
        Ok(id)
    }

    pub(crate) async fn tool_prompt(
        &self,
        lease: &Lease,
        owner: &str,
        message: &str,
        delivery: Option<&str>,
    ) -> Result<String, WorkspaceError> {
        let id = new_id("msg_")?;
        let mut payload = json!({"id": id, "text": message});
        if message.len() > 20 * 1024 * 1024 {
            return Err(WorkspaceError::NotSent(
                "Prompt text must be 20 MiB or smaller.",
            ));
        }
        if message.len() > 32_000 {
            let upload = self.upload_bytes(lease, owner, message.as_bytes()).await?;
            payload["text"] = json!("");
            payload["textUpload"] = json!(upload);
        }
        if let Some(delivery) = delivery {
            payload["delivery"] = json!(delivery);
        }
        let result = self
            .mutate(
                lease,
                "session.prompt",
                session_scope(owner),
                json!({"params":{"sessionID":owner},"payload":payload}),
            )
            .await?;
        Ok(admission(&result, owner, &id, "user")?.into())
    }

    async fn tool_snapshot(
        &self,
        lease: &Lease,
        owner: &Session,
        before: Option<&str>,
    ) -> Result<Value, WorkspaceError> {
        let mut query = json!({"limit":100});
        if let Some(before) = before {
            query["before"] = json!(before);
        }
        let mut result = self
            .read(
                lease,
                "session.snapshot",
                session_scope(&owner.id),
                json!({"params":{"sessionID":owner.id},"query":query}),
            )
            .await?;
        let snapshot = result["data"].take();
        if text(field(&snapshot, "watermark")?, "aggregateID")? != owner.id
            || Session::from(&session_record(field(&snapshot, "session")?)?) != *owner
        {
            return Err(INVALID_DATA);
        }
        Ok(snapshot)
    }

    async fn undo_draft(
        &self,
        lease: &Lease,
        owner: &Session,
        previous: Option<String>,
    ) -> Result<Option<UndoDraft>, WorkspaceError> {
        let mut before = None;
        for _ in 0..50 {
            let snapshot = self.tool_snapshot(lease, owner, before.as_deref()).await?;
            let session = session_record(field(&snapshot, "session")?)?;
            if session.item.revert != previous {
                return Err(WorkspaceError::Read(
                    "The staged revert changed. Refresh Session state.",
                ));
            }
            for message in array(field(&snapshot, "messages")?)?.iter().rev() {
                if text(message, "type")? != "user" {
                    continue;
                }
                let id = text(message, "id")?;
                let value = text(message, "text")?;
                if value.trim().is_empty()
                    || previous.as_deref().is_some_and(|boundary| id >= boundary)
                {
                    continue;
                }
                let files = message
                    .get("files")
                    .map(array)
                    .transpose()?
                    .unwrap_or_default()
                    .iter()
                    .map(|file| {
                        let digest = text(field(file, "content")?, "digest")?;
                        let mut input =
                            crate::workspace::pick(file, &["name", "description", "mention"]);
                        input["uri"] = json!(format!("ycoding-attachment://sha256/{digest}"));
                        Ok(input)
                    })
                    .collect::<Result<Vec<_>, WorkspaceError>>()?;
                let agents = message
                    .get("agents")
                    .map(array)
                    .transpose()?
                    .unwrap_or_default()
                    .to_vec();
                return Ok(Some(UndoDraft {
                    id: id.into(),
                    previous,
                    text: value.into(),
                    files,
                    agents,
                }));
            }
            let next = optional_text(&snapshot, "before")?;
            if next.is_none() {
                return Ok(None);
            }
            if next == before {
                return Err(INVALID_DATA);
            }
            before = next;
        }
        Err(WorkspaceError::Read(
            "The earlier message was not found in the loaded history.",
        ))
    }

    async fn session_terminals(
        &self,
        lease: &Lease,
        owner: &Session,
        action: &Action,
    ) -> Result<Output, WorkspaceError> {
        let (scope, mut query) = location_request(&owner.directory, owner.workspace_id.as_deref());
        query["sessionID"] = json!(owner.id);
        if let Action::Terminal(id) = action {
            let reply = self
                .read(
                    lease,
                    "pty.get",
                    scope,
                    json!({"params":{"ptyID":id},"query":query}),
                )
                .await?;
            check_location(&reply, &owner.directory, owner.workspace_id.as_deref())?;
            let item = field(&reply, "data")?;
            if text(item, "id")? != id || text(item, "sessionID")? != owner.id {
                return Err(INVALID_DATA);
            }
            return Ok(Output::Terminal(terminal(item)?));
        }
        let reply = self
            .read(lease, "pty.list", scope, json!({"query":query}))
            .await?;
        check_location(&reply, &owner.directory, owner.workspace_id.as_deref())?;
        let items = array(field(&reply, "data")?)?
            .iter()
            .filter(|item| text(item, "sessionID").ok() == Some(owner.id.as_str()))
            .map(terminal)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Output::Terminals(items))
    }
}

fn check_input(value: &str, limit: usize, notice: &'static str) -> Result<(), WorkspaceError> {
    if value.trim().is_empty() || value.contains('\0') || value.encode_utf16().count() > limit {
        Err(WorkspaceError::NotSent(notice))
    } else {
        Ok(())
    }
}

fn check_cancel(cancellation: &Cancellation) -> Result<(), WorkspaceError> {
    if cancellation.is_cancelled() {
        Err(WorkspaceError::NotSent("The Session action was cancelled."))
    } else {
        Ok(())
    }
}

pub(crate) fn admission<'a>(
    result: &'a Value,
    owner: &str,
    id: &str,
    kind: &str,
) -> Result<&'a str, WorkspaceError> {
    let data = field(result, "data").map_err(not_confirmed)?;
    if text(data, "id").ok() != Some(id)
        || text(data, "sessionID").ok() != Some(owner)
        || text(data, "type").ok() != Some(kind)
    {
        return Err(WorkspaceError::NotConfirmed(
            "The backend confirmed a different input.",
        ));
    }
    text(data, "delivery").map_err(not_confirmed)
}

fn terminal(value: &Value) -> Result<Terminal, WorkspaceError> {
    let size = field(value, "size")?;
    Ok(Terminal {
        id: text(value, "id")?.into(),
        title: text(value, "title")?.into(),
        command: text(value, "command")?.into(),
        args: array(field(value, "args")?)?
            .iter()
            .map(|arg| arg.as_str().map(str::to_owned).ok_or(INVALID_DATA))
            .collect::<Result<_, _>>()?,
        directory: text(value, "cwd")?.into(),
        status: text(value, "status")?.into(),
        pid: integer(value, "pid")?,
        cols: integer(size, "cols")?,
        rows: integer(size, "rows")?,
        exit_code: value
            .get("exitCode")
            .map(|_| integer(value, "exitCode"))
            .transpose()?,
    })
}
