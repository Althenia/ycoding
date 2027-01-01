use crate::keymap::{Keymap, SelectAction};
use crate::style::{Attribute, Color, ContentStyle};
use crate::terminal::{self, Editor, Frame, Key, Line};

pub(crate) const PANEL_WIDTH: usize = 98;
pub(crate) const INSET_RIGHT: usize = 3;
const PANE_MIN: usize = 24;
const BACKDROP_ALPHA: u16 = 150;

pub(crate) const TEXT: Color = crate::chrome::TEXT;
pub(crate) const SUBDUED: Color = crate::chrome::SUBDUED;
pub(crate) const INFO: Color = crate::chrome::INFO;
pub(crate) const PANEL: Color = crate::chrome::SHEET;
pub(crate) const FOCUSED: Color = crate::chrome::ACTIVE;
pub(crate) const FOCUSED_TEXT: Color = crate::chrome::ON_ACCENT;
pub(crate) const SELECTED: Color = crate::chrome::SELECTED;

pub(crate) fn style(fg: Color, bg: Color, bold: bool) -> ContentStyle {
    let mut style = ContentStyle {
        foreground_color: Some(fg),
        background_color: Some(bg),
        ..ContentStyle::default()
    };
    if bold {
        style.attributes.set(Attribute::Bold);
    }
    style
}

pub(crate) struct SelectOption {
    pub title: String,
    pub description: Option<String>,
    pub category: String,
    pub keywords: String,
    pub footer: String,
    pub current: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    Palette,
    Dialog,
    /// A management page's sheet, from [`page_geometry`].
    Page,
}

#[derive(Clone, Default)]
pub(crate) struct Select {
    pub filter: Editor,
    pub selected: usize,
    pub offset: usize,
}

pub(crate) enum Outcome {
    None,
    Close,
    Submit(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Pad,
    Blank,
    Section,
    Heading(usize),
    Option(usize),
}

pub(crate) struct View {
    pub order: Vec<usize>,
    pub categories: Vec<String>,
    groups: Vec<(usize, usize, usize)>,
    section: Option<(usize, String)>,
}

impl View {
    pub fn new(options: &[SelectOption], filter: &str) -> Self {
        let filtered: Vec<(usize, String)> = if filter.is_empty() {
            (0..options.len())
                .map(|index| (index, options[index].category.clone()))
                .collect()
        } else {
            let keys = options
                .iter()
                .map(|option| {
                    vec![
                        option.title.as_str(),
                        option.category.as_str(),
                        option.keywords.as_str(),
                    ]
                })
                .collect::<Vec<_>>();
            crate::fuzzy::command_rank(&filter.to_lowercase(), &keys, |_, scores, _| {
                scores[0] * 2.0 + scores[1] + scores[2]
            })
            .into_iter()
            .map(|index| (index, options[index].category.clone()))
            .collect()
        };
        let mut categories = Vec::<String>::new();
        let mut members = Vec::<Vec<usize>>::new();
        for (index, category) in filtered {
            match categories.iter().position(|item| *item == category) {
                Some(at) => members[at].push(index),
                None => {
                    categories.push(category);
                    members.push(vec![index]);
                }
            }
        }
        let mut order = Vec::new();
        let mut groups = Vec::new();
        for (group, items) in members.into_iter().enumerate() {
            let start = order.len();
            order.extend(items);
            groups.push((group, start, order.len()));
        }
        Self {
            order,
            categories,
            groups,
            section: None,
        }
    }

    pub fn section_before(&mut self, option: usize, title: &str) {
        if let Some(index) = self.order.iter().position(|&index| index == option) {
            self.section = Some((index, title.to_owned()));
        }
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if self
            .groups
            .first()
            .is_some_and(|(group, ..)| !self.categories[*group].is_empty())
        {
            rows.push(Row::Pad);
        }
        for (at, &(group, start, end)) in self.groups.iter().enumerate() {
            if !self.categories[group].is_empty() {
                if at > 0 {
                    rows.push(Row::Blank);
                }
                if self
                    .section
                    .as_ref()
                    .is_some_and(|(index, _)| *index == start)
                {
                    rows.push(Row::Section);
                }
                rows.push(Row::Heading(group));
                rows.push(Row::Blank);
            }
            rows.extend((start..end).map(Row::Option));
        }
        rows
    }
}

impl Select {
    #[cfg(test)]
    pub fn key(&mut self, key: Key, view: &View, viewport: usize) -> Outcome {
        static DEFAULT: std::sync::LazyLock<Keymap> = std::sync::LazyLock::new(Keymap::default);
        self.bound_key(key, &DEFAULT, view, viewport)
    }

    pub fn bound_key(
        &mut self,
        key: Key,
        keymap: &Keymap,
        view: &View,
        viewport: usize,
    ) -> Outcome {
        self.bound_key_in_scope(key, keymap, view, viewport, false)
    }

    pub fn bound_key_in_scope(
        &mut self,
        key: Key,
        keymap: &Keymap,
        view: &View,
        viewport: usize,
        prefixed: bool,
    ) -> Outcome {
        let count = view.order.len();
        let delta = match keymap.select_in_scope(prefixed, &key) {
            None if matches!(key, Key::Escape) => return Outcome::Close,
            Some(SelectAction::Submit) => {
                return view
                    .order
                    .get(self.selected)
                    .map_or(Outcome::None, |&index| Outcome::Submit(index));
            }
            Some(SelectAction::Previous) => Some(-1),
            Some(SelectAction::Next) => Some(1),
            Some(SelectAction::PageUp) => Some(-10),
            Some(SelectAction::PageDown) => Some(10),
            Some(SelectAction::Home) => {
                self.move_to(0, view, viewport, false);
                None
            }
            Some(SelectAction::End) => {
                self.move_to(count.saturating_sub(1), view, viewport, false);
                None
            }
            None => {
                let before = self.filter.text().clone();
                self.filter.edit(key);
                if self.filter.text() != before {
                    self.selected = 0;
                    self.offset = 0;
                }
                None
            }
        };
        if let Some(delta) = delta
            && count > 0
        {
            let next = self.selected as isize + delta;
            let next = if next < 0 {
                count - 1
            } else if next as usize >= count {
                0
            } else {
                next as usize
            };
            self.move_to(next, view, viewport, true);
        }
        Outcome::None
    }

    pub fn move_to(&mut self, index: usize, view: &View, viewport: usize, center: bool) {
        self.selected = index;
        let rows = view.rows();
        let Some(row) = rows.iter().position(|row| *row == Row::Option(index)) else {
            return;
        };
        let max = rows.len().saturating_sub(viewport);
        let offset = if center {
            row.saturating_sub(viewport / 2)
        } else if row >= self.offset + viewport {
            row + 1 - viewport
        } else if row < self.offset {
            if index == 0 { 0 } else { row }
        } else {
            self.offset
        };
        self.offset = offset.min(max);
    }

    pub fn hit(&self, view: &View, panel_row: usize, viewport: usize) -> Option<usize> {
        let row = panel_row.checked_sub(LIST_TOP)?;
        if row >= viewport {
            return None;
        }
        match view.rows().get(self.offset + row)? {
            Row::Option(at) => Some(*at),
            _ => None,
        }
    }
}

pub(crate) const LIST_TOP: usize = 7;

pub(crate) struct Panel {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub lines: Vec<Line>,
    pub cursor: Option<(usize, usize)>,
}

impl Panel {
    /// Anchors the panel as a management page's sheet: at the sheet's origin, each row widened
    /// with the panel fill to the sheet's width and the rows extended to its height.
    pub(crate) fn paged(mut self, size: (usize, usize)) -> Self {
        let (x, y, width, height) = page_geometry(size);
        self.cursor = self.cursor.and_then(|(column, row)| {
            let col = column.saturating_sub(self.x);
            let row = row.saturating_sub(self.y);
            (col < width && row < height).then_some((x + col, y + row))
        });
        self.lines.truncate(height);
        if width != self.width {
            for line in &mut self.lines {
                let mut cells = terminal::cells(line, width.min(self.width));
                cells.resize(width, (style(TEXT, PANEL, false), " ".into()));
                *line = from_cells(line, cells);
            }
            self.width = width;
        }
        self.lines.resize_with(height, || row(width, Vec::new()));
        self.x = x;
        self.y = y;
        self
    }

    pub(crate) fn inspect(
        &mut self,
        size: (usize, usize),
        title: &str,
        subject: &str,
        fields: &[(&str, &str)],
    ) {
        let list = self.width;
        if self.lines.len() < 9 || size.0.saturating_sub(4) < list + 3 + INSET_RIGHT + PANE_MIN {
            return;
        }
        self.width = (size.0 - 4).min(list + 64);
        let mut rows = vec![
            vec![(0, title.to_owned(), style(INFO, PANEL, true))],
            Vec::new(),
        ];
        let room = self.width - list - 3 - INSET_RIGHT;
        let body = |text: &str, bold: bool| {
            terminal::wrap(&terminal::safe(text), room)
                .into_iter()
                .map(move |line| vec![(0, line, style(TEXT, PANEL, bold))])
        };
        rows.extend(body(subject, true).take(3));
        for (label, value) in fields.iter().filter(|(_, value)| !value.trim().is_empty()) {
            rows.push(Vec::new());
            rows.push(vec![(
                0,
                label.to_string(),
                style(crate::chrome::LABEL, PANEL, false),
            )]);
            rows.extend(body(value, false));
        }
        let height = (rows.len() + 3).min(size.1.saturating_sub(self.y));
        if self.lines.len() < height {
            self.lines.resize_with(height, || row(list, Vec::new()));
        }
        detail_pane(self, list, 2, rows);
        for line in self.lines.iter_mut().take(2) {
            *line = crate::chrome::line(std::mem::take(&mut line.spans), self.width, PANEL);
        }
    }

