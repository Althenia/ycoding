use super::{App, Form, PROVIDERS, Reader, State, TRACKS, media::Content};
use crate::{
    chrome::{ACTIVE, INFO, SELECTED, SUBDUED, TEXT, TOOL, WARNING},
    dialog::{self, PANEL, Panel, row, style},
    graphics::{Picture, Slice, decode},
    style::{Color, ContentStyle},
    terminal::{Editor, Frame, cell_width, safe, trim_cells, wrap, wrap_words},
};
use unicode_segmentation::UnicodeSegmentation as _;
use ycoding_client::meeting::Citation;

type Size = (usize, usize);

fn labels(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::<String>::new();
    for part in text.split(" · ") {
        let part = safe(part);
        if let Some(line) = lines.last_mut()
            && cell_width(line) + 3 + cell_width(&part) <= width
        {
            line.push_str(" · ");
            line.push_str(&part);
        } else {
            lines.extend(wrap_words(&part, width));
        }
    }
    lines
}

struct Column {
    width: usize,
    lines: Vec<(String, ContentStyle)>,
    anchor: usize,
}

impl Column {
    fn new(width: usize) -> Self {
        Self {
            width,
            lines: Vec::new(),
            anchor: 0,
        }
    }
    fn add(&mut self, text: &str, ink: Color) {
        let style = style(ink, PANEL, ink == INFO);
        self.lines.extend(
            text.lines()
                .flat_map(|line| wrap_words(line, self.width))
                .map(|line| (line, style)),
        );
    }
    fn exact(&mut self, text: &str, ink: Color) {
        let style = style(ink, PANEL, false);
        for line in text.split('\n') {
            if !crate::terminal_text::needs_escape(line) {
                self.lines
                    .extend(wrap(line, self.width).into_iter().map(|line| (line, style)));
                continue;
            }
            let mut pending = String::new();
            let mut width = 0;
            for cluster in line.graphemes(true) {
                let escaped = safe(cluster);
                let cells = cell_width(&escaped);
                if width + cells > self.width {
                    self.lines.push((std::mem::take(&mut pending), style));
                    width = 0;
                }
                pending.push_str(&escaped);
                width += cells;
            }
            self.lines.push((pending, style));
        }
    }
    fn item(&mut self, selected: bool, text: &str) {
        if selected {
            self.anchor = self.lines.len();
        }
        let ink = if selected {
            style(ACTIVE, SELECTED, true)
        } else {
            style(TEXT, PANEL, false)
        };
        for (i, line) in labels(text, self.width.saturating_sub(2))
            .into_iter()
            .enumerate()
        {
            let marker = if i > 0 {
                " "
            } else if selected {
                "▌"
            } else {
                "·"
            };
            let padding = if selected {
                self.width.saturating_sub(2 + cell_width(&line))
            } else {
                0
            };
            self.lines
                .push((format!("{marker} {line}{}", " ".repeat(padding)), ink));
        }
    }
    fn citation(&mut self, source: &Citation) {
        let mut reference = source.label();
        if !source.id.is_empty() {
            reference.push_str(" · ");
            reference.push_str(&source.id);
        }
        self.lines.extend(
            labels(&reference, self.width)
                .into_iter()
                .map(|line| (line, style(TOOL, PANEL, false))),
        );
        if let Some(excerpt) = &source.excerpt {
            self.exact(excerpt, TEXT);
        }
        if let Some(issue) = &source.issue {
            self.add(issue, WARNING);
        }
    }
    fn field(&mut self, label: &str, value: Option<&str>, ink: Color) {
        if let Some(value) = value {
            self.add(&format!("{label} · {value}"), ink);
        }
    }
    fn cell(
        &self,
        at: usize,
        start: usize,
        room: usize,
        offset: usize,
    ) -> Option<(usize, String, ContentStyle)> {
        let i = start.min(self.lines.len().saturating_sub(room)) + offset;
        self.lines
            .get(i)
            .map(|(text, ink)| (at, text.clone(), *ink))
    }
}

struct Layout {
    left: Column,
    right: Column,
    footer: Vec<String>,
    status: Vec<String>,
    start: usize,
    room: usize,
    end: usize,
}

