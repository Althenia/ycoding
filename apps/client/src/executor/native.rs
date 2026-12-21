use super::{
    Backend, Checkpoint, CommandUpdate, Decision, DecisionTarget, Error, Event, EventDetail,
    EventKind, EventStream, Fence, Model, Operation, PromptDelivery, Refusal, Reply, SessionRead,
    Settlement, Workspace,
};
use crate::{
    Client, Domain, Endpoint, Location, Scope, Subscription, from_json,
    wire::{field, object},
};
use futures_util::{FutureExt, pin_mut, select_biased};
use serde_json::{Value, json};
use std::{collections::HashSet, future::Future, path::Path, time::Duration};

async fn timeout_send<F: Future>(duration: Duration, future: F) -> Result<F::Output, ()> {
    let sleep = compio::runtime::spawn(compio::time::sleep(duration)).fuse();
    let work = future.fuse();
    pin_mut!(sleep, work);
    select_biased! {
        output = work => Ok(output),
        _ = sleep => Err(()),
    }
}

impl From<crate::Error> for Error {
    fn from(error: crate::Error) -> Self {
        use crate::Error as Native;
        match error {
            Native::Authentication => Self::Authentication,
            Native::UnknownOperation(_) => {
                Self::Unsupported("operation is not exposed to native local clients")
            }
            Native::Unsent | Native::RequestRejected(_) | Native::WrongMethod { .. } => {
                Self::Unsent(error.to_string())
            }
            Native::Domain(reason) => Self::InvalidRequest(reason),
            Native::Unknown => Self::Unknown,
            Native::Server { type_name, payload } => Self::Refused(Refusal {
                kind: type_name,
                payload,
            }),
            Native::ResyncRequired(reason) => Self::ResyncRequired(reason),
            Native::StreamInterrupted => {
                Self::ResyncRequired("connection ended before the event stream completed")
            }
            error => Self::Connection(error.to_string()),
        }
    }
}

pub struct NativeExecutor {
    connection: Option<(Client, Fence)>,
    snapshot_cache: crate::transcript::Cache,
}

impl NativeExecutor {
    pub async fn connect(registration: &Path) -> Result<Self, Error> {
        let client = Client::connect(Endpoint::registered(registration)?).await?;
        Ok(Self {
            connection: Some((client, Fence::default())),
            snapshot_cache: Default::default(),
        })
    }

    pub fn has_matching_contract(&self, fence: &Fence) -> Result<bool, Error> {
        Ok(self.client(fence)?.has_matching_contract())
    }

    pub async fn shutdown(&mut self) -> Result<(), Error> {
        if let Some((client, _)) = self.connection.take() {
            client.shutdown().await?;
        }
        Ok(())
    }

    pub async fn reconnect(&mut self, registration: &Path) -> Result<Fence, Error> {
        self.shutdown().await?;
        self.connection = Self::connect(registration).await?.connection;
        self.fence()
    }

    fn client(&self, fence: &Fence) -> Result<&Client, Error> {
        self.connection
            .as_ref()
            .filter(|(_, current)| current.eq(fence))
            .map(|(client, _)| client)
            .ok_or(Error::StaleConnection)
    }
}

impl Backend for NativeExecutor {
    type Events = NativeEvents;

    fn fence(&self) -> Result<Fence, Error> {
        self.connection
            .as_ref()
            .map(|(_, fence)| fence.clone())
            .ok_or(Error::StaleConnection)
    }

    fn source_epoch(&self, fence: &Fence) -> Result<&str, Error> {
        Ok(self.client(fence)?.source_epoch())
    }

