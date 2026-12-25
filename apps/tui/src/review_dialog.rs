//! Layout and hit targets for the pending decision editor.
use crate::style::{Color, ContentStyle};
use crate::{
    chrome,
    decision::Choice,
    dialog::{self, CompactPanel, INFO, PANEL, Panel, SUBDUED, TEXT, style},
    dock,
    session::{App, DecisionDraft, DecisionState},
    terminal::{self, Editor, Line},
};
use std::ops::Range;

pub(crate) mod page;

type Cells = Vec<(usize, String, ContentStyle)>;
pub(crate) const MAX_ROWS: usize = 13;
const LABEL_COL: usize = 10;
const VALUE_X: usize = LABEL_COL + 1;
const ALIGNED_MIN: usize = 44;
const ACTION_GAP: usize = 3;
/// The columns before a choice label: the focus bar, a space, the radio mark and a space.
const MARK: usize = 4;

struct Button {
    columns: Range<usize>,
    index: usize,
    text: String,
    ink: ContentStyle,
}

fn buttons(
    actions: &[&str],
    keys: &[Option<String>],
    selected: Option<usize>,
    width: usize,
) -> Vec<Vec<Button>> {
    let mut rows = Vec::<Vec<Button>>::new();
    let mut end = 0;
    for (index, action) in actions.iter().enumerate() {
        let label = match keys.get(index).cloned().flatten() {
            Some(key) => format!("[{key}] {action}"),
            None => (*action).to_owned(),
        };
        let ink = if selected != Some(index) {
            style(TEXT, PANEL, false)
        } else if matches!(*action, "Deny" | "Reject question" | "Stop") {
            style(chrome::ERROR, PANEL, true)
        } else {
            style(INFO, PANEL, true)
        };
        let lines = wrap(&label, width.max(1));
        let inner = lines
            .iter()
            .map(|line| terminal::cell_width(line))
            .max()
            .unwrap_or(0);
        let packed = lines.len() == 1 && end > 0 && end + ACTION_GAP + inner <= width;
        for line in &lines {
            let start = if packed { end + ACTION_GAP } else { 0 };
            if !packed {
                rows.push(Vec::new());
            }
            let pad = " ".repeat(inner - terminal::cell_width(line));
            rows.last_mut().unwrap().push(Button {
                columns: start..start + inner,
                index,
                text: format!(" {line}{pad} "),
                ink,
            });
            end = if lines.len() == 1 { start + inner } else { 0 };
        }
    }
    rows
}

type Hit = (Cells, Option<usize>);

fn text(text: &str, ink: ContentStyle, width: usize) -> Vec<Cells> {
    wrap(text, width.max(1))
        .into_iter()
        .map(|line| vec![(0, line, ink)])
        .collect()
}

fn padded(line: String, width: usize) -> String {
    let used = terminal::cell_width(&line);
    format!("{line}{}", " ".repeat(width.saturating_sub(used)))
}

struct Pair {
    key: &'static str,
    value: String,
    key_ink: Color,
    value_ink: Color,
    well: bool,
}

impl Pair {
    fn new(key: &'static str, value: impl Into<String>) -> Self {
        Self {
            key,
            value: value.into(),
            key_ink: SUBDUED,
            value_ink: TEXT,
            well: false,
        }
    }
}

fn pairs(items: Vec<Pair>, width: usize) -> Vec<Cells> {
    let aligned = width >= ALIGNED_MIN;
    let (value_x, value_w) = if aligned {
        (VALUE_X, width.saturating_sub(VALUE_X).max(1))
    } else {
        (0, width.max(1))
    };
    let mut rows = Vec::new();
    let mut previous = "";
    for item in items {
        let show = previous != item.key;
        previous = item.key;
        let key = style(item.key_ink, PANEL, false);
        if show && !aligned {
            rows.push(vec![(0, item.key.to_owned(), key)]);
        }
        let bg = if item.well { chrome::BAND } else { PANEL };
        for (index, line) in wrap(&item.value, value_w).into_iter().enumerate() {
            let line = if item.well {
                padded(line, value_w)
            } else {
                line
            };
            let mut cells = Vec::new();
            if show && aligned && index == 0 {
                cells.push((0, terminal::trim_cells(item.key, LABEL_COL), key));
            }
            cells.push((value_x, line, style(item.value_ink, bg, false)));
            rows.push(cells);
        }
    }
    rows
}