impl Reader {
    fn content(&self, left: &mut Column, right: &mut Column) {
        let page = &self.page;
        let loc = &self.location;
        if loc.meeting.is_none() {
            if !loc.search.is_empty() {
                left.add(&format!("Search · {}", loc.search), INFO);
            }
            if page.cards.is_empty() && !self.stale {
                left.add("No meetings in this view", SUBDUED);
            }
            for (i, card) in page.cards.iter().enumerate() {
                left.item(i == loc.index, &card.meeting.title);
                left.add(
                    &format!("{} · {}", card.detail(), card.meeting.status),
                    SUBDUED,
                );
                if let Some(issue) = &card.issue {
                    left.add(issue, WARNING);
                }
            }
            return;
        }
        let Some(card) = page.cards.first() else {
            return;
        };
        left.add(&card.meeting.title, INFO);
        left.add(
            &format!(
                "{} · {} · {}",
                card.detail(),
                card.meeting.status,
                card.revision
            ),
            SUBDUED,
        );
        if let Some(issue) = &card.issue {
            left.add(issue, WARNING);
        }
        if let Some(state) = &page.state {
            left.add(
                &format!("Analysis · {state}"),
                if matches!(state.as_str(), "interrupted" | "failed" | "unknown") {
                    WARNING
                } else {
                    INFO
                },
            );
        }
        if card.can_stop_passive() {
            left.field(
                "Recording Session",
                card.meeting.session_id.as_deref(),
                TOOL,
            );
        }
        let focus = loc.finding.is_some();
        if !loc.timeline || focus {
            for (i, item) in page.conclusions.iter().enumerate() {
                left.item(
                    i == loc.index || focus,
                    &format!("{} · {}", item.label(), item.revision),
                );
                left.add(&item.finding.text, TEXT);
                if let Some(reason) = &item.stale_reason {
                    left.add(reason, WARNING);
                }
                if !focus {
                    continue;
                }
                left.field("Acceptance", item.acceptance.as_deref(), TEXT);
                left.field("Work", item.work_state.as_deref(), INFO);
                left.field("Session", item.work_session.as_deref(), TOOL);
                if !item.previous_work() {
                    for (title, output) in [
                        ("Changes", item.diff.as_deref()),
                        ("Verification", item.verification.as_deref()),
                    ] {
                        if let Some(text) = output {
                            left.add(title, INFO);
                            left.exact(text, TEXT);
                        }
                    }
                }
                for source in &item.citations {
                    left.citation(source);
                }
            }
        }
        if !focus && let Some(summary) = &page.summary {
            left.add(summary, TEXT);
        }
        for source in &page.sources {
            if !focus
                || !page
                    .conclusions
                    .iter()
                    .any(|item| item.citations.contains(source))
            {
                left.citation(source);
            }
        }
        if !loc.timeline || self.previewing() {
            return;
        }
        let evidence = if right.width > 0 { right } else { left };
        evidence.add(if focus { "Cited moments" } else { "Evidence" }, INFO);
        if page.moments.is_empty() {
            evidence.add("No evidence reported", SUBDUED);
        }
        for (i, moment) in page.moments.iter().enumerate() {
            evidence.item(i == loc.index, &moment.detail());
            let mut ids = vec![format!("Segment {}", moment.segment.id)];
            if let Some(source) = &moment.source_id {
                ids.push(format!("Source {source}"));
            }
            if let Some(id) = &moment.evidence_id {
                ids.push(format!("Evidence {id}"));
            }
            if let Some(rev) = moment.evidence_revision {
                ids.push(format!("Evidence r{rev}"));
            }
            if let Some(frame) = &moment.frame_id {
                ids.push(format!("Frame {frame}"));
            }
            evidence.lines.extend(
                labels(&ids.join(" · "), evidence.width)
                    .into_iter()
                    .map(|line| (line, style(TOOL, PANEL, false))),
            );
            evidence.exact(&moment.segment.text, TEXT);
            if let Some(text) = moment.original() {
                evidence.exact(&format!("Original · {text}"), SUBDUED);
            }
            if let Some(text) = &moment.segment.translated_text {
                evidence.exact(&format!("Translation · {text}"), SUBDUED);
            }
        }
    }

