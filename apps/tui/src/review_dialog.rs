//! Layout and hit targets for the pending decision editor.
use crate::{
    chrome,
    dialog::{self, CompactPanel, FOCUSED, FOCUSED_TEXT, PANEL, Panel, SUBDUED, TEXT, style},
    dock,
    session::{App, DecisionDraft, DecisionState},
    terminal::{self, Line},
};
use crossterm::style::{Color, ContentStyle};
use std::ops::Range;

type Cells = Vec<(usize, String, ContentStyle)>;
pub(crate) const MAX_ROWS: usize = 13;
const LABEL_COL: usize = 10;
const ALIGNED_MIN: usize = 44;

struct Button {
    columns: Range<usize>,
    index: usize,
    text: String,
    ink: ContentStyle,
}

fn buttons(actions: &[&str], selected: Option<usize>, width: usize) -> Vec<Vec<Button>> {
    let mut rows = Vec::<Vec<Button>>::new();
    let mut end = 0;
    for (index, action) in actions.iter().enumerate() {
        let ink = if selected != Some(index) {
            style(TEXT, chrome::BAND, false)
        } else if matches!(*action, "Deny" | "Reject question" | "Stop") {
            style(chrome::DESTRUCTIVE_TEXT, chrome::ERROR, true)
        } else {
            style(FOCUSED_TEXT, FOCUSED, true)
        };
        let lines = wrap(action, width.saturating_sub(4).max(1));
        let inner = lines
            .iter()
            .map(|line| terminal::cell_width(line))
            .max()
            .unwrap_or(0);
        let packed = lines.len() == 1 && end > 0 && end + 1 + inner + 4 <= width;
        for (part, line) in lines.iter().enumerate() {
            let start = if packed { end + 1 } else { 0 };
            if !packed {
                rows.push(Vec::new());
            }
            let marker = if selected == Some(index) && part == 0 {
                '▸'
            } else {
                ' '
            };
            let pad = " ".repeat(inner - terminal::cell_width(line));
            rows.last_mut().unwrap().push(Button {
                columns: start..start + inner + 4,
                index,
                text: format!("[{marker} {line}{pad}]"),
                ink,
            });
            end = if lines.len() == 1 {
                start + inner + 4
            } else {
                0
            };
        }
    }
    rows
}

struct Description {
    rows: Vec<Cells>,
    width: usize,
}

impl Description {
    fn push(&mut self, text: &str, ink: Color, bold: bool) {
        self.rows.extend(
            wrap(text, self.width)
                .into_iter()
                .map(|line| vec![(0, line, style(ink, PANEL, bold))]),
        );
    }

    fn push_kv(&mut self, label: Option<&str>, text: &str, value_ink: Color, value_bg: Color) {
        if self.width >= ALIGNED_MIN {
            let val_x = LABEL_COL + 1;
            let val_w = self.width.saturating_sub(val_x).max(1);
            let lines = wrap(text, val_w);
            for (index, line) in lines.into_iter().enumerate() {
                let mut cells = Vec::new();
                if index == 0
                    && let Some(label) = label
                {
                    cells.push((
                        0,
                        terminal::trim_cells(label, LABEL_COL),
                        style(SUBDUED, PANEL, false),
                    ));
                }
                let display = if value_bg != PANEL {
                    let used = terminal::cell_width(&line);
                    format!("{line}{}", " ".repeat(val_w.saturating_sub(used)))
                } else {
                    line
                };
                cells.push((val_x, display, style(value_ink, value_bg, false)));
                self.rows.push(cells);
            }
            return;
        }
        if let Some(label) = label {
            self.push(label, SUBDUED, true);
        }
        for line in wrap(text, self.width) {
            let display = if value_bg != PANEL {
                let used = terminal::cell_width(&line);
                format!("{line}{}", " ".repeat(self.width.saturating_sub(used)))
            } else {
                line
            };
            self.rows
                .push(vec![(0, display, style(value_ink, value_bg, false))]);
        }
    }

