use super::{
    Area, Content, Detail, Device, Do, Field, Hit, Inspection, Row, fingerprint, reference,
};
use crate::{
    atelier::{self, Hotspot, Intent},
    chrome::{
        ACTIVE, BORDER, CHROME, ERROR, INFO, LABEL, SELECTED, SHEET, SUBDUED, SUCCESS, TEXT,
        WARNING,
    },
    projects::{Canvas, wrap},
    session::App,
    style::Color,
    terminal::{self, Editor, Frame, Key, cell_width, trim_cells},
};
use std::ops::Range;

pub(super) struct Drawing {
    paper: Canvas,
    width: usize,
    height: usize,
    cursor: Option<(u16, u16)>,
    pub(super) areas: Vec<Area>,
}

pub(super) struct Overlay {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    inset: usize,
    title: &'static str,
    lines: Vec<(String, Color, bool)>,
    buttons: Vec<(usize, usize, &'static str)>,
    pub(super) room: usize,
    audio: bool,
}

impl Overlay {
    pub(super) fn last(&self) -> usize {
        self.lines.len().saturating_sub(self.room)
    }

    pub(super) fn dismiss(&self, col: Option<usize>, row: Option<usize>) -> bool {
        let (Some(col), Some(row)) = (col, row) else {
            return true;
        };
        !(self.x..self.x + self.width).contains(&col)
            || !(self.y..self.y + self.height).contains(&row)
            || self
                .buttons
                .iter()
                .any(|&(x, y, text)| y == row && (x..x + cell_width(text)).contains(&col))
    }
}

fn stride(height: usize, count: usize) -> usize {
    if count <= 5 && height >= 26 {
        4
    } else if height > 20 && count < 7 {
        3
    } else if height >= 8 {
        2
    } else {
        1
    }
}

pub(super) fn capacity(height: usize, count: usize) -> usize {
    (height.saturating_sub(if height < 8 { 2 } else { 4 }) / stride(height, count)).max(1)
}

pub(super) fn editor_bounds(width: usize, height: usize) -> (usize, usize, usize, usize) {
    let left = usize::from(width >= 5) * 2;
    let top = usize::from(height >= 5) * 2;
    (
        left,
        top,
        width.saturating_sub(left * 2).max(1),
        height.saturating_sub(top * 2).max(1),
    )
}

fn window(at: usize, count: usize, room: usize) -> usize {
    at.saturating_sub(room / 2).min(count.saturating_sub(room))
}

impl Drawing {
    fn new((width, height): (usize, usize)) -> Self {
        Self {
            paper: Canvas::new((width, height)),
            width,
            height,
            cursor: None,
            areas: Vec::new(),
        }
    }

    fn put(&mut self, x: usize, y: usize, width: usize, text: &str, tone: Color, bold: bool) {
        if x >= self.width || y >= self.height || width == 0 {
            return;
        }
        let width = width.min(self.width - x);
        self.paper.text(
            x,
            y,
            x + width,
            &trim_cells(&terminal::safe(text), width),
            tone,
            bold,
        );
    }

    fn right(&mut self, right: usize, y: usize, width: usize, text: &str, tone: Color) {
        let value = trim_cells(&terminal::safe(text), width.min(right));
        self.put(
            right.saturating_sub(cell_width(&value)),
            y,
            width,
            &value,
            tone,
            false,
        );
    }

    fn fill(&mut self, x: usize, y: usize, width: usize, height: usize, bg: Color) {
        for row in y..(y + height).min(self.height) {
            self.paper.band(x, row, width, bg);
        }
    }

    fn area(&mut self, row: usize, cols: Range<usize>, hit: Hit) {
        let cols = cols.start..cols.end.min(self.width);
        if row < self.height && !cols.is_empty() {
            self.areas.push(Area { row, cols, hit });
        }
    }

    fn link(&mut self, x: usize, y: usize, text: &str, tone: Color, action: Do) {
        self.put(x, y, cell_width(text), text, tone, true);
        self.area(y, x..x + cell_width(text), Hit::Control(action));
    }

    fn selected(&mut self, x: usize, y: usize, w: usize, height: usize) {
        self.fill(x, y, w, height, SELECTED);
        for row in y..y + height {
            self.put(x, row, 1, "▌", ACTIVE, false);
        }
    }

