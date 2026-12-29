use crate::{
    actions::{Variant, toast},
    chrome::{ERROR, SUCCESS},
    dialog::{self, PANEL, Panel, SUBDUED, TEXT, row, style},
    services::{Dialog, Next, Request},
    session::{App, Modal},
    style::ContentStyle,
    terminal::{self, Editor, Key},
    wire,
};
use compio::time::timeout;
use serde_json::{Value, json};
use std::{io, time::Duration};
use ycoding_client::invitation::{
    ACCOUNT, Answered, DECLINED, DESTINATION, EXPIRY, Invitation, Outcome,
};
use ycoding_client::{Client, Scope};

pub(crate) const DEFAULT_RELAY: &str = "https://ycoding.althenia.app";
const ENROLL_TIMEOUT: Duration = Duration::from_secs(60);
const VALUE: usize = 18;
const CHOICE_VALUE: usize = 30;

fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

pub(crate) fn origin(text: &str) -> io::Result<String> {
    let invalid = || {
        error(format!(
            "Invalid relay origin: {text}. Use an https origin such as {DEFAULT_RELAY}"
        ))
    };
    let url = url::Url::parse(text.trim()).map_err(|_| invalid())?;
    let origin = url.origin();
    if !origin.is_tuple() || !matches!(url.scheme(), "https" | "http") {
        return Err(invalid());
    }
    Ok(origin.ascii_serialization())
}

pub(crate) fn code(line: &str) -> io::Result<String> {
    let code = line.trim().to_ascii_uppercase();
    if code.is_empty() {
        return Err(error("An enrollment code is required"));
    }
    Ok(code)
}

pub(crate) fn enrollment(
    enrollment_id: &str,
    name: Option<&str>,
    relay: &str,
    replace: bool,
    code: &str,
) -> io::Result<Value> {
    let mut payload = json!({
        "relayOrigin": origin(relay)?,
        "enrollmentID": enrollment_id.trim(),
        "code": code,
    });
    if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
        payload["name"] = json!(name);
    }
    if replace {
        payload["replace"] = json!(true);
    }
    Ok(json!({ "payload": payload }))
}

pub(crate) fn server_failure(type_name: &str, value: &Value) -> String {
    let field = |key: &str| value[key].as_str().unwrap_or("");
    let described = match (field("_tag"), field("code")) {
        ("RemoteEnrollmentError", "invalid_origin") => {
            Some("The relay origin is not a valid https origin.")
        }
        ("RemoteEnrollmentError", "invalid_code") => Some(
            "The enrollment code is invalid. Enter the one-use code exactly as shown, like ABCD-EFGH-JKLM-NPQR-STUV.",
        ),
        ("RemoteEnrollmentError", "already_enrolled") => Some(
            "This machine is already enrolled. Run ycoding remote status, or pass --replace to enroll it again.",
        ),
        ("RemoteEnrollmentError", "relay_rejected") => Some(
            "The relay rejected the enrollment. The code may be expired or already used; create a new enrollment in Settings, Devices.",
        ),
        ("RemoteEnrollmentError", "relay_unavailable") => {
            Some("The relay could not be reached. Check the relay origin and network, then retry.")
        }
        ("RemoteEnrollmentError", "key_failed") => Some("The device key could not be generated."),
        ("RemoteEnrollmentError", "store_failed") => {
            Some("The device enrollment could not be saved in the YCoding state directory.")
        }
        ("RemoteEnrollmentPartialFailure", _) => Some(
            "The relay enrolled this device but it could not be saved locally. Create a new enrollment and run ycoding remote enroll again with --replace.",
        ),
        _ => None,
    };
    if let Some(described) = described {
        return described.into();
    }
    match (field("message"), field("_tag")) {
        ("", "") => type_name.to_owned(),
        ("", tag) => tag.to_owned(),
        (message, _) => message.to_owned(),
    }
}

fn web(relay: &str, screen: u8) -> String {
    format!(
        "{}/remote/settings#screen/{screen}",
        relay.trim_end_matches('/')
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    Devices,
    SignIn,
    Invitation,
    Pairing,
}

pub(crate) struct Account {
    page: Page,
    back: Option<Start>,
    scroll: usize,
    pub(crate) devices: crate::manage::Devices,
}

enum Page {
    Devices,
    Pairing,
    SignIn(Box<SignIn>),
    Invitation(Stage),
}

impl Account {
    pub(crate) fn destination(&self) -> &'static str {
        match &self.page {
            Page::Devices => "account",
            Page::Pairing => "pair",
            Page::Invitation(_) => "invite",
            Page::SignIn(form) if matches!(form.step, Step::Code | Step::Enrolling(_)) => "code",
            Page::SignIn(_) => "signin",
        }
    }
}

struct SignIn {
    relay: Editor,
    enrollment: Editor,
    code: Editor,
    step: Step,
    replace: bool,
    error: Option<String>,
}

#[derive(PartialEq)]
enum Step {
    Relay,
    Enrollment,
    Code,
    Enrolling(u64),
    Enrolled(String),
}

enum Stage {
    Link { input: Box<Editor>, invalid: bool },
    Review(Invitation),
    Accepting { serial: u64, invitation: Invitation },
    Answered(Answered),
    Declined,
}

pub(crate) struct Enroll {
    pub serial: u64,
    payload: Value,
}

impl std::fmt::Debug for Enroll {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Enroll")
            .field("serial", &self.serial)
            .finish_non_exhaustive()
    }
}

fn device(app: &App) -> Option<&Value> {
    let device = &app.services.remote.status()["device"];
    device.is_object().then_some(device)
}

