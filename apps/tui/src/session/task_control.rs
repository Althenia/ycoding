use super::{Action, App, Client, Location, Scope, new_id};
use crate::{
    operations::{Kind, Target},
    shell,
    team::{Control, Entry, Roster},
    terminal,
    wire::{self, field},
};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, PartialEq, Eq)]
struct Ticket {
    id: String,
    location: Location,
    view: String,
    epoch: String,
    target: Target,
    revision: Option<u64>,
    action: Verb,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verb {
    Pause,
    Resume,
    Stop,
    Retry,
    Steer,
    Activity,
    Output,
}
impl Verb {
    fn read(self) -> bool {
        matches!(self, Self::Activity | Self::Output)
    }
    fn label(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Stop => "stop",
            Self::Retry => "retry",
            Self::Activity => "activity",
            Self::Output => "output",
        }
    }
    fn pending(self) -> &'static str {
        match self {
            Self::Steer => "Sending guidance…",
            Self::Pause => "Pausing after this Step…",
            Self::Resume => "Resuming…",
            Self::Stop => "Stopping…",
            Self::Retry => "Requesting a new run…",
            Self::Activity | Self::Output => "Loading…",
        }
    }
}
impl Ticket {
    fn current(&self, app: &App) -> bool {
        app.location == self.location
            && app.id.as_ref() == Some(&self.view)
            && app.epoch == self.epoch
    }
}
struct Record {
    ticket: Ticket,
    status: String,
    detail: Option<String>,
    phase: Phase,
}
#[derive(PartialEq, Eq)]
enum Phase {
    Pending,
    Unknown,
    Retried,
    Settled,
}
impl Record {
    fn outstanding(&self) -> bool {
        matches!(self.phase, Phase::Pending | Phase::Unknown)
    }
}
#[derive(Default)]
pub(super) struct State {
    items: Vec<Record>,
}
pub(super) struct Request {
    ticket: Ticket,
    text: Option<String>,
    shell: Option<shell::Shell>,
}
pub(super) struct Reply(Ticket, Result<Receipt, String>);
enum Receipt {
    Read(String),
    Accepted(String),
    Refused(String),
}