    fn choices(
        &mut self,
        rows: &[Row],
        at: usize,
        area: (usize, usize, usize, usize),
        step: usize,
    ) {
        let (x, y, w, h) = area;
        if w == 0 || h == 0 {
            return;
        }
        let limit = (h / step).max(1);
        let top = window(at, rows.len(), limit);
        let lines = if step > 2 { 2 } else { 1 };
        for (i, row) in rows.iter().enumerate().skip(top).take(limit) {
            let y = y + (i - top) * step;
            let selected = i == at;
            if selected {
                self.selected(x, y, w, lines);
            }
            let danger = matches!(row.action, Do::Confirm(_));
            let value_width = cell_width(&terminal::safe(&row.value)).min(w * 39 / 100);
            let key = if danger {
                ERROR
            } else if selected {
                TEXT
            } else {
                SUBDUED
            };
            let value = if danger {
                ERROR
            } else if matches!(
                row.value.as_str(),
                "Online" | "Connected" | "Complete" | "Ready" | "Allowed"
            ) {
                SUCCESS
            } else if selected {
                ACTIVE
            } else {
                LABEL
            };
            self.put(
                x + 2,
                y,
                w.saturating_sub(value_width + 6),
                &row.label,
                key,
                selected,
            );
            self.right((x + w).saturating_sub(4), y, value_width, &row.value, value);
            if w >= 4
                && !matches!(
                    row.action,
                    Do::Inspect(_) | Do::Preference(..) | Do::Theme(..) | Do::Edit(_)
                )
            {
                self.put(
                    x + w - 2,
                    y,
                    1,
                    "›",
                    if selected { ACTIVE } else { SUBDUED },
                    false,
                );
            }
            if lines > 1 {
                let sub = if row.description.is_empty() {
                    match row.action {
                        Do::Open(id) => super::title(id),
                        _ => "",
                    }
                } else {
                    &row.description
                };
                self.put(x + 2, y + 1, w.saturating_sub(4), sub, LABEL, false);
            }
            for j in 0..lines {
                self.area(y + j, x..x + w, Hit::Row(i));
            }
        }
        if rows.len() > limit && y > 0 {
            self.right(
                x + w,
                y - 1,
                w,
                &format!("{}/{}", at + 1, rows.len()),
                LABEL,
            );
        }
    }