    fn help(&self, app: &App, size: Size) -> Vec<String> {
        let mut help = Vec::new();
        let key = |name| {
            app.keymap
                .label(name, false)
                .map(|s| s.replace("enter", "Enter"))
        };
        if let Some(form) = self.form {
            let action = match form {
                Form::Search => "search",
                Form::Import => "import",
                Form::Question | Form::Sources => "analyze",
                Form::Correction | Form::Rename => "save",
                Form::Delete => "delete",
                Form::Device | Form::Track | Form::Provider => "start",
            };
            let submit = app.keymap.dialog_prompt_hint();
            if !submit.is_empty() {
                help.push(format!("{submit} {action}"));
            }
            match form {
                Form::Import if !self.input.text().trim().starts_with("yminutes://") => {
                    help.push("Tab provider".into())
                }
                Form::Question => help.push("Tab sources".into()),
                Form::Sources => help.push("Tab question".into()),
                Form::Device | Form::Provider | Form::Track => {
                    help.push("Tab field".into());
                    help.push("←→ choose".into());
                }
                _ => {}
            }
            help.push("Esc back".into());
            return help;
        }
        let loc = &self.location;
        let history = loc.meeting.is_none();
        let focused = loc.finding.is_some();
        let enabled = app.online && !self.stale;
        if enabled {
            if let Some(card) = self.active_capture() {
                help.push(
                    if card.meeting.status == "recording" {
                        "P Stop recording"
                    } else {
                        "P Recover recording"
                    }
                    .into(),
                );
            } else if self.analyzing() {
                help.push("x cancel".into());
            } else if history {
                help.extend(["/ search".into(), "i Import".into(), "p Passive".into()]);
            } else if focused {
                for (action, hint) in [
                    ("confirm", "y confirm"),
                    ("reject-finding", "r reject"),
                    ("draft", "d draft task"),
                    ("implement", "w start work"),
                ] {
                    if self.permitted(action).is_some() {
                        help.push(hint.into());
                    }
                }
                if self
                    .work_session()
                    .is_some_and(|id| !crate::switcher::suppressed(app, id))
                {
                    help.push("o open work".into());
                }
                if dialog::pane(size).is_some() {
                    help.push("←→ resize".into());
                }
            } else {
                help.extend([
                    "Tab findings / moments".into(),
                    "a analyze".into(),
                    "t rename".into(),
                    "D delete".into(),
                ]);
            }
            if !loc.timeline
                && loc.index < self.len()
                && let Some(submit) = key("dialog.select.submit")
            {
                help.insert(
                    0,
                    format!("{submit} {}", if history { "open" } else { "cite" }),
                );
            }
            if loc.timeline
                && !self.analyzing()
                && self.active_capture().is_none()
                && let Some(moment) = self.page.moments.get(loc.index)
            {
                if moment.finalised {
                    help.push("c correct".into());
                }
                if self.media_moment(app).is_some() {
                    if moment.can_frame() {
                        help.insert(0, "f frame".into());
                    }
                    if moment.can_clip() {
                        help.insert(0, "l clip".into());
                    }
                }
            }
            if self.page.cursor.is_some() && (history || loc.timeline) {
                help.insert(0, "n more".into());
            }
            if self.len() > 1
                && let (Some(prev), Some(next)) =
                    (key("dialog.select.prev"), key("dialog.select.next"))
            {
                help.push(format!("{prev}{next} select"));
            }
        }
        if app.online {
            help.push("g refresh".into());
        }
        if let (Some(up), Some(down)) =
            (key("dialog.select.page_up"), key("dialog.select.page_down"))
        {
            help.push(format!("{up}/{down} scroll"));
        }
        help.push("Esc back".into());
        help
    }

