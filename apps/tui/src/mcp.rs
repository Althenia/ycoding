use crate::style::{Color, ContentStyle};
use crate::{
    account::{Body, note, say},
    chrome::{BAND, ERROR, INFO, SUBDUED, SUCCESS, TEXT, WARNING},
    dialog::{
        self, INSET_RIGHT, LIST_TOP, Layout, PANEL, Panel, SELECTED, Select, SelectOption, View,
        row, style,
    },
    terminal::{self, Editor, Key, Line},
    wire,
};
use compio::time::timeout;
use serde_json::{Value, json};
use std::time::Duration;
use ycoding_client::{Client, Location, Scope};

const TOGGLE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(crate) struct Dialog {
    pub select: Select,
    pub detail: Option<Value>,
    pub loading: Option<String>,
    pub copied: bool,
    pub scroll: usize,
    pub catalog: Catalog,
    pub add: Option<Form>,
}

#[derive(Default)]
pub(crate) enum Catalog {
    #[default]
    Unread,
    Ready(Value),
    Failed(String),
}

#[derive(Default)]
pub(crate) struct Form {
    name: Editor,
    target: Editor,
    field: usize,
    notice: Option<&'static str>,
}

pub(crate) enum Next {
    None,
    Close,
    Toggle(String, &'static str),
    Authorize(String),
    Copy(String),
    Add(String, Value),
}

pub(crate) fn presentation(status: &str) -> (&'static str, Color) {
    match status {
        "pending" => ("Connecting", SUBDUED),
        "connected" => ("Connected", SUCCESS),
        "disabled" => ("Disabled", SUBDUED),
        "needs_auth" => ("Authorize", WARNING),
        "needs_client_registration" => ("Needs client ID", ERROR),
        _ => ("Failed", ERROR),
    }
}

pub(crate) fn status(server: &Value) -> &str {
    server["status"]["status"].as_str().unwrap_or_default()
}

pub(crate) fn name(server: &Value) -> &str {
    server["name"].as_str().unwrap_or_default()
}

fn error(server: &Value) -> Option<&str> {
    matches!(status(server), "failed" | "needs_client_registration")
        .then(|| wire::field(&server["status"], "error"))
        .flatten()
}

fn glyph(status: &str) -> Option<(&'static str, Color)> {
    match status {
        "connected" => Some(("✓", SUCCESS)),
        "disabled" => Some(("○", SUBDUED)),
        "pending" => Some(("⋯", INFO)),
        "failed" | "needs_client_registration" => Some(("✗", ERROR)),
        _ => None,
    }
}

fn sorted(servers: &[Value]) -> Vec<&Value> {
    let mut list = servers.iter().collect::<Vec<_>>();
    list.sort_by(|left, right| name(left).cmp(name(right)));
    list
}

fn options(servers: &[&Value]) -> Vec<SelectOption> {
    servers
        .iter()
        .map(|server| SelectOption {
            title: name(server).into(),
            description: None,
            category: String::new(),
            keywords: String::new(),
            footer: String::new(),
            current: false,
        })
        .collect()
}

pub(crate) fn key(
    servers: &[Value],
    state: &mut Dialog,
    key: Key,
    keymap: &crate::keymap::Keymap,
    size: (usize, usize),
) -> Next {
    if let Some(form) = &mut state.add {
        match key {
            Key::Escape => state.add = None,
            Key::Tab | Key::Up | Key::Down => form.field = 1 - form.field,
            Key::Enter => match server_config(&form.name.text(), &form.target.text()) {
                Ok(_)
                    if servers
                        .iter()
                        .any(|server| name(server) == form.name.text().trim()) =>
                {
                    form.notice = Some("A server with this name already exists.");
                }
                Ok(config) => {
                    let name = form.name.text().trim().to_owned();
                    state.add = None;
                    return Next::Add(name, config);
                }
                Err(message) => form.notice = Some(message),
            },
            key => {
                let input = if form.field == 0 {
                    &mut form.name
                } else {
                    &mut form.target
                };
                match key {
                    Key::Paste(text) => input.insert(text.trim()),
                    key => input.edit(key),
                }
            }
        }
        return Next::None;
    }
    if key == Key::Ctrl('o') && state.detail.is_none() {
        state.add = Some(Form::default());
        return Next::None;
    }
    if let Some(server) = &state.detail {
        let height = scroll_height(size);
        let last = detail_text(server, size.0).len().saturating_sub(height);
        state.scroll = match key {
            Key::Escape => {
                state.detail = None;
                state.copied = false;
                0
            }
            Key::Char('c') => return Next::Copy(failure(server).into()),
            Key::Up => state.scroll.saturating_sub(1),
            Key::Down => (state.scroll + 1).min(last),
            Key::PageUp => state.scroll.saturating_sub(height),
            Key::PageDown => (state.scroll + height).min(last),
            Key::Home => 0,
            Key::End => last,
            _ => state.scroll,
        };
        return Next::None;
    }
    let servers = sorted(servers);
    let options = options(&servers);
    let view = View::new(&options, &state.select.filter.text());
    let focused = view
        .order
        .get(state.select.selected)
        .map(|&index| servers[index]);
    match key {
        _ if keymap.commands(false, &key).contains(&"dialog.mcp.toggle") => {
            return toggle(state, focused);
        }
        Key::Enter => {
            let Some(server) = focused else {
                return Next::None;
            };
            if status(server) == "needs_auth" {
                return Next::Authorize(name(server).into());
            }
            if error(server).is_some() {
                state.detail = Some(server.clone());
                state.scroll = 0;
                state.copied = false;
            }
            return Next::None;
        }
        _ => {}
    }
    let viewport = dialog::viewport(Layout::Page, size, &view);
    match state.select.bound_key(key, keymap, &view, viewport) {
        dialog::Outcome::Close => Next::Close,
        _ => Next::None,
    }
}

fn toggle(state: &mut Dialog, server: Option<&Value>) -> Next {
    let Some(server) = server.filter(|_| state.loading.is_none()) else {
        return Next::None;
    };
    let operation = match status(server) {
        "pending" => return Next::None,
        "needs_auth" => return Next::Authorize(name(server).into()),
        "connected" => "mcp.disconnect",
        _ => "mcp.connect",
    };
    state.loading = Some(name(server).into());
    Next::Toggle(name(server).into(), operation)
}

fn server_config(name: &str, target: &str) -> Result<Value, &'static str> {
    if name.trim().is_empty() {
        return Err("Enter a name.");
    }
    let target = target.trim();
    if target.starts_with("https://") {
        return Ok(json!({"type":"remote","url":target}));
    }
    if target.contains("://") {
        return Err("A remote server needs an https:// address.");
    }
    let command = words(target).ok_or("Close the quote in the command.")?;
    if command.is_empty() {
        return Err("Enter a command or an https:// address.");
    }
    Ok(json!({"type":"local","command":command}))
}

