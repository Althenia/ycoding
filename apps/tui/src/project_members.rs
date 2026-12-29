use crate::{
    chrome::ACTIVE,
    composer::column,
    confirm::Confirm,
    dialog::{PANEL, style},
    project_form::{Edit, Form, Row, Style, truncate_left},
    projects::{
        BORDER, Canvas, Choice, Confirmation, ERROR, INFO, Project, QUIET, SELECTED, SELECTED_TEXT,
        TEXT, Target, Write, age_label, middle, picker_rows, recent_directories, truncate,
        updated_label, wrap,
    },
    terminal::Key,
};
use std::cell::Cell;
use unicode_width::UnicodeWidthStr;

const ROLE_CELLS: usize = 17;
const OPEN_CELLS: usize = 9;
const ROSTER_FULL_WIDTH: usize = 69;
const TITLE_MIN_CELLS: usize = 16;
const AGE_CELLS: usize = 8;
const ROLE_WIDTH: usize = 6;
const STATE_CELLS: usize = 9;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Members,
    Add,
    New,
}

pub(crate) enum Outcome {
    None,
    Back,
    Open(String),
    Write(Write),
    Confirm(Confirm, Confirmation),
}

pub(crate) struct Pane {
    pub index: usize,
    pub mode: Mode,
    pub search: String,
    pub directory: String,
    pub title: String,
    pub form: Form,
    pub failure: Option<String>,
    page_size: Cell<usize>,
}

pub(crate) struct View<'a> {
    pub project: &'a Project,
    pub choices: &'a [Choice],
    pub current: Option<&'a str>,
    pub busy: bool,
}

const INLINE_ACTIONS: [(char, &str, &str); 5] = [
    ('a', "a", "add"),
    ('n', "n", "new session"),
    ('x', "x", "remove"),
    ('D', "D", "delete"),
    ('s', "s", "settings"),
];

pub(crate) fn inline_action_key(row: &str, column: usize) -> Option<Key> {
    INLINE_ACTIONS.iter().find_map(|(key, shown, action)| {
        let label = format!("{shown} {action}");
        let offset = row.find(&label)?;
        let start = crate::terminal::cell_width(&row[..offset]);
        (start..start + label.width())
            .contains(&column)
            .then_some(Key::Char(*key))
    })
}

impl Pane {
    pub fn new(project: &Project, current: Option<&str>, mode: Mode) -> Self {
        let index = project
            .roster()
            .position(|(_, member)| Some(member.session.as_str()) == current)
            .unwrap_or(0);
        Self {
            index,
            mode,
            search: String::new(),
            directory: String::new(),
            title: String::new(),
            form: Form::default(),
            failure: None,
            page_size: Cell::new(1),
        }
    }

    pub fn rows(&self, view: &View) -> Vec<Row> {
        match self.mode {
            Mode::Members => Vec::new(),
            Mode::Add => {
                let mut rows = vec![Row::info(
                    "attach:help",
                    "Attach without restarting · any directory",
                )];
                rows.extend(picker_rows(view.choices, &self.search, true, None));
                rows.push(Row::item("cancel", "Cancel").shortcut("esc", true));
                rows
            }
            Mode::New => {
                let mut directory = Row::item("directory", "Directory")
                    .edit(self.directory.clone())
                    .value(if self.directory.is_empty() {
                        "Enter to edit a path".into()
                    } else {
                        self.directory.clone()
                    });
                directory.disabled = false;
                vec![
                    directory,
                    Row::info("directory:help", "Enter to edit · ←/→ recent directories"),
                    Row::info("directory:any", "Absolute path or ~/…, Git or not"),
                    Row::item("title", "Title").edit(self.title.clone()).value(
                        if self.title.is_empty() {
                            "optional".into()
                        } else {
                            self.title.clone()
                        },
                    ),
                    Row::item("create", "Create Session").shortcut("c", !view.busy),
                    Row::item("cancel", "Cancel").shortcut("esc", true),
                ]
            }
        }
    }