    fn list(&mut self, detail: &Detail, content: &Content, at: usize) {
        let (w, h) = (self.width, self.height);
        let rows = &content.rows;
        let count = rows.len();
        let step = stride(h, count);
        let wide = w >= 94;
        let span = if wide { w * 51 / 100 } else { w };
        let y = if h < 8 { 2 } else { 4 };
        let header = usize::from(h >= 8);
        if detail.edit == Some(Field::Filter) {
            self.put(0, header, 3, "/", ACTIVE, true);
            let field = span.saturating_sub(10).max(1);
            let (view, (col, _)) = detail.query.view(field, 1);
            self.put(
                3,
                header,
                field,
                view.first().map_or("", String::as_str),
                TEXT,
                true,
            );
            self.caret(3 + col.min(field.saturating_sub(1)), header);
        } else {
            self.put(
                0,
                header,
                span.saturating_sub(usize::from(count > 1) * 7),
                &content.note,
                TEXT,
                true,
            );
        }
        if count > 1 {
            self.right(span, header, 6, &format!("{count:02}"), LABEL);
        }
        if count == 0 && detail.edit == Some(Field::Filter) {
            self.put(
                0,
                y,
                span,
                "No matching preferences · Esc clears the search",
                LABEL,
                false,
            );
        }
        self.choices(rows, at, (0, y, span, h.saturating_sub(y)), step);
        if h >= 8
            && matches!(
                detail.id,
                "attach" | "location" | "manage" | "more" | "voicemenu" | "meetmenu"
            )
        {
            let room = capacity(h, count);
            let first = window(at, count, room);
            let hint =
                crate::tool_page::page_hint(false, first, count.saturating_sub(first + room));
            self.put(0, h - 1, span, &hint, SUBDUED, false);
            self.area(h - 1, 0..9.min(span), Hit::Control(Do::Back));
        }
        let (x, top) = if wide {
            (span + 5, 1)
        } else {
            (0, y + step * count + 1)
        };
        if top + 5 <= h
            && let Some(row) = rows.get(at)
        {
            let right = w - x;
            if wide {
                self.fill(x - 2, 0, right + 2, h, CHROME);
            } else {
                self.put(0, top - 1, w, &"─".repeat(w), BORDER, false);
            }
            let role = match detail.id {
                "rename" | "newfork" | "editor" | "prompt" | "suggest" | "setgoal" | "ask"
                | "link" | "pair" | "invite" | "code" | "binding" => "FIELD",
                id if id.starts_with("set") && id != "settings" => "PREFERENCE",
                _ => "DETAIL",
            };
            self.put(x, top, right, role, LABEL, true);
            self.right(w, top, right, "◇", LABEL);
            self.put(x, top + 2, right, &row.label, TEXT, true);
            self.put(x, top + 3, right, &row.value, INFO, true);
            let available = h.saturating_sub(top + 7);
            for (line, text) in terminal::wrap(&row.description, right.saturating_sub(1).max(1))
                .iter()
                .take(available)
                .enumerate()
            {
                self.put(x, top + 5 + line, right, text, SUBDUED, false);
            }
            if top + 8 < h {
                let value = match row.action {
                    Do::Open(id) => format!("↵  Open {}", super::title(id)),
                    Do::Edit(_) => "↵  Edit field".into(),
                    Do::Preference(..) | Do::Theme(..) => "↵  Change".into(),
                    Do::Inspect(_) => "↵  Inspect".into(),
                    _ => format!("↵  {}", row.label),
                };
                let value = trim_cells(&terminal::safe(&value), right);
                self.put(x, h - 2, right, &value, ACTIVE, true);
                self.area(h - 2, x..x + cell_width(&value), Hit::Row(at));
            }
        }
        if detail.id == "settings" && h >= 8 && detail.edit.is_none() {
            let text = "^F  All settings";
            self.link(0, 2, text, INFO, Do::Advanced);
            if span >= 32 {
                self.link(20, 2, "/  Filter", LABEL, Do::Edit(Field::Filter));
            }
        }
        if let Some((notice, error)) = &detail.notice {
            self.put(
                0,
                if h >= 8 { 2 } else { 1 },
                span,
                notice,
                if *error { ERROR } else { SUCCESS },
                true,
            );
        }
    }

    fn gate(&mut self, content: &Content, heading: &str, at: usize, destructive: bool) {
        let w = self.width.min(76);
        let inset = if w >= 10 { 3 } else { 0 };
        let inner = w.saturating_sub(inset * 2).max(1);
        let note = terminal::wrap(&terminal::safe(&content.note), inner);
        let h = self.height.min(7 + note.len() + 2 * content.rows.len());
        let x = (self.width - w) / 2;
        let y = (self.height - h) / 2;
        self.fill(x, y, w, h, CHROME);
        for line in y..y + h {
            self.put(
                x,
                line,
                1,
                "▌",
                if destructive { ERROR } else { WARNING },
                false,
            );
        }
        let pad = usize::from(h >= 8);
        self.put(
            x + inset,
            y + pad,
            inner,
            &format!("◇  {heading}"),
            TEXT,
            true,
        );
        let top = y + 1 + pad * 2;
        let step = if h >= 8 { 2 } else { 1 };
        let count = note
            .len()
            .min((y + h).saturating_sub(top + step * content.rows.len() + pad));
        for (i, line) in note.iter().take(count).enumerate() {
            self.put(x + inset, top + i, inner, line, SUBDUED, false);
        }
        let row = top + count + pad;
        self.choices(
            &content.rows,
            at,
            (x + inset, row, inner, (y + h).saturating_sub(row)),
            step,
        );
    }

    fn caret(&mut self, x: usize, y: usize) {
        if x < self.width && y < self.height {
            self.cursor = Some((x as u16, y as u16));
        }
    }

    fn editor(&mut self, editor: &Editor, label: &str) {
        let (x, y, w, h) = editor_bounds(self.width, self.height);
        self.fill(0, 0, self.width, self.height, SHEET);
        if y > 0 {
            self.put(x, 0, w, label, TEXT, true);
        }
        let (lines, (col, row)) = editor.view(w, h);
        for (offset, line) in lines.iter().enumerate() {
            self.put(x, y + offset, w, line, TEXT, false);
        }
        for row in y..y + h {
            self.area(row, x..x + w, Hit::Editor);
        }
        if self.height >= 5 {
            self.put(x, self.height - 1, w, "Esc  Keep draft", LABEL, false);
        }
        self.caret(x + col.min(w - 1), y + row.min(h - 1));
    }

