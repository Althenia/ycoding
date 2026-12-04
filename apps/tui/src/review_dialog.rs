//! Layout and hit targets for the pending decision editor.
use crate::{
    chrome,
    dialog::{self, CompactPanel, FOCUSED, FOCUSED_TEXT, PANEL, Panel, SUBDUED, TEXT, style},
    dock,
    session::{App, DecisionDraft},
    terminal::{self, Line},
};
use crossterm::style::{Color, ContentStyle};

type Cells = Vec<(usize, String, ContentStyle)>;

struct Description {
    rows: Vec<(String, ContentStyle)>,
    width: usize,
}

impl Description {
    fn push(&mut self, text: &str, ink: Color, bold: bool) {
        self.rows.extend(
            wrap(text, self.width)
                .into_iter()
                .map(|text| (text, style(ink, PANEL, bold))),
        );
    }

    fn section(&mut self, title: &str) {
        if !self.rows.is_empty() {
            self.push("", SUBDUED, false);
        }
        self.push(title, SUBDUED, true);
    }

    fn new(draft: &DecisionDraft, width: usize, full_title: Option<&str>) -> Self {
        let mut body = Self {
            rows: Vec::new(),
            width,
        };
        if let Some(title) = full_title {
            body.push(title, TEXT, true);
        }
        if let Some(field) = &draft.structured {
            for (index, line) in field.prompt().iter().enumerate() {
                body.push(line, TEXT, index == 0);
            }
        }
        let mut section = "";
        for (label, text) in &draft.request.detail {
            if section != *label {
                section = label;
                body.section(section);
            }
            body.push(text, TEXT, false);
        }
        body.section("Request details");
        for text in &draft.request.provenance {
            body.push(text, SUBDUED, false);
        }
        if let Some(location) = &draft.request.location {
            body.push(&format!("Location  {}", location.directory), SUBDUED, false);
        }
        body
    }
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    terminal::safe_multiline(text)
        .split('\n')
        .flat_map(|line| {
            if width < 2 {
                terminal::wrap(line, width)
            } else {
                crate::projects::wrap(line, width)
            }
        })
        .collect()
}

pub(crate) struct Layout {
    pub dialog: CompactPanel,
    choices: Vec<(usize, usize)>,
    first: usize,
    page: usize,
    limit: usize,
}

impl Layout {
    pub fn page_offset(&self, down: bool) -> usize {
        if down {
            self.first.saturating_add(self.page).min(self.limit)
        } else {
            self.first.saturating_sub(self.page)
        }
    }
}

pub(crate) fn choice_at(app: &App, size: (usize, usize), row: usize, col: usize) -> Option<usize> {
    let layout = layout(app, size);
    let panel = &layout.dialog.panel;
    if col.checked_sub(panel.x)? >= panel.width {
        return None;
    }
    let row = row.checked_sub(panel.y)?;
    layout
        .choices
        .into_iter()
        .find_map(|(visible, choice)| (visible == row).then_some(choice))
}

struct Choices {
    rows: Vec<(Cells, Option<usize>)>,
    focus: usize,
    other: Option<(usize, usize)>,
}

fn choices(draft: &DecisionDraft, width: usize) -> Choices {
    let mut rows = Vec::new();
    let mut focus = 0;
    let mut other = None;
    let Some(field) = &draft.structured else {
        return Choices { rows, focus, other };
    };
    let (choices, focused) = field.choices();
    let subdued = style(SUBDUED, PANEL, false);
    for (index, choice) in choices.iter().enumerate() {
        let active = index == focused;
        if active {
            focus = rows.len();
        }
        let head = terminal::trim_cells(
            &format!(
                "{} [{}] {}",
                if active { "▸" } else { " " },
                if choice.selected { "x" } else { " " },
                terminal::safe(&choice.label)
            ),
            width,
        );
        let ink = style(if active { FOCUSED } else { TEXT }, PANEL, active);
        let used = terminal::cell_width(&head);
        match choice.description.as_deref().map(terminal::safe) {
            Some(text) if used + 2 + terminal::cell_width(&text) <= width => {
                rows.push((vec![(0, head, ink), (used + 2, text, subdued)], Some(index)));
            }
            Some(text) => {
                rows.push((vec![(0, head, ink)], Some(index)));
                rows.extend(
                    wrap(&text, width.saturating_sub(6))
                        .into_iter()
                        .map(|line| (vec![(6, line, subdued)], Some(index))),
                );
            }
            None => rows.push((vec![(0, head, ink)], Some(index))),
        }
        if active && field.editor().is_some() {
            other = Some((rows.len(), index));
        }
    }
    Choices { rows, focus, other }
}

