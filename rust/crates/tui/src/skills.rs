use crate::{
    dialog::{
        self, FOCUSED, FOCUSED_TEXT, INSET_RIGHT, LIST_TOP, Layout, Panel, SUBDUED, Select,
        SelectOption, TEXT, View, row, style,
    },
    session::App,
    terminal::{self, Frame, Key},
    wire::{self, field},
};
use crossterm::style::{Color, ContentStyle};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use ycoding_client::{Client, Location, Scope};

const SUCCESS: Color = rgb(103, 215, 164);
const WARNING: Color = rgb(240, 190, 98);
const ERROR: Color = rgb(239, 125, 132);
const HINT: Color = rgb(93, 102, 115);

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb { r, g, b }
}

#[derive(Default)]
pub(crate) struct State {
    dialog: Option<Dialog>,
}

#[derive(Default)]
struct Dialog {
    select: Select,
    skills: Option<Vec<Value>>,
    error: Option<String>,
    scopes: Vec<(String, String)>,
    detail: Option<Detail>,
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
}

pub(crate) struct Outcome {
    session: String,
    skills: Result<Vec<Value>, String>,
    scopes: Vec<(String, String)>,
}

pub(crate) fn open(app: &mut App) -> Option<Op> {
    let session = app.id.clone()?;
    app.skills.dialog = Some(Dialog::default());
    Some(Op {
        session,
        location: app.location.clone(),
    })
}

pub(crate) fn engaged(app: &App) -> bool {
    app.skills.dialog.is_some()
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Option<Op> {
    let state = app.skills.dialog.as_mut()?;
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
                *state = Dialog::default();
                return Some(Op {
                    session: app.id.clone()?,
                    location: app.location.clone(),
                });
            }
            _ => {}
        }
        return None;
    };
    let ordered = ordered(skills);
    let options = options(&ordered, &state.scopes);
    let view = View::new(&options, &state.select.filter.text(), &[]);
    let viewport = dialog::viewport(Layout::Dialog, size, &view);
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
                status: false,
                current: false,
            }
        })
        .collect()
}

fn scroll_height(size: (usize, usize)) -> usize {
    (size.1 / 2).saturating_sub(5).max(3)
}

pub(crate) async fn perform(client: &Client, op: Op) -> Outcome {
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
    let (skills, inventory) = tokio::join!(skills, inventory);
    let directory = crate::settings::Settings::path_from(|name| std::env::var_os(name))
        .and_then(|file| file.parent().map(Path::to_path_buf));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    Outcome {
        session: op.session,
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
    if app.id.as_ref() != Some(&outcome.session) {
        return;
    }
    let Some(state) = app.skills.dialog.as_mut() else {
        return;
    };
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
}

pub(crate) fn overlay(app: &App, frame: &mut Frame, size: (usize, usize)) {
    let Some(state) = &app.skills.dialog else {
        return;
    };
    dialog::overlay(frame, panel(state, size));
}

fn panel(state: &Dialog, size: (usize, usize)) -> Panel {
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
    let view = View::new(&options, &state.select.filter.text(), &[]);
    let mut panel = dialog::select_panel(
        "Session skills",
        &state.select,
        &options,
        &view,
        size,
        Layout::Dialog,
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
        panel.lines.truncate(size.1.saturating_sub(panel.y));
        return panel;
    }
    let viewport = dialog::viewport(Layout::Dialog, size, &view);
    let rows = layout(&view, &options);
    for offset in 0..viewport {
        let Some(Some(at)) = rows.get(state.select.offset + offset) else {
            continue;
        };
        let index = view.order[*at];
        if let Some(line) = panel.lines.get_mut(LIST_TOP + offset) {
            *line = option_row(
                width,
                &ordered[index],
                &options[index],
                *at == state.select.selected,
            );
        }
    }
    panel.lines.push(hint);
    panel.lines.extend([blank(width), blank(width)]);
    panel.lines.truncate(size.1.saturating_sub(panel.y));
    panel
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
    let bg = if selected { FOCUSED } else { dialog::PANEL };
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
        FOCUSED_TEXT
    } else {
        TEXT
    };
    let (footer, footer_fg) = if conflict {
        ("Needs choice", WARNING)
    } else if active(skill) {
        ("Active", FOCUSED_TEXT)
    } else {
        ("Inactive", SUBDUED)
    };
    let title = dialog::truncate(&option.title, 61);
    let right = width.saturating_sub(1 + INSET_RIGHT);
    let footer_at = right.saturating_sub(terminal::cell_width(footer));
    let mut cells: Vec<(usize, String, ContentStyle)> = vec![
        (
            3,
            glyph.into(),
            style(if selected { FOCUSED_TEXT } else { glyph_fg }, bg, false),
        ),
        (6, title.clone(), style(title_fg, bg, selected)),
    ];
    if let Some(description) = &option.description {
        let start = 6 + terminal::cell_width(&title);
        cells.push((
            start,
            terminal::trim_cells(&format!(" {description}"), footer_at.saturating_sub(start)),
            style(if selected { FOCUSED_TEXT } else { SUBDUED }, bg, selected),
        ));
    }
    cells.push((footer_at, footer.into(), style(footer_fg, bg, false)));
    let mut line = row(width, cells);
    if selected {
        for (span, _) in &mut line.spans {
            span.background_color = Some(FOCUSED);
        }
    }
    line
}

fn locked(title: &str, body: Vec<(String, ContentStyle)>, size: (usize, usize)) -> Panel {
    let (x, _, width, _) = dialog::palette_geometry(size);
    let y = (size.1 as f64 / 4.0).round() as usize;
    let blank = || row(width, Vec::new());
    let mut lines = vec![blank(), blank(), heading(title, width), blank()];
    for (text, style) in body {
        for line in terminal::wrap(&text, width.saturating_sub(8)) {
            lines.push(row(width, vec![(4, line, style)]));
        }
    }
    lines.extend([blank(), blank()]);
    lines.truncate(size.1.saturating_sub(y));
    Panel {
        x,
        y,
        width,
        lines,
        cursor: None,
    }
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
    let (x, _, width, _) = dialog::palette_geometry(size);
    let y = (size.1 as f64 / 4.0).round() as usize;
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
    lines.truncate(size.1.saturating_sub(y));
    Panel {
        x,
        y,
        width,
        lines,
        cursor: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browse::{check, palette, sample};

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
            },
        );
        app
    }

    fn render(app: &App, name: &str, size: (usize, usize)) -> Option<String> {
        check(name, app, size)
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
            },
        );
        let mut frame = Frame {
            width: size.0,
            lines: (0..size.1)
                .map(|_| crate::terminal::Line::new("", crate::terminal::Ink::Normal))
                .collect(),
            cursor: None,
        };
        overlay(&app, &mut frame, size);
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
            })
        );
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