fn relay(app: &App) -> String {
    device(app)
        .and_then(|device| wire::field(device, "relayOrigin"))
        .unwrap_or(DEFAULT_RELAY)
        .to_owned()
}

fn page(app: &App, start: Start) -> Page {
    match start {
        Start::Devices => Page::Devices,
        Start::Pairing => Page::Pairing,
        Start::Invitation => Page::Invitation(Stage::Link {
            input: Box::default(),
            invalid: false,
        }),
        Start::SignIn => {
            let mut input = Editor::default();
            input.insert(&relay(app));
            Page::SignIn(Box::new(SignIn {
                relay: input,
                enrollment: Editor::default(),
                code: Editor::default(),
                step: Step::Relay,
                replace: device(app).is_some(),
                error: None,
            }))
        }
    }
}

pub(crate) fn open(app: &mut App, start: Start) -> Next {
    let account = Account {
        page: page(app, start),
        back: None,
        scroll: 0,
        devices: Default::default(),
    };
    app.modal = Modal::Service(Box::new(Dialog::Account(Box::new(account))));
    let mut requests = app.services.remote.refresh();
    if start == Start::Devices
        && let Some(request) = crate::manage::account_devices(app)
    {
        crate::manage::settle(app, crate::manage::Devices::Reading);
        requests.push(request);
    }
    Next::Requests(requests)
}

pub(crate) fn connection(app: &mut App) -> Next {
    match app.services.remote.toggle() {
        Ok(request) => Next::Requests(vec![request]),
        Err(message) => {
            toast(
                app,
                Variant::Error,
                Some("Remote connection"),
                message,
                6000,
            );
            Next::None
        }
    }
}

pub(crate) fn key(
    app: &mut App,
    account: &mut Account,
    key: Key,
    size: (usize, usize),
) -> (bool, Next) {
    let geometry = dialog::page_geometry(size);
    let close =
        geometry.0 + geometry.2.saturating_sub(5)..geometry.0 + geometry.2.saturating_sub(2);
    let escape = key == Key::Escape
        || matches!(&key, Key::Click { col, row } if *row == geometry.1 + 1 && close.contains(col));
    if escape {
        return match account.back.take() {
            Some(back) => {
                account.page = page(app, back);
                account.scroll = 0;
                (true, Next::None)
            }
            None => (false, Next::None),
        };
    }
    if crate::pages::split(size)
        && matches!(account.page, Page::Devices | Page::Pairing)
        && matches!(key, Key::Tab | Key::Char('/'))
    {
        return (
            false,
            crate::controls::open_list(app, crate::pages::PageId::Account),
        );
    }
    match account.page {
        Page::Devices => (true, list_key(app, account, Start::Devices, key, size)),
        Page::Pairing => (true, list_key(app, account, Start::Pairing, key, size)),
        Page::SignIn(ref mut sign_in) => {
            if key == Key::Ctrl('o') {
                return match origin(&sign_in.relay.text()) {
                    Ok(relay) => (true, Next::Browse(web(&relay, 67))),
                    Err(failure) => {
                        sign_in.error = Some(failure.to_string());
                        (true, Next::None)
                    }
                };
            }
            match sign_in.step {
                Step::Enrolling(_) => (true, Next::None),
                Step::Enrolled(_) => match key {
                    Key::Char('c') if app.services.remote.state() == "off" => {
                        (true, connection(app))
                    }
                    Key::Enter => match account.back.take() {
                        Some(back) => {
                            account.page = page(app, back);
                            (true, Next::None)
                        }
                        None => (false, Next::None),
                    },
                    _ => (true, Next::None),
                },
                _ => (true, sign_in_key(app, sign_in, key)),
            }
        }
        Page::Invitation(ref mut stage) => (true, invitation_key(app, stage, key)),
    }
}

fn list_key(
    app: &mut App,
    account: &mut Account,
    from: Start,
    key: Key,
    size: (usize, usize),
) -> Next {
    match key {
        Key::Up
        | Key::Down
        | Key::Home
        | Key::End
        | Key::PageUp
        | Key::PageDown
        | Key::Wheel { .. } => {
            let (panel, overflow) = paint(app, account, size);
            let page = panel.lines.len().saturating_sub(6).max(1);
            let current = account.scroll.min(overflow);
            account.scroll = match key {
                Key::Home => 0,
                Key::End => overflow,
                Key::PageUp => current.saturating_sub(page),
                Key::PageDown => (current + page).min(overflow),
                Key::Up | Key::Wheel { up: true, .. } => current.saturating_sub(1),
                _ => (current + 1).min(overflow),
            };
        }
        Key::Char('o') => {
            let screen = if from == Start::Pairing { 67 } else { 63 };
            return Next::Browse(web(&relay(app), screen));
        }
        Key::Char('s') => {
            account.back = Some(from);
            account.page = page(app, Start::SignIn);
            account.scroll = 0;
        }
        Key::Char('c') if from == Start::Devices && device(app).is_some() => {
            return connection(app);
        }
        Key::Char('r') => {
            let mut requests = app.services.remote.refresh();
            if from == Start::Devices {
                requests.extend(crate::manage::account_devices(app));
            }
            return Next::Requests(requests);
        }
        _ => {}
    }
    Next::None
}