fn words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for letter in text.chars() {
        match quote {
            Some(open) if letter == open => quote = None,
            Some(_) => word.get_or_insert_default().push(letter),
            None if letter == '"' || letter == '\'' => {
                quote = Some(letter);
                word.get_or_insert_default();
            }
            None if letter.is_whitespace() => words.extend(word.take()),
            None => word.get_or_insert_default().push(letter),
        }
    }
    words.extend(word);
    quote.is_none().then_some(words)
}

fn form_panel(form: &Form, size: (usize, usize)) -> Panel {
    let mut body = vec![
        Body::Input("Name", &form.name, false),
        Body::Input("Command or https:// address", &form.target, false),
    ];
    if let Some(notice) = form.notice {
        body.push(Body::Gap);
        body.push(say(notice, style(ERROR, PANEL, false)));
    }
    body.push(Body::Gap);
    body.push(note(format!(
        "Typing into {}. Added to the running runtime; to keep it after a restart, add it under mcp in your configuration.",
        if form.field == 0 { "Name" } else { "Command or address" }
    )));
    let (_, _, width, height) = dialog::page_geometry(size);
    crate::account::sheet_within(
        "Add MCP server",
        body,
        "tab switch field · enter add · esc cancel",
        0,
        width,
        height,
    )
    .0
    .paged(size)
}