    fn form_content<'a>(
        &'a self,
        app: &App,
        form: Form,
        column: &mut Column,
    ) -> Option<&'a Editor> {
        let provider = if self.provider == 0 {
            "Choose a provider"
        } else {
            PROVIDERS[self.provider]
        };
        let mut input = &self.input;
        match form {
            Form::Import => {
                column.add("Import recording · runtime computer", INFO);
                if self.input.text().trim().starts_with("yminutes://") {
                    column.add("Saved package · No new transcription", ACTIVE);
                } else {
                    column.add(&format!("Send file to · {provider}"), WARNING);
                }
                column.add("Project file or yminutes:// package", TEXT);
            }
            Form::Provider | Form::Track | Form::Device => {
                column.add("Passive recording · local runtime", INFO);
                if app.remote_runtime() || app.id.is_none() {
                    column.add("Open a local project Session first", WARNING);
                }
                column.item(
                    form == Form::Track,
                    &format!(
                        "Source · {}",
                        if self.track == 0 {
                            "Choose a source"
                        } else {
                            TRACKS[self.track]
                        }
                    ),
                );
                column.item(form == Form::Provider, &format!("Provider · {provider}"));
                column.item(form == Form::Device, "Device ID · runtime computer");
                column.add(
                    "For screen evidence, Import an authorized YMinutes package.",
                    SUBDUED,
                );
            }
            Form::Question | Form::Sources => {
                column.add(
                    "Private analysis · meeting evidence and selected files",
                    INFO,
                );
                column.add("One project file per line, e.g. api.json#L1-L24", SUBDUED);
                if form == Form::Sources {
                    column.field("Question", Some(&self.input.text()), TEXT);
                    input = &self.sources;
                    column.add("Project files", INFO);
                } else {
                    if !self.sources.is_empty() {
                        column.field("Project files", Some(&self.sources.text()), TEXT);
                    }
                    column.add("Question", INFO);
                }
            }
            Form::Correction => column.add("Correct evidence · keep original", INFO),
            Form::Rename => column.add("Rename meeting", INFO),
            Form::Search => column.add("Search project meetings", INFO),
            Form::Delete => {
                column.add("Delete permanently?", WARNING);
                column.add(
                    "Removes meeting and analysis, not files or linked work.",
                    TEXT,
                );
                column.add(&self.page.cards[0].meeting.title, INFO);
                return None;
            }
        }
        Some(input)
    }

    fn status<'a>(&'a self, app: &'a App) -> Option<&'a str> {
        if !app.online {
            return Some("Offline · reconnect and refresh");
        }
        if app.meeting.pending.is_some() {
            return Some(match self.action.as_deref() {
                Some("analyze") => "Analyzing privately · x cancel",
                Some("cancel") => "Cancellation requested…",
                Some("import") => "Importing recording…",
                Some("passive-start") => "Starting passive recording…",
                Some("passive-stop") => "Stopping passive recording…",
                Some(_) => "Updating…",
                None => "Reading meetings…",
            });
        }
        self.notice
            .as_deref()
            .or(self.page.issue.as_deref())
            .or(app.meeting.feedback.as_deref())
    }

    fn layout(&self, app: &App, size: Size) -> Layout {
        let (_, _, width, height) = dialog::page_geometry(size);
        let w = width.saturating_sub(2);
        let split = self.form.is_none()
            && self.help.is_none()
            && self.location.finding.is_some()
            && dialog::pane(size).is_some();
        let first = if split {
            w * self.split.unwrap_or(45) / 100
        } else {
            w
        };
        let mut left = Column::new(first);
        let mut right = Column::new(w.saturating_sub(first + 3));
        let help = self.help(app, size);
        let mut footer = Vec::new();
        if self.help.is_some() {
            left.add("Review keys", INFO);
            for hint in help {
                left.add(&hint, TEXT);
            }
            footer.push("? or Esc back".into());
        } else {
            if self.form.is_none() {
                self.content(&mut left, &mut right);
            }
            let mut line = String::new();
            let limit = if height >= 13 || self.form.is_some() {
                2
            } else {
                1
            };
            for hint in &help {
                let needed = cell_width(hint) + if line.is_empty() { 0 } else { 3 };
                let last = footer.len() + 1 == limit;
                let reserve = if last && self.form.is_none() { 9 } else { 0 };
                if cell_width(&line) + needed + reserve > w {
                    if last
                        || cell_width(hint)
                            > w.saturating_sub(if self.form.is_none() { 9 } else { 0 })
                    {
                        continue;
                    }
                    if !line.is_empty() {
                        footer.push(std::mem::take(&mut line));
                    }
                }
                if !line.is_empty() {
                    line.push_str(" · ");
                }
                line.push_str(hint);
            }
            if self.form.is_none() {
                if !line.is_empty() && cell_width(&line) + 9 > w {
                    footer.push(std::mem::take(&mut line));
                }
                if !line.is_empty() {
                    line.push_str(" · ");
                }
                line.push_str("? keys");
            }
            footer.push(line);
        }
        let mut status = Vec::new();
        if self.help.is_none()
            && let Some(note) = self.status(app)
        {
            status = wrap_words(note, w);
            status.truncate(if height >= 14 { 3 } else { 1 });
        }
        let room = height
            .saturating_sub(footer.len() + status.len() + 1)
            .max(1);
        let end = left.lines.len().max(right.lines.len()).saturating_sub(room);
        let start = self
            .help
            .or(self.location.offset)
            .unwrap_or_else(|| {
                if self.location.index == 0 {
                    0
                } else {
                    left.anchor.max(right.anchor).saturating_sub(room / 3)
                }
            })
            .min(end);
        Layout {
            left,
            right,
            footer,
            status,
            start,
            room,
            end,
        }
    }

    pub(super) fn viewport(&self, app: &App, size: Size) -> (usize, usize, usize) {
        let page = self.layout(app, size);
        (page.start, page.room, page.end)
    }

    pub(in crate::meeting) fn panel(&self, app: &App, size: Size) -> Panel {
        if let Some(preview) = self.current_preview(app) {
            return self.preview_panel(size, preview, app.settings.graphics_mode() == "text");
        }
        let (x, y, width, height) = dialog::page_geometry(size);
        let w = width.saturating_sub(2);
        let mut page = self.layout(app, size);
        let mut panel = Panel {
            x,
            y,
            width,
            lines: vec![row(width, vec![]); height],
            cursor: None,
        };
        let project = self
            .page
            .project
            .as_deref()
            .unwrap_or(&app.location.directory);
        let heading = if w < 26 {
            "Engineering · Private".into()
        } else {
            format!("Engineering · Private · {project}")
        };
        let progress = if page.end > 0 {
            format!(
                "{}–{} / {}",
                page.start + 1,
                page.start + page.room,
                page.end + page.room
            )
        } else {
            String::new()
        };
        let count = cell_width(&progress);
        let mut head = Vec::new();
        if count > 0 && w >= count + 24 {
            head.push((
                1,
                trim_cells(&safe(&heading), w - count - 2),
                style(INFO, PANEL, true),
            ));
            head.push((1 + w - count, progress, style(SUBDUED, PANEL, false)));
        } else {
            head.push((1, trim_cells(&safe(&heading), w), style(INFO, PANEL, true)));
        }
        panel.lines[0] = row(width, head);
        for (i, text) in page.footer.iter().rev().enumerate() {
            panel.lines[height - 1 - i] =
                row(width, vec![(1, text.clone(), style(SUBDUED, PANEL, false))]);
        }
        for (i, text) in page.status.iter().enumerate() {
            panel.lines[page.room + 1 + i] =
                row(width, vec![(1, text.clone(), style(WARNING, PANEL, false))]);
        }
        if let Some(form) = self.form
            && let Some(input) = self.form_content(app, form, &mut page.left)
        {
            let visible = page.room.saturating_sub(page.left.lines.len()).clamp(1, 4);
            let (lines, (col, line)) = input.view(w, visible);
            let at = 1 + page.left.lines.len().min(page.room - visible);
            for (i, text) in lines.into_iter().take(visible).enumerate() {
                let mut text = trim_cells(&safe(&text), w);
                text.push_str(&" ".repeat(w.saturating_sub(cell_width(&text))));
                panel.lines[at + i] = row(width, vec![(1, text, style(TEXT, SELECTED, false))]);
            }
            if !matches!(form, Form::Track | Form::Provider) {
                panel.cursor = Some((x + 1 + col.min(w - 1), y + at + line.min(visible - 1)));
            }
            page.room = at - 1;
        }
        for i in 0..page.room {
            let mut spans = Vec::new();
            if let Some(cell) = page.left.cell(1, page.start, page.room, i) {
                spans.push(cell);
            }
            if let Some(cell) = page
                .right
                .cell(page.left.width + 4, page.start, page.room, i)
            {
                spans.push(cell);
            }
            panel.lines[1 + i] = row(width, spans);
        }
        panel
    }

    fn media_bounds(&self, size: Size) -> (usize, usize) {
        let w = dialog::page_geometry(size).2.saturating_sub(2);
        if self.location.finding.is_some() && dialog::pane(size).is_some() {
            let left = w * self.split.unwrap_or(45) / 100;
            return (left + 4, w - left - 3);
        }
        (1, w)
    }

    fn preview_panel(&self, size: Size, content: &Content, text: bool) -> Panel {
        let (x, y, width, height) = dialog::page_geometry(size);
        let (at, space) = self.media_bounds(size);
        let mut panel = Panel {
            x,
            y,
            width,
            lines: Vec::with_capacity(height),
            cursor: None,
        };
        let moment = &self.page.moments[self.location.index];
        let mut left = Column::new(at.saturating_sub(4));
        if at > 1 {
            self.content(&mut left, &mut Column::new(space));
        }
        let mut right = Column::new(space);
        let detail = moment.detail();
        let time = detail.split(" · ").next().unwrap_or_default();
        let title = trim_cells(
            &safe(&format!("r{} · {time}", moment.revision)),
            space.saturating_sub(2),
        );
        right.item(true, &title);
        let footer = match content {
            Content::Loading { .. } => {
                right.add("Verifying preview…", INFO);
                right.exact(&moment.segment.text, TEXT);
                "Esc cancel"
            }
            Content::Frame(_, (w, h)) => {
                let dimensions = format!("PNG · {w}×{h}");
                let caption = moment
                    .frame_id
                    .as_deref()
                    .filter(|_| moment.can_frame())
                    .map(|id| format!("{dimensions} · {id}.png"))
                    .filter(|name| cell_width(name) <= space);
                right.add(caption.as_deref().unwrap_or(&dimensions), INFO);
                if text {
                    right.add("Text mode · graphics off", SUBDUED);
                    right.exact(&moment.segment.text, TEXT);
                } else {
                    right
                        .lines
                        .resize(height - 3, (String::new(), style(TEXT, PANEL, false)));
                    right.add(&moment.segment.text, TEXT);
                }
                "Esc close"
            }
            Content::Clip(clip) => {
                right.add(&format!("WAV · {:.1} s", clip.duration.as_secs_f64()), INFO);
                right.add(&clip.wave, INFO);
                if let Some(error) = self.notice.as_deref() {
                    right.add(error, WARNING);
                } else {
                    right.add("This computer only", SUBDUED);
                }
                right.exact(&moment.segment.text, TEXT);
                if clip.playing() {
                    "Space stop · Esc close"
                } else {
                    "Space play · Esc close"
                }
            }
        };
        panel.lines.push(row(
            width,
            vec![(1, "Engineering · Private".into(), style(INFO, PANEL, true))],
        ));
        let body = height - 2;
        for i in 0..body {
            let spans = [
                left.cell(1, self.location.offset.unwrap_or(0), body, i),
                right.cell(at, 0, body, i),
            ]
            .into_iter()
            .flatten()
            .collect();
            panel.lines.push(row(width, spans));
        }
        panel.lines.push(row(
            width,
            vec![(1, footer.into(), style(SUBDUED, PANEL, false))],
        ));
        panel
    }
}