impl App {
    pub(crate) fn reconcile_task_controls(&mut self) {
        if !self.online
            || !self.fresh
            || !self
                .team_actions
                .items
                .iter()
                .any(|r| r.phase == Phase::Unknown && r.ticket.current(self))
        {
            return;
        }
        let page = self
            .composer
            .page
            .as_ref()
            .filter(|_| self.composer.tasks_ready());
        self.team_actions.items.retain(|record| {
            let t = &record.ticket;
            if record.phase != Phase::Unknown
                || self.id.as_ref() != Some(&t.view)
                || self.epoch != t.epoch
                || self.location != t.location
            {
                return true;
            }
            if t.target.kind == Kind::Shell {
                return t.action != Verb::Stop
                    || !self.shells.iter().any(|s| {
                        Target::shell(s).as_ref() == Some(&t.target)
                            && matches!(s.status(), "exited" | "stopped" | "failed")
                    });
            }
            let Some(task) = page.filter(|p| p.parent == t.target.owner).and_then(|p| {
                p.tasks.iter().find(|task| {
                    task["sessionID"] == t.target.id && task["parentID"] == t.target.owner
                })
            }) else {
                return true;
            };
            let Some(observed) = Target::agent(task) else {
                return true;
            };
            if observed.started != t.target.started || observed.run > t.target.run {
                return false;
            }
            if observed != t.target || task["revision"].as_u64() <= t.revision {
                return true;
            }
            !matches!(
                (t.action, field(task, "state")),
                (Verb::Pause, Some("paused"))
                    | (Verb::Resume, Some("running"))
                    | (Verb::Stop, Some("cancelling"))
                    | (_, Some("completed" | "failed" | "cancelled" | "lost"))
            )
        });
    }
    fn task_record(&self, entry: &Entry, read: bool) -> Option<&Record> {
        self.team_actions.items.iter().rev().find(|r| {
            r.ticket.current(self)
                && r.ticket.target == entry.target
                && r.ticket.action.read() == read
        })
    }
    pub(crate) fn task_status(&self, entry: &Entry) -> Option<&str> {
        self.task_record(entry, false).map(|r| r.status.as_str())
    }
    pub(crate) fn task_detail(&self, entry: &Entry) -> Option<&str> {
        self.task_record(entry, true)
            .map(|r| r.detail.as_deref().unwrap_or(&r.status))
    }
    pub(crate) fn task_blocked(&self, entry: &Entry, control: &Control) -> Option<&'static str> {
        let target = &entry.target;
        let agent = target.kind == Kind::Agent;
        if !self.online || !self.fresh || self.session_sync_error.is_some() {
            return Some("Reconnect to verify this task");
        }
        if self.id.is_none()
            || agent && self.id.as_ref() != Some(&target.owner)
            || crate::switcher::suppressed(self, &target.owner)
        {
            return Some("Task owner changed");
        }
        if agent && crate::switcher::suppressed(self, &target.id) {
            return Some("The child Session is not available");
        }
        if matches!(control, Control::Session) {
            return (!agent).then_some("Open the shell output instead");
        }
        let read = matches!(control, Control::Output | Control::Activity);
        if !read && !self.can_write() {
            return Some("Wait for the current action to finish");
        }
        if agent
            && (!self.composer.tasks_ready() || target.run.is_none() || entry.revision.is_none())
        {
            return Some("Refresh to verify the current run");
        }
        if !agent && (self.shell_sync.retained_family || self.shell_list_error.is_some()) {
            return Some("Refresh to verify the command");
        }
        if !read && (self.retirement_unsupported || self.remote_runtime()) {
            return Some("Requires a matching local runtime");
        }
        if matches!(control, Control::Retry)
            && self
                .task_record(entry, false)
                .is_some_and(|r| r.phase == Phase::Retried)
        {
            return Some("A new run was already accepted");
        }
        if self.team_actions.items.iter().any(|r| {
            r.ticket.current(self)
                && r.ticket.target == *target
                && r.ticket.action.read() == read
                && r.outstanding()
                && !(r.ticket.action == Verb::Pause && *control == Control::Stop)
        }) {
            return Some("Check the outstanding request first");
        }
        if self
            .team_actions
            .items
            .iter()
            .filter(|r| r.outstanding())
            .count()
            >= 16
        {
            return Some("Review outstanding task requests first");
        }
        match control {
            Control::Pause | Control::Steer(_) if !agent || !entry.running => {
                Some("Only running subagents accept this action")
            }
            Control::Resume if !agent || entry.state != "Paused" => {
                Some("Only a paused subagent can resume")
            }
            Control::Stop if !entry.active || entry.state == "Cancelling" => {
                Some("This task is not stoppable")
            }
            Control::Retry
                if !matches!(entry.state.as_str(), "Failed" | "Stopped" | "Cancelled") =>
            {
                Some("Only stopped or failed work can be retried")
            }
            Control::Retry if entry.protected.as_deref() == Some("recovery pending") => {
                Some("Resolve the recovery item first")
            }
            Control::Output if agent => Some("Select a shell for output"),
            Control::Activity if !agent => Some("Select a subagent for activity"),
            _ => None,
        }
    }
    pub(super) fn control_task(&mut self, entry: &Entry, control: Control) -> Action {
        let current = Roster::read(self);
        if !current.entries.iter().any(|e| {
            e.target == entry.target && e.revision == entry.revision && e.state == entry.state
        }) || self.task_blocked(entry, &control).is_some()
        {
            return Action::None;
        }
        let mut text = None;
        let action = match control {
            Control::Session => return Action::Switch(entry.target.id.clone()),
            Control::Pause => Verb::Pause,
            Control::Resume => Verb::Resume,
            Control::Stop => Verb::Stop,
            Control::Retry => Verb::Retry,
            Control::Output => Verb::Output,
            Control::Activity => Verb::Activity,
            Control::Steer(input) => {
                if input.trim().is_empty() || input.encode_utf16().count() > 65536 {
                    return Action::None;
                }
                text = Some(input);
                Verb::Steer
            }
        };
        let shell = if entry.target.kind == Kind::Shell {
            let Some(s) = self
                .shells
                .iter()
                .find(|s| Target::shell(s).as_ref() == Some(&entry.target))
            else {
                self.status("The shell changed · refresh and review", true);
                return Action::None;
            };
            Some(s.clone())
        } else {
            None
        };
        let Ok(id) = new_id("msg") else {
            self.status("Could not allocate a request ID", true);
            return Action::None;
        };
        let Some(view) = self.id.clone() else {
            return Action::None;
        };
        let ticket = Ticket {
            id,
            view,
            location: self.location.clone(),
            epoch: self.epoch.clone(),
            target: entry.target.clone(),
            revision: entry.revision,
            action,
        };
        let items = &mut self.team_actions.items;
        items.retain(|r| {
            r.outstanding()
                || r.ticket.target != ticket.target
                || r.ticket.action.read() != action.read()
        });
        if items.len() >= 16
            && let Some(i) = items.iter().position(|r| !r.outstanding())
        {
            items.remove(i);
        }
        items.push(Record {
            ticket: ticket.clone(),
            status: action.pending().into(),
            phase: Phase::Pending,
            detail: None,
        });
        Action::TeamTask(Box::new(Request {
            ticket,
            text,
            shell,
        }))
    }
}

