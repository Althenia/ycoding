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
    Team(crate::team::Filter, Option<crate::operations::Target>),
    TaskGroup(bool),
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
    Review,
    ReturnChat,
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
    CopyPrompt(String, String),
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

/// The reported cost, easing over the ease token when it changes rather than jumping.
pub(crate) fn cost(app: &App) -> (String, Color) {
    let Some(summary) = app.usage_summary() else {
        return ("no recorded cost".into(), SUBDUED);
    };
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
        _ if unpriced => format!("{} · incomplete", crate::rail::money(shown.unwrap_or(0.0))),
        Some(cost) => crate::rail::money(cost),
        None => return ("no recorded cost".into(), SUBDUED),
    };
    (label, TEXT)
}

pub(crate) fn title_of(app: &App) -> Option<String> {
    let title = terminal::safe(app.transcript.info["title"].as_str()?);
    (!title.trim().is_empty()).then_some(title)
}

type Size = (usize, usize);

const ICON_RAIL: usize = 7;
thread_local! {static PANE: std::cell::Cell<Option<(Size,usize)>>=const {std::cell::Cell::new(None)};}
#[must_use]
pub(crate) struct LayoutScope(Option<(Size, usize)>);
impl Drop for LayoutScope {
    fn drop(&mut self) {
        PANE.set(self.0);
    }
}
fn natural_index((width, height): Size) -> usize {
    if width >= 119 && height >= 32 {
        (width / 5).clamp(25, 39)
    } else {
        0
    }
}
pub(crate) fn layout_scope(app: &App, size: Size) -> LayoutScope {
    let expanded = natural_index(size);
    let rail = if expanded == 0 || current(app) == "home" {
        0
    } else {
        ICON_RAIL
            + ((expanded - ICON_RAIL) as f64 * crate::intro::Fold::Index.value(app)).round()
                as usize
    };
    LayoutScope(PANE.replace(Some((size, rail))))
}
pub(crate) fn index_width(size: Size) -> usize {
    PANE.get()
        .filter(|(viewport, _)| *viewport == size)
        .map_or_else(|| natural_index(size), |(_, width)| width)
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

pub(crate) fn actions(app: &App, hits: Vec<Hotspot>, size: Size) -> Vec<Hotspot> {
    let _layout = layout_scope(app, size);
    let (x, y, w, h) = page_geometry(size);
    let mut ordered = Vec::<Hotspot>::new();
    for spot in hits {
        if ((y..y + h).contains(&spot.row) && spot.cols.start >= x && spot.cols.end <= x + w
            || index_width(size) == ICON_RAIL && spot.cols.end <= ICON_RAIL)
            && !ordered.iter().any(|old| old.intent == spot.intent)
        {
            ordered.push(spot);
        }
    }
    ordered
}

pub(crate) fn highlight(app: &App, frame: &mut Frame, size: Size) {
    let hits = app.page_spots.borrow();
    if index_width(size) == ICON_RAIL
        && let Some(hit) = hits.iter().find(|hit| {
            hit.cols.end <= ICON_RAIL
                && (app.action_focus() == Some(&hit.intent)
                    || app
                        .hover
                        .is_some_and(|(r, c)| r == hit.row && hit.cols.contains(&c)))
        })
    {
        let name = match hit.intent {
            Intent::Run(Command::WorkspaceIndex) => "Expand sidebar",
            Intent::Destination("focus") => "Chat",
            Intent::Destination(id) => {
                crate::session::workbench::screen(id).map_or("", |row| row.1)
            }
            _ => "",
        };
        if !name.is_empty()
            && let Some(line) = frame.lines.get_mut(hit.row)
        {
            *line = overlay(
                line,
                size.0,
                ICON_RAIL,
                &format!(" {name} "),
                style(TEXT, chrome::RAISED, true),
            );
        }
    }
    let Some(intent) = app.action_focus() else {
        return;
    };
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
    if width < 25 {
        let cx = width / 2;
        action(
            paper,
            hits,
            (cx - 1, 1, width),
            "▚▞",
            chrome::TRACE,
            true,
            Intent::Run(Command::WorkspaceIndex),
        );
        for (i, (target, mark)) in [
            ("home", "+"),
            ("focus", "◆"),
            ("board", "▦"),
            ("timeline", "┊"),
            ("meet", "◉"),
            ("sessions", "≡"),
            ("team", "⌘"),
            ("files", "◇"),
            ("usage", "▥"),
            ("settings", "⚙"),
        ]
        .into_iter()
        .enumerate()
        {
            let row = 4 + 2 * i + usize::from(i > 0) + usize::from(i > 4) + usize::from(i > 8);
            let on = id == target;
            let intent = Intent::Destination(target);
            let over = app.action_focus() == Some(&intent)
                || app
                    .hover
                    .is_some_and(|(r, c)| r == row && (1..width - 1).contains(&c));
            if on || over {
                paper.band(
                    1,
                    row,
                    width - 2,
                    if on { SELECTED } else { chrome::RAISED },
                );
            }
            if on {
                paper.text(1, row, width, "▌", ACTIVE, true);
            }
            paper.text(
                cx,
                row,
                width,
                mark,
                if on || i == 0 { ACTIVE } else { SUBDUED },
                on,
            );
            hits.push(Hotspot {
                row,
                cols: 1..width - 1,
                intent,
            });
        }
        action(
            paper,
            hits,
            (cx, height - 3, width),
            if app.online { "●" } else { "○" },
            if app.online { SUCCESS } else { WARNING },
            false,
            Intent::Destination("system"),
        );
        return;
    }
    for (y, text) in ["▄   ▄", "▀█ █▀", "  ▀"].into_iter().enumerate() {
        paper.text(2, y, 7, text, chrome::TRACE, true);
    }
    paper.text(9, 1, 16, "YCoding", ACTIVE, true);
    paper.text(width - 8, 1, width - 3, "+ New", ACTIVE, true);
    hits.push(Hotspot {
        row: 1,
        cols: width - 9..width - 2,
        intent: Intent::Destination("home"),
    });
    let art = if !app.settings.braille_wires() {
        0
    } else if height >= 44 {
        8
    } else if height >= 36 {
        7
    } else {
        5
    };
    let rows = (art as f64 * crate::intro::Fold::Sidebar.value(app)).round() as usize;
    if art > 0 {
        let screen = (paper.width(), height);
        crate::intro::Landscape {
            left: 0,
            top: 3,
            width,
            height: art,
            rows,
            small: true,
        }
        .draw(app, paper, hits, screen, (0, 0));
    } else {
        paper.text(3, 3, width - 3, &"─".repeat(width - 6), BORDER, false);
    }
    let mut row = 4 + rows.max(1);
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
        if app
            .hover
            .is_some_and(|(r, c)| r == row && (1..width - 1).contains(&c))
        {
            paper.band(1, row, width - 2, chrome::RAISED);
        }
        if on {
            paper.band(1, row, width - 2, SELECTED);
            paper.text(1, row, width, "▌", ACTIVE, false);
        }
        paper.text(3, row, 6, mark, if on { ACTIVE } else { LABEL }, false);
        let key = if target == "team" {
            shortcut(app, "chat_team")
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
    if height >= row + 11 && !crate::switcher::browsing_retired(app) {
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
    let machine = machine_name(app);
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

pub(crate) fn machine_name(app: &App) -> &'static str {
    if app.remote_runtime() {
        "Remote runtime"
    } else if cfg!(target_os = "macos") {
        "This Mac"
    } else {
        "This device"
    }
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
) -> Option<String> {
    use crate::meeting::CONSENT_PENDING;

    let (x, top, w, _) = page_geometry(size);
    if top == 0 || w == 0 {
        return None;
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
    if id == "home" && right >= x + 29 {
        let sessions = "Sessions ›";
        right -= terminal::cell_width(sessions) + 4;
        action(
            paper,
            hits,
            (right, y, x + w),
            sessions,
            INFO,
            false,
            Intent::Destination("sessions"),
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
    let report = crate::view::top_status(app, tick);
    let reviews = crate::composer::review_count(app);
    if id == "focus"
        && app.id.is_some()
        && matches!(app.modal, crate::session::Modal::None)
        && right >= x + 38
    {
        let shortcut = shortcut(app, "chat_team")
            .map(|key| format!("Team {key}"))
            .unwrap_or_else(|| "Team".to_owned());
        let count = terminal::cell_width(&shortcut);
        let mut show_team = count + 32 <= right - x;
        if show_team
            && app.meeting.capture_status() == Some(CONSENT_PENDING)
            && crate::meeting::attached(app)
        {
            let rail = index_width(size);
            let start = x + if rail > 0 { 4 } else { 0 };
            let mut limit = right.saturating_sub(count + 4).saturating_sub(2);
            if reviews > 0 && app.online {
                let review = format!("Review {reviews}");
                if limit >= start + review.len() + 6 {
                    limit = (limit - review.len()).saturating_sub(2);
                }
            }
            let cells = limit.saturating_sub(start + 8);
            let notice = if report.label == "Connecting…"
                || (report.label == "Loading session…" && report.color == SUBDUED)
            {
                ""
            } else {
                report.label.as_str()
            };
            let room = if notice.is_empty() {
                cells
            } else {
                cells.saturating_sub(terminal::cell_width(notice) + 5)
            };
            show_team = room >= "Private".len();
        }
        if show_team {
            right -= count + 4;
            action(
                paper,
                hits,
                (right, y, right + count),
                &shortcut,
                ACTIVE,
                true,
                Intent::Destination("team"),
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
    let rail = index_width(size);
    let mut start = x;
    if rail > 0 && matches!(id, "focus" | "timeline" | "board") {
        let mark = if rail < 25 { "▸│" } else { "│◂" };
        start = action(
            paper,
            hits,
            (x, y, right.saturating_sub(2)),
            mark,
            SUBDUED,
            false,
            Intent::Run(Command::WorkspaceIndex),
        ) + 2;
    }
    let mut notice = if report.label == "Connecting…" {
        String::new()
    } else {
        report.label
    };
    let mut limit = right.saturating_sub(2);
    if reviews > 0 && app.online && app.id.is_some() {
        let text = format!("Review {reviews}");
        if limit >= start + text.len() + 6 {
            let at = limit - text.len();
            action(
                paper,
                hits,
                (at, y, limit),
                &text,
                WARNING,
                true,
                Intent::Review,
            );
            limit = at.saturating_sub(2);
        }
    }
    let left = if id == "home" { 11 } else { 6 };
    let cells = limit.saturating_sub(start + left + 2);
    let mut consent = None;
    if let Some(mut label) = crate::meeting::chat_label(app) {
        let gap = "  ·  ";
        let room = |status: &str| {
            if status.is_empty() {
                cells
            } else {
                cells.saturating_sub(terminal::cell_width(status) + terminal::cell_width(gap))
            }
        };
        if app.meeting.capture_status() == Some(CONSENT_PENDING)
            && matches!(app.modal, crate::session::Modal::None)
            && terminal::cell_width(&label) > room(&notice)
        {
            if notice == "Loading session…" && report.color == SUBDUED {
                notice.clear();
            }
            let available = room(&notice);
            if terminal::cell_width(&label) > available {
                label = format!("Private · {CONSENT_PENDING}");
                if available < "Private".len() {
                    consent = Some(std::mem::take(&mut label));
                } else if available < terminal::cell_width(&label) {
                    label = "Private".into();
                    consent = Some(CONSENT_PENDING.into());
                }
            }
        }
        if !label.is_empty() {
            if !notice.is_empty() {
                notice.push_str(gap);
            }
            notice.push_str(&label);
        }
    }
    if !notice.is_empty() {
        let text = terminal::trim_cells(&notice, cells);
        if !text.is_empty() {
            let at = limit - terminal::cell_width(&text);
            paper.text(at, y, limit, &text, report.color, true);
            limit = at.saturating_sub(2);
        }
    }
    if id == "home" {
        let end = action(
            paper,
            hits,
            (x, y, limit),
            "▚▞",
            chrome::TRACE,
            true,
            Intent::Finder,
        );
        paper.text(end + 2, y, limit, "YCoding", ACTIVE, true);
    } else {
        let category = if rail == 0 {
            "▚▞".into()
        } else if id == "focus" {
            repository(app)
        } else {
            group.to_owned()
        };
        let category = terminal::trim_cells(
            &category,
            (w / 3).min(
                limit
                    .saturating_sub(start + terminal::cell_width(name) + 3)
                    .max(2),
            ),
        );
        let next = action(
            paper,
            hits,
            (start, y, limit),
            &category,
            if rail == 0 { ACTIVE } else { LABEL },
            true,
            if id == "focus" && rail > 0 {
                Intent::Destination("spaces")
            } else {
                Intent::Finder
            },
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
    }
    if top >= 3 {
        paper.text(x, 2, x + w, &"─".repeat(w), BORDER, false);
    }
    consent
}

pub(crate) fn page(app: &App, size: Size, name: &str, tick: usize) -> Frame {
    let _layout = layout_scope(app, size);
    let (width, height) = size;
    let id = current(app);
    let rail = index_width(size);
    let mut canvas = Canvas::filled(size, BACKGROUND);
    let mut hits = Vec::new();
    if rail > 0 {
        index(app, &mut canvas, &mut hits, rail, height, id);
    }
    let consent = header(app, &mut canvas, &mut hits, size, id, name, tick);
    for y in height.saturating_sub(bar_rows(height).min(3))..height {
        canvas.band(rail, y, width - rail, CHROME);
    }
    let (x, top, w, _) = page_geometry(size);
    let interactive = matches!(app.modal, crate::session::Modal::None) && !app.finder_open();
    let mut frame = canvas.frame(None);
    if rail == 0 || rail >= 25 {
        crate::image_view::brand_mark(&mut frame, x, rail > 0);
    }
    if top > 0 && w > 0 {
        let (lines, controls) = footer(app, (w, height), consent);
        let status_row = height - top + usize::from(top >= 2);
        if let Some(line) = lines.into_iter().nth(usize::from(top >= 2)) {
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
    let _layout = layout_scope(app, size);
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

pub(crate) struct Chosen {
    pub agent: Option<(String, Color)>,
    pub model: Option<String>,
    pub speed: Option<Color>,
    pub profile: Option<String>,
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

pub(crate) fn footer(
    app: &App,
    (width, height): Size,
    consent: Option<String>,
) -> (Vec<Line>, Vec<Hotspot>) {
    let ink = |fg, bold| style(fg, CHROME, bold);
    let chosen = crate::view::chosen(app);
    let (mut agent, color) = chosen
        .agent
        .unwrap_or_else(|| ("Default agent".to_owned(), SUBDUED));
    if let Some(next) = chosen.pending {
        agent.push(' ');
        agent.push_str(&next);
    }
    let (mode, _) = chrome::approval_chip(
        &serde_json::json!({"effective":if app.id.is_some(){&app.autonomy["effective"]}else{app.approval()}}),
    );
    let approval = if mode == "Unknown" {
        "Approval: ?".to_owned()
    } else {
        format!("Approval: {mode}")
    };
    let full = chrome::execution_mode(app.approval()) == "full_access";
    let access = chrome::execution_label(app.approval());
    let mut left = Vec::new();
    let mut right = Vec::new();
    if let Some((label, fg)) = crate::interaction::footer(app)
        && width >= 2
    {
        left.push((
            1,
            seg(
                terminal::trim_cells(&label, width / 2),
                ink(fg, true),
                Some(Intent::Run(Command::Interaction)),
            ),
        ));
    }
    if let Some((name, intent)) = crate::view::footer_identity(app, width) {
        left.push((4, seg(terminal::safe(&name), ink(INFO, false), intent)));
    }
    left.push((
        6,
        seg(
            terminal::safe(&agent),
            ink(if color == SUBDUED { SUBDUED } else { TEXT }, true),
            Some(Intent::Run(Command::Agents)),
        ),
    ));
    left.push((
        3,
        seg(
            approval,
            ink(
                if mode == "Unknown" {
                    SUBDUED
                } else {
                    chrome::autonomy_accent(app.approval()).unwrap_or(ERROR)
                },
                false,
            ),
            Some(Intent::Run(Command::Approval)),
        ),
    ));
    left.push((
        0,
        seg(
            access,
            ink(if full { WARNING } else { SUBDUED }, full),
            Some(Intent::Run(Command::Sandbox)),
        ),
    ));
    if app.id.is_some() {
        use crate::team::{Filter, Roster};
        let roster = Roster::counts(app);
        for (icon, n, word, fg, filter) in [
            ("⌘", roster.running_agents, "subagent", INFO, Filter::Agents),
            (
                ">_",
                roster.running_shells,
                "shell",
                SUCCESS,
                Filter::Shells,
            ),
            ("◷", roster.waiting, "waiting", WARNING, Filter::Held),
            ("Ⅱ", roster.paused, "paused", WARNING, Filter::Held),
        ] {
            if filter == Filter::Held && matches!(n.as_str(), "0" | "?") {
                continue;
            }
            let plural = if filter != Filter::Held && n != "1" {
                "s"
            } else {
                ""
            };
            let label = format!("{icon} {n} {word}{plural}");
            left.push((
                2,
                seg(label, ink(fg, false), Some(Intent::Team(filter, None))),
            ));
        }
        if roster.stale {
            let status = if !app.online {
                "Offline"
            } else if roster.issue.is_some() {
                "Stale"
            } else {
                "Refreshing"
            };
            left.push((
                if width < 48 && app.updates.label().is_some() {
                    3
                } else {
                    1
                },
                seg(
                    status,
                    ink(WARNING, true),
                    Some(Intent::Team(Filter::All, None)),
                ),
            ));
        }
    }
    if app.repair_notice.is_some() {
        left.push((1, seg("Repair Session, not kept", ink(WARNING, true), None)));
    }
    if let Some(pending) = crate::switcher::pending_status(app) {
        left.push((1, seg(pending, ink(WARNING, true), None)));
    }
    if let Some(label) = consent {
        left.push((
            1,
            seg(
                label,
                ink(WARNING, true),
                Some(Intent::Run(Command::Meetings)),
            ),
        ));
    } else if crate::meeting::live_audio(app) {
        left.push((
            1,
            seg(
                "Meeting: live",
                ink(SUCCESS, true),
                Some(Intent::Run(Command::Meetings)),
            ),
        ));
    }
    if let Some((label, fg)) = app.voice.footer(&app.capabilities) {
        left.push((
            1,
            seg(label, ink(fg, false), Some(Intent::Run(Command::Voice))),
        ));
    }
    if let Some(label) = app.updates.label() {
        right.push((
            1,
            seg(
                label,
                ink(SUCCESS, true),
                Some(Intent::Run(Command::Update)),
            ),
        ));
    }
    if let Some((percent, prefix)) = crate::rail::context_percent(app).filter(|_| app.id.is_some())
    {
        let n = (percent.clamp(0., 100.) * 0.1).round() as usize;
        let meter = format!("{}{}", "━".repeat(n), "─".repeat(10 - n));
        let text = format!("Context {meter} {prefix}{}%", percent.round());
        right.push((
            7,
            seg(
                text,
                ink(context_ink(percent), false),
                Some(Intent::Run(Command::Context)),
            ),
        ));
    }
    if matches!(app.modal, crate::session::Modal::None)
        && !crate::actions::engaged(app)
        && app.slash.is_none()
    {
        let mut slot = [chrome::empty(width)];
        crate::view::fill_frontend_app_bottom(app, &mut slot, width);
        if !slot[0].blank() {
            left.push((8, seg(slot[0].text.trim(), ink(TEXT, false), None)));
        }
    }
    let guide =
        shortcut(app, "help_show").map_or_else(|| "Keys".to_owned(), |key| format!("{key} Keys"));
    right.push((5, seg(guide, ink(TEXT, true), Some(Intent::KeysPane))));
    let mut gap = 3;
    loop {
        let n = left.len() + right.len();
        let used = left
            .iter()
            .chain(&right)
            .map(|(_, item)| terminal::cell_width(&item.text))
            .sum::<usize>()
            + gap * n.saturating_sub(1);
        if used <= width {
            break;
        }
        if gap > 1 {
            gap = 1;
            continue;
        }
        if let Some((_, ctx)) = right
            .iter_mut()
            .find(|(p, item)| *p == 7 && item.text.starts_with("Context "))
        {
            ctx.text = format!("ctx {}", ctx.text.rsplit(' ').next().unwrap_or_default());
            continue;
        }
        if let Some((_, agent)) = left
            .iter_mut()
            .find(|(p, item)| *p == 6 && terminal::cell_width(&item.text) > 9)
        {
            agent.text = terminal::trim_cells(&agent.text, 9);
            continue;
        }
        if let Some((_, count)) = left.iter_mut().rev().find(|(p, item)| {
            *p == 2
                && matches!(&item.intent, Some(Intent::Team(..)))
                && item.text.matches(' ').count() > 1
        }) {
            count
                .text
                .truncate(count.text.rfind(' ').unwrap_or_default());
            continue;
        }
        let Some(max) = left.iter().chain(&right).map(|(p, _)| *p).max() else {
            break;
        };
        if max == 0 {
            left[0].1.text = terminal::trim_cells(access, width);
            break;
        }
        if max == 1
            && let Some((_, item)) = left
                .iter_mut()
                .filter(|(p, item)| *p == 1 && terminal::cell_width(&item.text) > 8)
                .max_by_key(|(_, item)| {
                    (
                        item.text != "Repair Session, not kept",
                        terminal::cell_width(&item.text),
                    )
                })
        {
            let room = terminal::cell_width(&item.text)
                .saturating_sub(used - width)
                .max(8);
            item.text = terminal::trim_cells(&item.text, room);
            continue;
        }
        if let Some(index) = right.iter().position(|(p, _)| *p == max) {
            right.remove(index);
        } else if let Some(index) = left.iter().rposition(|(p, _)| *p == max) {
            left.remove(index);
        }
    }
    let join = |items: Vec<(usize, Seg)>| {
        let mut out = Vec::new();
        for (_, item) in items {
            if !out.is_empty() {
                out.push(seg(" ".repeat(gap), ink(TEXT, false), None));
            }
            out.push(item);
        }
        out
    };
    let mut items = join(left);
    let rest = join(right);
    let fill = width.saturating_sub(measure(&items) + measure(&rest));
    items.push(seg(" ".repeat(fill), ink(TEXT, false), None));
    items.extend(rest);
    let mut hits = Vec::new();
    let top = bar_rows(height);
    let row = usize::from(top >= 2);
    let line = chrome::line(lay(items, 0, row, &mut hits), width, CHROME);
    let mut lines = vec![chrome::line(Vec::new(), width, CHROME); top.max(1)];
    lines[row] = line;
    (lines, hits)
}

/// A line with `text` written over its cells from column `at`.
pub(crate) fn overlay(line: &Line, width: usize, at: usize, text: &str, ink: ContentStyle) -> Line {
    let mut end = at;
    for grapheme in unicode_segmentation::UnicodeSegmentation::graphemes(text, true) {
        let len = terminal::cell_width(grapheme);
        if len > width.saturating_sub(end) {
            break;
        }
        end += len;
    }
    let mut top = Line::new("", line.ink);
    top.spans.push((ink, text.to_owned()));
    crate::dialog::replace_row(line, width, at..end, &top, None)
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
                paper.text(
                    0,
                    row,
                    w,
                    "▌",
                    if read_only { BORDER } else { ACTIVE },
                    false,
                );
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
            if room >= 4 {
                let chosen = crate::view::chosen(app);
                let name = chosen.model.as_deref().unwrap_or("Model");
                let short = name.split_once('/').map_or(name, |(_, tail)| tail);
                let mut suffix = String::new();
                for value in [chosen.profile.as_deref(), chosen.variant.as_deref()]
                    .into_iter()
                    .flatten()
                    .filter(|v| !v.is_empty())
                {
                    suffix.push_str(" · ");
                    suffix.push_str(&terminal::safe(value));
                }
                let speed = usize::from(chosen.model.is_some() && room >= 7) * 2;
                let available = room.saturating_sub(2 + speed);
                let suffix = terminal::trim_cells(&suffix, available.saturating_sub(3));
                let display =
                    if terminal::cell_width(name) + terminal::cell_width(&suffix) <= available {
                        name
                    } else {
                        short
                    };
                let text = terminal::trim_cells(
                    &terminal::safe(display),
                    available.saturating_sub(terminal::cell_width(&suffix)),
                );
                let label = format!("{text}{suffix} ▾");
                let start = w - 3 - terminal::cell_width(&label);
                if speed > 0 {
                    paper.text(
                        start - 2,
                        row,
                        start,
                        "ϟ",
                        chosen.speed.unwrap_or(LABEL),
                        true,
                    );
                }
                paper.text(
                    start,
                    row,
                    w,
                    &label,
                    if chosen.model.is_some() {
                        TEXT
                    } else {
                        SUBDUED
                    },
                    true,
                );
                hits.push(Hotspot {
                    row,
                    cols: start - speed..w - 3,
                    intent: Intent::Run(Command::Models),
                });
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

    #[test]
    fn overlay_edges_text_repairs_both_crossings_and_preserves_blank_padding() {
        use crate::{style::Attribute, terminal::Ink, testing};

        let outside = style(WARNING, CHROME, true);
        let painted = style(INFO, SHEET, true);
        let clean = ContentStyle {
            background_color: Some(CHROME),
            ..Default::default()
        };
        let mut expected = Line::new("ab  ก้界  x xyz", Ink::Normal);
        expected.spans = vec![
            (outside, "ab".into()),
            (clean, " ".into()),
            (painted, " ก้界  x".into()),
            (clean, " ".into()),
            (outside, "xyz".into()),
        ];
        let mut lines = vec![expected];
        for (middle, tone) in [("界abcde🪷", ERROR), ("🪷12345界", SUCCESS)] {
            let mut under = style(tone, CHROME, true);
            under.attributes.set(Attribute::Reverse);
            let mut base = Line::new(format!("ab{middle}xyz"), Ink::Normal);
            base.spans = vec![
                (outside, "ab".into()),
                (under, middle.into()),
                (outside, "xyz".into()),
            ];
            let cells = terminal::cells(&base, 14);
            assert!(cells[3].1.is_empty() && cells[10].1.is_empty());
            lines.push(overlay(&base, 14, 3, " ก้界  x", painted));
        }
        let frame = Frame {
            width: 14,
            lines,
            cursor: None,
        };
        let grid = testing::grid(&frame);
        for y in 1..=2 {
            assert_eq!(grid.rows()[y], "ab  ก้界  x xyz");
            assert_eq!(grid.row(y), grid.row(0));
            assert_eq!(
                terminal::cells(&frame.lines[y], 14),
                terminal::cells(&frame.lines[0], 14)
            );
        }
    }

    #[test]
    fn overlay_edges_text_masks_only_replaced_link_image_and_copy_positions() {
        use crate::terminal::{Ink, LinkSpan};

        let mut line = Line::new("@b界ab@de🪷@yz", Ink::Normal);
        line.links = vec![
            LinkSpan {
                cols: 0..12,
                url: "https://example.org/span".into(),
            },
            LinkSpan {
                cols: 12..14,
                url: "https://example.org/tail".into(),
            },
        ];
        line.skill_dollars = vec![0, 6, 11];
        let mut frame = Frame {
            width: 14,
            lines: vec![line],
            cursor: None,
        };
        crate::image_view::brand_mark(&mut frame, 0, true);
        let base = &mut frame.lines[0];
        let covered = (*base.mark.unwrap()).clone();
        let mut visible = covered.clone();
        visible.col = 12;
        visible.cols = 2;
        base.images = vec![covered, visible.clone()];
        let shown = overlay(base, 14, 3, " Tools ", style(TEXT, SHEET, true));
        for col in 0..14 {
            let link = if (2..11).contains(&col) {
                None
            } else {
                base.link_at(col)
            };
            assert_eq!(shown.link_at(col), link, "link at {col}");
        }
        assert_eq!(shown.skill_dollars, [0, 11]);
        assert!(shown.mark.is_none());
        assert_eq!(shown.images, [visible]);
    }

    #[test]
    fn overlay_edges_text_hides_an_obscured_action_but_clipping_cannot_hide_a_visible_one() {
        use crate::terminal::{Hit, Ink, LinkSpan};

        let mut base = Line::new("abcdefgh", Ink::Normal).action(Hit::Change {
            message: "msg_under".into(),
            path: None,
        });
        base.links.push(LinkSpan {
            cols: 6..8,
            url: "https://example.org/end".into(),
        });
        let ink = style(TEXT, SHEET, true);
        let clipped = overlay(&base, 8, 7, "界", ink);
        assert_eq!(terminal::cells(&clipped, 8), terminal::cells(&base, 8));
        assert_eq!(clipped.link_at(7), base.link_at(7));
        assert_eq!(clipped.hit, base.hit);
        let covered = overlay(&base, 8, 0, "Sessions", ink);
        assert_eq!(covered.text, "Sessions");
        assert!(covered.hit.is_none());
        assert!(covered.link_at(7).is_none());
    }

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