fn resource_rows(server: &str, catalog: &Catalog, room: usize) -> Vec<dialog::PaneRow> {
    let label = style(crate::chrome::LABEL, PANEL, false);
    let text = style(TEXT, PANEL, false);
    let value = match catalog {
        Catalog::Unread => return Vec::new(),
        Catalog::Failed(message) => {
            return crate::rail::words(&format!("Resources unknown: {message}"), room.max(1))
                .into_iter()
                .map(|line| vec![(0, line, text)])
                .collect();
        }
        Catalog::Ready(value) => value,
    };
    let mut rows = Vec::new();
    for (heading, key, address) in [
        ("Resources", "resources", "uri"),
        ("Templates", "templates", "uriTemplate"),
    ] {
        let found = value[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["server"] == server)
            .collect::<Vec<_>>();
        rows.push(vec![(0, format!("{heading} {}", found.len()), label)]);
        for item in found.iter().take(3) {
            let line = format!(
                "{} {}",
                wire::field(item, "name").unwrap_or_default(),
                wire::field(item, address).unwrap_or_default()
            );
            rows.push(vec![(
                2,
                dialog::truncate(&terminal::safe(&line), room.saturating_sub(2)),
                text,
            )]);
        }
        if found.len() > 3 {
            rows.push(vec![(2, format!("{} more", found.len() - 3), label)]);
        }
    }
    rows
}

pub(crate) fn panel(servers: &[Value], state: &Dialog, size: (usize, usize)) -> Panel {
    if let Some(form) = &state.add {
        return form_panel(form, size);
    }
    if let Some(server) = &state.detail {
        return detail(server, state, size);
    }
    let servers = sorted(servers);
    let options = options(&servers);
    let view = View::new(&options, &state.select.filter.text());
    let mut panel = dialog::select_panel(
        "MCP servers",
        &state.select,
        &options,
        &view,
        size,
        Layout::Page,
    );
    let viewport = dialog::viewport(Layout::Page, size, &view);
    let width = panel.width;
    let pane = dialog::pane(size);
    let list = pane.unwrap_or(width);
    for (at, &index) in view
        .order
        .iter()
        .enumerate()
        .skip(state.select.offset)
        .take(viewport)
    {
        let server = servers[index];
        let loading = state.loading.as_deref() == Some(name(server));
        if let Some(line) = panel.lines.get_mut(LIST_TOP + at - state.select.offset) {
            *line = option_row(list, server, at == state.select.selected, loading);
        }
    }
    let focused = view
        .order
        .get(state.select.selected)
        .map(|&index| servers[index]);
    let limit = dialog::page_geometry(size).3;
    panel
        .lines
        .resize_with(LIST_TOP + viewport + 1, || row(width, Vec::new()));
    if pane.is_none() {
        panel.lines.push(row(width, hint(focused)));
    }
    panel
        .lines
        .resize_with(LIST_TOP + viewport + 4, || row(width, Vec::new()));
    if !matches!(state.catalog, Catalog::Unread) {
        let add = row(
            width,
            vec![(6, "⌃o add server".into(), style(SUBDUED, PANEL, false))],
        );
        if pane.is_none() {
            panel
                .lines
                .truncate(LIST_TOP + view.order.len().min(viewport));
            panel.lines.push(row(width, hint(focused)));
            panel.lines.push(add);
            if let Some(server) = focused {
                for cells in resource_rows(name(server), &state.catalog, width.saturating_sub(8)) {
                    panel.lines.push(row(
                        width,
                        cells
                            .into_iter()
                            .map(|(column, text, ink)| (column + 6, text, ink))
                            .collect(),
                    ));
                }
            }
        } else {
            panel.lines.truncate(limit.saturating_sub(1));
            panel.lines.push(add);
        }
    }
    panel.lines.truncate(limit);
    let mut panel = panel.paged(size);
    if let Some(left) = pane {
        let loading = focused.is_some_and(|server| state.loading.as_deref() == Some(name(server)));
        let room = width.saturating_sub(left + 6 + INSET_RIGHT);
        let rows = focused.map_or_else(Vec::new, |server| {
            let mut rows = detail_rows(server, loading, room);
            let resources = resource_rows(name(server), &state.catalog, room);
            if !resources.is_empty() {
                rows.push(Vec::new());
                rows.extend(resources);
            }
            rows
        });
        dialog::detail_pane(&mut panel, left, LIST_TOP, rows);
    }
    panel
}

