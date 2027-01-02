use crate::style::Color;
use crate::{
    actions::{Variant, toast},
    chrome::{BAND, ERROR},
    connect::{Connect, Stage},
    dialog::{self, PANEL, Panel, SUBDUED, TEXT, row, style},
    listing::{Item, List, Outcome, Spec, item},
    services::{Dialog, Next, call},
    session::{App, Modal},
    terminal::{self, Editor, Key},
    wire,
};
use serde_json::{Map, Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use ycoding_client::{Client, Location, Scope};

const TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(500);
const LINK: Color = rgb(250, 178, 131);
const FORMFIELD: Color = crate::chrome::LABEL;

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb { r, g, b }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Connect,
    Mcp,
}

pub(crate) struct Authorize {
    integration: Value,
    method: Value,
    label: Option<String>,
    credential: Option<String>,
    origin: Origin,
    inputs: Map<String, Value>,
    step: Step,
}

enum Step {
    Select(usize, List),
    Text(usize, Editor),
    Starting(Guard, bool),
    Auto(Box<Auto>),
    Code(Box<Code>),
    Command(Box<Command>),
    Refreshing(Box<Step>, bool),
}

struct Auto {
    attempt: Value,
    entry: Option<Code>,
    sent: bool,
    poll: Poll,
}

#[derive(Default)]
struct Code {
    attempt: Value,
    input: Editor,
    error: Option<String>,
    busy: bool,
}

struct Command {
    attempt: Value,
    output: String,
    poll: Poll,
}

#[derive(Default)]
struct Poll {
    next: Option<Instant>,
    busy: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Live(Arc<AtomicBool>);

impl Live {
    fn abandoned(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    fn same(&self, other: &Live) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

struct Guard(Live);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.0.store(true, Ordering::SeqCst);
    }
}

#[derive(Debug)]
pub(crate) enum Request {
    Target(String, String),
    Start {
        integration: String,
        method: String,
        inputs: Value,
        label: Option<String>,
        credential: Option<String>,
        live: Live,
    },
    Command {
        integration: String,
        method: String,
        label: Option<String>,
        live: Live,
    },
    Status {
        command: bool,
        integration: String,
        attempt: String,
    },
    Complete {
        integration: String,
        attempt: String,
        code: String,
    },
    Cancel {
        command: bool,
        integration: String,
        attempt: String,
    },
    Servers,
}

pub(crate) enum Response {
    Target(String, String, Result<Vec<Value>, String>),
    Started(Live, Result<Value, String>),
    Status(String, Result<Value, String>),
    Completed(String, Result<(), String>),
    Cancelled,
    Servers(Result<Vec<Value>, String>),
}

pub(crate) fn begin(
    integration: Value,
    method: Value,
    label: Option<String>,
    credential: Option<String>,
    origin: Origin,
) -> Authorize {
    let mut authorize = Authorize {
        integration,
        method,
        label,
        credential,
        origin,
        inputs: Map::new(),
        step: Step::Starting(Guard(Live::default()), false),
    };
    authorize.step = authorize.prompt(0);
    authorize
}

pub(crate) fn mcp(app: &mut App, server: &str) -> Next {
    let target = app
        .mcp
        .iter()
        .find(|entry| crate::mcp::name(entry) == server)
        .and_then(|entry| wire::field(entry, "integrationID"))
        .map(str::to_owned);
    let Some(integration) = target else {
        unavailable(app, server);
        return Next::None;
    };
    Next::Requests(vec![wrap_request(Request::Target(
        server.into(),
        integration,
    ))])
}

fn unavailable(app: &mut App, server: &str) {
    toast(
        app,
        Variant::Error,
        None,
        format!("MCP server {server} requires OAuth, but its authorization method is unavailable"),
        5000,
    );
}

impl Authorize {
    fn id(&self) -> String {
        wire::field(&self.integration, "id")
            .unwrap_or_default()
            .to_owned()
    }

    fn title(&self) -> &str {
        wire::field(&self.method, "label").unwrap_or_default()
    }

    fn command(&self) -> bool {
        self.method["type"] == "command"
    }

