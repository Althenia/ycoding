//! Layout and hit targets for the pending decision editor.
use crate::{
    chrome,
    dialog::{self, CompactPanel, FOCUSED, FOCUSED_TEXT, PANEL, Panel, SUBDUED, TEXT, style},
    session::{App, DecisionDraft},
    terminal::{self, Editor, Line},
};
use crossterm::style::{Color, ContentStyle};

struct Body {
    rows: Vec<(String, ContentStyle)>,
    focus: Option<usize>,
    width: usize,
}

impl Body {
    fn push(&mut self, text: &str, ink: Color, bold: bool) {
        self.rows.extend(
            terminal::wrap(text, self.width)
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

    fn new(draft: &DecisionDraft, width: usize) -> Self {
        let mut body = Self {
            rows: Vec::new(),
            focus: None,
            width,
        };
        if let Some(field) = &draft.structured {
            let (lines, option) = field.lines();
            for (index, line) in lines.into_iter().enumerate() {
                let active = Some(index) == option;
                if active {
                    body.focus = Some(body.rows.len());
                }
                body.push(
                    &line,
                    if active { FOCUSED } else { TEXT },
                    index == 0 || active,
                );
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

#[derive(Clone, Copy)]
pub(crate) enum Scroll {
    Row(usize),
    FocusedOption,
}

pub(crate) struct Layout {
    pub dialog: CompactPanel,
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

fn legend(draft: &DecisionDraft, content: usize) -> Vec<&'static str> {
    let mut hints = Vec::new();
    if let Some(field) = &draft.structured {
        let hint = field.navigation_hint(content);
        if !hint.is_empty() {
            hints.push(hint);
        }
    }
    if content >= 68 {
        hints.push("Tab/Shift+Tab action · Ctrl+G confirm · PgUp/PgDn details · Esc back");
    } else {
        hints.push(if content >= 33 {
            "Tab/Shift+Tab action · ^G confirm"
        } else {
            "Tab action · ^G confirm"
        });
        hints.push(if content >= 28 {
            "PgUp/PgDn details · Esc back"
        } else {
            "PgUp/Dn scroll · Esc"
        });
    }
    hints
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
    let inset = if width >= 30 { 3 } else { 1 };
    let content = width.saturating_sub(inset * 2);
    let row = |text: &str, ink: ContentStyle| {
        dialog::row(
            width,
            vec![(inset, terminal::trim_cells(text, content), ink)],
        )
    };
    let subdued = style(SUBDUED, PANEL, false);
    let blank = || dialog::row(width, Vec::new());
    let mut lines = Vec::<Line>::new();
    let mut options = Vec::new();
    let pad = usize::from(height >= 16);
    let gap = usize::from(height >= 14);
    let mut cursor = None;
    let mut first = 0;
    let mut page = 0;
    let mut limit = 0;
    let draft = app.decision_draft.as_ref();
    let title = draft.map_or("Decision request", |d| d.request.title.as_str());
    let esc = width.saturating_sub(7);
    lines.resize_with(pad, blank);
    if height > 0 {
        lines.push(dialog::row(
            width,
            vec![
                (
                    inset,
                    terminal::trim_cells(&terminal::safe(title), esc.saturating_sub(inset + 1)),
                    style(chrome::WARNING, PANEL, true),
                ),
                (esc, "esc".into(), subdued),
            ],
        ));
    }
    if let Some(draft) = draft {
        let mut body = Body::new(draft, content);
        let editor: Option<&Editor> = match &draft.structured {
            Some(field) => field.editor(),
            None => draft.request.plain_answer.then_some(&draft.answer),
        };
        let feedback = app.review_feedback(draft);
        let hints = legend(draft, content);
        let footer_gap = usize::from(height >= 18);
        let available = height.saturating_sub(lines.len() + pad + 2 * gap + footer_gap);
        let hints_height = hints.len().min(available.saturating_sub(4));
        let feedback_lines = feedback.map(|(message, error)| {
            let style = style(
                if error {
                    chrome::ERROR
                } else {
                    chrome::WARNING
                },
                PANEL,
                true,
            );
            let text = terminal::wrap(message, content);
            (text, style)
        });
        let status_height = feedback_lines
            .as_ref()
            .map_or(0, |(rows, _)| rows.len().min(2))
            .min(available.saturating_sub(hints_height + 2));
        if let Some((rows, ink)) = &feedback_lines
            && rows.len() > status_height
        {
            body.section("Decision feedback");
            body.rows
                .extend(rows.iter().map(|text| (text.clone(), *ink)));
        }
        let room = available.saturating_sub(hints_height + status_height);
        let input_height = if editor.is_some() {
            (room / 5).clamp(1, 3).min(room.saturating_sub(2))
        } else {
            0
        };
        let actions = &draft.request.actions;
        let action_height = actions.len().min(
            room.saturating_sub(input_height + 1)
                .max(usize::from(room > 0)),
        );
        let action_heading = usize::from(room >= input_height + action_height + 3);
        let detail_height = room.saturating_sub(input_height + action_height + action_heading);
        page = detail_height.min(body.rows.len());
        limit = body.rows.len().saturating_sub(page);
        first = match draft.scroll {
            Scroll::Row(offset) => offset,
            Scroll::FocusedOption => body.focus.unwrap_or(0).saturating_sub(page / 2),
        }
        .min(limit);
        lines.resize_with(lines.len() + gap, blank);
        for (text, ink) in body.rows.iter().skip(first).take(page) {
            lines.push(row(text, *ink));
        }
        if dock.is_some() {
            lines.resize_with(lines.len() + detail_height - page, blank);
        }
        if let Some(editor) = editor
            && input_height > 0
        {
            let (values, caret) = editor.view(content.saturating_sub(2).max(1), input_height);
            cursor = Some((
                (inset + 2 + caret.0).min(width.saturating_sub(1)),
                lines.len() + caret.1,
            ));
            for text in values {
                lines.push(row(&format!("> {text}"), style(TEXT, PANEL, false)));
            }
        }
        lines.resize_with(lines.len() + gap, blank);
        if let Some((rows, ink)) = &feedback_lines {
            for text in rows.iter().take(status_height) {
                lines.push(row(text, *ink));
            }
        }
        if action_heading > 0 {
            let progress = if limit > 0 {
                format!("Details {}–{}/{}", first + 1, first + page, body.rows.len())
            } else {
                String::new()
            };
            let mut header = vec![(inset, "Decision".into(), subdued)];
            let cells = terminal::cell_width(&progress);
            if cells > 0 && content >= "Decision".len() + 1 + cells {
                header.push((width - inset - cells, progress, subdued));
            }
            lines.push(dialog::row(width, header));
        }
        let start = draft
            .selected
            .unwrap_or(0)
            .saturating_add(1)
            .saturating_sub(action_height);
        for (index, action) in actions.iter().enumerate().skip(start).take(action_height) {
            let active = draft.selected == Some(index);
            let ink = if active {
                style(FOCUSED_TEXT, FOCUSED, true)
            } else {
                style(TEXT, PANEL, false)
            };
            let marker = if active { "▸ " } else { "  " };
            options.push((lines.len(), index));
            lines.push(row(&format!("{marker}{action}"), ink));
        }
        lines.resize_with(lines.len() + footer_gap, blank);
        // At very short heights prioritize the action keys over field or paging hints.
        if hints_height < hints.len() && hints_height > 0 {
            lines.push(row("Tab action · ^G confirm", subdued));
        } else {
            for hint in hints.iter().take(hints_height) {
                lines.push(row(hint, subdued));
            }
        }
        lines.resize_with(lines.len() + pad, blank);
    }
    if dock.is_some() {
        lines.resize_with(height, blank);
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
    Layout {
        dialog: CompactPanel {
            panel,
            options,
            close_row: pad,
        },
        first,
        page,
        limit,
    }
}