struct Hint {
    key: &'static str,
    action: &'static str,
    rank: usize,
}

fn hint_row(hints: &[Hint], width: usize) -> Cells {
    let mut ranked: Vec<_> = hints.iter().enumerate().collect();
    ranked.sort_by_key(|(_, hint)| hint.rank);
    let mut used = 0;
    let mut kept = Vec::new();
    for (index, hint) in ranked {
        let cells = terminal::cell_width(hint.key) + 1 + terminal::cell_width(hint.action);
        let gap = if kept.is_empty() { 0 } else { 3 };
        if used + gap + cells <= width || kept.is_empty() {
            used += gap + cells;
            kept.push(index);
        }
    }
    kept.sort_unstable();
    let mut cells = Vec::new();
    let mut column = 0;
    for index in kept {
        let hint = &hints[index];
        cells.push((column, hint.key.to_owned(), style(TEXT, PANEL, true)));
        column += terminal::cell_width(hint.key) + 1;
        cells.push((column, hint.action.to_owned(), style(SUBDUED, PANEL, false)));
        column += terminal::cell_width(hint.action) + 3;
    }
    cells
}

pub(crate) fn dock_rows(height: usize) -> usize {
    dock::LEAD + dock::viewport(height) + 7
}

fn take(free: &mut usize, want: usize) -> usize {
    let taken = want.min(*free);
    *free -= taken;
    taken
}

