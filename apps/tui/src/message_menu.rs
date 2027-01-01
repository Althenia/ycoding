use crate::{
    dialog,
    pictures::Source,
    session::App,
    terminal::{self, Frame, Hit, Line},
    wire::field,
};
use unicode_width::UnicodeWidthStr as _;

const MIN_WIDTH: usize = 10;
const MAX_TARGETS: usize = 3;
pub(crate) const NOTICE: &str = "Message actions: ";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Item {
    Copy,
    OpenLink(usize),
    CopyLink(usize),
    CopyTable(usize),
    Preview(usize),
    Video(usize),
    Undo,
    Edit,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Table {
    pub message: String,
    pub part: String,
    pub index: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Context {
    pub links: Vec<String>,
    pub tables: Vec<Table>,
    pub pictures: Vec<Source>,
    pub videos: Vec<String>,
}

impl Context {
    pub(crate) fn row(line: &Line, col: usize) -> Self {
        let mut context = Self::default();
        if let Some(url) = line.link_at(col) {
            context.link(url);
        }
        context.table(line);
        if let Some(id) = line.hit.as_ref().and_then(crate::video::hit_id) {
            context.videos.push(id.to_owned());
        } else if let Some(picture) = crate::image_view::picture_at(line, col) {
            context.pictures.push(picture);
        }
        context
    }

    pub(crate) fn message(lines: &[Line]) -> Self {
        let mut context = Self::default();
        for line in lines {
            for link in &line.links {
                context.link(&link.url);
            }
            context.table(line);
            if let Some(id) = line.hit.as_ref().and_then(crate::video::hit_id) {
                if context.videos.len() < MAX_TARGETS
                    && !context.videos.iter().any(|existing| existing == id)
                {
                    context.videos.push(id.to_owned());
                }
                continue;
            }
            for slice in &line.images {
                if context.pictures.len() < MAX_TARGETS {
                    let source = Source::from_slice(slice);
                    if !context.pictures.contains(&source) {
                        context.pictures.push(source);
                    }
                }
            }
        }
        context
    }

    fn link(&mut self, raw: &str) {
        if let Some(url) = terminal::allowed_uri(raw)
            && self.links.len() < MAX_TARGETS
            && !self.links.contains(&url)
        {
            self.links.push(url);
        }
    }

    fn table(&mut self, line: &Line) {
        let Some(Hit::Toggle {
            message,
            part,
            target,
        }) = &line.hit
        else {
            return;
        };
        let Some(index) = target
            .strip_prefix("table:")
            .and_then(|index| index.parse().ok())
        else {
            return;
        };
        let table = Table {
            message: message.clone(),
            part: part.clone(),
            index,
        };
        if self.tables.len() < MAX_TARGETS && !self.tables.contains(&table) {
            self.tables.push(table);
        }
    }
}

impl Item {
    pub(crate) fn label(self, context: &Context) -> String {
        let numbered = |name: &str, index: usize, count: usize| {
            if count > 1 {
                format!("{name} {}", index + 1)
            } else {
                name.to_owned()
            }
        };
        match self {
            Self::Copy => "Copy".into(),
            Self::OpenLink(index) => numbered("Open link", index, context.links.len()),
            Self::CopyLink(index) => numbered("Copy link", index, context.links.len()),
            Self::CopyTable(index) => numbered("Copy table", index, context.tables.len()),
            Self::Preview(index) => numbered("Preview image", index, context.pictures.len()),
            Self::Video(index) => numbered("Video details", index, context.videos.len()),
            Self::Undo => "Undo".into(),
            Self::Edit => "Edit".into(),
        }
    }

    pub(crate) fn describe(self, context: &Context) -> String {
        let label = self.label(context);
        let detail = match self {
            Self::OpenLink(index) | Self::CopyLink(index) => context.links.get(index).cloned(),
            Self::Preview(index) => context.pictures.get(index).and_then(|source| match source {
                Source::Picture(_, name) => Some(name.clone()),
                Source::Generated(image) => Some(image.name.clone()),
                Source::Draft(_) => None,
            }),
            _ => None,
        };
        terminal::safe(&match detail {
            Some(detail) => format!("{label} {detail}"),
            None => label,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Menu {
    pub id: String,
    pub at: (usize, usize),
    pub selected: usize,
    pub context: Context,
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

pub(crate) fn editable(app: &App, id: &str) -> bool {
    withdrawable(app, id)
        && app
            .transcript
            .pending(id)
            .is_some_and(crate::transcript::pending_editable)
}

pub(crate) fn items(app: &App, id: &str, context: &Context) -> Vec<Item> {
    let mut items = Vec::new();
    if content(app, id).is_some() {
        items.push(Item::Copy);
    }
    for index in 0..context.links.len() {
        items.extend([Item::OpenLink(index), Item::CopyLink(index)]);
    }
    items.extend((0..context.tables.len()).map(Item::CopyTable));
    items.extend((0..context.pictures.len()).map(Item::Preview));
    items.extend((0..context.videos.len()).map(Item::Video));
    if withdrawable(app, id) {
        items.push(Item::Undo);
        if editable(app, id) {
            items.push(Item::Edit);
        }
    }
    items
}

pub(crate) struct Placed {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub items: Vec<Item>,
    pub selected: usize,
    window: std::ops::Range<usize>,
}

impl Placed {
    pub(crate) fn visible(&self) -> &[Item] {
        &self.items[self.window.clone()]
    }

    pub(crate) fn item_at(&self, row: usize, col: usize) -> Option<(usize, Item)> {
        let offset = row.checked_sub(self.y)?;
        let item = *self.visible().get(offset)?;
        (self.x..self.x + self.width)
            .contains(&col)
            .then_some((self.window.start + offset, item))
    }
}

pub(crate) fn place(app: &App, size: (usize, usize)) -> Option<Placed> {
    let menu = app.message_menu.as_ref()?;
    let items = items(app, &menu.id, &menu.context);
    if items.is_empty() || size.0 == 0 || size.1 == 0 {
        return None;
    }
    let width = items
        .iter()
        .map(|item| item.label(&menu.context).width() + 2)
        .fold(MIN_WIDTH, usize::max)
        .min(size.0);
    let selected = menu.selected.min(items.len() - 1);
    let height = items.len().min(size.1);
    let first = (selected + 1).saturating_sub(height);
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
        selected,
        window: first..first + height,
        items,
    })
}

pub(crate) fn overlay(app: &App, frame: &mut Frame, size: (usize, usize)) {
    let (Some(placed), Some(menu)) = (place(app, size), app.message_menu.as_ref()) else {
        return;
    };
    let width = frame.width;
    for (index, item) in placed.visible().iter().enumerate() {
        let Some(line) = frame.lines.get_mut(placed.y + index) else {
            continue;
        };
        let style = if placed.window.start + index == placed.selected {
            dialog::style(dialog::INFO, dialog::SELECTED, true)
        } else {
            dialog::style(dialog::TEXT, dialog::PANEL, false)
        };
        let label = format!(
            " {:<pad$}",
            item.label(&menu.context),
            pad = placed.width.saturating_sub(1)
        );
        let row = dialog::row(placed.width, vec![(0, label, style)]);
        dialog::cover_row(line, width, placed.x, &row, placed.width);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Ink, LinkSpan};

    #[test]
    fn overlay_masks_only_covered_targets() {
        use crate::terminal::{CopyMeta, SelectionArea};

        let mut app = App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        let size = (24, 8);
        let mut base = Line::new("ab界xxxxxxxxx界z", Ink::Normal);
        base.links.push(LinkSpan {
            cols: 0..16,
            url: "https://example.org/".into(),
        });
        base.skill_dollars.push(7);
        base.copy = CopyMeta::SoftWrap { space: true };
        app.message_menu = Some(Menu {
            id: String::new(),
            at: (0, 3),
            selected: 0,
            context: Context::row(&base, 7),
        });
        let mut frame = Frame {
            width: size.0,
            lines: vec![base; size.1],
            cursor: None,
        };
        crate::image_view::brand_mark(&mut frame, 0, true);
        let placed = place(&app, size).unwrap();
        assert_eq!((placed.x, placed.y, placed.width), (3, 1, 11));
        assert!(frame.lines[1].mark.is_some());
        overlay(&app, &mut frame, size);
        let grid = crate::testing::grid(&frame);
        assert_eq!(grid.rows()[1].trim_end(), "ab  Open link  z");
        assert!(
            grid.row(1)[3..14]
                .iter()
                .all(|cell| cell.bg == crate::testing::rgb(dialog::SELECTED))
        );
        let row = &frame.lines[1];
        assert!(row.mark.is_none());
        assert_eq!(row.copy, CopyMeta::Normal);
        assert_eq!(row.selectable, SelectionArea::None);
        assert!(row.skill_dollars.is_empty());
        assert!((2..15).all(|col| row.link_at(col).is_none()));
        for col in [0, 15] {
            assert_eq!(row.link_at(col), Some("https://example.org/"));
        }
        assert!(frame.lines[0].mark.is_some());
        assert!(frame.lines[0].link_at(7).is_some());
    }

    #[test]
    fn context_keeps_only_allowed_link_targets() {
        let mut line = Line::new("x".repeat(40), Ink::Normal);
        line.links = [
            "javascript:alert(1)",
            "https://example.test/a\u{202e}b",
            "data:text/html,hi",
            "mailto:team@example.test",
        ]
        .into_iter()
        .enumerate()
        .map(|(index, url)| LinkSpan {
            cols: index * 10..index * 10 + 5,
            url: url.into(),
        })
        .collect();
        assert_eq!(Context::row(&line, 0).links, Vec::<String>::new());
        assert_eq!(Context::row(&line, 21).links, Vec::<String>::new());
        assert_eq!(
            Context::message(&[line]).links,
            [
                "https://example.test/a%E2%80%AEb",
                "mailto:team@example.test"
            ]
        );
    }

    #[test]
    fn editable_requires_explicit_top_level_revision_including_zero() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/tmp/ycoding/message-menu".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        app.switch("ses_pending".into());
        app.online = true;
        app.fresh = true;
        app.transcript.record_pending(serde_json::json!({
            "id": "msg_direct_q",
            "sessionID": "ses_pending",
            "type": "user",
            "delivery": "queue",
            "editRevision": 0,
            "data": {"text": "queued"}
        }));
        app.transcript.record_pending(serde_json::json!({
            "id": "msg_missing_rev",
            "sessionID": "ses_pending",
            "type": "user",
            "delivery": "queue",
            "data": {"text": "no-revision", "metadata": {"origin": "direct"}}
        }));
        app.transcript.record_pending(serde_json::json!({
            "id": "msg_steer",
            "sessionID": "ses_pending",
            "type": "user",
            "delivery": "steer",
            "editRevision": 0,
            "data": {"text": "steer", "metadata": {"origin": "direct"}}
        }));
        assert!(editable(&app, "msg_direct_q"));
        assert!(!editable(&app, "msg_missing_rev"));
        assert!(!editable(&app, "msg_steer"));
        assert_eq!(
            items(&app, "msg_direct_q", &Context::default()),
            [Item::Copy, Item::Undo, Item::Edit]
        );
        assert_eq!(
            items(&app, "msg_missing_rev", &Context::default()),
            [Item::Copy, Item::Undo]
        );
        assert_eq!(
            items(&app, "msg_steer", &Context::default()),
            [Item::Copy, Item::Undo]
        );
    }
}
