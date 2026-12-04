use crate::{
    chrome::{ERROR, INFO, SUCCESS},
    dialog::{
        self, FOCUSED, FOCUSED_TEXT, INSET_RIGHT, LIST_TOP, PANEL, Panel, SUBDUED, TEXT, row, style,
    },
    terminal::{self, Editor, Key, Line},
};
use crossterm::style::{Color, ContentStyle};

const FORMFIELD: Color = Color::Rgb {
    r: 111,
    g: 120,
    b: 133,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Glyph {
    Connected,
    Disabled,
    Connecting,
    Error,
}

impl Glyph {
    fn symbol(self) -> (&'static str, Color) {
        match self {
            Self::Connected => ("✓", SUCCESS),
            Self::Disabled => ("○", SUBDUED),
            Self::Connecting => ("⋯", INFO),
            Self::Error => ("✗", ERROR),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Item {
    pub title: String,
    pub description: Option<String>,
    pub footer: String,
    pub category: String,
    pub keywords: String,
    pub state: Option<Glyph>,
    pub details: Vec<String>,
}

pub(crate) fn item(title: impl Into<String>) -> Item {
    Item {
        title: title.into(),
        ..Item::default()
    }
}

impl Item {
    pub fn describe(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn footer(mut self, footer: impl Into<String>) -> Self {
        self.footer = footer.into();
        self
    }

    pub fn category(mut self, category: &str) -> Self {
        self.category = category.into();
        self
    }

    pub fn state(mut self, state: Option<Glyph>) -> Self {
        self.state = state;
        self
    }

    pub fn details(mut self, details: Vec<String>) -> Self {
        self.details = details;
        self
    }
}

pub(crate) struct Spec<'a> {
    pub title: &'a str,
    pub items: &'a [Item],
    pub filter: bool,
    pub locked: bool,
    pub footer: Vec<(String, ContentStyle)>,
}

#[derive(Default)]
pub(crate) struct List {
    pub filter: Editor,
    pub selected: usize,
    pub offset: usize,
}

pub(crate) enum Outcome {
    None,
    Close,
    Submit(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Pad,
    Blank,
    Heading(usize),
    Option(usize, usize),
}

struct Layout {
    order: Vec<usize>,
    categories: Vec<String>,
    rows: Vec<Row>,
}

fn width(size: (usize, usize)) -> usize {
    dialog::palette_geometry(size).2
}

fn details(item: &Item, size: (usize, usize)) -> Vec<String> {
    let room = width(size).saturating_sub(10).max(1);
    item.details
        .iter()
        .flat_map(|detail| crate::rail::words(detail, room))
        .collect()
}

fn layout(spec: &Spec, filter: &str, size: (usize, usize)) -> Layout {
    let indices = if filter.is_empty() || !spec.filter {
        (0..spec.items.len()).collect::<Vec<_>>()
    } else {
        let keys = spec
            .items
            .iter()
            .map(|item| {
                vec![
                    item.title.as_str(),
                    item.category.as_str(),
                    item.keywords.as_str(),
                ]
            })
            .collect::<Vec<_>>();
        crate::fuzzy::go(&filter.to_lowercase(), &keys, &[2.0, 1.0, 1.0])
    };
    let mut categories = Vec::<String>::new();
    let mut members = Vec::<Vec<usize>>::new();
    for index in indices {
        let category = &spec.items[index].category;
        match categories.iter().position(|item| item == category) {
            Some(at) => members[at].push(index),
            None => {
                categories.push(category.clone());
                members.push(vec![index]);
            }
        }
    }
    let mut order = Vec::new();
    let mut rows = Vec::new();
    if categories
        .first()
        .is_some_and(|category| !category.is_empty())
    {
        rows.push(Row::Pad);
    }
    for (group, items) in members.into_iter().enumerate() {
        if !categories[group].is_empty() {
            if group > 0 {
                rows.push(Row::Blank);
            }
            rows.push(Row::Heading(group));
            rows.push(Row::Blank);
        }
        for index in items {
            let at = order.len();
            order.push(index);
            rows.push(Row::Option(at, 0));
            let extra = details(&spec.items[index], size).len();
            rows.extend((1..=extra).map(|line| Row::Option(at, line)));
        }
    }
    Layout {
        order,
        categories,
        rows,
    }
}

fn viewport(spec: &Spec, layout: &Layout, size: (usize, usize)) -> usize {
    let height = size.1;
    let budget = (height / 2).saturating_sub(6);
    let tallest = layout
        .order
        .iter()
        .map(|&index| {
            let item = &spec.items[index];
            1 + details(item, size).len() + if item.category.is_empty() { 0 } else { 3 }
        })
        .max()
        .unwrap_or(0);
    layout
        .rows
        .len()
        .min(budget.max(tallest.min(height.saturating_sub(14))))
        .max(1)
        .min(
            dialog::bounded_height(height, height)
                .saturating_sub(top(spec) + 1 + 3 * usize::from(!spec.footer.is_empty())),
        )
}

fn top(spec: &Spec) -> usize {
    if spec.filter { LIST_TOP } else { 3 }
}

impl List {
    pub fn key(&mut self, key: Key, spec: &Spec, size: (usize, usize)) -> Outcome {
        let layout = layout(spec, &self.filter.text(), size);
        let count = layout.order.len();
        let delta = match key {
            Key::Escape => return Outcome::Close,
            Key::Enter if spec.locked => return Outcome::None,
            Key::Enter => {
                return layout
                    .order
                    .get(self.selected)
                    .map_or(Outcome::None, |&index| Outcome::Submit(index));
            }
            _ if spec.locked => return Outcome::None,
            Key::Up | Key::Ctrl('p') => -1,
            Key::Down | Key::Ctrl('n') => 1,
            Key::PageUp => -10,
            Key::PageDown => 10,
            Key::Home => -(self.selected as isize),
            Key::End => count as isize - 1 - self.selected as isize,
            key if spec.filter => {
                let before = self.filter.text().clone();
                self.filter.edit(key);
                if self.filter.text() != before {
                    self.selected = 0;
                    self.offset = 0;
                }
                return Outcome::None;
            }
            _ => return Outcome::None,
        };
        if count == 0 {
            return Outcome::None;
        }
        let next = self.selected as isize + delta;
        self.selected = if next < 0 {
            count - 1
        } else if next as usize >= count {
            0
        } else {
            next as usize
        };
        let Some(row) = layout
            .rows
            .iter()
            .position(|row| *row == Row::Option(self.selected, 0))
        else {
            return Outcome::None;
        };
        let viewport = viewport(spec, &layout, size);
        let max = layout.rows.len().saturating_sub(viewport);
        self.offset = if self.selected == 0 {
            0
        } else {
            row.saturating_sub(viewport / 2).min(max)
        };
        Outcome::None
    }

    pub fn focused(&self, spec: &Spec, size: (usize, usize)) -> Option<usize> {
        layout(spec, &self.filter.text(), size)
            .order
            .get(self.selected)
            .copied()
    }
}

pub(crate) fn panel(spec: &Spec, list: &List, size: (usize, usize)) -> Panel {
    let layout = layout(spec, &list.filter.text(), size);
    let view = viewport(spec, &layout, size);
    let (x, _, width, _) = dialog::palette_geometry(size);
    let y = 0;
    let blank = || row(width, Vec::new());
    let content = width.saturating_sub(1);
    let mut lines = vec![
        blank(),
        blank(),
        row(
            width,
            vec![
                (3, spec.title.to_owned(), style(TEXT, PANEL, true)),
                (
                    content.saturating_sub(INSET_RIGHT + 3),
                    "esc".into(),
                    style(SUBDUED, PANEL, false),
                ),
            ],
        ),
    ];
    let mut cursor = None;
    if spec.filter {
        lines.push(blank());
        lines.push(blank());
        if list.filter.text().is_empty() {
            lines.push(row(
                width,
                vec![
                    (6, "S".into(), style(FOCUSED_TEXT, FOCUSED, false)),
                    (7, "earch".into(), style(SUBDUED, PANEL, false)),
                ],
            ));
        } else {
            let room = width.saturating_sub(9);
            let shown = terminal::trim_cells(&terminal::safe(&list.filter.text()), room);
            lines.push(row(width, vec![(6, shown, style(TEXT, PANEL, false))]));
            cursor = Some((
                x + 6 + list.filter.cursor_cells().min(room),
                y + lines.len() - 1,
            ));
        }
        lines.push(blank());
    }
    if layout.order.is_empty() {
        let message = if list.filter.text().is_empty() {
            "No items available"
        } else {
            "No results found"
        };
        lines.push(row(
            width,
            vec![(6, message.into(), style(SUBDUED, PANEL, false))],
        ));
    } else {
        for at in list.offset..list.offset + view {
            lines.push(match layout.rows.get(at) {
                Some(Row::Heading(group)) => row(
                    width,
                    vec![(
                        3,
                        layout.categories[*group].clone(),
                        style(INFO, PANEL, true),
                    )],
                ),
                Some(Row::Option(index, 0)) => option_row(
                    width,
                    content,
                    &spec.items[layout.order[*index]],
                    !spec.locked && *index == list.selected,
                ),
                Some(Row::Option(index, line)) => {
                    let text = details(&spec.items[layout.order[*index]], size)
                        .get(line - 1)
                        .cloned()
                        .unwrap_or_default();
                    row(width, vec![(6, text, style(SUBDUED, PANEL, false))])
                }
                _ => blank(),
            });
        }
    }
    let height = top(spec) + view;
    lines.truncate(height);
    lines.resize_with(height, blank);
    if !spec.footer.is_empty() {
        lines.push(blank());
        let mut cells = Vec::new();
        let mut at = 6;
        for (text, style) in &spec.footer {
            cells.push((at, text.clone(), *style));
            at += terminal::cell_width(text);
        }
        lines.push(row(width, cells));
        lines.push(blank());
    }
    lines.push(blank());
    lines.truncate(dialog::bounded_height(size.1, size.1));
    Panel {
        x,
        y,
        width,
        lines,
        cursor,
    }
    .centered(size)
}

fn option_row(width: usize, content: usize, item: &Item, active: bool) -> Line {
    let bg = if active { FOCUSED } else { PANEL };
    let (title_fg, detail_fg) = if active {
        (FOCUSED_TEXT, FOCUSED_TEXT)
    } else {
        (TEXT, SUBDUED)
    };
    let title = dialog::truncate(&item.title, 61);
    let footer_width = terminal::cell_width(&item.footer);
    let right = content.saturating_sub(INSET_RIGHT);
    let footer_at = right.saturating_sub(footer_width);
    let mut cells = Vec::new();
    if let Some(state) = item.state {
        let (symbol, color) = state.symbol();
        cells.push((
            3,
            symbol.to_owned(),
            style(if active { FOCUSED_TEXT } else { color }, bg, false),
        ));
    }
    cells.push((6, title.clone(), style(title_fg, bg, active)));
    if let Some(description) = &item.description {
        let start = 6 + terminal::cell_width(&title);
        let room = footer_at.saturating_sub(start);
        let text = clip(&format!(" {description}"), room);
        cells.push((start, text, style(detail_fg, bg, active)));
    }
    if !item.footer.is_empty() {
        cells.push((footer_at, item.footer.clone(), style(detail_fg, bg, false)));
    }
    let mut line = row(width, cells);
    if active {
        for (span, _) in &mut line.spans {
            span.background_color = Some(FOCUSED);
        }
    }
    line
}

fn clip(text: &str, room: usize) -> String {
    let mut used = 0;
    let mut kept = String::new();
    for part in unicode_segmentation::UnicodeSegmentation::graphemes(text, true) {
        let cells = terminal::cell_width(part);
        if used + cells > room {
            break;
        }
        used += cells;
        kept.push_str(part);
    }
    kept
}

pub(crate) fn hint(text: &str) -> Vec<(String, ContentStyle)> {
    vec![(text.to_owned(), style(SUBDUED, PANEL, false))]
}

pub(crate) fn keyed(label: &str, title: &str) -> Vec<(String, ContentStyle)> {
    vec![
        (label.to_owned(), style(TEXT, PANEL, false)),
        (format!(" {title}"), style(SUBDUED, PANEL, false)),
    ]
}

pub(crate) fn prompt(
    title: &str,
    placeholder: &str,
    input: &Editor,
    mask: bool,
    error: Option<&str>,
    (width, height): (usize, usize),
) -> Panel {
    let size = (width, height);
    let panel = dialog::bounded_width(width, dialog::PANEL_WIDTH);
    let capacity = dialog::bounded_height(height, height);
    let x = 0;
    let y = 0;
    let blank = || row(panel, Vec::new());
    let content = panel.saturating_sub(1);
    let room = panel.saturating_sub(10);
    let value = if input.text().is_empty() {
        (6, placeholder.to_owned(), style(SUBDUED, PANEL, false))
    } else if mask {
        (
            6,
            "•".repeat(input.text().chars().count().min(room)),
            style(FORMFIELD, PANEL, false),
        )
    } else {
        let text = terminal::trim_cells(&terminal::safe(&input.text()), room);
        (6, text, style(FORMFIELD, PANEL, false))
    };
    let mut lines = vec![
        blank(),
        blank(),
        row(
            panel,
            vec![
                (3, title.to_owned(), style(TEXT, PANEL, true)),
                (
                    content.saturating_sub(6),
                    "esc".into(),
                    style(SUBDUED, PANEL, false),
                ),
            ],
        ),
        blank(),
        blank(),
        row(
            panel,
            vec![
                (6, "S".into(), style(FOCUSED_TEXT, FOCUSED, false)),
                (7, "earch".into(), style(SUBDUED, PANEL, false)),
            ],
        ),
        blank(),
    ];
    if let Some(error) = error {
        lines.push(row(
            panel,
            vec![(6, error.to_owned(), style(ERROR, PANEL, false))],
        ));
    }
    let confirm = row(
        panel,
        vec![
            (6, "Enter".into(), style(TEXT, PANEL, false)),
            (11, " confirm".into(), style(SUBDUED, PANEL, false)),
        ],
    );
    if capacity < 12 {
        let mut compact = vec![lines[2].clone()];
        if let Some(error) = error.filter(|_| capacity >= 4) {
            compact.push(row(
                panel,
                vec![(6, error.to_owned(), style(ERROR, PANEL, false))],
            ));
        }
        lines = compact;
    }
    let line = lines.len();
    lines.push(row(panel, vec![value]));
    if capacity >= 12 {
        lines.resize_with(capacity.min(11).saturating_sub(2).max(lines.len()), blank);
    }
    lines.push(confirm);
    if capacity >= 12 {
        lines.push(blank());
    }
    lines.truncate(capacity);
    Panel {
        x,
        y,
        width: panel,
        lines,
        cursor: (!mask && line < capacity && panel > 6)
            .then(|| (x + 6 + input.cursor_cells().min(room), y + line)),
    }
    .centered(size)
}
