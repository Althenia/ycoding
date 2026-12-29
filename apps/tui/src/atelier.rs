use crate::{
    chrome::{
        self, ACTIVE, BACKGROUND, BORDER, CHROME, ERROR, INFO, LABEL, SELECTED, SHEET, SUBDUED,
        SUCCESS, TEXT, WARNING,
    },
    dialog::style,
    palette::Command,
    projects::Canvas,
    session::App,
    sheet::{self, View},
    style::{Color, ContentStyle},
    terminal::{self, Frame, Key, Line},
};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Intent {
    Destination(&'static str),
    Finder,
    Compose,
    Prediction(String, String),
    Item(String, Vec<Key>),
    Panel(crate::rail::Panel),
    Sheet(sheet::Key),
    Scenario(usize, Box<crate::answer::SavedScenario>),
    Document(usize, Box<crate::files::FileRef>),
    Lane(usize),
    Unit(String),
    Gate(crate::decision::Identity, String),
    Run(Command),
    Tool(String, String),
    Shell(String, Option<String>, String),
    Classic,
    Column(usize),
    Keys(Vec<Key>),
    KeysPane,
    ToggleGraphics,
    Send,
    Older,
    Switch(String),
    Workspace(u64, String, String),
    Moment(Box<crate::river::Point>),
    Tick(String),
    Change(String, String),
    Event(String),
    Office,
    RemoveSession(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hotspot {
    pub row: usize,
    pub cols: Range<usize>,
    pub intent: Intent,
}

pub(crate) fn at(spots: &[Hotspot], row: usize, col: usize) -> Option<&Intent> {
    spots
        .iter()
        .rev()
        .find(|spot| spot.row == row && spot.cols.contains(&col))
        .map(|spot| &spot.intent)
}

pub(crate) struct Seg {
    pub text: String,
    pub style: ContentStyle,
    pub intent: Option<Intent>,
}

pub(crate) fn seg(text: impl Into<String>, style: ContentStyle, intent: Option<Intent>) -> Seg {
    Seg {
        text: text.into(),
        style,
        intent,
    }
}

pub(crate) fn measure(segs: &[Seg]) -> usize {
    segs.iter().map(|seg| terminal::cell_width(&seg.text)).sum()
}

pub(crate) fn lay(
    segs: Vec<Seg>,
    x: usize,
    row: usize,
    spots: &mut Vec<Hotspot>,
) -> Vec<(ContentStyle, String)> {
    let mut at = x;
    segs.into_iter()
        .map(|seg| {
            let cells = terminal::cell_width(&seg.text);
            if let Some(intent) = seg.intent {
                spots.push(Hotspot {
                    row,
                    cols: at..at + cells,
                    intent,
                });
            }
            at += cells;
            (seg.style, seg.text)
        })
        .collect()
}

pub(crate) fn key_label(app: &App, binding: &str) -> Option<String> {
    let typing = app.sheets.view == View::Focus && app.id.is_some();
    let label = app.keymap.label(binding, typing)?;
    Some(match label.split_once(' ') {
        Some((lead, rest)) if rest.chars().count() == 1 => format!("{lead}{rest}"),
        _ => label,
    })
}

pub(crate) fn keys(app: &App, binding: &str) -> Option<Intent> {
    let typing = app.sheets.view == View::Focus && app.id.is_some();
    app.keymap.replay(binding, typing).map(Intent::Keys)
}

pub(crate) fn usage_intent(app: &App) -> Option<Intent> {
    Some(Intent::Keys(vec![app.keymap.leader_key()?, Key::Char('U')]))
}

/// The reported cost, easing over the ease token when it changes rather than jumping.
pub(crate) fn cost(app: &App) -> (String, Color) {
    let Some(summary) = app.usage_summary() else {
        return ("no recorded cost".into(), SUBDUED);
    };
    let models = summary["models"].as_array().map_or(&[][..], Vec::as_slice);
    let unpriced = crate::usage::incomplete_cost(summary);
    let now = crate::ink::sample(app.presentation_time());
    let shown = summary["cost"].as_f64().map(|target| {
        if !app.transcript.running || app.transcript.still || !app.settings.animations() {
            app.cost_ease.set(None);
            return target;
        }
        let (from, to, at) = app.cost_ease.get().unwrap_or((target, target, now));
        let current = crate::ink::eased(from, to, now.saturating_sub(at));
        if to != target {
            app.cost_ease.set(Some((current, target, now)));
            return current;
        }
        app.cost_ease.set(Some((from, to, at)));
        current
    });
    let label = match shown {
        Some(cost) if unpriced && cost > 0.0 => {
            ycoding_client::wording::recorded(&crate::rail::money(cost))
        }
        Some(_) if unpriced => ycoding_client::wording::NOT_PRICED.into(),
        Some(cost) if models.len() > 1 => {
            format!("{} · {} models", crate::rail::money(cost), models.len())
        }
        Some(cost) => crate::rail::money(cost),
        None if unpriced => ycoding_client::wording::NOT_PRICED.into(),
        None => return ("no recorded cost".into(), SUBDUED),
    };
    (label, TEXT)
}

pub(crate) fn title_of(app: &App) -> Option<String> {
    let title = terminal::safe(app.transcript.info["title"].as_str()?);
    (!title.trim().is_empty()).then_some(title)
}

const GAP: &str = "   ";
type Size = (usize, usize);

pub(crate) fn index_width((width, height): Size) -> usize {
    if width >= 119 && height >= 32 {
        (width / 5).clamp(25, 39)
    } else {
        0
    }
}

pub(crate) fn bar_rows(height: usize) -> usize {
    match height {
        0..=5 => 0,
        6..=11 => 1,
        12..=17 => 2,
        18..=21 => 3,
        _ => 4,
    }
}

pub(crate) fn session_header_rows(_app: &App, height: usize) -> usize {
    bar_rows(height)
}

pub(crate) fn page_geometry(size: Size) -> (usize, usize, usize, usize) {
    let index = index_width(size);
    let padding = match size.0 {
        0..=20 => 0,
        21..=48 => 1,
        49..=110 => 2,
        _ => 4,
    };
    let top = bar_rows(size.1);
    (
        index + padding,
        top,
        size.0.saturating_sub(index + padding * 2),
        size.1.saturating_sub(top * 2),
    )
}

pub(crate) fn page_body(size: Size, skip: usize) -> Size {
    let (_, _, w, h) = page_geometry(size);
    (w, h + skip)
}

pub(crate) fn page_col(col: usize, size: Size) -> Option<usize> {
    let (x, _, w, _) = page_geometry(size);
    col.checked_sub(x).filter(|c| *c < w)
}

pub(crate) fn page_row(row: usize, size: Size, skip: usize) -> Option<usize> {
    let (_, y, _, h) = page_geometry(size);
    row.checked_sub(y).filter(|r| *r < h).map(|r| r + skip)
}

pub(crate) fn page_key(key: Key, size: Size, skip: usize) -> Option<Key> {
    Some(match key {
        Key::Click { col, row } => Key::Click {
            col: page_col(col, size)?,
            row: page_row(row, size, skip)?,
        },
        Key::Wheel { up, col, row } => Key::Wheel {
            up,
            col: page_col(col, size)?,
            row: page_row(row, size, skip)?,
        },
        other => other,
    })
}

pub(crate) fn page_hits(app: &App, size: Size, skip: usize, hits: Vec<Hotspot>) {
    let (x, y, w, h) = page_geometry(size);
    app.page_spots
        .borrow_mut()
        .extend(hits.into_iter().filter_map(|mut spot| {
            let row = spot.row.checked_sub(skip)?;
            if row >= h || spot.cols.is_empty() || spot.cols.start >= w {
                return None;
            }
            spot.row = y + row;
            spot.cols = x + spot.cols.start..x + spot.cols.end.min(w);
            Some(spot)
        }));
}

pub(crate) fn actions(hits: Vec<Hotspot>, size: Size) -> Vec<Hotspot> {
    let (x, y, w, h) = page_geometry(size);
    let mut ordered = Vec::<Hotspot>::new();
    for spot in hits {
        if (y..y + h).contains(&spot.row)
            && spot.cols.start >= x
            && spot.cols.end <= x + w
            && !ordered.iter().any(|old| old.intent == spot.intent)
        {
            ordered.push(spot);
        }
    }
    ordered
}

pub(crate) fn highlight(app: &App, frame: &mut Frame, size: Size) {
    let Some(intent) = app.action_focus() else {
        return;
    };
    let hits = app.page_spots.borrow();
    let mut first = true;
    let (x, y, w, h) = page_geometry(size);
    for hit in hits.iter().filter(|hit| {
        &hit.intent == intent
            && (y..y + h).contains(&hit.row)
            && hit.cols.start >= x
            && hit.cols.end <= x + w
    }) {
        let Some(line) = frame.lines.get_mut(hit.row) else {
            continue;
        };
        let mut cells = terminal::cells(line, size.0);
        for (ink, _) in &mut cells[hit.cols.clone()] {
            ink.background_color = Some(SELECTED);
        }
        if first && hit.cols.start > 0 {
            let start = hit.cols.start - 1;
            cells[start] = (style(ACTIVE, SELECTED, true), "▸".into());
        }
        first = false;
        line.text = cells.iter().map(|(_, text)| text.as_str()).collect();
        line.spans = cells;
    }
}

fn shortcut(app: &App, binding: &str) -> Option<String> {
    let label = app.keymap.platform(binding, false);
    let key = label.split(", ").next()?;
    (!key.is_empty()).then(|| key.replace("Ctrl+", "^"))
}

fn action(
    canvas: &mut Canvas,
    hits: &mut Vec<Hotspot>,
    (x, y, right): (usize, usize, usize),
    text: &str,
    ink: Color,
    bold: bool,
    intent: Intent,
) -> usize {
    let end = canvas.text(x, y, right, text, ink, bold);
    if end > x {
        hits.push(Hotspot {
            row: y,
            cols: x..end,
            intent,
        });
    }
    end
}

fn index(
    app: &App,
    paper: &mut Canvas,
    hits: &mut Vec<Hotspot>,
    width: usize,
    height: usize,
    id: &str,
) {
    for row in 0..height {
        paper.band(
            0,
            row,
            width,
            if row + 4 >= height { SHEET } else { CHROME },
        );
    }
    for (y, text) in ["▄   ▄", "▀█ █▀", "  ▀"].into_iter().enumerate() {
        paper.text(2, y, 7, text, chrome::TRACE, true);
    }
    paper.text(9, 1, 16, "YCoding", TEXT, true);
    paper.text(width - 8, 1, width - 3, "+ New", ACTIVE, true);
    hits.push(Hotspot {
        row: 1,
        cols: width - 9..width - 2,
        intent: Intent::Destination("home"),
    });
    let art = match height {
        44.. => 10,
        36.. => 7,
        _ => 0,
    };
    if art > 0 && app.settings.braille_wires() {
        crate::intro::draw(paper, 0, 3, width, art);
    } else {
        paper.text(3, 3, width - 3, &"─".repeat(width - 6), BORDER, false);
    }
    let mut row = if art > 0 { art + 4 } else { 5 };
    paper.text(3, row, width - 3, "WORKSPACE", LABEL, true);
    let branch = app
        .branch
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(terminal::safe)
        .unwrap_or_else(|| repository(app));
    let branch = terminal::trim_cells(&branch, width - 16);
    paper.text(
        width - 3 - terminal::cell_width(&branch),
        row,
        width - 3,
        &branch,
        INFO,
        false,
    );
    hits.push(Hotspot {
        row,
        cols: 2..width - 2,
        intent: Intent::Destination("spaces"),
    });
    row += 2;
    for (i, (target, label, mark, binding)) in [
        ("focus", "Chat", "◆", Some("view_focus")),
        ("board", "Board", "▦", Some("view_board")),
        ("timeline", "Timeline", "┊", Some("view_timeline")),
        ("meet", "Meetings", "◉", Some("view_meetings")),
        ("sessions", "Sessions", "≡", None),
        ("team", "Team & shells", "⌘", None),
        (
            "files",
            if width < 26 {
                "Files & outputs"
            } else {
                "Files & artifacts"
            },
            "◇",
            None,
        ),
        ("usage", "Usage", "▥", None),
        ("settings", "Settings", "⚙", None),
    ]
    .into_iter()
    .enumerate()
    {
        if matches!(i, 4 | 8) && height >= 39 {
            row += 1;
        }
        let on = id == target;
        if on {
            paper.band(1, row, width - 2, SELECTED);
            paper.text(1, row, width, "▌", ACTIVE, false);
        }
        paper.text(3, row, 6, mark, if on { ACTIVE } else { LABEL }, false);
        let key = if target == "team" {
            app.subagents
                .checked_add(crate::composer::running(app))
                .filter(|n| *n > 0)
                .map(|n| n.to_string())
        } else {
            binding.and_then(|binding| shortcut(app, binding))
        };
        let limit = width - 3;
        let mut end = limit;
        if let Some(key) = key
            && terminal::cell_width(&key) + terminal::cell_width(label) + 7 <= limit
        {
            let start = limit - terminal::cell_width(&key);
            paper.text(
                start,
                row,
                limit,
                &key,
                if on {
                    ACTIVE
                } else if target == "team" {
                    INFO
                } else {
                    LABEL
                },
                false,
            );
            end = start - 1;
        }
        paper.text(
            6,
            row,
            end,
            &terminal::trim_cells(label, end - 6),
            if on { TEXT } else { SUBDUED },
            on,
        );
        hits.push(Hotspot {
            row,
            cols: 1..width - 1,
            intent: Intent::Destination(target),
        });
        row += if height >= 36 { 2 } else { 1 };
    }
    if height >= row + 11 {
        paper.text(3, row, width - 3, &"─".repeat(width - 6), BORDER, false);
        paper.text(3, row + 2, width - 3, "PINNED", LABEL, true);
        let roots = crate::switcher::known_roots(app);
        for (at, session) in crate::navigate::slots(&roots)
            .into_iter()
            .filter(|s| !crate::switcher::suppressed(app, s))
            .take((height - 6 - row) / 2 - 1)
            .enumerate()
        {
            let Some(record) = roots.iter().find(|r| r["id"] == session) else {
                continue;
            };
            let name = terminal::safe(crate::switcher::title(record));
            let line = row + 4 + at * 2;
            paper.text(
                3,
                line,
                width - 3,
                &terminal::trim_cells(&format!("╰ {name}"), width - 6),
                LABEL,
                false,
            );
            hits.push(Hotspot {
                row: line,
                cols: 2..width - 2,
                intent: Intent::Switch(session),
            });
        }
    }
    let local = !app.remote_runtime();
    let machine = if !local {
        "Runtime"
    } else if cfg!(target_os = "macos") {
        "This Mac"
    } else {
        "This device"
    };
    let scope = if !app.online {
        "Offline"
    } else if local {
        "Local"
    } else {
        "Remote"
    };
    let at = width - 3 - scope.len();
    paper.text(
        3,
        height - 3,
        width - 3,
        if app.online { "●" } else { "○" },
        if app.online { SUCCESS } else { WARNING },
        false,
    );
    paper.text(
        5,
        height - 3,
        at - 1,
        &terminal::trim_cells(machine, at - 6),
        TEXT,
        true,
    );
    paper.text(at, height - 3, width - 3, scope, LABEL, false);
    paper.text(
        5,
        height - 2,
        width - 3,
        &terminal::trim_cells(&repo(app), width - 8),
        LABEL,
        false,
    );
    for row in height - 4..height {
        hits.push(Hotspot {
            row,
            cols: 1..width - 1,
            intent: Intent::Destination("system"),
        });
    }
}

fn repository(app: &App) -> String {
    std::path::Path::new(app.session_directory())
        .file_name()
        .and_then(|v| v.to_str())
        .map(terminal::safe)
        .unwrap_or_default()
}

pub(crate) fn repo(app: &App) -> String {
    let name = repository(app);
    match &app.branch {
        Some(branch) if !branch.is_empty() => format!("{name}  /  {}", terminal::safe(branch)),
        _ => name,
    }
}

fn current(app: &App) -> &'static str {
    if app.finder_open() {
        app.visible_destination().unwrap_or_else(|| primary(app))
    } else {
        app.workbench_id()
    }
}

fn primary(app: &App) -> &'static str {
    if app.id.is_none() && !app.has_local_submissions() {
        "home"
    } else {
        match app.sheets.view {
            View::Focus => "focus",
            View::Board => "board",
            View::Timeline => "timeline",
        }
    }
}

fn header(
    app: &App,
    paper: &mut Canvas,
    hits: &mut Vec<Hotspot>,
    size: Size,
    id: &str,
    fallback: &str,
    tick: usize,
) {
    let (x, top, w, _) = page_geometry(size);
    if top == 0 || w == 0 {
        return;
    }
    let y = usize::from(top > 1);
    let mut right = x + w;
    let name = if size.0 >= 110 { "All screens" } else { "Menu" };
    let key = shortcut(app, "command_list");
    let mut menu = key.map_or_else(|| name.to_owned(), |key| format!("{key}  {name}"));
    if terminal::cell_width(&menu) + 10 > w {
        menu = "Menu".to_owned();
    }
    if terminal::cell_width(&menu) < w {
        right -= terminal::cell_width(&menu);
        action(
            paper,
            hits,
            (right, y, x + w),
            &menu,
            SUBDUED,
            true,
            Intent::Finder,
        );
    }
    if w >= 95
        && let Some(help) = shortcut(app, "help_show").map(|key| format!("{key}  Keys"))
        && terminal::cell_width(&help) + 48 < w
    {
        right -= terminal::cell_width(&help) + 4;
        action(
            paper,
            hits,
            (right, y, x + w),
            &help,
            LABEL,
            false,
            Intent::Destination("help"),
        );
    }
    if matches!(id, "focus" | "timeline")
        && app.id.is_some()
        && matches!(app.modal, crate::session::Modal::None)
    {
        use crate::rail::Panel;
        let mut control = |panel, label: &str, open| {
            let cells = terminal::cell_width(label);
            if right < x + cells + 14 {
                return;
            }
            right -= cells + 4;
            let mut ink = if open { ACTIVE } else { INFO };
            if app.online
                && app.settings.animations()
                && !app.transcript.still
                && !app.terminal_hidden()
                && let Some((changed, start)) = app.rail.transition
                && changed == panel
            {
                ink = match app.presentation_time().saturating_sub(start) {
                    0..50 => TEXT,
                    50..100 => SUBDUED,
                    _ => ink,
                };
            }
            action(
                paper,
                hits,
                (right, y, right + cells),
                label,
                ink,
                open,
                Intent::Panel(panel),
            );
        };
        let sessions = app.rail.sessions.is_some();
        let timeline = id == "timeline";
        let evidence = if timeline {
            app.rail.inspector
        } else {
            crate::rail::details(app)
        };
        if size.0 < 120 {
            control(Panel::Menu, "Panels ▾", sessions || evidence);
        } else {
            let label = match (timeline, evidence) {
                (true, true) => "Inspector ›",
                (true, false) => "Inspector ‹",
                (false, true) => "Changes ›",
                (false, false) => "Changes ‹",
            };
            control(Panel::Evidence, label, evidence);
            control(
                Panel::Sessions,
                if sessions {
                    "Sessions ‹"
                } else {
                    "Sessions ›"
                },
                sessions,
            );
        }
    }
    let (_, mut title, group) =
        crate::session::workbench::screen(id).unwrap_or(("", "", "Workspace"));
    if matches!(app.modal, crate::session::Modal::Sessions(_)) {
        title = crate::switcher::heading(app);
    }
    let focus = if id == "focus" { title_of(app) } else { None };
    let name = focus
        .as_deref()
        .unwrap_or(if title.is_empty() { fallback } else { title });
    let category = if index_width(size) == 0 {
        "▚▞".into()
    } else if id == "focus" {
        repository(app)
    } else {
        group.to_owned()
    };
    let category = terminal::trim_cells(
        &category,
        (w / 3).min(
            right
                .saturating_sub(x + terminal::cell_width(name) + 5)
                .max(2),
        ),
    );
    let limit = right.saturating_sub(2);
    let next = action(
        paper,
        hits,
        (x, y, limit),
        &category,
        if index_width(size) == 0 {
            ACTIVE
        } else {
            LABEL
        },
        true,
        Intent::Finder,
    );
    paper.text(next + 1, y, limit, "/", BORDER, false);
    paper.text(
        next + 3,
        y,
        limit,
        &terminal::trim_cells(name, limit.saturating_sub(next + 3)),
        TEXT,
        true,
    );
    if top >= 3 {
        paper.text(x, 2, x + w, &"─".repeat(w), BORDER, false);
    }
    if top > 1 {
        let report = crate::view::top_status(app, tick);
        let mut status = report.label;
        if let Some(spinner) = report.spinner {
            status = format!("{spinner}  {status}");
        }
        if let Some(meeting) = crate::meeting::chat_label(app) {
            status = if matches!(status.as_str(), "" | "ready") {
                meeting
            } else {
                format!("{status}  ·  {meeting}")
            };
        }
        if app.id.is_some() && w >= 95 && matches!(status.as_str(), "" | "ready") {
            let context = crate::rail::last_reported(app);
            if status == "ready" && (!app.epoch.is_empty() || context.is_some()) {
                paper.text(x - 2, 0, x, "●", report.color, false);
            }
            if let Some(context) = context {
                if !status.is_empty() {
                    status.push_str("  ·  ");
                }
                status.push_str(&context);
            }
        }
        if !matches!(status.as_str(), "" | "Connecting…") {
            paper.text(
                x,
                0,
                x + w,
                &terminal::trim_cells(&status, w),
                report.color,
                false,
            );
        }
    }
}

fn hints(app: &App, paper: &mut Canvas, hits: &mut Vec<Hotspot>, size: Size, id: &str) {
    let (left, top, w, _) = page_geometry(size);
    if top == 0 || w == 0 {
        return;
    }
    let y = size.1 - if top == 3 { 1 } else { top.min(2) };
    let mut end = left + w;
    if app.message_menu.is_some() && app.notice.starts_with(crate::message_menu::NOTICE) {
        paper.text(
            left,
            y,
            end,
            &terminal::trim_cells(&terminal::safe(&app.notice), w),
            INFO,
            false,
        );
        return;
    }
    if top >= 4
        && let Some(label) = app.updates.label()
    {
        let label = terminal::trim_cells(&label, w);
        let start = end - terminal::cell_width(&label);
        action(
            paper,
            hits,
            (start, y, end),
            &label,
            SUCCESS,
            true,
            Intent::Run(Command::Update),
        );
        end = start.saturating_sub(3).max(left);
    }
    let w = end - left;
    let input = matches!(id, "home" | "focus" | "board" | "timeline")
        && app.editing_draft()
        && matches!(app.modal, crate::session::Modal::None);
    if let Some(pending) = crate::switcher::pending_status(app) {
        paper.text(
            left,
            y,
            end,
            &terminal::trim_cells(pending, w),
            WARNING,
            true,
        );
        return;
    }
    if input {
        let send = shortcut(app, "input_submit").map_or_else(
            || "Send".to_owned(),
            |key| {
                format!(
                    "{key}  {}",
                    if app.transcript.running {
                        "Steer"
                    } else {
                        "Send"
                    }
                )
            },
        );
        let keep = "Esc  Keep draft";
        if w >= keep.len() + 3 {
            action(
                paper,
                hits,
                (end - keep.len(), y, end),
                keep,
                LABEL,
                false,
                Intent::Keys(vec![Key::Escape]),
            );
        }
        if w >= keep.len() + terminal::cell_width(&send) + 3 || w < keep.len() + 3 {
            action(
                paper,
                hits,
                (left, y, end),
                &terminal::trim_cells(&send, w),
                ACTIVE,
                true,
                Intent::Send,
            );
        }
        return;
    }
    let mut right = end;
    if id == "focus" {
        let (money, _) = cost(app);
        let context = crate::rail::context_percent(app);
        let value = match context {
            Some((used, estimate)) => format!("{estimate}{}% ctx  ·  {money}", used.round()),
            None => money,
        };
        let text = terminal::trim_cells(&value, w.saturating_sub(15));
        right -= terminal::cell_width(&text);
        if context.is_some() {
            action(
                paper,
                hits,
                (right, y, end),
                &text,
                INFO,
                true,
                Intent::Destination("context"),
            );
        } else {
            paper.text(right, y, end, &text, LABEL, false);
        }
    } else if let Some(text) = shortcut(app, "view_focus").map(|key| format!("{key}  Chat"))
        && terminal::cell_width(&text) + 10 <= w
    {
        right -= terminal::cell_width(&text);
        action(
            paper,
            hits,
            (right, y, end),
            &text,
            INFO,
            true,
            Intent::Destination("focus"),
        );
    }
    let mut x = left;
    let mut item = |label: &str, intent| {
        if x + terminal::cell_width(label) + usize::from(right < end) * 2 <= right {
            x = action(paper, hits, (x, y, right), label, SUBDUED, false, intent) + 3;
        }
    };
    if id == "focus" && !crate::composer::worker(app) {
        if !app.keymap.user_bound(&Key::Char('i')) {
            item("i  Write", Intent::Compose);
        }
        item("Tab  Actions", Intent::Keys(vec![Key::Tab]));
        item("↵  Compose", Intent::Compose);
        let keys = app.keymap.platform("command_list", false);
        if let Some(key) = keys
            .split(", ")
            .find(|key| key.starts_with("Ctrl+"))
            .or_else(|| keys.split(", ").find(|key| !key.is_empty()))
        {
            item(
                &format!("{}  Commands", key.replace("Ctrl+", "^")),
                Intent::Finder,
            );
        }
    } else {
        item("↑↓  Move", Intent::Keys(vec![Key::Down]));
        item("↵  Open", Intent::Keys(vec![Key::Enter]));
        item("Tab  Actions", Intent::Keys(vec![Key::Tab]));
        item("Esc  Back", Intent::Keys(vec![Key::Escape]));
    }
}

pub(crate) fn page(app: &App, size: Size, name: &str, tick: usize) -> Frame {
    let (width, height) = size;
    let id = current(app);
    let rail = index_width(size);
    let mut canvas = Canvas::filled(size, BACKGROUND);
    let mut hits = Vec::new();
    if rail > 0 {
        index(app, &mut canvas, &mut hits, rail, height, id);
    }
    header(app, &mut canvas, &mut hits, size, id, name, tick);
    for y in height.saturating_sub(bar_rows(height).min(3))..height {
        canvas.band(rail, y, width - rail, CHROME);
    }
    hints(app, &mut canvas, &mut hits, size, id);
    let (x, top, w, _) = page_geometry(size);
    let interaction = crate::interaction::footer(app);
    let interactive = matches!(app.modal, crate::session::Modal::None) && !app.finder_open();
    if top >= 3
        && let Some((label, fg)) = &interaction
    {
        let text = terminal::trim_cells(label, w);
        let row = if top == 3 { height - top } else { height - 1 };
        let end = canvas.text(x, row, x + w, &text, *fg, true);
        if end > x && interactive {
            hits.push(Hotspot {
                row,
                cols: x..end,
                intent: Intent::Run(Command::Interaction),
            });
        }
    }
    let mut frame = canvas.frame(None);
    crate::image_view::brand_mark(&mut frame, x, rail > 0);
    if top >= 3 && w > 0 {
        let show_status = app.id.is_some()
            || app.online
            || app.has_local_submissions()
            || app.repair_notice.is_some()
            || crate::switcher::pending_status(app).is_some()
            || chrome::execution_mode(app.approval()) == "full_access"
            || app.updates.label().is_some()
            || app.voice.footer(&app.capabilities).is_some()
            || crate::meeting::live_audio(app)
            || crate::target::model_ref(app).is_some()
            || crate::target::agent(app).is_some();
        if show_status {
            let (lines, controls) = footer(app, (w, height), crate::view::footer_identity(app, w));
            if let Some(line) = lines.into_iter().nth(1) {
                let status_row = height - top + 1;
                put(&mut frame, x, status_row, w, line);
                if interactive {
                    hits.extend(controls.into_iter().map(|spot| Hotspot {
                        row: status_row,
                        cols: x + spot.cols.start..x + spot.cols.end,
                        intent: spot.intent,
                    }));
                }
            }
        }
        if top >= 4
            && interaction.is_none()
            && matches!(app.modal, crate::session::Modal::None)
            && !crate::actions::engaged(app)
            && app.slash.is_none()
        {
            let mut bottom = [chrome::empty(w)];
            crate::view::fill_frontend_app_bottom(app, &mut bottom, w);
            let [line] = bottom;
            if !line.blank() {
                put(&mut frame, x, height - 1, w, line);
            }
        }
    }
    if !crate::switcher::confirming(app) {
        app.page_spots.borrow_mut().extend(hits);
    }
    frame
}

pub(crate) fn put(frame: &mut Frame, x: usize, y: usize, width: usize, mut line: Line) {
    let Some(target) = frame.lines.get_mut(y) else {
        return;
    };
    let width = width.min(frame.width.saturating_sub(x));
    if width == 0 {
        return;
    }
    let mut spans = Vec::<(ContentStyle, String)>::new();
    let mut append = |ink: ContentStyle, text: &str| {
        if text.is_empty() {
            return;
        }
        if let Some((prev, group)) = spans.last_mut()
            && *prev == ink
        {
            group.push_str(text);
        } else {
            spans.push((ink, text.to_owned()));
        }
    };
    terminal::visit_cells(target, x, |_, ink, text| append(ink, text));
    terminal::visit_cells(&line, width, |_, ink, text| append(ink, text));
    if x + width < frame.width {
        terminal::visit_cells(target, frame.width, |col, ink, text| {
            if col >= x + width {
                append(ink, text)
            }
        });
    }
    crate::view::shift(&mut line, x);
    line.text = spans.iter().map(|(_, text)| text.as_str()).collect();
    line.spans = spans;
    *target = line;
}

pub(crate) fn page_frame(
    app: &App,
    size: Size,
    name: &str,
    tick: usize,
    body: Frame,
    skip: usize,
) -> Frame {
    let (x, y, w, h) = page_geometry(size);
    let mut frame = page(app, size, name, tick);
    for (at, line) in body.lines.into_iter().skip(skip).take(h).enumerate() {
        put(&mut frame, x, y + at, w, line);
    }
    frame.cursor = body.cursor.and_then(|(col, row)| {
        let col = usize::from(col);
        let row = usize::from(row).checked_sub(skip)?;
        (col < w && row < h).then_some(((x + col) as u16, (y + row) as u16))
    });
    frame
}

fn goal(app: &App) -> (&'static str, Color) {
    let active = app.autonomy["goal"]["status"] == "active"
        || matches!(
            app.autonomy["goalRequest"]["status"].as_str(),
            Some("accepted" | "generating")
        );
    if app.autonomy.is_null() {
        ("Goal ?", SUBDUED)
    } else if active {
        ("Goal on", INFO)
    } else {
        ("Goal off", SUBDUED)
    }
}

pub(crate) struct Chosen {
    pub agent: Option<(String, Color)>,
    pub model: Option<String>,
    pub speed: Option<Color>,
    pub variant: Option<String>,
    pub pending: Option<String>,
}

/// The context share colour: sage, amber from 80% and terracotta from 95%.
pub(crate) fn context_ink(percent: f64) -> Color {
    if percent >= 95.0 {
        ERROR
    } else if percent >= 80.0 {
        WARNING
    } else {
        SUCCESS
    }
}

/// The status footer's left items in priority order (the tail drops first when narrow): agent,
/// `ϟ model effort`, approval, execution mode, Goal, defer and the counts of running work. Each
/// item opens the picker or toggle that owns it.
fn status_items(app: &App) -> Vec<Vec<Seg>> {
    let identity = crate::view::chosen(app);
    let session = app.id.is_some();
    let ink = |fg: Color, bold: bool| style(fg, CHROME, bold);
    let mut items: Vec<Vec<Seg>> = Vec::new();
    let (agent, known) = identity
        .agent
        .clone()
        .map_or_else(|| ("Default agent".into(), false), |(name, _)| (name, true));
    let pending = identity
        .pending
        .as_ref()
        .map_or_else(String::new, |next| format!(" {next}"));
    items.push(vec![seg(
        format!("{agent}{pending}"),
        ink(if known { TEXT } else { SUBDUED }, known),
        Some(Intent::Run(Command::Agents)),
    )]);
    let models = Some(Intent::Run(Command::Models));
    items.push(match &identity.model {
        Some(model) => {
            let mut parts = vec![
                seg(
                    "ϟ",
                    ink(identity.speed.unwrap_or(LABEL), true),
                    models.clone(),
                ),
                seg(format!(" {model}"), ink(TEXT, false), models.clone()),
            ];
            if let Some(variant) = &identity.variant {
                parts.push(seg(format!(" {variant}"), ink(SUBDUED, false), models));
            }
            parts
        }
        None => vec![seg("ϟ Model", ink(SUBDUED, false), models)],
    });
    let (label, _) = chrome::approval_chip(&serde_json::json!({
        "effective": if session { &app.autonomy["effective"] } else { &app.home_autonomy }
    }));
    items.push(vec![seg(
        if label == "Unknown" {
            "Approval: ?".to_owned()
        } else {
            format!("Approval: {label}")
        },
        ink(if label == "Unknown" { SUBDUED } else { ERROR }, false),
        Some(Intent::Run(Command::Approval)),
    )]);
    let full = chrome::execution_mode(app.approval()) == "full_access";
    items.push(vec![seg(
        chrome::execution_label(app.approval()),
        ink(if full { WARNING } else { SUBDUED }, false),
        Some(Intent::Run(Command::Sandbox)),
    )]);
    if session {
        let (label, color) = goal(app);
        items.push(vec![seg(
            label,
            ink(color, false),
            Some(Intent::Run(Command::GoalToggle)),
        )]);
    }
    let deferred = app.autonomy["effective"]["deferred"] == true;
    items.push(vec![seg(
        if deferred { "deferred" } else { "defer off" },
        ink(if deferred { INFO } else { SUBDUED }, false),
        Some(Intent::Run(Command::Defer)),
    )]);
    if app.subagents > 0 {
        items.push(vec![seg(
            format!("subagents {}", app.subagents),
            ink(INFO, false),
            Some(Intent::Run(Command::Subagents)),
        )]);
    }
    let unknown = match app.shell_coverage {
        crate::shell::Coverage::Partial => true,
        crate::shell::Coverage::Unread => app.shell_list_error.is_some(),
        crate::shell::Coverage::History | crate::shell::Coverage::Complete => false,
    };
    if crate::composer::running(app) > 0 || unknown {
        items.push(vec![seg(
            format!("shells {}", crate::composer::running_label(app)),
            ink(INFO, false),
            Some(Intent::Run(Command::Shells)),
        )]);
    }
    items
}

/// The status footer's right items: the context share, the step cache hit (each only when
/// reported), and the usage and command keys.
fn status_keys(app: &App, height: usize) -> Vec<Vec<Seg>> {
    let ink = |fg: Color, bold: bool| style(fg, CHROME, bold);
    let mut items = Vec::new();
    if app.id.is_some()
        && let Some((percent, prefix)) = crate::rail::context_percent(app)
    {
        items.push(vec![seg(
            format!("ctx {prefix}{}%", percent.round()),
            ink(context_ink(percent), false),
            Some(Intent::Run(Command::Context)),
        )]);
    }
    if app.id.is_some()
        && let Some(hit) = crate::rail::cache_hit(app)
    {
        items.push(vec![seg(format!("cache {hit}%"), ink(INFO, false), None)]);
    }
    items.push(vec![seg(
        format!("gfx:{}", app.settings.graphics_mode()),
        ink(LABEL, false),
        Some(Intent::ToggleGraphics),
    )]);
    let usage = app.keymap.led("⌃x ⇧u");
    if !usage.is_empty() {
        let intent = usage_intent(app);
        items.push(vec![
            seg(usage.replace(' ', ""), ink(TEXT, true), intent.clone()),
            seg(" usage", ink(LABEL, false), intent),
        ]);
    }
    if let Some(key) = key_label(app, "command_search") {
        let intent = keys(app, "command_search");
        items.push(vec![
            seg(key, ink(TEXT, true), intent.clone()),
            seg(" commands", ink(LABEL, false), intent),
        ]);
    }
    if let Some(key) = shortcut(app, "help_show") {
        items.push(vec![
            seg(key, ink(TEXT, true), Some(Intent::KeysPane)),
            seg(" keys", ink(LABEL, false), Some(Intent::KeysPane)),
        ]);
    }
    if bar_rows(height) < 4
        && let Some(label) = app.updates.label()
    {
        items.push(vec![seg(
            label,
            ink(SUCCESS, true),
            Some(Intent::Run(Command::Update)),
        )]);
    }
    items
}

fn compact_model(left: &mut [Vec<Seg>], over: usize) -> bool {
    let Some(item) = left.iter_mut().find(|item| {
        item.first()
            .is_some_and(|seg| seg.intent == Some(Intent::Run(Command::Models)))
            && item.len() >= 2
    }) else {
        return false;
    };
    if let Some((_, tail)) = item[1].text.trim_start_matches(' ').split_once('/')
        && !tail.is_empty()
    {
        let shortened = format!(" {tail}");
        item[1].text = shortened;
        return true;
    }
    if item.len() > 2 {
        item.pop();
        return true;
    }
    let name = item[1].text.trim_start_matches(' ');
    let have = terminal::cell_width(name);
    let target = have.saturating_sub(over).max(6);
    if target < have {
        let trimmed = format!(" {}", terminal::trim_cells(name, target));
        if terminal::cell_width(&trimmed) < terminal::cell_width(&item[1].text) {
            item[1].text = trimmed;
            return true;
        }
    }
    false
}

const REPAIR_MARK: &str = "Repair Session, not kept";

pub(crate) fn footer(
    app: &App,
    (width, height): (usize, usize),
    back: Option<(String, Option<Intent>)>,
) -> (Vec<Line>, Vec<Hotspot>) {
    let ink = |fg: Color| style(fg, CHROME, false);
    let mut left = Vec::new();
    if let Some((label, intent)) = back {
        let mut identity = vec![seg(label, ink(INFO), intent)];
        if matches!(identity[0].intent, Some(Intent::Switch(_))) {
            identity.push(seg(" ", ink(TEXT), None));
        }
        left.push(identity);
    }
    left.extend(status_items(app));
    if crate::meeting::live_audio(app) {
        left.insert(
            0,
            vec![seg(
                "Meeting: live",
                ink(SUCCESS),
                Some(Intent::Run(Command::Meetings)),
            )],
        );
    }
    if let Some((label, fg)) = app.voice.footer(&app.capabilities) {
        left.insert(
            0,
            vec![seg(label, ink(fg), Some(Intent::Run(Command::Voice)))],
        );
    }
    if app.repair_notice.is_some() {
        left.insert(0, vec![seg(REPAIR_MARK, ink(WARNING), None)]);
    }
    if let Some(pending) = crate::switcher::pending_status(app) {
        left.insert(
            0,
            vec![seg(
                terminal::trim_cells(pending, width.saturating_sub(2)),
                ink(WARNING),
                None,
            )],
        );
    }
    let mut right = status_keys(app, height);
    let span = |items: &[Vec<Seg>], gap: usize| {
        items.iter().map(|item| measure(item)).sum::<usize>() + items.len().saturating_sub(1) * gap
    };
    let total = |left: &[Vec<Seg>], right: &[Vec<Seg>], gap: usize| {
        2 + span(left, gap)
            + span(right, gap)
            + usize::from(!left.is_empty() && !right.is_empty()) * gap
    };
    let full_access = chrome::execution_mode(app.approval()) == "full_access";
    let keep_deferral = width >= 95
        && app.autonomy["revision"].is_u64()
        && app.autonomy["effective"]["deferred"].is_boolean();
    let idle = |item: &Vec<Seg>| {
        item.first().is_some_and(|seg| {
            matches!(
                seg.text.as_str(),
                "Goal off" | "Goal ?" | "Approval: Always Ask" | "Approval: ?"
            ) || (!keep_deferral && seg.text == "defer off")
        })
    };
    let mandatory_safety = |item: &Vec<Seg>| {
        item.first().is_some_and(|seg| {
            seg.text == REPAIR_MARK
                || crate::switcher::pending_status(app).is_some_and(|message| message == seg.text)
                || seg.intent == Some(Intent::Run(Command::Sandbox))
                || (seg.intent == Some(Intent::Run(Command::Approval)) && !idle(item))
                || matches!(
                    seg.intent,
                    Some(Intent::Run(Command::Meetings | Command::Voice))
                )
        })
    };
    let is_update = |item: &Vec<Seg>| {
        item.first()
            .is_some_and(|seg| seg.intent == Some(Intent::Run(Command::Update)))
    };
    let mut gap = GAP.len();
    if (width >= 140 || keep_deferral) && total(&left, &right, gap) > width {
        gap = 1;
    }
    if width >= 140 {
        loop {
            let used = total(&left, &right, gap);
            if used <= width || !compact_model(&mut left, used - width) {
                break;
            }
        }
    }
    loop {
        let used = total(&left, &right, gap);
        if used <= width {
            break;
        }
        let over = used - width;
        if left.len() > 1
            && let Some(at) = left.iter().rposition(idle)
        {
            left.remove(at);
            continue;
        }
        if gap > 1 && left.len() + right.len() > 1 {
            gap = 1;
            continue;
        }
        if let Some(at) = right
            .iter()
            .position(|item| item.get(1).is_some_and(|seg| seg.text == " usage"))
        {
            right.remove(at);
            continue;
        }
        if compact_model(&mut left, over) {
            continue;
        }
        if left.len() > 1
            && let Some(at) = left.iter().rposition(|item| {
                item.first()
                    .is_some_and(|seg| seg.intent == Some(Intent::Run(Command::Agents)))
            })
        {
            left.remove(at);
            continue;
        }
        if left.len() > 1
            && let Some(at) = left.iter().rposition(|item| {
                !mandatory_safety(item)
                    && item
                        .first()
                        .is_none_or(|seg| seg.intent != Some(Intent::Run(Command::Models)))
            })
        {
            left.remove(at);
            continue;
        }
        if let Some(at) = right.iter().position(|item| {
            item.first()
                .is_some_and(|seg| seg.intent == Some(Intent::ToggleGraphics))
        }) {
            right.remove(at);
            continue;
        }
        if let Some(at) = right.iter().rposition(|item| {
            item.first()
                .is_some_and(|seg| seg.text.starts_with("cache ") || seg.text.starts_with("ctx "))
        }) {
            right.remove(at);
            continue;
        }
        if let Some(at) = left.iter().rposition(|item| !mandatory_safety(item)) {
            left.remove(at);
            continue;
        }
        if let Some(at) = right.iter().position(|item| {
            !is_update(item)
                && !item
                    .first()
                    .is_some_and(|seg| seg.intent == Some(Intent::KeysPane))
        }) {
            right.remove(at);
            continue;
        }
        if let Some(at) = right.iter().position(|item| {
            item.first()
                .is_some_and(|seg| seg.intent == Some(Intent::KeysPane))
        }) {
            right.remove(at);
            continue;
        }
        if right.iter().any(is_update)
            && let Some(at) = left.iter().position(|item| {
                item.first()
                    .is_some_and(|seg| seg.intent == Some(Intent::Run(Command::Approval)))
            })
        {
            left.remove(at);
            continue;
        }
        if !right.is_empty()
            && let Some(at) = left.iter().rposition(|item| {
                item.first().is_some_and(|seg| {
                    seg.intent == Some(Intent::Run(Command::Sandbox)) && !full_access
                })
            })
        {
            left.remove(at);
            continue;
        }
        if !right.is_empty() {
            right.remove(0);
            continue;
        }
        if !left.is_empty() {
            let last = left.len() - 1;
            let at = if full_access
                && left.len() > 1
                && left[last][0].intent == Some(Intent::Run(Command::Sandbox))
            {
                last - 1
            } else {
                last
            };
            left.remove(at);
            continue;
        }
        break;
    }
    if width >= 120 {
        let controls = left
            .iter()
            .position(|item| {
                matches!(
                    item[0].intent,
                    Some(Intent::Run(
                        Command::GoalToggle | Command::Defer | Command::Subagents | Command::Shells
                    ))
                )
            })
            .unwrap_or(left.len());
        let telemetry = right
            .iter()
            .take_while(|item| {
                item[0].text.starts_with("ctx ") || item[0].text.starts_with("cache ")
            })
            .count();
        let mut work = left.split_off(controls);
        left.extend(right.drain(..telemetry));
        work.extend(right);
        right = work;
    }
    let sep = if gap == GAP.len() { GAP } else { " " };
    let join = |items: Vec<Vec<Seg>>| {
        let mut segs = Vec::new();
        for (index, item) in items.into_iter().enumerate() {
            if index > 0 {
                segs.push(seg(sep, ink(TEXT), None));
            }
            segs.extend(item);
        }
        segs
    };
    let (left, right) = (join(left), join(right));
    let mut segs = vec![seg(" ", ink(TEXT), None)];
    let fill = width.saturating_sub(2 + measure(&left) + measure(&right));
    segs.extend(left);
    segs.push(seg(" ".repeat(fill), ink(TEXT), None));
    segs.extend(right);
    let mut spots = Vec::new();
    let cells = lay(segs, 0, 1, &mut spots);
    let mut lines = vec![
        chrome::line(Vec::new(), width, BACKGROUND),
        chrome::line(cells, width, CHROME),
    ];
    lines.resize_with(bar_rows(height), || chrome::line(Vec::new(), width, CHROME));
    (lines, spots)
}

/// A line with `text` written over its cells from column `at`.
pub(crate) fn overlay(line: &Line, width: usize, at: usize, text: &str, ink: ContentStyle) -> Line {
    let mut cells = terminal::cells(line, width);
    let mut column = at;
    for grapheme in unicode_segmentation::UnicodeSegmentation::graphemes(text, true) {
        let cells_wide = terminal::cell_width(grapheme);
        if column + cells_wide > cells.len() {
            break;
        }
        cells[column] = (ink, grapheme.to_owned());
        for rest in 1..cells_wide {
            cells[column + rest] = (ink, String::new());
        }
        column += cells_wide.max(1);
    }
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

/// The half-block edge of a card `cells` wide: `▄` above it or `▀` below it, with quarter-block
/// corners so the card reads rounded.
pub(crate) fn edge(cells: usize, below: bool) -> String {
    let (left, run, right) = if below {
        ("▝", "▀", "▘")
    } else {
        ("▗", "▄", "▖")
    };
    match cells {
        0 => String::new(),
        1 => run.into(),
        _ => format!("{left}{}{right}", run.repeat(cells - 2)),
    }
}

pub(crate) fn prediction(app: &App, width: usize, rows: usize) -> Vec<Line> {
    let Some(text) = app.prediction_text() else {
        return Vec::new();
    };
    if width == 0 || rows == 0 {
        return Vec::new();
    }
    let inset = text_column(width);
    let room = width - inset;
    let shortcut = app.prediction_shortcut();
    let mut lines = crate::prediction::lines(&terminal::safe(text), &shortcut, room, rows + 1);
    if lines.len() > rows {
        lines.truncate(rows);
        let hint = crate::prediction::lines("", &shortcut, room, 2);
        if rows > 1 && hint.len() == 1 {
            lines[rows - 1] = hint[0].trim_start().to_owned();
        }
    }
    lines
        .into_iter()
        .map(|line| chrome::body(&line, SUBDUED, inset, width))
        .collect()
}

pub(crate) const TEXT_COLUMN: usize = 6;
pub(crate) const MIN_TEXT_ROWS: usize = 2;
pub(crate) const CARD_ROWS: usize = 3;

pub(crate) fn text_width(width: usize) -> usize {
    width
        .saturating_sub(text_column(width) + if width >= 24 { 7 } else { 1 })
        .max(1)
}

pub(crate) fn text_column(width: usize) -> usize {
    match width {
        0..=5 => 0,
        6..=18 => 2,
        _ => TEXT_COLUMN,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ComposerBox {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl ComposerBox {
    pub(crate) fn new(x: usize, y: usize, width: usize, rows: usize) -> Self {
        Self {
            x,
            y,
            width,
            height: rows.min(CARD_ROWS + MIN_TEXT_ROWS),
        }
    }

    pub(crate) fn text_width(&self) -> usize {
        text_width(self.width)
    }

    pub(crate) fn first(&self) -> usize {
        self.y + usize::from(self.height >= 4)
    }

    pub(crate) fn viewport(&self) -> usize {
        if self.height == 5 { MIN_TEXT_ROWS } else { 1 }
    }

    pub(crate) fn area(&self, app: &App) -> Option<crate::view::ComposerArea> {
        if self.height == 0 || self.width == 0 {
            return None;
        }
        let width = self.text_width();
        let viewport = self.viewport();
        let rows = app.draft.view(width, viewport).0.len().max(1);
        Some(crate::view::ComposerArea {
            top: self.first(),
            left: self.x + text_column(self.width),
            rows,
            columns: width,
            width,
            viewport,
        })
    }

    pub(crate) fn paint(&self, app: &App, frame: &mut Frame, active: bool) {
        if self.height == 0 || self.width == 0 {
            return;
        }
        let mut hits = Vec::new();
        let mut paper = Canvas::filled((self.width, self.height), SHEET);
        let w = self.width;
        let x = text_column(w);
        let y = self.first() - self.y;
        let answering = app.answer_question().is_some();
        let worker = crate::composer::worker(app);
        let read_only = worker && !answering;
        let controls = !read_only && !answering && active;
        let editing = active && (app.editing_draft() || answering);
        let input = if answering {
            &app.child_answer
        } else {
            &app.draft
        };
        let viewport = self.viewport();
        let inner = self.text_width();
        let (mut draft, caret) = input.view(inner, viewport);
        let mut hint = read_only;
        if read_only {
            draft.clear();
        } else if input.text().is_empty() {
            hint = true;
            if answering {
                draft = vec![
                    if app.child_answer_submitted() {
                        "Answer accepted"
                    } else {
                        "Enter answer"
                    }
                    .to_owned(),
                ];
            } else if !editing && app.prediction_text().is_none() {
                draft = vec!["Message YCoding…".into()];
            }
        }
        if x > 0 {
            for row in 0..self.height {
                paper.text(0, row, w, "▌", if editing { ACTIVE } else { BORDER }, false);
            }
        }
        if x >= 6 && !read_only {
            paper.text(3, y, w, "❯", ACTIVE, true);
        }
        for (i, line) in draft.iter().take(viewport).enumerate() {
            paper.text(
                x,
                y + i,
                x + inner,
                &terminal::trim_cells(&terminal::safe(line), inner),
                if hint { LABEL } else { TEXT },
                false,
            );
        }
        if controls {
            let end = if w >= 24 { w - 5 } else { w };
            for row in 0..(y + viewport).min(self.height) {
                hits.push(Hotspot {
                    row,
                    cols: 0..end,
                    intent: Intent::Compose,
                });
            }
            if w >= 24 {
                action(
                    &mut paper,
                    &mut hits,
                    (w - 4, y, w),
                    "↵",
                    ACTIVE,
                    true,
                    Intent::Send,
                );
            }
        }
        if self.height >= 4 && !read_only && !answering {
            let row = self.height - 2;
            let mut col = if w > 18 { 3 } else { 1 };
            use crate::tool_page::Kind;
            for (label, intent) in [
                ("+ Attach", Intent::Destination("attach")),
                ("◉ Voice", Intent::Run(Command::Tool(Kind::VoiceMenu))),
                ("⋯ Tools", Intent::Destination("more")),
                ("Meetings", Intent::Run(Command::Tool(Kind::MeetingMenu))),
            ] {
                if label == "⋯ Tools" && w <= 62 {
                    continue;
                }
                if col + terminal::cell_width(label) + 10 > w {
                    break;
                }
                col = action(
                    &mut paper,
                    &mut hits,
                    (col, row, w),
                    label,
                    SUBDUED,
                    false,
                    intent,
                ) + 3;
            }
            let room = w.saturating_sub(col + 3);
            if room >= 3 {
                let chosen = crate::view::chosen(app);
                let mut label = chosen.model.map_or_else(
                    || "Model".to_owned(),
                    |name| {
                        terminal::safe(
                            name.split_once('/')
                                .map_or(name.as_str(), |(_, model)| model),
                        )
                    },
                );
                if w > 84
                    && let Some(variant) = chosen.variant.filter(|s| !s.is_empty())
                {
                    label.push_str("  ·  ");
                    label.push_str(&terminal::safe(&variant));
                }
                let label = format!("{} ▾", terminal::trim_cells(&label, room - 2));
                let start = w - 3 - terminal::cell_width(&label);
                action(
                    &mut paper,
                    &mut hits,
                    (start, row, w),
                    &label,
                    SUBDUED,
                    true,
                    Intent::Run(Command::Models),
                );
            }
        }
        let mut lines = paper.frame(None).lines;
        if read_only {
            let economics = crate::composer::economics(app, inner);
            let top = self.height.saturating_sub(economics.len()) / 2;
            for (target, value) in lines.iter_mut().skip(top).zip(economics) {
                let ink = match value.ink {
                    terminal::Ink::Primary => INFO,
                    terminal::Ink::Subdued => LABEL,
                    _ => TEXT,
                };
                *target = overlay(
                    target,
                    w,
                    x,
                    &terminal::trim_cells(&value.text, inner),
                    style(ink, SHEET, false),
                );
            }
        }
        if !hint && !answering {
            for (i, text) in draft.iter().take(viewport).enumerate() {
                let Some(line) = lines.get_mut(y + i) else {
                    break;
                };
                crate::view::highlight_clipboard(
                    line,
                    input.clipboard_columns(i, inner, viewport),
                    x,
                    w,
                );
                terminal::highlight_skills(
                    line,
                    input.skill_columns(i, inner, viewport, &app.skill_catalog),
                    x,
                    w,
                );
                crate::view::highlight_draft_selection(
                    line,
                    input.selected_columns(i, inner, viewport),
                    text,
                    x,
                    w,
                );
            }
        }
        for (row, line) in lines.into_iter().enumerate() {
            put(frame, self.x, self.y + row, w, line);
        }
        if controls {
            app.page_spots
                .borrow_mut()
                .extend(hits.into_iter().map(|hit| Hotspot {
                    row: self.y + hit.row,
                    cols: self.x + hit.cols.start..self.x + hit.cols.end,
                    intent: hit.intent,
                }));
        }
        if editing
            && !read_only
            && (!answering || !app.child_answer_submitted() || !app.child_answer.text().is_empty())
        {
            let col = self.x + (x + caret.0.min(inner)).min(w - 1);
            let row = self.first() + caret.1.min(viewport - 1);
            if col < frame.width && row < frame.lines.len() {
                frame.cursor = Some((col as u16, row as u16));
            }
        }
    }

    pub(crate) fn completions(
        &self,
        app: &App,
        frame: &mut Frame,
        entries: &[crate::slash::Entry],
    ) {
        let cols = self.x..self.x + self.width;
        if let Some(selected) = app.slash {
            crate::view::overlay_slash(
                &mut frame.lines,
                app,
                frame.width,
                cols.clone(),
                self.y,
                entries,
                selected,
            );
        }
        crate::view::overlay_completion(&mut frame.lines, app, frame.width, cols, self.y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn app_with_title(title: &str, fresh: bool) -> App {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/tmp/ycoding/header-test".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses-73".into()),
        );
        app.online = true;
        app.id = Some("ses-73".into());
        app.fresh = fresh;
        app.sheets.view = View::Focus;
        app.transcript.info = json!({ "title": title });
        app
    }

    #[test]
    fn narrow_header_keeps_the_title_mode_and_finder_when_syncing() {
        for (size, fresh) in [((80, 24), true), ((100, 30), false)] {
            let app = app_with_title("FixtureRenameCheck", fresh);
            let frame = page(&app, size, "Chat", 0);
            let row = &frame.lines[1].text;
            assert!(row.starts_with("  ▚▞ / FixtureRenameCheck"), "{row:?}");
            assert!(row.trim_end().ends_with("F2  Menu"), "{row:?}");
            assert_eq!(frame.lines[2].text.trim(), "─".repeat(size.0 - 4));
            assert!(frame.lines[size.1 - 3].text.contains("Sandboxed"));
            assert!(!row.contains("Synchronizing session…") && !row.contains("ready"));
        }
    }
}