    fn members(project: &Project) -> Vec<&crate::projects::Member> {
        project.roster().map(|(_, member)| member).collect()
    }

    fn current<'a>(&self, project: &'a Project) -> &'a crate::projects::Member {
        let members = Self::members(project);
        members[self.index.min(members.len() - 1)]
    }

    fn can_remove(&self, project: &Project) -> bool {
        self.index.min(project.members.len()) > 0
    }

    fn create(&mut self, view: &View) -> Outcome {
        let rows = self.rows(view);
        if self.directory.trim().is_empty() {
            self.failure = Some("Choose a directory".into());
            self.form.focus(&rows, "directory");
            return Outcome::None;
        }
        Outcome::Write(Write::NewMember {
            project: view.project.id.clone(),
            directory: self.directory.trim().to_owned(),
            title: Some(self.title.trim().to_owned()).filter(|title| !title.is_empty()),
        })
    }

    fn activate(&mut self, view: &View, key: Option<String>) -> Outcome {
        let rows = self.rows(view);
        let Some(row) = key.and_then(|key| rows.iter().find(|row| row.key == key).cloned()) else {
            return Outcome::None;
        };
        if row.disabled || (view.busy && row.key != "cancel") {
            return Outcome::None;
        }
        if row.edit.is_some() {
            self.form.start_edit(&rows, &row.key);
            return Outcome::None;
        }
        match row.key.as_str() {
            "create" => self.create(view),
            "cancel" => {
                self.mode = Mode::Members;
                Outcome::None
            }
            session if self.mode == Mode::Add => Outcome::Write(Write::Attach {
                project: view.project.id.clone(),
                session: session.to_owned(),
            }),
            _ => Outcome::None,
        }
    }

    fn step(&mut self, view: &View, direction: isize) {
        let rows = self.rows(view);
        if view.busy
            || self.mode != Mode::New
            || self.form.cursor_key(&rows).as_deref() != Some("directory")
        {
            return;
        }
        let recent = recent_directories(view.choices);
        if recent.is_empty() {
            self.directory.clear();
            return;
        }
        let index = recent
            .iter()
            .position(|item| item == &self.directory)
            .map_or(-1, |at| at as isize);
        let count = recent.len() as isize;
        self.directory = recent[((index + direction + count) % count) as usize].clone();
    }

    pub fn key(&mut self, key: &Key, view: &View) -> Outcome {
        if self.form.editing.is_some() {
            match self.form.edit_key(key.clone()) {
                Edit::Commit(field, text) | Edit::Input(field, text) if field == "find" => {
                    self.search = text
                }
                Edit::Commit(field, text) if field == "directory" => self.directory = text,
                Edit::Commit(field, text) if field == "title" => self.title = text,
                Edit::Cancel(field, initial, true) if field == "find" => self.search = initial,
                _ => {}
            }
            return Outcome::None;
        }
        let rows = self.rows(view);
        let members = self.mode == Mode::Members;
        let count = Self::members(view.project).len();
        match key {
            Key::Up if members => self.index = self.index.saturating_sub(1),
            Key::Down if members => self.index = (self.index + 1).min(count - 1),
            Key::PageUp if members => self.index = self.index.saturating_sub(self.page_size.get()),
            Key::PageDown if members => {
                self.index = (self.index + self.page_size.get()).min(count - 1)
            }
            Key::Home if members => self.index = 0,
            Key::End if members => self.index = count - 1,
            Key::Up => self.form.move_by(&rows, -1),
            Key::Down => self.form.move_by(&rows, 1),
            Key::PageUp | Key::PageDown => self.form.page(&rows, *key == Key::PageUp),
            Key::Home => self.form.move_to(&rows, 0),
            Key::End => self.form.last(&rows),
            Key::Enter | Key::Char('o') if members => {
                return Outcome::Open(self.current(view.project).session.clone());
            }
            Key::Enter => return self.activate(view, self.form.cursor_key(&rows)),
            Key::Left if !members => self.step(view, -1),
            Key::Right if !members => self.step(view, 1),
            Key::Char('a') if members && !view.busy => {
                self.mode = Mode::Add;
                self.search.clear();
                self.failure = None;
                let rows = self.rows(view);
                self.form.focus(&rows, "find");
            }
            Key::Char('n') if members && !view.busy => {
                self.mode = Mode::New;
                self.directory.clear();
                self.title.clear();
                self.failure = None;
                let rows = self.rows(view);
                self.form.move_to(&rows, 0);
                self.form.start_edit(&rows, "directory");
            }
            Key::Char('x') | Key::Char('D')
                if members && !view.busy && self.can_remove(view.project) =>
            {
                let member = self.current(view.project);
                let project = view.project;
                return if *key == Key::Char('D') {
                    let mut confirm = Confirm::new(
                        format!("Delete {}?", crate::terminal::safe(&member.title)),
                        "Delete",
                        "This stops work and permanently deletes the Session, its descendants and their histories. Separate forks and project files stay. This cannot be undone.",
                    );
                    confirm.confirm = false;
                    Outcome::Confirm(
                        confirm,
                        Confirmation::DeleteSession {
                            project: project.id.clone(),
                            revision: project.revision,
                            session: member.session.clone(),
                            title: member.title.clone(),
                            directory: member.directory.clone(),
                        },
                    )
                } else {
                    Outcome::Confirm(
                        Confirm::new(
                            format!("Remove {} from {}?", member.title, project.name),
                            "Remove",
                            "The Session keeps its history. Removal does not wake it.",
                        ),
                        Confirmation::Write(Write::Detach {
                            project: project.id.clone(),
                            session: member.session.clone(),
                            stop: false,
                        }),
                    )
                };
            }
            Key::Char('c') if self.mode == Mode::New => return self.create(view),
            Key::Escape if members => return Outcome::Back,
            Key::Escape => self.mode = Mode::Members,
            _ => {}
        }
        Outcome::None
    }

    pub fn hint(&self, view: &View) -> String {
        if self.form.editing.is_some() {
            return "enter save · esc cancel".into();
        }
        if self.mode != Mode::Members {
            return "↑↓ field · enter pick / edit · c create · esc cancel".into();
        }
        let remove = if self.can_remove(view.project) {
            " · x remove · D delete"
        } else {
            ""
        };
        format!("↑↓ member · o/enter open · a add · n new session{remove} · s settings · esc chat")
    }

    pub(crate) fn render_form(
        &self,
        view: &View,
        width: usize,
        height: usize,
        clock: u64,
    ) -> crate::terminal::Frame {
        let mut canvas = Canvas::filled((width, height), PANEL);
        let caret = self.render(
            &mut canvas,
            (0, 0, width, height),
            view,
            (clock, None),
            "",
            0,
        );
        canvas.frame(caret)
    }

    pub(crate) fn inline_actions(&self, view: &View) -> Vec<(&'static str, &'static str)> {
        let removable = self.can_remove(view.project);
        INLINE_ACTIONS
            .iter()
            .filter(|(key, _, _)| removable || !matches!(key, 'x' | 'D'))
            .map(|(_, shown, action)| (*shown, *action))
            .collect()
    }

    pub(crate) fn roster(
        &self,
        view: &View,
        width: usize,
        clock: u64,
    ) -> (Vec<crate::composer::Row>, usize) {
        let members = Self::members(view.project);
        let selected = self.index.min(members.len().saturating_sub(1));
        let located = width >= ROSTER_FULL_WIDTH;
        let roled = width >= TITLE_MIN_CELLS + ROLE_WIDTH + STATE_CELLS + 4;
        let fixed = STATE_CELLS
            + if roled { ROLE_WIDTH + 2 } else { 0 }
            + if located { AGE_CELLS + 2 } else { 0 };
        let flex = width.saturating_sub(fixed + 2 + if located { 2 } else { 0 });
        let title_cells = if located {
            (flex * 55 / 100).max(23).min(flex)
        } else {
            flex
        };
        let location_cells = flex - title_cells;
        let header = format!("MEMBERS {} + MASTER", view.project.members.len());
        let meter = view.project.meter_bar();
        let room = width.saturating_sub(header.width());
        let mut rows = vec![crate::composer::Row::from(vec![
            (style(INFO, PANEL, true), header),
            (
                style(QUIET, PANEL, false),
                format!(
                    "{meter:>room$}",
                    meter = truncate(&meter, room.saturating_sub(2))
                ),
            ),
        ])];
        rows.extend(members.iter().enumerate().map(|(index, member)| {
            let focused = index == selected;
            let bg = if focused { SELECTED } else { PANEL };
            let ink = |color| style(if focused { SELECTED_TEXT } else { color }, bg, false);
            let mut spans = vec![(
                ink(TEXT),
                column(&crate::terminal::safe(&member.title), title_cells),
            )];
            if located {
                let age = age_label(clock.saturating_sub(member.last_activity));
                spans.extend([
                    (ink(TEXT), "  ".into()),
                    (
                        ink(QUIET),
                        column(
                            &path_tail(&crate::terminal::safe(&member.directory), location_cells),
                            location_cells,
                        ),
                    ),
                    (ink(QUIET), format!("  {age:>AGE_CELLS$}")),
                ]);
            }
            if roled {
                let role = if member.session == view.project.master.session {
                    "MASTER"
                } else {
                    "MEMBER"
                };
                spans.push((ink(QUIET), format!("  {role:<ROLE_WIDTH$}")));
            }
            spans.push((
                style(member.state.color(focused), bg, false),
                format!("  {} {}", member.state.glyph(None), member.state.word()),
            ));
            let used = spans.iter().map(|(_, text)| text.width()).sum::<usize>();
            spans.push((ink(TEXT), " ".repeat(width.saturating_sub(used))));
            crate::composer::Row {
                mark: focused.then_some((crate::chrome::ACTIVE, crate::chrome::SELECTED)),
                spans,
                hit: Some(crate::terminal::Hit::Toggle {
                    target: "project-member".into(),
                    message: member.session.clone(),
                    part: String::new(),
                }),
            }
        }));
        (rows, selected + 1)
    }

    pub fn render(
        &self,
        canvas: &mut Canvas,
        area: (usize, usize, usize, usize),
        view: &View,
        timing: (u64, Option<u64>),
        home: &str,
        tick: usize,
    ) -> Option<(u16, u16)> {
        let (x, y, w, h) = area;
        if w < 3 || h < 2 {
            return None;
        }
        let (clock, loaded_at) = timing;
        let project = view.project;
        let left = x + 1;
        let right = x + w.saturating_sub(1);
        let inner = w - 2;
        let bottom = y + h;
        let mut tail: Vec<(String, crate::style::Color)> = Vec::new();
        if view.busy {
            tail.push(("Saving…".into(), QUIET));
        }
        if let Some(failure) = &self.failure {
            for line in wrap(failure, inner) {
                tail.push((line, ERROR));
            }
        }
        tail.push((updated_label(loaded_at, clock), QUIET));
        tail.push((middle(&self.hint(view), inner), QUIET));
        tail.truncate(h.saturating_sub(3));
        let tail_top = bottom - tail.len();
        for (offset, (text, color)) in tail.iter().enumerate() {
            let text = if text.is_empty() { " " } else { text.as_str() };
            canvas.text(left, tail_top + offset, right, text, *color, false);
        }
        let header = match self.mode {
            Mode::Members => format!("▸ MEMBERS {} + MASTER", project.members.len()),
            Mode::Add => "▸ ADD SESSION".into(),
            Mode::New => "▸ NEW SESSION".into(),
        };
        let end = canvas.text(left, y, right, &header, ACTIVE, true);
        let meter = project.meter_bar();
        if end + meter.width() < right {
            canvas.text(right - meter.width(), y, right, &meter, QUIET, false);
        }
        if self.mode != Mode::Members {
            let rows = self.rows(view);
            let detail = if self.mode == Mode::Add {
                self.form
                    .cursor_key(&rows)
                    .and_then(|key| view.choices.iter().find(|choice| choice.session == key))
            } else {
                None
            };
            let detail_lines = detail
                .map(|choice| detail_lines(choice, inner.saturating_sub(4)))
                .unwrap_or_default();
            let details = detail_lines.len().min(tail_top.saturating_sub(y + 3));
            let rows_bottom = tail_top - details;
            let caret = self.form.render(
                canvas,
                (left, y + 1, inner, rows_bottom.saturating_sub(y + 1)),
                &rows,
                Style {
                    active: true,
                    label: 12,
                    content: inner.saturating_sub(1),
                },
            );
            for (offset, (text, color)) in detail_lines.iter().take(details).enumerate() {
                canvas.text(
                    left + 2,
                    rows_bottom + offset,
                    right.saturating_sub(2),
                    text,
                    *color,
                    false,
                );
            }
            return caret;
        }
        let can_remove = self.can_remove(project);
        let spare = tail_top.saturating_sub(y + 3);
        let footer = if spare >= 3 {
            3 + usize::from(!can_remove && spare >= 4)
        } else {
            0
        };
        let footer_top = tail_top - footer;
        if footer > 0 {
            canvas.text(left, footer_top, right, &"─".repeat(inner), BORDER, false);
            let actions = |canvas: &mut Canvas, at, row, label: &str, key| {
                if view.busy || matches!(key, 'x' | 'D') && !can_remove {
                    canvas.text(at, row, right, &format!("({key}) {label}"), QUIET, false)
                } else {
                    canvas.button(
                        at,
                        row,
                        right,
                        &format!("[{key}] {label}"),
                        Target::Key(Key::Char(key)),
                    )
                }
            };
            let at = actions(canvas, left, footer_top + 1, "Add", 'a');
            actions(canvas, at + 2, footer_top + 1, "New session", 'n');
            let at = actions(canvas, left, footer_top + 2, "Remove", 'x');
            actions(canvas, at + 2, footer_top + 2, "Delete", 'D');
            if footer == 4 {
                canvas.text(
                    left,
                    footer_top + 3,
                    right,
                    "master: change it in Settings",
                    QUIET,
                    false,
                );
            }
        }
        let members = Self::members(project);
        let selected = self.index.min(members.len() - 1);
        let height =
            |member: &&crate::projects::Member| 1 + usize::from(member.driven_by.is_some());
        let total = members.iter().map(height).sum::<usize>();
        let viewport = footer_top.saturating_sub(y + 1);
        let focused = members[..selected].iter().map(height).sum::<usize>();
        let first = focused
            .saturating_sub((viewport / 2).min(viewport.saturating_sub(height(&members[selected]))))
            .min(total.saturating_sub(viewport));
        let inner = canvas.viewport((left, y + 1, inner, viewport), total, first, true);
        let path = |value: &str| {
            if value.starts_with(&format!("{home}/")) {
                format!("~{}", &value[home.len()..])
            } else {
                value.to_owned()
            }
        };
        let ages = members
            .iter()
            .map(|member| age_label(clock.saturating_sub(member.last_activity)))
            .collect::<Vec<_>>();
        let lead = |member: &crate::projects::Member| {
            2 + if Some(member.session.as_str()) == view.current {
                2
            } else {
                0
            }
        };
        let measured = w;
        let show_path = measured >= 80;
        let path_need = members
            .iter()
            .zip(&ages)
            .map(|(member, age)| 2 + path(&member.directory).width() + 3 + age.width())
            .max()
            .unwrap_or(0);
        let title_need = members
            .iter()
            .map(|member| lead(member) + member.title.width())
            .max()
            .unwrap_or(0)
            + 2;
        let spare = inner.saturating_sub(ROLE_CELLS + OPEN_CELLS);
        let title_cells = if !show_path || title_need + path_need <= spare {
            title_need.min(spare.max(14))
        } else {
            title_need.min((spare * 55 / 100).max(20))
        };
        let path_cells = spare.saturating_sub(title_cells).max(14);
        let mut line = 0;
        let mut visible = 0;
        for (position, (member, age)) in members.iter().zip(&ages).enumerate() {
            let start = line;
            line += height(member);
            if start < first {
                continue;
            }
            if start >= first + viewport {
                break;
            }
            let row = y + 1 + start - first;
            visible += 1;
            let selected = position == selected;
            let fg = |color| if selected { SELECTED_TEXT } else { color };
            if selected {
                canvas.band(left, row, inner, SELECTED);
                canvas.text(left, row, left + inner, "▸", ACTIVE, false);
            }
            let limit = left + inner;
            canvas.hit(row, left..limit, Target::Member(member.session.clone()));
            let title = truncate(&member.title, title_cells.saturating_sub(lead(member) + 2));
            let current = if Some(member.session.as_str()) == view.current {
                "● "
            } else {
                ""
            };
            let text = format!("{current}{title}");
            canvas.text(
                left + 2,
                row,
                (left + title_cells).min(limit),
                &text,
                fg(TEXT),
                selected,
            );
            let mut at = left + title_cells;
            let role = if member.session == project.master.session {
                "MASTER"
            } else {
                "MEMBER"
            };
            let start = at;
            at = canvas.text(at, row, limit, role, fg(QUIET), false);
            at = canvas.text(
                at + 1,
                row,
                limit,
                member.state.glyph(Some(tick)),
                member.state.color(selected),
                false,
            );
            canvas.text(
                at,
                row,
                limit,
                &format!(" {}", member.state.word()),
                member.state.color(selected),
                false,
            );
            at = start + ROLE_CELLS;
            if show_path {
                let shown = truncate_left(
                    &path(&member.directory),
                    path_cells.saturating_sub(5 + age.width()).max(8),
                );
                let open = if selected { OPEN_CELLS - 1 } else { 0 };
                canvas.text(
                    at,
                    row,
                    limit.saturating_sub(open),
                    &middle(&format!("{shown} · {age}"), limit.saturating_sub(at + open)),
                    fg(QUIET),
                    false,
                );
            } else {
                let end = limit.saturating_sub(if selected { OPEN_CELLS } else { 0 });
                let start = end.saturating_sub(age.width());
                if start > at {
                    canvas.text(start, row, end, age, fg(QUIET), false);
                }
            }
            if selected && inner >= OPEN_CELLS + 2 {
                canvas.text(
                    limit.saturating_sub(8),
                    row,
                    limit,
                    "[o] Open",
                    SELECTED_TEXT,
                    false,
                );
                canvas.hit(row, limit - 8..limit, Target::Open(member.session.clone()));
            }
            let row = row + 1;
            if let Some(driver) = &member.driven_by
                && row < footer_top
            {
                if selected {
                    canvas.band(left, row, inner, SELECTED);
                }
                canvas.hit(row, left..limit, Target::Member(member.session.clone()));
                canvas.text(
                    left,
                    row,
                    limit,
                    &middle(&format!("↳ driven by {driver}"), inner),
                    QUIET,
                    false,
                );
            }
        }
        self.page_size.set(visible.max(1));
        None
    }
}

fn path_tail(path: &str, cells: usize) -> String {
    if path.width() <= cells {
        return path.to_owned();
    }
    path.match_indices('/')
        .map(|(at, _)| &path[at..])
        .find(|tail| tail.width() < cells)
        .map_or_else(|| truncate_left(path, cells), |tail| format!("…{tail}"))
}

fn detail_lines(choice: &Choice, width: usize) -> Vec<(String, crate::style::Color)> {
    let mut lines = wrap(&choice.title, width)
        .into_iter()
        .map(|line| (line, TEXT))
        .collect::<Vec<_>>();
    lines.extend(
        wrap(&choice.directory, width)
            .into_iter()
            .map(|line| (line, QUIET)),
    );
    if let Some(project) = &choice.project {
        lines.push((format!("Already in {project}; unavailable"), QUIET));
    }
    lines
}

pub(crate) fn picker_detail(choice: &Choice, width: usize) -> Vec<(String, crate::style::Color)> {
    detail_lines(choice, width)
}