    async fn execute(&self, fence: &Fence, operation: Operation) -> Result<Reply, Error> {
        let client = self.client(fence)?;
        let file_session = match &operation {
            Operation::ReadSession {
                session_id,
                read: SessionRead::FileChanges,
            } => Some(session_id.clone()),
            _ => None,
        };
        let snapshot = match &operation {
            Operation::ResumeSession {
                session_id, before, ..
            } if client.has_matching_contract() => Some(self.snapshot_cache.read(
                client.origin().as_str(),
                session_id,
                client.source_epoch(),
                before.as_deref(),
            )),
            _ => None,
        };
        let mut request = request(operation)?;
        if let Some(snapshot) = &snapshot {
            request.body = snapshot.request(request.body)?;
        }
        let value = timeout_send(Duration::from_secs(30), async {
            let value = client
                .call(request.name, request.scope, request.body)
                .await?;
            if let Some(session_id) = file_session {
                let rows = list(field(&value, "data"))?;
                if rows.is_empty() {
                    return captured_file_changes(client, &session_id).await;
                }
            }
            Ok(value)
        })
        .await
        .map_err(|_| Error::DeadlineUnknown)??;
        let value = match snapshot {
            Some(snapshot) => snapshot.resolve(value)?,
            None => value,
        };
        let checkpoint = if request.name == "session.snapshot" {
            let projection = field(&value, "data").unwrap_or(&value);
            Some(snapshot_checkpoint(projection)?)
        } else {
            None
        };
        Ok(Reply {
            settlement: request.settlement,
            value,
            checkpoint,
        })
    }

    async fn replay(
        &self,
        fence: &Fence,
        session_id: &str,
        checkpoint: Option<&Checkpoint>,
        follow: bool,
    ) -> Result<NativeEvents, Error> {
        let client = self.client(fence)?;
        let mut position = Checkpoint {
            session_id: session_id.into(),
            source_epoch: client.source_epoch().into(),
            after: None,
        };
        if let Some(checkpoint) = checkpoint {
            if checkpoint.session_id != position.session_id
                || checkpoint.source_epoch != position.source_epoch
            {
                return Err(Error::ResyncRequired(
                    "checkpoint belongs to a different session or source",
                ));
            }
            position.after = checkpoint.after;
        }
        let wire = replay(client, &position, follow).await?;
        Ok(NativeEvents {
            wire,
            position,
            durable: true,
            failed: false,
        })
    }

    async fn transient(&self, fence: &Fence, session_id: &str) -> Result<NativeEvents, Error> {
        let client = self.client(fence)?;
        let wire = transient(client, session_id).await?;
        let position = Checkpoint {
            session_id: session_id.into(),
            source_epoch: client.source_epoch().into(),
            after: None,
        };
        Ok(NativeEvents {
            wire,
            position,
            durable: false,
            failed: false,
        })
    }
}

pub struct NativeEvents {
    wire: Subscription,
    position: Checkpoint,
    durable: bool,
    failed: bool,
}

impl EventStream for NativeEvents {
    fn checkpoint(&self) -> Option<&Checkpoint> {
        self.durable.then_some(&self.position)
    }

    async fn next(&mut self) -> Result<Option<Event>, Error> {
        if self.failed {
            return Err(Error::ResyncRequired(
                "the stream failed; open a new subscription",
            ));
        }
        while let Some(payload) = match self.wire.next().await {
            Ok(payload) => payload,
            Err(error) => {
                self.failed = true;
                return Err(error.into());
            }
        } {
            if !self.durable && field(&payload, "durable").is_some() {
                continue;
            }
            let name = match event_name(&payload) {
                Ok(name) => name,
                Err(error) => {
                    self.failed = true;
                    return Err(error);
                }
            };
            let kind = event_kind(&name);
            if self.durable {
                self.position.after = self.wire.cursor();
            }
            let detail = event_detail(&name, &payload);
            return Ok(Some(Event {
                kind,
                name,
                session_id: self.position.session_id.clone(),
                turn_id: None,
                item_id: None,
                detail,
                payload,
                checkpoint: self.checkpoint().cloned(),
            }));
        }
        Ok(None)
    }
}
pub(super) struct Request {
    pub(super) name: &'static str,
    pub(super) scope: Scope,
    pub(super) body: Domain,
    pub(super) settlement: Settlement,
}