/// The detail pane beside the server list: the focused server's name, status, failure and the
/// keys that act on it.
fn detail_rows(server: &Value, loading: bool, room: usize) -> Vec<dialog::PaneRow> {
    let label = style(crate::chrome::LABEL, PANEL, false);
    let (state, color) = if loading {
        ("Connecting", SUBDUED)
    } else {
        presentation(status(server))
    };
    let mark = glyph(status(server)).map_or("●", |(mark, _)| mark);
    let mut rows = vec![
        vec![(0, terminal::safe(name(server)), style(TEXT, PANEL, true))],
        Vec::new(),
        vec![
            (0, "Status".into(), label),
            (10, format!("{mark} {state}"), style(color, PANEL, false)),
        ],
    ];
    if let Some(failure) = error(server) {
        rows.push(Vec::new());
        rows.push(vec![(0, "Error".into(), label)]);
        rows.extend(
            crate::rail::words(failure, room.max(1))
                .into_iter()
                .map(|line| vec![(0, line, style(TEXT, PANEL, false))]),
        );
    }
    rows.push(Vec::new());
    rows.push(
        hint(Some(server))
            .into_iter()
            .map(|(column, text, ink)| (column - 6, text, ink))
            .collect(),
    );
    rows
}

fn option_row(width: usize, server: &Value, active: bool, loading: bool) -> Line {
    let bg = if active { SELECTED } else { PANEL };
    let mut cells = Vec::new();
    if active {
        cells.push((1, "▌".into(), style(dialog::FOCUSED, bg, false)));
    }
    match glyph(status(server)) {
        Some((symbol, color)) => cells.push((3, symbol.to_owned(), style(color, bg, false))),
        None if active => cells.push((3, "●".into(), style(INFO, bg, false))),
        None => {}
    }
    cells.push((
        6,
        dialog::truncate(name(server), 61),
        style(TEXT, bg, active),
    ));
    let (label, color) = if loading {
        ("Connecting", SUBDUED)
    } else {
        presentation(status(server))
    };
    let right = width.saturating_sub(1 + INSET_RIGHT);
    cells.push((
        right.saturating_sub(terminal::cell_width(label)),
        label.into(),
        style(color, bg, false),
    ));
    let mut line = row(width, cells);
    if active {
        for (span, _) in &mut line.spans {
            span.background_color = Some(SELECTED);
        }
    }
    line
}

fn hint(server: Option<&Value>) -> Vec<(usize, String, ContentStyle)> {
    let subdued = style(SUBDUED, PANEL, false);
    match server {
        Some(server) if status(server) == "needs_auth" => vec![(
            6,
            "enter or space to authorize in browser".into(),
            style(WARNING, PANEL, false),
        )],
        Some(server) if error(server).is_some() => vec![
            (6, "enter to view error".into(), subdued),
            (27, "space toggle".into(), subdued),
        ],
        _ => vec![(6, "space toggle".into(), subdued)],
    }
}

fn failure(server: &Value) -> &str {
    error(server).unwrap_or("Unknown MCP connection error")
}

fn scroll_height(size: (usize, usize)) -> usize {
    (size.1 / 2)
        .saturating_sub(5)
        .max(3)
        .min(dialog::page_geometry(size).3.saturating_sub(10))
}

fn detail_text(server: &Value, total: usize) -> Vec<String> {
    let width = dialog::page_geometry((total, 0)).2;
    crate::rail::words(failure(server), width.saturating_sub(12))
}