    pub(crate) fn centered(mut self, size: (usize, usize)) -> Self {
        let (x, y) = centered_origin(size, self.width, self.lines.len());
        self.cursor = self.cursor.map(|(column, row)| {
            (
                x + column.saturating_sub(self.x),
                y + row.saturating_sub(self.y),
            )
        });
        self.x = x;
        self.y = y;
        self
    }
}

pub(crate) fn page_geometry(size: (usize, usize)) -> (usize, usize, usize, usize) {
    crate::atelier::page_geometry(size)
}

pub(crate) fn pane(size: (usize, usize)) -> Option<usize> {
    let width = crate::atelier::page_geometry(size).2;
    (size.0 >= 114 && width >= 100).then(|| (width * 2 / 5).clamp(44, 64))
}

/// One row of a detail pane: cells at columns from the pane's text edge.
pub(crate) type PaneRow = Vec<(usize, String, ContentStyle)>;

/// Draws a page sheet's detail pane: from row `top` to the sheet's last row, right of the list
/// pane `left` cells wide, a hairline at the pane's edge and `rows` three cells in from it.
pub(crate) fn detail_pane(panel: &mut Panel, left: usize, top: usize, rows: Vec<PaneRow>) {
    let width = panel.width;
    let fill = style(TEXT, PANEL, false);
    let mut rows = rows.into_iter();
    for line in panel.lines.iter_mut().skip(top) {
        let mut cells = terminal::cells(line, width);
        for cell in cells.iter_mut().skip(left) {
            *cell = (fill, " ".into());
        }
        if let Some(cell) = cells.get_mut(left) {
            *cell = (style(crate::chrome::BORDER, PANEL, false), "│".into());
        }
        for (column, text, ink) in rows.next().unwrap_or_default() {
            let mut at = left + 3 + column;
            for grapheme in
                unicode_segmentation::UnicodeSegmentation::graphemes(text.as_str(), true)
            {
                let wide = terminal::cell_width(grapheme);
                if at + wide > width.saturating_sub(INSET_RIGHT) {
                    break;
                }
                cells[at] = (ink, grapheme.to_owned());
                for rest in 1..wide {
                    cells[at + rest] = (ink, String::new());
                }
                at += wide.max(1);
            }
        }
        *line = from_cells(line, cells);
    }
}

/// A line rebuilt from its cells, keeping the line's other fields.
fn from_cells(line: &Line, cells: Vec<(ContentStyle, String)>) -> Line {
    let mut spans: Vec<(ContentStyle, String)> = Vec::new();
    for (style, text) in cells.into_iter().filter(|(_, text)| !text.is_empty()) {
        match spans.last_mut() {
            Some((last, value)) if *last == style => value.push_str(&text),
            _ => spans.push((style, text)),
        }
    }
    Line {
        text: spans.iter().map(|(_, text)| text.as_str()).collect(),
        spans,
        ..line.clone()
    }
}

pub(crate) fn bounded_width(available: usize, max: usize) -> usize {
    (if available >= 3 {
        available - 2
    } else {
        available
    })
    .min(max)
}

pub(crate) fn bounded_height(available: usize, max: usize) -> usize {
    (if available >= 3 {
        available - 2
    } else {
        available
    })
    .min(max)
}

pub(crate) fn centered_origin(size: (usize, usize), width: usize, height: usize) -> (usize, usize) {
    (
        size.0.saturating_sub(width).div_ceil(2),
        size.1.saturating_sub(height).div_ceil(2),
    )
}

pub(crate) struct CompactOption {
    pub title: String,
    pub description: Option<String>,
    pub value: Option<(String, Color)>,
    pub detail: Option<String>,
}

impl From<String> for CompactOption {
    fn from(title: String) -> Self {
        Self {
            title,
            description: None,
            value: None,
            detail: None,
        }
    }
}

pub(crate) struct CompactPanel {
    pub panel: Panel,
    /// The option index on each selectable panel row, excluding inline details.
    pub options: Vec<(usize, usize)>,
    pub close_row: usize,
}

pub(crate) fn compact_geometry(size: (usize, usize)) -> (usize, usize, usize, usize) {
    let width = bounded_width(size.0, PANEL_WIDTH);
    let height = bounded_height(size.1, size.1);
    let (x, y) = centered_origin(size, width, height);
    (x, y, width, height)
}

pub(crate) fn compact_notice(text: &str, size: (usize, usize)) -> Vec<String> {
    let width = compact_geometry(size)
        .2
        .saturating_sub(INSET_RIGHT + 7)
        .max(1);
    terminal::wrap_words(text, width)
}

pub(crate) fn compact_panel(
    title: &str,
    options: &[CompactOption],
    selected: usize,
    empty: &str,
    footer: &[String],
    size: (usize, usize),
) -> CompactPanel {
    grouped_panel(title, options, &[], selected, empty, footer, size)
}

pub(crate) fn grouped_panel(
    title: &str,
    options: &[CompactOption],
    groups: &[String],
    selected: usize,
    empty: &str,
    footer: &[String],
    size: (usize, usize),
) -> CompactPanel {
    let (x, y, width, height) = compact_geometry(size);
    let right = width.saturating_sub(INSET_RIGHT + 1);
    let blank = || row(width, Vec::new());
    let mut lines = Vec::new();
    let mut hits = Vec::new();
    let header_pad = 2.min(height.saturating_sub(1 + options.len().clamp(1, 4) + footer.len()));
    lines.resize_with(header_pad, blank);
    if lines.len() < height {
        let esc = right.saturating_sub(3);
        let title = terminal::trim_cells(&terminal::safe(title), esc.saturating_sub(4));
        lines.push(row(
            width,
            vec![
                (3, title, style(TEXT, PANEL, true)),
                (esc, "esc".into(), style(SUBDUED, PANEL, false)),
            ],
        ));
    }

    let room = height.saturating_sub(lines.len());
    let minimum_options = options.len().clamp(1, 4).min(room);
    let footer_rows = footer.len().min(room.saturating_sub(minimum_options));
    let starts = |index: usize, first: usize| {
        groups
            .get(index)
            .is_some_and(|group| index == first || groups.get(index - 1) != Some(group))
    };
    let headings = (0..options.len()).filter(|index| starts(*index, 0)).count();
    let complete_rows = (options.len() + headings).max(1);
    let whitespace = room.saturating_sub(complete_rows + footer_rows).min(3);
    let option_rows = room.saturating_sub(footer_rows + whitespace);
    if whitespace > 0 {
        lines.push(blank());
    }
    let mut first = 0;
    if selected < options.len() {
        while first < selected
            && (first..=selected)
                .map(|index| 1 + usize::from(starts(index, first)))
                .sum::<usize>()
                > option_rows.max(1)
        {
            first += 1;
        }
    }
    if options.is_empty() && option_rows > 0 {
        lines.push(row(
            width,
            vec![(
                6,
                terminal::trim_cells(&terminal::safe(empty), right.saturating_sub(6)),
                style(SUBDUED, PANEL, false),
            )],
        ));
    } else {
        let end = first.saturating_add(option_rows).min(options.len());
        let detail_width = right.saturating_sub(6);
        let details = options[first..end]
            .iter()
            .map(|option| {
                option
                    .detail
                    .as_ref()
                    .map(|detail| terminal::wrap(&terminal::safe(detail), detail_width.max(1)))
            })
            .collect::<Vec<_>>();
        for (relative, option) in options[first..end].iter().enumerate() {
            let index = first + relative;
            let active = selected == index;
            let heading = groups.get(index).filter(|_| starts(index, first));
            if lines.len() + usize::from(heading.is_some()) + 1 + footer_rows > height {
                break;
            }
            if let Some(heading) = heading {
                lines.push(row(
                    width,
                    vec![(
                        3,
                        terminal::trim_cells(&terminal::safe(heading), right.saturating_sub(3)),
                        style(SUBDUED, PANEL, true),
                    )],
                ));
            }
            hits.push((lines.len(), index));
            lines.push(compact_option(width, right, option, active));
            if let Some(details) = &details[relative] {
                let budget = height.saturating_sub(
                    lines.len() + footer_rows + (end - index - 1) + usize::from(whitespace > 0),
                );
                for detail in details.iter().take(budget) {
                    lines.push(row(
                        width,
                        vec![(
                            6,
                            terminal::trim_cells(detail, detail_width),
                            style(crate::chrome::WARNING, PANEL, false),
                        )],
                    ));
                }
            }
        }
    }

    if footer_rows > 0 && whitespace > 1 {
        lines.push(blank());
    }
    for text in footer.iter().take(footer_rows) {
        lines.push(row(
            width,
            vec![(
                6,
                terminal::trim_cells(text, right.saturating_sub(6)),
                style(SUBDUED, PANEL, false),
            )],
        ));
    }
    let trailing = whitespace
        .saturating_sub(1)
        .saturating_sub(usize::from(footer_rows > 0));
    let padding = trailing.min(height.saturating_sub(lines.len()));
    lines.resize_with(lines.len() + padding, blank);
    CompactPanel {
        panel: Panel {
            x,
            y,
            width,
            lines,
            cursor: None,
        }
        .centered(size),
        options: hits,
        close_row: header_pad,
    }
}

fn compact_option(width: usize, right: usize, option: &CompactOption, active: bool) -> Line {
    let bg = if active { SELECTED } else { PANEL };
    let value = option
        .value
        .as_ref()
        .map(|(text, ink)| (terminal::trim_cells(text, right.saturating_sub(10)), *ink));
    let end = value.as_ref().map_or(right, |(text, _)| {
        right.saturating_sub(terminal::cell_width(text))
    });
    let text_end = end.saturating_sub(usize::from(value.is_some()));
    let title = terminal::trim_cells(&terminal::safe(&option.title), text_end.saturating_sub(6));
    let next = 6 + terminal::cell_width(&title);
    let mut cells = Vec::new();
    if active {
        cells.push((1, "▌".into(), style(crate::chrome::ACTIVE, bg, false)));
    }
    cells.push((6, title, style(TEXT, bg, active)));
    if let Some(description) = &option.description {
        let desc = terminal::trim_cells(
            &format!(" {}", terminal::safe(description)),
            text_end.saturating_sub(next),
        );
        cells.push((next, desc, style(SUBDUED, bg, false)));
    }
    if let Some((text, ink)) = value {
        cells.push((end, text, style(ink, bg, false)));
    }
    let mut line = row(width, cells);
    if active {
        for (style, _) in &mut line.spans {
            style.background_color = Some(SELECTED);
        }
    }
    line
}

pub(crate) fn palette_geometry(size: (usize, usize)) -> (usize, usize, usize, usize) {
    let width = bounded_width(size.0, PANEL_WIDTH);
    let height = bounded_height(size.1, 34);
    let (x, y) = centered_origin(size, width, height);
    (x, y, width, height)
}

pub(crate) fn palette_viewport(height: usize) -> usize {
    bounded_height(height, 34).saturating_sub(8)
}

pub(crate) fn dialog_viewport(size: (usize, usize), view: &View) -> usize {
    let height = size.1;
    let maximum = bounded_height(height, height).saturating_sub(LIST_TOP + 1);
    let rows = view.rows().len();
    let budget = (height / 2).saturating_sub(6);
    let tallest = if view.categories.iter().any(|category| !category.is_empty()) {
        5
    } else {
        1
    };
    rows.min(budget.max(tallest.min(height.saturating_sub(14))))
        .max(1)
        .min(maximum)
}

pub(crate) fn dialog_geometry(
    size: (usize, usize),
    viewport: usize,
) -> (usize, usize, usize, usize) {
    let width = bounded_width(size.0, PANEL_WIDTH);
    let height = bounded_height(size.1, LIST_TOP + viewport + 1);
    let (x, y) = centered_origin(size, width, height);
    (x, y, width, height)
}

/// A page sheet's list rows: every row the view has, up to the sheet's height less the list's
/// header and four rows for the hints under it.
fn page_viewport(size: (usize, usize), view: &View) -> usize {
    view.rows()
        .len()
        .min(page_geometry(size).3.saturating_sub(LIST_TOP + 5))
        .max(1)
}

pub(crate) fn viewport(layout: Layout, size: (usize, usize), view: &View) -> usize {
    match layout {
        Layout::Palette => palette_viewport(size.1),
        Layout::Dialog => dialog_viewport(size, view),
        Layout::Page => page_viewport(size, view),
    }
}

pub(crate) fn geometry(
    layout: Layout,
    size: (usize, usize),
    view: &View,
) -> (usize, usize, usize, usize) {
    match layout {
        Layout::Palette => palette_geometry(size),
        Layout::Dialog => dialog_geometry(size, dialog_viewport(size, view)),
        Layout::Page => {
            let (x, y, width, _) = page_geometry(size);
            (x, y, width, LIST_TOP + page_viewport(size, view) + 1)
        }
    }
}

pub(crate) fn search_field(
    lines: &mut Vec<Line>,
    (x, y, width): (usize, usize, usize),
    filter: &Editor,
    matches: usize,
) -> Option<(usize, usize)> {
    let right = width.saturating_sub(INSET_RIGHT + 1);
    lines.push(row(
        width,
        vec![
            (3, "━━━".into(), style(crate::chrome::ACTIVE, PANEL, false)),
            (
                6,
                "─".repeat(right.saturating_sub(6)),
                style(crate::chrome::BORDER, PANEL, false),
            ),
        ],
    ));
    lines.push(row(width, Vec::new()));
    let text = terminal::safe(&filter.text());
    let room = right.saturating_sub(6);
    let empty = text.is_empty();
    let value = if empty {
        "Search".to_owned()
    } else {
        terminal::trim_cells(&text, room)
    };
    let mut field = vec![
        (
            3,
            "▌".to_owned(),
            style(crate::chrome::ACTIVE, PANEL, false),
        ),
        (
            6,
            value,
            style(if empty { SUBDUED } else { TEXT }, PANEL, false),
        ),
    ];
    if !empty && matches > 0 {
        let count = format!("{matches} match{}", if matches == 1 { "" } else { "es" });
        if terminal::cell_width(&text) + count.len() + 2 <= room {
            field.push((right - count.len(), count, style(SUBDUED, PANEL, false)));
        }
    }
    let cursor =
        (!empty && width > 6).then(|| (x + 6 + filter.cursor_cells().min(room), y + lines.len()));
    lines.push(inset_well(width, field));
    lines.push(row(width, Vec::new()));
    cursor
}

fn inset_well(width: usize, field: Vec<(usize, String, ContentStyle)>) -> Line {
    let right = width.saturating_sub(INSET_RIGHT + 1);
    let line = row(width, field);
    let mut cells = terminal::cells(&line, width);
    for (ink, _) in cells.iter_mut().take(right + 1).skip(3) {
        ink.background_color = Some(crate::chrome::BAND);
    }
    from_cells(&line, cells)
}

pub(crate) fn select_panel(
    title: &str,
    select: &Select,
    options: &[SelectOption],
    view: &View,
    size: (usize, usize),
    layout: Layout,
) -> Panel {
    let (x, y, width, height) = geometry(layout, size, view);
    let viewport = viewport(layout, size, view);
    let blank = || row(width, Vec::new());
    let mut lines = vec![blank(), blank()];
    let content = width.saturating_sub(1);
    let mut header = vec![(3, title.to_owned(), style(TEXT, PANEL, true))];
    header.push((
        content.saturating_sub(INSET_RIGHT + 3),
        "esc".into(),
        style(SUBDUED, PANEL, false),
    ));
    if layout == Layout::Palette && !view.order.is_empty() {
        let position = format!("{} / {}", select.selected + 1, view.order.len());
        let at = content.saturating_sub(INSET_RIGHT + 6 + position.len());
        if at > terminal::cell_width(title) + 4 {
            header.insert(1, (at, position, style(INFO, PANEL, false)));
        }
    }
    lines.push(row(width, header));
    let cursor = search_field(&mut lines, (x, y, width), &select.filter, view.order.len());
    if view.order.is_empty() {
        let message = if select.filter.text().is_empty() {
            "No items available"
        } else {
            "No results found"
        };
        lines.push(inset_well(
            width,
            vec![(
                6,
                terminal::trim_cells(message, width.saturating_sub(6 + INSET_RIGHT)),
                style(SUBDUED, PANEL, false),
            )],
        ));
    } else {
        let rows = view.rows();
        for at in select.offset..select.offset + viewport {
            lines.push(match rows.get(at) {
                Some(Row::Section) => row(
                    width,
                    view.section
                        .iter()
                        .map(|(_, title)| (3, title.clone(), style(INFO, PANEL, true)))
                        .collect(),
                ),
                Some(Row::Heading(group)) => row(
                    width,
                    vec![(
                        3,
                        crate::chrome::small_caps(&view.categories[*group]),
                        style(crate::chrome::LABEL, PANEL, false),
                    )],
                ),
                Some(Row::Option(index)) => {
                    let option = &options[view.order[*index]];
                    let (list_content, list_right) = if layout == Layout::Page {
                        pane(size).map_or((content, content.saturating_sub(INSET_RIGHT)), |list| {
                            (list, list.saturating_sub(1))
                        })
                    } else {
                        (content, content.saturating_sub(INSET_RIGHT))
                    };
                    option_row(
                        width,
                        list_content,
                        list_right,
                        option,
                        *index == select.selected,
                        &select.filter.text(),
                    )
                }
                _ => blank(),
            });
        }
    }
    while lines.len() < height {
        lines.push(blank());
    }
    lines.truncate(height);
    if let Some(last) = lines.last_mut()
        && height > LIST_TOP + viewport
    {
        let action = if layout == Layout::Palette {
            "run"
        } else {
            "select"
        };
        let mut hints = Vec::new();
        let mut at = 3;
        for (key, verb) in [("↑↓", "move"), ("enter", action), ("esc", "close")] {
            let end = at + terminal::cell_width(key) + 1 + verb.len();
            if end > width.saturating_sub(INSET_RIGHT) {
                break;
            }
            if at > 3 {
                hints.push((
                    at - 3,
                    " · ".into(),
                    style(crate::chrome::LABEL, PANEL, false),
                ));
            }
            hints.push((at, key.into(), style(TEXT, PANEL, true)));
            hints.push((end - verb.len(), verb.into(), style(SUBDUED, PANEL, false)));
            at = end + 3;
        }
        *last = row(width, hints);
    }
    Panel {
        x,
        y,
        width,
        lines,
        cursor: cursor.filter(|(_, row)| *row < y + height && width > 6),
    }
}

/// The title's cells with the letters a typed query matched, in order, bold cobalt.
fn matched(
    title: &str,
    query: &str,
    ink: Color,
    bg: Color,
    bold: bool,
) -> Vec<(String, ContentStyle)> {
    let mut wanted = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .peekable();
    title
        .chars()
        .map(|glyph| {
            let hit = wanted
                .peek()
                .is_some_and(|next| glyph.to_lowercase().next() == Some(*next));
            if hit {
                wanted.next();
            }
            (
                glyph.to_string(),
                if hit {
                    style(INFO, bg, true)
                } else {
                    style(ink, bg, bold)
                },
            )
        })
        .collect()
}

/// A list row: the selected one on the raised band behind a cobalt `▌`, the title with the typed
/// letters in bold cobalt, the description in its own column and the key or status at the right.
fn option_row(
    width: usize,
    content: usize,
    right: usize,
    option: &SelectOption,
    active: bool,
    query: &str,
) -> Line {
    let bg = if active { SELECTED } else { PANEL };
    let title_fg = if option.current { INFO } else { TEXT };
    let footer = terminal::trim_cells(&terminal::safe(&option.footer), right.saturating_sub(8));
    let footer_at = right.saturating_sub(terminal::cell_width(&footer));
    let title = terminal::trim_cells(
        &truncate(&terminal::safe(&option.title), 61),
        footer_at.saturating_sub(6 + usize::from(!footer.is_empty())),
    );
    let mut cells = Vec::new();
    if active {
        cells.push((1, "▌".to_owned(), style(crate::chrome::ACTIVE, bg, false)));
    }
    if option.current {
        cells.push((3, "●".into(), style(INFO, bg, false)));
    }
    let mut at = 6;
    for (glyph, ink) in matched(&title, query, title_fg, bg, active) {
        let cells_wide = terminal::cell_width(&glyph);
        cells.push((at, glyph, ink));
        at += cells_wide;
    }
    if let Some(description) = &option.description {
        let start = (at + 2).max(content * 2 / 5);
        let room = footer_at.saturating_sub(start + 1);
        let text = terminal::trim_cells(&terminal::safe(description), room);
        if !text.is_empty() {
            cells.push((start, text, style(SUBDUED, bg, false)));
        }
    }
    if !footer.is_empty() {
        cells.push((footer_at, footer, style(SUBDUED, bg, false)));
    }
    let mut line = row(width, cells);
    if active {
        for (span, _) in &mut line.spans {
            span.background_color = Some(SELECTED);
        }
    }
    line
}

pub(crate) fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut kept = text
        .chars()
        .take(limit.saturating_sub(1))
        .collect::<String>();
    kept.push('…');
    kept
}

