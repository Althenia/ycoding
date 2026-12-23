use crate::{
    account::{self, Body, note, say},
    dialog::{self, PANEL, Panel, TEXT, style},
    palette::Command,
    services::{Next, Request},
    session::{App, Modal},
    terminal::{Editor, Key},
};
use std::path::PathBuf;
use ycoding_client::account::{Account, DeviceState, Error, Overview};

#[derive(Debug, Default)]
pub(crate) enum Devices {
    #[default]
    Unread,
    Reading,
    Signing,
    SignedOut,
    Ready(Overview),
    Failed(String),
}

#[derive(Debug)]
pub(crate) enum Act {
    Load,
    SignIn(String),
    Rename(String, String),
    Forget(String, bool),
}

#[derive(Debug)]
pub(crate) struct Job {
    relay: Option<String>,
    act: Act,
}

fn directory() -> PathBuf {
    crate::settings::Settings::path_from(|name| std::env::var_os(name))
        .and_then(|file| file.parent().map(std::path::Path::to_path_buf))
        .unwrap_or_else(std::env::temp_dir)
}

async fn read(job: Job) -> Result<Overview, Error> {
    let relay = job.relay.ok_or_else(|| {
        Error::Refused("Remote access status is not loaded yet. Try again.".into())
    })?;
    let account = Account::new("Terminal", &relay, &directory())?;
    match job.act {
        Act::Load => {}
        Act::SignIn(host) => {
            let sign_in = account.begin_sign_in(&host).await?;
            crate::services::browse(sign_in.url())
                .map_err(|error| Error::Refused(format!("Could not open the browser: {error}")))?;
            sign_in.finish().await?;
        }
        Act::Rename(device, alias) => {
            let alias = Some(alias.as_str()).filter(|alias| !alias.is_empty());
            account.rename(&device, alias).await?;
        }
        Act::Forget(device, revoked) => {
            if !revoked {
                account.revoke(&device).await?;
            }
            account.forget(&device).await?;
        }
    }
    account.overview().await
}

pub(crate) async fn perform(job: Job) -> Devices {
    match read(job).await {
        Ok(overview) => Devices::Ready(overview),
        Err(Error::SignedOut | Error::Expired) => Devices::SignedOut,
        Err(error) => Devices::Failed(error.to_string()),
    }
}

fn relay(app: &App) -> Option<String> {
    let status = app.services.remote.status();
    status.is_object().then(|| {
        status["device"]["relayOrigin"]
            .as_str()
            .unwrap_or(account::DEFAULT_RELAY)
            .trim_end_matches('/')
            .to_owned()
    })
}

fn request(app: &App, act: Act) -> Request {
    Request::Devices(Job {
        relay: relay(app),
        act,
    })
}

pub(crate) fn load(app: &App, manage: &mut Manage) -> Request {
    manage.devices = Devices::Reading;
    request(app, Act::Load)
}

pub(crate) fn settle(app: &mut App, devices: Devices) {
    let Modal::Service(dialog) = &mut app.modal else {
        return;
    };
    match dialog.as_mut() {
        crate::services::Dialog::Manage(manage) => {
            manage.devices = devices;
            manage.selected = 0;
            manage.forgetting = None;
        }
        crate::services::Dialog::Account(account) => account.devices = devices,
        _ => {}
    }
}

/// The account's machine list for the Account & devices page, once the relay is known.
pub(crate) fn account_devices(app: &App) -> Option<Request> {
    relay(app).map(|_| request(app, Act::Load))
}

pub(crate) fn device_rows(devices: &Devices, body: &mut Vec<Body>) {
    match devices {
        Devices::Ready(overview) => {
            body.push(Body::Field(
                "Devices",
                format!("{} registered", overview.devices.len()),
            ));
            for device in &overview.devices {
                let state = match device.state {
                    DeviceState::Online => "Online",
                    DeviceState::Offline => "Offline",
                    DeviceState::Revoked => "Revoked",
                };
                body.push(say(
                    device.display_name().to_owned(),
                    style(TEXT, PANEL, true),
                ));
                body.push(note(format!("Paired device · {state}")));
            }
        }
        Devices::SignedOut => body.push(note("Signed out. The list is not reported.")),
        Devices::Reading | Devices::Signing => body.push(note("Reading your devices…")),
        Devices::Failed(message) => body.push(note(format!("Devices unknown: {message}"))),
        Devices::Unread => body.push(note("Registered devices not reported.")),
    }
}

