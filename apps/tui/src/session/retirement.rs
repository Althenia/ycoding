use super::{
    Action, App, Client, Location, Modal, Scope,
    inspection::{Item, List, Pick, Team},
    new_id,
};
use crate::{
    composer,
    operations::{self, Target},
    switcher, terminal,
    wire::{self, field},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};

const MAX_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Preview {
    parent: String,
    targets: Vec<Child>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Child {
    id: String,
    revision: u64,
    run: u64,
}
impl Child {
    fn from_task(parent: &str, task: &Value) -> Result<Self, &'static str> {
        let preview = &task["retirement"];
        let Some(id) = field(task, "sessionID").filter(|id| {
            id.trim() == *id
                && !id.chars().any(char::is_control)
                && *id != parent
                && field(task, "parentID") == Some(parent)
        }) else {
            return Err("not a direct child");
        };
        match field(task, "state") {
            Some("completed" | "cancelled" | "failed") => {}
            Some("lost") => return Err("lost"),
            Some(status) if operations::active(status) => return Err("active"),
            _ => return Err("unconfirmed state"),
        }
        if preview["eligible"] != true || !preview["reason"].is_null() {
            return Err(match field(preview, "reason") {
                Some("pinned") => "pinned",
                Some("descendants") => "has children",
                Some("notification") => "notification pending",
                Some("review") => "in review",
                Some("pending") => "pending input",
                Some("resource") => "resource in use",
                Some("recovery") => "recovery pending",
                Some("reference") => "referenced",
                Some("retained") => "retained",
                Some("goal") => "active goal",
                Some("active") => "active",
                Some("changed") => "changed",
                Some("notChild") => "not a direct child",
                Some(_) => "protected by runtime",
                None => "no verified preview",
            });
        }
        let revision = task["revision"]
            .as_u64()
            .filter(|&n| n <= MAX_INTEGER)
            .ok_or("unknown revision")?;
        let run = task["run"]
            .as_u64()
            .filter(|n| (1..=MAX_INTEGER).contains(n))
            .ok_or("unknown run")?;
        Ok(Self {
            id: id.into(),
            revision,
            run,
        })
    }
    fn payload(&self) -> Value {
        json!({"childID":self.id,"revision":self.revision,"run":self.run})
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Request {
    preview: Preview,
    location: Location,
    command: String,
    check: bool,
}
impl Request {
    pub(super) fn body(&self) -> Value {
        json!({"params":{"sessionID":self.preview.parent,"commandID":self.command},"payload":{"receiptOnly":self.check,"targets":self.preview.targets.iter().map(Child::payload).collect::<Vec<_>>()}})
    }
    fn receipt(&self, value: &Value) -> Option<Vec<ResultStatus>> {
        let data = &value["data"];
        if field(data, "commandID")? != self.command
            || !(data["replayed"].as_bool()? || !self.check)
        {
            return None;
        }
        let rows = data["results"].as_array()?;
        if rows.len() != self.preview.targets.len() {
            return None;
        }
        rows.iter()
            .zip(&self.preview.targets)
            .map(|(result, target)| {
                if field(result, "childID")? != target.id
                    || result["revision"].as_u64()? != target.revision
                    || result["run"].as_u64()? != target.run
                {
                    return None;
                }
                match field(result, "status")? {
                    "removed" if result["reason"].is_null() => Some(ResultStatus::Removed),
                    "alreadyRemoved" if result["reason"].is_null() => {
                        Some(ResultStatus::AlreadyRemoved)
                    }
                    "refused" => Some(ResultStatus::Refused(terminal::trim_cells(
                        &terminal::safe(field(result, "reason")?),
                        100,
                    ))),
                    _ => None,
                }
            })
            .collect()
    }
}

enum ResultStatus {
    Removed,
    AlreadyRemoved,
    Refused(String),
}
enum Status {
    Sending,
    Unknown(String),
    Rejected(String),
    Settled(Vec<ResultStatus>),
}
pub(super) struct State {
    request: Request,
    status: Status,
}
pub(super) struct Reply(Request, Status);

impl State {
    fn unresolved(&self) -> bool {
        matches!(self.status, Status::Sending | Status::Unknown(_))
    }
    fn current(&self, app: &App) -> bool {
        self.request.location == app.location
            && app.id.as_deref() == Some(&self.request.preview.parent)
    }
}
fn page(app: &App) -> Option<&composer::Page> {
    app.composer.page.as_ref().filter(|page| {
        Some(&page.parent) == app.id.as_ref()
            && field(app.session_info(), "id") == Some(page.parent.as_str())
    })
}
fn available(app: &App) -> bool {
    app.can_write()
        && !app.remote_runtime()
        && !app.retirement_unsupported
        && app.session_info()["parentID"].is_null()
        && !app.session_info()["time"]["archived"].is_number()
        && !switcher::is_removed(app.session_info())
        && app
            .id
            .as_deref()
            .is_some_and(|id| !switcher::suppressed(app, id))
}
fn preview(app: &App) -> Option<Preview> {
    if !available(app)
        || !app.composer.tasks_ready()
        || app.retirement.as_ref().is_some_and(State::unresolved)
    {
        return None;
    }
    let page = page(app)?;
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    for task in &page.tasks {
        if !seen.insert(field(task, "sessionID")?) {
            return None;
        }
        if let Ok(target) = Child::from_task(&page.parent, task)
            && !switcher::suppressed(app, &target.id)
        {
            targets.push(target);
        }
    }
    (1..=100).contains(&targets.len()).then(|| Preview {
        parent: page.parent.clone(),
        targets,
    })
}

fn report(app: &App, list: &mut List) {
    let Some(state) = &app.retirement else {
        return;
    };
    if !state.current(app) {
        if state.unresolved() {
            list.items.push(Item::info(
                "Removal unresolved in another Session · check its receipt first",
            ));
        }
        return;
    }
    match &state.status {
        Status::Sending => list.items.push(Item::info(if state.request.check {
            "Checking removal receipt…"
        } else {
            "Removing finished agents…"
        })),
        Status::Unknown(message) => {
            list.items
                .push(Item::info(format!("Outcome unknown · {message}")));
            if available(app) {
                list.items
                    .push(Item::new("Check removal receipt", Pick::Check));
            }
        }
        Status::Rejected(message) => list
            .items
            .push(Item::info(format!("Removal refused · {message}"))),
        Status::Settled(results) => {
            for (target, result) in state.request.preview.targets.iter().zip(results) {
                let outcome = match result {
                    ResultStatus::Removed => "Removed".into(),
                    ResultStatus::AlreadyRemoved => "Already removed".into(),
                    ResultStatus::Refused(reason) => format!("Kept · {reason}"),
                };
                list.items
                    .push(Item::info(format!("{}  ·  {outcome}", target.id)));
            }
        }
    }
}

pub(super) fn list(app: &App, team: &Team) -> List {
    let mut list = List::new("Team & shells");
    if let Some(frozen) = &team.confirm {
        list.title = format!(
            "Confirm removal of {} finished agents",
            frozen.targets.len()
        );
        list.note = format!("{} · Only these agents will be removed", frozen.parent);
        for target in &frozen.targets {
            list.items.push(Item::info(format!(
                "{}  ·  revision {}  ·  run {}",
                target.id, target.revision, target.run
            )));
        }
        list.items.push(Item::new("Confirm removal", Pick::Confirm));
        list.items.push(Item::new("Cancel", Pick::Close));
        return list;
    }
    let agent_count = composer::active_agents(app);
    let shell_count = composer::running_label(app);
    list.note = team.notice.clone().unwrap_or_else(|| {
        format!("Active agents · {agent_count}     Running shells · {shell_count}")
    });
    if !app.online {
        list.items.push(Item::info("Offline · last known state"));
    } else if app.remote_runtime() || app.retirement_unsupported {
        list.items
            .push(Item::info("Removal requires a matching local runtime"));
    } else if !app.fresh {
        list.items
            .push(Item::info("Waiting for current Session state"));
    }
    report(app, &mut list);
    let mut finished = Vec::new();
    if let Some(page) = page(app) {
        for task in &page.tasks {
            let Some(id) = field(task, "sessionID").filter(|id| {
                field(task, "parentID") == Some(page.parent.as_str()) && !switcher::deleted(app, id)
            }) else {
                continue;
            };
            let state = field(task, "state").unwrap_or("unknown");
            let name = field(task, "agent").unwrap_or("Agent");
            let mut text = format!("{name} · {id} · {state}");
            let live = operations::active(state);
            if !live {
                let reason = match Child::from_task(&page.parent, task) {
                    Err(reason) => Some(reason),
                    Ok(_) if switcher::suppressed(app, id) => Some("unavailable"),
                    Ok(_) if !available(app) || !app.composer.tasks_ready() => Some("not current"),
                    Ok(_) => None,
                };
                match reason {
                    Some(reason) => text.push_str(&format!(" · Protected: {reason}")),
                    None => text.push_str(" · Eligible"),
                }
            }
            let item = Item {
                text,
                pick: Target::agent(task)
                    .filter(|_| !switcher::suppressed(app, id))
                    .map(Pick::Inspect),
            };
            if live {
                list.items.push(item);
            } else {
                finished.push(item);
            }
        }
    } else if app.session_info()["parentID"].is_string() {
        list.items
            .push(Item::info("Open the parent Session to manage its agents."));
    } else if app.online && app.composer.task_error().is_none() {
        list.items.push(Item::info("Loading agents…"));
    }
    for shell in &app.shells {
        let Some(target) =
            Target::shell(shell).filter(|target| !switcher::suppressed(app, &target.owner))
        else {
            continue;
        };
        let text = format!(
            "Shell · {} · {} · {}",
            shell.label,
            shell.state(),
            terminal::trim_cells(shell.command(), 72)
        );
        let item = Item::new(text, Pick::Inspect(target));
        if shell.status() == "running" {
            list.items.push(item);
        } else {
            finished.push(item);
        }
    }
    let label = if team.finished { "▾" } else { "▸" };
    list.items.push(Item::new(
        format!("{label}  Finished  ·  {}", finished.len()),
        Pick::Finished,
    ));
    if team.finished {
        list.items.extend(finished);
        if let Some(targets) = preview(app) {
            list.items.push(Item::new(
                format!(
                    "Remove finished agents  ·  {} on this page",
                    targets.targets.len()
                ),
                Pick::Remove(targets),
            ));
        } else if app.composer.tasks_ready()
            && !app.retirement.as_ref().is_some_and(State::unresolved)
        {
            list.items
                .push(Item::info("No verified removal targets on this page"));
        }
    }
    if let Some(page) = page(app) {
        for (older, label) in [(false, "Newer agents"), (true, "Older agents")] {
            if page.has_page(older) {
                list.items.push(Item::new(label, Pick::Tasks(older)));
            }
        }
    }
    if let Some(error) = app.composer.task_error() {
        list.items
            .push(Item::info(format!("Could not refresh · {error}")));
    }
    if app.online && app.fresh {
        list.items.push(Item::new("Refresh agents", Pick::Refresh));
    }
    list.items
        .push(Item::new("Manage individual agents", Pick::More));
    list.items
        .push(Item::new("Open shell output", Pick::Shells));
    list.items
        .push(Item::new("Team & processes", Pick::Processes));
    list
}

pub(super) fn activate(app: &mut App, team: &mut Team, choice: Pick) -> Action {
    team.notice = None;
    let request = match choice {
        Pick::Finished => {
            team.finished = !team.finished;
            return Action::None;
        }
        Pick::Refresh => {
            app.composer.refresh_tasks();
            return Action::None;
        }
        Pick::Tasks(older) => {
            return composer::rail_task_page(app, older).map_or(Action::None, Action::Composer);
        }
        Pick::Remove(found) if team.finished && preview(app).as_ref() == Some(&found) => {
            team.confirm = Some(found);
            return Action::None;
        }
        Pick::Confirm => {
            let Some(frozen) = team
                .confirm
                .take()
                .filter(|target| preview(app).as_ref() == Some(target))
            else {
                team.notice =
                    Some("The selection changed. Review the current agents again.".into());
                return Action::None;
            };
            let Ok(command) = new_id("remove") else {
                team.notice = Some("No command ID · nothing was sent".into());
                return Action::None;
            };
            Request {
                preview: frozen,
                location: app.location.clone(),
                command,
                check: false,
            }
        }
        Pick::Check if available(app) => {
            let Some(state) = app
                .retirement
                .as_ref()
                .filter(|s| s.current(app) && matches!(s.status, Status::Unknown(_)))
            else {
                return Action::None;
            };
            Request {
                check: true,
                ..state.request.clone()
            }
        }
        _ => return Action::None,
    };
    app.retirement = Some(State {
        request: request.clone(),
        status: Status::Sending,
    });
    Action::Retire(request)
}

pub(super) fn disconnect(app: &mut App) {
    if let Some(state) = &mut app.retirement
        && matches!(state.status, Status::Sending)
    {
        state.status = Status::Unknown("Connection lost. No removal was retried.".into());
    }
}

pub(super) async fn perform(client: &Client, request: Request) -> Reply {
    let mut current = request;
    loop {
        if !client.has_matching_contract() {
            return Reply(
                current,
                Status::Rejected("The local runtime must match this client".into()),
            );
        }
        let result = compio::time::timeout(
            Duration::from_secs(10),
            client.call(
                "session.subagent.removeFinished",
                Scope::Session(current.preview.parent.clone()),
                wire::encode(current.body()),
            ),
        )
        .await;
        let issue = match result {
            Ok(Ok(data)) => match wire::decode(data)
                .ok()
                .and_then(|body| current.receipt(&body))
            {
                Some(results) => return Reply(current, Status::Settled(results)),
                None => "Incomplete or mismatched receipt".to_owned(),
            },
            Ok(Err(error @ ycoding_client::Error::Server { .. }))
                if !current.check && !error.service_unavailable() =>
            {
                return Reply(current, Status::Rejected(crate::actions::failure(error)));
            }
            Ok(Err(error)) => crate::actions::failure(error),
            Err(_) => "Timed out waiting for a receipt".into(),
        };
        if current.check {
            return Reply(current, Status::Unknown(issue));
        }
        current.check = true;
    }
}

pub(super) fn settle(app: &mut App, reply: Reply) -> bool {
    let Reply(request, status) = reply;
    if app.retirement.as_ref().is_none_or(|state| {
        state.request.command != request.command
            || state.request.preview != request.preview
            || state.request.location != request.location
            || !state.unresolved()
    }) {
        return false;
    }
    let known = matches!(status, Status::Settled(_));
    if let Status::Settled(results) = &status
        && app.location == request.location
    {
        for (target, result) in request.preview.targets.iter().zip(results) {
            if !matches!(result, ResultStatus::Refused(_)) {
                switcher::retired_child(app, &target.id);
                app.composer.forget_child(&target.id);
                for (state, _) in app.saved_composers.values_mut() {
                    state.forget_child(&target.id);
                }
                app.operations
                    .removed
                    .retain(|entry| entry.id != target.id && entry.owner != target.id);
                app.agent_removed(&target.id);
            }
        }
        if let Modal::Operations(page) = &mut app.modal {
            page.mark();
        }
        app.reconcile_child_answers();
        app.refresh_child_answer();
    }
    if app.location == request.location
        && composer::parent(app).as_deref() == Some(&request.preview.parent)
    {
        app.composer.refresh_tasks();
        app.subagents = composer::active_agents(app);
    }
    app.retirement = Some(State { request, status });
    known
}

#[cfg(test)]
mod tests {
    use super::*;
    fn valid() -> Value {
        json!({"sessionID":"ses_a","parentID":"ses_p","state":"completed","revision":0,"run":1,"retirement":{"eligible":true}})
    }
    #[test]
    fn preview_requires_all_proofs_and_excludes_protected_work() {
        for state in [
            "lost",
            "running",
            "starting",
            "supervising",
            "waiting",
            "cancelling",
            "recovering",
            "unknown",
        ] {
            let mut row = valid();
            row["state"] = json!(state);
            assert!(Child::from_task("ses_p", &row).is_err());
        }
        for (key, item) in [
            ("revision", json!(-1)),
            ("run", json!(0)),
            ("run", json!(MAX_INTEGER + 1)),
            ("parentID", json!("ses_other")),
            ("sessionID", json!("ses_p")),
            ("retirement", json!({"eligible":true,"reason":"retained"})),
            ("retirement", Value::Null),
        ] {
            let mut row = valid();
            row[key] = item;
            assert!(Child::from_task("ses_p", &row).is_err());
        }
    }
    #[test]
    fn reconciliation_never_changes_identity_or_accepts_a_partial_receipt() {
        let child = Child::from_task("ses_p", &valid()).unwrap();
        let mut request = Request {
            preview: Preview {
                parent: "ses_p".into(),
                targets: vec![child],
            },
            location: Location {
                directory: "/isolated".into(),
                workspace_id: None,
            },
            command: "cmd_1".into(),
            check: false,
        };
        let mut body = request.body();
        assert_eq!(
            body,
            json!({"params":{"sessionID":"ses_p","commandID":"cmd_1"},"payload":{"receiptOnly":false,"targets":[{"childID":"ses_a","revision":0,"run":1}]}})
        );
        request.check = true;
        body["payload"]["receiptOnly"] = json!(true);
        assert_eq!(request.body(), body);
        let receipt = json!({"data":{"commandID":"cmd_1","replayed":true,"results":[{"childID":"ses_a","revision":0,"run":1,"status":"alreadyRemoved"}]}});
        assert!(matches!(
            request.receipt(&receipt).as_deref(),
            Some([ResultStatus::AlreadyRemoved])
        ));
        for (key, value) in [
            ("revision", json!(1)),
            ("run", json!(2)),
            ("childID", json!("ses_b")),
            ("status", json!("refused")),
            ("status", json!("other")),
        ] {
            let mut invalid = receipt.clone();
            invalid["data"]["results"][0][key] = value;
            assert!(request.receipt(&invalid).is_none());
        }
        for (key, value) in [
            ("commandID", json!("cmd_2")),
            ("replayed", json!(false)),
            ("results", json!([])),
        ] {
            let mut invalid = receipt.clone();
            invalid["data"][key] = value;
            assert!(request.receipt(&invalid).is_none());
        }
    }
}