pub(crate) fn layout(app: &App, size: (usize, usize)) -> Layout {
    let dock = crate::view::decision_dock(app, size);
    let (width, height) = dock.map_or_else(
        || {
            (
                dialog::bounded_width(size.0, dialog::PANEL_WIDTH),
                dialog::bounded_height(size.1, 26),
            )
        },
        |dock| (dock.width, dock.height),
    );
    let (left, right) = if width >= 30 {
        (dock::INSET, dock::RIGHT)
    } else {
        (1, 1)
    };
    let content = width.saturating_sub(left + right);
    let row = |cells: Cells| {
        dialog::row(
            width,
            cells
                .into_iter()
                .map(|(column, text, ink)| {
                    let text = terminal::trim_cells(&text, content.saturating_sub(column));
                    (left + column, text, ink)
                })
                .collect(),
        )
    };
    let band = |text: &str, ink: ContentStyle| {
        let mut text = terminal::trim_cells(text, content);
        text.push_str(&" ".repeat(content - terminal::cell_width(&text)));
        dialog::row(width, vec![(left, text, ink)])
    };
    let blank = || dialog::row(width, Vec::new());
    let subdued = style(SUBDUED, PANEL, false);
    let draft = app.decision_draft.as_ref();
    let title = terminal::safe(draft.map_or("Decision request", |d| d.request.title.as_str()));
    let esc = width.saturating_sub(right + 3);
    let title_room = esc.saturating_sub(left + 1);
    let mut heading = vec![(
        left,
        terminal::trim_cells(&title, title_room),
        style(chrome::WARNING, PANEL, true),
    )];
    if let Some(draft) = draft {
        let label = if draft.request.is_review() {
            " REVIEW BOX "
        } else {
            " LIVE REQUEST "
        };
        if terminal::cell_width(&title) + label.len() + 3 <= title_room {
            heading.push((
                esc - label.len() - 2,
                label.into(),
                style(TEXT, chrome::BAND, true),
            ));
        }
    }
    if esc > left {
        heading.push((esc, "esc".into(), subdued));
    }
    let mut lines = Vec::<Line>::new();
    let mut cursor = None;
    let mut options = Vec::new();
    let mut hits = Vec::new();
    let mut scroll = (0, 0, 0);
    let mut close_row = 0;
    if let Some(draft) = draft {
        let mut free = height;
        let editor = match &draft.structured {
            Some(field) => field.editor(),
            None => draft.request.plain_answer.then_some(&draft.answer),
        };
        let listed = choices(draft, content);
        let actions = &draft.request.actions;
        let part_need = listed.rows.len() + if editor.is_some() { 3 } else { 0 };
        let need_o = part_need + actions.len();
        let feedback = app.review_feedback(draft).map(|(message, error)| {
            let ink = if error {
                chrome::ERROR
            } else {
                chrome::WARNING
            };
            (wrap(message, content), style(ink, PANEL, true))
        });

        let heading_rows = take(&mut free, 1);
        let hint = take(&mut free, 1);
        let o_min = usize::from(part_need > 0) + usize::from(!actions.is_empty());
        let mut o = take(&mut free, need_o.min(o_min));
        let status = take(
            &mut free,
            feedback.as_ref().map_or(0, |(rows, _)| rows.len().min(2)),
        );
        let mut body = Description::new(
            draft,
            content,
            (terminal::cell_width(&title) > title_room).then_some(title.as_str()),
        );
        if let Some((rows, ink)) = &feedback
            && rows.len() > status
        {
            body.section("Decision feedback");
            body.rows
                .extend(rows.iter().map(|text| (text.clone(), *ink)));
        }
        let need_d = body.rows.len();
        let mut d = take(&mut free, need_d.min(1));
        o += take(&mut free, need_o.min(4.max(height / 2)).saturating_sub(o));
        let label = take(&mut free, 1);
        d += take(&mut free, need_d.min(3).saturating_sub(d));
        let gap_choice = take(&mut free, 1);
        let gap_hint = take(&mut free, 1);
        let gap_heading = take(&mut free, 1);
        let gap_options = take(&mut free, 1);
        let bottom = take(&mut free, 1);
        let mut lead = take(&mut free, 1);
        let gap_actions = take(&mut free, usize::from(part_need > 0 && !actions.is_empty()));
        d += take(&mut free, need_d - d);
        o += take(&mut free, need_o - o);
        lead += take(&mut free, dock::LEAD.saturating_sub(lead));
        let filler = if dock.is_some() { free } else { 0 };

        let limit = need_d - d;
        let first = draft.scroll.min(limit);
        scroll = (first, d, limit);
        let position = (limit > 0).then(|| format!("{}–{} of {}", first + 1, first + d, need_d));
        let right_aligned = |text: &str| content.saturating_sub(terminal::cell_width(text));

        lines.resize_with(lead, blank);
        close_row = lead;
        if heading_rows > 0 {
            lines.push(dialog::row(width, heading));
        }
        lines.resize_with(lines.len() + gap_heading, blank);
        for (text, ink) in body.rows.iter().skip(first).take(d) {
            lines.push(row(vec![(0, text.clone(), *ink)]));
        }
        if gap_choice > 0 {
            lines.push(row(position
                .iter()
                .map(|text| (right_aligned(text), text.clone(), subdued))
                .collect()));
        }
        if label > 0 {
            let kind = draft.structured.as_ref().map_or_else(
                || draft.request.answer_kind().to_owned(),
                |field| field.answer_kind(),
            );
            let fits = |text: &&String| {
                terminal::cell_width(&kind) + 3 + terminal::cell_width(text) <= content
            };
            let mut cells = vec![(0, kind.clone(), style(SUBDUED, PANEL, true))];
            if gap_choice == 0
                && let Some(text) = position.as_ref().filter(fits)
            {
                cells.push((right_aligned(text), text.clone(), subdued));
            }
            lines.push(row(cells));
        }
        lines.resize_with(lines.len() + gap_options, blank);

        let shown = if part_need == 0 {
            actions.len().min(o)
        } else if o == 1 {
            usize::from(draft.selected.is_some()).min(actions.len())
        } else {
            actions.len().min(o.saturating_sub(1))
        };
        let room = o - shown;
        let mut part: Vec<(Line, Option<usize>)> = listed
            .rows
            .into_iter()
            .map(|(cells, choice)| (row(cells), choice))
            .collect();
        let mut focus = listed.focus;
        let mut caret = None;
        if let Some(editor) = editor
            && room > 0
        {
            let rows = 3
                .min(room.saturating_sub(usize::from(!part.is_empty())))
                .max(1);
            let (values, at) = editor.view(content.max(1), rows);
            let (start, choice) = listed
                .other
                .map_or((0, None), |(row, choice)| (row, Some(choice)));
            focus = start + at.1;
            caret = Some(at.0);
            for (offset, text) in values.into_iter().enumerate() {
                part.insert(
                    start + offset,
                    (band(&text, style(TEXT, chrome::BAND, false)), choice),
                );
            }
        }
        let window = room.min(part.len());
        let start = focus.saturating_sub(window / 2).min(part.len() - window);
        for (index, (line, choice)) in part.into_iter().enumerate().skip(start).take(window) {
            if let Some(choice) = choice {
                hits.push((lines.len(), choice));
            }
            if let Some(x) = caret.filter(|_| index == focus) {
                cursor = Some(((left + x).min(width.saturating_sub(1)), lines.len()));
            }
            lines.push(line);
        }
        if shown > 0 && window > 0 {
            lines.resize_with(lines.len() + gap_actions, blank);
        }
        let skip = draft
            .selected
            .unwrap_or(0)
            .saturating_add(1)
            .saturating_sub(shown);
        for (index, action) in actions.iter().enumerate().skip(skip).take(shown) {
            options.push((lines.len(), index));
            lines.push(if draft.selected == Some(index) {
                let ink = if matches!(*action, "Deny" | "Reject question" | "Stop") {
                    style(chrome::DESTRUCTIVE_TEXT, chrome::ERROR, true)
                } else {
                    style(FOCUSED_TEXT, FOCUSED, true)
                };
                band(&format!("▸ {action}"), ink)
            } else {
                row(vec![(0, format!("  {action}"), style(TEXT, PANEL, false))])
            });
        }
        lines.resize_with(lines.len() + filler, blank);
        if let Some((rows, ink)) = &feedback {
            for text in rows.iter().take(status) {
                lines.push(row(vec![(0, text.clone(), *ink)]));
            }
        }
        lines.resize_with(lines.len() + gap_hint, blank);
        if hint > 0 {
            let choosing = draft
                .structured
                .as_ref()
                .is_some_and(|field| !field.choices().0.is_empty());
            let fields = draft
                .structured
                .as_ref()
                .map_or(0, |field| field.field_count());
            let hints: Vec<_> = [
                (!actions.is_empty()).then_some(("Tab", "action", 1)),
                Some(("Enter", "confirm", 0)),
                choosing.then_some(("↑↓", "option", 2)),
                choosing.then_some(("Space", "select", 3)),
                (fields > 1).then_some(("^N/^P", "field", 4)),
                (limit > 0).then_some(("PgUp/PgDn", "scroll", 5)),
                Some(("Esc", "back", 6)),
            ]
            .into_iter()
            .flatten()
            .map(|(key, action, rank)| Hint { key, action, rank })
            .collect();
            lines.push(row(hint_row(&hints, content)));
        }
        lines.resize_with(lines.len() + bottom, blank);
    } else if height > 0 {
        lines.push(dialog::row(width, heading));
    }
    if let Some(dock) = dock {
        lines.resize_with(dock.height, blank);
    }
    let panel = Panel {
        x: 0,
        y: 0,
        width,
        lines,
        cursor,
    };
    let panel = if let Some(dock) = dock {
        Panel {
            y: dock.top,
            cursor: panel.cursor.map(|(x, y)| (x, dock.top + y)),
            ..panel
        }
    } else {
        panel.centered(size)
    };
    let (first, page, limit) = scroll;
    Layout {
        dialog: CompactPanel {
            panel,
            options,
            close_row,
        },
        choices: hits,
        first,
        page,
        limit,
    }
}