const PAGES: [(&str, Command); 9] = [
    ("Provider registry", Command::Connect),
    ("MCP servers", Command::Mcp),
    ("Skills", Command::SessionSkills),
    ("Plugins", Command::Plugins),
    ("Dots", Command::Dots),
    ("Browser targets", Command::IsolatedBrowser),
    ("Machine manager", Command::Machines),
    ("Runtime diagnostics", Command::Status),
    ("Updates", Command::Update),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum View {
    Overview,
    Machines,
}

pub(crate) struct Manage {
    pub(crate) view: View,
    selected: usize,
    scroll: usize,
    devices: Devices,
    renaming: Option<(String, Editor)>,
    forgetting: Option<String>,
}

impl Manage {
    pub(crate) fn new(view: View) -> Self {
        Self {
            view,
            selected: 0,
            scroll: 0,
            devices: Devices::Unread,
            renaming: None,
            forgetting: None,
        }
    }
}

fn unavailable(app: &App, command: Command) -> Option<&'static str> {
    match command {
        Command::IsolatedBrowser if app.id.is_none() => Some("Open a Session first"),
        Command::Update if matches!(app.updates, crate::updates::Updates::Unavailable) => {
            Some("Updates are not available in this build")
        }
        _ => None,
    }
}

#[cfg(unix)]
fn hostname() -> Option<String> {
    let mut name = unsafe { std::mem::zeroed::<libc::utsname>() };
    if unsafe { libc::uname(&mut name) } != 0 {
        return None;
    }
    let value = unsafe { std::ffi::CStr::from_ptr(name.nodename.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    (!value.is_empty()).then_some(value)
}

#[cfg(windows)]
fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|value| !value.is_empty())
}

pub(crate) fn host(app: &App) -> String {
    if app.remote_runtime {
        return app
            .services
            .backend
            .clone()
            .unwrap_or_else(|| "Remote host not reported".into());
    }
    hostname().unwrap_or_else(|| "Host name not reported".into())
}

fn connection(app: &App) -> &'static str {
    match (app.online, app.remote_runtime) {
        (false, _) => "Disconnected",
        (true, false) => "Connected · Local",
        (true, true) => "Connected · Remote",
    }
}

fn round_trip(app: &App) -> String {
    app.services
        .monitor
        .latest()
        .and_then(|sample| sample.round_trip_ms)
        .filter(|_| app.online)
        .map_or_else(
            || "Round trip not measured yet".into(),
            |value| format!("Round trip {value:.0} ms"),
        )
}

fn overview<'a>(app: &App, manage: &Manage) -> (Vec<Body<'a>>, usize) {
    let mut body = vec![
        note(connection(app)),
        say(host(app), style(TEXT, PANEL, true)),
        note(round_trip(app)),
        Body::Gap,
        Body::Heading("Manage"),
    ];
    for (at, (label, command)) in PAGES.into_iter().enumerate() {
        body.push(Body::Choice(
            label.into(),
            unavailable(app, command).unwrap_or("›").into(),
            at == manage.selected,
        ));
    }
    (body, PAGES.len())
}