pub(crate) fn row(width: usize, cells: Vec<(usize, String, ContentStyle)>) -> Line {
    let fill = style(TEXT, PANEL, false);
    let mut spans = Vec::new();
    let mut at = 0;
    for (column, text, style) in cells {
        if column >= width {
            break;
        }
        if column > at {
            spans.push((fill, " ".repeat(column - at)));
            at = column;
        }
        let text = terminal::trim_cells(&text, width - at);
        at += terminal::cell_width(&text);
        spans.push((style, text));
    }
    if at < width {
        spans.push((fill, " ".repeat(width - at)));
    }
    let mut line = Line::new(
        spans
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<String>(),
        terminal::Ink::Composer,
    );
    line.spans = spans;
    line
}

const CHROME_CONNECTION: [&str; 4] = [
    "In chrome://extensions, turn on Developer mode and use Load unpacked to select ycoding-chrome-extension beside ycoding. Reload the extension after an update if it still shows the old popup.",
    "Open the YCoding Interaction popup and review the scope before Connect. It pairs this Chrome profile automatically and allows routine control of new background tabs. Including this tab is optional.",
    "Chrome reconnects on its own. Use Revoke routine access to return to per-tab approval, or Forget this profile to disconnect it. Previously paired profiles must opt in.",
    "Connecting needs the signed macOS package with YCoding listening on 127.0.0.1. For a missing native host, a same-version ycoding update repairs registration. Site permissions and irreversible-action confirmation still apply.",
];