fn sign_in_key(app: &mut App, sign_in: &mut SignIn, key: Key) -> Next {
    let input = match sign_in.step {
        Step::Relay => &mut sign_in.relay,
        Step::Enrollment => &mut sign_in.enrollment,
        _ => &mut sign_in.code,
    };
    match key {
        Key::Paste(text) => input.insert(text.trim()),
        Key::Up => {
            sign_in.step = match sign_in.step {
                Step::Code => Step::Enrollment,
                _ => Step::Relay,
            };
            sign_in.error = None;
        }
        Key::Enter => match sign_in.step {
            Step::Relay => match origin(&sign_in.relay.text()) {
                Ok(_) => {
                    sign_in.step = Step::Enrollment;
                    sign_in.error = None;
                }
                Err(failure) => sign_in.error = Some(failure.to_string()),
            },
            Step::Enrollment => {
                if !sign_in.enrollment.text().trim().is_empty() {
                    sign_in.step = Step::Code;
                    sign_in.error = None;
                }
            }
            _ => {
                let payload = code(&sign_in.code.text()).and_then(|code| {
                    enrollment(
                        &sign_in.enrollment.text(),
                        None,
                        &sign_in.relay.text(),
                        sign_in.replace,
                        &code,
                    )
                });
                match payload {
                    Ok(_) if !app.online => {
                        sign_in.error =
                            Some("Reconnecting to the runtime. Try again in a moment.".into());
                    }
                    Ok(payload) => {
                        let serial = app.services.next_account_serial();
                        sign_in.code = Editor::default();
                        sign_in.step = Step::Enrolling(serial);
                        sign_in.error = None;
                        return Next::Requests(vec![Request::Account(Enroll { serial, payload })]);
                    }
                    Err(failure) => sign_in.error = Some(failure.to_string()),
                }
            }
        },
        key => input.edit(key),
    }
    Next::None
}

fn invitation_key(app: &mut App, stage: &mut Stage, key: Key) -> Next {
    let accept = |app: &mut App, stage: &mut Stage, invitation: Invitation| {
        let serial = app.services.next_account_serial();
        *stage = Stage::Accepting {
            serial,
            invitation: invitation.clone(),
        };
        Next::Requests(vec![Request::Invitation(serial, invitation)])
    };
    match stage {
        Stage::Link { input, invalid } => match key {
            Key::Paste(text) => input.insert(text.trim()),
            Key::Enter => match Invitation::parse(&input.text()) {
                Some(invitation) => *stage = Stage::Review(invitation),
                None => {
                    **input = Default::default();
                    *invalid = true;
                }
            },
            key => input.edit(key),
        },
        Stage::Review(invitation) => match key {
            Key::Char('a') => {
                let invitation = invitation.clone();
                return accept(app, stage, invitation);
            }
            Key::Char('d') => *stage = Stage::Declined,
            _ => {}
        },
        Stage::Answered(answered) => match (key, &answered.outcome) {
            (Key::Char('r'), _) => {
                if let Some(invitation) = answered.retry.clone() {
                    return accept(app, stage, invitation);
                }
            }
            (Key::Char('c'), Outcome::Accepted(access)) => {
                return Next::Copy(access.reveal().to_owned());
            }
            _ => {}
        },
        Stage::Accepting { .. } | Stage::Declined => {}
    }
    Next::None
}

pub(crate) fn settle_invitation(app: &mut App, serial: u64, answer: Outcome) {
    if let Modal::Service(dialog) = &mut app.modal
        && let Dialog::Account(account) = dialog.as_mut()
        && let Page::Invitation(stage) = &mut account.page
        && let Stage::Accepting {
            serial: waiting,
            invitation,
        } = stage
        && *waiting == serial
    {
        *stage = Stage::Answered(invitation.clone().answered(answer));
    }
}

pub(crate) async fn enroll(client: &Client, request: Enroll) -> Result<Value, String> {
    let call = client.call(
        "remote.enroll",
        Scope::Machine,
        wire::encode(request.payload),
    );
    let reply = timeout(ENROLL_TIMEOUT, call)
        .await
        .map_err(|_| "Sign-in timed out. Check the connection below, then try again.".to_owned())?;
    let value = reply.map_err(|failure| match failure {
        ycoding_client::Error::Server { type_name, payload } => wire::decode(payload)
            .map(|value| server_failure(&type_name, &value))
            .unwrap_or(type_name),
        failure => failure.to_string(),
    })?;
    wire::decode(value)
        .map(|mut value| value["data"].take())
        .map_err(|failure| failure.to_string())
}

pub(crate) fn settle(app: &mut App, serial: u64, result: Result<Value, String>) -> Option<Request> {
    let enrolled = result.map(|device| {
        format!(
            "Enrolled {} ({}) with {}.",
            wire::field(&device, "name").unwrap_or("this machine"),
            wire::field(&device, "deviceID").unwrap_or(""),
            wire::field(&device, "relayOrigin").unwrap_or("")
        )
    });
    if let Modal::Service(dialog) = &mut app.modal
        && let Dialog::Account(account) = dialog.as_mut()
        && let Page::SignIn(sign_in) = &mut account.page
        && sign_in.step == Step::Enrolling(serial)
    {
        match enrolled {
            Ok(summary) => sign_in.step = Step::Enrolled(summary),
            Err(message) => {
                sign_in.step = Step::Code;
                sign_in.error = Some(message);
            }
        }
    } else {
        match enrolled {
            Ok(summary) => toast(app, Variant::Info, Some("Sign in"), summary, 6000),
            Err(message) => toast(app, Variant::Error, Some("Sign in"), message, 6000),
        }
    }
    app.services.remote.refresh().pop()
}