fn machines<'a>(app: &App, manage: &'a Manage) -> (Vec<Body<'a>>, usize) {
    let status = app.services.remote.status();
    let device = &status["device"];
    let mut body = vec![
        Body::Heading("This machine"),
        Body::Field("Name", host(app)),
        Body::Field("State", connection(app).into()),
        Body::Field(
            "Pairing",
            if !app.online {
                "Unknown while disconnected".into()
            } else if let Some(failure) = app.services.remote.read_failure() {
                format!("Unknown: {failure}")
            } else if device.is_object() {
                format!(
                    "Enrolled with {}",
                    device["relayOrigin"].as_str().unwrap_or("the relay")
                )
            } else {
                "Not enrolled".into()
            },
        ),
        Body::Gap,
        Body::Heading("Account machines"),
    ];
    if let Some((_, input)) = &manage.renaming {
        body.push(Body::Input("New name (empty restores)", input, false));
        return (body, 0);
    }
    let mut rows = 0;
    match &manage.devices {
        Devices::Ready(overview) => {
            if overview.devices.is_empty() {
                body.push(note("No machines are paired with this account."));
            }
            for device in &overview.devices {
                let state = match device.state {
                    DeviceState::Online => "Online",
                    DeviceState::Offline => "Offline",
                    DeviceState::Revoked => "Revoked",
                };
                let value = if manage.forgetting.as_deref() == Some(device.id.as_str()) {
                    "Press x again to forget"
                } else {
                    state
                };
                body.push(Body::Choice(
                    device.display_name().to_owned(),
                    value.into(),
                    manage.selected == rows,
                ));
                rows += 1;
            }
        }
        Devices::SignedOut | Devices::Unread => {
            body.push(note("Signed out. Sign in to list your other machines."));
        }
        Devices::Reading => body.push(note("Reading your machines…")),
        Devices::Signing => body.push(note("Finish signing in in the browser…")),
        Devices::Failed(message) => body.push(note(format!("Machines unknown: {message}"))),
    }
    if let Devices::Ready(overview) = &manage.devices
        && let Some(device) = overview.devices.get(manage.selected)
    {
        let state = match device.state {
            DeviceState::Online => "Online",
            DeviceState::Offline => "Offline",
            DeviceState::Revoked => "Revoked",
        };
        body.push(Body::Gap);
        body.push(say(
            device.display_name().to_owned(),
            style(TEXT, PANEL, true),
        ));
        body.push(note(format!("Paired device · {state}")));
        body.push(note("n rename · x forget · enter open in web"));
    }
    body.push(Body::Gap);
    if !matches!(manage.devices, Devices::Ready(_)) {
        body.push(Body::Choice(
            "Sign in".into(),
            "opens the browser".into(),
            manage.selected == rows,
        ));
        rows += 1;
    }
    body.push(Body::Choice(
        "Pair a device".into(),
        String::new(),
        manage.selected == rows,
    ));
    (body, rows + 1)
}

fn page<'a>(app: &App, manage: &'a Manage) -> (&'static str, Vec<Body<'a>>, usize) {
    match manage.view {
        View::Overview => {
            let (body, rows) = overview(app, manage);
            ("System overview", body, rows)
        }
        View::Machines => {
            let (body, rows) = machines(app, manage);
            ("Machine manager", body, rows)
        }
    }
}

pub(crate) fn panel(app: &App, manage: &Manage, size: (usize, usize)) -> Panel {
    let (title, body, _) = page(app, manage);
    let hint = match (manage.view, &manage.renaming) {
        (_, Some(_)) => "enter save · esc cancel",
        (View::Machines, None) => {
            "↑↓ select · enter open in web · n rename · x forget · r refresh · esc close"
        }
        (View::Overview, None) => "↑↓ select · enter open · r refresh · esc close",
    };
    let (_, _, width, height) = dialog::page_geometry(size);
    account::sheet_within(title, body, hint, manage.scroll, width, height)
        .0
        .paged(size)
}