pub(super) fn request(operation: Operation) -> Result<Request, Error> {
    use Settlement::{Acknowledged, Admitted, Observed};
    let (name, scope, body, settlement) = match operation {
        Operation::DiscoverWorkspaces {
            cursor,
            limit,
            search,
        } => {
            if cursor.is_some() && search.is_some() {
                return Err(Error::InvalidRequest(
                    "use the workspace cursor without a new search",
                ));
            }
            (
                "project.inventory",
                Scope::Machine,
                json!({"query":optional_fields(json!({"cursor":cursor,"limit":limit,"search":search}))}),
                Observed,
            )
        }
        Operation::ListSessions {
            directory,
            project,
            parent,
            cursor,
            limit,
            search,
            oldest_first,
        } => {
            if directory.is_some() && project.is_some() {
                return Err(Error::InvalidRequest("choose one session list placement"));
            }
            let mut query = optional_fields(json!({
                "directory":directory,"project":project,"limit":limit,"search":search,"cursor":cursor,
                "order":if oldest_first { "asc" } else { "desc" },"background":"exclude"
            }));
            query["parentID"] = json!(parent);
            (
                "session.list",
                Scope::Machine,
                json!({"query":query}),
                Observed,
            )
        }
        Operation::CreateSession {
            id,
            workspace,
            title,
            model,
        } => {
            let location = optional_fields(
                json!({"directory":workspace.directory,"workspaceID":workspace.id}),
            );
            (
                "session.create",
                workspace_scope(workspace)?,
                json!({"payload":optional_fields(json!({"id":id,"title":title,"model":model.map(model_ref),"location":location}))}),
                Acknowledged,
            )
        }
        Operation::ReadSession {
            ref session_id,
            read,
        } => {
            let (name, scope) = match read {
                SessionRead::Info => ("session.get", Scope::Session(session_id.into())),
                SessionRead::Messages => ("session.messages", Scope::Session(session_id.into())),
                SessionRead::PendingInputs => {
                    ("session.pending.list", Scope::Session(session_id.into()))
                }
                SessionRead::FileChanges => {
                    ("session.fileChange.list", Scope::Session(session_id.into()))
                }
                SessionRead::Permissions => {
                    ("session.permission.list", Scope::Session(session_id.into()))
                }
                SessionRead::Guardrails => (
                    "session.guardrail.request.list",
                    Scope::Session(session_id.into()),
                ),
                SessionRead::Questions => {
                    ("session.question.list", Scope::Session(session_id.into()))
                }
                SessionRead::Forms => ("session.form.list", Scope::Form(session_id.into())),
                SessionRead::Reviews => ("session.review.list", Scope::Session(session_id.into())),
            };
            (
                name,
                scope,
                json!({"params":{"sessionID":session_id}}),
                Observed,
            )
        }
        Operation::ResumeSession {
            ref session_id,
            before,
            limit,
        } => (
            "session.snapshot",
            Scope::Session(session_id.into()),
            json!({"params":{"sessionID":session_id},"query":optional_fields(json!({"before":before,"limit":limit}))}),
            Observed,
        ),
        Operation::ListModels { workspace } => (
            "model.list",
            workspace_scope(workspace)?,
            json!({"query":{}}),
            Observed,
        ),
        Operation::SelectModel {
            ref session_id,
            model,
        } => (
            "session.switchModel",
            Scope::Session(session_id.into()),
            json!({"params":{"sessionID":session_id},"payload":{"model":model_ref(model)}}),
            Acknowledged,
        ),
        Operation::Prompt {
            ref session_id,
            input_id,
            text,
            delivery,
        } => {
            if input_id.is_empty() || text.trim().is_empty() {
                return Err(Error::InvalidRequest(
                    "prompt requires an input ID and nonempty text",
                ));
            }
            let (delivery, resume) = match delivery {
                PromptDelivery::Continue => ("steer", true),
                PromptDelivery::Queue => ("queue", true),
                PromptDelivery::AdmitOnly => ("queue", false),
            };
            (
                "session.prompt",
                Scope::Session(session_id.into()),
                json!({"params":{"sessionID":session_id},"payload":{"id":input_id,"text":text,"delivery":delivery,"resume":resume}}),
                Admitted,
            )
        }
        Operation::EditPending {
            ref session_id,
            input_id,
            expected_revision,
            text,
        } => (
            "session.pending.edit",
            Scope::Session(session_id.into()),
            json!({"params":{"sessionID":session_id,"messageID":input_id},"payload":{"expectedRevision":expected_revision,"text":text}}),
            Acknowledged,
        ),
        Operation::SteerPending {
            ref session_id,
            input_id,
        } => (
            "session.pending.steer",
            Scope::Session(session_id.into()),
            json!({"params":{"sessionID":session_id,"messageID":input_id}}),
            Acknowledged,
        ),
        Operation::InterruptSession { ref session_id } => (
            "session.interrupt",
            Scope::Session(session_id.into()),
            json!({"params":{"sessionID":session_id}}),
            Acknowledged,
        ),
        Operation::ReadOutput {
            workspace,
            command_id,
            cursor,
            limit,
        } => {
            if workspace.id.is_some() {
                return Err(Error::Unsupported(
                    "native shell output does not accept a workspace selector",
                ));
            }
            (
                "shell.output",
                workspace_scope(workspace)?,
                json!({"params":{"id":command_id},"query":optional_fields(json!({"cursor":cursor,"limit":limit}))}),
                Observed,
            )
        }
        Operation::ReadArtifact {
            ref session_id,
            digest,
        } => (
            "session.attachment.read",
            Scope::Session(session_id.into()),
            json!({"params":{"sessionID":session_id,"digest":digest}}),
            Observed,
        ),
        Operation::Decide {
            session_id,
            target,
            decision,
        } => {
            let (name, scope, body) = decision_request(&session_id, target, decision)?;
            (name, scope, body, Acknowledged)
        }
        Operation::ListSubagents {
            ref parent_id,
            cursor,
            limit,
        } => (
            "session.subagent.list",
            Scope::Session(parent_id.into()),
            json!({"params":{"parentID":parent_id},"query":optional_fields(json!({"cursor":cursor,"limit":limit}))}),
            Observed,
        ),
        Operation::LaunchSubagent {
            ref parent_id,
            assistant_message_id,
            tool_call_id,
            agent,
            description,
            prompt,
            model,
        } => (
            "session.subagent.launch",
            Scope::Session(parent_id.into()),
            json!({"params":{"parentID":parent_id},"payload":optional_fields(json!({"parentAssistantMessageID":assistant_message_id,"toolCallID":tool_call_id,"agent":agent,"description":description,"prompt":prompt,"model":model.map(model_ref)}))}),
            Acknowledged,
        ),
        Operation::MessageSubagent {
            ref parent_id,
            child_id,
            input_id,
            text,
            queue,
        } => (
            "session.subagent.message",
            Scope::Session(parent_id.into()),
            json!({"params":{"parentID":parent_id,"childID":child_id},"payload":{"messageID":input_id,"text":text,"delivery":if queue { "queue" } else { "steer" }}}),
            Acknowledged,
        ),
        Operation::CancelSubagent {
            ref parent_id,
            child_id,
        } => (
            "session.subagent.cancel",
            Scope::Session(parent_id.into()),
            json!({"params":{"parentID":parent_id,"childID":child_id}}),
            Acknowledged,
        ),
        Operation::ResumeSubagent {
            ref parent_id,
            child_id,
        } => (
            "session.subagent.resume",
            Scope::Session(parent_id.into()),
            json!({"params":{"parentID":parent_id,"childID":child_id}}),
            Acknowledged,
        ),
    };
    if let Scope::Session(id) | Scope::Form(id) = &scope
        && id.is_empty()
    {
        return Err(Error::InvalidRequest("session identity is empty"));
    }
    Ok(Request {
        name,
        scope,
        body: domain(&body)?,
        settlement,
    })
}

