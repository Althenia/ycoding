use crate::{
    actions::{Variant, toast},
    dialog::{PANEL, Panel, style},
    listing::{CardRow, Glyph, Item, List, Outcome, Spec, item},
    services::{Dialog, Next, call},
    session::{App, Modal},
    terminal::{Editor, Key},
    wire,
};
use serde_json::{Value, json};
use std::{cell::Cell, sync::Arc, time::Duration};
use ycoding_client::{Client, Location, Scope};

pub(crate) mod catalog;

const BUILT_IN: &[(&str, &str)] = &[
    ("openai", "OpenAI"),
    ("anthropic", "Anthropic"),
    ("antigravity", "Antigravity"),
    ("openrouter", "OpenRouter"),
    ("grok", "Grok"),
];
const CUSTOM: &str = "Custom OpenAI-compatible Endpoint";
const GOOGLE: &str = "google";
const GOOGLE_KEY: &str = "API key (Google AI API key)";
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct Connect {
    pub cli_connected: bool,
    pub integrations: Vec<Value>,
    pub ids: Option<Vec<String>>,
    pub catalog_failed: bool,
    pub stage: Stage,
    pub registry_size: Cell<Option<(usize, usize)>>,
    pub model_origin: Option<u64>,
}

pub(crate) enum Stage {
    List(List),
    AntigravityMethods {
        services: List,
        methods: List,
    },
    AntigravitySubscription {
        services: List,
        methods: List,
        catalog: catalog::State,
    },
    Methods(Value, List),
    Manage(Value, List),
    Profile {
        integration: Value,
        method: Value,
        input: Editor,
    },
    Key {
        integration: Value,
        method: Value,
        label: Option<String>,
        credential: Option<Value>,
        input: Editor,
        error: Option<String>,
    },
    Reconnect(Value, Value, List),
    Rename {
        integration: Value,
        connection: Value,
        input: Editor,
    },
    Authorize(Box<crate::authorize::Authorize>),
}

impl Default for Stage {
    fn default() -> Self {
        Self::List(List::default())
    }
}