async fn snapshot(client: &Client, ticket: &Ticket) -> Result<Value, String> {
    let id = &ticket.target.id;
    let mut result = wire::read(
        client,
        "session.snapshot",
        Scope::Session(id.clone()),
        json!({"params":{"sessionID":id},"query":{"limit":10}}),
    )
    .await
    .map_err(|e| e.to_string())?;
    let data = result["data"].take();
    if data["session"]["id"] != *id
        || data["session"]["parentID"] != ticket.target.owner
        || data["sourceEpoch"] != ticket.epoch
    {
        return Err("Child or runtime changed".into());
    }
    Ok(data)
}
fn activity(data: &Value) -> Result<String, String> {
    let messages = data["messages"]
        .as_array()
        .ok_or("No Session history was reported")?;
    let mut rows = Vec::new();
    for m in messages.iter().rev().take(6) {
        let Some(kind) = field(m, "type") else {
            continue;
        };
        let text = match kind {
            "assistant" => m["content"].as_array().and_then(|parts| {
                parts
                    .iter()
                    .rev()
                    .find_map(|part| match field(part, "type")? {
                        "text" => field(part, "text"),
                        "tool" => field(part, "name"),
                        _ => None,
                    })
            }),
            "user" => field(m, "text"),
            _ => None,
        };
        if let Some(text) = text.filter(|s| !s.trim().is_empty()) {
            rows.push(format!(
                "{kind} · {}",
                terminal::trim_cells(&terminal::safe(text), 512)
            ))
        }
    }
    rows.reverse();
    Ok(if rows.is_empty() {
        "No recent activity reported".into()
    } else {
        rows.join("\n")
    })
}
async fn dispatch(client: &Client, req: &Request) -> Result<Receipt, String> {
    let t = &req.ticket;
    let target = &t.target;
    if client.source_epoch() != t.epoch {
        return Ok(Receipt::Refused("The runtime changed".into()));
    }
    if t.action == Verb::Activity {
        return activity(&snapshot(client, t).await?).map(Receipt::Read);
    }
    if !client.has_matching_contract() && !t.action.read() {
        return Ok(Receipt::Refused("Requires a matching local runtime".into()));
    }
    let (operation, body) = if let Some(shell) = &req.shell {
        if t.action == Verb::Output {
            let result = shell::output(client, &t.view, shell, 0)
                .await
                .map_err(|e| e.to_string())?;
            if result.info["time"]["started"] != target.started {
                return Err("The shell run changed".into());
            }
            let mut text =
                terminal::safe_multiline(&shell::EscapeState::default().plain(&result.text));
            if text.is_empty() {
                text = "No output reported".into()
            }
            if result.more {
                text.push_str("\n… More output in shell management")
            }
            return Ok(Receipt::Read(text));
        }
        let (info, _) = match shell::verify(client, &t.view, shell).await {
            Ok(value) => value,
            Err(error) => return Ok(Receipt::Refused(error.to_string())),
        };
        if info["time"]["started"] != target.started || info["status"] != shell.status() {
            return Ok(Receipt::Refused(
                "Shell changed · check its current state".into(),
            ));
        }
        let action = if t.action == Verb::Retry {
            "restart"
        } else {
            "stop"
        };
        (
            "session.team.shell.control",
            json!({"payload":{"shellID":target.id,"action":action}}),
        )
    } else {
        let mut params =
            json!({"parentID":target.owner,"childID":target.id,"expectedRun":target.run});
        if t.action == Verb::Stop {
            ("session.subagent.cancel", json!({"params":params}))
        } else {
            params["expectedRevision"] = json!(t.revision);
            let mut payload = json!({"action":t.action.label()});
            if let Some(text) = &req.text {
                payload["messageID"] = json!(t.id);
                payload["text"] = json!(text)
            }
            (
                "session.subagent.control",
                json!({"params":params,"payload":payload}),
            )
        }
    };
    let result = match client
        .call(
            operation,
            Scope::Session(target.owner.clone()),
            wire::encode(body),
        )
        .await
    {
        Ok(result) => wire::decode(result).map_err(|e| e.to_string())?,
        Err(
            e @ (ycoding_client::Error::Unsent
            | ycoding_client::Error::RequestRejected(_)
            | ycoding_client::Error::Domain(_)
            | ycoding_client::Error::UnknownOperation(_)),
        ) => {
            return Ok(Receipt::Refused(crate::actions::failure(e)));
        }
        Err(e @ ycoding_client::Error::Server { .. }) if !e.service_unavailable() => {
            return Ok(Receipt::Refused(crate::actions::failure(e)));
        }
        Err(e) => return Err(crate::actions::failure(e)),
    };
    if target.kind == Kind::Agent {
        let task = &result["data"];
        let expected = target
            .run
            .map(|run| run + u64::from(t.action == Verb::Retry));
        if task["sessionID"] != target.id
            || task["parentID"] != target.owner
            || task["run"].as_u64() != expected
        {
            return Err("Run receipt did not match".into());
        }
    } else if t.action == Verb::Retry
        && !field(&result, "shellID").is_some_and(|id| !id.is_empty() && id != target.id)
    {
        return Err("No new shell identity was reported".into());
    }
    Ok(Receipt::Accepted(
        match t.action {
            Verb::Pause => "Pause accepted",
            Verb::Resume => "Resume accepted",
            Verb::Retry => "New run accepted",
            Verb::Stop => "Stop accepted",
            Verb::Steer => "Guidance admitted",
            _ => unreachable!(),
        }
        .into(),
    ))
}