pub(crate) fn key(
    app: &mut App,
    manage: &mut Manage,
    key: Key,
    size: (usize, usize),
) -> (bool, Next) {
    let geometry = dialog::page_geometry(size);
    let close =
        geometry.0 + geometry.2.saturating_sub(5)..geometry.0 + geometry.2.saturating_sub(2);
    let escape = key == Key::Escape
        || matches!(&key, Key::Click { col, row } if *row == geometry.1 + 1 && close.contains(col));
    if let Some((device, input)) = &mut manage.renaming {
        if escape {
            manage.renaming = None;
            return (true, Next::None);
        }
        match key {
            Key::Paste(text) => input.insert(text.trim()),
            Key::Enter => {
                let act = Act::Rename(device.clone(), input.text().trim().to_owned());
                manage.renaming = None;
                manage.devices = Devices::Reading;
                return (true, Next::Requests(vec![request(app, act)]));
            }
            key => input.edit(key),
        }
        return (true, Next::None);
    }
    if escape {
        return (false, Next::None);
    }
    let rows = page(app, manage).2;
    let chosen = match &manage.devices {
        Devices::Ready(overview) => overview.devices.get(manage.selected).cloned(),
        _ => None,
    };
    let chosen = chosen.filter(|_| manage.view == View::Machines);
    if key != Key::Char('x') {
        manage.forgetting = None;
    }
    match key {
        Key::Up => manage.selected = manage.selected.checked_sub(1).unwrap_or(rows - 1),
        Key::Down => manage.selected = (manage.selected + 1) % rows,
        Key::Char('r') if app.online => {
            let mut requests = app.services.remote.refresh();
            requests.push(app.services.next_monitoring_request());
            if manage.view == View::Machines {
                requests.push(load(app, manage));
            }
            return (true, Next::Requests(requests));
        }
        Key::Char('n') => {
            if let Some(device) = chosen {
                manage.renaming = Some((device.id, Editor::default()));
            }
        }
        Key::Char('x') => {
            if let Some(device) = chosen {
                if manage.forgetting.as_deref() != Some(device.id.as_str()) {
                    manage.forgetting = Some(device.id);
                } else {
                    manage.devices = Devices::Reading;
                    let act = Act::Forget(device.id, device.state == DeviceState::Revoked);
                    return (true, Next::Requests(vec![request(app, act)]));
                }
            }
        }
        Key::Enter => match manage.view {
            View::Overview => {
                let command = PAGES[manage.selected.min(PAGES.len() - 1)].1;
                if unavailable(app, command).is_none() {
                    return (false, Next::Command(command));
                }
            }
            View::Machines if chosen.is_some() => {
                let page = relay(app).map(|relay| format!("{relay}/remote"));
                return (true, page.map_or(Next::None, Next::Browse));
            }
            View::Machines if manage.selected + 1 == rows => {
                return (false, account::open(app, account::Start::Pairing));
            }
            View::Machines => {
                if !matches!(manage.devices, Devices::Reading | Devices::Signing) {
                    manage.devices = Devices::Signing;
                    let act = Act::SignIn(host(app));
                    return (true, Next::Requests(vec![request(app, act)]));
                }
            }
        },
        _ => {}
    }
    (true, Next::None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        services::{self, Dialog},
        session::Modal,
        view,
    };
    use ycoding_client::Location;

    fn app() -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/manage".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_manage".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = serde_json::json!({"id": "ses_manage", "title": "Manage"});
        app
    }

    fn screen(app: &App, size: (usize, usize)) -> String {
        view::frame(app, size)
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn press(app: &mut App, keys: &[Key]) {
        for key in keys {
            app.press(key.clone(), (80, 24));
        }
    }

    #[test]
    fn system_command_shows_banner_and_every_managed_page_at_80x24() {
        let mut app = app();
        services::open(&mut app, Command::Overview);
        let first = screen(&app, (80, 24));
        for text in [
            "System overview",
            "Connected · Local",
            "Round trip not measured yet",
            "Provider registry",
            "MCP servers",
        ] {
            assert!(first.contains(text), "{text} missing:\n{first}");
        }
        press(&mut app, &[Key::Up]);
        let last = screen(&app, (80, 24));
        assert!(last.contains("Updates"), "{last}");
    }

    #[test]
    fn enter_opens_the_selected_page() {
        let mut app = app();
        services::open(&mut app, Command::Overview);
        press(&mut app, &[Key::Down, Key::Enter]);
        assert!(matches!(app.modal, Modal::Mcp(_)));
    }

    #[test]
    fn machine_manager_shows_this_machine_and_sign_in_without_other_devices() {
        let mut app = app();
        services::open(&mut app, Command::Machines);
        let shown = screen(&app, (80, 24));
        for text in [
            "Machine manager",
            "This machine",
            "Sign in",
            "Pair a device",
        ] {
            assert!(shown.contains(text), "{text} missing:\n{shown}");
        }
        assert!(matches!(
            &app.modal,
            Modal::Service(dialog) if matches!(dialog.as_ref(), Dialog::Manage(_))
        ));
        press(&mut app, &[Key::Escape]);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn signed_in_machines_list_offline_ones_and_forget_needs_two_presses() {
        let mut app = app();
        services::open(&mut app, Command::Machines);
        let device = |id: &str, name: &str, state| ycoding_client::account::Device {
            id: id.into(),
            name: name.into(),
            alias: None,
            state,
            created_at: 0,
            last_seen_at: None,
            revoked_at: None,
        };
        settle(
            &mut app,
            Devices::Ready(Overview {
                account: "account".into(),
                session_expires_at: 0,
                devices: vec![
                    device("a", "Studio", DeviceState::Offline),
                    device("b", "Laptop", DeviceState::Online),
                ],
            }),
        );
        let shown = screen(&app, (80, 24));
        for text in ["Studio", "Offline", "Laptop", "Online", "Pair a device"] {
            assert!(shown.contains(text), "{text} missing:\n{shown}");
        }
        press(&mut app, &[Key::Char('x')]);
        let armed = screen(&app, (80, 24));
        assert!(armed.contains("Press x again to forget"), "{armed}");
    }

    #[compio::test]
    async fn sign_in_is_refused_until_the_relay_is_known() {
        let devices = perform(Job {
            relay: None,
            act: Act::SignIn("host".into()),
        })
        .await;
        assert!(matches!(devices, Devices::Failed(message) if message.contains("not loaded yet")));
    }
}