pub(crate) enum Body<'a> {
    HeaderReset(bool),
    Heading(&'static str),
    Field(&'static str, String),
    Choice(String, String, bool),
    Setting(String, String, String, bool),
    Text(String, ContentStyle),
    Input(&'static str, &'a Editor, bool),
    Gap,
}

pub(crate) fn note(text: impl Into<String>) -> Body<'static> {
    Body::Text(text.into(), style(SUBDUED, PANEL, false))
}

pub(crate) fn say(text: impl Into<String>, ink: ContentStyle) -> Body<'static> {
    Body::Text(text.into(), ink)
}

fn credential(state: &str) -> &'static str {
    match state {
        "valid" => "Valid",
        "expired" => "Expired; it renews when the machine next connects",
        "revoked" => "Revoked. Sign in again to reconnect this machine.",
        _ => "Not authenticated yet; connect to authenticate",
    }
}

fn machine(app: &App, body: &mut Vec<Body<'_>>) {
    let status = app.services.remote.status();
    if !app.online {
        body.push(note(
            "Disconnected from the runtime. Nothing cached is shown.",
        ));
        return;
    }
    if let Some(failure) = app.services.remote.read_failure() {
        body.push(say(
            format!("Could not read this machine: {failure}"),
            style(ERROR, PANEL, false),
        ));
        return;
    }
    if !status.is_object() {
        body.push(note("Reading this machine…"));
        return;
    }
    let connection = app.services.remote.state().to_owned();
    let message = wire::field(status, "message")
        .map(|message| format!(" · {message}"))
        .unwrap_or_default();
    let Some(device) = device(app) else {
        body.push(Body::Field("Device", "Not signed in".into()));
        return;
    };
    let text = |key| wire::field(device, key).unwrap_or("").to_owned();
    body.push(Body::Field("Name", text("name")));
    body.push(Body::Field("Device ID", text("deviceID")));
    body.push(Body::Field("Relay", text("relayOrigin")));
    if let Some(at) = device["enrolledAt"].as_u64() {
        body.push(Body::Field(
            "Enrolled",
            crate::services::iso(at).chars().take(10).collect(),
        ));
    }
    body.push(Body::Field(
        "Credential",
        credential(wire::field(device, "credentialState").unwrap_or("")).into(),
    ));
    body.push(Body::Field("Connection", format!("{connection}{message}")));
}

fn content<'a>(app: &App, account: &'a Account) -> (&'static str, Vec<Body<'a>>, String) {
    let mut body = Vec::new();
    match &account.page {
        Page::Devices => {
            body.push(Body::Heading("This machine"));
            machine(app, &mut body);
            let mut hint = "s sign in · o open Web · r refresh · esc close".to_owned();
            if app.online && device(app).is_some() {
                body.push(note(
                    "Connecting gives the machine owner every Session on this backend.",
                ));
                let action = if app.services.remote.state() == "off" {
                    "connect"
                } else {
                    "disconnect"
                };
                hint = format!("c {action} · s sign in again · o Web · r refresh · esc close");
            }
            body.push(Body::Gap);
            body.push(Body::Heading("Account and registered devices"));
            body.push(note(
                "View all devices, including offline and revoked devices, on the Web:",
            ));
            body.push(say(web(&relay(app), 63), style(TEXT, PANEL, false)));
            if app.online {
                crate::manage::device_rows(&account.devices, &mut body);
            }
            ("Account & devices", body, hint)
        }
        Page::Pairing => {
            body.push(Body::Heading("Pair this device"));
            body.push(say(
                "Enter the code from the Web on the other device.",
                style(TEXT, PANEL, false),
            ));
            body.push(Body::Gap);
            body.push(say("Code comes from the Web", style(TEXT, PANEL, true)));
            body.push(note(
                "Pairing codes are created by your signed-in account on the Web:",
            ));
            body.push(say(web(&relay(app), 67), style(TEXT, PANEL, false)));
            body.push(Body::Gap);
            body.push(say("New code  o", style(SUCCESS, PANEL, true)));
            body.push(say("Cancel  esc", style(TEXT, PANEL, false)));
            body.push(Body::Gap);
            body.push(note(
                "A code works once and expires after 10 minutes. This terminal never creates, shows or stores one. Revoke a paired device on the Web.",
            ));
            body.push(Body::Gap);
            body.push(Body::Heading("This machine"));
            machine(app, &mut body);
            (
                "Pair a device",
                body,
                "o open Web · s enter a code · r refresh · esc close".into(),
            )
        }
        Page::SignIn(sign_in) => {
            let mut hint = "enter next · ↑ back · ctrl+o open Web · esc cancel".to_owned();
            match &sign_in.step {
                Step::Enrolled(summary) => {
                    body.push(say(summary.clone(), style(SUCCESS, PANEL, false)));
                    body.push(Body::Gap);
                    body.push(Body::Field(
                        "Connection",
                        app.services.remote.state().to_owned(),
                    ));
                    body.push(note(
                        "Connecting gives the machine owner every existing and future Session on this backend.",
                    ));
                    hint = if app.services.remote.state() == "off" {
                        "c connect · enter done · esc close".into()
                    } else {
                        "enter done · esc close".into()
                    };
                }
                step => {
                    body.push(note(format!(
                        "On a signed-in browser open {} and create an enrollment code.",
                        web(
                            &origin(&sign_in.relay.text()).unwrap_or_else(|_| DEFAULT_RELAY.into()),
                            67
                        )
                    )));
                    if sign_in.replace {
                        body.push(note(
                            "This machine is already enrolled. Signing in replaces that enrollment.",
                        ));
                    }
                    body.push(Body::Gap);
                    if *step == Step::Relay {
                        body.push(Body::Input("Relay", &sign_in.relay, false));
                    } else {
                        body.push(Body::Field("Relay", sign_in.relay.text()));
                    }
                    match step {
                        Step::Enrollment => {
                            body.push(Body::Input("Enrollment ID", &sign_in.enrollment, false));
                        }
                        Step::Code | Step::Enrolling(_) => {
                            body.push(Body::Field("Enrollment ID", sign_in.enrollment.text()));
                        }
                        _ => {}
                    }
                    if *step == Step::Code {
                        body.push(Body::Input("One-use code", &sign_in.code, true));
                        hint = "enter sign in · ↑ back · ctrl+o open Web · esc cancel".into();
                    }
                    if matches!(step, Step::Enrolling(_)) {
                        body.push(Body::Gap);
                        body.push(note("Signing in…"));
                        hint = "esc close".into();
                    }
                }
            }
            if let Some(failure) = &sign_in.error {
                body.push(Body::Gap);
                body.push(say(failure.clone(), style(ERROR, PANEL, false)));
            }
            ("Sign in", body, hint)
        }
        Page::Invitation(stage) => {
            let hint = match stage {
                Stage::Link { input, invalid } => {
                    body.push(note("Paste the invitation link. It stays hidden."));
                    body.push(Body::Gap);
                    body.push(Body::Input("Invitation link", input, true));
                    if *invalid {
                        body.push(Body::Gap);
                        body.push(say(
                            "That is not a YCoding invitation link.",
                            style(ERROR, PANEL, false),
                        ));
                    }
                    "enter review · esc close"
                }
                Stage::Review(invitation) => {
                    body.push(say("Join the workspace", style(TEXT, PANEL, true)));
                    body.push(Body::Gap);
                    body.push(Body::Field("Issuer", invitation.issuer()));
                    body.push(Body::Field("Destination", DESTINATION.into()));
                    body.push(Body::Field("Account", ACCOUNT.into()));
                    body.push(Body::Field("Expiry", EXPIRY.into()));
                    "a accept invitation · d decline · esc close"
                }
                Stage::Accepting { .. } => {
                    body.push(note("Accepting the invitation…"));
                    "esc close"
                }
                Stage::Answered(Answered {
                    sign_in_address,
                    retry,
                    outcome,
                }) => {
                    body.push(say(outcome.message(), style(TEXT, PANEL, true)));
                    match outcome {
                        Outcome::Accepted(access) => {
                            body.push(Body::Gap);
                            body.push(Body::Field("Access key", access.reveal().to_owned()));
                            body.push(note("It is shown only once. Store it somewhere safe."));
                            body.push(Body::Field("Sign in at", sign_in_address.clone()));
                            "c copy key · esc close"
                        }
                        _ if retry.is_some() => "r try again · esc close",
                        _ => "esc close",
                    }
                }
                Stage::Declined => {
                    body.push(say(DECLINED, style(TEXT, PANEL, false)));
                    "esc close"
                }
            };
            ("Workspace invitation", body, hint.into())
        }
    }
}