    fn push_escalation(&mut self, text: &str, show_label: bool) {
        let heading = "Project escalation";
        let heading_w = terminal::cell_width(heading);
        if show_label
            && self.width >= ALIGNED_MIN
            && heading_w + 2 + terminal::cell_width(text) <= self.width
            && !text.contains('\n')
        {
            self.rows.push(vec![
                (0, heading.into(), style(chrome::WARNING, PANEL, true)),
                (
                    heading_w + 2,
                    terminal::safe(text),
                    style(SUBDUED, PANEL, false),
                ),
            ]);
            return;
        }
        if show_label {
            self.push(heading, chrome::WARNING, true);
        }
        self.push(text, SUBDUED, false);
    }

    fn push_provenance(&mut self, items: &[String]) {
        if items.is_empty() {
            return;
        }
        let max_w = if self.width >= ALIGNED_MIN {
            self.width.saturating_sub(LABEL_COL + 1).max(1)
        } else {
            self.width
        };
        let mut packed = Vec::<String>::new();
        let mut current = String::new();
        for item in items {
            let safe = terminal::safe(item);
            let joined = if current.is_empty() {
                safe.clone()
            } else {
                format!("{current} · {safe}")
            };
            if !current.is_empty() && terminal::cell_width(&joined) > max_w {
                packed.push(std::mem::take(&mut current));
                current = safe;
            } else {
                current = joined;
            }
        }
        if !current.is_empty() {
            packed.push(current);
        }
        for (index, line) in packed.into_iter().enumerate() {
            self.push_kv((index == 0).then_some("Source"), &line, SUBDUED, PANEL);
        }
    }