    fn overlay(&mut self, sheet: Overlay, scroll: usize) {
        let (x, y, width, height) = (sheet.x, sheet.y, sheet.width, sheet.height);
        let left = x + sheet.inset;
        let room = width - 2 * sheet.inset;
        self.paper.opaque((x, y, width, height), SHEET);
        self.areas.clear();
        self.cursor = None;
        let spacious = height >= 6;
        if height >= 3 {
            let title_width = if sheet.audio && room >= 4 {
                room - 4
            } else {
                room
            };
            self.put(
                left,
                y + usize::from(spacious),
                title_width,
                sheet.title,
                INFO,
                true,
            );
        }
        let body = y + if spacious {
            3
        } else {
            usize::from(height >= 3)
        };
        let first = scroll.min(sheet.last());
        for (row, (line, tone, bold)) in sheet.lines.iter().skip(first).take(sheet.room).enumerate()
        {
            self.put(left, body + row, room, line, *tone, *bold);
        }
        if sheet.audio && height >= 3 && room >= 30 {
            self.put(
                left,
                y + height - 1,
                room - 6,
                "Settings / Voice & audio",
                LABEL,
                false,
            );
        }
        for (x, y, text) in sheet.buttons {
            self.link(x, y, text, ACTIVE, Do::Back);
        }
    }

    fn specimens(&mut self, detail: &Detail, content: &Content, at: usize, set: usize) {
        let (w, h) = (self.width, self.height);
        let count = content.rows.len().max(1);
        let step = (h.saturating_sub(4) / count).clamp(1, 4);
        self.put(
            0,
            0,
            w.saturating_sub(12),
            &format!("Components   /   {:02} of 08", set + 1),
            LABEL,
            false,
        );
        if w >= 12 {
            self.link(w - 11, 0, "All sets  →", INFO, Do::Open("components"));
        }
        let slots = (h.saturating_sub(3).div_ceil(step)).min(count);
        let first = window(at, count, slots);
        for (i, row) in content.rows.iter().enumerate().skip(first).take(slots) {
            let y = 3 + (i - first) * step;
            if y >= h.saturating_sub(1) {
                break;
            }
            if at == i {
                self.fill(0, y, w, 1, SHEET);
            }
            let example = reference::example(set, i, &detail.sample);
            self.put(2, y, 23, &row.label, LABEL, false);
            self.put(27, y, w.saturating_sub(28), &example.0, example.1, true);
            self.area(y, 0..w, Hit::Row(i));
        }
        if h > 1 {
            self.link(
                0,
                h - 1,
                "←  Previous set",
                INFO,
                Do::Open(reference::SETS[(set + 7) % 8]),
            );
            if w >= 28 {
                self.link(
                    w - 12,
                    h - 1,
                    "Next set  →",
                    ACTIVE,
                    Do::Open(reference::SETS[(set + 1) % 8]),
                );
            }
        }
    }
}

impl Detail {
    pub(super) fn overlay(&self, app: &App, (cols, rows): (usize, usize)) -> Option<Overlay> {
        if !self.inspection_open() || !self.origin.current(app) || cols == 0 || rows == 0 {
            return None;
        }
        let width = cols.min(76);
        let inset = if width >= 16 { 3 } else { 0 };
        let inner = width - 2 * inset;
        let mut lines = Vec::new();
        let mut append = |text: &str, tone, bold| {
            for paragraph in terminal::safe_multiline(text).split('\n') {
                lines.extend(
                    wrap(paragraph, inner)
                        .into_iter()
                        .map(|part| (part, tone, bold)),
                );
            }
        };
        let audio = matches!(self.inspect, Some(Inspection::Device(_)));
        let title = match &self.inspect {
            Some(Inspection::Device(device)) => {
                let row = device.row(app);
                let (name, status) = match device {
                    Device::Microphone => {
                        let state = if app.voice.is_active() {
                            app.voice.current_status().0
                        } else {
                            "Mic off"
                        };
                        ("Microphone input", format!("Voice chat · {state}"))
                    }
                    Device::Output => ("Output", "System output".to_owned()),
                };
                append(&row.value, TEXT, true);
                append(&status, SUCCESS, false);
                append("", TEXT, false);
                append(&row.description, SUBDUED, false);
                name
            }
            Some(Inspection::Detail(text)) => {
                append(text, TEXT, false);
                "DETAIL"
            }
            None => {
                append(self.sample.overlay.as_deref()?, TEXT, false);
                "COMPONENT EXAMPLE"
            }
        };
        let height = rows.min((lines.len() + 6).max(9));
        let x = (cols - width) / 2;
        let y = (rows - height) / 2;
        let room = if height >= 6 {
            height - 5
        } else {
            height.saturating_sub(2).max(1)
        };
        let mut buttons = Vec::new();
        let right = x + width - inset;
        let footer = y + height - 1;
        if audio {
            if height >= 3 && inner >= 4 {
                buttons.push((right - 3, y + usize::from(height >= 6), "Esc"));
            }
            if height >= 2 && inner >= 4 {
                buttons.push((right - 4, footer, "Done"));
            }
        } else if height >= 2 && inner >= 3 {
            buttons.push((
                x + inset,
                footer,
                if inner >= 10 { "Esc  Close" } else { "Esc" },
            ));
        }
        Some(Overlay {
            x,
            y,
            width,
            height,
            inset,
            title,
            lines,
            buttons,
            room,
            audio,
        })
    }