impl State {
    pub(crate) fn mount_preview(&self, app: &App, frame: &mut Frame, size: Size) {
        if !crate::meeting::presentation::usable(size) || app.settings.graphics_mode() == "text" {
            return;
        }
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let Some(Content::Frame(image, dimensions)) = reader.current_preview(app) else {
            return;
        };
        let (x, y, _, height) = dialog::page_geometry(size);
        let (at, space) = reader.media_bounds(size);
        let room = height - 5;
        let (cw, ch) = app.pictures.cell();
        let (w, h) = decode::fit(*dimensions, (space as u32 * cw, room as u32 * ch), true);
        let cols = (w.div_ceil(cw) as usize).clamp(1, space);
        let rows = (h.div_ceil(ch) as usize).clamp(1, room);
        let col = x + at + (space - cols) / 2;
        let top = y + 3 + (room - rows) / 2;
        let Color::Rgb { r, g, b } = crate::theme::resolve(app, PANEL) else {
            return;
        };
        for slice in Slice::rows(
            Picture::Ready(image.clone()),
            "Meeting frame",
            col as u16,
            cols as u16,
            rows as u16,
            [r, g, b],
        ) {
            let line = &mut frame.lines[top + usize::from(slice.row)];
            *line = line.clone().with_images(frame.width, vec![slice]);
        }
    }
}
