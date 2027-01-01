use crate::style::{Color, ContentStyle};
use crate::{
    chrome::{ERROR, INFO, SUCCESS},
    dialog::{self, INSET_RIGHT, LIST_TOP, PANEL, Panel, SELECTED, SUBDUED, TEXT, row, style},
    terminal::{self, Editor, Key, Line},
};

const FORMFIELD: Color = crate::chrome::LABEL;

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
    /// Draws as a management page's full sheet instead of a centered dialog.
    pub page: bool,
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
    Rule,
    Heading(usize),
    Option(usize, usize),
}

struct Layout {
    order: Vec<usize>,
    categories: Vec<String>,
    rows: Vec<Row>,
}

fn geometry(spec: &Spec, size: (usize, usize)) -> (usize, usize, usize, usize) {
    if spec.page {
        dialog::page_geometry(size)
    } else {
        dialog::palette_geometry(size)
    }
}

fn details(spec: &Spec, item: &Item, size: (usize, usize)) -> Vec<String> {
    let room = geometry(spec, size).2.saturating_sub(10).max(1);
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
                rows.push(Row::Rule);
            }
            rows.push(Row::Heading(group));
            rows.push(Row::Blank);
        }
        for index in items {
            let at = order.len();
            order.push(index);
            rows.push(Row::Option(at, 0));
            let extra = details(spec, &spec.items[index], size).len();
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
    if spec.page {
        let footer = 3 * usize::from(!spec.footer.is_empty());
        return layout.rows.len().max(1).min(
            geometry(spec, size)
                .3
                .saturating_sub(top(spec) + 1 + footer)
                .max(1),
        );
    }
    let budget = (height / 2).saturating_sub(6);
    let tallest = layout
        .order
        .iter()
        .map(|&index| {
            let item = &spec.items[index];
            1 + details(spec, item, size).len() + if item.category.is_empty() { 0 } else { 3 }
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

pub(crate) fn page_details(
    items: &mut [Item],
    size: (usize, usize),
    offset: usize,
    footer: bool,
) -> (usize, usize) {
    let (_, _, width, height) = dialog::page_geometry(size);
    let rows = height.saturating_sub(3 + 1 + 3 * usize::from(footer) + items.len() + 1);
    let Some(first) = items.first_mut() else {
        return (0, 0);
    };
    let mut lines = first
        .details
        .iter()
        .flat_map(|text| crate::rail::words(text, width.saturating_sub(10).max(1)))
        .collect::<Vec<_>>();
    let limit = lines.len().saturating_sub(rows + 1);
    if limit > 0 {
        lines.drain(1..1 + offset.min(limit));
        lines.truncate(rows + 1);
        first.details = lines;
    }
    (rows, limit)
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
        self.reveal(spec, &layout, size);
        Outcome::None
    }

    pub fn restore(&mut self, spec: &Spec, size: (usize, usize), index: Option<usize>) {
        let layout = layout(spec, &self.filter.text(), size);
        self.selected = layout
            .order
            .iter()
            .position(|&at| Some(at) == index)
            .unwrap_or_else(|| self.selected.min(layout.order.len().saturating_sub(1)));
        self.reveal(spec, &layout, size);
    }

    fn reveal(&mut self, spec: &Spec, layout: &Layout, size: (usize, usize)) {
        let Some(row) = layout
            .rows
            .iter()
            .position(|row| *row == Row::Option(self.selected, 0))
        else {
            self.offset = 0;
            return;
        };
        let viewport = viewport(spec, layout, size);
        let max = layout.rows.len().saturating_sub(viewport);
        self.offset = if self.selected == 0 {
            0
        } else {
            row.saturating_sub(viewport / 2).min(max)
        };
    }

    pub fn focused(&self, spec: &Spec, size: (usize, usize)) -> Option<usize> {
        layout(spec, &self.filter.text(), size)
            .order
            .get(self.selected)
            .copied()
    }
}

pub(crate) fn panel(spec: &Spec, list: &List, size: (usize, usize)) -> Panel {
    panel_with_columns(spec, list, size, None)
}

pub(crate) fn panel_with_columns(
    spec: &Spec,
    list: &List,
    size: (usize, usize),
    columns: Option<(usize, usize)>,
) -> Panel {
    let layout = layout(spec, &list.filter.text(), size);
    let view = viewport(spec, &layout, size);
    let (x, y, width, _) = geometry(spec, size);
    let y = if spec.page { y } else { 0 };
    let blank = || row(width, Vec::new());
    let content = width.saturating_sub(1);
    let columns = grid(spec.items, content, columns);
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
    let cursor = if spec.filter {
        dialog::search_field(&mut lines, (x, y, width), &list.filter, layout.order.len())
    } else {
        None
    };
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
                        crate::chrome::small_caps(&layout.categories[*group]),
                        style(crate::chrome::LABEL, PANEL, false),
                    )],
                ),
                Some(Row::Rule) => row(
                    width,
                    vec![(
                        3,
                        "─".repeat(content.saturating_sub(INSET_RIGHT + 3)),
                        style(crate::chrome::BORDER, PANEL, false),
                    )],
                ),
                Some(Row::Option(index, 0)) => option_row(
                    width,
                    columns,
                    &spec.items[layout.order[*index]],
                    !spec.locked && *index == list.selected,
                ),
                Some(Row::Option(index, line)) => {
                    let text = details(spec, &spec.items[layout.order[*index]], size)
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
    let panel = Panel {
        x,
        y,
        width,
        lines,
        cursor,
    };
    if spec.page {
        return panel.paged(size);
    }
    let mut panel = panel;
    panel.lines.truncate(dialog::bounded_height(size.1, size.1));
    panel.centered(size)
}