fn detail(server: &Value, state: &Dialog, size: (usize, usize)) -> Panel {
    let (x, _, width, _) = dialog::page_geometry(size);
    let y = 0;
    let height = scroll_height(size);
    let right = width.saturating_sub(4);
    let inner = width.saturating_sub(8);
    let subdued = style(SUBDUED, PANEL, false);
    let blank = || row(width, Vec::new());
    let band = |text: &str| {
        let text = terminal::trim_cells(text, inner.saturating_sub(4));
        let pad = inner.saturating_sub(2 + terminal::cell_width(&text));
        row(
            width,
            vec![
                (4, "  ".into(), style(TEXT, BAND, false)),
                (6, text.clone(), style(TEXT, BAND, false)),
                (
                    6 + terminal::cell_width(&text),
                    " ".repeat(pad),
                    style(TEXT, BAND, false),
                ),
            ],
        )
    };
    let copy = if state.copied {
        "✓ copied"
    } else {
        "c copy details"
    };
    let mut lines = vec![
        blank(),
        row(
            width,
            vec![
                (
                    4,
                    format!("MCP server: {}", name(server)),
                    style(TEXT, PANEL, true),
                ),
                (right.saturating_sub(8), "esc back".into(), subdued),
            ],
        ),
        blank(),
        row(
            width,
            vec![(4, "✗ Failed".into(), style(ERROR, PANEL, false))],
        ),
        blank(),
        band(""),
    ];
    let text = detail_text(server, size.0);
    lines.extend((0..height).map(|at| {
        band(
            text.get(state.scroll + at)
                .map(String::as_str)
                .unwrap_or_default(),
        )
    }));
    lines.push(band(""));
    lines.push(blank());
    lines.push(row(
        width,
        vec![
            (4, "↑↓ scroll".into(), subdued),
            (
                right.saturating_sub(terminal::cell_width(copy)),
                copy.into(),
                subdued,
            ),
        ],
    ));
    lines.push(blank());
    lines.truncate(dialog::page_geometry(size).3);
    Panel {
        x,
        y,
        width,
        lines,
        cursor: None,
    }
    .paged(size)
}

pub(crate) async fn list(client: &Client, location: &Location) -> Result<Vec<Value>, String> {
    let mut value = wire::read(
        client,
        "mcp.list",
        Scope::Location(location.clone()),
        json!({"query":{}}),
    )
    .await
    .map_err(|error| error.to_string())?;
    value["data"]
        .as_array_mut()
        .map(std::mem::take)
        .ok_or_else(|| "Invalid MCP server list".to_owned())
}