    fn prompts(&self) -> &[Value] {
        self.method["prompts"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn prompt(&self, from: usize) -> Step {
        let next = self
            .prompts()
            .iter()
            .enumerate()
            .skip(from)
            .find(|(_, prompt)| self.applies(prompt));
        match next {
            Some((index, prompt)) if prompt["type"] == "select" => {
                Step::Select(index, List::default())
            }
            Some((index, _)) => Step::Text(index, Editor::default()),
            None => Step::Starting(Guard(Live::default()), false),
        }
    }

    fn applies(&self, prompt: &Value) -> bool {
        let when = &prompt["when"];
        if !when.is_object() {
            return true;
        }
        let Some(value) = when["key"]
            .as_str()
            .and_then(|key| self.inputs.get(key))
            .and_then(Value::as_str)
        else {
            return false;
        };
        let expected = when["value"].as_str().unwrap_or_default();
        if when["op"] == "eq" {
            return value == expected;
        }
        value != expected
    }

    fn answer(&mut self, index: usize, value: String) {
        let key = wire::field(&self.prompts()[index], "key")
            .unwrap_or_default()
            .to_owned();
        self.inputs.insert(key, json!(value));
        self.step = self.prompt(index + 1);
    }

    fn cancel(&self) -> Next {
        let (command, attempt) = match &self.step {
            Step::Auto(auto) => (false, &auto.attempt),
            Step::Code(code) => (false, &code.attempt),
            Step::Command(command) => (true, &command.attempt),
            _ => return Next::None,
        };
        Next::Requests(vec![wrap_request(Request::Cancel {
            command,
            integration: self.id(),
            attempt: attempt_id(attempt).to_owned(),
        })])
    }
}

fn wrap_request(request: Request) -> crate::services::Request {
    crate::services::Request::Connect(crate::connect::Request::Authorize(request))
}

fn select_items(prompt: &Value) -> Vec<Item> {
    prompt["options"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|option| {
            let entry = item(wire::field(option, "label").unwrap_or_default());
            match wire::field(option, "hint") {
                Some(hint) => entry.describe(hint),
                None => entry,
            }
        })
        .collect()
}

fn spec<'a>(title: &'a str, items: &'a [Item]) -> Spec<'a> {
    Spec {
        title,
        items,
        filter: true,
        locked: false,
        footer: Vec::new(),
        page: false,
    }
}

pub(crate) fn key(
    app: &mut App,
    authorize: &mut Authorize,
    key: Key,
    size: (usize, usize),
) -> (bool, Next) {
    if key == Key::Escape {
        return (false, authorize.cancel());
    }
    if let Key::Click { col, row } = key {
        if let Some(url) = link(authorize, size, col, row) {
            browse(&url);
        }
        return (true, Next::None);
    }
    let integration = authorize.id();
    let complete = |attempt: &Value, code: &str| {
        Next::Requests(vec![wrap_request(Request::Complete {
            integration: integration.clone(),
            attempt: attempt_id(attempt).to_owned(),
            code: code.to_owned(),
        })])
    };
    let prompt = match &authorize.step {
        Step::Select(index, _) => authorize.prompts()[*index].clone(),
        _ => Value::Null,
    };
    match &mut authorize.step {
        Step::Select(index, list) => {
            let index = *index;
            let items = select_items(&prompt);
            let title = wire::field(&prompt, "message").unwrap_or_default();
            match list.key(key, &spec(title, &items), size) {
                Outcome::Close => (false, Next::None),
                Outcome::Submit(at) => {
                    let value = wire::field(&prompt["options"][at], "value")
                        .unwrap_or_default()
                        .to_owned();
                    authorize.answer(index, value);
                    (true, Next::None)
                }
                Outcome::None => (true, Next::None),
            }
        }
        Step::Text(index, input) => {
            if key != Key::Enter {
                input.edit(key);
                return (true, Next::None);
            }
            let (index, value) = (*index, input.text().clone());
            authorize.answer(index, value);
            (true, Next::None)
        }
        Step::Starting(..) | Step::Refreshing(..) | Step::Command(_) => (true, Next::None),
        Step::Auto(auto) => {
            let Some(entry) = &mut auto.entry else {
                return match key {
                    Key::Char('c') => {
                        let value =
                            code(wire::field(&auto.attempt, "instructions").unwrap_or_default())
                                .unwrap_or_else(|| {
                                    wire::field(&auto.attempt, "url")
                                        .unwrap_or_default()
                                        .to_owned()
                                });
                        toast(app, Variant::Info, None, "Copied to clipboard", 5000);
                        (true, Next::Copy(value))
                    }
                    Key::Char('e') if manual(auto) => {
                        auto.entry = Some(Code::default());
                        (true, Next::None)
                    }
                    _ => (true, Next::None),
                };
            };
            if entry.busy {
                return (true, Next::None);
            }
            if key != Key::Enter {
                entry.input.edit(key);
                return (true, Next::None);
            }
            if entry.input.text().trim().is_empty() {
                entry.error = Some("Enter an authorization code".into());
                return (true, Next::None);
            }
            entry.busy = true;
            (true, complete(&auto.attempt, &entry.input.text()))
        }
        Step::Code(code) => {
            if key != Key::Enter {
                code.input.edit(key);
                return (true, Next::None);
            }
            if code.input.text().is_empty() {
                return (true, Next::None);
            }
            (true, complete(&code.attempt, &code.input.text()))
        }
    }
}

fn link(authorize: &Authorize, size: (usize, usize), col: usize, row: usize) -> Option<String> {
    let panel = panel(authorize, size);
    let line = panel.lines.get(row.checked_sub(panel.y)?)?;
    if !(panel.x..panel.x + panel.width).contains(&col)
        || !line
            .spans
            .iter()
            .any(|(style, _)| style.foreground_color == Some(LINK))
    {
        return None;
    }
    wire::field(attempt(&authorize.step)?, "url").map(str::to_owned)
}

fn attempt(step: &Step) -> Option<&Value> {
    match step {
        Step::Auto(auto) => Some(&auto.attempt),
        Step::Code(code) => Some(&code.attempt),
        Step::Refreshing(previous, _) => attempt(previous),
        _ => None,
    }
}

pub(crate) fn clickable(authorize: &Authorize) -> bool {
    attempt(&authorize.step).is_some()
}

fn manual(auto: &Auto) -> bool {
    auto.attempt["manualCode"] == true && !auto.sent
}

fn attempt_id(attempt: &Value) -> &str {
    wire::field(attempt, "attemptID").unwrap_or_default()
}

fn code(instructions: &str) -> Option<String> {
    let chars = instructions.chars().collect::<Vec<_>>();
    let part = |at: usize| {
        chars
            .get(at)
            .is_some_and(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit())
    };
    (0..chars.len()).find_map(|start| {
        if !(start..start + 4).all(part) || chars.get(start + 4) != Some(&'-') {
            return None;
        }
        let tail = (start + 5..start + 10).take_while(|at| part(*at)).count();
        (tail >= 4).then(|| chars[start..start + 5 + tail].iter().collect())
    })
}

pub(crate) fn due(authorize: &mut Authorize) -> Option<crate::services::Request> {
    let integration = authorize.id();
    let method = wire::field(&authorize.method, "id")
        .unwrap_or_default()
        .to_owned();
    let command = authorize.command();
    let request = match &mut authorize.step {
        Step::Starting(guard, sent @ false) => {
            *sent = true;
            let live = guard.0.clone();
            if command {
                Request::Command {
                    integration,
                    method,
                    label: authorize.label.clone(),
                    live,
                }
            } else {
                Request::Start {
                    integration,
                    method,
                    inputs: Value::Object(authorize.inputs.clone()),
                    label: authorize.label.clone(),
                    credential: authorize.credential.clone(),
                    live,
                }
            }
        }
        Step::Auto(auto) if ready(&auto.poll) => {
            auto.poll.busy = true;
            Request::Status {
                command: false,
                integration,
                attempt: attempt_id(&auto.attempt).to_owned(),
            }
        }
        Step::Command(step) if ready(&step.poll) => {
            step.poll.busy = true;
            Request::Status {
                command: true,
                integration,
                attempt: attempt_id(&step.attempt).to_owned(),
            }
        }
        Step::Refreshing(_, sent @ false) => {
            *sent = true;
            Request::Servers
        }
        _ => return None,
    };
    Some(wrap_request(request))
}

pub(crate) fn poll_at(authorize: &Authorize) -> Option<Instant> {
    let poll = match &authorize.step {
        Step::Auto(auto) => &auto.poll,
        Step::Command(step) => &step.poll,
        _ => return None,
    };
    poll.next.filter(|_| !poll.busy)
}

fn ready(poll: &Poll) -> bool {
    !poll.busy && poll.next.is_none_or(|next| Instant::now() >= next)
}

pub(crate) fn operation(request: &Request) -> (&'static str, Value) {
    let kind = |command: bool, oauth: &'static str, other: &'static str| {
        if command { other } else { oauth }
    };
    match request {
        Request::Target(..) => ("integration.list", json!({"query":{}})),
        Request::Start {
            integration,
            method,
            inputs,
            label,
            credential,
            ..
        } => {
            let mut payload = json!({"methodID":method,"inputs":inputs});
            match (credential, label) {
                (Some(credential), _) => payload["credentialID"] = json!(credential),
                (None, Some(label)) => payload["label"] = json!(label),
                (None, None) => {}
            }
            (
                "integration.oauth.connect",
                json!({"params":{"integrationID":integration},"payload":payload,"query":{}}),
            )
        }
        Request::Command {
            integration,
            method,
            label,
            ..
        } => {
            let mut payload = json!({"methodID":method});
            if let Some(label) = label {
                payload["label"] = json!(label);
            }
            (
                "integration.command.connect",
                json!({"params":{"integrationID":integration},"payload":payload,"query":{}}),
            )
        }
        Request::Status {
            command,
            integration,
            attempt,
        } => (
            kind(
                *command,
                "integration.oauth.status",
                "integration.command.status",
            ),
            json!({"params":{"integrationID":integration,"attemptID":attempt},"query":{}}),
        ),
        Request::Complete {
            integration,
            attempt,
            code,
        } => (
            "integration.oauth.complete",
            json!({"params":{"integrationID":integration,"attemptID":attempt},"payload":{"code":code},"query":{}}),
        ),
        Request::Cancel {
            command,
            integration,
            attempt,
        } => (
            kind(
                *command,
                "integration.oauth.cancel",
                "integration.command.cancel",
            ),
            json!({"params":{"integrationID":integration,"attemptID":attempt},"query":{}}),
        ),
        Request::Servers => ("mcp.list", json!({"query":{}})),
    }
}

pub(crate) async fn perform(client: &Client, location: &Location, request: Request) -> Response {
    let send = |request: &Request| {
        let (operation, input) = operation(request);
        call(
            client,
            operation,
            Scope::Location(location.clone()),
            input,
            TIMEOUT,
        )
    };
    let data = |result: Result<Value, String>| result.map(|mut value| value["data"].take());
    match request {
        Request::Servers => Response::Servers(crate::mcp::list(client, location).await),
        Request::Target(ref server, ref integration) => {
            let list = data(send(&request).await).and_then(|mut value| {
                value
                    .as_array_mut()
                    .map(std::mem::take)
                    .ok_or_else(|| "Invalid integration list".to_owned())
            });
            Response::Target(server.clone(), integration.clone(), list)
        }
        Request::Start {
            ref integration,
            ref live,
            ..
        }
        | Request::Command {
            ref integration,
            ref live,
            ..
        } => {
            let result = data(send(&request).await);
            if !live.abandoned() {
                return Response::Started(live.clone(), result);
            }
            if let Ok(attempt) = &result {
                let cancel = Request::Cancel {
                    command: matches!(request, Request::Command { .. }),
                    integration: integration.clone(),
                    attempt: attempt_id(attempt).to_owned(),
                };
                drop(send(&cancel).await);
            }
            Response::Cancelled
        }
        Request::Status { ref attempt, .. } => {
            Response::Status(attempt.clone(), data(send(&request).await))
        }
        Request::Complete { ref attempt, .. } => {
            Response::Completed(attempt.clone(), send(&request).await.map(drop))
        }
        Request::Cancel { .. } => {
            drop(send(&request).await);
            Response::Cancelled
        }
    }
}

pub(crate) fn settle(app: &mut App, response: Response) {
    match response {
        Response::Target(server, integration, result) => target(app, &server, &integration, result),
        Response::Started(live, result) => started(app, &live, result),
        Response::Status(attempt, result) => status(app, &attempt, result),
        Response::Completed(attempt, result) => completed(app, &attempt, result),
        Response::Cancelled => {}
        Response::Servers(result) => {
            if let Ok(servers) = result {
                app.mcp = servers;
            }
            if current(app).is_some_and(|authorize| matches!(authorize.step, Step::Refreshing(..)))
            {
                app.modal = Modal::None;
            }
        }
    }
}

fn target(app: &mut App, server: &str, id: &str, result: Result<Vec<Value>, String>) {
    if !matches!(app.modal, Modal::Mcp(_)) {
        return;
    }
    let list = match result {
        Ok(list) => list,
        Err(message) => return toast(app, Variant::Error, None, message, 5000),
    };
    let found = list
        .iter()
        .find(|integration| integration["id"] == id)
        .and_then(|integration| {
            integration["methods"]
                .as_array()?
                .iter()
                .find(|method| method["type"] == "oauth")
                .map(|method| (integration.clone(), method.clone()))
        });
    let Some((integration, method)) = found else {
        return unavailable(app, server);
    };
    app.modal = Modal::Service(Box::new(Dialog::Connect(Box::new(Connect {
        integrations: list,
        stage: Stage::Authorize(Box::new(begin(
            integration,
            method,
            None,
            None,
            Origin::Mcp,
        ))),
        ..Connect::default()
    }))));
}

fn started(app: &mut App, live: &Live, result: Result<Value, String>) {
    let Some(authorize) = current(app) else {
        return;
    };
    if !matches!(&authorize.step, Step::Starting(guard, _) if guard.0.same(live)) {
        return;
    }
    let attempt = match result {
        Ok(attempt) => attempt,
        Err(message) => return fail(app, message),
    };
    if authorize.command() {
        authorize.step = Step::Command(Box::new(Command {
            attempt,
            output: String::new(),
            poll: Poll::default(),
        }));
        return;
    }
    authorize.step = if attempt["mode"] == "code" {
        Step::Code(Box::new(Code {
            attempt,
            ..Code::default()
        }))
    } else {
        Step::Auto(Box::new(Auto {
            attempt,
            entry: None,
            sent: false,
            poll: Poll::default(),
        }))
    };
}

fn status(app: &mut App, attempt: &str, result: Result<Value, String>) {
    let Some(authorize) = current(app) else {
        return;
    };
    let command = authorize.command();
    let poll = match &mut authorize.step {
        Step::Auto(auto) if attempt_id(&auto.attempt) == attempt => &mut auto.poll,
        Step::Command(step) if attempt_id(&step.attempt) == attempt => {
            if let Ok(value) = &result
                && value["status"] == "pending"
            {
                step.output = value["message"].as_str().unwrap_or_default().to_owned();
            }
            &mut step.poll
        }
        _ => return,
    };
    poll.busy = false;
    let value = match result {
        Ok(value) => value,
        Err(message) => return fail(app, message),
    };
    match value["status"].as_str() {
        Some("pending") => poll.next = Some(Instant::now() + POLL),
        Some("complete") => success(app),
        Some("failed") => fail(
            app,
            value["message"].as_str().unwrap_or_default().to_owned(),
        ),
        _ if command => fail(app, "Authentication expired".into()),
        _ => fail(app, "Authorization expired".into()),
    }
}

fn completed(app: &mut App, attempt: &str, result: Result<(), String>) {
    let Some(authorize) = current(app) else {
        return;
    };
    match &mut authorize.step {
        Step::Auto(auto) if attempt_id(&auto.attempt) == attempt => {
            let Some(entry) = &mut auto.entry else {
                return;
            };
            entry.busy = false;
            match result {
                Ok(()) => {
                    auto.sent = true;
                    auto.entry = None;
                }
                Err(message) => entry.error = Some(failure(message)),
            }
        }
        Step::Code(code) if attempt_id(&code.attempt) == attempt => match result {
            Ok(()) => success(app),
            Err(message) => code.error = Some(failure(message)),
        },
        _ => {}
    }
}

fn success(app: &mut App) {
    let Some(authorize) = current(app) else {
        return;
    };
    let message = format!("Connected {}", crate::connect::name(&authorize.integration));
    if authorize.origin == Origin::Mcp {
        let previous = std::mem::replace(&mut authorize.step, Step::Text(0, Editor::default()));
        authorize.step = Step::Refreshing(Box::new(previous), false);
    } else {
        let integration = wire::field(&authorize.integration, "id")
            .unwrap_or_default()
            .to_owned();
        crate::connect::connected(app, &integration);
    }
    toast(app, Variant::Success, None, message, 5000);
}

fn fail(app: &mut App, message: String) {
    app.modal = Modal::None;
    toast(app, Variant::Error, None, failure(message), 5000);
}

fn failure(message: String) -> String {
    if message.is_empty() {
        return "Authentication failed".into();
    }
    message
}

fn current(app: &mut App) -> Option<&mut Authorize> {
    let Modal::Service(dialog) = &mut app.modal else {
        return None;
    };
    let Dialog::Connect(connect) = dialog.as_mut() else {
        return None;
    };
    let Stage::Authorize(authorize) = &mut connect.stage else {
        return None;
    };
    Some(authorize)
}

#[cfg(not(test))]
fn browse(url: &str) {
    drop(crate::services::browse(url));
}

#[cfg(test)]
thread_local! {
    static OPENED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn browse(url: &str) {
    OPENED.with(|opened| opened.borrow_mut().push(url.to_owned()));
}

pub(crate) fn panel(authorize: &Authorize, size: (usize, usize)) -> Panel {
    view(authorize, &authorize.step, size)
}

fn view(authorize: &Authorize, step: &Step, size: (usize, usize)) -> Panel {
    let title = authorize.title();
    match step {
        Step::Select(index, list) => {
            let prompt = &authorize.prompts()[*index];
            let items = select_items(prompt);
            crate::listing::panel(
                &spec(wire::field(prompt, "message").unwrap_or_default(), &items),
                list,
                size,
            )
        }
        Step::Text(index, input) => {
            let prompt = &authorize.prompts()[*index];
            crate::listing::prompt(
                wire::field(prompt, "message").unwrap_or_default(),
                wire::field(prompt, "placeholder").unwrap_or("Search"),
                input,
                false,
                None,
                size,
            )
        }
        Step::Starting(..) if authorize.command() => {
            command_view(title, "", "Starting command...", size)
        }
        Step::Starting(..) => oauth_view(title, None, "Starting authorization...", false, size),
        Step::Auto(auto) => match &auto.entry {
            Some(entry) => prompt(
                "Authorization code",
                "Paste authorization code",
                entry,
                &auto.attempt,
                size,
            ),
            None => oauth_view(
                title,
                Some(auto),
                if auto.sent {
                    "Code submitted. Waiting for authorization..."
                } else {
                    "Waiting for authorization..."
                },
                manual(auto),
                size,
            ),
        },
        Step::Code(code) => prompt(title, "Authorization code", code, &code.attempt, size),
        Step::Command(command) => command_view(
            title,
            &command.output,
            "Waiting for command to finish...",
            size,
        ),
        Step::Refreshing(previous, _) => view(authorize, previous, size),
    }
}

fn oauth_view(
    title: &str,
    auto: Option<&Auto>,
    message: &str,
    manual: bool,
    size: (usize, usize),
) -> Panel {
    let actions: &[(&str, &str)] = match (auto.is_some(), manual) {
        (true, true) => &[("c", "copy"), ("e", "enter authorization code")],
        (true, false) => &[("c", "copy")],
        _ => &[],
    };
    account_panel(
        title,
        auto.and_then(|a| wire::field(&a.attempt, "url")),
        auto.and_then(|a| wire::field(&a.attempt, "instructions")),
        message,
        actions,
        size,
    )
}

pub(crate) fn account_panel(
    title: &str,
    value: Option<&str>,
    instructions: Option<&str>,
    message: &str,
    actions: &[(&str, &str)],
    size: (usize, usize),
) -> Panel {
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let room = width.saturating_sub(4);
    let blank = || row(width, Vec::new());
    let subdued = style(SUBDUED, PANEL, false);
    let text = |lines: Vec<String>, color: Color| {
        lines
            .into_iter()
            .map(move |line| row(width, vec![(2, line, style(color, PANEL, false))]))
    };
    let mut lines = vec![
        blank(),
        row(
            width,
            vec![
                (2, title.to_owned(), style(TEXT, PANEL, true)),
                (width.saturating_sub(5), "esc".into(), subdued),
            ],
        ),
        blank(),
    ];
    if let Some(value) = value {
        lines.extend(text(wrap(value, room), LINK));
        lines.push(blank());
    }
    if let Some(instructions) = instructions {
        lines.extend(text(wrap(instructions, room), SUBDUED));
        lines.push(blank());
    }
    lines.extend(text(wrap(message, room), SUBDUED));
    for (label, action) in actions {
        lines.push(blank());
        lines.push(row(
            width,
            vec![
                (2, (*label).into(), style(TEXT, PANEL, false)),
                (3 + terminal::cell_width(label), (*action).into(), subdued),
            ],
        ));
    }
    lines.push(blank());
    lines.truncate(dialog::bounded_height(size.1, lines.len()));
    let (x, y) = dialog::centered_origin(size, width, lines.len());
    Panel {
        x,
        y,
        width,
        lines,
        cursor: None,
    }
}

fn prompt(
    title: &str,
    placeholder: &str,
    code: &Code,
    attempt: &Value,
    size: (usize, usize),
) -> Panel {
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let room = width.saturating_sub(10);
    let blank = || row(width, Vec::new());
    let subdued = style(SUBDUED, PANEL, false);
    let text = |lines: Vec<String>, color: Color| {
        lines
            .into_iter()
            .map(move |line| row(width, vec![(6, line, style(color, PANEL, false))]))
    };
    let mut lines = vec![
        blank(),
        blank(),
        row(
            width,
            vec![
                (3, title.to_owned(), style(TEXT, PANEL, true)),
                (width.saturating_sub(7), "esc".into(), subdued),
            ],
        ),
        blank(),
        blank(),
        row(
            width,
            vec![
                (3, "▌".into(), style(dialog::INFO, PANEL, false)),
                (7, "earch".into(), subdued),
            ],
        ),
        blank(),
    ];
    lines.extend(text(
        wrap(attempt["instructions"].as_str().unwrap_or_default(), room),
        SUBDUED,
    ));
    lines.push(blank());
    lines.extend(text(
        wrap(attempt["url"].as_str().unwrap_or_default(), room),
        LINK,
    ));
    if let Some(error) = &code.error {
        lines.push(blank());
        lines.extend(text(wrap(error, room), ERROR));
    }
    let line = lines.len();
    lines.push(if code.input.text().is_empty() {
        row(width, vec![(6, placeholder.to_owned(), subdued)])
    } else {
        row(
            width,
            vec![(
                6,
                terminal::trim_cells(&terminal::safe(&code.input.text()), room),
                style(FORMFIELD, PANEL, false),
            )],
        )
    });
    if code.busy {
        lines.push(row(width, vec![(6, "⋯ Working...".into(), subdued)]));
    }
    lines.push(blank());
    lines.push(if code.busy {
        row(width, vec![(6, "processing...".into(), subdued)])
    } else {
        row(
            width,
            vec![
                (6, "Enter".into(), style(TEXT, PANEL, false)),
                (11, " confirm".into(), subdued),
            ],
        )
    });
    lines.push(blank());
    lines.truncate(dialog::bounded_height(size.1, lines.len()));
    let (x, y) = dialog::centered_origin(size, width, lines.len());
    let cursor = (!code.busy && width > 6 && line < lines.len())
        .then(|| (x + 6 + code.input.cursor_cells().min(room), y + line));
    Panel {
        x,
        y,
        width,
        lines,
        cursor,
    }
}

fn command_view(title: &str, output: &str, message: &str, size: (usize, usize)) -> Panel {
    let width = dialog::bounded_width(size.0, dialog::PANEL_WIDTH);
    let room = width.saturating_sub(4);
    let blank = || row(width, Vec::new());
    let subdued = style(SUBDUED, PANEL, false);
    let band = |text: String| {
        let pad = width.saturating_sub(2 + terminal::cell_width(&text));
        row(
            width,
            vec![(
                0,
                format!("  {text}{}", " ".repeat(pad)),
                style(TEXT, BAND, false),
            )],
        )
    };
    let mut lines = vec![
        blank(),
        row(
            width,
            vec![
                (2, title.to_owned(), style(TEXT, PANEL, true)),
                (width.saturating_sub(11), "esc close".into(), subdued),
            ],
        ),
        blank(),
        band(String::new()),
    ];
    lines.extend(wrap(output.trim(), room).into_iter().map(band));
    lines.push(band(String::new()));
    lines.push(blank());
    lines.extend(
        wrap(message, room)
            .into_iter()
            .map(|line| row(width, vec![(2, line, subdued)])),
    );
    lines.push(blank());
    lines.truncate(dialog::bounded_height(size.1, lines.len()));
    let (x, y) = dialog::centered_origin(size, width, lines.len());
    Panel {
        x,
        y,
        width,
        lines,
        cursor: None,
    }
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    text.split('\n')
        .flat_map(|line| wrap_line(line, width))
        .collect()
}

fn breakable(part: &str) -> bool {
    part.trim().is_empty()
        || matches!(
            part,
            "-" | "/"
                | "\\"
                | "."
                | ","
                | ";"
                | ":"
                | "!"
                | "?"
                | "("
                | ")"
                | "["
                | "]"
                | "{"
                | "}"
        )
}

fn wrap_line(line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut skipping = false;
    for part in line.graphemes(true) {
        let space = part.trim().is_empty();
        if skipping && space {
            continue;
        }
        skipping = false;
        let used = current
            .iter()
            .map(|part| terminal::cell_width(part))
            .sum::<usize>();
        if used + terminal::cell_width(part) <= width {
            current.push(part);
            continue;
        }
        if space {
            lines.push(current.concat());
            current.clear();
            skipping = true;
            continue;
        }
        let opportunity = current
            .iter()
            .rposition(|part| breakable(part))
            .map(|at| at + 1)
            .filter(|at| *at < current.len());
        let rest = opportunity.map_or_else(Vec::new, |at| current.split_off(at));
        lines.push(current.concat());
        current = rest;
        current.push(part);
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current.concat());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        testing::{compare, encode, fixture},
    };

    const SIZE: (usize, usize) = (110, 50);
    const URL: &str =
        "https://auth.openai.com/oauth/authorize?client_id=app_ycoding&state=state_123";

    fn app() -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/palette-keyboard".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_palette_keyboard".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = json!({
            "id": "ses_palette_keyboard",
            "title": "Palette keyboard",
            "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
            "cost": 0,
        });
        app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.branch = Some("main".into());
        app.autonomy = json!({
            "mode": "normal",
            "permissions": "manual",
            "guardrails": "manual",
            "answers": "manual",
            "effective": {"permissions": "manual", "guardrails": "manual", "answers": "manual", "inherited": {}, "deferred": false},
        });
        app.services.keep_awake = Some(json!({"state": "off"}));
        app
    }

    fn render(app: &App, size: (usize, usize)) -> String {
        let mut frame = crate::view::session_frame(app, size, "local", None, 0);
        crate::actions::overlay(app, &mut frame, size);
        match &app.modal {
            Modal::Service(dialog) => {
                dialog::overlay(&mut frame, crate::services::panel(app, dialog, size))
            }
            Modal::Mcp(state) => {
                dialog::overlay(&mut frame, crate::mcp::panel(&app.mcp, state, size))
            }
            _ => {}
        }
        crate::actions::present_toast(app.actions.toast.as_ref(), &mut frame, size);
        encode(&frame, (0, 0, size.0, size.1))
    }

    fn check(name: &str, app: &App, size: (usize, usize)) -> Option<String> {
        let name = format!("{name}-{}x{}", size.0, size.1);
        compare(
            &name,
            &fixture(&format!("{name}.panel")),
            &render(app, size),
        )
    }

    fn press(app: &mut App, keys: &[Key], size: (usize, usize)) {
        for key in keys {
            app.press(key.clone(), size);
        }
    }

    fn typed(text: &str) -> Vec<Key> {
        text.chars().map(Key::Char).collect()
    }

    fn integrations(prompts: Option<Value>) -> Vec<Value> {
        let mut chatgpt = json!({"type": "oauth", "id": "chatgpt", "label": "ChatGPT Plus/Pro"});
        if let Some(prompts) = prompts {
            chatgpt["prompts"] = prompts;
        }
        vec![
            json!({"id": "openai", "name": "OpenAI", "methods": [chatgpt, {"type": "key"}], "connections": []}),
            json!({"id": "anthropic", "name": "Anthropic", "methods": [{"type": "oauth", "id": "claude", "label": "Claude Pro/Max"}, {"type": "key"}], "connections": [{"type": "credential", "id": "cred_2", "label": "work", "active": true, "kind": "oauth", "status": "connected"}]}),
            json!({"id": "openrouter", "name": "OpenRouter", "methods": [{"type": "command", "id": "cli", "label": "Sign in with OpenRouter CLI", "command": ["openrouter", "login"]}], "connections": []}),
        ]
    }

    fn regions() -> Value {
        json!([
            {"type": "select", "key": "region", "message": "Choose a region", "options": [{"label": "United States", "value": "us", "hint": "Default"}, {"label": "Europe", "value": "eu"}]},
            {"type": "text", "key": "workspace", "message": "Workspace ID", "placeholder": "ws_...", "when": {"key": "region", "op": "eq", "value": "eu"}},
        ])
    }

    fn connect(prompts: Option<Value>, keys: &[Key]) -> App {
        let mut app = app();
        press(
            &mut app,
            &[&typed("/connect")[..], &[Key::Enter]].concat(),
            SIZE,
        );
        crate::services::settle(
            &mut app,
            crate::services::Response::Connect(crate::connect::Response::Loaded(Ok((
                integrations(prompts),
                vec!["openai".into(), "anthropic".into(), "openrouter".into()],
            )))),
        );
        press(&mut app, keys, SIZE);
        app
    }

    fn chatgpt() -> Vec<Key> {
        vec![Key::Enter, Key::Enter, Key::Enter]
    }

    fn command() -> Vec<Key> {
        vec![Key::Down, Key::Down, Key::Enter, Key::Enter]
    }

    fn auto() -> Value {
        json!({"attemptID": "con_auto", "url": URL, "instructions": "Enter code ABCD-EFGH when prompted", "mode": "auto", "manualCode": true, "time": {"created": 1, "expires": 2}})
    }

    fn code_attempt() -> Value {
        json!({"attemptID": "con_code", "url": URL, "instructions": "Paste the authorization code", "mode": "code", "time": {"created": 1, "expires": 2}})
    }

    fn due(app: &mut App) -> Option<Request> {
        match crate::connect::due(app)? {
            crate::services::Request::Connect(crate::connect::Request::Authorize(request)) => {
                Some(request)
            }
            other => panic!("unexpected request {other:?}"),
        }
    }

    fn reply(app: &mut App, response: Response) {
        crate::services::settle(
            app,
            crate::services::Response::Connect(crate::connect::Response::Authorize(response)),
        );
    }

    fn start(app: &mut App, attempt: Value) -> Request {
        let request = due(app).expect("start request");
        let (Request::Start { live, .. } | Request::Command { live, .. }) = &request else {
            panic!("expected a start request, got {request:?}");
        };
        reply(app, Response::Started(live.clone(), Ok(attempt)));
        request
    }

    fn pending(app: &mut App, attempt: &str, status: Value) {
        assert!(matches!(
            due(app),
            Some(Request::Status { attempt: polled, .. }) if polled == attempt
        ));
        reply(app, Response::Status(attempt.into(), Ok(status)));
    }

    fn toasted(app: &App) -> Option<&str> {
        app.actions
            .toast
            .as_ref()
            .map(|toast| toast.message.as_str())
    }

    fn requests(next: Next) -> Vec<Request> {
        let Next::Requests(requests) = next else {
            return Vec::new();
        };
        requests
            .into_iter()
            .map(|request| match request {
                crate::services::Request::Connect(crate::connect::Request::Authorize(request)) => {
                    request
                }
                other => panic!("unexpected request {other:?}"),
            })
            .collect()
    }

    fn mcp_app(integration: bool) -> App {
        let mut app = app();
        app.mcp = vec![
            json!({"name": "search", "status": {"status": "pending"}}),
            json!({"name": "browser", "status": {"status": "connected"}}),
            json!({"name": "github", "status": {"status": "needs_auth"}}),
            json!({"name": "linear", "status": {"status": "failed", "error": "spawn npx ENOENT: the linear-mcp command was not found on PATH while starting the server. Install it with npm install -g linear-mcp and restart the connection."}}),
            json!({"name": "local-db", "status": {"status": "disabled"}}),
            json!({"name": "registry", "status": {"status": "needs_client_registration", "error": "Server requires a pre-registered client ID"}}),
        ];
        if integration {
            app.mcp[2]["integrationID"] = json!("mcp-github");
        }
        press(
            &mut app,
            &[
                &[Key::Ctrl('x'), Key::Char('/')][..],
                &typed("MCP servers"),
                &[Key::Enter],
            ]
            .concat(),
            SIZE,
        );
        app
    }

    fn opened() -> Vec<String> {
        OPENED.with(|opened| opened.borrow().clone())
    }

    fn link_row(app: &App, url: &str) -> (usize, usize, usize) {
        let Modal::Service(dialog) = &app.modal else {
            panic!("no service dialog");
        };
        let panel = crate::services::panel(app, dialog, SIZE);
        let at = panel
            .lines
            .iter()
            .position(|line| line.text.contains(url))
            .expect("link row");
        (panel.x, panel.y + at, terminal::cell_width(url))
    }

    fn current_stage(app: &mut App) -> Option<&mut Stage> {
        let Modal::Service(dialog) = &mut app.modal else {
            return None;
        };
        let Dialog::Connect(connect) = dialog.as_mut() else {
            return None;
        };
        Some(&mut connect.stage)
    }

    #[test]
    fn grok_manual_entry_is_visible_beside_the_browser_link() {
        let base = "https://accounts.x.ai/oauth2/device";
        let link = format!("{base}?user_code=TEST-ONLY");
        for instructions in [
            format!("Open {base} on any device and enter code: TEST-ONLY"),
            format!("Open {base} on any device.\nEnter code: TEST-ONLY"),
        ] {
            for size in [(80, 24), (110, 50)] {
                let panel = account_panel(
                    "Grok",
                    Some(&link),
                    Some(&instructions),
                    "Waiting for authorization...",
                    &[("c", "copy")],
                    size,
                );
                let text = panel
                    .lines
                    .iter()
                    .map(|line| line.text.trim())
                    .collect::<Vec<_>>()
                    .join(" ");
                assert!(text.contains(&link));
                assert!(text.contains(&format!("Open {base} on any device")));
                assert!(text.contains("code: TEST-ONLY"));
                if instructions.contains('\n') {
                    assert!(
                        panel
                            .lines
                            .iter()
                            .any(|line| line.text.trim() == "Enter code: TEST-ONLY")
                    );
                }
                assert!(text.contains("c copy"));
                assert_eq!(code(&instructions).as_deref(), Some("TEST-ONLY"));
            }
        }
    }

    #[test]
    fn oauth_waiting_panel_stays_centered_with_its_actions_visible() {
        let attempt = Auto {
            attempt: auto(),
            entry: None,
            sent: false,
            poll: Poll::default(),
        };
        for (size, x, width) in [((110, 50), 6, 98), ((80, 24), 1, 78)] {
            let panel = oauth_view(
                "Authorize",
                Some(&attempt),
                "Waiting for authorization...",
                true,
                size,
            );
            assert_eq!((panel.x, panel.width), (x, width));
            assert_eq!(panel.y, (size.1 - panel.lines.len()).div_ceil(2));
            assert!(
                panel
                    .lines
                    .iter()
                    .any(|line| line.text.contains("enter authorization code"))
            );
            assert!(panel.lines.iter().any(|line| line.text.contains("c copy")));
        }
    }

    #[test]
    fn centered_oauth_dialogs_keep_authorization_transitions() {
        let mut failures = Vec::new();
        let mut app = connect(None, &chatgpt());
        assert!(render(&app, SIZE).contains("Starting authorization..."));
        let request = start(&mut app, auto());
        assert!(matches!(
            &request,
            Request::Start { integration, method, label: Some(label), credential: None, .. }
                if integration == "openai" && method == "chatgpt" && label == "default"
        ));
        pending(&mut app, "con_auto", json!({"status": "pending"}));
        assert!(render(&app, SIZE).contains("Waiting for authorization..."));
        assert!(render(&app, (80, 24)).contains("Waiting for authorization..."));
        press(&mut app, &[Key::Char('e')], SIZE);
        assert!(render(&app, SIZE).contains("Paste authorization code"));
        press(&mut app, &typed("abc123"), SIZE);
        press(&mut app, &[Key::Enter], SIZE);
        reply(&mut app, Response::Completed("con_auto".into(), Ok(())));
        assert!(render(&app, SIZE).contains("Code submitted. Waiting for authorization..."));

        let mut app = connect(None, &chatgpt());
        start(&mut app, code_attempt());
        assert!(render(&app, SIZE).contains("Paste the authorization code"));
        press(&mut app, &typed("bad"), SIZE);
        press(&mut app, &[Key::Enter], SIZE);
        reply(
            &mut app,
            Response::Completed("con_code".into(), Err("Invalid authorization code".into())),
        );
        assert!(render(&app, SIZE).contains("Invalid authorization code"));

        for (name, status) in [
            (
                "failed",
                json!({"status": "failed", "message": "Access denied by the provider"}),
            ),
            ("expired", json!({"status": "expired"})),
        ] {
            let mut app = connect(None, &chatgpt());
            start(&mut app, auto());
            pending(&mut app, "con_auto", status);
            failures.extend(check(&format!("services-connect-oauth-{name}"), &app, SIZE));
        }

        let mut app = connect(None, &chatgpt());
        start(&mut app, auto());
        press(&mut app, &[Key::Escape], SIZE);
        failures.extend(check("services-connect-oauth-cancel", &app, SIZE));

        let mut app = connect(Some(regions()), &chatgpt());
        assert!(render(&app, SIZE).contains("Choose a region"));
        press(&mut app, &[Key::Down, Key::Enter], SIZE);
        assert!(render(&app, SIZE).contains("Workspace ID"));

        let mut app = connect(
            None,
            &[
                Key::Down,
                Key::Enter,
                Key::Down,
                Key::Down,
                Key::Down,
                Key::Enter,
            ],
        );
        let mut reconnect = auto();
        reconnect["url"] = json!("https://claude.ai/oauth/authorize?code=true");
        reconnect["instructions"] = json!("");
        let request = start(&mut app, reconnect);
        assert!(matches!(
            &request,
            Request::Start { integration, method, label: None, credential: Some(credential), .. }
                if integration == "anthropic" && method == "claude" && credential == "cred_2"
        ));
        pending(&mut app, "con_auto", json!({"status": "pending"}));
        assert!(render(&app, SIZE).contains("https://claude.ai/oauth/authorize?code=true"));

        let mut app = connect(None, &command());
        assert!(render(&app, SIZE).contains("Starting command..."));
        start(&mut app, json!({"attemptID": "con_command"}));
        pending(
            &mut app,
            "con_command",
            json!({"status": "pending", "message": "Opening https://openrouter.ai/auth in your browser\nWaiting for the CLI to finish signing in"}),
        );
        assert!(render(&app, SIZE).contains("Waiting for command to finish..."));
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn mcp_authorization_matches_the_bun_oracle() {
        let mut failures = Vec::new();
        let mut app = mcp_app(false);
        press(&mut app, &[Key::Down, Key::Enter], SIZE);
        assert!(render(&app, SIZE).contains("MCP servers"));
        assert!(render(&app, SIZE).contains("authorization method is unavailable"));

        let mut app = mcp_app(true);
        press(&mut app, &[Key::Down], SIZE);
        assert!(matches!(
            &requests(mcp(&mut app, "github"))[..],
            [Request::Target(server, integration)] if server == "github" && integration == "mcp-github"
        ));
        let list = vec![
            json!({"id": "mcp-github", "name": "github", "methods": [{"type": "oauth", "id": "oauth", "label": "Authorize github"}], "connections": []}),
        ];
        reply(
            &mut app,
            Response::Target("github".into(), "mcp-github".into(), Ok(list)),
        );
        let request = start(
            &mut app,
            json!({"attemptID": "con_mcp", "url": "https://github.com/login/oauth/authorize?client_id=Iv1.ycoding&state=mcp_state", "instructions": "", "mode": "auto"}),
        );
        assert_eq!(
            operation(&request).1["payload"],
            json!({"methodID": "oauth", "inputs": {}})
        );
        pending(&mut app, "con_mcp", json!({"status": "pending"}));
        assert!(render(&app, SIZE).contains("Waiting for authorization..."));
        reply(
            &mut app,
            Response::Status("con_mcp".into(), Ok(json!({"status": "complete"}))),
        );
        assert!(matches!(due(&mut app), Some(Request::Servers)));
        assert!(matches!(app.modal, Modal::Service(_)));
        let mut servers = app.mcp.clone();
        servers[2]["status"]["status"] = json!("connected");
        reply(&mut app, Response::Servers(Ok(servers)));
        assert_eq!(app.mcp[2]["status"]["status"], "connected");
        failures.extend(check("mcp-authorize-complete", &app, SIZE));
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn mcp_authorization_without_an_oauth_method_stays_in_the_mcp_dialog() {
        let mut app = mcp_app(true);
        reply(
            &mut app,
            Response::Target(
                "github".into(),
                "mcp-github".into(),
                Ok(vec![
                    json!({"id": "mcp-github", "name": "github", "methods": [{"type": "key"}], "connections": []}),
                ]),
            ),
        );
        assert!(matches!(app.modal, Modal::Mcp(_)));
        assert_eq!(
            toasted(&app),
            Some("MCP server github requires OAuth, but its authorization method is unavailable")
        );
    }

    #[test]
    fn requests_follow_the_runtime_operations() {
        let live = Live::default();
        let cases = [
            (
                Request::Start {
                    integration: "openai".into(),
                    method: "chatgpt".into(),
                    inputs: json!({"region": "eu"}),
                    label: Some("work".into()),
                    credential: None,
                    live: live.clone(),
                },
                "integration.oauth.connect",
                json!({"params": {"integrationID": "openai"}, "payload": {"methodID": "chatgpt", "inputs": {"region": "eu"}, "label": "work"}, "query": {}}),
            ),
            (
                Request::Start {
                    integration: "anthropic".into(),
                    method: "claude".into(),
                    inputs: json!({}),
                    label: Some("ignored".into()),
                    credential: Some("cred_2".into()),
                    live: live.clone(),
                },
                "integration.oauth.connect",
                json!({"params": {"integrationID": "anthropic"}, "payload": {"methodID": "claude", "inputs": {}, "credentialID": "cred_2"}, "query": {}}),
            ),
            (
                Request::Command {
                    integration: "openrouter".into(),
                    method: "cli".into(),
                    label: Some("default".into()),
                    live,
                },
                "integration.command.connect",
                json!({"params": {"integrationID": "openrouter"}, "payload": {"methodID": "cli", "label": "default"}, "query": {}}),
            ),
            (
                Request::Status {
                    command: false,
                    integration: "openai".into(),
                    attempt: "con_1".into(),
                },
                "integration.oauth.status",
                json!({"params": {"integrationID": "openai", "attemptID": "con_1"}, "query": {}}),
            ),
            (
                Request::Status {
                    command: true,
                    integration: "openrouter".into(),
                    attempt: "con_2".into(),
                },
                "integration.command.status",
                json!({"params": {"integrationID": "openrouter", "attemptID": "con_2"}, "query": {}}),
            ),
            (
                Request::Complete {
                    integration: "openai".into(),
                    attempt: "con_1".into(),
                    code: "abc".into(),
                },
                "integration.oauth.complete",
                json!({"params": {"integrationID": "openai", "attemptID": "con_1"}, "payload": {"code": "abc"}, "query": {}}),
            ),
            (
                Request::Cancel {
                    command: false,
                    integration: "openai".into(),
                    attempt: "con_1".into(),
                },
                "integration.oauth.cancel",
                json!({"params": {"integrationID": "openai", "attemptID": "con_1"}, "query": {}}),
            ),
            (
                Request::Cancel {
                    command: true,
                    integration: "openrouter".into(),
                    attempt: "con_2".into(),
                },
                "integration.command.cancel",
                json!({"params": {"integrationID": "openrouter", "attemptID": "con_2"}, "query": {}}),
            ),
            (
                Request::Target("github".into(), "mcp-github".into()),
                "integration.list",
                json!({"query": {}}),
            ),
        ];
        for (request, name, input) in cases {
            assert_eq!(operation(&request), (name, input), "{request:?}");
        }
    }

    #[test]
    fn automatic_attempts_open_links_on_click_poll_copy_and_cancel() {
        OPENED.with(|opened| opened.borrow_mut().clear());
        let mut app = connect(None, &chatgpt());
        start(&mut app, auto());
        assert!(opened().is_empty());
        pending(&mut app, "con_auto", json!({"status": "pending"}));
        assert!(opened().is_empty());
        let (x, y, url) = link_row(&app, URL);
        press(&mut app, &[Key::Click { col: x, row: y - 2 }], SIZE);
        press(&mut app, &[Key::Click { col: x, row: y + 2 }], SIZE);
        assert!(opened().is_empty());
        press(
            &mut app,
            &[Key::Click {
                col: x + url + 5,
                row: y,
            }],
            SIZE,
        );
        assert_eq!(opened(), vec![URL.to_owned()]);
        assert!(matches!(app.modal, Modal::Service(_)));
        assert!(due(&mut app).is_none());
        assert!(matches!(
            crate::services::key(&mut app, Key::Char('c'), SIZE),
            Next::Copy(value) if value == "ABCD-EFGH"
        ));
        assert_eq!(toasted(&app), Some("Copied to clipboard"));
        press(&mut app, &[Key::Char('e'), Key::Enter], SIZE);
        let (x, y, _) = link_row(&app, URL);
        press(&mut app, &[Key::Click { col: x + 8, row: y }], SIZE);
        assert_eq!(opened(), vec![URL.to_owned(), URL.to_owned()]);
        let Some(Stage::Authorize(authorize)) = current_stage(&mut app) else {
            panic!("authorization closed");
        };
        let Step::Auto(auto) = &mut authorize.step else {
            panic!("automatic attempt replaced");
        };
        assert_eq!(
            auto.entry.as_ref().and_then(|entry| entry.error.as_deref()),
            Some("Enter an authorization code")
        );
        auto.poll.next = None;
        assert!(matches!(due(&mut app), Some(Request::Status { .. })));
        assert!(matches!(
            &requests(crate::services::key(&mut app, Key::Escape, SIZE))[..],
            [Request::Cancel { command: false, integration, attempt }]
                if integration == "openai" && attempt == "con_auto"
        ));
        assert!(matches!(app.modal, Modal::None));
        reply(
            &mut app,
            Response::Status("con_auto".into(), Ok(json!({"status": "complete"}))),
        );
        assert_eq!(toasted(&app), Some("Copied to clipboard"));
    }

    #[test]
    fn completion_closes_connect_and_settled_attempts_are_not_cancelled() {
        let mut app = connect(None, &chatgpt());
        start(&mut app, auto());
        pending(&mut app, "con_auto", json!({"status": "complete"}));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(toasted(&app), Some("Connected OpenAI"));

        OPENED.with(|opened| opened.borrow_mut().clear());
        let mut app = connect(None, &chatgpt());
        start(&mut app, code_attempt());
        assert!(due(&mut app).is_none());
        assert!(opened().is_empty());
        let (x, y, _) = link_row(&app, URL);
        press(
            &mut app,
            &[Key::Click {
                col: x + 8,
                row: y - 2,
            }],
            SIZE,
        );
        assert!(opened().is_empty());
        press(&mut app, &[Key::Click { col: x + 8, row: y }], SIZE);
        assert_eq!(opened(), vec![URL.to_owned()]);
        press(&mut app, &typed("abc"), SIZE);
        assert!(matches!(
            &requests(crate::services::key(&mut app, Key::Enter, SIZE))[..],
            [Request::Complete { attempt, code, .. }] if attempt == "con_code" && code == "abc"
        ));
        reply(&mut app, Response::Completed("con_code".into(), Ok(())));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(toasted(&app), Some("Connected OpenAI"));

        let mut app = connect(None, &chatgpt());
        let request = due(&mut app).expect("start request");
        reply(&mut app, Response::Started(Live::default(), Ok(auto())));
        assert!(due(&mut app).is_none());
        let Request::Start { live, .. } = request else {
            panic!("expected an OAuth start");
        };
        reply(&mut app, Response::Started(live, Err(String::new())));
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(toasted(&app), Some("Authentication failed"));
    }

    #[test]
    fn leaving_while_starting_abandons_the_attempt() {
        let mut app = connect(None, &command());
        let Some(Request::Command { live, label, .. }) = due(&mut app) else {
            panic!("expected a command start");
        };
        assert_eq!(label.as_deref(), Some("default"));
        assert!(!live.abandoned());
        assert!(requests(crate::services::key(&mut app, Key::Escape, SIZE)).is_empty());
        assert!(live.abandoned());
        reply(
            &mut app,
            Response::Started(live, Ok(json!({"attemptID": "con_command"}))),
        );
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn prompts_follow_conditions_and_reach_the_start_request() {
        let mut app = connect(Some(regions()), &chatgpt());
        press(&mut app, &[Key::Enter], SIZE);
        assert!(matches!(
            due(&mut app),
            Some(Request::Start { inputs, .. }) if inputs == json!({"region": "us"})
        ));
        let mut app = connect(Some(regions()), &chatgpt());
        press(&mut app, &[Key::Down, Key::Enter], SIZE);
        press(&mut app, &typed("ws_1"), SIZE);
        press(&mut app, &[Key::Enter], SIZE);
        assert!(matches!(
            due(&mut app),
            Some(Request::Start { inputs, .. }) if inputs == json!({"region": "eu", "workspace": "ws_1"})
        ));
        let mut app = connect(Some(regions()), &chatgpt());
        press(&mut app, &[Key::Escape], SIZE);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn command_failures_and_expiry_report_like_bun() {
        let mut app = connect(None, &command());
        start(&mut app, json!({"attemptID": "con_command"}));
        pending(&mut app, "con_command", json!({"status": "expired"}));
        assert_eq!(toasted(&app), Some("Authentication expired"));
        let mut app = connect(None, &command());
        start(&mut app, json!({"attemptID": "con_command"}));
        pending(
            &mut app,
            "con_command",
            json!({"status": "failed", "message": "openrouter exited with 1"}),
        );
        assert_eq!(toasted(&app), Some("openrouter exited with 1"));
        assert!(matches!(app.modal, Modal::None));
        let mut app = connect(None, &command());
        start(&mut app, json!({"attemptID": "con_command"}));
        assert!(matches!(
            &requests(crate::services::key(&mut app, Key::Escape, SIZE))[..],
            [Request::Cancel { command: true, attempt, .. }] if attempt == "con_command"
        ));
    }

    #[test]
    fn device_codes_and_wrapping_follow_the_bun_rules() {
        assert_eq!(
            code("Enter code ABCD-EFGH when prompted").as_deref(),
            Some("ABCD-EFGH")
        );
        assert_eq!(code("use ABCDE-FGHIJK").as_deref(), Some("BCDE-FGHIJ"));
        assert_eq!(code("no code here"), None);
        assert_eq!(
            wrap(URL, 76),
            vec![
                "https://auth.openai.com/oauth/authorize?",
                "client_id=app_ycoding&state=state_123"
            ]
        );
        assert_eq!(wrap("aaaa&bbbbbbbbb", 10), vec!["aaaa&bbbbb", "bbbb"]);
        assert_eq!(wrap("aaaa/bbbbbbbbb", 10), vec!["aaaa/", "bbbbbbbbb"]);
    }
}