pub(crate) type CardRow = Vec<(String, ContentStyle)>;

/// A page panel with a bordered card for the highlighted row under the list, left out when the
/// page has no room for it.
pub(crate) fn panel_with_card(
    spec: &Spec,
    list: &List,
    size: (usize, usize),
    card: impl FnOnce(usize) -> Vec<CardRow>,
) -> Panel {
    let mut panel = panel(spec, list, size);
    let layout = layout(spec, &list.filter.text(), size);
    let Some(&index) = layout.order.get(list.selected) else {
        return panel;
    };
    let body = card(index);
    let footer = if spec.footer.is_empty() { 0 } else { 3 };
    let start = top(spec) + viewport(spec, &layout, size) + footer + 1;
    let width = panel.width;
    if body.is_empty() || start + body.len() + 2 > panel.lines.len() {
        return panel;
    }
    let edge = style(crate::chrome::BORDER, PANEL, false);
    let rule = "─".repeat(width.saturating_sub(8));
    let mut lines = vec![row(width, vec![(3, format!("┌{rule}┐"), edge)])];
    for cells in body {
        let mut placed = vec![(3, "│".to_owned(), edge)];
        let mut column = 5;
        for (text, ink) in cells {
            let wide = terminal::cell_width(&text);
            placed.push((column, text, ink));
            column += wide + 1;
        }
        placed.push((width.saturating_sub(4), "│".to_owned(), edge));
        lines.push(row(width, placed));
    }
    lines.push(row(width, vec![(3, format!("└{rule}┘"), edge)]));
    for (offset, line) in lines.into_iter().enumerate() {
        panel.lines[start + offset] = line;
    }
    panel
}

/// The page grid shared by every row: the label column, then the value column three cells later
/// and the description three cells after it, each as wide as its widest entry and clipped so the
/// grid ends at the right inset.
#[derive(Clone, Copy)]
struct Grid {
    value: usize,
    description: usize,
    right: usize,
}

fn grid(items: &[Item], content: usize, columns: Option<(usize, usize)>) -> Grid {
    let right = content.saturating_sub(INSET_RIGHT);
    let (label, values) = columns.unwrap_or_else(|| {
        items.iter().fold((0, 0), |(label, values), item| {
            (
                label.max(terminal::cell_width(&item.title)),
                values.max(terminal::cell_width(&item.footer)),
            )
        })
    });
    let value = 6 + label.min(right.saturating_sub(6) / 2) + 3;
    let values = values.min(right.saturating_sub(value) / 2);
    let description = if values == 0 {
        value
    } else {
        value + values + 3
    };
    Grid {
        value,
        description,
        right,
    }
}