pub(crate) async fn catalog(client: &Client, location: &Location) -> Result<Value, String> {
    let mut value = wire::read(
        client,
        "mcp.resource.catalog",
        Scope::Location(location.clone()),
        json!({"query":{}}),
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(value["data"].take())
}

pub(crate) async fn add_server(
    client: &Client,
    location: &Location,
    server: &str,
    config: Value,
) -> Result<(), String> {
    let request = json!({"params":{"server":server},"query":{},"payload":{"config":config}});
    timeout(
        TOGGLE_TIMEOUT,
        client.call(
            "mcp.add",
            Scope::Location(location.clone()),
            wire::encode(request),
        ),
    )
    .await
    .map_err(|_| "mcp.add timed out; check the list before adding again".to_owned())?
    .map(drop)
    .map_err(crate::actions::failure)
}

pub(crate) async fn toggle_server(
    client: &Client,
    location: &Location,
    server: &str,
    operation: &'static str,
) -> Result<(), String> {
    let request = json!({"params":{"server":server},"query":{}});
    timeout(
        TOGGLE_TIMEOUT,
        client.call(
            operation,
            Scope::Location(location.clone()),
            wire::encode(request),
        ),
    )
    .await
    .map_err(|_| format!("{operation} timed out"))?
    .map(drop)
    .map_err(crate::actions::failure)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        launch::Selection,
        session::{App, Modal},
        testing::{compare, encode, fixture},
        view,
    };

    fn servers() -> Vec<Value> {
        vec![
            json!({"name": "search", "status": {"status": "pending"}}),
            json!({"name": "browser", "status": {"status": "connected"}}),
            json!({"name": "github", "status": {"status": "needs_auth"}}),
            json!({"name": "linear", "status": {"status": "failed", "error": "spawn npx ENOENT: the linear-mcp command was not found on PATH while starting the server. Install it with npm install -g linear-mcp and restart the connection."}}),
            json!({"name": "local-db", "status": {"status": "disabled"}}),
            json!({"name": "registry", "status": {"status": "needs_client_registration", "error": "Server requires a pre-registered client ID"}}),
        ]
    }

    fn app(servers: Vec<Value>) -> App {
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
        app.mcp = servers;
        app
    }

    fn typed(text: &str) -> Vec<Key> {
        text.chars().map(Key::Char).collect()
    }

    #[test]
    fn mcp_dialog_cells_match_the_bun_oracle() {
        let open = [
            &[Key::Ctrl('x'), Key::Char('/')][..],
            &typed("MCP servers"),
            &[Key::Enter],
        ]
        .concat();
        let then = |keys: &[Key]| [&open[..], keys].concat();
        type Case<'a> = (&'a str, (usize, usize), Vec<Key>, Vec<Value>);
        let cases: Vec<Case> = vec![
            ("mcp-dialog-110x50", (110, 50), open.clone(), servers()),
            ("mcp-dialog-80x24", (80, 24), open.clone(), servers()),
            (
                "mcp-authorize-110x50",
                (110, 50),
                then(&[Key::Down]),
                servers(),
            ),
            (
                "mcp-failed-110x50",
                (110, 50),
                then(&[Key::Down, Key::Down]),
                servers(),
            ),
            (
                "mcp-error-110x50",
                (110, 50),
                then(&[Key::Down, Key::Down, Key::Enter]),
                servers(),
            ),
            (
                "mcp-error-80x24",
                (80, 24),
                then(&[Key::Down, Key::Down, Key::Enter]),
                servers(),
            ),
            (
                "mcp-error-back-110x50",
                (110, 50),
                then(&[Key::Down, Key::Down, Key::Enter, Key::Escape]),
                servers(),
            ),
            (
                "mcp-toggle-110x50",
                (110, 50),
                then(&[Key::Char(' ')]),
                servers(),
            ),
            (
                "mcp-filter-110x50",
                (110, 50),
                then(&typed("li")),
                servers(),
            ),
            ("mcp-empty-110x50", (110, 50), open.clone(), Vec::new()),
            (
                "mcp-slash-110x50",
                (110, 50),
                [&[Key::Char('i')][..], &typed("/mcps"), &[Key::Enter]].concat(),
                servers(),
            ),
        ];
        let mut failures = Vec::new();
        for (name, size, keys, servers) in cases {
            let mut app = app(servers);
            for key in keys {
                app.press(key, size);
            }
            let mut frame = view::session_frame(&app, size, "local", None, 0);
            let Modal::Mcp(state) = &app.modal else {
                failures.push(format!("{name}: the MCP dialog is not open"));
                continue;
            };
            dialog::overlay(&mut frame, panel(&app.mcp, state, size));
            let actual = encode(&frame, (0, 0, size.0, size.1));
            failures.extend(compare(name, &fixture(&format!("{name}.panel")), &actual));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn add_server_form_accepts_a_command_or_https_and_refuses_http() {
        let size = (80, 24);
        let keymap = crate::keymap::Keymap::default();
        let list = servers();
        let mut state = Dialog::default();
        key(&list, &mut state, Key::Ctrl('o'), &keymap, size);
        for letter in "docs".chars() {
            key(&list, &mut state, Key::Char(letter), &keymap, size);
        }
        key(&list, &mut state, Key::Tab, &keymap, size);
        for letter in "http://example.test".chars() {
            key(&list, &mut state, Key::Char(letter), &keymap, size);
        }
        assert!(matches!(
            key(&list, &mut state, Key::Enter, &keymap, size),
            Next::None
        ));
        assert!(state.add.is_some());
        assert_eq!(
            server_config("a", "npx \"my server\" --stdio"),
            Ok(json!({"type":"local","command":["npx","my server","--stdio"]}))
        );
        assert_eq!(
            server_config("a", "https://example.test/mcp"),
            Ok(json!({"type":"remote","url":"https://example.test/mcp"}))
        );
    }

    #[test]
    fn focused_server_lists_its_resources_and_templates_at_80x24() {
        let state = Dialog {
            catalog: Catalog::Ready(json!({
                "resources": [{"server":"browser","name":"tabs","uri":"page://tabs"}],
                "templates": [{"server":"browser","name":"tab","uriTemplate":"page://tab/{id}"}],
            })),
            ..Dialog::default()
        };
        let text = panel(&servers(), &state, (80, 24))
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        for part in ["Resources 1", "page://tabs", "Templates 1", "⌃o add server"] {
            assert!(text.contains(part), "{part} missing:\n{text}");
        }
    }

    #[test]
    fn toggle_uses_the_configured_stroke_in_the_server_list() {
        let size = (110, 50);
        let mut state = Dialog::default();
        let keymap = crate::keymap::Keymap::new(&json!({"dialog.mcp.toggle":"t"}));
        let list = servers();
        assert!(matches!(
            key(&list, &mut state, Key::Char(' '), &keymap, size),
            Next::None
        ));
        // A printable unused binding still belongs to the dialog filter.
        state = Dialog::default();
        assert!(matches!(
            key(&list, &mut state, Key::Char('t'), &keymap, size),
            Next::Toggle(server, "mcp.disconnect") if server == "browser"
        ));
    }

    #[test]
    fn toggle_follows_server_status_and_waits_for_the_pending_call() {
        let size = (110, 50);
        let mut state = Dialog::default();
        let keymap = crate::keymap::Keymap::default();
        let list = servers();
        assert!(matches!(
            key(&list, &mut state, Key::Char(' '), &keymap, size),
            Next::Toggle(server, "mcp.disconnect") if server == "browser"
        ));
        assert!(matches!(
            key(&list, &mut state, Key::Char(' '), &keymap, size),
            Next::None
        ));
        state.loading = None;
        key(&list, &mut state, Key::Down, &keymap, size);
        assert!(matches!(
            key(&list, &mut state, Key::Char(' '), &keymap, size),
            Next::Authorize(server) if server == "github"
        ));
        key(&list, &mut state, Key::Down, &keymap, size);
        assert!(matches!(
            key(&list, &mut state, Key::Char(' '), &keymap, size),
            Next::Toggle(server, "mcp.connect") if server == "linear"
        ));
        state.loading = None;
        for _ in 0..3 {
            key(&list, &mut state, Key::Down, &keymap, size);
        }
        assert!(matches!(
            key(&list, &mut state, Key::Char(' '), &keymap, size),
            Next::None
        ));
        assert!(state.loading.is_none());
    }

    #[test]
    fn error_detail_scrolls_copies_and_returns() {
        let size = (80, 24);
        let mut list = servers();
        list[3]["status"]["error"] = json!("word ".repeat(200));
        let mut state = Dialog::default();
        let keymap = crate::keymap::Keymap::default();
        key(&list, &mut state, Key::Down, &keymap, size);
        key(&list, &mut state, Key::Down, &keymap, size);
        key(&list, &mut state, Key::Enter, &keymap, size);
        assert!(state.detail.is_some());
        key(&list, &mut state, Key::End, &keymap, size);
        let last = detail_text(state.detail.as_ref().unwrap(), size.0).len() - scroll_height(size);
        assert_eq!(state.scroll, last);
        key(&list, &mut state, Key::Down, &keymap, size);
        assert_eq!(state.scroll, last);
        key(&list, &mut state, Key::PageUp, &keymap, size);
        assert_eq!(state.scroll, last - scroll_height(size));
        assert!(matches!(
            key(&list, &mut state, Key::Char('c'), &keymap, size),
            Next::Copy(text) if text.starts_with("word word")
        ));
        key(&list, &mut state, Key::Escape, &keymap, size);
        assert!(state.detail.is_none());
        assert!(matches!(
            key(&list, &mut state, Key::Escape, &keymap, size),
            Next::Close
        ));
    }
}