fn body(draft: &DecisionDraft, width: usize, full_header: Option<&str>) -> Vec<Cells> {
    let mut rows = full_header.map_or_else(Vec::new, |header| {
        text(header, style(TEXT, PANEL, true), width)
    });
    let request = &draft.request;
    let detail = |label: &'static str| {
        request
            .detail
            .iter()
            .filter(move |(key, _)| *key == label)
            .map(|(_, value)| value.as_str())
    };
    let plain = |ink: Color| style(ink, PANEL, false);
    let escalation = || {
        detail("Escalation")
            .chain(detail("Project escalation"))
            .map(|value| Pair {
                key_ink: chrome::WARNING,
                value_ink: SUBDUED,
                ..Pair::new("Escalation", value)
            })
    };
    let mut items = Vec::new();
    match request.category() {
        "guardrail" | "permission" | "recovery" => {
            let permission = request.category() == "permission";
            items.extend(detail("Reason").map(|reason| Pair::new("Reason", reason)));
            items.extend(detail("Recovery").map(|reason| Pair {
                value_ink: chrome::WARNING,
                ..Pair::new("Reason", reason)
            }));
            if !permission {
                items.extend(detail("Rules").map(|rule| Pair::new("Rule", rule)));
            }
            items.extend(detail("Operation").map(|operation| {
                Pair::new(if permission { "Action" } else { "Operation" }, operation)
            }));
            items.extend(detail("Interrupted tools").map(|tool| Pair {
                value_ink: SUBDUED,
                ..Pair::new("Tools", tool)
            }));
            items.extend(detail("Command").map(|command| Pair {
                well: true,
                ..Pair::new("Command", command)
            }));
            items.extend(detail("Resources").map(|resource| Pair::new("Resources", resource)));
            if permission {
                items.extend(detail("Always").map(|pattern| Pair::new("Always", pattern)));
            }
            items.extend(detail("Scope").map(|scope| Pair::new("Scope", scope)));
            if permission {
                items.extend(detail("Rules").map(|rule| Pair::new("Rule", rule)));
            }
            if !permission {
                items.extend(detail("Always").map(|pattern| Pair::new("Always", pattern)));
            }
            items.extend(detail("Risk").map(|risk| Pair::new("Risk", risk)));
        }
        category => {
            if category == "form" && !request.title.is_empty() {
                rows.extend(text(&request.title, style(TEXT, PANEL, true), width));
            }
            if let Some(field) = &draft.structured {
                let external_url = field.external_url();
                for line in field.prompt() {
                    let ink = if external_url.as_deref() == Some(line.as_str()) {
                        chrome::INFO
                    } else if line == "Ctrl+O open in browser" {
                        SUBDUED
                    } else {
                        TEXT
                    };
                    rows.extend(text(&line, plain(ink), width));
                }
                if let Some(constraints) = field.constraints() {
                    rows.extend(text(&constraints, plain(SUBDUED), width));
                }
                if let Some(note) = field.assessment_note() {
                    rows.extend(text(&note, plain(chrome::WARNING), width));
                }
            }
            rows.extend(detail("Question").flat_map(|line| text(line, plain(TEXT), width)));
        }
    }
    items.extend(escalation());
    if request.is_review() {
        items.push(Pair::new("Session", terminal::safe(&request.session)));
    }
    rows.extend(pairs(items, width));
    rows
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
    buttons: Vec<(usize, Range<usize>, usize)>,
    links: Vec<(usize, Range<usize>, page::Link)>,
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

    pub fn link_at(&self, row: usize, col: usize) -> Option<page::Link> {
        let panel = &self.dialog.panel;
        let row = row.checked_sub(panel.y)?;
        let col = col.checked_sub(panel.x)?;
        self.links
            .iter()
            .find_map(|(at, columns, link)| (*at == row && columns.contains(&col)).then_some(*link))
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

struct Controls {
    rows: Vec<Hit>,
    focus: usize,
    caret: Option<(usize, usize)>,
}

fn controls(draft: &DecisionDraft, content: usize, editable: bool, editor_rows: usize) -> Controls {
    let mut out = Controls {
        rows: Vec::new(),
        focus: 0,
        caret: None,
    };
    let placeholder = draft
        .structured
        .as_ref()
        .map_or("Type answer…", |field| field.placeholder());
    let input = if let Some(field) = &draft.structured {
        let (choices, focused) = field.choices();
        let (rows, focus) = options(&choices, editable.then_some(focused), content);
        out.focus = focus.unwrap_or(0);
        out.rows = rows;
        field.free_text().map(|(editor, active, hit)| {
            (
                editor,
                editable && active,
                editable.then_some(hit).flatten(),
            )
        })
    } else {
        (draft.request.plain_answer && editable).then_some((&draft.answer, true, None))
    };
    if let Some((editor, active, hit)) = input {
        let offset = out.rows.len();
        let (rows, caret) = free_text(editor, active, hit, placeholder, content, editor_rows);
        if let Some((column, row)) = caret {
            out.focus = offset + row;
            out.caret = Some((column, offset + row));
        }
        out.rows.extend(rows);
    }
    out
}

fn options(choices: &[Choice], focused: Option<usize>, width: usize) -> (Vec<Hit>, Option<usize>) {
    let listed = choices
        .iter()
        .enumerate()
        .filter(|(_, choice)| !choice.other)
        .map(|(index, choice)| {
            let label = terminal::safe(&choice.label);
            let (label, recommended) = match label.strip_suffix("(Recommended)") {
                Some(base) if !base.trim().is_empty() => (base.trim_end().to_owned(), true),
                _ => (label, false),
            };
            let description = [
                recommended.then(|| "Recommended".to_owned()),
                choice.description.as_deref().map(terminal::safe),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            (index, choice.selected, label, description)
        })
        .collect::<Vec<_>>();
    let room = width.saturating_sub(MARK);
    let label_w = listed
        .iter()
        .map(|(_, _, label, _)| terminal::cell_width(label))
        .max()
        .unwrap_or(0)
        .min(room / 2);
    let beside = label_w + 3 + 12 <= room;
    let subdued = style(SUBDUED, PANEL, false);
    let mut rows = Vec::new();
    let mut focus = None;
    for (index, selected, label, description) in listed {
        let here = focused == Some(index);
        let ink = style(TEXT, PANEL, selected || here);
        if here {
            focus = Some(rows.len());
        }
        let hit = focused.map(|_| index);
        let labels = wrap(&label, if beside { label_w.max(1) } else { room.max(1) });
        let descriptions = if beside && !description.is_empty() {
            wrap(&description, room - label_w - 3)
        } else {
            Vec::new()
        };
        for line in 0..labels.len().max(descriptions.len()) {
            let mut cells = Vec::new();
            if line == 0 {
                if here {
                    cells.push((0, "▌".to_owned(), style(INFO, PANEL, false)));
                }
                cells.push((
                    2,
                    if selected { "●" } else { "○" }.to_owned(),
                    style(if selected { TEXT } else { SUBDUED }, PANEL, false),
                ));
            }
            if let Some(text) = labels.get(line) {
                cells.push((MARK, text.clone(), ink));
            }
            if let Some(text) = descriptions.get(line) {
                cells.push((MARK + label_w + 3, text.clone(), subdued));
            }
            rows.push((cells, hit));
        }
        if !beside && !description.is_empty() {
            rows.extend(
                wrap(&description, room.max(1))
                    .into_iter()
                    .map(|line| (vec![(MARK, line, subdued)], hit)),
            );
        }
    }
    (rows, focus)
}

fn free_text(
    editor: &Editor,
    active: bool,
    hit: Option<usize>,
    placeholder: &str,
    width: usize,
    rows: usize,
) -> (Vec<Hit>, Option<(usize, usize)>) {
    let band = |line: String, ink: Color| {
        (
            vec![(
                0,
                padded(terminal::trim_cells(&line, width), width),
                style(ink, chrome::BAND, false),
            )],
            hit,
        )
    };
    if editor.text().is_empty() {
        return (
            vec![band(placeholder.to_owned(), SUBDUED)],
            active.then_some((0, 0)),
        );
    }
    let (values, at) = editor.view(width, rows.max(1));
    (
        values.into_iter().map(|line| band(line, TEXT)).collect(),
        active.then_some(at),
    )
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

fn status_badge(draft: &DecisionDraft, state: DecisionState) -> (Vec<String>, Color) {
    match state {
        DecisionState::Submitting => (
            vec![" SUBMITTING ".into(), " SENDING ".into()],
            chrome::WARNING,
        ),
        DecisionState::Uncertain => (vec![" UNCERTAIN ".into()], chrome::ERROR),
        DecisionState::Settled => (vec![" SETTLED ".into(), " DONE ".into()], SUBDUED),
        DecisionState::Syncing => (vec![" SYNCING ".into(), " WAIT ".into()], chrome::WARNING),
        DecisionState::StaleLocationForm => (vec![" STALE ".into()], chrome::WARNING),
        DecisionState::Active if draft.request.is_review() => {
            (vec![" REVIEW BOX ".into(), " BOX ".into()], TEXT)
        }
        DecisionState::Active => (vec![" LIVE REQUEST ".into(), " LIVE ".into()], TEXT),
    }
}

pub(crate) fn layout(app: &App, size: (usize, usize)) -> Layout {
    let full = app.decision_page && app.decision_draft.is_some() && page::fits(size);
    let dock = (!full)
        .then(|| crate::view::decision_dock_budget(app, size))
        .flatten();
    let (width, max_height) = dock.map_or_else(
        || {
            (
                dialog::bounded_width(size.0, dialog::PANEL_WIDTH),
                dialog::bounded_height(size.1, MAX_ROWS),
            )
        },
        |dock| (dock.width, dock.height),
    );
    let (width, max_height) = if full {
        (size.0, size.1.saturating_sub(page::CHROME + 2))
    } else {
        (width, max_height)
    };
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
    let blank = || dialog::row(width, Vec::new());
    let subdued = style(SUBDUED, PANEL, false);
    let draft = app.decision_draft.as_ref();
    let state = draft.map_or(DecisionState::Active, |draft| app.decision_state(draft));
    let editable = matches!(state, DecisionState::Active | DecisionState::Syncing);
    let kind = draft.map_or("Decision request", |draft| draft.request.kind_label());
    let context = draft
        .and_then(|draft| {
            let structured = draft.structured.as_ref().map(|field| field.context());
            let queue = app.dockable();
            let position = (queue.len() > 1)
                .then(|| {
                    queue
                        .iter()
                        .position(|request| request.identity == draft.request.identity)
                })
                .flatten()
                .map(|at| format!("{} of {}", at + 1, queue.len()));
            let parts = [draft.request.context(), structured, position]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            (!parts.is_empty()).then(|| terminal::safe(&parts.join(" · ")))
        })
        .map(|context| format!(" · {context}"));
    let header = format!("{kind}{}", context.as_deref().unwrap_or_default());
    let esc = width.saturating_sub(right + 3);
    let title_room = esc.saturating_sub(left + 1);
    let accent = if state == DecisionState::Settled {
        SUBDUED
    } else if draft.is_none_or(|draft| {
        matches!(
            draft.request.category(),
            "guardrail" | "permission" | "recovery"
        )
    }) {
        chrome::ERROR
    } else {
        chrome::INFO
    };
    let gate =
        draft.is_some_and(|draft| matches!(draft.request.category(), "guardrail" | "permission"));
    let kind = if gate {
        format!("◆ {kind}")
    } else {
        kind.to_owned()
    };
    let kind = kind.as_str();
    let kind_text = terminal::trim_cells(kind, title_room);
    let mut heading = vec![(left, kind_text.clone(), style(accent, PANEL, true))];
    if let Some(context) = &context {
        let used = terminal::cell_width(&kind_text);
        heading.push((
            left + used,
            terminal::trim_cells(context, title_room.saturating_sub(used)),
            subdued,
        ));
    }
    if let Some(draft) = draft {
        let (labels, badge_fg) = status_badge(draft, state);
        if let Some(label) = labels.into_iter().find(|label| {
            terminal::cell_width(&header) + terminal::cell_width(label) + 3 <= title_room
        }) {
            let badge_w = terminal::cell_width(&label);
            heading.push((esc - badge_w - 2, label, style(badge_fg, PANEL, true)));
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
        let actions = if editable {
            draft.request.actions.as_slice()
        } else {
            &[]
        };
        let selected = editable.then_some(draft.selected).flatten();
        let keys = actions
            .iter()
            .map(|action| {
                crate::sheet::GATE_BINDINGS
                    .iter()
                    .find(|(label, _)| label == action)
                    .filter(|_| draft.structured.is_none() && !draft.request.plain_answer)
                    .and_then(|(_, binding)| {
                        let shown = app.keymap.display(binding);
                        shown
                            .split(", ")
                            .next()
                            .filter(|key| !key.is_empty())
                            .map(str::to_owned)
                    })
            })
            .collect::<Vec<_>>();
        let button_rows = buttons(actions, &keys, selected, content);
        let read_only = match state {
            DecisionState::Settled => Some("Read-only · request settled"),
            DecisionState::Uncertain => Some("Read-only · outcome uncertain"),
            DecisionState::Submitting => Some("Submitting · waiting for settlement"),
            DecisionState::StaleLocationForm => {
                Some("Read-only · waiting for current Location Forms")
            }
            DecisionState::Active | DecisionState::Syncing => None,
        };
        let choice_need = if read_only.is_some() {
            1
        } else {
            button_rows.len()
        };
        let part_need = controls(draft, content, editable, 3).rows.len();
        let need_o = part_need + choice_need;
        let feedback = app.review_feedback(draft).map(|(message, error)| {
            let ink = if error {
                chrome::ERROR
            } else {
                chrome::WARNING
            };
            (wrap(message, content), style(ink, PANEL, true))
        });
        let focus_span = selected.map_or(1, |selected| {
            button_rows
                .iter()
                .filter(|row| row.iter().any(|button| button.index == selected))
                .count()
                .max(1)
        });

        let heading_rows = take(&mut free, 1);
        let hint = take(&mut free, 1);
        let o_min = usize::from(part_need > 0) + if choice_need == 0 { 0 } else { focus_span };
        let mut o = take(&mut free, need_o.min(o_min));
        let status = take(
            &mut free,
            feedback.as_ref().map_or(0, |(rows, _)| rows.len().min(2)),
        );
        let mut body = body(
            draft,
            content,
            (terminal::cell_width(&header) > title_room).then_some(header.as_str()),
        );
        if let Some((rows, ink)) = &feedback
            && rows.len() > status
        {
            if !body.is_empty() {
                body.push(Vec::new());
            }
            body.extend(rows.iter().map(|text| vec![(0, text.clone(), *ink)]));
        }
        let need_d = body.len();
        let mut d = take(&mut free, need_d.min(1));
        o += take(
            &mut free,
            need_o.min(4.max(max_height / 2)).saturating_sub(o),
        );
        d += take(&mut free, need_d.min(3).saturating_sub(d));
        let gap_body = take(&mut free, usize::from(need_d > 0 && need_o > 0));
        let gap_heading = take(
            &mut free,
            usize::from(heading_rows > 0 && (need_d > 0 || need_o > 0)),
        );
        let gap_actions = take(&mut free, usize::from(part_need > 0 && choice_need > 0));
        let kept = (need_d - d) + (need_o - o) + usize::from(gate);
        let hint_gap = hint > 0 && (need_d > 0 || need_o > 0) && (!gate || free > kept);
        let gap_hint = take(&mut free, usize::from(hint_gap));
        d += take(&mut free, need_d - d);
        o += take(&mut free, need_o - o);
        let top_rule = take(&mut free, 1);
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
        lines.resize_with(lines.len() + gap_heading, blank);
        for cells in body.iter().skip(first).take(d) {
            lines.push(row(cells.clone()));
        }
        if gap_body > 0 {
            lines.push(row(position
                .iter()
                .map(|text| (right_aligned(text), text.clone(), subdued))
                .collect()));
        }

        let shown = if part_need == 0 {
            choice_need.min(o)
        } else if o == 1 {
            usize::from(selected.is_some()).min(choice_need)
        } else {
            choice_need.min(o.saturating_sub(1))
        };
        let room = o - shown;
        let fixed = part_need.saturating_sub(3);
        let part = controls(
            draft,
            content,
            editable,
            room.saturating_sub(fixed).clamp(1, 3),
        );
        let window = room.min(part.rows.len());
        let start = part
            .focus
            .saturating_sub(window / 2)
            .min(part.rows.len() - window);
        for (index, (cells, choice)) in part.rows.into_iter().enumerate().skip(start).take(window) {
            if let Some(choice) = choice {
                hits.push((lines.len(), choice));
            }
            if let Some((x, _)) = part.caret.filter(|(_, at)| *at == index) {
                cursor = Some(((left + x).min(width.saturating_sub(1)), lines.len()));
            }
            lines.push(row(cells));
        }
        if shown > 0 && window > 0 {
            lines.resize_with(lines.len() + gap_actions, blank);
        }
        if let Some(text) = read_only.filter(|_| shown > 0) {
            lines.push(row(vec![(0, text.to_owned(), subdued)]));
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
        let shown_buttons = if read_only.is_some() { 0 } else { shown };
        for buttons in button_rows.into_iter().skip(skip).take(shown_buttons) {
            let at = |column: usize| (left + column).saturating_sub(1);
            for button in &buttons {
                targets.push((
                    lines.len(),
                    at(button.columns.start)..at(button.columns.end) + 2,
                    button.index,
                ));
            }
            lines.push(dialog::row(
                width,
                buttons
                    .into_iter()
                    .map(|button| (at(button.columns.start), button.text, button.ink))
                    .collect(),
            ));
        }
        lines.resize_with(lines.len() + gap_hint, blank);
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
                    (state == DecisionState::StaleLocationForm && app.online).then_some((
                        "Ctrl+R",
                        "retry Forms",
                        1,
                    )),
                    (limit > 0).then_some(("PgUp/PgDn", "scroll", 2)),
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
    if width >= 30 && draft.is_some() {
        for line in &mut lines {
            line.selectable = terminal::SelectionArea::Text(2..width - 2);
        }
    }
    let mut links = Vec::new();
    if let Some(draft) = draft.filter(|_| full) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        let (_, asker) = draft.request.asker(|id| app.requester_name(id));
        let framed = page::frame(&draft.request, &asker, now, size, left, lines);
        lines = framed.lines;
        links = framed.links;
        close_row += framed.offset;
        cursor = cursor.map(|(x, y)| (x, y + framed.offset));
        hits.iter_mut().for_each(|(row, _)| *row += framed.offset);
        targets
            .iter_mut()
            .for_each(|(row, _, _)| *row += framed.offset);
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
            x: dock.left,
            y: top,
            cursor: panel.cursor.map(|(x, y)| (dock.left + x, top + y)),
            ..panel
        }
    } else if full {
        Panel {
            y: 1,
            cursor: panel.cursor.map(|(x, y)| (x, y + 1)),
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
        links,
        first,
        page,
        limit,
    }
}