/// A list row in the page grid: the selected one on the raised band behind a cobalt `▌` with a
/// bold label, the state glyph, the value in bold ink and the description in muted ink.
fn option_row(width: usize, grid: Grid, item: &Item, active: bool) -> Line {
    let bg = if active { SELECTED } else { PANEL };
    let mut cells = Vec::new();
    if active {
        cells.push((1, "▌".to_owned(), style(crate::chrome::ACTIVE, bg, false)));
    }
    if let Some(state) = item.state {
        let (symbol, color) = state.symbol();
        cells.push((3, symbol.to_owned(), style(color, bg, false)));
    }
    let label_room = if item.footer.is_empty() {
        grid.right.saturating_sub(6)
    } else {
        grid.value.saturating_sub(9)
    };
    cells.push((
        6,
        terminal::trim_cells(&item.title, label_room),
        style(TEXT, bg, active),
    ));
    if !item.footer.is_empty() {
        let room = grid.right.saturating_sub(grid.value);
        cells.push((
            grid.value,
            terminal::trim_cells(&item.footer, room),
            style(TEXT, bg, true),
        ));
    }
    if let Some(description) = &item.description {
        let start = if item.footer.is_empty() {
            (6 + terminal::cell_width(&item.title) + 3).max(grid.value)
        } else {
            (grid.value + terminal::cell_width(&item.footer) + 3).max(grid.description)
        };
        let room = grid.right.saturating_sub(start);
        cells.push((
            start,
            terminal::trim_cells(description, room),
            style(SUBDUED, bg, false),
        ));
    }
    let mut line = row(width, cells);
    if active {
        for (span, _) in &mut line.spans {
            span.background_color = Some(SELECTED);
        }
    }
    line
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
        blank(),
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
    lines.push(row(
        panel,
        vec![
            (3, "▌".into(), style(crate::chrome::ACTIVE, PANEL, false)),
            value,
        ],
    ));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_rows_align_values_in_one_column_and_rule_off_their_groups() {
        let items = [
            item("Theme").category("Appearance").footer("Dark"),
            item("Animations").category("Appearance").footer("On"),
            item("Remote")
                .category("Services")
                .footer("Off")
                .describe("Remote connection"),
        ];
        let spec = Spec {
            title: "Settings",
            items: &items,
            filter: false,
            locked: false,
            footer: Vec::new(),
            page: true,
        };
        for size in [(200, 52), (160, 48), (110, 50)] {
            let panel = panel(&spec, &List::default(), size);
            let rows = panel
                .lines
                .iter()
                .map(|line| terminal::cells(line, panel.width))
                .collect::<Vec<_>>();
            let text = |cells: &Vec<(ContentStyle, String)>| {
                cells
                    .iter()
                    .map(|(_, cell)| cell.as_str())
                    .collect::<String>()
            };
            let value = |word: &str| {
                rows.iter().find_map(|cells| {
                    let line = text(cells);
                    let at = line.find(&format!(" {word}"))? + 1;
                    let column = terminal::cell_width(&line[..at]);
                    Some((column, cells[column].0))
                })
            };
            let columns = ["Dark", "On", "Off"]
                .map(|word| value(word).unwrap_or_else(|| panic!("{word} at {size:?}")));
            assert!(
                columns.iter().all(|(column, _)| *column == columns[0].0),
                "{size:?}: values share one column: {columns:?}"
            );
            for (_, style) in columns {
                assert_eq!(style.foreground_color, Some(TEXT));
                assert!(style.attributes.has(crate::style::Attribute::Bold));
                assert_ne!(style.background_color, Some(INFO), "never a filled chip");
            }
            let rule = rows
                .iter()
                .position(|cells| text(cells).trim().starts_with('─'))
                .expect("a hairline between the groups");
            let services = rows
                .iter()
                .position(|cells| text(cells).contains(&crate::chrome::small_caps("Services")))
                .expect("the second group's heading");
            assert!(rule < services, "{size:?}: the rule closes the first group");
            assert!(
                rows[rule]
                    .iter()
                    .filter(|(_, cell)| cell == "─")
                    .all(|(style, _)| style.foreground_color == Some(crate::chrome::BORDER)),
                "{size:?}: the rule is a hairline"
            );
        }
    }

    #[test]
    fn a_text_prompt_shows_its_value_without_a_search_label() {
        let panel = prompt(
            "Name this OpenAI profile",
            "profile-2",
            &Default::default(),
            false,
            None,
            (140, 42),
        );
        let text = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("profile-2") && !text.contains("Search"),
            "{text}"
        );
    }
}