pub(crate) fn chrome_panel(scroll: usize, size: (usize, usize)) -> Panel {
    let (x, _, width, _) = palette_geometry(size);
    let body = chrome_body(width);
    let viewport = chrome_viewport(size, body.len());
    let mut lines = vec![row(
        width,
        vec![
            (3, "Chrome connection".into(), style(TEXT, PANEL, true)),
            (
                width.saturating_sub(1 + INSET_RIGHT + 3),
                "esc".into(),
                style(SUBDUED, PANEL, false),
            ),
        ],
    )];
    lines.extend(
        body.into_iter()
            .skip(scroll)
            .take(viewport)
            .map(|text| row(width, vec![(4, text, style(TEXT, PANEL, false))])),
    );
    lines.push(row(
        width,
        vec![(
            4,
            "Page Up/Page Down scroll · Escape close".into(),
            style(SUBDUED, PANEL, false),
        )],
    ));
    lines.truncate(bounded_height(size.1, size.1));
    Panel {
        x,
        y: 0,
        width,
        lines,
        cursor: None,
    }
    .centered(size)
}

pub(crate) fn chrome_scroll(scroll: usize, down: bool, size: (usize, usize)) -> usize {
    let rows = chrome_body(palette_geometry(size).2).len();
    let viewport = chrome_viewport(size, rows);
    if down {
        return (scroll + viewport).min(rows.saturating_sub(viewport));
    }
    scroll.saturating_sub(viewport)
}

fn chrome_body(width: usize) -> Vec<String> {
    CHROME_CONNECTION
        .iter()
        .flat_map(|paragraph| crate::projects::wrap(paragraph, width.saturating_sub(8)))
        .collect()
}

fn chrome_viewport(size: (usize, usize), rows: usize) -> usize {
    rows.min(bounded_height(size.1, size.1).saturating_sub(2))
}

pub(crate) fn overlay(frame: &mut Frame, panel: Panel) {
    lay(frame, panel, true);
}

pub(crate) fn sheet(frame: &mut Frame, panel: Panel) {
    lay(frame, panel, false);
}

pub(crate) fn repair_edges(
    cells: &mut [(ContentStyle, String)],
    area: std::ops::Range<usize>,
) -> std::ops::Range<usize> {
    let mut erased = area.clone();
    while erased.start > 0 && cells[erased.start].1.is_empty() {
        erased.start -= 1;
    }
    while cells
        .get(erased.end)
        .is_some_and(|(_, text)| text.is_empty())
    {
        erased.end += 1;
    }
    for edge in [erased.start..area.start, area.end..erased.end] {
        for (ink, text) in &mut cells[edge] {
            *ink = ContentStyle {
                background_color: ink.background_color,
                tint: ink.tint,
                backdrops: ink.backdrops,
                ..ContentStyle::default()
            };
            *text = " ".into();
        }
    }
    erased
}

pub(crate) fn overlaps(slice: &crate::graphics::Slice, area: &std::ops::Range<usize>) -> bool {
    let start = usize::from(slice.col);
    start < area.end && start + usize::from(slice.cols) > area.start
}

pub(crate) fn replace_row(
    base: &Line,
    width: usize,
    area: std::ops::Range<usize>,
    overlay: &Line,
    tint: Option<u8>,
) -> Line {
    let end = area.end.min(width);
    if area.start >= end {
        return base.clone();
    }
    let mut cells = terminal::cells(base, width);
    if let Some(alpha) = tint {
        for (ink, _) in &mut cells {
            ink.tint = alpha;
        }
    }
    let erased = repair_edges(&mut cells, area.start..end);
    terminal::visit_cells(overlay, end - area.start, |offset, ink, text| {
        cells[area.start + offset] = (ink, text.to_owned());
    });
    let mut line = from_cells(base, cells);
    line.links = line
        .links
        .drain(..)
        .flat_map(|link| {
            let left = link.cols.start..link.cols.end.min(erased.start);
            let right = link.cols.start.max(erased.end)..link.cols.end;
            [left, right]
                .into_iter()
                .filter(|cols| !cols.is_empty())
                .map(move |cols| terminal::LinkSpan {
                    cols,
                    url: link.url.clone(),
                })
        })
        .collect();
    line.images.retain(|slice| !overlaps(slice, &erased));
    line.mark = line.mark.filter(|mark| !overlaps(mark, &erased));
    line.skill_dollars
        .retain(|col| *col < width && !erased.contains(col));
    if erased.start == 0 && erased.end == width {
        line.hit = None;
        line.node = None;
    }
    if let terminal::SelectionArea::Text(range) = &mut line.selectable {
        if range.start >= erased.start && range.start < erased.end {
            range.start = erased.end.min(range.end);
        } else if range.start < erased.start && range.end > erased.start {
            range.end = erased.start;
        }
    }
    if !matches!(base.copy, terminal::CopyMeta::Normal)
        && erased.start < terminal::cell_width(&base.text)
    {
        line.copy = terminal::CopyMeta::Normal;
    }
    line
}

pub(crate) fn cover_row(line: &mut Line, width: usize, x: usize, overlay: &Line, cols: usize) {
    if cols == 0 || x >= width {
        return;
    }
    *line = replace_row(line, width, x..x.saturating_add(cols), overlay, None);
    line.node = None;
    line.hit = None;
    line.copy = terminal::CopyMeta::Normal;
    line.selectable = terminal::SelectionArea::None;
}