fn decision_request(
    session_id: &str,
    target: DecisionTarget,
    decision: Decision,
) -> Result<(&'static str, Scope, Value), Error> {
    let mut scope = Scope::Session(session_id.into());
    let (name, key, id, payload) = match (target, decision) {
        (
            DecisionTarget::SubagentQuestion { child_id, id },
            Decision::SubagentAnswer { text, data },
        ) => {
            if child_id.is_empty() || id.is_empty() || (text.is_none() && data.is_none()) {
                return Err(Error::InvalidRequest(
                    "subagent answer requires a child, question and answer",
                ));
            }
            return Ok((
                "session.subagent.answer",
                scope,
                json!({"params":{"parentID":session_id,"childID":child_id,"questionID":id},"payload":optional_fields(json!({"text":text,"data":data}))}),
            ));
        }
        (DecisionTarget::Permission { id }, Decision::AllowOnce) => (
            "session.permission.reply",
            "requestID",
            id,
            Some(json!({"reply":"once"})),
        ),
        (DecisionTarget::Permission { id }, Decision::Reject) => (
            "session.permission.reject",
            "requestID",
            id,
            Some(json!({})),
        ),
        (DecisionTarget::Guardrail { id }, decision @ (Decision::AllowOnce | Decision::Reject)) => {
            (
                "session.guardrail.request.reply",
                "requestID",
                id,
                Some(
                    json!({"reply":if decision == Decision::AllowOnce { "once" } else { "reject" }}),
                ),
            )
        }
        (DecisionTarget::Question { id }, Decision::Answers(answers)) => (
            "session.question.reply",
            "requestID",
            id,
            Some(json!({"answers":answers})),
        ),
        (DecisionTarget::Question { id }, Decision::Reject) => {
            ("session.question.reject", "requestID", id, None)
        }
        (DecisionTarget::Form { id }, Decision::Form(answer)) => {
            scope = Scope::Form(session_id.into());
            (
                "session.form.reply",
                "formID",
                id,
                Some(json!({"answer":answer})),
            )
        }
        (DecisionTarget::Form { id }, Decision::Reject) => {
            scope = Scope::Form(session_id.into());
            ("session.form.cancel", "formID", id, None)
        }
        (DecisionTarget::Review { id }, Decision::Review(decision)) => (
            "session.review.decide",
            "itemID",
            id,
            Some(json!({"decision":decision})),
        ),
        _ => {
            return Err(Error::InvalidRequest(
                "decision does not match the target kind",
            ));
        }
    };
    if id.is_empty() {
        return Err(Error::InvalidRequest("decision identity is empty"));
    }
    let mut body = json!({"params":{"sessionID":session_id}});
    body["params"][key] = json!(id);
    if let Some(payload) = payload {
        body["payload"] = payload;
    }
    Ok((name, scope, body))
}

