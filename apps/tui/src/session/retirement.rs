use super::{Action, App, Client, Location, Modal, Scope, new_id};
use crate::{
    composer, operations, switcher, terminal,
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
pub(super) fn page(app: &App) -> Option<&composer::Page> {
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
impl App {
    pub(crate) fn task_protection(&self, task: &Value) -> Option<&'static str> {
        let Some(parent) = self.id.as_deref() else {
            return Some("not current");
        };
        match Child::from_task(parent, task) {
            Err(reason) => Some(reason),
            Ok(target) if switcher::suppressed(self, &target.id) => Some("unavailable"),
            Ok(_) if !available(self) || !self.composer.tasks_ready() => Some("not current"),
            Ok(_) => None,
        }
    }
}

pub(super) fn preview(app: &App) -> Option<Preview> {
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

impl Preview {
    pub(super) fn includes(&self, target: &operations::Target, revision: Option<u64>) -> bool {
        target.kind == operations::Kind::Agent
            && self.parent == target.owner
            && self.targets.iter().any(|child| {
                child.id == target.id
                    && Some(child.run) == target.run
                    && Some(child.revision) == revision
            })
    }
    pub(super) fn count(&self) -> usize {
        self.targets.len()
    }
    pub(super) fn evidence(&self) -> Vec<String> {
        let mut lines = vec![
            format!("Parent · {}", self.parent),
            "Only these agents will be removed:".into(),
        ];
        lines.extend(self.targets.iter().map(|target| {
            format!(
                "{}  ·  revision {}  ·  run {}",
                target.id, target.revision, target.run
            )
        }));
        lines
    }
}

pub(super) struct Report {
    pub title: String,
    pub lines: Vec<String>,
    pub check: Option<String>,
}

pub(super) fn report(app: &App) -> Option<Report> {
    let state = app.retirement.as_ref()?;
    if !state.current(app) {
        return state.unresolved().then(|| Report {
            title: "Removal unresolved in another Session".into(),
            lines: vec!["Open that Session and check its removal receipt first.".into()],
            check: None,
        });
    }
    let mut lines = Vec::new();
    let mut check = None;
    let title = match &state.status {
        Status::Sending if state.request.check => "Checking removal receipt…",
        Status::Sending => "Removing finished agents…",
        Status::Unknown(message) => {
            lines.push(message.clone());
            if available(app) {
                check = Some(state.request.command.clone());
            }
            "Outcome unknown"
        }
        Status::Rejected(message) => {
            lines.push(message.clone());
            "Removal refused"
        }
        Status::Settled(results) => {
            for (target, result) in state.request.preview.targets.iter().zip(results) {
                let outcome = match result {
                    ResultStatus::Removed => "Removed".into(),
                    ResultStatus::AlreadyRemoved => "Already removed".into(),
                    ResultStatus::Refused(reason) => format!("Kept · {reason}"),
                };
                lines.push(format!("{}  ·  {outcome}", target.id));
            }
            "Removal results"
        }
    };
    Some(Report {
        title: title.into(),
        lines,
        check,
    })
}

pub(super) fn remove(app: &mut App, frozen: Preview) -> Result<Action, &'static str> {
    if preview(app).as_ref() != Some(&frozen) {
        return Err("The selection changed. Review the current agents again.");
    }
    let command = new_id("remove").map_err(|_| "No command ID · nothing was sent")?;
    let request = Request {
        preview: frozen,
        location: app.location.clone(),
        command,
        check: false,
    };
    Ok(dispatch(app, request))
}

pub(super) fn check(app: &mut App, command: &str) -> Action {
    let Some(state) = app.retirement.as_ref().filter(|s| {
        s.current(app)
            && s.request.command == command
            && matches!(s.status, Status::Unknown(_))
            && available(app)
    }) else {
        return Action::None;
    };
    let request = Request {
        check: true,
        ..state.request.clone()
    };
    dispatch(app, request)
}

fn dispatch(app: &mut App, request: Request) -> Action {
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