fn paint(app: &App, account: &Account, size: (usize, usize)) -> (Panel, usize) {
    let (title, body, hint) = content(app, account);
    let content = crate::pages::Content {
        title,
        body,
        hint: &hint,
        scroll: account.scroll,
    };
    crate::pages::panel(
        &crate::pages::Frame::default(),
        crate::pages::PageId::Account,
        content,
        size,
    )
}

const RESET: &str = "↺ Reset";

pub(crate) fn reset_columns(width: usize) -> std::ops::Range<usize> {
    let end = width.saturating_sub(7);
    end.saturating_sub(terminal::cell_width(RESET))..end
}

pub(crate) fn sheet_within(
    title: &str,
    body: Vec<Body<'_>>,
    hint: &str,
    scroll: usize,
    width: usize,
    height: usize,
) -> (Panel, usize) {
    let blank = || row(width, Vec::new());
    let mut header = vec![(2, title.to_owned(), style(TEXT, PANEL, true))];
    let mut lines = Vec::new();
    let mut cursor = None;
    let mut focus = None;
    for item in body {
        let selected = matches!(
            &item,
            Body::Choice(_, _, true) | Body::Setting(_, _, _, true)
        );
        let start = lines.len();
        match item {
            Body::HeaderReset(selected) => {
                let column = reset_columns(width).start;
                header[0].1 = terminal::trim_cells(title, column.saturating_sub(3));
                let (text, ink) = if selected {
                    ("› Reset", crate::chrome::INFO)
                } else {
                    (RESET, SUBDUED)
                };
                header.push((column, text.to_owned(), style(ink, PANEL, selected)));
            }
            Body::Gap => lines.push(blank()),
            Body::Heading(text) => lines.push(row(
                width,
                vec![(2, text.to_owned(), style(TEXT, PANEL, true))],
            )),
            Body::Text(text, ink) => lines.extend(
                crate::rail::words(&terminal::safe(&text), width.saturating_sub(4))
                    .into_iter()
                    .map(|line| row(width, vec![(2, line, ink)])),
            ),
            Body::Field(label, value) => lines.extend(
                crate::rail::words(&terminal::safe(&value), width.saturating_sub(VALUE + 2))
                    .into_iter()
                    .enumerate()
                    .map(|(index, line)| {
                        let label = if index == 0 { label } else { "" };
                        row(
                            width,
                            vec![
                                (2, label.to_owned(), style(SUBDUED, PANEL, false)),
                                (VALUE, line, style(TEXT, PANEL, false)),
                            ],
                        )
                    }),
            ),
            Body::Choice(label, value, selected) => {
                let label = format!(
                    "{}{}",
                    if selected { "› " } else { "  " },
                    terminal::safe(&label)
                );
                let column = CHOICE_VALUE.max(terminal::cell_width(&label) + 4);
                let ink = style(TEXT, PANEL, selected);
                let value = terminal::safe(&value);
                let wrapped = crate::rail::words(&value, width.saturating_sub(column + 2));
                if value.is_empty() {
                    lines.push(row(width, vec![(2, label, ink)]));
                } else {
                    for (index, line) in wrapped.into_iter().enumerate() {
                        let label = if index == 0 {
                            label.clone()
                        } else {
                            String::new()
                        };
                        lines.push(row(
                            width,
                            vec![
                                (2, label, ink),
                                (column, line, style(SUBDUED, PANEL, false)),
                            ],
                        ));
                    }
                }
            }
            Body::Setting(label, description, value, selected) => {
                let label = format!(
                    "{}{}",
                    if selected { "› " } else { "  " },
                    terminal::safe(&label)
                );
                let value = terminal::safe(&value);
                let ink = style(TEXT, PANEL, selected);
                let right = width.saturating_sub(terminal::cell_width(&value) + 2);
                if right >= terminal::cell_width(&label) + 4 {
                    lines.push(row(
                        width,
                        vec![
                            (2, label, ink),
                            (right, value, style(crate::chrome::LABEL, PANEL, selected)),
                        ],
                    ));
                } else {
                    lines.push(row(width, vec![(2, label, ink)]));
                    lines.extend(
                        crate::rail::words(&value, width.saturating_sub(6))
                            .into_iter()
                            .map(|line| {
                                row(
                                    width,
                                    vec![(4, line, style(crate::chrome::LABEL, PANEL, false))],
                                )
                            }),
                    );
                }
                lines.extend(
                    crate::rail::words(&terminal::safe(&description), width.saturating_sub(6))
                        .into_iter()
                        .filter(|line| !line.is_empty())
                        .map(|line| row(width, vec![(4, line, style(SUBDUED, PANEL, false))])),
                );
            }
            Body::Input(label, input, mask) => {
                let room = width.saturating_sub(VALUE + 3);
                let (shown, col) = if mask {
                    let count = input.text().chars().count().min(room);
                    ("•".repeat(count), count)
                } else {
                    let (view, (col, _)) = input.view(room.max(1), 1);
                    (view.into_iter().next().unwrap_or_default(), col.min(room))
                };
                cursor = Some((VALUE + col, lines.len()));
                lines.push(row(
                    width,
                    vec![
                        (2, label.to_owned(), style(TEXT, PANEL, true)),
                        (VALUE, shown, style(crate::chrome::LABEL, PANEL, false)),
                    ],
                ));
            }
        }
        if selected {
            focus = Some((start, lines.len()));
        }
    }
    let spacious = lines.len() <= height.saturating_sub(6);
    let top = if spacious { 3 } else { 2 };
    let room = height.saturating_sub(if spacious { 6 } else { 3 }).max(1);
    let overflow = lines.len().saturating_sub(room);
    let skip = cursor
        .map(|(_, at)| (at, at + 1))
        .or(focus)
        .map_or(scroll, |(start, end)| end.saturating_sub(room).min(start))
        .min(overflow);
    header.push((
        width.saturating_sub(5),
        "esc".into(),
        style(SUBDUED, PANEL, false),
    ));
    let mut painted = vec![blank(), row(width, header)];
    painted.resize_with(top, blank);
    painted.extend(lines.into_iter().skip(skip).take(room));
    painted.resize_with(height.saturating_sub(if spacious { 2 } else { 1 }), blank);
    painted.push(row(
        width,
        vec![(
            2,
            terminal::trim_cells(hint, width.saturating_sub(4)),
            style(SUBDUED, PANEL, false),
        )],
    ));
    let panel = Panel {
        x: 0,
        y: 0,
        width,
        lines: painted,
        cursor: cursor.map(|(column, at)| (column, at - skip + top)),
    };
    (panel, overflow)
}