pub(super) async fn perform(client: &Client, request: Request) -> Reply {
    let mut result = compio::time::timeout(Duration::from_secs(60), dispatch(client, &request))
        .await
        .unwrap_or_else(|_| Err("The request timed out".into()));
    if result.is_err()
        && request.ticket.action == Verb::Steer
        && let Ok(Ok(data)) =
            compio::time::timeout(Duration::from_secs(8), snapshot(client, &request.ticket)).await
        && data["messages"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|m| m["id"] == request.ticket.id && m["type"] == "user")
        })
    {
        result = Ok(Receipt::Accepted("Guidance found in child history".into()));
    }
    Reply(request.ticket, result)
}

pub(super) fn settle(app: &mut App, Reply(ticket, result): Reply) {
    let current = ticket.current(app);
    let Some(record) = app
        .team_actions
        .items
        .iter_mut()
        .find(|r| r.ticket == ticket && r.phase == Phase::Pending)
    else {
        return;
    };
    record.phase = Phase::Settled;
    match result {
        Ok(Receipt::Read(text)) => {
            record.detail = Some(text);
            record.status.clear()
        }
        Ok(Receipt::Accepted(text)) => {
            if ticket.action == Verb::Retry {
                record.phase = Phase::Retried;
            }
            record.status = text;
        }
        Ok(Receipt::Refused(why)) => record.status = terminal::safe(&why),
        Err(error) if ticket.action.read() => record.status = terminal::safe(&error),
        Err(error) => {
            record.phase = Phase::Unknown;
            record.status = format!(
                "Outcome unknown · {} · checking current state",
                terminal::safe(&error)
            )
        }
    }
    if current && !ticket.action.read() {
        match ticket.target.kind {
            Kind::Shell => app.shell_sync.ask(),
            Kind::Agent => app.composer.refresh_tasks(),
        }
    }
}
pub(super) fn disconnect(app: &mut App) {
    for record in app
        .team_actions
        .items
        .iter_mut()
        .filter(|r| r.phase == Phase::Pending)
    {
        record.phase = if record.ticket.action.read() {
            Phase::Settled
        } else {
            Phase::Unknown
        };
        record.status = if record.phase == Phase::Unknown {
            "Outcome unknown · check after reconnect".into()
        } else {
            "Read interrupted by disconnect".into()
        };
    }
}