fn model_ref(model: Model) -> Value {
    optional_fields(
        json!({"providerID":model.provider,"id":model.id,"variant":model.variant,"profile":model.profile}),
    )
}

fn workspace_scope(workspace: Workspace) -> Result<Scope, Error> {
    if !Path::new(&workspace.directory).is_absolute() {
        return Err(Error::InvalidRequest(
            "workspace directory must be absolute",
        ));
    }
    Ok(Scope::Location(Location {
        directory: workspace.directory,
        workspace_id: workspace.id,
    }))
}

fn optional_fields(mut value: Value) -> Value {
    if let Value::Object(fields) = &mut value {
        fields.retain(|_, value| !value.is_null());
    }
    value
}

pub(super) fn domain(value: &Value) -> Result<Domain, Error> {
    ycoding_schema::parse_json(&value.to_string())
        .map(from_json)
        .map_err(|_| Error::InvalidRequest("not representable on the native wire"))
}

pub(super) async fn replay(
    client: &Client,
    checkpoint: &Checkpoint,
    follow: bool,
) -> Result<Subscription, Error> {
    let body = domain(
        &json!({"params":{"sessionID":checkpoint.session_id},"query":optional_fields(json!({"after":checkpoint.after,"follow":follow}))}),
    )?;
    subscribe(
        client,
        "session.log",
        Scope::Session(checkpoint.session_id.clone()),
        body,
    )
    .await
}