fn lay(frame: &mut Frame, panel: Panel, backdrop: bool) {
    let width = frame.width;
    for (index, line) in frame.lines.iter_mut().enumerate() {
        if backdrop {
            if line.spans.is_empty() {
                line.spans = terminal::cells(line, width);
            }
            for (ink, _) in &mut line.spans {
                ink.backdrops = ink.backdrops.saturating_add(1);
            }
        }
        line.hit = None;
        line.images.clear();
        line.mark = None;
        if let Some(panel_line) = index
            .checked_sub(panel.y)
            .and_then(|at| panel.lines.get(at))
        {
            cover_row(line, width, panel.x, panel_line, panel.width);
        }
    }
    frame.cursor = panel.cursor.and_then(|(column, row)| {
        (column < width && row < frame.lines.len()).then_some((column as u16, row as u16))
    });
}

pub(crate) fn shaded(mut style: ContentStyle) -> ContentStyle {
    if style.tint != 0 {
        style = dim_by(style, u16::from(style.tint));
    }
    for _ in 0..style.backdrops {
        style = dim_by(style, BACKDROP_ALPHA);
    }
    style
}

pub(crate) fn dim_by(mut style: ContentStyle, alpha: u16) -> ContentStyle {
    let scale = |color: Option<Color>| match color.map(Color::dark) {
        Some(Color::Rgb { r, g, b }) => {
            let f = |v: u8| ((u16::from(v) * (255 - alpha) + 127) / 255) as u8;
            Some(Color::Rgb {
                r: f(r),
                g: f(g),
                b: f(b),
            })
        }
        other => other,
    };
    style.foreground_color = scale(style.foreground_color);
    style.background_color = scale(style.background_color);
    style
}