#[derive(Debug)]
pub(crate) enum Request {
    Load,
    Antigravity(Arc<catalog::Ticket>),
    Key {
        integration: String,
        name: String,
        key: String,
        label: Option<String>,
        credential: Option<String>,
        model_origin: Option<u64>,
    },
    Credential(&'static str, String, String),
    Rename(String, String),
    Authorize(crate::authorize::Request),
}

pub(crate) enum Response {
    Loaded(Result<(Vec<Value>, Vec<String>), String>),
    Antigravity(Arc<catalog::Ticket>, catalog::Result),
    Key(String, String, Option<u64>, Result<(), String>),
    Credential(String, String, Result<Value, String>),
    Authorize(crate::authorize::Response),
}

const ANTIGRAVITY_ACP: &str = "Antigravity ACP";
const ANTIGRAVITY_OAUTH: &str = "Antigravity OAuth";

pub(crate) fn connector(integration: &Value) -> String {
    if integration["id"] == "antigravity" {
        return ANTIGRAVITY_OAUTH.to_owned();
    }
    name(integration)
}

pub(crate) fn name(integration: &Value) -> String {
    let id = wire::field(integration, "id").unwrap_or_default();
    if id == "antigravity" {
        return provider_label(id).to_owned();
    }
    BUILT_IN
        .iter()
        .find(|(built, _)| *built == id)
        .map(|(_, name)| (*name).to_owned())
        .unwrap_or_else(|| {
            wire::field(integration, "name")
                .unwrap_or_default()
                .to_owned()
        })
}

pub(crate) fn provider_label(id: &str) -> &str {
    if id == "antigravity" {
        "Antigravity"
    } else {
        id
    }
}

fn methods(integration: &Value) -> Vec<Value> {
    let mut list = integration["methods"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|method| method["type"] != "env")
        .cloned()
        .collect::<Vec<_>>();
    list.sort_by_key(|method| method["type"] == "key");
    list
}

fn credentials(integration: &Value) -> Vec<Value> {
    integration["connections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|connection| connection["type"] == "credential")
        .cloned()
        .collect()
}

fn label(connection: &Value) -> String {
    wire::field(connection, "label")
        .unwrap_or_default()
        .to_owned()
}

fn message(connection: &Value) -> Option<&str> {
    wire::field(connection, "message")
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn summary(integration: &Value) -> String {
    integration["connections"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|connection| {
            if connection["type"] != "credential" {
                return format!("${}", wire::field(connection, "name").unwrap_or_default());
            }
            match connection["status"].as_str() {
                Some("expired") => format!("{} (expired)", label(connection)),
                Some("refresh_failed") => format!("{} (refresh failed)", label(connection)),
                _ if message(connection).is_some() => {
                    format!("{} (unavailable)", label(connection))
                }
                _ => label(connection),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn status_text(connection: &Value) -> String {
    match connection["status"].as_str() {
        Some("expired") => "Expired".into(),
        Some("refresh_failed") => format!(
            "Refresh failed: {}",
            message(connection).unwrap_or("unknown error")
        ),
        _ => match message(connection) {
            Some(detail) => format!("Connected: {detail}"),
            None => "Connected".into(),
        },
    }
}

fn state_label(connection: &Value) -> &'static str {
    match connection["status"].as_str() {
        Some("expired") => "Expired",
        Some("refresh_failed") => "Refresh failed",
        _ if message(connection).is_some() => "Not connected",
        _ => "Connected",
    }
}

fn catalog(connect: &Connect) -> Vec<&Value> {
    let Some(ids) = &connect.ids else {
        return Vec::new();
    };
    BUILT_IN
        .iter()
        .filter(|(id, _)| ids.iter().any(|known| known == id))
        .filter_map(|(id, _)| {
            connect
                .integrations
                .iter()
                .find(|integration| integration["id"] == *id)
        })
        .filter(|integration| {
            if integration["id"] == "antigravity" {
                !oauth(integration).is_empty()
            } else {
                !methods(integration).is_empty()
            }
        })
        .collect()
}

enum Service<'a> {
    Integration(&'a Value),
    Antigravity,
    Custom,
}

impl Service<'_> {
    fn id(&self) -> &str {
        match self {
            Self::Integration(integration) => wire::field(integration, "id").unwrap_or_default(),
            Self::Antigravity => "antigravity-acp",
            Self::Custom => "custom",
        }
    }
}

fn load(connect: &mut Connect, integrations: Vec<Value>, ids: Vec<String>) {
    let mut stage = std::mem::take(&mut connect.stage);
    let registry = match &mut stage {
        Stage::List(list)
        | Stage::AntigravityMethods { services: list, .. }
        | Stage::AntigravitySubscription { services: list, .. } => Some(list),
        _ => None,
    }
    .zip(connect.registry_size.get());
    let selected = registry.as_ref().and_then(|(list, size)| {
        let rows = services(connect);
        let items = list_items(&rows, connect.cli_connected);
        let index = list.focused(&spec("Provider registry", &items), *size)?;
        Some(rows[index].id().to_owned())
    });
    connect.integrations = integrations;
    connect.ids = Some(ids);
    connect.catalog_failed = false;
    if let Some((list, size)) = registry {
        let rows = services(connect);
        let items = list_items(&rows, connect.cli_connected);
        let index = rows
            .iter()
            .position(|row| Some(row.id()) == selected.as_deref());
        list.restore(&spec("Provider registry", &items), size, index);
    }
    connect.stage = stage;
}

fn google(connect: &Connect) -> Option<&Value> {
    if !connect.ids.as_ref()?.iter().any(|id| id == GOOGLE) {
        return None;
    }
    connect.integrations.iter().find(|value| {
        value["id"] == GOOGLE
            && value["methods"]
                .as_array()
                .is_some_and(|methods| methods.iter().any(|method| method["type"] == "key"))
    })
}

fn services(connect: &Connect) -> Vec<Service<'_>> {
    let mut services = Vec::new();
    for integration in catalog(connect) {
        if integration["id"] == "antigravity" {
            services.push(Service::Antigravity);
        }
        services.push(Service::Integration(integration));
    }
    if !services
        .iter()
        .any(|service| matches!(service, Service::Antigravity))
    {
        services.push(Service::Antigravity);
    }
    services.push(Service::Custom);
    services
}

fn oauth_integration(connect: &Connect) -> Option<&Value> {
    catalog(connect).into_iter().find(|integration| {
        integration["id"] == "antigravity" && !credentials(integration).is_empty()
    })
}

fn oauth_linked(services: &[Service<'_>]) -> bool {
    services.iter().any(|service| {
        matches!(service, Service::Integration(integration)
            if integration["id"] == "antigravity" && !credentials(integration).is_empty())
    })
}

fn list_items(services: &[Service<'_>], cli_connected: bool) -> Vec<Item> {
    let oauth_linked = oauth_linked(services);
    services
        .iter()
        .map(|service| {
            let integration = match service {
                Service::Integration(integration) => integration,
                Service::Antigravity => {
                    let row = item(ANTIGRAVITY_ACP);
                    let mut row = if oauth_linked {
                        row.describe("Inactive while Antigravity OAuth is linked")
                    } else {
                        row
                    }
                    .footer(if oauth_linked {
                        "Manage OAuth profiles"
                    } else if cli_connected {
                        "Linked · agy"
                    } else {
                        "Not linked"
                    })
                    .state(Some(if cli_connected && !oauth_linked {
                        Glyph::Connected
                    } else {
                        Glyph::Disabled
                    }));
                    row.keywords = "agy".into();
                    return row;
                }
                Service::Custom => {
                    return item(CUSTOM).describe("Configure an OpenAI-compatible provider");
                }
            };
            let linked = integration["connections"]
                .as_array()
                .is_some_and(|list| !list.is_empty());
            let mut row = item(connector(integration))
                .footer(if linked {
                    format!("Linked · {}", summary(integration))
                } else {
                    "Not linked".into()
                })
                .state(Some(if linked {
                    Glyph::Connected
                } else {
                    Glyph::Disabled
                }));
            if wire::field(integration, "id") == Some("anthropic") {
                row.keywords = "Claude Claude Code".into();
            }
            row
        })
        .collect()
}

fn antigravity_methods(connect: &Connect) -> [Item; 2] {
    let subscription = item("Subscription (agy CLI)");
    let key = item(GOOGLE_KEY);
    let key = if google(connect).is_some() {
        key
    } else if connect.catalog_failed {
        key.describe("Could not load Google profiles. Reopen Connect to retry.")
    } else if connect.ids.is_none() {
        key.describe("Waiting for the backend provider catalog")
    } else {
        key.describe("Google Gemini is unavailable in the backend provider catalog")
    };
    [subscription, key]
}

fn method_items(integration: &Value) -> Vec<Item> {
    methods(integration)
        .iter()
        .map(|method| {
            item(if method["type"] == "key" {
                wire::field(method, "label").unwrap_or("API key")
            } else {
                wire::field(method, "label").unwrap_or_default()
            })
        })
        .collect()
}

#[derive(Clone)]
enum Choice {
    Add,
    Default,
    Activate(Value),
    Rename(Value),
    Refresh(Value),
    Reconnect(Value),
    Replace(Value, Value),
    Remove(Value),
}

fn manage(integration: &Value) -> (Vec<Item>, Vec<Choice>) {
    let methods = methods(integration);
    let credentials = credentials(integration);
    let mut rows = Vec::new();
    if !methods.is_empty() {
        rows.push((
            item("Add profile").describe("Name a new account or API key"),
            Choice::Add,
        ));
    }
    for connection in &credentials {
        let details = message(connection)
            .filter(|_| {
                !matches!(
                    connection["status"].as_str(),
                    Some("expired" | "refresh_failed")
                )
            })
            .map(|detail| vec![detail.to_owned()])
            .unwrap_or_default();
        rows.push(if connection["active"] == true {
            (
                item(label(connection))
                    .describe(format!("Active profile · {}", connector(integration)))
                    .footer(state_label(connection))
                    .state(Some(Glyph::Connected))
                    .details(details),
                Choice::Default,
            )
        } else {
            (
                item(format!("Make {} the default", label(connection)))
                    .describe("Used when a model has no profile")
                    .footer(state_label(connection))
                    .details(details),
                Choice::Activate(connection.clone()),
            )
        });
    }
    for connection in &credentials {
        if connection["kind"] == "oauth" {
            rows.push((
                item(format!("Refresh {}", label(connection))).describe(status_text(connection)),
                Choice::Refresh(connection.clone()),
            ));
            if methods.iter().any(|method| method["type"] == "oauth") {
                rows.push((
                    item(format!("Reconnect {}", label(connection)))
                        .describe("Sign in again and replace this profile"),
                    Choice::Reconnect(connection.clone()),
                ));
            }
        }
        if connection["kind"] == "key"
            && let Some(method) = methods.iter().find(|method| method["type"] == "key")
        {
            rows.push((
                item(format!("Replace key for {}", label(connection)))
                    .describe(status_text(connection)),
                Choice::Replace(method.clone(), connection.clone()),
            ));
        }
    }
    for connection in &credentials {
        rows.push((
            item(format!("Disconnect {}", label(connection))),
            Choice::Remove(connection.clone()),
        ));
    }
    for connection in &credentials {
        rows.push((
            item(format!("Rename {}", label(connection))).describe("Change the display name"),
            Choice::Rename(connection.clone()),
        ));
    }
    rows.into_iter().unzip()
}

fn fallback(integration: &Value) -> String {
    let taken = credentials(integration)
        .iter()
        .map(label)
        .collect::<Vec<_>>();
    if !taken.iter().any(|label| label == "default") {
        return "default".into();
    }
    (2..)
        .map(|index| format!("profile-{index}"))
        .find(|candidate| !taken.contains(candidate))
        .unwrap_or_default()
}

fn accounts_title(integration: &Value) -> String {
    format!("Provider accounts · {}", connector(integration))
}

fn account_card(integration: &Value, choice: &Choice) -> Vec<CardRow> {
    let connections = credentials(integration);
    let chosen = match choice {
        Choice::Default => connections
            .iter()
            .find(|connection| connection["active"] == true),
        Choice::Activate(connection)
        | Choice::Rename(connection)
        | Choice::Refresh(connection)
        | Choice::Remove(connection)
        | Choice::Reconnect(connection)
        | Choice::Replace(_, connection) => Some(connection),
        Choice::Add => None,
    };
    let Some(connection) = chosen else {
        return Vec::new();
    };
    let soft = style(crate::chrome::SUBDUED, PANEL, false);
    let plain = style(crate::chrome::TEXT, PANEL, false);
    let method = match connection["kind"].as_str() {
        Some("oauth") => "Sign in",
        Some("key") => "API key",
        _ => "not reported",
    };
    let mut rows = vec![
        vec![
            ("Display name".to_owned(), soft),
            (label(connection), plain),
        ],
        vec![
            ("Connection method".to_owned(), soft),
            (method.to_owned(), plain),
        ],
        vec![(
            if connection["active"] == true {
                "Active profile".to_owned()
            } else {
                "Not the default profile".to_owned()
            },
            soft,
        )],
    ];
    if method == "Sign in" {
        rows.push(vec![(
            "Sign-in continues in the provider's window.".to_owned(),
            soft,
        )]);
    }
    rows
}

fn provider_card(service: &Service<'_>, row: &Item) -> Vec<CardRow> {
    let heading = style(crate::chrome::INFO, PANEL, true);
    let soft = style(crate::chrome::SUBDUED, PANEL, false);
    let button = style(crate::chrome::TEXT, crate::chrome::RAISED, false);
    let linked = row.state == Some(Glyph::Connected);
    let detail = match service {
        Service::Integration(integration) => {
            let mut parts = vec![summary(integration)];
            parts.extend(
                methods(integration)
                    .iter()
                    .filter_map(|method| wire::field(method, "label").map(str::to_owned)),
            );
            parts.retain(|part| !part.is_empty());
            parts.join(" · ")
        }
        Service::Antigravity | Service::Custom => row.description.clone().unwrap_or_default(),
    };
    vec![
        vec![(row.title.clone(), heading)],
        vec![(
            if detail.is_empty() {
                "not reported".to_owned()
            } else {
                detail
            },
            soft,
        )],
        vec![
            (" Manage accounts · enter ".into(), button),
            (" Choose model · ctrl+o ".into(), button),
        ],
        vec![(
            if linked {
                "Connected  [ ✓ ]"
            } else {
                "Not connected  [   ]"
            }
            .into(),
            if linked {
                style(crate::chrome::SUCCESS, PANEL, false)
            } else {
                soft
            },
        )],
    ]
}

fn spec<'a>(title: &'a str, items: &'a [Item]) -> Spec<'a> {
    Spec {
        title,
        items,
        filter: true,
        locked: false,
        footer: Vec::new(),
        page: true,
    }
}

pub(crate) fn key(
    app: &mut App,
    connect: &mut Connect,
    key: Key,
    size: (usize, usize),
) -> (bool, Next) {
    let stage = std::mem::take(&mut connect.stage);
    let (stage, next) = advance(app, connect, stage, key, size);
    match stage {
        Some(stage) => {
            connect.stage = stage;
            (true, next)
        }
        None => {
            if let Some(serial) = connect.model_origin
                && matches!(next, Next::None)
            {
                app.cancel_model_integration(serial);
            }
            (false, next)
        }
    }
}

fn open(integration: Value, methods: Vec<Value>) -> Option<Stage> {
    if methods.len() > 1 {
        return Some(Stage::Methods(integration, List::default()));
    }
    let method = methods.into_iter().next()?;
    Some(choose(integration, method))
}

fn choose(integration: Value, method: Value) -> Stage {
    Stage::Profile {
        integration,
        method,
        input: Editor::default(),
    }
}

fn oauth(integration: &Value) -> Vec<Value> {
    methods(integration)
        .into_iter()
        .filter(|method| method["type"] == "oauth")
        .collect()
}

fn reconnect(integration: Value, method: Value, connection: &Value) -> Stage {
    Stage::Authorize(Box::new(crate::authorize::begin(
        integration,
        method,
        None,
        wire::field(connection, "id").map(str::to_owned),
        crate::authorize::Origin::Connect,
    )))
}

fn catalog_request(app: &App) -> (catalog::State, crate::services::Request) {
    let ticket = Arc::new(catalog::Ticket {
        location: app.location.clone(),
        epoch: app.backend_epoch().into(),
    });
    (
        catalog::State::Loading(ticket.clone()),
        crate::services::Request::Connect(Request::Antigravity(ticket)),
    )
}

pub(crate) fn login(
    terminal: &mut crate::ui::Terminal,
    app: &mut App,
) -> std::io::Result<Vec<crate::services::Request>> {
    if !current(app).is_some_and(|connect| {
        matches!(
            connect.stage,
            Stage::AntigravitySubscription {
                catalog: catalog::State::Settled(catalog::Result::Unavailable(
                    catalog::Failure::AuthenticationRequired
                )),
                ..
            }
        )
    }) {
        return Ok(Vec::new());
    }
    app.landscape.pause(app);
    let status = terminal.suspend(|| {
        catalog::bundled().and_then(|mut cmd| {
            cmd.arg("--ycoding-internal-antigravity-login-v1")
                .status()
                .ok()
        })
    })?;
    if !matches!(status, Some(status) if status.success()) {
        toast(
            app,
            Variant::Error,
            None,
            "Antigravity sign-in did not finish. Try again or copy the command to another terminal.",
            5000,
        );
        return Ok(Vec::new());
    }
    let (checking, request) = catalog_request(app);
    if let Some(Connect {
        stage: Stage::AntigravitySubscription { catalog, .. },
        ..
    }) = current(app)
    {
        *catalog = checking;
        return Ok(vec![request]);
    }
    Ok(Vec::new())
}

fn advance(
    app: &mut App,
    connect: &Connect,
    stage: Stage,
    key: Key,
    size: (usize, usize),
) -> (Option<Stage>, Next) {
    match stage {
        Stage::List(mut list) => {
            connect.registry_size.set(Some(size));
            let services = services(connect);
            let items = list_items(&services, connect.cli_connected);
            if key == Key::Ctrl('o') {
                return (None, Next::Command(crate::palette::Command::Models));
            }
            match list.key(key, &spec("Provider registry", &items), size) {
                Outcome::Close => (None, Next::None),
                Outcome::Submit(index) => {
                    let integration = match services[index] {
                        Service::Integration(integration) => integration.clone(),
                        Service::Antigravity => {
                            if let Some(integration) = oauth_integration(connect) {
                                return (
                                    Some(Stage::Manage(integration.clone(), List::default())),
                                    Next::None,
                                );
                            }
                            return (
                                Some(Stage::AntigravityMethods {
                                    services: list,
                                    methods: List::default(),
                                }),
                                Next::None,
                            );
                        }
                        Service::Custom => {
                            toast(
                                app,
                                Variant::Info,
                                None,
                                "Configure custom endpoints in the YCoding config",
                                5000,
                            );
                            return (None, Next::None);
                        }
                    };
                    if !credentials(&integration).is_empty() {
                        return (
                            Some(Stage::Manage(integration, List::default())),
                            Next::None,
                        );
                    }
                    let methods = methods(&integration);
                    (open(integration, methods), Next::None)
                }
                Outcome::None => (Some(Stage::List(list)), Next::None),
            }
        }
        Stage::AntigravityMethods {
            services,
            mut methods,
        } => {
            let items = antigravity_methods(connect);
            match methods.key(key, &spec("Connect Antigravity ACP", &items), size) {
                Outcome::Close => (Some(Stage::List(services)), Next::None),
                Outcome::Submit(0) => {
                    if let Some(integration) = oauth_integration(connect) {
                        return (
                            Some(Stage::Manage(integration.clone(), List::default())),
                            Next::None,
                        );
                    }
                    let (catalog, request) = catalog_request(app);
                    (
                        Some(Stage::AntigravitySubscription {
                            services,
                            methods,
                            catalog,
                        }),
                        Next::Requests(vec![request]),
                    )
                }
                Outcome::Submit(1) => {
                    let Some(integration) = google(connect) else {
                        return (
                            Some(Stage::AntigravityMethods { services, methods }),
                            Next::None,
                        );
                    };
                    let mut integration = integration.clone();
                    integration["methods"] = json!([{"type": "key", "label": GOOGLE_KEY}]);
                    if !credentials(&integration).is_empty() {
                        (
                            Some(Stage::Manage(integration, List::default())),
                            Next::None,
                        )
                    } else {
                        let choices = self::methods(&integration);
                        (open(integration, choices), Next::None)
                    }
                }
                _ => (
                    Some(Stage::AntigravityMethods { services, methods }),
                    Next::None,
                ),
            }
        }
        Stage::AntigravitySubscription {
            services,
            methods,
            catalog,
        } => {
            if key == Key::Escape {
                return (
                    Some(Stage::AntigravityMethods { services, methods }),
                    Next::None,
                );
            }
            if key == Key::Char('r') && matches!(catalog, catalog::State::Settled(_)) {
                let (catalog, request) = catalog_request(app);
                return (
                    Some(Stage::AntigravitySubscription {
                        services,
                        methods,
                        catalog,
                    }),
                    Next::Requests(vec![request]),
                );
            }
            if key == Key::Enter
                && matches!(
                    catalog,
                    catalog::State::Settled(catalog::Result::Unavailable(
                        catalog::Failure::OAuthRoute
                    ))
                )
                && let Some(integration) = oauth_integration(connect)
            {
                return (
                    Some(Stage::Manage(integration.clone(), List::default())),
                    Next::None,
                );
            }
            let next = match key {
                Key::Char('c') => catalog
                    .copy_text()
                    .map_or(Next::None, |value| Next::Copy(value.to_owned())),
                Key::Enter
                    if matches!(
                        catalog,
                        catalog::State::Settled(catalog::Result::Unavailable(
                            catalog::Failure::AuthenticationRequired
                        ))
                    ) =>
                {
                    Next::AntigravityLogin
                }
                _ => Next::None,
            };
            (
                Some(Stage::AntigravitySubscription {
                    services,
                    methods,
                    catalog,
                }),
                next,
            )
        }
        Stage::Methods(integration, mut list) => {
            let items = method_items(&integration);
            let title = format!("Connect {}", connector(&integration));
            match list.key(key, &spec(&title, &items), size) {
                Outcome::Close => (None, Next::None),
                Outcome::Submit(index) => {
                    let method = methods(&integration)[index].clone();
                    (Some(choose(integration, method)), Next::None)
                }
                Outcome::None => (Some(Stage::Methods(integration, list)), Next::None),
            }
        }
        Stage::Manage(integration, mut list) => {
            let (items, choices) = manage(&integration);
            let title = accounts_title(&integration);
            match list.key(key, &spec(&title, &items), size) {
                Outcome::Close => (None, Next::None),
                Outcome::Submit(index) => {
                    let credential = |operation: &'static str, connection: &Value| {
                        let message = match operation {
                            "credential.activate" => "Default profile changed".to_owned(),
                            "credential.refresh" => format!("Refreshed {}", label(connection)),
                            _ => format!("Disconnected {}", connector(&integration)),
                        };
                        Next::Requests(vec![crate::services::Request::Connect(
                            Request::Credential(
                                operation,
                                wire::field(connection, "id").unwrap_or_default().into(),
                                message,
                            ),
                        )])
                    };
                    match choices[index].clone() {
                        Choice::Add => {
                            let methods = methods(&integration);
                            (open(integration, methods), Next::None)
                        }
                        Choice::Default => (Some(Stage::Manage(integration, list)), Next::None),
                        Choice::Rename(connection) => {
                            let mut input = Editor::default();
                            input.insert(&label(&connection));
                            (
                                Some(Stage::Rename {
                                    integration,
                                    connection,
                                    input,
                                }),
                                Next::None,
                            )
                        }
                        Choice::Activate(connection) => {
                            let next = credential("credential.activate", &connection);
                            (None, next)
                        }
                        Choice::Refresh(connection) => {
                            let next = credential("credential.refresh", &connection);
                            (None, next)
                        }
                        Choice::Remove(connection) => {
                            let next = credential("credential.remove", &connection);
                            (None, next)
                        }
                        Choice::Reconnect(connection) => {
                            let mut methods = oauth(&integration);
                            if methods.len() > 1 {
                                return (
                                    Some(Stage::Reconnect(
                                        integration,
                                        connection,
                                        List::default(),
                                    )),
                                    Next::None,
                                );
                            }
                            let method = methods.pop().unwrap_or_default();
                            (
                                Some(reconnect(integration, method, &connection)),
                                Next::None,
                            )
                        }
                        Choice::Replace(method, connection) => (
                            Some(Stage::Key {
                                integration,
                                method,
                                label: None,
                                credential: Some(connection),
                                input: Editor::default(),
                                error: None,
                            }),
                            Next::None,
                        ),
                    }
                }
                Outcome::None => (Some(Stage::Manage(integration, list)), Next::None),
            }
        }
        Stage::Reconnect(integration, connection, mut list) => {
            let items = reconnect_items(&integration);
            let title = format!("Reconnect {}", label(&connection));
            match list.key(key, &spec(&title, &items), size) {
                Outcome::Close => (None, Next::None),
                Outcome::Submit(index) => {
                    let method = oauth(&integration)[index].clone();
                    (
                        Some(reconnect(integration, method, &connection)),
                        Next::None,
                    )
                }
                Outcome::None => (
                    Some(Stage::Reconnect(integration, connection, list)),
                    Next::None,
                ),
            }
        }
        Stage::Authorize(mut authorize) => {
            let (keep, next) = crate::authorize::key(app, &mut authorize, key, size);
            (keep.then_some(Stage::Authorize(authorize)), next)
        }
        Stage::Rename {
            integration,
            connection,
            mut input,
        } => match key {
            Key::Escape => (
                Some(Stage::Manage(integration, List::default())),
                Next::None,
            ),
            Key::Enter => {
                let name = input.text().trim().to_owned();
                if name.is_empty() || name == label(&connection) {
                    return (
                        Some(Stage::Manage(integration, List::default())),
                        Next::None,
                    );
                }
                (
                    None,
                    Next::Requests(vec![crate::services::Request::Connect(Request::Rename(
                        wire::field(&connection, "id").unwrap_or_default().into(),
                        name,
                    ))]),
                )
            }
            key => {
                match key {
                    Key::Paste(text) => input.insert(text.trim()),
                    key => input.edit(key),
                }
                (
                    Some(Stage::Rename {
                        integration,
                        connection,
                        input,
                    }),
                    Next::None,
                )
            }
        },
        Stage::Profile {
            integration,
            method,
            mut input,
        } => match key {
            Key::Escape => (None, Next::None),
            Key::Enter => {
                let input_text = input.text();
                let text = input_text.trim();
                let label = if text.is_empty() {
                    fallback(&integration)
                } else {
                    text.to_owned()
                };
                if method["type"] != "key" {
                    return (
                        Some(Stage::Authorize(Box::new(crate::authorize::begin(
                            integration,
                            method,
                            Some(label),
                            None,
                            crate::authorize::Origin::Connect,
                        )))),
                        Next::None,
                    );
                }
                (
                    Some(Stage::Key {
                        integration,
                        method,
                        label: Some(label),
                        credential: None,
                        input: Editor::default(),
                        error: None,
                    }),
                    Next::None,
                )
            }
            key => {
                input.edit(key);
                (
                    Some(Stage::Profile {
                        integration,
                        method,
                        input,
                    }),
                    Next::None,
                )
            }
        },
        Stage::Key {
            integration,
            method,
            label,
            credential,
            mut input,
            error,
        } => match key {
            Key::Escape => (None, Next::None),
            Key::Enter if input.text().is_empty() => (
                Some(Stage::Key {
                    integration,
                    method,
                    label,
                    credential,
                    input,
                    error,
                }),
                Next::None,
            ),
            Key::Enter => {
                let request = Request::Key {
                    integration: wire::field(&integration, "id").unwrap_or_default().into(),
                    name: connector(&integration),
                    key: input.text().clone(),
                    label: label.clone(),
                    credential: credential
                        .as_ref()
                        .and_then(|connection| wire::field(connection, "id"))
                        .map(str::to_owned),
                    model_origin: connect.model_origin,
                };
                (
                    Some(Stage::Key {
                        integration,
                        method,
                        label,
                        credential,
                        input,
                        error,
                    }),
                    Next::Requests(vec![crate::services::Request::Connect(request)]),
                )
            }
            key => {
                input.edit(key);
                (
                    Some(Stage::Key {
                        integration,
                        method,
                        label,
                        credential,
                        input,
                        error,
                    }),
                    Next::None,
                )
            }
        },
    }
}

fn reconnect_items(integration: &Value) -> Vec<Item> {
    oauth(integration)
        .iter()
        .map(|method| item(wire::field(method, "label").unwrap_or_default()))
        .collect()
}

pub(crate) fn panel(connect: &Connect, size: (usize, usize)) -> Panel {
    match &connect.stage {
        Stage::Reconnect(integration, connection, list) => {
            let items = reconnect_items(integration);
            let title = format!("Reconnect {}", label(connection));
            crate::listing::panel(&spec(&title, &items), list, size)
        }
        Stage::Authorize(authorize) => crate::authorize::panel(authorize, size),
        Stage::List(list) => {
            connect.registry_size.set(Some(size));
            let services = services(connect);
            let items = list_items(&services, connect.cli_connected);
            crate::listing::panel_with_card(
                &spec("Provider registry", &items),
                list,
                size,
                |index| provider_card(&services[index], &items[index]),
            )
        }
        Stage::AntigravityMethods { methods, .. } => {
            let items = antigravity_methods(connect);
            crate::listing::panel(&spec("Connect Antigravity ACP", &items), methods, size)
        }
        Stage::AntigravitySubscription { catalog, .. } => catalog
            .panel(oauth_integration(connect).is_some(), size)
            .paged(size),
        Stage::Methods(integration, list) => {
            let items = method_items(integration);
            let title = format!("Connect {}", connector(integration));
            crate::listing::panel(&spec(&title, &items), list, size)
        }
        Stage::Manage(integration, list) => {
            let (items, choices) = manage(integration);
            let title = accounts_title(integration);
            crate::listing::panel_with_card(&spec(&title, &items), list, size, |index| {
                account_card(integration, &choices[index])
            })
        }
        Stage::Rename {
            connection, input, ..
        } => crate::listing::prompt("Display name", &label(connection), input, false, None, size)
            .paged(size),
        Stage::Profile {
            integration, input, ..
        } => crate::listing::prompt(
            &format!("Name this {} profile", connector(integration)),
            &fallback(integration),
            input,
            false,
            None,
            size,
        )
        .paged(size),
        Stage::Key {
            integration,
            method,
            credential,
            input,
            error,
            ..
        } => {
            let title = match credential {
                Some(connection) => format!("Replace key for {}", label(connection)),
                None => wire::field(method, "label")
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Connect {}", connector(integration))),
            };
            crate::listing::prompt(&title, "API key", input, true, error.as_deref(), size)
                .paged(size)
        }
    }
}

pub(crate) async fn perform(client: &Client, location: &Location, request: Request) -> Response {
    let scope = || Scope::Location(location.clone());
    match request {
        Request::Antigravity(request) => {
            let result = catalog::read(client, &request.location).await;
            Response::Antigravity(request, result)
        }
        Request::Load => {
            let (list, ids) = futures_util::join!(
                call(
                    client,
                    "integration.list",
                    scope(),
                    json!({"query":{}}),
                    TIMEOUT
                ),
                call(
                    client,
                    "provider.integrations",
                    scope(),
                    json!({"query":{}}),
                    TIMEOUT
                )
            );
            let items = |result: Result<Value, String>| {
                result.and_then(|mut value| {
                    value["data"]
                        .as_array_mut()
                        .map(std::mem::take)
                        .ok_or_else(|| "Invalid integration list".to_owned())
                })
            };
            Response::Loaded(items(list).and_then(|list| {
                let ids = items(ids)?
                    .iter()
                    .filter_map(|item| wire::field(item, "integrationID").map(str::to_owned))
                    .collect();
                Ok((list, ids))
            }))
        }
        Request::Key {
            integration,
            name,
            key,
            label,
            credential,
            model_origin,
        } => {
            let mut payload = json!({"key":key});
            match (credential, label) {
                (Some(credential), _) => payload["credentialID"] = json!(credential),
                (None, Some(label)) => payload["label"] = json!(label),
                (None, None) => {}
            }
            let result = call(
                client,
                "integration.connect.key",
                scope(),
                json!({"params":{"integrationID":integration},"payload":payload,"query":{}}),
                TIMEOUT,
            )
            .await;
            Response::Key(integration, name, model_origin, result.map(drop))
        }
        Request::Authorize(request) => {
            Response::Authorize(crate::authorize::perform(client, location, request).await)
        }
        Request::Rename(id, name) => {
            let message = format!("Renamed to {name}");
            let result = call(
                client,
                "credential.update",
                scope(),
                json!({"params":{"credentialID":id},"payload":{"label":name},"query":{}}),
                TIMEOUT,
            )
            .await;
            Response::Credential("credential.update".to_owned(), message, result)
        }
        Request::Credential(operation, id, message) => {
            let result = call(
                client,
                operation,
                scope(),
                json!({"params":{"credentialID":id},"query":{}}),
                TIMEOUT,
            )
            .await;
            Response::Credential(operation.to_owned(), message, result)
        }
    }
}

pub(crate) fn is_antigravity_cli_provider(provider: &Value) -> bool {
    provider["id"] == "antigravity" && provider["package"].as_str() == Some("antigravity-acp")
}

pub(crate) fn settle(app: &mut App, response: Response) {
    match response {
        Response::Antigravity(request, result) => {
            let accepted = current(app).is_some_and(|connect| {
                matches!(
                    &connect.stage,
                    Stage::AntigravitySubscription { catalog: catalog::State::Loading(active), .. }
                        if Arc::ptr_eq(active, &request)
                )
            });
            if !accepted {
                return;
            }
            let result = if request.location == app.location && request.epoch == app.backend_epoch()
            {
                result
            } else {
                catalog::Result::RuntimeUnavailable
            };
            let result = match result {
                catalog::Result::Ready(_)
                    if current(app).is_some_and(|c| oauth_integration(c).is_some()) =>
                {
                    catalog::Result::Unavailable(catalog::Failure::OAuthRoute)
                }
                result => result,
            };
            if let catalog::Result::Ready(catalog) = result {
                app.models
                    .retain(|model| !crate::model::is_antigravity(model));
                app.models.extend(
                    catalog
                        .models
                        .into_iter()
                        .filter(crate::model::is_antigravity_cli),
                );
                app.providers
                    .retain(|provider| provider["id"] != "antigravity");
                app.providers.extend(
                    catalog
                        .providers
                        .into_iter()
                        .filter(is_antigravity_cli_provider),
                );
                connected(app, "antigravity");
                if let Modal::Models {
                    stage: crate::model::Stage::Provider { loading, .. },
                    ..
                } = &mut app.modal
                {
                    *loading = false;
                }
                return;
            }
            let unlinked = matches!(
                &result,
                catalog::Result::Empty
                    | catalog::Result::Missing
                    | catalog::Result::Unavailable(
                        catalog::Failure::AuthenticationRequired
                            | catalog::Failure::SubscriptionRequired
                    )
            );
            if unlinked {
                app.models
                    .retain(|model| !crate::model::is_antigravity(model));
                app.providers
                    .retain(|provider| !is_antigravity_cli_provider(provider));
            }
            if let Some(connect) = current(app) {
                connect.cli_connected &= !unlinked;
                if let Stage::AntigravitySubscription { catalog, .. } = &mut connect.stage {
                    *catalog = catalog::State::Settled(result);
                }
            }
        }
        Response::Loaded(Ok((integrations, ids))) => {
            if let Some(connect) = current(app) {
                load(connect, integrations, ids);
            }
        }
        Response::Loaded(Err(message)) => {
            if let Some(connect) = current(app) {
                connect.catalog_failed = true;
            }
            toast(app, Variant::Error, None, message, 5000);
        }
        Response::Key(integration, name, origin, Ok(())) => {
            if !key_response_owned(app, &integration, origin) {
                return;
            }
            connected(app, &integration);
            toast(
                app,
                Variant::Success,
                None,
                format!("Connected {name}"),
                5000,
            );
        }
        Response::Key(integration, _, origin, Err(message)) => {
            if !key_response_owned(app, &integration, origin) {
                return;
            }
            if let Some(Stage::Key { error, .. }) = current(app).map(|connect| &mut connect.stage) {
                *error = Some(if message.is_empty() {
                    "Authentication failed".into()
                } else {
                    message
                });
            }
        }
        Response::Credential(operation, message, Ok(value)) => {
            let (variant, message) = if operation == "credential.refresh"
                && value["data"]["status"] != "refreshed"
            {
                (
                    Variant::Error,
                    wire::field(&value["data"], "message")
                        .unwrap_or("Refresh failed")
                        .to_owned(),
                )
            } else if operation == "credential.remove"
                && value["data"]["revocation"] == "unconfirmed"
            {
                (
                    Variant::Warning,
                    format!(
                        "{message} locally; the provider did not confirm that the sign-in was revoked"
                    ),
                )
            } else {
                (Variant::Success, message)
            };
            toast(app, variant, None, message, 5000);
        }
        Response::Credential(_, _, Err(message)) => toast(app, Variant::Error, None, message, 5000),
        Response::Authorize(response) => crate::authorize::settle(app, response),
    }
}

pub(crate) fn poll_at(app: &mut App) -> Option<std::time::Instant> {
    match &current(app)?.stage {
        Stage::Authorize(authorize) => crate::authorize::poll_at(authorize),
        _ => None,
    }
}

pub(crate) fn due(app: &mut App) -> Option<crate::services::Request> {
    match &mut current(app)?.stage {
        Stage::Authorize(authorize) => crate::authorize::due(authorize),
        _ => None,
    }
}

pub(crate) fn clickable(app: &App) -> bool {
    let Modal::Service(dialog) = &app.modal else {
        return false;
    };
    matches!(
        dialog.as_ref(),
        Dialog::Connect(connect)
            if matches!(&connect.stage, Stage::Authorize(authorize) if crate::authorize::clickable(authorize))
    )
}

fn key_response_owned(app: &mut App, integration: &str, origin: Option<u64>) -> bool {
    if origin.is_some_and(|serial| !app.model_origin_current(serial)) {
        return false;
    }
    match current(app) {
        Some(dialog) if dialog.model_origin.is_some() || origin.is_some() => {
            dialog.model_origin == origin
                && matches!(&dialog.stage, Stage::Key { integration: current, .. }
                    if wire::field(current, "id") == Some(integration))
        }
        _ => origin.is_none(),
    }
}

pub(crate) fn connected(app: &mut App, integration: &str) {
    if let Some(connect) = current(app) {
        if let Some(serial) = connect.model_origin {
            app.resume_provider_models(integration.to_owned(), serial);
        } else {
            app.modal = Modal::None;
        }
    }
}

fn current(app: &mut App) -> Option<&mut Connect> {
    match &mut app.modal {
        Modal::Service(dialog) => match dialog.as_mut() {
            Dialog::Connect(connect) => Some(connect),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_shows_a_card_for_the_highlighted_provider() {
        let connect = Connect {
            integrations: vec![
                serde_json::json!({"id":"openai","name":"OpenAI","methods":[{"type":"key","label":"API key"}],"connections":[]}),
            ],
            ids: Some(vec!["openai".into()]),
            ..Default::default()
        };
        let text = panel(&connect, (110, 40))
            .lines
            .iter()
            .map(|line| {
                crate::terminal::cells(line, 110)
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "Provider registry",
            "Manage accounts",
            "Choose model",
            "Not connected",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
    }

    #[test]
    fn connect_displays_anthropic_and_searches_the_claude_alias() {
        let connect = Connect {
            ids: Some(vec!["openai".into(), "anthropic".into()]),
            integrations: vec![
                json!({"id":"openai","methods":[{"type":"key"}]}),
                json!({"id":"anthropic","name":"Claude","methods":[{"type":"oauth","id":"claude-code","label":"Claude Code account"}]}),
            ],
            ..Connect::default()
        };
        let items = list_items(&services(&connect), connect.cli_connected);
        assert_eq!(items[1].title, "Anthropic");
        assert_eq!(
            methods(&connect.integrations[1])[0]["label"],
            "Claude Code account"
        );
        let size = (90, 24);
        let spec = spec("Provider registry", &items);
        let mut select = List::default();
        for key in "Claude".chars().map(Key::Char) {
            select.key(key, &spec, size);
        }
        assert!(matches!(
            select.key(Key::Enter, &spec, size),
            Outcome::Submit(1)
        ));
        assert_eq!(catalog(&connect)[1]["id"], "anthropic");
    }

    #[test]
    fn antigravity_lists_explicit_acp_and_oauth_connectors() {
        let oauth = |connections: Value| {
            json!({
                "id": "antigravity",
                "name": "Antigravity",
                "methods": [{"type": "oauth", "id": "google", "label": "Google AI Ultra plan"}],
                "connections": connections
            })
        };
        let connect = Connect {
            ids: Some(vec!["antigravity".into()]),
            integrations: vec![oauth(json!([]))],
            ..Connect::default()
        };
        let listed = services(&connect);
        assert!(matches!(
            listed.as_slice(),
            [
                Service::Antigravity,
                Service::Integration(_),
                Service::Custom
            ]
        ));
        let items = list_items(&listed, false);
        assert_eq!(items[0].title, "Antigravity ACP");
        assert_eq!(items[0].keywords, "agy");
        assert_eq!(items[0].footer, "Not linked");
        assert_eq!(items[0].state, Some(Glyph::Disabled));
        assert_eq!(items[1].title, "Antigravity OAuth");
        assert_eq!(items[1].footer, "Not linked");
        assert_eq!(
            method_items(&connect.integrations[0])[0].title,
            "Google AI Ultra plan"
        );
        let cli = list_items(&listed, true);
        assert_eq!(cli[0].footer, "Linked · agy");
        assert_eq!(cli[0].state, Some(Glyph::Connected));
        assert_eq!(cli[0].description, None);

        let linked = Connect {
            ids: Some(vec!["antigravity".into()]),
            integrations: vec![oauth(json!([{"type": "credential", "label": "work"}]))],
            ..Connect::default()
        };
        let items = list_items(&services(&linked), true);
        assert_eq!(items[0].title, "Antigravity ACP");
        assert_eq!(
            items[0].description.as_deref(),
            Some("Inactive while Antigravity OAuth is linked")
        );
        assert_eq!(items[1].title, "Antigravity OAuth");
        assert_eq!(items[1].footer, "Linked · work");

        let unavailable = Connect {
            ids: Some(vec!["antigravity".into()]),
            integrations: vec![json!({
                "id": "antigravity",
                "name": "Antigravity",
                "methods": [{"type": "key"}],
                "connections": [{"type": "credential", "label": "legacy-personal"}]
            })],
            ..Connect::default()
        };
        assert!(matches!(
            services(&unavailable).as_slice(),
            [Service::Antigravity, Service::Custom]
        ));
    }

    #[test]
    fn connected_profile_message_surfaces_in_summary_and_manage_rows() {
        let unavailable = "Claude Agent SDK is unavailable";
        let integration = json!({
            "id": "anthropic",
            "name": "Anthropic",
            "methods": [{"type": "oauth", "id": "claude-code", "label": "Claude Code account"}],
            "connections": [
                {"type": "credential", "id": "cred_1", "label": "work", "active": true, "kind": "oauth", "status": "connected", "message": unavailable},
                {"type": "credential", "id": "cred_2", "label": "personal", "active": false, "kind": "oauth", "status": "connected", "message": "   "},
                {"type": "credential", "id": "cred_3", "label": "broken", "active": false, "kind": "oauth", "status": "refresh_failed", "message": "invalid_grant"},
                {"type": "credential", "id": "cred_4", "label": "stale", "active": false, "kind": "oauth", "status": "expired"}
            ]
        });
        assert_eq!(
            summary(&integration),
            "work (unavailable), personal, broken (refresh failed), stale (expired)"
        );
        let (items, _) = manage(&integration);
        let work = items.iter().find(|row| row.title == "work").unwrap();
        assert_eq!(work.footer, "Not connected");
        assert_eq!(work.details, vec![unavailable]);
        let refresh_work = items
            .iter()
            .find(|row| row.title == "Refresh work")
            .unwrap();
        assert_eq!(
            refresh_work.description.as_deref(),
            Some("Connected: Claude Agent SDK is unavailable")
        );
        let personal = items
            .iter()
            .find(|row| row.title == "Make personal the default")
            .unwrap();
        assert_eq!(personal.footer, "Connected");
        assert!(personal.details.is_empty());
        let refresh_personal = items
            .iter()
            .find(|row| row.title == "Refresh personal")
            .unwrap();
        assert_eq!(refresh_personal.description.as_deref(), Some("Connected"));
        let broken = items
            .iter()
            .find(|row| row.title == "Make broken the default")
            .unwrap();
        assert_eq!(broken.footer, "Refresh failed");
        assert!(broken.details.is_empty());
        let refresh_broken = items
            .iter()
            .find(|row| row.title == "Refresh broken")
            .unwrap();
        assert_eq!(
            refresh_broken.description.as_deref(),
            Some("Refresh failed: invalid_grant")
        );
        let stale = items
            .iter()
            .find(|row| row.title == "Make stale the default")
            .unwrap();
        assert_eq!(stale.footer, "Expired");
        assert!(stale.details.is_empty());
    }

    #[test]
    fn grok_subscription_is_listed_with_its_oauth_method() {
        let connect = Connect {
            ids: Some(vec!["openai".into(), "grok".into()]),
            integrations: vec![
                json!({"id":"openai","name":"OpenAI","methods":[{"type":"key"}],"connections":[]}),
                json!({"id":"grok","name":"Grok","methods":[{"type":"oauth","id":"subscription","label":"Subscription (OAuth)","remote":true}],"connections":[]}),
            ],
            ..Connect::default()
        };
        let items = list_items(&services(&connect), connect.cli_connected);
        assert_eq!(items[1].title, "Grok");
        assert_eq!(catalog(&connect)[1]["id"], "grok");
        assert_eq!(
            method_items(&connect.integrations[1])[0].title,
            "Subscription (OAuth)"
        );
        let text = panel(&connect, (110, 40))
            .lines
            .iter()
            .map(|line| {
                crate::terminal::cells(line, 110)
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Grok"), "{text}");
    }

    #[test]
    fn removal_warns_when_the_provider_did_not_confirm_revocation() {
        let mut app = App::new(
            Location {
                directory: "/sample".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_grok_removal".into()),
        );
        app.online = true;
        app.fresh = true;
        let removed = |revocation: Value| {
            Response::Credential(
                "credential.remove".into(),
                "Disconnected Grok".into(),
                Ok(json!({"data": revocation})),
            )
        };
        settle(&mut app, removed(json!({"revocation": "unconfirmed"})));
        let toast = app.actions.toast.as_ref().unwrap();
        assert!(matches!(toast.variant, Variant::Warning));
        assert_eq!(
            toast.message,
            "Disconnected Grok locally; the provider did not confirm that the sign-in was revoked"
        );
        let screen = crate::testing::grid(&crate::view::frame(&app, (120, 40)))
            .rows()
            .join("\n");
        for shown in [
            "! Warning",
            "Disconnected Grok locally; the provider did not",
            "confirm that the sign-in was revoked",
        ] {
            assert!(screen.contains(shown), "{shown}\n{screen}");
        }
        for revocation in [json!({"revocation": "revoked"}), json!({})] {
            settle(&mut app, removed(revocation));
            let toast = app.actions.toast.as_ref().unwrap();
            assert!(matches!(toast.variant, Variant::Success));
            assert_eq!(toast.message, "Disconnected Grok");
        }
    }
}