pub(super) async fn transient(client: &Client, session_id: &str) -> Result<Subscription, Error> {
    let body = domain(&json!({"scope":{"session":session_id}}))?;
    subscribe(client, "event.subscribe", Scope::Global, body).await
}

async fn subscribe(
    client: &Client,
    name: &str,
    scope: Scope,
    body: Domain,
) -> Result<Subscription, Error> {
    timeout_send(Duration::from_secs(30), client.subscribe(name, scope, body))
        .await
        .map_err(|_| Error::ResyncRequired("subscription did not open before the deadline"))?
        .map_err(Error::from)
}

pub(super) fn snapshot_checkpoint(snapshot: &Domain) -> Result<Checkpoint, Error> {
    let session = field(snapshot, "session").ok_or(Error::InvalidResponse("missing session"))?;
    let session_id = string(session, "id")?;
    let source_epoch = string(snapshot, "sourceEpoch")?;
    let watermark =
        field(snapshot, "watermark").ok_or(Error::InvalidResponse("missing snapshot watermark"))?;
    if event_name(watermark)? != "log.synced" || string(watermark, "aggregateID")? != session_id {
        return Err(Error::InvalidResponse(
            "snapshot watermark belongs to a different session",
        ));
    }
    let after = match field(watermark, "seq") {
        None => None,
        Some(Domain::Number(value))
            if value.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(value) =>
        {
            Some(*value as u64)
        }
        _ => {
            return Err(Error::InvalidResponse(
                "snapshot watermark is not a sequence",
            ));
        }
    };
    Ok(Checkpoint {
        session_id,
        source_epoch,
        after,
    })
}

fn string(value: &Domain, key: &'static str) -> Result<String, Error> {
    match field(value, key) {
        Some(Domain::Text(units)) if !units.is_empty() => {
            String::from_utf16(units).map_err(|_| Error::InvalidResponse(key))
        }
        _ => Err(Error::InvalidResponse(key)),
    }
}

pub(super) fn event_name(event: &Domain) -> Result<String, Error> {
    string(event, "type")
}

pub(super) fn event_kind(name: &str) -> EventKind {
    use EventKind::*;
    match name {
        "server.connected" => Connected,
        "log.synced" => Synced,
        "session.execution.failed" | "session.step.failed" | "session.error" => Error,
        "session.text.delta" | "session.reasoning.delta" => MessageDelta,
        "session.file-change.recorded" => Diff,
        "session.tool.progress" | "session.tool.success" | "session.tool.failed" => Output,
        "session.shell.started"
        | "session.shell.ended"
        | "shell.created"
        | "shell.exited"
        | "session.tool.called" => Command,
        "session.task.updated" => Subagent,
        name if name.starts_with("session.input.") => Input,
        name if name.starts_with("session.execution.") || name.starts_with("session.step.") => {
            Execution
        }
        name if name.starts_with("session.text.")
            || name.starts_with("session.reasoning.")
            || name.starts_with("session.message.") =>
        {
            Message
        }
        name if name.starts_with("session.review.")
            || name.starts_with("session.guardrail.")
            || name.starts_with("session.permission.")
            || ["permission.", "guardrail.", "question.", "form."]
                .iter()
                .any(|prefix| name.starts_with(prefix)) =>
        {
            Decision
        }
        _ => Other,
    }
}