pub(crate) fn panel(app: &App, account: &Account, size: (usize, usize)) -> Panel {
    paint(app, account, size).0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::Selection;
    use crate::services::Response;
    use ycoding_client::Location;

    const SIZES: [(usize, usize); 2] = [(110, 50), (80, 24)];
    const CODE: &str = "ABCD-EFGH-JKLM-NPQR-STUV";
    const TOKEN: &str = "Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4Zm9vYmFyYmF";

    fn app(status: Value) -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/account".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.online = true;
        app.fresh = true;
        app.services.remote.refresh();
        crate::services::settle(&mut app, Response::Remote(0, None, Ok(status)));
        app
    }

    fn enrolled(state: &str, credential: &str) -> Value {
        json!({"state": state, "device": {"deviceID": "dev_1", "name": "Laptop", "relayOrigin": "https://relay.example", "enrolledAt": 1_700_000_000_000u64, "credentialState": credential}})
    }

    fn screen(app: &App, size: (usize, usize)) -> String {
        let Modal::Service(dialog) = &app.modal else {
            return String::new();
        };
        crate::services::panel(app, dialog, size)
            .lines
            .iter()
            .map(|line| line.text.trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn press(app: &mut App, key: Key) -> Next {
        crate::services::key(app, key, SIZES[0])
    }

    fn typed(app: &mut App, text: &str) {
        for character in text.chars() {
            press(app, Key::Char(character));
        }
    }

    #[test]
    fn account_page_shows_this_machine_offline_and_revoked_and_sends_other_devices_to_the_web() {
        for size in SIZES {
            let mut app = app(enrolled("off", "revoked"));
            open(&mut app, Start::Devices);
            let shown = screen(&app, size);
            for text in [
                "Account & devices",
                "Laptop",
                "dev_1",
                "https://relay.example",
                "2023-11-14",
                "Revoked",
                "off",
                "offline and revoked",
                "every Session on this backend",
                "https://relay.example/remote/settings#screen/63",
                "c connect",
            ] {
                assert!(shown.contains(text), "{size:?} {text}:\n{shown}");
            }
            app.online = false;
            let shown = screen(&app, size);
            assert!(
                !shown.contains("dev_1") && !shown.contains("Laptop"),
                "{shown}"
            );
            assert!(shown.contains("Nothing cached is shown"), "{shown}");
        }
        let mut app = app(enrolled("off", "valid"));
        open(&mut app, Start::Devices);
        assert!(matches!(
            press(&mut app, Key::Char('o')),
            Next::Browse(url) if url == "https://relay.example/remote/settings#screen/63"
        ));
        assert!(matches!(
            press(&mut app, Key::Char('c')),
            Next::Requests(requests) if matches!(requests[..], [Request::Remote(_, Some(true))])
        ));
    }

    #[test]
    fn the_account_page_lists_devices_or_says_why_they_are_unknown() {
        let mut app = app(enrolled("off", "valid"));
        app.online = true;
        open(&mut app, Start::Devices);
        crate::manage::settle(&mut app, crate::manage::Devices::Failed("offline".into()));
        assert!(screen(&app, (100, 60)).contains("Devices unknown: offline"));
        crate::manage::settle(&mut app, crate::manage::Devices::SignedOut);
        assert!(screen(&app, (100, 60)).contains("Signed out. The list is not reported."));
    }

    #[test]
    fn signing_in_returns_to_the_same_place_with_the_draft_and_never_shows_the_code() {
        let mut app = app(json!({"state": "off"}));
        app.draft.insert("half-written prompt");
        open(&mut app, Start::SignIn);
        assert!(screen(&app, SIZES[0]).contains(DEFAULT_RELAY));
        press(&mut app, Key::Enter);
        typed(&mut app, "enr_abc");
        press(&mut app, Key::Enter);
        press(&mut app, Key::Paste(format!("{}\n", CODE.to_lowercase())));
        for size in SIZES {
            let shown = screen(&app, size);
            assert!(shown.contains("••••"), "{shown}");
            assert!(!shown.to_uppercase().contains(CODE), "{shown}");
        }
        let Next::Requests(mut requests) = press(&mut app, Key::Enter) else {
            panic!("sign-in sends one enrollment");
        };
        assert_eq!(requests.len(), 1);
        let debug = format!("{requests:?}");
        assert!(!debug.contains(CODE), "{debug}");
        let Some(Request::Account(request)) = requests.pop() else {
            panic!("enrollment request");
        };
        assert_eq!(
            request.payload,
            json!({"payload": {"relayOrigin": DEFAULT_RELAY, "enrollmentID": "enr_abc", "code": CODE}})
        );
        assert!(matches!(press(&mut app, Key::Enter), Next::None));
        let serial = request.serial;
        crate::services::settle(
            &mut app,
            Response::Account(serial, Err("The relay rejected the enrollment.".into())),
        );
        let shown = screen(&app, SIZES[0]);
        assert!(
            shown.contains("The relay rejected the enrollment."),
            "{shown}"
        );
        assert!(!shown.contains("••••"), "{shown}");
        press(&mut app, Key::Paste(CODE.into()));
        let Next::Requests(requests) = press(&mut app, Key::Enter) else {
            panic!("a second try sends again");
        };
        let [Request::Account(request)] = &requests[..] else {
            panic!("enrollment request");
        };
        crate::services::settle(
            &mut app,
            Response::Account(
                request.serial,
                Ok(json!({"deviceID": "dev_9", "name": "Laptop", "relayOrigin": DEFAULT_RELAY})),
            ),
        );
        let shown = screen(&app, SIZES[0]);
        assert!(shown.contains("Enrolled Laptop (dev_9)"), "{shown}");
        press(&mut app, Key::Enter);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.draft.text(), "half-written prompt");
    }

    #[test]
    fn cancelling_sign_in_returns_to_the_page_it_came_from_and_keeps_the_draft() {
        let mut app = app(enrolled("off", "revoked"));
        app.draft.insert("keep me");
        open(&mut app, Start::Devices);
        press(&mut app, Key::Char('s'));
        let shown = screen(&app, SIZES[0]);
        assert!(shown.contains("replaces that enrollment"), "{shown}");
        press(&mut app, Key::Enter);
        typed(&mut app, "enr_abc");
        press(&mut app, Key::Enter);
        press(&mut app, Key::Paste(CODE.into()));
        press(&mut app, Key::Escape);
        assert!(screen(&app, SIZES[0]).contains("Account & devices"));
        press(&mut app, Key::Char('s'));
        assert!(!screen(&app, SIZES[0]).contains("enr_abc"));
        press(&mut app, Key::Escape);
        press(&mut app, Key::Escape);
        assert!(matches!(app.modal, Modal::None));
        assert_eq!(app.draft.text(), "keep me");
    }

    #[test]
    fn an_invitation_is_reviewed_before_one_request_and_only_success_shows_a_key() {
        let link = format!("https://relay.example/remote/invite#{TOKEN}");
        for size in SIZES {
            let mut app = app(json!({"state": "off"}));
            open(&mut app, Start::Invitation);
            press(
                &mut app,
                Key::Paste("https://relay.example/remote/invite#short".into()),
            );
            press(&mut app, Key::Enter);
            assert!(screen(&app, size).contains("not a YCoding invitation link"));
            press(&mut app, Key::Paste(link.clone()));
            press(&mut app, Key::Enter);
            let shown = screen(&app, size);
            for text in [
                "https://relay.example",
                "YCoding Remote",
                "New remote account, one-time access key",
                "Checked when you accept",
            ] {
                assert!(shown.contains(text), "{size:?} {text}:\n{shown}");
            }
            assert!(!shown.contains(TOKEN), "{shown}");
            let Next::Requests(requests) = press(&mut app, Key::Char('a')) else {
                panic!("accept sends one request");
            };
            let [Request::Invitation(serial, _)] = requests[..] else {
                panic!("accept sends one request");
            };
            assert!(matches!(press(&mut app, Key::Char('a')), Next::None));
            settle_invitation(&mut app, serial, Outcome::Unconfirmed);
            let shown = screen(&app, size);
            assert!(shown.contains("Not confirmed"), "{shown}");
            assert!(shown.contains("r try again"), "{shown}");
            assert!(!shown.contains("Access key"), "{shown}");
        }
        let mut app = app(json!({"state": "off"}));
        open(&mut app, Start::Invitation);
        press(&mut app, Key::Paste(link));
        press(&mut app, Key::Enter);
        assert!(matches!(press(&mut app, Key::Char('d')), Next::None));
        assert!(screen(&app, SIZES[0]).contains("Invitation declined"));
        assert!(matches!(press(&mut app, Key::Char('a')), Next::None));
    }

    #[test]
    fn closing_the_invitation_drops_the_key_and_a_late_answer_fills_nothing() {
        let link = format!("https://relay.example/remote/invite#{TOKEN}");
        let mut app = app(json!({"state": "off"}));
        let accept = |app: &mut App| {
            open(app, Start::Invitation);
            press(app, Key::Paste(link.clone()));
            press(app, Key::Enter);
            let Next::Requests(requests) = press(app, Key::Char('a')) else {
                panic!("accept sends one request");
            };
            let [Request::Invitation(serial, _)] = requests[..] else {
                panic!("accept sends one request");
            };
            serial
        };
        let closed = accept(&mut app);
        press(&mut app, Key::Escape);
        assert!(matches!(app.modal, Modal::None));
        settle_invitation(&mut app, closed, Outcome::Unconfirmed);
        assert!(matches!(app.modal, Modal::None));
        let current = accept(&mut app);
        assert_ne!(current, closed);
        settle_invitation(&mut app, closed, Outcome::Invalid);
        assert!(screen(&app, SIZES[0]).contains("Accepting the invitation"));
        settle_invitation(&mut app, current, Outcome::PossiblyUsed);
        let shown = screen(&app, SIZES[0]);
        assert!(shown.contains("The first try may have used"), "{shown}");
        assert!(shown.contains("r try again"), "{shown}");
        press(&mut app, Key::Escape);
        press(&mut app, Key::Up);
        assert_eq!(app.draft.text(), "");
    }

    #[test]
    fn pairing_sends_code_creation_to_the_web_and_creates_none_here() {
        for size in SIZES {
            let mut app = app(enrolled("on", "valid"));
            open(&mut app, Start::Pairing);
            let shown = screen(&app, size);
            for text in [
                "Pair a device",
                "Pair this device",
                "Code comes from the Web",
                "New code",
                "Cancel",
                "created by your signed-in account",
                "https://relay.example/remote/settings#screen/67",
                "10 minutes",
                "o open Web",
            ] {
                assert!(shown.contains(text), "{size:?} {text}:\n{shown}");
            }
            assert!(matches!(
                press(&mut app, Key::Char('o')),
                Next::Browse(url) if url.ends_with("#screen/67")
            ));
            assert!(matches!(press(&mut app, Key::Char('c')), Next::None));
        }
    }

    #[test]
    fn turning_on_the_remote_connection_without_enrollment_starts_sign_in() {
        let mut signed_out = app(json!({"state": "off"}));
        crate::services::open(&mut signed_out, crate::palette::Command::RemoteToggle);
        assert!(screen(&signed_out, SIZES[0]).contains("Sign in"));
        let mut signed_in = app(enrolled("off", "valid"));
        assert!(matches!(
            crate::services::open(&mut signed_in, crate::palette::Command::RemoteToggle),
            Next::Requests(requests) if matches!(requests[..], [Request::Remote(_, Some(true))])
        ));
        assert!(matches!(signed_in.modal, Modal::None));
    }

    #[test]
    fn settings_search_opens_each_access_page() {
        for (search, title) in [
            ("account", "Account & devices"),
            ("sign in", "Sign in"),
            ("invitation", "Workspace invitation"),
            ("pair a device", "Pair a device"),
        ] {
            let mut app = app(json!({"state": "off"}));
            crate::services::open(&mut app, crate::palette::Command::Settings);
            typed(&mut app, search);
            press(&mut app, Key::Enter);
            let shown = screen(&app, SIZES[0]);
            assert!(
                shown
                    .lines()
                    .nth(1)
                    .is_some_and(|line| line.contains(title)),
                "{search}:\n{shown}"
            );
        }
    }
}