    fn new(
        draft: &DecisionDraft,
        width: usize,
        full_title: Option<&str>,
        unplaced_label: Option<&str>,
    ) -> Self {
        let mut body = Self {
            rows: Vec::new(),
            width,
        };
        if let Some(title) = full_title {
            body.push(title, TEXT, true);
        }
        if let Some(field) = &draft.structured {
            let prompt = field.prompt();
            let external_url = field.external_url();
            for (index, line) in prompt.iter().enumerate() {
                let (ink, bold) = if index == 0 {
                    (TEXT, true)
                } else if external_url.as_deref() == Some(line.as_str()) {
                    (chrome::INFO, false)
                } else if line == "Ctrl+O open in browser" {
                    (SUBDUED, false)
                } else {
                    (TEXT, false)
                };
                body.push(line, ink, bold);
            }
            if let Some(constraints) = field.constraints() {
                body.push(&constraints, SUBDUED, false);
            }
            if let Some(note) = field.assessment_note() {
                body.push(&note, chrome::WARNING, false);
            }
        }
        if let Some(label) = unplaced_label {
            body.push(label, SUBDUED, true);
        }
        let mut prev_label = "";
        for (label, text) in &draft.request.detail {
            let show = prev_label != *label;
            prev_label = label;
            match *label {
                "Recovery" => body.push(text, chrome::WARNING, false),
                "Interrupted tools" => {
                    body.push_kv(show.then_some("Tools"), text, SUBDUED, PANEL);
                }
                "Question" => body.push(text, TEXT, false),
                "Project escalation" => body.push_escalation(text, show),
                "Command" => {
                    body.push_kv(show.then_some("Command"), text, TEXT, chrome::BAND);
                }
                other => {
                    body.push_kv(show.then_some(other), text, TEXT, PANEL);
                }
            }
        }
        let mut provenance = draft.request.provenance.clone();
        if let Some(location) = &draft.request.location {
            provenance.push(format!("Location {}", location.directory));
        }
        body.push_provenance(&provenance);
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

fn divider_row(kind: &str, position: Option<&str>, width: usize) -> Cells {
    let rule = style(chrome::BORDER, PANEL, false);
    let label = style(SUBDUED, PANEL, true);
    let pos_style = style(SUBDUED, PANEL, false);
    let kind_w = terminal::cell_width(kind);
    let pos_w = position.map_or(0, terminal::cell_width);

    if let Some(pos) = position {
        let full_need = 3 + kind_w + 2 + pos_w + 3;
        if full_need <= width {
            let mid = width - full_need;
            let mut cells = vec![
                (0, "── ".into(), rule),
                (3, kind.to_owned(), label),
                (3 + kind_w + 1, "─".repeat(mid), rule),
            ];
            let pos_x = width - pos_w - 3;
            cells.push((pos_x, pos.to_owned(), pos_style));
            cells.push((width - 2, "──".into(), rule));
            return cells;
        }
        if kind_w + 2 + pos_w <= width {
            let gap = width - kind_w - pos_w;
            let mut cells = vec![(0, kind.to_owned(), label)];
            if gap >= 3 {
                cells.push((kind_w + 1, "─".repeat(gap - 2), rule));
            }
            cells.push((width - pos_w, pos.to_owned(), pos_style));
            return cells;
        }
    }
    if 3 + kind_w + 2 <= width {
        let tail = width - (3 + kind_w + 1);
        return vec![
            (0, "── ".into(), rule),
            (3, kind.to_owned(), label),
            (3 + kind_w + 1, "─".repeat(tail), rule),
        ];
    }
    vec![(0, kind.to_owned(), label)]
}

pub(crate) struct Layout {
    pub dialog: CompactPanel,
    choices: Vec<(usize, usize)>,
    buttons: Vec<(usize, Range<usize>, usize)>,
    first: usize,
    page: usize,
    limit: usize,
}

impl Layout {
    pub fn action_at(&self, row: usize, col: usize) -> Option<usize> {
        let panel = &self.dialog.panel;
        let row = row.checked_sub(panel.y)?;
        let col = col.checked_sub(panel.x)?;
        self.buttons.iter().find_map(|(at, columns, index)| {
            (*at == row && columns.contains(&col)).then_some(*index)
        })
    }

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

fn choices(draft: &DecisionDraft, width: usize, editable: bool) -> Choices {
    let mut rows = Vec::new();
    let mut focus = 0;
    let mut other = None;
    let Some(field) = &draft.structured else {
        return Choices { rows, focus, other };
    };
    let (choices, focused) = field.choices();
    let subdued = style(SUBDUED, PANEL, false);
    for (index, choice) in choices.iter().enumerate() {
        let active = editable && index == focused;
        if active {
            focus = rows.len();
        }
        let marker = format!(
            "{} [{}] ",
            if active { "▸" } else { " " },
            if choice.selected { "x" } else { " " }
        );
        let inset = terminal::cell_width(&marker).min(width.saturating_sub(1));
        let mut label =
            wrap(&terminal::safe(&choice.label), width.saturating_sub(inset)).into_iter();
        let head = format!("{marker}{}", label.next().unwrap_or_default());
        let ink = style(if active { FOCUSED } else { TEXT }, PANEL, active);
        let used = terminal::cell_width(&head);
        let mut cells = vec![(0, head, ink)];
        let mut description = choice.description.as_deref().map(terminal::safe);
        let beside = description.as_ref().is_some_and(|text| {
            label.len() == 0
                && !text.contains('\n')
                && used + 2 + terminal::cell_width(text) <= width
        });
        if beside && let Some(text) = description.take() {
            cells.push((used + 2, text, subdued));
        }
        let hit = editable.then_some(index);
        rows.push((cells, hit));
        rows.extend(label.map(|line| (vec![(inset, line, ink)], hit)));
        if let Some(text) = description {
            rows.extend(
                wrap(&text, width.saturating_sub(inset))
                    .into_iter()
                    .map(|line| (vec![(inset, line, subdued)], hit)),
            );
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

fn take(free: &mut usize, want: usize) -> usize {
    let taken = want.min(*free);
    *free -= taken;
    taken
}

fn status_badge(app: &App, draft: &DecisionDraft, state: DecisionState) -> (Vec<String>, Color) {
    match state {
        DecisionState::Submitting => (
            vec![" SUBMITTING ".into(), " SENDING ".into()],
            chrome::WARNING,
        ),
        DecisionState::Uncertain => (vec![" UNCERTAIN ".into()], chrome::ERROR),
        DecisionState::Settled => (vec![" SETTLED ".into(), " DONE ".into()], SUBDUED),
        DecisionState::Syncing => (vec![" SYNCING ".into(), " WAIT ".into()], chrome::WARNING),
        DecisionState::Active if draft.request.is_review() => {
            (vec![" REVIEW BOX ".into(), " BOX ".into()], TEXT)
        }
        DecisionState::Active => {
            let live_count = app.live_decisions().count();
            let mut labels = Vec::new();
            if live_count > 1
                && let Some(pos) = app
                    .live_decisions()
                    .position(|item| item.identity == draft.request.identity)
            {
                labels.push(format!(" LIVE REQUEST · {}/{live_count} ", pos + 1));
            }
            labels.push(" LIVE REQUEST ".into());
            labels.push(" LIVE ".into());
            (labels, TEXT)
        }
    }
}

pub(crate) fn layout(app: &App, size: (usize, usize)) -> Layout {
    let dock = crate::view::decision_dock_budget(app, size);
    let (width, max_height) = dock.map_or_else(
        || {
            (
                dialog::bounded_width(size.0, dialog::PANEL_WIDTH),
                dialog::bounded_height(size.1, MAX_ROWS),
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
    let state = draft.map_or(DecisionState::Active, |draft| app.decision_state(draft));
    let editable = matches!(state, DecisionState::Active | DecisionState::Syncing);
    let title = terminal::safe(draft.map_or("Decision request", |d| d.request.title.as_str()));
    let esc = width.saturating_sub(right + 3);
    let title_room = esc.saturating_sub(left + 1);
    let accent = if state == DecisionState::Settled {
        SUBDUED
    } else {
        draft.map_or(chrome::WARNING, |draft| {
            let kind = draft.request.answer_kind();
            if kind.starts_with("Hard guardrail") {
                chrome::ERROR
            } else if kind.starts_with("Permission")
                || kind.starts_with("Guardrail")
                || kind.starts_with("Recovery")
            {
                chrome::WARNING
            } else {
                chrome::INFO
            }
        })
    };
    let mut heading = vec![(
        left,
        terminal::trim_cells(&title, title_room),
        style(accent, PANEL, true),
    )];
    if let Some(draft) = draft {
        let (labels, badge_fg) = status_badge(app, draft, state);
        if let Some(label) = labels.into_iter().find(|label| {
            terminal::cell_width(&title) + terminal::cell_width(label) + 3 <= title_room
        }) {
            let badge_w = terminal::cell_width(&label);
            heading.push((
                esc - badge_w - 2,
                label,
                style(badge_fg, chrome::BAND, true),
            ));
        }
    }
    if esc > left {
        heading.push((esc, "esc".into(), subdued));
    }
    let mut lines = Vec::<Line>::new();
    let mut cursor = None;
    let mut targets = Vec::new();
    let mut hits = Vec::new();
    let mut scroll = (0, 0, 0);
    let mut close_row = 0;
    if let Some(draft) = draft {
        let mut free = max_height;
        let editor = if editable {
            match &draft.structured {
                Some(field) => field.editor(),
                None => draft.request.plain_answer.then_some(&draft.answer),
            }
        } else {
            None
        };
        let listed = choices(draft, content, editable);
        let actions = if editable {
            draft.request.actions.as_slice()
        } else {
            &[]
        };
        let selected = editable.then_some(draft.selected).flatten();
        let button_rows = buttons(actions, selected, content);
        let editor_lines = editor.map_or(0, |editor| editor.view(content.max(1), 3).0.len().max(1));
        let part_need = listed.rows.len() + editor_lines;
        let need_o = part_need + button_rows.len();
        let feedback = app.review_feedback(draft).map(|(message, error)| {
            let ink = if error {
                chrome::ERROR
            } else {
                chrome::WARNING
            };
            (wrap(message, content), style(ink, PANEL, true))
        });

        let kind = match state {
            DecisionState::Settled => "Read-only · request settled".to_owned(),
            DecisionState::Uncertain => "Read-only · outcome uncertain".to_owned(),
            DecisionState::Submitting => "Submitting · waiting for settlement".to_owned(),
            DecisionState::Active | DecisionState::Syncing => {
                draft.structured.as_ref().map_or_else(
                    || draft.request.answer_kind().to_owned(),
                    |field| field.answer_kind(),
                )
            }
        };
        let labelled = terminal::cell_width(&kind) <= content;
        let focus_span = selected.map_or(1, |selected| {
            button_rows
                .iter()
                .filter(|row| row.iter().any(|button| button.index == selected))
                .count()
                .max(1)
        });

        let heading_rows = take(&mut free, 1);
        let hint = take(&mut free, 1);
        let o_min = usize::from(part_need > 0) + if actions.is_empty() { 0 } else { focus_span };
        let mut o = take(&mut free, need_o.min(o_min));
        let status = take(
            &mut free,
            feedback.as_ref().map_or(0, |(rows, _)| rows.len().min(2)),
        );
        let mut body = Description::new(
            draft,
            content,
            (terminal::cell_width(&title) > title_room).then_some(title.as_str()),
            (!labelled).then_some(kind.as_str()),
        );
        if let Some((rows, ink)) = &feedback
            && rows.len() > status
        {
            body.push("Decision feedback", SUBDUED, true);
            body.rows
                .extend(rows.iter().map(|text| vec![(0, text.clone(), *ink)]));
        }
        let need_d = body.rows.len();
        let mut d = take(&mut free, need_d.min(1));
        o += take(
            &mut free,
            need_o.min(4.max(max_height / 2)).saturating_sub(o),
        );
        d += take(&mut free, need_d.min(3).saturating_sub(d));
        let label = if labelled { take(&mut free, 1) } else { 0 };
        d += take(&mut free, need_d - d);
        o += take(&mut free, need_o - o);
        let top_rule = take(&mut free, 1);
        let gap_actions = take(&mut free, usize::from(part_need > 0 && !actions.is_empty()));
        let gap_choice = take(&mut free, usize::from(label == 0 && need_d > d));
        let bottom = take(&mut free, usize::from(dock.is_none() && max_height >= 10));

        let limit = need_d - d;
        let first = draft.scroll.min(limit);
        scroll = (first, d, limit);
        let position = (limit > 0).then(|| format!("{}–{} of {}", first + 1, first + d, need_d));
        let right_aligned = |text: &str| content.saturating_sub(terminal::cell_width(text));

        if top_rule > 0 {
            let rule_ink = if state == DecisionState::Settled {
                chrome::BORDER
            } else {
                accent
            };
            lines.push(row(vec![(
                0,
                "─".repeat(content),
                style(rule_ink, PANEL, false),
            )]));
        }
        close_row = lines.len();
        if heading_rows > 0 {
            lines.push(dialog::row(width, heading));
        }
        for cells in body.rows.iter().skip(first).take(d) {
            lines.push(row(cells.clone()));
        }
        if gap_choice > 0 {
            lines.push(row(position
                .iter()
                .map(|text| (right_aligned(text), text.clone(), subdued))
                .collect()));
        }
        if label > 0 {
            lines.push(row(divider_row(&kind, position.as_deref(), content)));
        }

        let shown = if part_need == 0 {
            button_rows.len().min(o)
        } else if o == 1 {
            usize::from(selected.is_some()).min(button_rows.len())
        } else {
            button_rows.len().min(o.saturating_sub(1))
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
            let (start, choice) = listed
                .other
                .map_or((0, None), |(row, choice)| (row, Some(choice)));
            if editor.text().is_empty() {
                let placeholder = draft
                    .structured
                    .as_ref()
                    .map_or("Type answer…", |field| field.placeholder());
                focus = start;
                caret = Some(0);
                part.insert(
                    start,
                    (
                        band(placeholder, style(SUBDUED, chrome::BAND, false)),
                        choice,
                    ),
                );
            } else {
                let (values, at) = editor.view(content.max(1), rows);
                focus = start + at.1;
                caret = Some(at.0);
                for (offset, text) in values.into_iter().enumerate() {
                    part.insert(
                        start + offset,
                        (band(&text, style(TEXT, chrome::BAND, false)), choice),
                    );
                }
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
        let focused = |row: &Vec<Button>| {
            selected.is_some_and(|selected| row.iter().any(|button| button.index == selected))
        };
        let first_row = button_rows.iter().position(focused).unwrap_or(0);
        let last_row = button_rows.iter().rposition(focused).unwrap_or(0);
        let skip = last_row
            .saturating_add(1)
            .saturating_sub(shown)
            .min(first_row);
        for buttons in button_rows.into_iter().skip(skip).take(shown) {
            for button in &buttons {
                let columns = left + button.columns.start..left + button.columns.end;
                targets.push((lines.len(), columns, button.index));
            }
            lines.push(row(buttons
                .into_iter()
                .map(|button| (button.columns.start, button.text, button.ink))
                .collect()));
        }
        if let Some((rows, ink)) = &feedback {
            for text in rows.iter().take(status) {
                lines.push(row(vec![(0, text.clone(), *ink)]));
            }
        }
        if hint > 0 {
            let choosing = editable
                && draft
                    .structured
                    .as_ref()
                    .is_some_and(|field| !field.choices().0.is_empty());
            let fields = if editable {
                draft
                    .structured
                    .as_ref()
                    .map_or(0, |field| field.field_count())
            } else {
                0
            };
            let external = editable
                && draft
                    .structured
                    .as_ref()
                    .and_then(|field| field.external_url())
                    .is_some();
            let hints: Vec<_> = if editable {
                [
                    Some(("Enter", "confirm", 0)),
                    (!actions.is_empty()).then_some(("Tab", "action", 1)),
                    choosing.then_some(("↑↓", "option", 2)),
                    choosing.then_some(("Space", "select", 3)),
                    (fields > 1).then_some(("^N/^P", "field", 4)),
                    external.then_some(("^O", "open", 4)),
                    (limit > 0).then_some(("PgUp/PgDn", "scroll", 5)),
                    Some(("Esc", "back", 6)),
                ]
                .into_iter()
                .flatten()
                .map(|(key, action, rank)| Hint { key, action, rank })
                .collect()
            } else {
                [
                    (limit > 0).then_some(("PgUp/PgDn", "scroll", 1)),
                    Some(("Esc", "back", 0)),
                ]
                .into_iter()
                .flatten()
                .map(|(key, action, rank)| Hint { key, action, rank })
                .collect()
            };
            lines.push(row(hint_row(&hints, content)));
        }
        lines.resize_with(lines.len() + bottom, blank);
    } else if max_height > 0 {
        lines.push(dialog::row(width, heading));
    }
    let panel = Panel {
        x: 0,
        y: 0,
        width,
        lines,
        cursor,
    };
    let panel = if let Some(dock) = dock {
        let bottom = dock.top + dock.height;
        let top = bottom.saturating_sub(panel.lines.len());
        Panel {
            y: top,
            cursor: panel.cursor.map(|(x, y)| (x, top + y)),
            ..panel
        }
    } else {
        panel.centered(size)
    };
    let (first, page, limit) = scroll;
    Layout {
        dialog: CompactPanel {
            panel,
            options: Vec::new(),
            close_row,
        },
        choices: hits,
        buttons: targets,
        first,
        page,
        limit,
    }
}