pub(super) fn file_changes(value: &Domain) -> Result<Vec<EventDetail>, Error> {
    list(Some(value))?
        .iter()
        .map(|row| file_change(row).ok_or(Error::InvalidResponse("invalid file change")))
        .collect()
}

fn list(value: Option<&Domain>) -> Result<&[Domain], Error> {
    match value {
        Some(Domain::List(items)) => Ok(items),
        _ => Err(Error::InvalidResponse("expected a list of records")),
    }
}

fn exact_number(value: &Domain) -> Option<i64> {
    match value {
        Domain::Number(value) if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 => {
            Some(*value as i64)
        }
        _ => None,
    }
}

fn file_change(change: &Domain) -> Option<EventDetail> {
    let text = |key| match field(change, key)? {
        Domain::Text(units) => Some(String::from_utf16_lossy(units)),
        _ => None,
    };
    Some(EventDetail::FileChange {
        path: text("path")?,
        patch: text("patch")?,
        additions: exact_number(field(change, "additions")?)?.try_into().ok()?,
        deletions: exact_number(field(change, "deletions")?)?.try_into().ok()?,
    })
}

async fn captured_file_changes(client: &Client, session_id: &str) -> Result<Domain, Error> {
    let mut after = None;
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    loop {
        let page = client.call(
            "session.capturedInputs",
            Scope::Session(session_id.into()),
            domain(&json!({"params":{"sessionID":session_id},"query":optional_fields(json!({"after":after,"limit":200}))}))?,
        ).await?;
        let page =
            field(&page, "data").ok_or(Error::InvalidResponse("missing captured input page"))?;
        for row in list(field(page, "data"))? {
            if !text_equals(row, "type", "assistant") {
                continue;
            }
            let Some(content) = field(row, "content") else {
                continue;
            };
            for tool in list(Some(content))? {
                if !text_equals(tool, "type", "tool")
                    || !["patch", "edit", "write"]
                        .into_iter()
                        .any(|name| text_equals(tool, "name", name))
                {
                    continue;
                }
                let Some(state) = field(tool, "state") else {
                    continue;
                };
                if !text_equals(state, "status", "completed") {
                    continue;
                }
                let Some(receipt) =
                    field(state, "structured").and_then(|structured| field(structured, "files"))
                else {
                    continue;
                };
                for file in list(Some(receipt))? {
                    let (Some(Domain::Text(path)), Some(Domain::Text(patch))) =
                        (field(file, "file"), field(file, "patch"))
                    else {
                        continue;
                    };
                    if path.is_empty() {
                        continue;
                    }
                    let Some((additions, deletions)) =
                        unified_patch_counts(&String::from_utf16_lossy(patch))
                    else {
                        continue;
                    };
                    if seen.insert((path.clone(), patch.clone())) {
                        files.push(object([
                            ("path", Domain::Text(path.clone())),
                            ("patch", Domain::Text(patch.clone())),
                            ("additions", Domain::Number(additions as f64)),
                            ("deletions", Domain::Number(deletions as f64)),
                        ]));
                    }
                }
            }
        }
        let Some(next) = field(page, "next") else {
            break;
        };
        after = Some(
            exact_number(next)
                .filter(|value| *value >= 0 && after.is_none_or(|after| *value > after))
                .ok_or(Error::InvalidResponse(
                    "captured input cursor did not advance",
                ))?,
        );
    }
    Ok(object([("data", Domain::List(files))]))
}

fn text_equals(value: &Domain, key: &str, expected: &str) -> bool {
    matches!(field(value, key), Some(Domain::Text(units)) if units.iter().copied().eq(expected.encode_utf16()))
}

