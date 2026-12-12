use crate::style::{Color, ContentStyle};
use crate::{
    dialog::{
        self, INSET_RIGHT, LIST_TOP, Layout, Panel, SELECTED, SUBDUED, Select, SelectOption, TEXT,
        View, row, style,
    },
    session::App,
    terminal::{self, Key},
    wire::{self, field},
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use ycoding_client::{Client, Location, Scope};

const SUCCESS: Color = crate::chrome::SUCCESS;
const WARNING: Color = crate::chrome::WARNING;
const ERROR: Color = crate::chrome::ERROR;
const HINT: Color = rgb(143, 155, 180);

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb { r, g, b }
}

#[derive(Default)]
pub(crate) struct State {
    dialog: Option<Dialog>,
    serial: u64,
}

#[derive(Default)]
struct Dialog {
    select: Select,
    skills: Option<Vec<Value>>,
    error: Option<String>,
    scopes: Vec<(String, String)>,
    detail: Option<Detail>,
    resolving: bool,
    pending: bool,
    choice: usize,
    owner: Option<(String, String, Location)>,
}

struct Detail {
    skill: Value,
    expanded: bool,
    scroll: usize,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Op {
    session: String,
    location: Location,
    serial: u64,
    epoch: String,
    resolution: Option<[String; 2]>,
}

pub(crate) struct Outcome {
    session: String,
    skills: Result<Vec<Value>, String>,
    scopes: Vec<(String, String)>,
    serial: u64,
    epoch: String,
    resolution: Option<&'static str>,
}

pub(crate) fn open(app: &mut App) -> Option<Op> {
    open_mode(app, false)
}

pub(crate) fn open_conflict(app: &mut App) -> Option<Op> {
    open_mode(app, true)
}

fn open_mode(app: &mut App, resolving: bool) -> Option<Op> {
    let op = request(app, None)?;
    app.skills.dialog = Some(Dialog {
        resolving,
        owner: Some((op.session.clone(), op.epoch.clone(), op.location.clone())),
        ..Dialog::default()
    });
    Some(op)
}

fn request(app: &mut App, resolution: Option<[String; 2]>) -> Option<Op> {
    let session = app.id.clone()?;
    app.skills.serial = app.skills.serial.wrapping_add(1);
    Some(Op {
        session,
        location: app.location.clone(),
        serial: app.skills.serial,
        epoch: app.backend_epoch().to_owned(),
        resolution,
    })
}

fn conflict(skills: &[Value]) -> Option<[&Value; 2]> {
    for winner in skills.iter().filter(|skill| active(skill)) {
        let Some(id) = field(winner, "id") else {
            continue;
        };
        for entry in winner["conflicts"].as_array().into_iter().flatten() {
            if entry["type"] != "skill" {
                continue;
            }
            let Some(other) = field(entry, "id").filter(|other| *other != id) else {
                continue;
            };
            if let Some(loser) = skills
                .iter()
                .find(|skill| active(skill) && field(skill, "id") == Some(other))
            {
                return Some([winner, loser]);
            }
        }
    }
    None
}

pub(crate) fn reset(app: &mut App) {
    app.skills.dialog = None;
}

pub(crate) fn engaged(app: &App) -> bool {
    app.skills.dialog.is_some()
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Option<Op> {
    let state = app.skills.dialog.as_mut()?;
    if state.resolving {
        return conflict_key(app, key, size);
    }
    if matches!(key, Key::Wheel { .. } | Key::Click { .. }) {
        return None;
    }
    if let Some(detail) = state.detail.as_mut() {
        let height = scroll_height(size);
        let content = !text(&detail.skill["content"]).is_empty();
        match key {
            Key::Escape => state.detail = None,
            Key::Enter | Key::Char(' ') if content => detail.expanded = !detail.expanded,
            Key::Up => detail.scroll = detail.scroll.saturating_sub(1),
            Key::Down => detail.scroll += 1,
            Key::PageUp => detail.scroll = detail.scroll.saturating_sub(height),
            Key::PageDown => detail.scroll += height,
            Key::Home => detail.scroll = 0,
            Key::End => detail.scroll = usize::MAX,
            _ => {}
        }
        return None;
    }
    let Some(skills) = state.skills.as_ref().filter(|_| state.error.is_none()) else {
        match key {
            Key::Escape => app.skills.dialog = None,
            Key::Char('r') if state.error.is_some() => {
                return open_mode(app, false);
            }
            _ => {}
        }
        return None;
    };
    let ordered = ordered(skills);
    let options = options(&ordered, &state.scopes);
    let view = View::new(&options, &state.select.filter.text());
    let viewport = dialog::viewport(Layout::Page, size, &view);
    match state.select.bound_key(key, &app.keymap, &view, viewport) {
        dialog::Outcome::Close => app.skills.dialog = None,
        dialog::Outcome::Submit(index) => {
            state.detail = Some(Detail {
                skill: ordered[index].clone(),
                expanded: false,
                scroll: 0,
            });
        }
        dialog::Outcome::None => {}
    }
    None
}

fn conflict_key(app: &mut App, key: Key, size: (usize, usize)) -> Option<Op> {
    let owned =
        app.skills
            .dialog
            .as_ref()?
            .owner
            .as_ref()
            .is_some_and(|(session, epoch, location)| {
                app.id.as_ref() == Some(session)
                    && app.backend_epoch() == epoch
                    && &app.location == location
            });
    if !owned {
        reset(app);
        return None;
    }
    let state = app.skills.dialog.as_mut()?;
    if state.pending {
        return None;
    }
    if key == Key::Escape {
        app.skills.dialog = None;
        return None;
    }
    if !app.online || !app.fresh {
        return None;
    }
    if key == Key::Char('r') {
        return open_mode(app, true);
    }
    let pair = conflict(state.skills.as_deref().filter(|_| state.error.is_none())?)?;
    let index = match key {
        Key::Up | Key::Left => {
            state.choice = 0;
            return None;
        }
        Key::Down | Key::Right => {
            state.choice = 1;
            return None;
        }
        Key::Enter => state.choice,
        Key::Click { row, col } => {
            let panel = conflict_panel(state, size);
            if col < panel.x || col >= panel.x + panel.width {
                return None;
            }
            match row.checked_sub(panel.y)? {
                4 | 5 => 0,
                6 | 7 => 1,
                _ => return None,
            }
        }
        _ => return None,
    };
    let selected = [
        field(pair[index], "id")?.to_owned(),
        field(pair[1 - index], "id")?.to_owned(),
    ];
    state.pending = true;
    request(app, Some(selected))
}

fn conflicted(skill: &Value) -> bool {
    skill["conflicts"]
        .as_array()
        .is_some_and(|items| !items.is_empty())
}

fn active(skill: &Value) -> bool {
    skill["state"] == "active"
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn ordered(skills: &[Value]) -> Vec<Value> {
    let rank = |skill: &Value| match (active(skill), conflicted(skill)) {
        (true, false) => 0,
        (true, true) => 1,
        _ => 2,
    };
    let mut list = skills.to_vec();
    list.sort_by_key(rank);
    list
}

fn options(skills: &[Value], scopes: &[(String, String)]) -> Vec<SelectOption> {
    skills
        .iter()
        .map(|skill| {
            let count = skill["conflicts"].as_array().map_or(0, Vec::len);
            let id = text(&skill["id"]);
            SelectOption {
                title: text(&skill["name"]).into(),
                description: if count > 0 {
                    Some(format!("{} sources", count + 1))
                } else {
                    scopes
                        .iter()
                        .find(|(item, _)| item == id)
                        .map(|(_, scope)| scope.clone())
                },
                category: if count > 0 {
                    "Conflict"
                } else if active(skill) {
                    "Active"
                } else {
                    "Available"
                }
                .into(),
                keywords: id.into(),
                footer: String::new(),
                current: false,
            }
        })
        .collect()
}

fn scroll_height(size: (usize, usize)) -> usize {
    (size.1 / 2)
        .saturating_sub(5)
        .max(3)
        .min(dialog::page_geometry(size).3.saturating_sub(4))
}

pub(crate) async fn perform(client: &Client, op: Op) -> Outcome {
    let mut resolution = None;
    if let Some(pair) = &op.resolution {
        let result = compio::time::timeout(
            wire::READ_TIMEOUT,
            client.call(
                "session.resolveSkillConflict",
                Scope::Session(op.session.clone()),
                wire::encode(resolution_request(&op.session, pair)),
            ),
        )
        .await;
        resolution = match result {
            Ok(Ok(value))
                if wire::decode(value.clone()).is_ok_and(|result| {
                    result["data"]
                        .as_object()
                        .is_some_and(|body| body.is_empty())
                }) =>
            {
                Some("Skill conflict resolved")
            }
            Ok(Err(ycoding_client::Error::Server { type_name, .. }))
                if type_name == "ycoding.v5.SkillConflictNotFoundError" =>
            {
                Some("Skill conflict was already resolved")
            }
            _ => {
                return Outcome {
                    session: op.session,
                    serial: op.serial,
                    epoch: op.epoch,
                    skills: Err(
                        "Could not confirm resolution. Press r to refresh before trying again."
                            .into(),
                    ),
                    scopes: Vec::new(),
                    resolution: None,
                };
            }
        };
    }
    let skills = wire::read(
        client,
        "session.skills",
        Scope::Session(op.session.clone()),
        json!({"params":{"sessionID":op.session}}),
    );
    let inventory = wire::read(
        client,
        "skill.list",
        Scope::Location(op.location),
        json!({"query":{}}),
    );
    let (skills, inventory) = futures_util::join!(skills, inventory);
    let directory = crate::settings::Settings::path_from(|name| std::env::var_os(name))
        .and_then(|file| file.parent().map(Path::to_path_buf));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    Outcome {
        session: op.session,
        serial: op.serial,
        epoch: op.epoch,
        resolution,
        skills: skills
            .map_err(|error| error.to_string())
            .and_then(|mut value| {
                value["data"]
                    .as_array_mut()
                    .map(std::mem::take)
                    .ok_or_else(|| "Invalid session skills".to_owned())
            }),
        scopes: inventory
            .map(|value| scopes(&value, home.as_deref(), directory.as_deref()))
            .unwrap_or_default(),
    }
}

fn resolution_request(session: &str, [winner, loser]: &[String; 2]) -> Value {
    json!({"params":{"sessionID":session},"payload":{"winner":winner,"loser":loser}})
}

fn scopes(value: &Value, home: Option<&Path>, config: Option<&Path>) -> Vec<(String, String)> {
    let project = field(&value["location"]["project"], "directory").map(Path::new);
    let global = home
        .into_iter()
        .flat_map(|home| [home.join(".agents/skills"), home.join(".claude/skills")])
        .chain(config.map(|config| config.join("skills")))
        .collect::<Vec<_>>();
    value["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|skill| {
            let location = Path::new(field(skill, "location")?);
            let scope = if project.is_some_and(|project| location.starts_with(project)) {
                "project"
            } else if global.iter().any(|root| location.starts_with(root)) {
                "global"
            } else {
                return None;
            };
            Some((field(skill, "id")?.to_owned(), scope.to_owned()))
        })
        .collect()
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) {
    if app.id.as_ref() != Some(&outcome.session)
        || app.skills.serial != outcome.serial
        || app.backend_epoch() != outcome.epoch
    {
        return;
    }
    let Some(state) = app.skills.dialog.as_mut() else {
        return;
    };
    state.pending = false;
    if outcome.resolution.is_some() {
        state.resolving = false;
    }
    match outcome.skills {
        Ok(skills) => {
            state.skills = Some(skills);
            state.error = None;
        }
        Err(error) => {
            state.skills = Some(Vec::new());
            state.error = Some(error);
        }
    }
    state.scopes = outcome.scopes;
    if let Some(message) = outcome.resolution {
        crate::actions::toast(app, crate::actions::Variant::Info, None, message, 3000);
    }
}

/// Settles the open dialog's read with `skills`, as the runtime's reply would.
#[cfg(test)]
pub(crate) fn settle(app: &mut App, skills: Vec<Value>, scopes: Vec<(String, String)>) {
    let outcome = Outcome {
        session: app.id.clone().unwrap_or_default(),
        skills: Ok(skills),
        scopes,
        serial: app.skills.serial,
        epoch: app.backend_epoch().to_owned(),
        resolution: None,
    };
    apply(app, outcome);
}

pub(crate) fn dialog_open(app: &App) -> bool {
    app.skills.dialog.is_some()
}

pub(crate) fn panel_for(app: &App, size: (usize, usize)) -> Option<Panel> {
    app.skills.dialog.as_ref().map(|state| panel(state, size))
}

fn panel(state: &Dialog, size: (usize, usize)) -> Panel {
    if state.resolving {
        return conflict_panel(state, size);
    }
    if let Some(detail) = &state.detail {
        return details(detail, size);
    }
    let blank = |width| row(width, Vec::new());
    let subdued = style(SUBDUED, dialog::PANEL, false);
    let skills = match (&state.skills, &state.error) {
        (Some(skills), None) => skills,
        (_, error) => {
            let lines = match error {
                Some(error) => vec![
                    (
                        "Could not load session skills".to_owned(),
                        style(ERROR, dialog::PANEL, true),
                    ),
                    (error.clone(), subdued),
                    ("Press r to retry.".to_owned(), subdued),
                ],
                None => vec![("Loading session skills…".to_owned(), subdued)],
            };
            return locked("Session skills", lines, size);
        }
    };
    let ordered = ordered(skills);
    let options = options(&ordered, &state.scopes);
    let view = View::new(&options, &state.select.filter.text());
    let mut panel = dialog::select_panel(
        "Session skills",
        &state.select,
        &options,
        &view,
        size,
        Layout::Page,
    );
    let width = panel.width;
    let hint = row(
        width,
        vec![(6, "space toggle".into(), style(HINT, dialog::PANEL, false))],
    );
    if view.order.is_empty() {
        let message = if skills.is_empty() {
            "No loaded skills in this session"
        } else {
            "No skills found"
        };
        panel.lines.truncate(LIST_TOP);
        panel.lines.extend([
            blank(width),
            row(width, vec![(4, message.into(), subdued)]),
            blank(width),
            hint,
            blank(width),
            blank(width),
        ]);
        panel.lines.truncate(dialog::page_geometry(size).3);
        return panel.paged(size);
    }
    let viewport = dialog::viewport(Layout::Page, size, &view);
    let pane = dialog::pane(width);
    let list = pane.unwrap_or(width);
    let rows = layout(&view, &options);
    for offset in 0..viewport {
        let Some(Some(at)) = rows.get(state.select.offset + offset) else {
            continue;
        };
        let index = view.order[*at];
        if let Some(line) = panel.lines.get_mut(LIST_TOP + offset) {
            *line = option_row(
                list,
                &ordered[index],
                &options[index],
                *at == state.select.selected,
            );
        }
    }
    panel.lines.push(hint);
    panel.lines.extend([blank(width), blank(width)]);
    panel.lines.truncate(dialog::page_geometry(size).3);
    let mut panel = panel.paged(size);
    if let (Some(left), Some(&index)) = (pane, view.order.get(state.select.selected)) {
        let room = width.saturating_sub(left + 6 + INSET_RIGHT).max(1);
        let rows = detail_rows(&ordered[index], &options[index], room);
        dialog::detail_pane(&mut panel, left, LIST_TOP, rows);
    }
    panel
}

/// The detail pane beside the skill list: the focused skill's state, source, activation,
/// conflicts and the start of its content.
fn detail_rows(skill: &Value, option: &SelectOption, room: usize) -> Vec<dialog::PaneRow> {
    let label = style(crate::chrome::LABEL, dialog::PANEL, false);
    let plain = |text: String| (14, text, style(TEXT, dialog::PANEL, false));
    let (state, ink) = if conflicted(skill) {
        ("! Needs choice".to_owned(), WARNING)
    } else if active(skill) {
        ("✓ Active".to_owned(), SUCCESS)
    } else {
        match skill["inactiveReason"].as_str() {
            Some(reason) => (format!("○ Inactive · {reason}"), SUBDUED),
            None => ("○ Inactive".to_owned(), SUBDUED),
        }
    };
    let mut rows = vec![
        vec![(
            0,
            terminal::safe(text(&skill["name"])),
            style(TEXT, dialog::PANEL, true),
        )],
        Vec::new(),
        vec![
            (0, "Status".into(), label),
            (14, state, style(ink, dialog::PANEL, false)),
        ],
    ];
    if let Some(source) = &option.description {
        rows.push(vec![
            (0, "Source".into(), label),
            plain(terminal::safe(source)),
        ]);
    }
    if let Some(by) = skill["activatedBy"].as_str() {
        rows.push(vec![
            (0, "Activated".into(), label),
            plain(format!("by {by}")),
        ]);
    }
    let conflicts = skill["conflicts"].as_array().cloned().unwrap_or_default();
    if !conflicts.is_empty() {
        rows.push(Vec::new());
        rows.push(vec![(0, "Conflicts".into(), label)]);
        rows.extend(conflicts.iter().map(|conflict| {
            vec![(
                0,
                format!(
                    "{} {}",
                    text(&conflict["type"]),
                    terminal::safe(text(&conflict["id"]))
                ),
                style(WARNING, dialog::PANEL, false),
            )]
        }));
    }
    let content = text(&skill["content"]);
    if !content.is_empty() {
        rows.push(Vec::new());
        rows.push(vec![(0, "Content".into(), label)]);
        rows.extend(
            content
                .lines()
                .flat_map(|line| crate::rail::words(&terminal::safe(line), room))
                .take(12)
                .map(|line| vec![(0, line, style(SUBDUED, dialog::PANEL, false))]),
        );
    }
    rows.push(Vec::new());
    rows.push(vec![
        (0, "enter".into(), style(TEXT, dialog::PANEL, true)),
        (6, "details".into(), style(SUBDUED, dialog::PANEL, false)),
    ]);
    rows
}

fn layout(view: &View, options: &[SelectOption]) -> Vec<Option<usize>> {
    let mut rows = Vec::new();
    let mut last: Option<&str> = None;
    for (at, &index) in view.order.iter().enumerate() {
        let category = options[index].category.as_str();
        if last != Some(category) {
            if !category.is_empty() {
                rows.extend([None, None, None]);
            }
            last = Some(category);
        }
        rows.push(Some(at));
    }
    rows
}

fn option_row(
    width: usize,
    skill: &Value,
    option: &SelectOption,
    selected: bool,
) -> crate::terminal::Line {
    let bg = if selected { SELECTED } else { dialog::PANEL };
    let conflict = conflicted(skill);
    let (glyph, glyph_fg) = if conflict {
        ("!", ERROR)
    } else if active(skill) {
        ("✓", SUCCESS)
    } else {
        ("○", SUBDUED)
    };
    let title_fg = if conflict {
        WARNING
    } else if !active(skill) {
        SUBDUED
    } else if selected {
        dialog::INFO
    } else {
        TEXT
    };
    let (footer, footer_fg) = if conflict {
        ("Needs choice", WARNING)
    } else if active(skill) {
        ("Active", dialog::INFO)
    } else {
        ("Inactive", SUBDUED)
    };
    let title = dialog::truncate(&option.title, 61);
    let right = width.saturating_sub(1 + INSET_RIGHT);
    let footer_at = right.saturating_sub(terminal::cell_width(footer));
    let mut cells: Vec<(usize, String, ContentStyle)> = vec![
        (3, glyph.into(), style(glyph_fg, bg, false)),
        (6, title.clone(), style(title_fg, bg, selected)),
    ];
    if let Some(description) = &option.description {
        let start = 6 + terminal::cell_width(&title);
        cells.push((
            start,
            terminal::trim_cells(&format!(" {description}"), footer_at.saturating_sub(start)),
            style(SUBDUED, bg, selected),
        ));
    }
    cells.push((footer_at, footer.into(), style(footer_fg, bg, false)));
    let mut line = row(width, cells);
    if selected {
        for (span, _) in &mut line.spans {
            span.background_color = Some(SELECTED);
        }
    }
    line
}

fn conflict_panel(state: &Dialog, size: (usize, usize)) -> Panel {
    let title = "Choose a skill to keep";
    let quiet = style(SUBDUED, dialog::PANEL, false);
    if state.pending {
        return locked(
            title,
            vec![("Resolving skill conflict…".into(), quiet)],
            size,
        );
    }
    if let Some(error) = &state.error {
        return locked(
            title,
            vec![(error.clone(), style(ERROR, dialog::PANEL, false))],
            size,
        );
    }
    let Some(skills) = &state.skills else {
        return locked(title, vec![("Loading session skills…".into(), quiet)], size);
    };
    let Some(pair) = conflict(skills) else {
        return locked(
            title,
            vec![("No active skill conflict".into(), quiet)],
            size,
        );
    };
    let mut panel = locked(title, Vec::new(), size);
    let width = panel.width;
    panel.lines.truncate(4);
    for (index, skill) in pair.into_iter().enumerate() {
        let selected = index == state.choice;
        let (fg, bg) = if selected {
            (dialog::INFO, SELECTED)
        } else {
            (TEXT, dialog::PANEL)
        };
        let label = format!(
            "   {} {}",
            if selected { "›" } else { " " },
            terminal::safe(text(&skill["name"]))
        );
        let id = format!("     {}", terminal::safe(text(&skill["id"])));
        for text in [label, id] {
            panel.lines.push(row(
                width,
                vec![(0, format!("{text:<width$}"), style(fg, bg, false))],
            ));
        }
    }
    panel.lines.truncate(dialog::page_geometry(size).3);
    panel.paged(size)
}

fn locked(title: &str, body: Vec<(String, ContentStyle)>, size: (usize, usize)) -> Panel {
    let (x, _, width, _) = dialog::page_geometry(size);
    let y = 0;
    let blank = || row(width, Vec::new());
    let mut lines = vec![blank(), blank(), heading(title, width), blank()];
    for (text, style) in body {
        for line in terminal::wrap(&text, width.saturating_sub(8)) {
            lines.push(row(width, vec![(4, line, style)]));
        }
    }
    lines.extend([blank(), blank()]);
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

fn heading(title: &str, width: usize) -> crate::terminal::Line {
    let content = width.saturating_sub(1);
    row(
        width,
        vec![
            (3, title.to_owned(), style(TEXT, dialog::PANEL, true)),
            (
                content.saturating_sub(INSET_RIGHT + 3),
                "esc".into(),
                style(SUBDUED, dialog::PANEL, false),
            ),
        ],
    )
}

fn details(detail: &Detail, size: (usize, usize)) -> Panel {
    let (x, _, width, _) = dialog::page_geometry(size);
    let y = 0;
    let skill = &detail.skill;
    let inner = width.saturating_sub(8);
    let subdued = style(SUBDUED, dialog::PANEL, false);
    let plain = style(TEXT, dialog::PANEL, false);
    let label = if active(skill) {
        if conflicted(skill) {
            "ACTIVE - CONFLICT"
        } else {
            "ACTIVE"
        }
    } else if skill["inactiveReason"] == "compacted" {
        "INACTIVE - COMPACTED"
    } else {
        "INACTIVE - AGENT SWITCH"
    };
    let boundary = skill["inactiveReason"]
        .as_str()
        .map_or("current".to_owned(), |reason| reason.replacen('_', " ", 1));
    let declarations = format!(
        "{{\"skills\":{},\"instructions\":{}}}",
        serde_json::to_string(&skill["declarations"]["skills"]).unwrap_or_default(),
        serde_json::to_string(&skill["declarations"]["instructions"]).unwrap_or_default(),
    );
    let mut body = vec![
        (label.to_owned(), plain),
        (format!("Source: {}", text(&skill["activatedBy"])), subdued),
        (
            format!("Message: {}", text(&skill["activationMessageID"])),
            subdued,
        ),
        ("Scope: Session".to_owned(), subdued),
        (format!("Latest boundary: {boundary}"), subdued),
    ];
    if conflicted(skill) {
        body.push(("Conflicts".to_owned(), subdued));
        body.extend(
            skill["conflicts"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| {
                    (
                        format!("  {}: {}", text(&item["type"]), text(&item["name"])),
                        subdued,
                    )
                }),
        );
    }
    body.push((format!("Declarations: {declarations}"), subdued));
    let content = text(&skill["content"]);
    if !content.is_empty() {
        body.push((String::new(), subdued));
        body.push((
            if detail.expanded {
                "- Skill content"
            } else {
                "+ Skill content"
            }
            .to_owned(),
            subdued,
        ));
        if detail.expanded {
            body.push((content.to_owned(), plain));
        }
    }
    let wrapped = body
        .into_iter()
        .flat_map(|(text, style)| {
            terminal::wrap(&text, inner)
                .into_iter()
                .map(move |line| (line, style))
        })
        .collect::<Vec<_>>();
    let height = scroll_height(size);
    let start = detail.scroll.min(wrapped.len().saturating_sub(height));
    let blank = || row(width, Vec::new());
    let mut lines = vec![
        blank(),
        blank(),
        heading(&format!("Session skill: {}", text(&skill["name"])), width),
        blank(),
    ];
    lines.extend((0..height).map(|at| {
        wrapped.get(start + at).map_or_else(blank, |(text, style)| {
            row(width, vec![(4, text.clone(), *style)])
        })
    }));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browse::{palette, sample};

    fn skills() -> Vec<Value> {
        vec![
            json!({"id": "review", "name": "review", "activatedBy": "tool", "activationMessageID": "msg_assistant_1",
                "content": "Review the change.", "conflicts": [], "declarations": {"skills": [], "instructions": []}, "state": "active"}),
            json!({"id": "deploy", "name": "deploy", "activatedBy": "reference", "activationMessageID": "msg_user_2",
                "content": "Deploy.", "conflicts": [{"type": "instruction", "id": "deploy", "name": "deploy"}],
                "declarations": {"skills": [], "instructions": []}, "state": "active"}),
            json!({"id": "notes", "name": "notes", "activatedBy": "tool", "activationMessageID": "msg_assistant_0",
                "content": "", "conflicts": [], "declarations": {"skills": [], "instructions": []},
                "state": "inactive", "inactiveReason": "compacted"}),
        ]
    }

    fn opened(list: Vec<Value>, size: (usize, usize)) -> App {
        let mut app = sample();
        palette(&mut app, "Session skills", size);
        assert!(engaged(&app));
        apply(
            &mut app,
            Outcome {
                session: "ses_palette_keyboard".into(),
                skills: Ok(list),
                scopes: Vec::new(),
                serial: 1,
                epoch: String::new(),
                resolution: None,
            },
        );
        app
    }

    fn render(app: &App, name: &str, size: (usize, usize)) -> Option<String> {
        use crate::testing::{compare, encode, fixture};
        let mut frame = crate::view::session_frame(app, size, "local", None, 0);
        if let Some(panel) = panel_for(app, size) {
            dialog::overlay(&mut frame, panel);
        }
        let label = format!("commands-{name}-{}x{}", size.0, size.1);
        compare(
            &label,
            &fixture(&format!("{label}.panel")),
            &encode(&frame, (0, 0, size.0, size.1)),
        )
    }

    #[test]
    fn session_skills_dialog_matches_the_bun_oracle() {
        let mut failures = Vec::new();
        for size in [(110, 50), (80, 24)] {
            failures.extend(render(&opened(skills(), size), "skills", size));
        }
        let size = (110, 50);
        failures.extend(render(&opened(Vec::new(), size), "skills-empty", size));
        let mut app = opened(skills(), size);
        app.press(Key::Down, size);
        failures.extend(render(&app, "skills-down", size));
        let mut app = opened(skills(), size);
        for letter in "dep".chars() {
            app.press(Key::Char(letter), size);
        }
        failures.extend(render(&app, "skills-filter", size));
        let mut app = opened(skills(), size);
        app.press(Key::Enter, size);
        failures.extend(render(&app, "skills-detail", size));
        app.press(Key::Enter, size);
        failures.extend(render(&app, "skills-detail-open", size));
        app.press(Key::Escape, size);
        assert!(engaged(&app));
        app.press(Key::Escape, size);
        assert!(!engaged(&app));
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn load_failures_offer_a_retry() {
        let size = (110, 50);
        let mut app = sample();
        palette(&mut app, "Session skills", size);
        apply(
            &mut app,
            Outcome {
                session: "ses_palette_keyboard".into(),
                skills: Err("session.skills was not available".into()),
                scopes: Vec::new(),
                serial: 1,
                epoch: String::new(),
                resolution: None,
            },
        );
        let mut frame = crate::terminal::Frame {
            width: size.0,
            lines: (0..size.1)
                .map(|_| crate::terminal::Line::new("", crate::terminal::Ink::Normal))
                .collect(),
            cursor: None,
        };
        if let Some(panel) = panel_for(&app, size) {
            dialog::overlay(&mut frame, panel);
        }
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("Could not load session skills"))
        );
        assert_eq!(
            key(&mut app, Key::Char('r'), size),
            Some(Op {
                session: "ses_palette_keyboard".into(),
                location: app.location.clone(),
                serial: 2,
                epoch: String::new(),
                resolution: None,
            })
        );
    }

    fn conflicting_skills() -> Vec<Value> {
        let mut list = skills();
        list[0]["conflicts"] = json!([
            {"type":"instruction","id":"local"},
            {"type":"skill","id":"notes"},
            {"type":"skill","id":"deploy"}
        ]);
        list
    }

    fn settle_fixture(app: &mut App, serial: u64, skills: Result<Vec<Value>, String>) {
        apply(
            app,
            Outcome {
                session: "ses_palette_keyboard".into(),
                skills,
                scopes: Vec::new(),
                serial,
                epoch: String::new(),
                resolution: None,
            },
        );
    }

    #[test]
    fn named_skill_conflict_chooser_dispatches_only_the_selected_active_pair() {
        let mut app = sample();
        let size = (80, 24);
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('i'), size);
        assert!(engaged(&app));
        settle_fixture(&mut app, 1, Ok(conflicting_skills()));
        let frame = crate::view::frame(&app, size);
        assert!(
            frame
                .lines
                .iter()
                .any(|row| row.text.contains("Choose a skill to keep"))
        );
        assert!(key(&mut app, Key::Down, size).is_none());
        let select = key(&mut app, Key::Enter, size).unwrap();
        let pair = select.resolution.unwrap();
        assert_eq!(pair, ["deploy", "review"]);
        assert_eq!(
            resolution_request(&select.session, &pair),
            json!({"params":{"sessionID":"ses_palette_keyboard"},"payload":{"winner":"deploy","loser":"review"}})
        );
        assert!(key(&mut app, Key::Enter, size).is_none());
        settle_fixture(&mut app, 1, Ok(conflicting_skills()));
        assert!(key(&mut app, Key::Enter, size).is_none());
        settle_fixture(
            &mut app,
            2,
            Err("Could not confirm resolution. Press r to refresh.".into()),
        );
        assert!(key(&mut app, Key::Enter, size).is_none());
        assert!(
            key(&mut app, Key::Char('r'), size)
                .unwrap()
                .resolution
                .is_none()
        );
    }

    #[test]
    fn skill_conflict_cancellation_and_changed_owner_cannot_dispatch() {
        let size = (110, 50);
        let mut app = sample();
        open_conflict(&mut app);
        settle_fixture(&mut app, 1, Ok(skills()));
        assert!(key(&mut app, Key::Enter, size).is_none());
        assert!(key(&mut app, Key::Escape, size).is_none());
        assert!(!engaged(&app));

        open_conflict(&mut app);
        settle_fixture(&mut app, 2, Ok(conflicting_skills()));
        app.id = Some("ses_other".into());
        assert!(key(&mut app, Key::Enter, size).is_none());
        assert!(!engaged(&app));
    }

    #[test]
    fn scopes_follow_project_and_global_skill_roots() {
        let value = json!({
            "location": {"project": {"directory": "/work/app"}},
            "data": [
                {"id": "a", "location": "/work/app/.ycoding/skills/a/SKILL.md"},
                {"id": "b", "location": "/home/me/.agents/skills/b/SKILL.md"},
                {"id": "c", "location": "/cfg/ycoding/skills/c/SKILL.md"},
                {"id": "d", "location": "/elsewhere/d/SKILL.md"},
            ],
        });
        assert_eq!(
            scopes(
                &value,
                Some(Path::new("/home/me")),
                Some(Path::new("/cfg/ycoding"))
            ),
            [
                ("a".to_owned(), "project".to_owned()),
                ("b".to_owned(), "global".to_owned()),
                ("c".to_owned(), "global".to_owned()),
            ]
        );
    }
}