    pub(super) fn draw(&self, app: &App, content: &Content, size: (usize, usize)) -> Drawing {
        let mut view = Drawing::new(size);
        if size.0 == 0 || size.1 == 0 {
            return view;
        }
        let at = self.index(&content.rows);
        if self.origin.current(app)
            && let Some(field) = self
                .edit
                .filter(|f| !matches!(f, Field::Filter | Field::Text | Field::Criteria))
        {
            let editor = match field {
                Field::Draft => &app.draft,
                Field::Specimen => &self.sample.text,
                Field::Search => &self.sample.search,
                _ => &self.text,
            };
            let label = content
                .rows
                .get(at)
                .map_or(self.title(), |row| row.label.as_str());
            view.editor(editor, label);
            return view;
        }
        if let Some(heading) = content.gate {
            view.gate(
                content,
                heading,
                at,
                matches!(self.id, "delete" | "remove" | "stop"),
            );
        } else if let Some(set) = reference::set(self.id) {
            view.specimens(self, content, at, set);
        } else {
            view.list(self, content, at);
        }
        if let Some(sheet) = self.overlay(app, size) {
            view.overlay(sheet, self.scroll);
        }
        view
    }

    pub(crate) fn frame(&self, app: &App, size: (usize, usize), tick: usize) -> Frame {
        let content = self.filtered(app);
        let Drawing {
            paper,
            areas,
            cursor,
            ..
        } = self.draw(app, &content, atelier::page_body(size, 0));
        let body = paper.frame(cursor);
        let mut frame = atelier::page_frame(app, size, self.title(), tick, body, 0);
        if self.inspection_open() || self.edit.is_some() {
            app.page_spots.borrow_mut().clear();
        }
        if matches!(self.edit, Some(Field::Text | Field::Criteria)) && self.origin.current(app) {
            let name = content
                .rows
                .get(self.index(&content.rows))
                .map_or(self.title(), |row| row.label.as_str());
            FieldBox::new(app, size).paint(app, &mut frame, self, name);
            return frame;
        }
        let (x, y, _, _) = atelier::page_geometry(size);
        let hits = areas
            .into_iter()
            .filter_map(|area| {
                let id = match &area.hit {
                    Hit::Row(at) => content.rows.get(*at)?.identity.clone(),
                    Hit::Control(action) => format!("{action:?}"),
                    Hit::Editor => format!("{:?}", self.edit),
                };
                let col = area.cols.start;
                if matches!(area.hit, Hit::Editor) {
                    return None;
                }
                let click = Key::Click {
                    row: y + area.row,
                    col: x + col,
                };
                Some(Hotspot {
                    row: area.row,
                    cols: area.cols,
                    intent: Intent::Item(
                        format!("{}:{}:{}", self.id, area.row, fingerprint(id.as_bytes())),
                        vec![click],
                    ),
                })
            })
            .collect();
        atelier::page_hits(app, size, 0, hits);
        frame
    }
}

pub(super) struct FieldBox {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    pub(super) left: usize,
    pub(super) room: usize,
    apply: String,
    back: usize,
}

impl FieldBox {
    pub(super) fn new(app: &App, (cols, rows): (usize, usize)) -> Self {
        let width = if cols < 36 { cols } else { (cols - 6).min(87) };
        let height = rows.min(10);
        let (x, y) = ((cols - width) / 2, (rows - height) / 2);
        let left = x + if width >= 12 { 3 } else { 0 };
        let room = width.saturating_sub(9).max(1);
        let hint = app.keymap.dialog_prompt_hint();
        let apply = if hint.is_empty() {
            "Apply".to_owned()
        } else {
            format!("{hint}  Apply")
        };
        let back = (left + cell_width(&apply) + 2)
            .max(x + 22)
            .min((x + width).saturating_sub(12));
        Self {
            x,
            y,
            width,
            height,
            left,
            room,
            apply,
            back,
        }
    }
    fn button(&self) -> usize {
        self.y + 7.min(self.height.saturating_sub(1))
    }
    fn field(&self) -> usize {
        self.y + 4.min(self.height.saturating_sub(2))
    }
    fn edges(&self) -> [(Range<usize>, bool); 2] {
        [
            (
                self.left..(self.left + cell_width(&self.apply)).min(self.back.saturating_sub(1)),
                true,
            ),
            (self.back..(self.back + 11).min(self.x + self.width), false),
        ]
    }
    pub(super) fn apply(&self, row: usize, col: usize) -> bool {
        row == self.button() && self.edges()[0].0.contains(&col)
    }
    pub(super) fn cancel(&self, row: usize, col: usize) -> bool {
        row == self.button() && self.edges()[1].0.contains(&col)
    }
    pub(super) fn input(&self, row: usize, col: usize) -> bool {
        row == self.field() && (self.left..self.left + self.room).contains(&col)
    }
    fn paint(&self, app: &App, frame: &mut Frame, detail: &Detail, label: &str) {
        let mut paper = Canvas::filled((self.width, self.height), CHROME);
        for y in 0..self.height.min(3) {
            paper.band(0, y, self.width, SHEET);
        }
        let left = self.left - self.x;
        paper.text(
            left,
            1,
            self.width,
            &trim_cells(&terminal::safe(label), self.room),
            TEXT,
            true,
        );
        let (lines, (col, _)) = detail.text.view(self.room, 1);
        let line = lines.first().map_or("", String::as_str);
        let row = self.field() - self.y;
        paper.text(left, row, self.width, &terminal::safe(line), ACTIVE, false);
        let caret = left + col.min(self.room.saturating_sub(1));
        if col >= cell_width(line) {
            paper.text(caret, row, self.width, "▎", ACTIVE, false);
        }
        if let Some((error, true)) = &detail.notice {
            paper.text(
                left,
                5,
                self.width,
                &trim_cells(&terminal::safe(error), self.room),
                ERROR,
                false,
            );
        }
        let mut hits = Vec::new();
        for (cols, apply) in self.edges() {
            if cols.is_empty() {
                continue;
            }
            let text = if apply { &self.apply } else { "Esc  Cancel" };
            let visible = trim_cells(text, cols.len());
            paper.text(
                cols.start - self.x,
                self.button() - self.y,
                cols.end - self.x,
                &visible,
                if apply { ACTIVE } else { SUBDUED },
                true,
            );
            let row = self.button();
            let intent = Intent::Item(
                format!(
                    "{}:{apply}:{}",
                    detail.id,
                    fingerprint(detail.text.text().as_bytes())
                ),
                vec![Key::Click {
                    col: cols.start,
                    row,
                }],
            );
            hits.push(Hotspot { cols, row, intent });
        }
        for line in &mut frame.lines {
            for (style, _) in &mut line.spans {
                *style = crate::dialog::style(BORDER, crate::chrome::BACKGROUND, false);
            }
            line.links.clear();
            line.images.clear();
        }
        let cursor =
            (caret < self.width && row < self.height).then_some((self.x + caret, self.y + row));
        crate::dialog::sheet(
            frame,
            crate::dialog::Panel {
                x: self.x,
                y: self.y,
                width: self.width,
                lines: paper.frame(None).lines,
                cursor,
            },
        );
        *app.page_spots.borrow_mut() = hits;
    }
}