fn unified_patch_counts(patch: &str) -> Option<(u64, u64)> {
    let mut remaining = (0u64, 0u64);
    let mut counts = (0, 0);
    let range_length = |range: &str| match range.split_once(',') {
        Some((start, len)) => {
            start.parse::<u64>().ok()?;
            len.parse::<u64>().ok()
        }
        None => range.parse::<u64>().ok().map(|_| 1),
    };
    for line in patch.lines() {
        if let Some(header) = line.strip_prefix("@@ -") {
            if remaining != (0, 0) {
                return None;
            }
            let (ranges, _) = header.split_once(" @@")?;
            let (old, new) = ranges.split_once(" +")?;
            remaining = (range_length(old)?, range_length(new)?);
        } else if remaining != (0, 0) {
            match line.as_bytes().first()? {
                b' ' => {
                    remaining.0 = remaining.0.checked_sub(1)?;
                    remaining.1 = remaining.1.checked_sub(1)?;
                }
                b'-' => {
                    remaining.0 = remaining.0.checked_sub(1)?;
                    counts.1 += 1;
                }
                b'+' => {
                    remaining.1 = remaining.1.checked_sub(1)?;
                    counts.0 += 1;
                }
                b'\\' if line == "\\ No newline at end of file" => {}
                _ => return None,
            }
        }
    }
    (remaining == (0, 0) && counts != (0, 0)).then_some(counts)
}

fn event_detail(name: &str, payload: &Domain) -> Option<EventDetail> {
    let data = field(payload, "data")?;
    let text = |value, key| match field(value, key)? {
        Domain::Text(units) => Some(String::from_utf16_lossy(units)),
        _ => None,
    };
    let number = |value, key| exact_number(field(value, key)?);
    let update = match name {
        "session.file-change.recorded" => return file_change(field(data, "change")?),
        "session.shell.started" | "session.shell.ended" => {
            let shell = field(data, "shell")?;
            CommandUpdate {
                id: format!("shell:{}", text(shell, "id")?),
                command: text(shell, "command"),
                output: field(data, "output").and_then(|output| text(output, "output")),
                exit: number(shell, "exit"),
            }
        }
        "session.tool.called" | "session.tool.success" => {
            let message = text(data, "assistantMessageID")?;
            let call = text(data, "callID")?;
            let id = format!("tool:{}:{message}{call}", message.len());
            if name == "session.tool.called" {
                CommandUpdate {
                    id,
                    command: Some(text(field(data, "input")?, "command")?),
                    output: None,
                    exit: None,
                }
            } else {
                let exit = number(field(data, "structured")?, "exit")?;
                let output = match field(data, "content")? {
                    Domain::List(contents) => contents.first().and_then(|item| text(item, "text")),
                    _ => None,
                };
                CommandUpdate {
                    id,
                    command: None,
                    output,
                    exit: Some(exit),
                }
            }
        }
        _ => return None,
    };
    Some(EventDetail::Command(update))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_protocol::domain_json;

    #[test]
    fn retained_native_patch_projects_to_an_expandable_file_change() {
        const TYPE: &str = "ycoding.v5.SessionLogItem";
        let patch = "-before\n+after\n";
        let event = domain(&json!({
            "id": "evt_fixture", "created": 0, "sourceEpoch": "fixture-epoch",
            "type": "session.file-change.recorded",
            "durable": {"aggregateID": "ses_fixture", "seq": 4, "version": 1},
            "data": {"sessionID": "ses_fixture", "change": {
                "path": "src/fixture.rs", "patch": patch, "additions": 1, "deletions": 1
            }}
        }))
        .unwrap();
        let encoded = domain_json::encode(TYPE, &event, 8192).unwrap();
        let decoded = domain_json::decode(TYPE, &encoded).unwrap();
        let name = event_name(&decoded).unwrap();
        assert_eq!(event_kind(&name), EventKind::Diff);
        assert_eq!(
            event_detail(&name, &decoded),
            Some(EventDetail::FileChange {
                path: "src/fixture.rs".into(),
                patch: patch.into(),
                additions: 1,
                deletions: 1,
            })
        );
    }
}