pub(crate) mod keys {
    use super::{
        INFO, INSET_RIGHT, PANEL, PANEL_WIDTH, Panel, SELECTED, SUBDUED, TEXT, bounded_height,
        bounded_width, centered_origin, row, style,
    };
    use crate::chrome::{ACTIVE, LABEL, small_caps};
    use crate::keymap::{Keymap, KeysAction};
    use crate::terminal::{self, Key, Line};

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct Entry {
        pub key: char,
        pub accelerator: Option<String>,
        pub label: &'static str,
        pub category: &'static str,
        pub action: KeysAction,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct State {
        pub selected: usize,
        pub offset: usize,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Outcome {
        None,
        Close,
        Invoke(KeysAction),
    }

    fn category(action: KeysAction) -> &'static str {
        match action {
            KeysAction::Board | KeysAction::Focus | KeysAction::Timeline => "Views",
            KeysAction::Sessions
            | KeysAction::Projects
            | KeysAction::Team
            | KeysAction::Subagents
            | KeysAction::Shells
            | KeysAction::Context
            | KeysAction::Usage
            | KeysAction::Inbox
            | KeysAction::Meetings
            | KeysAction::Voice => "Workspace",
            KeysAction::Settings
            | KeysAction::Dots
            | KeysAction::Monitor
            | KeysAction::Scrap
            | KeysAction::ToggleImages
            | KeysAction::Screens
            | KeysAction::Companion => "Terminal & System",
        }
    }

    fn requires_session(action: KeysAction) -> bool {
        matches!(
            action,
            KeysAction::Board | KeysAction::Focus | KeysAction::Timeline | KeysAction::Context
        )
    }

    pub(crate) fn entries(keymap: &Keymap, in_session: bool) -> Vec<Entry> {
        keymap
            .keys_pane_hints()
            .into_iter()
            .filter(|(hint, _)| in_session || !requires_session(hint.action))
            .map(|(hint, accelerator)| Entry {
                key: hint.key,
                accelerator,
                label: hint.label,
                category: category(hint.action),
                action: hint.action,
            })
            .collect()
    }

    fn viewport_height(size: (usize, usize), rows: usize) -> usize {
        let height = bounded_height(size.1, rows + 6);
        height.saturating_sub(6).max(1)
    }

    pub(crate) fn key(
        state: &mut State,
        entries: &[Entry],
        key: Key,
        size: (usize, usize),
    ) -> Outcome {
        if entries.is_empty() {
            return if matches!(key, Key::Escape) {
                Outcome::Close
            } else {
                Outcome::None
            };
        }
        let count = entries.len();
        state.selected = state.selected.min(count - 1);
        let page = viewport_height(size, count);
        match key {
            Key::Escape => return Outcome::Close,
            Key::Enter => return Outcome::Invoke(entries[state.selected].action),
            Key::Up => {
                state.selected = if state.selected == 0 {
                    count - 1
                } else {
                    state.selected - 1
                };
            }
            Key::Down => {
                state.selected = (state.selected + 1) % count;
            }
            Key::PageUp => state.selected = state.selected.saturating_sub(page),
            Key::PageDown => state.selected = (state.selected + page).min(count - 1),
            Key::Home => state.selected = 0,
            Key::End => state.selected = count - 1,
            Key::Char(ch) => {
                let lower = ch.to_ascii_lowercase();
                if let Some(entry) = entries.iter().find(|entry| entry.key == lower) {
                    return Outcome::Invoke(entry.action);
                }
            }
            _ => {}
        }
        if state.selected < state.offset {
            state.offset = state.selected;
        } else if state.selected >= state.offset + page {
            state.offset = state.selected + 1 - page;
        }
        Outcome::None
    }

    #[derive(Clone, Copy)]
    enum BodyRow {
        Blank,
        Category(&'static str),
        Entry(usize),
    }

    pub(crate) fn panel(state: &State, entries: &[Entry], size: (usize, usize)) -> Panel {
        let width = bounded_width(size.0, PANEL_WIDTH.min(72));
        let mut body_rows = Vec::new();
        let mut last_cat: Option<&'static str> = None;
        for (index, entry) in entries.iter().enumerate() {
            if last_cat != Some(entry.category) {
                if last_cat.is_some() {
                    body_rows.push(BodyRow::Blank);
                }
                body_rows.push(BodyRow::Category(entry.category));
                last_cat = Some(entry.category);
            }
            body_rows.push(BodyRow::Entry(index));
        }

        let height = bounded_height(size.1, body_rows.len() + 6);
        let (x, y) = centered_origin(size, width, height);
        let blank = || row(width, Vec::new());
        let mut lines = vec![blank()];
        let content = width.saturating_sub(1);
        lines.push(row(
            width,
            vec![
                (3, "Shortcuts".into(), style(TEXT, PANEL, true)),
                (
                    content.saturating_sub(INSET_RIGHT + 3),
                    "esc".into(),
                    style(SUBDUED, PANEL, false),
                ),
            ],
        ));
        lines.push(blank());

        let selected_row = body_rows
            .iter()
            .position(|row_spec| matches!(row_spec, BodyRow::Entry(idx) if *idx == state.selected))
            .unwrap_or(0);
        let viewport = height.saturating_sub(5).max(1);
        let start = if selected_row >= viewport {
            selected_row + 1 - viewport
        } else {
            0
        };

        for row_spec in body_rows.iter().skip(start).take(viewport) {
            match *row_spec {
                BodyRow::Blank => lines.push(blank()),
                BodyRow::Category(category) => lines.push(row(
                    width,
                    vec![(3, small_caps(category), style(LABEL, PANEL, false))],
                )),
                BodyRow::Entry(index) => {
                    let entry = &entries[index];
                    let active = index == state.selected;
                    let bg = if active { SELECTED } else { PANEL };
                    let mut cells = Vec::new();
                    if active {
                        cells.push((1, "▌".into(), style(ACTIVE, bg, true)));
                    }
                    let quick = entry.key.to_string();
                    let label_col = 8;
                    let right_text = entry
                        .accelerator
                        .as_deref()
                        .map(|accel| {
                            terminal::trim_cells(accel, width.saturating_sub(label_col + 16))
                        })
                        .unwrap_or_default();
                    let right_col = content
                        .saturating_sub(INSET_RIGHT + terminal::cell_width(&right_text))
                        .max(label_col + 2);
                    cells.push((3, quick, style(INFO, bg, true)));
                    cells.push((
                        label_col,
                        terminal::trim_cells(entry.label, right_col.saturating_sub(label_col + 1)),
                        style(TEXT, bg, active),
                    ));
                    if !right_text.is_empty() && right_col > label_col + 2 {
                        cells.push((right_col, right_text, style(SUBDUED, bg, false)));
                    }
                    let mut line = row(width, cells);
                    if active {
                        let painted = terminal::cells(&line, width)
                            .into_iter()
                            .map(|(mut cell_style, ch)| {
                                cell_style.background_color = Some(SELECTED);
                                (cell_style, ch)
                            })
                            .collect();
                        line = super::from_cells(&line, painted);
                    }
                    lines.push(line);
                }
            }
        }

        while lines.len() < height.saturating_sub(1) {
            lines.push(blank());
        }
        lines.truncate(height.saturating_sub(1));
        lines.push(row(
            width,
            vec![(
                3,
                terminal::trim_cells(
                    "↑↓ move · ↵ select · key invoke · esc close",
                    width.saturating_sub(6),
                ),
                style(SUBDUED, PANEL, false),
            )],
        ));
        if lines.is_empty() {
            lines.push(Line::new("", terminal::Ink::Normal));
        }

        Panel {
            x,
            y,
            width,
            lines,
            cursor: None,
        }
    }
}

pub(crate) mod scrap {
    use super::{
        INSET_RIGHT, PANEL, PANEL_WIDTH, Panel, SUBDUED, TEXT, bounded_height, bounded_width,
        centered_origin, row, style,
    };
    use crate::chrome::{LABEL, PLACEHOLDER, SUCCESS};
    use crate::terminal::{self, Key};
    #[cfg(test)]
    use crate::terminal::{Frame, Ink, Line};

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct State {
        workspace: String,
        lines: Vec<String>,
        row: usize,
        col: usize,
        scroll: usize,
        dirty: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Outcome {
        None,
        Changed,
        Close,
    }

    fn char_len(text: &str) -> usize {
        text.chars().count()
    }

    fn byte_index(text: &str, char_col: usize) -> usize {
        text.char_indices()
            .nth(char_col)
            .map_or(text.len(), |(idx, _)| idx)
    }

    impl State {
        pub(crate) fn open(workspace: impl Into<String>, initial: &str) -> Self {
            let lines: Vec<String> = if initial.is_empty() {
                vec![String::new()]
            } else {
                initial.split('\n').map(str::to_owned).collect()
            };
            let row = lines.len().saturating_sub(1);
            let col = char_len(&lines[row]);
            Self {
                workspace: workspace.into(),
                lines,
                row,
                col,
                scroll: 0,
                dirty: false,
            }
        }

        pub(crate) fn workspace(&self) -> &str {
            &self.workspace
        }

        pub(crate) fn text(&self) -> String {
            self.lines.join("\n")
        }

        pub(crate) fn dirty(&self) -> bool {
            self.dirty
        }

        pub(crate) fn mark_saved(&mut self) {
            self.dirty = false;
        }

        pub(crate) fn key(&mut self, key: Key, size: (usize, usize)) -> Outcome {
            let mut changed = false;
            match key {
                Key::Escape => return Outcome::Close,
                Key::Char(ch) => {
                    let line = &mut self.lines[self.row];
                    let idx = byte_index(line, self.col);
                    line.insert(idx, ch);
                    self.col += 1;
                    changed = true;
                }
                Key::Enter | Key::Newline => {
                    let idx = byte_index(&self.lines[self.row], self.col);
                    let tail = self.lines[self.row].split_off(idx);
                    self.row += 1;
                    self.lines.insert(self.row, tail);
                    self.col = 0;
                    changed = true;
                }
                Key::Backspace => {
                    if self.col > 0 {
                        let line = &mut self.lines[self.row];
                        let start = byte_index(line, self.col - 1);
                        let end = byte_index(line, self.col);
                        line.replace_range(start..end, "");
                        self.col -= 1;
                        changed = true;
                    } else if self.row > 0 {
                        let tail = self.lines.remove(self.row);
                        self.row -= 1;
                        self.col = char_len(&self.lines[self.row]);
                        self.lines[self.row].push_str(&tail);
                        changed = true;
                    }
                }
                Key::Delete => {
                    let len = char_len(&self.lines[self.row]);
                    if self.col < len {
                        let line = &mut self.lines[self.row];
                        let start = byte_index(line, self.col);
                        let end = byte_index(line, self.col + 1);
                        line.replace_range(start..end, "");
                        changed = true;
                    } else if self.row + 1 < self.lines.len() {
                        let next = self.lines.remove(self.row + 1);
                        self.lines[self.row].push_str(&next);
                        changed = true;
                    }
                }
                Key::Left => {
                    if self.col > 0 {
                        self.col -= 1;
                    } else if self.row > 0 {
                        self.row -= 1;
                        self.col = char_len(&self.lines[self.row]);
                    }
                }
                Key::Right => {
                    let len = char_len(&self.lines[self.row]);
                    if self.col < len {
                        self.col += 1;
                    } else if self.row + 1 < self.lines.len() {
                        self.row += 1;
                        self.col = 0;
                    }
                }
                Key::Up => {
                    if self.row > 0 {
                        self.row -= 1;
                        self.col = self.col.min(char_len(&self.lines[self.row]));
                    }
                }
                Key::Down => {
                    if self.row + 1 < self.lines.len() {
                        self.row += 1;
                        self.col = self.col.min(char_len(&self.lines[self.row]));
                    }
                }
                Key::Home => self.col = 0,
                Key::End => self.col = char_len(&self.lines[self.row]),
                Key::Paste(text) => {
                    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                    if !normalized.is_empty() {
                        let parts: Vec<&str> = normalized.split('\n').collect();
                        let idx = byte_index(&self.lines[self.row], self.col);
                        let tail = self.lines[self.row].split_off(idx);
                        self.lines[self.row].push_str(parts[0]);
                        if parts.len() == 1 {
                            self.col += char_len(parts[0]);
                            self.lines[self.row].push_str(&tail);
                        } else {
                            for part in &parts[1..parts.len() - 1] {
                                self.row += 1;
                                self.lines.insert(self.row, (*part).to_owned());
                            }
                            let last = parts[parts.len() - 1];
                            self.row += 1;
                            self.lines.insert(self.row, format!("{last}{tail}"));
                            self.col = char_len(last);
                        }
                        changed = true;
                    }
                }
                _ => {}
            }
            let viewport = bounded_height(size.1, 18).saturating_sub(7).max(1);
            if self.row < self.scroll {
                self.scroll = self.row;
            } else if self.row >= self.scroll + viewport {
                self.scroll = self.row + 1 - viewport;
            }
            if changed {
                self.dirty = true;
                Outcome::Changed
            } else {
                Outcome::None
            }
        }

        pub(crate) fn panel(&self, size: (usize, usize)) -> Panel {
            let width = bounded_width(size.0, PANEL_WIDTH.min(86));
            let height = bounded_height(size.1, 18);
            let (x, y) = centered_origin(size, width, height);
            let blank = || row(width, Vec::new());
            let content = width.saturating_sub(1);

            let mut lines = vec![blank()];
            lines.push(row(
                width,
                vec![
                    (3, "Scrap".into(), style(TEXT, PANEL, true)),
                    (
                        content.saturating_sub(INSET_RIGHT + 3),
                        "esc".into(),
                        style(SUBDUED, PANEL, false),
                    ),
                ],
            ));
            let rule = |left: &str, right: &str| {
                row(
                    width,
                    vec![(
                        2,
                        format!("{left}{}{right}", "─".repeat(width.saturating_sub(6))),
                        style(SUCCESS, PANEL, false),
                    )],
                )
            };
            lines.push(rule("┌", "┐"));
            let body_top = lines.len();
            let viewport = height.saturating_sub(body_top + 4).max(1);
            let edge = (2, "│".to_owned(), style(SUCCESS, PANEL, false));
            let far = (
                width.saturating_sub(3),
                "│".to_owned(),
                style(SUCCESS, PANEL, false),
            );
            let inner = width.saturating_sub(10).max(1);
            let is_empty = self.lines.len() == 1 && self.lines[0].is_empty();
            if is_empty {
                lines.push(row(
                    width,
                    vec![
                        edge.clone(),
                        (
                            4,
                            terminal::trim_cells("Scratch notes…", inner),
                            style(PLACEHOLDER, PANEL, false),
                        ),
                        far.clone(),
                    ],
                ));
            } else {
                for line in self.lines.iter().skip(self.scroll).take(viewport) {
                    lines.push(row(
                        width,
                        vec![
                            edge.clone(),
                            (
                                4,
                                terminal::trim_cells(line, inner),
                                style(TEXT, PANEL, false),
                            ),
                            far.clone(),
                        ],
                    ));
                }
            }

            while lines.len() < body_top + viewport {
                lines.push(row(width, vec![edge.clone(), far.clone()]));
            }
            lines.truncate(body_top + viewport);
            lines.push(rule("└", "┘"));
            lines.push(row(
                width,
                vec![(
                    3,
                    terminal::trim_cells(&self.workspace, width.saturating_sub(6)),
                    style(LABEL, PANEL, false),
                )],
            ));
            lines.push(row(
                width,
                vec![(
                    3,
                    terminal::trim_cells("↑↓←→ edit · esc close (draft saved)", inner),
                    style(SUBDUED, PANEL, false),
                )],
            ));

            let cursor_y = y + body_top + self.row.saturating_sub(self.scroll);
            let prefix = &self.lines[self.row][..byte_index(&self.lines[self.row], self.col)];
            let cursor_x = x + 4 + terminal::cell_width(prefix).min(inner.saturating_sub(1));

            Panel {
                x,
                y,
                width,
                lines,
                cursor: Some((cursor_x, cursor_y.min(y + height.saturating_sub(2)))),
            }
        }

        #[cfg(test)]
        pub(crate) fn frame(&self, size: (usize, usize)) -> Frame {
            let (width, height) = size;
            let mut frame = Frame {
                width,
                lines: vec![Line::new("", Ink::Normal); height],
                cursor: None,
            };
            super::overlay(&mut frame, self.panel(size));
            frame
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Frame, Ink};
    use crate::testing::{encode, fixture};

    #[test]
    fn compact_dialog_separates_heading_rows_and_footer() {
        for size in [(80, 24), (32, 12)] {
            let options = vec![CompactOption::from("Inspect request".to_owned())];
            let panel = compact_panel(
                "Pending decisions",
                &options,
                0,
                "Empty",
                &["Esc close".into()],
                size,
            );
            let heading = panel.close_row;
            let option = panel.options[0].0;
            let footer = panel
                .panel
                .lines
                .iter()
                .position(|line| line.text.contains("Esc close"))
                .unwrap();
            assert!(option > heading + 1, "{size:?}: no space after heading");
            assert!(footer > option + 1, "{size:?}: no space before footer");
            assert!(panel.panel.lines[heading + 1].text.trim().is_empty());
            let text = &panel.panel.lines[option].text;
            let start = text.find("Inspect request").unwrap();
            assert_eq!(terminal::cell_width(&text[..start]), 6);
            let mut frame = Frame {
                width: size.0,
                lines: vec![Line::new("", Ink::Normal); size.1],
                cursor: None,
            };
            let position = (panel.panel.x, panel.panel.y);
            overlay(&mut frame, panel.panel);
            let buffer = &crate::testing::draw(&frame, true);
            assert_eq!(
                buffer
                    .cell(((position.0 + 6) as u16, (position.1 + option) as u16))
                    .unwrap()
                    .symbol(),
                "I"
            );
        }
    }

    #[test]
    fn narrow_select_keeps_the_shortcut_and_keyboard_selection() {
        let options = vec![SelectOption {
            title: "Open the selected Session's full context breakdown".into(),
            description: Some("Inspect usage and model metadata".into()),
            category: "Session".into(),
            keywords: String::new(),
            footer: "⌃x c".into(),
            current: false,
        }];
        let select = Select::default();
        let view = View::new(&options, "");
        let size = (32, 24);
        let panel = select_panel("Commands", &select, &options, &view, size, Layout::Palette);
        let frame = Frame {
            width: size.0,
            lines: panel.lines,
            cursor: None,
        };
        let buffer = &crate::testing::draw(&frame, true);
        let row = (0..32)
            .map(|x| buffer.cell((x, 10)).unwrap().symbol())
            .collect::<String>();
        assert!(row.contains("Open the selec…"), "{row}");
        assert!(row.ends_with("⌃x c      "), "{row}");
        assert_eq!(buffer.cell((1, 10)).unwrap().symbol(), "▌");
        assert_eq!(select.hit(&view, 10, palette_viewport(size.1)), Some(0));
        let mut select = select;
        assert!(matches!(
            select.key(Key::Enter, &view, palette_viewport(size.1)),
            Outcome::Submit(0)
        ));
    }

    fn catalog(source: &str) -> Vec<SelectOption> {
        source
            .lines()
            .map(|line| {
                let fields = line.split('\t').collect::<Vec<_>>();
                SelectOption {
                    category: fields[0].into(),
                    title: fields[1].into(),
                    description: (!fields[2].is_empty()).then(|| fields[2].into()),
                    footer: fields[3].into(),
                    keywords: fields.get(4).copied().unwrap_or_default().into(),
                    current: false,
                }
            })
            .collect::<Vec<_>>()
    }

    fn render(source: &str, size: (usize, usize), keys: &[Key]) -> String {
        let options = catalog(source);
        let mut select = Select::default();
        for key in keys {
            let view = View::new(&options, &select.filter.text());
            select.key(key.clone(), &view, palette_viewport(size.1));
        }
        let view = View::new(&options, &select.filter.text());
        let mut frame = Frame {
            width: size.0,
            lines: (0..size.1).map(|_| Line::new("", Ink::Normal)).collect(),
            cursor: None,
        };
        let panel = select_panel("Commands", &select, &options, &view, size, Layout::Palette);
        overlay(&mut frame, panel);
        encode(&frame, palette_geometry(size))
    }

    fn typed(text: &str) -> Vec<Key> {
        text.chars().map(Key::Char).collect()
    }

    fn column(line: &Line, needle: &str) -> Option<usize> {
        line.text
            .find(needle)
            .map(|at| terminal::cell_width(&line.text[..at]))
    }

    #[test]
    fn signal_structure_palette_position() {
        let options = catalog(&fixture("palette-catalog-session.tsv"));
        let view = View::new(&options, "");
        let mut select = Select::default();
        select.key(Key::Down, &view, palette_viewport(50));
        let panel = select_panel(
            "Commands",
            &select,
            &options,
            &view,
            (110, 50),
            Layout::Palette,
        );
        assert!(
            panel.lines[2]
                .text
                .contains(&format!("2 / {}", view.order.len()))
        );
    }

    #[test]
    fn signal_selection_follows_navigation_and_search_recovers() {
        let options = catalog(&fixture("palette-catalog-session.tsv"));
        for size in [(32, 24), (110, 50)] {
            let mut select = Select::default();
            let draw = |select: &Select| {
                let view = View::new(&options, &select.filter.text());
                select_panel("Commands", select, &options, &view, size, Layout::Palette)
            };
            let press = |select: &mut Select, key| {
                let view = View::new(&options, &select.filter.text());
                select.key(key, &view, palette_viewport(size.1));
            };
            press(&mut select, Key::Down);
            let panel = draw(&select);
            let current = panel
                .lines
                .iter()
                .find(|line| column(line, "▌") == Some(1))
                .unwrap();
            let cells = terminal::cells(current, panel.width);
            assert!(cells[6].0.attributes.has(Attribute::Bold));
            assert_eq!(cells[1].0.foreground_color, Some(crate::chrome::ACTIVE));
            assert!(
                cells
                    .iter()
                    .all(|(ink, _)| ink.background_color == Some(SELECTED))
            );
            let hints = panel.lines.last().unwrap();
            assert!(
                terminal::cells(hints, panel.width)[3]
                    .0
                    .attributes
                    .has(Attribute::Bold)
            );
            assert!(hints.text.trim_end().ends_with(if size.0 == 32 {
                "enter run"
            } else {
                "esc close"
            }));
            for key in typed("zzqx") {
                press(&mut select, key);
            }
            let empty = draw(&select);
            let row = empty
                .lines
                .iter()
                .find(|line| line.text.contains("No results found"))
                .unwrap();
            assert_eq!(
                terminal::cells(row, empty.width)[6].0.background_color,
                Some(crate::chrome::BAND)
            );
            for _ in 0..4 {
                press(&mut select, Key::Backspace);
            }
            assert!(
                draw(&select)
                    .lines
                    .iter()
                    .any(|line| column(line, "▌") == Some(1))
            );
        }
    }

    #[test]
    fn centered_palette_preserves_backdrop_and_reference_cell_insets() {
        let source = fixture("palette-catalog-session.tsv");
        let options = catalog(&source);
        let size = (80, 24);
        let view = View::new(&options, "");
        let mut select = Select::default();
        let panel = select_panel("Commands", &select, &options, &view, size, Layout::Palette);
        assert_eq!(
            (panel.x, panel.y, panel.width, panel.lines.len()),
            (1, 1, 78, 22)
        );
        assert_eq!(column(&panel.lines[2], "Commands"), Some(3));
        assert!(panel.lines[2].text.trim_end().ends_with("esc"));
        assert_eq!(column(&panel.lines[5], "▌"), Some(3));
        assert_eq!(column(&panel.lines[5], "Search"), Some(6));
        assert!(
            !panel
                .lines
                .iter()
                .any(|line| line.text.contains("Suggested"))
        );
        assert_eq!(
            column(&panel.lines[8], &crate::chrome::small_caps("View")),
            Some(3)
        );
        assert_eq!(column(&panel.lines[10], "▌"), Some(1));
        assert_eq!(column(&panel.lines[10], "Board"), Some(6));
        assert!(
            terminal::cells(&panel.lines[10], 78)
                .iter()
                .all(|(style, _)| style.background_color == Some(SELECTED)),
            "the selected row is the raised band"
        );
        assert!(
            panel.lines.iter().all(|line| line
                .spans
                .iter()
                .all(|(style, _)| style.background_color != Some(FOCUSED))),
            "no row or chip is filled cobalt"
        );
        assert!(
            panel.lines[21]
                .text
                .contains("↑↓ move · enter run · esc close")
        );

        let mut frame = Frame {
            width: size.0,
            lines: (0..size.1)
                .map(|_| Line::new("background", Ink::Normal))
                .collect(),
            cursor: None,
        };
        overlay(&mut frame, panel);
        assert_eq!(frame.lines[0].text.trim_end(), "background");
        assert_eq!(frame.lines[23].text.trim_end(), "background");
        assert!(frame.lines[11].text.starts_with('b'));

        for _ in 0..30 {
            select.key(Key::Down, &view, palette_viewport(size.1));
        }
        let panel = select_panel("Commands", &select, &options, &view, size, Layout::Palette);
        assert!(panel.lines.iter().any(|line| {
            terminal::cells(line, panel.width)
                .iter()
                .all(|(style, _)| style.background_color == Some(SELECTED))
        }));
        assert_eq!(palette_geometry((204, 50)), (53, 8, 98, 34));
        assert_eq!(palette_geometry((50, 9)), (1, 1, 48, 7));
    }

    #[test]
    fn typed_letters_light_up_in_the_matching_titles() {
        let source = fixture("palette-catalog-session.tsv");
        let options = catalog(&source);
        let size = (110, 50);
        let mut select = Select::default();
        for key in typed("swse") {
            let view = View::new(&options, &select.filter.text());
            select.key(key, &view, palette_viewport(size.1));
        }
        let view = View::new(&options, &select.filter.text());
        let panel = select_panel("Commands", &select, &options, &view, size, Layout::Palette);
        assert!(panel.lines[5].text.contains("swse"));
        assert!(panel.lines[5].text.contains("match"));
        let row = panel
            .lines
            .iter()
            .find(|line| line.text.contains("Switch session"))
            .expect("the matching command");
        let lit = row
            .spans
            .iter()
            .filter(|(style, _)| {
                style.foreground_color == Some(INFO) && style.attributes.has(Attribute::Bold)
            })
            .map(|(_, text)| text.as_str())
            .collect::<String>();
        assert_eq!(lit.to_lowercase(), "swse");
    }

    #[test]
    fn palette_cells_match_the_bun_oracle() {
        let down = |n: usize| vec![Key::Down; n];
        let home = fixture("palette-catalog-home.tsv");
        let session = fixture("palette-catalog-session.tsv");
        type Case<'a> = (&'a str, &'a str, (usize, usize), Vec<Key>);
        let cases: Vec<Case> = vec![
            ("home-189x69", &home, (189, 69), vec![]),
            ("catalog-home-110x50", &home, (110, 50), vec![]),
            ("session-189x69", &session, (189, 69), vec![]),
            ("session-110x50", &session, (110, 50), vec![]),
            ("session-down1-189x69", &session, (189, 69), down(1)),
            ("session-down5-189x69", &session, (189, 69), down(5)),
            ("session-down12-189x69", &session, (189, 69), down(12)),
            ("session-down13-189x69", &session, (189, 69), down(13)),
            ("session-down14-189x69", &session, (189, 69), down(14)),
            ("session-down20-189x69", &session, (189, 69), down(20)),
            ("session-down50-189x69", &session, (189, 69), down(50)),
            ("session-down-1-189x69", &session, (189, 69), vec![Key::Up]),
            ("filter-mod-189x69", &session, (189, 69), typed("mod")),
            ("filter-none-110x50", &session, (110, 50), typed("zzqx")),
            ("filter-slash-189x69", &session, (189, 69), typed("/new")),
            ("filter-space-189x69", &session, (189, 69), typed("sw se")),
        ];
        let mut failures = Vec::new();
        for (name, source, size, keys) in cases {
            let expected = crate::testing::selection_fixture(&format!("palette-{name}.panel"));
            let actual = render(source, size, &keys);
            failures.extend(crate::testing::compare(name, &expected, &actual));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn keyboard_help_navigates_and_invokes_selected_or_quick_key() {
        let keymap = Keymap::new(&serde_json::json!({
            "dot_thread_list": "<leader>y",
        }));
        let entries = super::keys::entries(&keymap, true);
        let hints = keymap.keys_pane_hints();
        assert_eq!(entries.len(), hints.len());
        let unique_keys: std::collections::HashSet<char> =
            entries.iter().map(|entry| entry.key).collect();
        assert_eq!(unique_keys.len(), entries.len());
        assert!(
            entries
                .iter()
                .any(|entry| entry.action == crate::keymap::KeysAction::Board)
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.action == crate::keymap::KeysAction::Monitor)
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.action == crate::keymap::KeysAction::Scrap)
        );
        let dots = entries
            .iter()
            .find(|entry| entry.action == crate::keymap::KeysAction::Dots)
            .expect("Dot threads entry");
        assert_eq!(dots.key, 'd');
        assert_eq!(dots.accelerator.as_deref(), Some("⌃x y"));
        let usage = entries
            .iter()
            .find(|entry| entry.action == crate::keymap::KeysAction::Usage)
            .expect("Usage entry");
        assert_eq!(usage.key, 'u');
        assert_eq!(usage.accelerator, None);

        let sessionless = super::keys::entries(&keymap, false);
        assert!(sessionless.iter().all(|entry| !matches!(
            entry.action,
            crate::keymap::KeysAction::Board
                | crate::keymap::KeysAction::Focus
                | crate::keymap::KeysAction::Timeline
                | crate::keymap::KeysAction::Context
        )));
        assert!(
            sessionless
                .iter()
                .any(|entry| entry.action == crate::keymap::KeysAction::Usage)
        );

        let size = (90, 30);
        let mut state = super::keys::State::default();
        assert_eq!(
            super::keys::key(&mut state, &entries, Key::Down, size),
            super::keys::Outcome::None
        );
        assert_eq!(state.selected, 1);
        assert_eq!(
            super::keys::key(&mut state, &entries, Key::Enter, size),
            super::keys::Outcome::Invoke(entries[1].action)
        );
        assert_eq!(
            super::keys::key(&mut state, &entries, Key::Char('u'), size),
            super::keys::Outcome::Invoke(crate::keymap::KeysAction::Usage)
        );
        assert_eq!(
            super::keys::key(&mut state, &entries, Key::Escape, size),
            super::keys::Outcome::Close
        );

        let panel = super::keys::panel(&state, &entries, size);
        let text = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Shortcuts"));
        assert!(text.contains("▌"));
        assert!(text.contains("↑↓ move · ↵ select · key invoke · esc close"));
    }

    #[test]
    fn scrap_supports_typing_dismiss_and_workspace_draft_recovery() {
        let size = (80, 24);
        let mut scrap = super::scrap::State::open("/workspace/alpha", "");
        let empty_panel = scrap.panel(size);
        let empty_text = empty_panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(empty_text.contains("Scrap"));
        assert!(empty_text.contains("/workspace/alpha"));
        assert!(empty_text.contains("Scratch notes…"));
        assert!(empty_text.contains("┌") && empty_text.contains("└"));
        assert!(!empty_text.contains("~/code/ycoding"));

        for ch in "hello".chars() {
            assert_eq!(
                scrap.key(Key::Char(ch), size),
                super::scrap::Outcome::Changed
            );
        }
        assert_eq!(scrap.key(Key::Enter, size), super::scrap::Outcome::Changed);
        assert_eq!(
            scrap.key(Key::Paste("line 2\nสวัสดี".into()), size),
            super::scrap::Outcome::Changed
        );
        assert_eq!(scrap.text(), "hello\nline 2\nสวัสดี");
        assert!(scrap.dirty());
        assert_eq!(scrap.key(Key::Escape, size), super::scrap::Outcome::Close);

        let saved = scrap.text();
        let reopened = super::scrap::State::open("/workspace/alpha", &saved);
        assert_eq!(reopened.text(), "hello\nline 2\nสวัสดี");
        let frame = reopened.frame(size);
        assert!(frame.cursor.is_some());
        let rendered = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains("hello"));
        assert!(rendered.contains("line 2"));
    }

    #[test]
    fn overlay_blocks_covered_metadata() {
        use crate::terminal::{CopyMeta, Hit, LinkSpan, SelectionArea};

        for compose in [overlay, sheet] {
            let mut base = Line::new("ab界xxxxx界xyz", Ink::Normal).action(Hit::Change {
                message: "msg_under".into(),
                path: None,
            });
            base.links = [0..2, 2..4, 4..9, 9..11, 11..14]
                .into_iter()
                .map(|cols| LinkSpan {
                    cols,
                    url: "https://example.org".into(),
                })
                .collect();
            base.copy = CopyMeta::SoftWrap { space: true };
            base.skill_dollars = vec![6];
            let mut frame = Frame {
                width: 14,
                lines: vec![base],
                cursor: Some((5, 0)),
            };
            compose(
                &mut frame,
                Panel {
                    x: 3,
                    y: 0,
                    width: 7,
                    lines: vec![row(7, vec![(1, "Done".into(), style(TEXT, PANEL, true))])],
                    cursor: None,
                },
            );
            let line = &frame.lines[0];
            assert_eq!(line.text, "ab  Done   xyz");
            assert!(line.hit.is_none() && frame.cursor.is_none());
            assert!((2..11).all(|x| line.link_at(x).is_none()));
            for x in [0, 13] {
                assert_eq!(line.link_at(x), Some("https://example.org"));
            }
            assert!(line.skill_dollars.is_empty());
            assert_eq!(line.copy, CopyMeta::Normal);
            assert_eq!(line.selectable, SelectionArea::None);
        }
    }

    #[test]
    fn overlay_neutralizes_wide_graphemes_straddling_modal_edges() {
        let mut frame = Frame {
            width: 20,
            lines: vec![Line::new("あいうえおかきくけこ", Ink::Normal)],
            cursor: None,
        };
        let panel = Panel {
            x: 3,
            y: 0,
            width: 10,
            lines: vec![row(10, vec![(1, "Modal".into(), style(TEXT, PANEL, true))])],
            cursor: None,
        };
        overlay(&mut frame, panel);
        assert_eq!(terminal::cell_width(&frame.lines[0].text), 20);
        let cells = terminal::cells(&frame.lines[0], 20);
        assert_eq!(cells[2].1, " ");
        assert_eq!(cells[13].1, " ");
        let modal: String = cells[4..9].iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(modal, "Modal");
    }

    #[test]
    fn inspector_fits_the_available_cells_without_taking_space_from_the_list() {
        for (cols, height, shown) in [
            (3, 9, false),
            (131, 9, false),
            (132, 8, false),
            (132, 9, true),
            (136, 9, true),
        ] {
            let mut panel = Panel {
                x: 0,
                y: 0,
                width: 98,
                lines: (0..height)
                    .map(|_| row(98, vec![(3, "Models".into(), style(TEXT, PANEL, true))]))
                    .collect(),
                cursor: None,
            };
            panel.inspect((cols, 24), "MODEL DETAILS", "Scripted fixture", &[]);
            assert_eq!(panel.width, if shown { cols - 4 } else { 98 });
            assert!(panel.lines.iter().all(|line| line.text.contains("Models")));
            assert_eq!(
                panel
                    .lines
                    .iter()
                    .any(|line| line.text.contains("MODEL DETAILS")),
                shown,
                "{cols} columns / {height} rows"
            );
        }
    }

    #[test]
    fn a_short_list_still_shows_every_detail_field() {
        let size = (140, 42);
        let options = ["Scripted fixture", "Scripted mini"].map(|title| SelectOption {
            title: title.into(),
            description: None,
            category: String::new(),
            keywords: String::new(),
            footer: String::new(),
            current: false,
        });
        let view = View::new(&options, "");
        let select = Select {
            filter: Default::default(),
            selected: 0,
            offset: 0,
        };
        let mut panel = select_panel(
            "Select model",
            &select,
            &options,
            &view,
            size,
            Layout::Dialog,
        );
        panel.inspect(
            size,
            "MODEL DETAILS",
            "Scripted fixture",
            &[
                ("PROVIDER", "fixture"),
                ("MODEL ID", "scripted"),
                ("CONTEXT", "200K"),
            ],
        );
        let text = panel
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("200K"), "{text}");
    }
}
