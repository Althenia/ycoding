use crate::{
    dialog,
    session::App,
    terminal::{self, Frame},
    wire::field,
};

const WIDTH: usize = 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Item {
    Copy,
    Undo,
    Edit,
}

impl Item {
    fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copy",
            Self::Undo => "Undo",
            Self::Edit => "Edit",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Menu {
    pub id: String,
    pub at: (usize, usize),
    pub selected: usize,
}

pub(crate) fn content(app: &App, id: &str) -> Option<String> {
    let text = if let Some(message) = app.transcript.find(id) {
        match field(message, "type") {
            Some("user") => message["text"].as_str().map(str::to_owned),
            Some("assistant") => message["content"].as_array().map(|parts| {
                parts
                    .iter()
                    .filter(|part| part["type"] == "text")
                    .filter_map(|part| field(part, "text"))
                    .filter(|text| !text.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n")
            }),
            _ => None,
        }
    } else if let Some(pending) = app
        .transcript
        .pending(id)
        .filter(|item| item["type"] == "user")
    {
        field(&pending["data"], "text").map(str::to_owned)
    } else {
        app.submission(id)
            .map(|submission| submission.text().to_owned())
    };
    text.filter(|text| !text.trim().is_empty())
}

pub(crate) fn withdrawable(app: &App, id: &str) -> bool {
    app.id.is_some()
        && app.can_write()
        && app.transcript.find(id).is_none()
        && app.submission(id).is_none()
        && app
            .transcript
            .pending(id)
            .is_some_and(|item| item["type"] == "user")
}

pub(crate) fn items(app: &App, id: &str) -> Vec<Item> {
    let mut items = Vec::new();
    if content(app, id).is_some() {
        items.push(Item::Copy);
    }
    if withdrawable(app, id) {
        items.extend([Item::Undo, Item::Edit]);
    }
    items
}

pub(crate) struct Placed {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub items: Vec<Item>,
    pub selected: usize,
}

impl Placed {
    pub(crate) fn item_at(&self, row: usize, col: usize) -> Option<(usize, Item)> {
        let index = row.checked_sub(self.y)?;
        ((self.x..self.x + self.width).contains(&col))
            .then(|| self.items.get(index).map(|item| (index, *item)))
            .flatten()
    }
}

pub(crate) fn place(app: &App, size: (usize, usize)) -> Option<Placed> {
    let menu = app.message_menu.as_ref()?;
    let items = items(app, &menu.id);
    if items.is_empty() || size.0 == 0 || size.1 == 0 {
        return None;
    }
    let width = WIDTH.min(size.0);
    let height = items.len();
    let (top, bottom) = crate::view::transcript_viewport(app, size)
        .map_or((0, size.1), |viewport| {
            (viewport.top, viewport.top + viewport.rows)
        });
    let (row, col) = menu.at;
    let y = if row + 1 + height <= bottom {
        row + 1
    } else {
        row.saturating_sub(height).max(top)
    };
    Some(Placed {
        x: col.min(size.0 - width),
        y: y.min(size.1.saturating_sub(height)),
        width,
        selected: menu.selected.min(items.len() - 1),
        items,
    })
}

pub(crate) fn overlay(app: &App, frame: &mut Frame, size: (usize, usize)) {
    let Some(placed) = place(app, size) else {
        return;
    };
    let width = frame.width;
    for (index, item) in placed.items.iter().enumerate() {
        let Some(line) = frame.lines.get_mut(placed.y + index) else {
            continue;
        };
        let style = if index == placed.selected {
            dialog::style(dialog::FOCUSED_TEXT, dialog::FOCUSED, true)
        } else {
            dialog::style(dialog::TEXT, dialog::PANEL, false)
        };
        let label = format!(
            " {:<pad$}",
            item.label(),
            pad = placed.width.saturating_sub(1)
        );
        let row = dialog::row(placed.width, vec![(0, label, style)]);
        let mut cells = terminal::cells(line, width);
        let end = (placed.x + placed.width).min(cells.len());
        if placed.x > 0 && cells.get(placed.x).is_some_and(|cell| cell.1.is_empty()) {
            cells[placed.x - 1].1 = " ".into();
        }
        if cells.get(end).is_some_and(|cell| cell.1.is_empty()) {
            cells[end].1 = " ".into();
        }
        for (offset, cell) in terminal::cells(&row, placed.width).into_iter().enumerate() {
            if let Some(slot) = cells.get_mut(placed.x + offset) {
                *slot = cell;
            }
        }
        line.text = cells.iter().map(|(_, text)| text.as_str()).collect();
        line.spans = cells;
        line.links
            .retain(|link| link.cols.end <= placed.x || link.cols.start >= end);
        line.hit = None;
    }
}
