use crate::{
    chrome::{
        self, BACKGROUND, CHROME, ERROR, INFO, LABEL, RAISED, SEPARATOR, SUBDUED, SUCCESS, TEXT,
        WARNING,
    },
    dialog::{PANEL, style},
    palette::Command,
    session::App,
    sheet::{self, View},
    style::{Color, ContentStyle},
    terminal::{self, Frame, Key, Line},
};
use std::ops::Range;

pub(crate) const VIEWS: [(&str, &str, View); 3] = [
    ("view_board", "BOARD", View::Board),
    ("view_focus", "FOCUS", View::Focus),
    ("view_timeline", "TIMELINE", View::Timeline),
];

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Intent {
    Panel(crate::rail::Panel),
    View(View),
    Sheet(sheet::Key),
    Scenario(usize, Box<crate::answer::SavedScenario>),
    Document(usize, Box<crate::files::FileRef>),
    Lane(usize),
    Unit(String),
    Gate(crate::decision::Identity, String),
    Run(Command),
    Tasks(usize),
    Classic,
    Column(usize),
    Keys(Vec<Key>),
    KeysPane,
    ToggleGraphics,
    Send,
    Reviews,
    Older,
    Switch(String),
    Tick(String),
    Event(String),
    Prefill(String),
    Office,
    RemoveSession(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hotspot {
    pub row: usize,
    pub cols: Range<usize>,
    pub intent: Intent,
}

impl Hotspot {
    pub(crate) fn shifted(mut self, rows: usize) -> Self {
        self.row += rows;
        self
    }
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

pub(crate) fn repo(app: &App) -> String {
    let name = std::path::Path::new(&app.location.directory)
        .file_name()
        .and_then(|name| name.to_str())
        .map(terminal::safe)
        .unwrap_or_default();
    match app.branch.as_deref() {
        Some(branch) => format!("{name}/{}", terminal::safe(branch)),
        None => name,
    }
}

const GAP: &str = "   ";

fn brand(app: &App, word: bool) -> Vec<Seg> {
    let from = crate::ink::token(app, ERROR);
    let to = crate::ink::token(
        app,
        if crate::ink::light(app) {
            INFO
        } else {
            WARNING
        },
    );
    let mut segs = vec![seg("Y", style(SUCCESS, CHROME, true), None)];
    if word {
        let text = "Coding";
        let inks = crate::ink::gradient(from, to, text.chars().count());
        segs.extend(
            text.chars()
                .zip(inks)
                .map(|(glyph, ink)| seg(glyph.to_string(), style(ink, CHROME, true), None)),
        );
    }
    segs
}

pub(crate) fn bar_rows(height: usize) -> usize {
    2 + usize::from(height >= 32)
}

pub(crate) fn session_header_rows(app: &App, height: usize) -> usize {
    let rows = bar_rows(height);
    rows + usize::from(app.id.is_some() && rows == 3)
}

fn inner_padding(height: usize) -> Color {
    if bar_rows(height) == 3 {
        CHROME
    } else {
        BACKGROUND
    }
}

pub(crate) fn top_bar(
    app: &App,
    (width, height): (usize, usize),
    tick: usize,
    page: Option<&str>,
) -> (Vec<Line>, Vec<Hotspot>) {
    let bar = |fg: Color, bold: bool| style(fg, CHROME, bold);
    let switcher = Some(Intent::Run(Command::Sessions));
    let session = app.id.is_some();
    let tabbed = session && page.is_none();
    let strip = page.is_none() && session_header_rows(app, height) > bar_rows(height);
    let mut tabs: Vec<Seg> = Vec::new();
    let mut active: Option<Range<usize>> = None;
    if session {
        for (index, (_, label, view)) in VIEWS.into_iter().enumerate() {
            if index > 0 {
                tabs.push(seg(GAP, bar(TEXT, false), None));
            }
            let on = tabbed && app.sheets.view == view;
            if on {
                let at = measure(&tabs);
                active = Some(at..at + label.len());
            }
            tabs.push(seg(
                label,
                bar(if on { INFO } else { LABEL }, on),
                Some(Intent::View(view)),
            ));
        }
    }
    let status = crate::view::top_status(app, tick);
    let reviews = (app.online && session && crate::composer::review_count(app) > 0)
        .then_some(Intent::Reviews);
    let execution = chrome::execution_label(app.approval());
    let mode_ink = match execution {
        "Full Access" => WARNING,
        "Sandboxed" => SUCCESS,
        _ => SUBDUED,
    };
    let (cost, cost_ink) = cost(app);
    let title = match page {
        Some(name) => Some(name.to_owned()),
        None => session.then(|| title_of(app)).flatten(),
    };
    let place = format!("{} ▾", repo(app));
    let mut show_word = true;
    let mut show_place = page.is_none() && !strip;
    let mut show_cost = true;
    let mut show_mode_label = true;
    let mut show_status_label = true;
    let mut status_room = terminal::cell_width(&status.label);
    let mut show_title = title.is_some() && !strip;
    let mut title_room = title
        .as_ref()
        .map_or(0, |title| terminal::cell_width(title));
    let build = |show_word: bool,
                 show_place: bool,
                 show_title: bool,
                 title_room: usize,
                 show_cost: bool,
                 show_mode_label: bool,
                 show_status_label: bool,
                 status_room: usize| {
        let mut left = vec![seg(" ", bar(TEXT, false), None)];
        left.extend(brand(app, show_word));
        if show_title && let Some(title) = &title {
            left.push(match page {
                Some(_) => seg(" / ", bar(LABEL, false), None),
                None => seg(GAP, bar(TEXT, false), None),
            });
            left.push(seg(
                terminal::trim_cells(title, title_room.max(1)),
                bar(TEXT, true),
                None,
            ));
        }
        if show_place {
            left.push(seg(GAP, bar(TEXT, false), None));
            left.push(seg(
                place.clone(),
                bar(if session { LABEL } else { SUBDUED }, false),
                switcher.clone(),
            ));
        }
        let mut right: Vec<Seg> = Vec::new();
        if session || !status.label.is_empty() {
            let dot = status.spinner.unwrap_or("●");
            right.push(seg(dot, bar(status.color, false), reviews.clone()));
            if show_status_label && !status.label.is_empty() {
                right.push(seg(
                    format!(
                        " {}",
                        terminal::trim_cells(&status.label, status_room.max(1))
                    ),
                    bar(status.color, false),
                    reviews.clone(),
                ));
            }
        }
        if show_cost {
            if !right.is_empty() {
                right.push(seg(GAP, bar(TEXT, false), None));
            }
            right.push(seg(cost.clone(), bar(cost_ink, false), usage_intent(app)));
        }
        if !right.is_empty() {
            right.push(seg(GAP, bar(TEXT, false), None));
        }
        right.push(seg("●", bar(mode_ink, false), None));
        if show_mode_label {
            right.push(seg(
                format!(" {}", execution.to_uppercase()),
                bar(mode_ink, false),
                None,
            ));
        }
        if tabbed && app.sheets.view != View::Board && width >= 56 {
            use crate::rail::{Panel, evidence};
            let mut control = |panel: Panel, label: &str, on: bool| {
                right.push(seg(GAP, bar(TEXT, false), None));
                let arrow = match panel {
                    Panel::Menu => {
                        if on {
                            "▴"
                        } else {
                            "▾"
                        }
                    }
                    Panel::Sessions if on => "‹",
                    Panel::Evidence if !on => "‹",
                    _ => "›",
                };
                let ink = if on { INFO } else { SUBDUED };
                let mut paint = bar(ink, on);
                if let Some((target, start)) = app.rail.transition
                    && panel == target
                    && app.settings.animations()
                    && !app.transcript.still
                {
                    let t = app.presentation_time().saturating_sub(start) as f64 / 150.;
                    if t < 1.0 {
                        paint.foreground_color = Some(crate::ink::mix(
                            crate::ink::token(app, TEXT),
                            crate::ink::token(app, ink),
                            1. - (1. - t).powi(3),
                        ));
                    }
                }
                right.push(seg(
                    format!("{label} {arrow}"),
                    paint,
                    Some(Intent::Panel(panel)),
                ));
            };
            if width >= 100 {
                control(Panel::Sessions, "Sessions", app.rail.sessions.is_some());
                control(
                    Panel::Evidence,
                    if app.sheets.view == View::Timeline {
                        "Inspector"
                    } else {
                        "Changes"
                    },
                    evidence(app),
                );
            } else {
                control(Panel::Menu, "Panels", app.rail.menu.is_some());
            }
        }
        right.push(seg(" ", bar(TEXT, false), None));
        (left, right)
    };
    let fits = |left: &[Seg], right: &[Seg]| {
        let gaps = if tabs.is_empty() { 3 } else { 6 };
        measure(left) + measure(&tabs) + measure(right) + gaps <= width
    };
    let (mut left, mut right) = build(
        show_word,
        show_place,
        show_title,
        title_room,
        show_cost,
        show_mode_label,
        show_status_label,
        status_room,
    );
    for stage in 0..9 {
        if fits(&left, &right) {
            break;
        }
        match stage {
            0 if session => show_place = false,
            1 if cost_ink == SUBDUED => show_cost = false,
            2 => {
                let over =
                    (measure(&left) + measure(&tabs) + measure(&right) + 6).saturating_sub(width);
                title_room = title_room.saturating_sub(over).max(1);
            }
            3 => show_cost = false,
            4 => {
                show_word = false;
                show_place = false;
            }
            5 => show_title = false,
            6 => {
                let over =
                    (measure(&left) + measure(&tabs) + measure(&right) + 6).saturating_sub(width);
                status_room = status_room.saturating_sub(over).max(12);
            }
            7 => show_status_label = false,
            8 if execution != "Full Access" => show_mode_label = false,
            _ => {}
        }
        (left, right) = build(
            show_word,
            show_place,
            show_title,
            title_room,
            show_cost,
            show_mode_label,
            show_status_label,
            status_room,
        );
    }
    let (left_width, right_width, tabs_width) = (measure(&left), measure(&right), measure(&tabs));
    let start = (left_width + GAP.len())
        .min(width.saturating_sub(tabs_width + right_width))
        .max(left_width);
    let mut spans = left;
    spans.push(seg(
        " ".repeat(start.saturating_sub(left_width)),
        bar(TEXT, false),
        None,
    ));
    spans.extend(tabs);
    let used = start + tabs_width;
    spans.push(seg(
        " ".repeat(width.saturating_sub(used + right_width)),
        bar(TEXT, false),
        None,
    ));
    spans.extend(right);
    let mut spots = Vec::new();
    let pad = bar_rows(height) - 2;
    let cells = lay(spans, 0, pad, &mut spots);
    let background = inner_padding(height);
    let mut rule = Vec::new();
    if let Some(cols) = active.filter(|cols| start + cols.end <= width) {
        rule.push((
            style(TEXT, background, false),
            " ".repeat(start + cols.start),
        ));
        let running =
            status.spinner.is_some() && app.settings.animations() && !app.transcript.still;
        let head = tick % (cols.len() + 2);
        for offset in 0..cols.len() {
            let ink = match (running, head.checked_sub(offset)) {
                (true, Some(0)) => TEXT,
                (true, Some(1)) => INFO,
                _ => chrome::ACTIVE,
            };
            rule.push((style(ink, background, false), "▔".into()));
        }
    }
    let mut lines = Vec::with_capacity(bar_rows(height) + usize::from(strip));
    if pad > 0 {
        lines.push(chrome::line(Vec::new(), width, CHROME));
    }
    let mut header = chrome::line(cells, width, CHROME);
    if width >= 2 {
        header.mark = Some(crate::image_view::brand_mark());
    }
    lines.push(header);
    lines.push(chrome::line(rule, width, background));
    if tabbed && app.sheets.view != View::Board && (8..56).contains(&width) {
        let row = lines.len() - 1;
        let col = width - 8;
        lines[row] = overlay(
            &lines[row],
            width,
            col,
            if app.rail.menu.is_some() {
                "Panels ▴"
            } else {
                "Panels ▾"
            },
            style(INFO, background, true),
        );
        spots.push(Hotspot {
            row,
            cols: col..width,
            intent: Intent::Panel(crate::rail::Panel::Menu),
        });
    }
    if strip {
        let bg = chrome::BAND;
        let dimensions = format!("{width}×{height}  ");
        let room = width.saturating_sub(2 + terminal::cell_width(&dimensions));
        let label = terminal::trim_cells("  Session: ", room);
        let rest = room.saturating_sub(terminal::cell_width(&label));
        let name = terminal::trim_cells(title.as_deref().unwrap_or_default(), rest * 2 / 3);
        let location = terminal::trim_cells(
            &format!("   {place}"),
            rest.saturating_sub(terminal::cell_width(&name)),
        );
        let mut context = vec![
            seg(label, style(LABEL, bg, false), None),
            seg(name, style(TEXT, bg, true), switcher.clone()),
            seg(location, style(INFO, bg, false), switcher),
        ];
        if width >= measure(&context) + terminal::cell_width(&dimensions) {
            context.push(seg(
                " ".repeat(width - measure(&context) - terminal::cell_width(&dimensions)),
                style(TEXT, bg, false),
                None,
            ));
            context.push(seg(dimensions, style(LABEL, bg, false), None));
        }
        lines.push(chrome::line(
            lay(context, 0, lines.len(), &mut spots),
            width,
            bg,
        ));
    }
    (lines, spots)
}

/// The second header row of a management page: the pages beside the conversation on the left
/// with their running counts, context, usage and the command list on the right.
fn nav(app: &App, width: usize, row: usize, name: &str, background: Color) -> (Line, Vec<Hotspot>) {
    let link = |label: String, current: bool, intent: Intent| {
        seg(
            label,
            style(if current { SUCCESS } else { SUBDUED }, background, current),
            Some(intent),
        )
    };
    let gap = || seg(GAP, style(TEXT, background, false), None);
    let counted = |word: &str, count: usize| match count {
        0 => word.to_owned(),
        count => format!("{word} {count}"),
    };
    let shells = app
        .shells
        .iter()
        .filter(|shell| shell.status() == "running")
        .count();
    let mut left = vec![
        seg(" ", style(TEXT, background, false), None),
        link(
            "Projects".into(),
            name == "Projects",
            Intent::Run(Command::Projects),
        ),
        gap(),
        link("Team".into(), name == "Team", Intent::Run(Command::Swarm)),
        gap(),
        link(
            counted("Subagents", app.subagents),
            name == "Subagents",
            Intent::Tasks(1),
        ),
        gap(),
        link(
            match app.shell_coverage {
                crate::shell::Coverage::History | crate::shell::Coverage::Complete
                    if shells == 0 =>
                {
                    "Shells".to_owned()
                }
                _ if !crate::composer::shell_count_reported(app) => "Shells".to_owned(),
                _ => format!("Shells {}", crate::composer::running_label(app)),
            },
            name == "Shells",
            Intent::Tasks(2),
        ),
    ];
    let mut right = Vec::new();
    if app.id.is_some()
        && let Some((percent, prefix)) = crate::rail::context_percent(app)
    {
        right.push(link(
            format!("Context {prefix}{}%", percent.round()),
            name == "Context",
            Intent::Run(Command::Context),
        ));
        right.push(gap());
    }
    if let Some(intent) = usage_intent(app) {
        right.push(link("Usage".into(), name == "Usage", intent));
        right.push(gap());
    }
    right.push(link(
        "Commands".into(),
        false,
        Intent::Run(Command::Commands),
    ));
    right.push(seg(" ", style(TEXT, background, false), None));
    if measure(&left) + measure(&right) > width {
        right.clear();
    }
    let filler = width.saturating_sub(measure(&left) + measure(&right));
    left.push(seg(
        " ".repeat(filler),
        style(TEXT, background, false),
        None,
    ));
    left.extend(right);
    let mut spots = Vec::new();
    let cells = lay(left, 0, row, &mut spots);
    (chrome::line(cells, width, background), spots)
}

/// The page behind a management sheet: the top bar naming the page with the view tabs, the
/// page links, and the status footer.
pub(crate) fn page(app: &App, (width, height): (usize, usize), name: &str, tick: usize) -> Frame {
    let (mut lines, mut spots) = top_bar(app, (width, height), tick, Some(name));
    if width >= 60 && height >= 20 {
        let row = bar_rows(height) - 1;
        let (line, links) = nav(app, width, row, name, inner_padding(height));
        lines[row] = line;
        spots.extend(links);
    }
    *app.page_spots.borrow_mut() = spots;
    let (footer, _) = footer(app, (width, height), None);
    lines.truncate(height.saturating_sub(footer.len()));
    lines.resize_with(height.saturating_sub(footer.len()), || chrome::empty(width));
    lines.extend(footer);
    lines.truncate(height);
    Frame {
        width,
        lines,
        cursor: None,
    }
}

/// The size a full-frame management page draws its body at: the rows between the page chrome
/// above and below it, plus the leading rows the page hides because the top bar already names
/// the page.
pub(crate) fn page_body(size: (usize, usize), skip: usize) -> (usize, usize) {
    let (top, bottom, skip) = page_rows(size, skip);
    (size.0, size.1.saturating_sub(top + bottom) + skip)
}

/// The body row under a page row, or None on the page chrome.
pub(crate) fn page_row(row: usize, size: (usize, usize), skip: usize) -> Option<usize> {
    let (top, bottom, skip) = page_rows(size, skip);
    (top..size.1.saturating_sub(bottom))
        .contains(&row)
        .then(|| row - top + skip)
}

/// A full-frame management page: the page-mode top bar, the desk row, the body drawn at
/// [`page_body`] without its hidden leading rows, the padding row and the status footer.
pub(crate) fn page_frame(
    app: &App,
    size: (usize, usize),
    name: &str,
    tick: usize,
    body: Frame,
    skip: usize,
) -> Frame {
    let (top, bottom, skip) = page_rows(size, skip);
    let mut frame = page(app, size, name, tick);
    let rows = size.1.saturating_sub(top + bottom);
    for (at, line) in body.lines.into_iter().skip(skip).take(rows).enumerate() {
        frame.lines[top + at] = line;
    }
    if app.id.is_some() && rows > 0 && size.0 >= 60 && size.1 >= 20 {
        const BACK: &str = "← Focus";
        let col = size.0.saturating_sub(terminal::cell_width(BACK) + 3);
        let clear = terminal::cells(&frame.lines[top], size.0)
            .iter()
            .skip(col.saturating_sub(1))
            .all(|(_, text)| text.trim().is_empty());
        if clear {
            let ink = style(SUBDUED, BACKGROUND, false);
            frame.lines[top] = overlay(&frame.lines[top], size.0, col, BACK, ink);
            app.page_spots.borrow_mut().push(Hotspot {
                row: top,
                cols: col..col + terminal::cell_width(BACK),
                intent: Intent::View(View::Focus),
            });
        }
    }
    frame.cursor = body.cursor.and_then(|(col, row)| {
        let row = usize::from(row);
        (skip..skip + rows)
            .contains(&row)
            .then(|| (col, u16::try_from(row + top - skip).unwrap_or(u16::MAX)))
    });
    frame
}

/// The rows a full-frame page's chrome takes above and below its body, and the body rows it
/// hides under the top bar. A page has the top bar and desk row above the body and the padding
/// row and status footer below it; a terminal too small for that keeps only the top bar, which
/// hides at most the body's blank first row.
fn page_rows(size: (usize, usize), skip: usize) -> (usize, usize, usize) {
    if size.0 < 60 || size.1 < 20 {
        (1, 0, skip.min(1))
    } else {
        (bar_rows(size.1), bar_rows(size.1), skip)
    }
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
        .map_or_else(String::new, |next| format!(" → {next}"));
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
fn status_keys(app: &App) -> Vec<Vec<Seg>> {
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
    if let Some(key) = key_label(app, "command_list") {
        let intent = keys(app, "command_list");
        items.push(vec![
            seg(key, ink(TEXT, true), intent.clone()),
            seg(" commands", ink(LABEL, false), intent),
        ]);
    }
    items.push(vec![
        seg("F1", ink(TEXT, true), Some(Intent::KeysPane)),
        seg(" keys", ink(LABEL, false), Some(Intent::KeysPane)),
    ]);
    if let Some(label) = app.updates.label() {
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
    let menu = app.message_menu.is_some() && app.notice.starts_with(crate::message_menu::NOTICE);
    let mut left: Vec<Vec<Seg>> = if menu {
        vec![vec![seg(
            terminal::trim_cells(&terminal::safe(&app.notice), width.saturating_sub(2)),
            ink(INFO),
            None,
        )]]
    } else {
        let mut items = Vec::new();
        if let Some((label, intent)) = back {
            items.push(vec![seg(label, ink(INFO), intent)]);
        }
        items.extend(status_items(app));
        items
    };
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
    if let Some((label, fg)) = crate::interaction::footer(app) {
        left.insert(
            0,
            vec![seg(
                terminal::trim_cells(&label, (width / 2).max(16)),
                ink(fg),
                Some(Intent::Run(Command::Interaction)),
            )],
        );
    }
    if app.repair_notice.is_some() {
        left.insert(0, vec![seg(REPAIR_MARK, ink(WARNING), None)]);
    }
    let mut right = status_keys(app);
    let span = |items: &[Vec<Seg>], gap: usize| {
        items.iter().map(|item| measure(item)).sum::<usize>() + items.len().saturating_sub(1) * gap
    };
    let total = |left: &[Vec<Seg>], right: &[Vec<Seg>], gap: usize| {
        2 + span(left, gap)
            + span(right, gap)
            + usize::from(!left.is_empty() && !right.is_empty()) * gap
    };
    let full_access = chrome::execution_mode(app.approval()) == "full_access";
    let idle = |item: &Vec<Seg>| {
        item.first().is_some_and(|seg| {
            matches!(
                seg.text.as_str(),
                "Goal off" | "Goal ?" | "defer off" | "Approval: Always Ask" | "Approval: ?"
            ) || (!full_access && seg.intent == Some(Intent::Run(Command::Sandbox)))
        })
    };
    let mandatory_safety = |item: &Vec<Seg>| {
        item.first().is_some_and(|seg| {
            seg.text == REPAIR_MARK
                || (full_access && seg.intent == Some(Intent::Run(Command::Sandbox)))
                || (seg.intent == Some(Intent::Run(Command::Approval)) && !idle(item))
                || matches!(
                    seg.intent,
                    Some(Intent::Run(
                        Command::Meetings | Command::Voice | Command::Interaction
                    ))
                )
        })
    };
    let is_update = |item: &Vec<Seg>| {
        item.first()
            .is_some_and(|seg| seg.intent == Some(Intent::Run(Command::Update)))
    };
    let mut gap = GAP.len();
    if width >= 140 && !menu && total(&left, &right, gap) > width {
        gap = 1;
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
            && !menu
            && let Some(at) = left.iter().rposition(idle)
        {
            left.remove(at);
            continue;
        }
        if !menu
            && width < 100
            && let Some(at) = right.iter().position(|item| {
                item.first()
                    .is_some_and(|seg| seg.intent == Some(Intent::ToggleGraphics))
            })
        {
            right.remove(at);
            continue;
        }
        if !menu && gap > 1 && left.len() + right.len() > 1 {
            gap = 1;
            continue;
        }
        if !menu && compact_model(&mut left, over) {
            continue;
        }
        if !menu
            && let Some(at) = right
                .iter()
                .position(|item| item.get(1).is_some_and(|seg| seg.text == " usage"))
        {
            right.remove(at);
            continue;
        }
        if left.len() > 1
            && !menu
            && let Some(at) = left.iter().rposition(|item| {
                item.first()
                    .is_some_and(|seg| seg.intent == Some(Intent::Run(Command::Agents)))
            })
        {
            left.remove(at);
            continue;
        }
        if left.len() > 1
            && !menu
            && let Some(at) = left.iter().rposition(|item| !mandatory_safety(item))
        {
            left.remove(at);
            continue;
        }
        if !menu
            && let Some(at) = right.iter().position(|item| {
                item.first()
                    .is_some_and(|seg| seg.intent == Some(Intent::ToggleGraphics))
            })
        {
            right.remove(at);
            continue;
        }
        if !menu
            && let Some(at) = right.iter().rposition(|item| {
                item.first().is_some_and(|seg| {
                    seg.text.starts_with("cache ") || seg.text.starts_with("ctx ")
                })
            })
        {
            right.remove(at);
            continue;
        }
        if !menu && !left.is_empty() && matches!(right.as_slice(), [item] if is_update(item)) {
            left.pop();
            continue;
        }
        if !menu
            && let Some(at) = right.iter().position(|item| {
                !is_update(item)
                    && !item
                        .first()
                        .is_some_and(|seg| seg.intent == Some(Intent::KeysPane))
            })
        {
            right.remove(at);
            continue;
        }
        if !menu
            && let Some(at) = right.iter().position(|item| {
                item.first()
                    .is_some_and(|seg| seg.intent == Some(Intent::KeysPane))
            })
        {
            right.remove(at);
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
    if width >= 120 && !menu {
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
        chrome::line(Vec::new(), width, inner_padding(height)),
        chrome::line(cells, width, CHROME),
    ];
    lines.resize_with(bar_rows(height), || chrome::line(Vec::new(), width, CHROME));
    (lines, spots)
}

/// The send affordance on the composer's last text row: dim `enter send` (or `steer` while the
/// Session runs), cobalt text once there is a draft. Never a filled chip.
fn send_label(app: &App) -> Vec<Seg> {
    let key = key_label(app, "input_submit").unwrap_or_else(|| "enter".into());
    let empty = app.draft.text().trim().is_empty();
    let label = if app.transcript.running && !empty {
        "steer"
    } else {
        "send"
    };
    vec![seg(
        format!("{key} {label}"),
        style(if empty { LABEL } else { INFO }, RAISED, !empty),
        Some(Intent::Send),
    )]
}

fn stop_label(app: &App) -> Option<Vec<Seg>> {
    (app.transcript.running && app.draft.text().trim().is_empty()).then(|| {
        let key = key_label(app, "session_interrupt").unwrap_or_else(|| "Esc".into());
        vec![seg(
            format!("{key} stop"),
            style(ERROR, RAISED, true),
            Some(Intent::Run(Command::Interrupt)),
        )]
    })
}

/// A row of the raised card: desk margins, the accent bar in column 1 and the raised fill.
fn raised(line: &Line, width: usize, accent: Color) -> Line {
    let mut cells = terminal::cells(line, width);
    cells.resize(width, (style(TEXT, BACKGROUND, false), " ".into()));
    for (index, (cell, text)) in cells.iter_mut().enumerate() {
        if index == 0 || index + 1 == width {
            *cell = style(TEXT, BACKGROUND, false);
            *text = " ".into();
        } else if index == 1 {
            *cell = style(accent, RAISED, false);
            *text = "▌".into();
        } else if matches!(cell.background_color, None | Some(BACKGROUND) | Some(PANEL)) {
            cell.background_color = Some(RAISED);
        }
    }
    Line {
        text: cells
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<String>(),
        spans: cells,
        ..line.clone()
    }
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

/// A card cap row in the card colour over the desk, spanning the card's columns `1..width - 1`.
pub(crate) fn cap(width: usize, card: Color, below: bool) -> Line {
    chrome::line(
        vec![
            (style(TEXT, BACKGROUND, false), " ".into()),
            (
                style(card, BACKGROUND, false),
                edge(width.saturating_sub(2), below),
            ),
        ],
        width,
        BACKGROUND,
    )
}

/// The composer: a raised card with half-block caps, a cobalt accent bar while it has the keys,
/// a padding row (it carries landing notices), the text rows, the send row with only the dim
/// send affordance at its right, and a padding row: `body.len() + 4` rows, where `body[0]` is
/// the padding row. Text only: no chips. Hotspot rows are relative to the card's top row.
pub(crate) fn composer(
    app: &App,
    width: usize,
    body: Vec<Line>,
    focused: bool,
    send: bool,
    compact: bool,
) -> (Vec<Line>, Vec<Hotspot>) {
    let accent = if focused { chrome::ACTIVE } else { SEPARATOR };
    let landing = app.id.is_none();
    let notice = if landing && let Some((label, error)) = &app.clipboard_notice {
        Some((terminal::safe(label), if *error { ERROR } else { LABEL }))
    } else if landing && let Some(name) = crate::drafting::home_copy_name(app) {
        Some((format!("New copy: {name}"), INFO))
    } else {
        None
    };
    let mut lines = vec![cap(width, RAISED, false)];
    for (index, line) in body.iter().enumerate() {
        let mut row = raised(line, width, accent);
        if index == 0
            && let Some((note, ink)) = &notice
        {
            let note = terminal::trim_cells(note, width.saturating_sub(2 * TEXT_COLUMN));
            let at = width.saturating_sub(TEXT_COLUMN + terminal::cell_width(&note));
            row = overlay(&row, width, at, &note, style(*ink, RAISED, false));
        }
        lines.push(row);
    }
    let mut spots = Vec::new();
    let row = lines.len();
    let fill = style(TEXT, RAISED, false);
    let stop = stop_label(app);
    let right = if send {
        stop.unwrap_or_else(|| send_label(app))
    } else {
        let write = key_label(app, "board_compose")
            .map(|key| seg(format!("{key} to write"), style(LABEL, RAISED, false), None));
        let mut right = stop.unwrap_or_default();
        if !right.is_empty() && write.is_some() {
            right.push(seg("  ", fill, None));
        }
        right.extend(write);
        right
    };
    let available = width.saturating_sub(TEXT_COLUMN + 1 + measure(&right));
    let mut segs = Vec::new();
    if let Some(label) = crate::meeting::chat_label(app) {
        segs.push(seg(
            terminal::trim_cells(&format!("  {label}"), available),
            style(INFO, RAISED, true),
            Some(Intent::Run(Command::Meetings)),
        ));
    }
    let controls = [
        ("model", Command::Models),
        ("sessions", Command::Sessions),
        (
            "meeting",
            Command::Tool(crate::tool_page::Kind::MeetingMenu),
        ),
        ("voice", Command::Tool(crate::tool_page::Kind::VoiceMenu)),
        ("attach", Command::Tool(crate::tool_page::Kind::Attach)),
        ("more", Command::Tool(crate::tool_page::Kind::More)),
    ]
    .into_iter()
    .flat_map(|(label, command)| {
        [
            seg("  ", fill, None),
            seg(
                label,
                style(LABEL, RAISED, false),
                Some(Intent::Run(command)),
            ),
        ]
    })
    .collect::<Vec<_>>();
    if measure(&segs) + measure(&controls) < available {
        segs.extend(controls);
    }
    segs.push(seg(
        " ".repeat(available.saturating_sub(measure(&segs))),
        fill,
        None,
    ));
    segs.extend(right);
    let cells = lay(segs, 2, row, &mut spots);
    let mut line = vec![
        (style(TEXT, BACKGROUND, false), " ".into()),
        (style(accent, RAISED, false), "▌".into()),
    ];
    line.extend(cells);
    lines.push(raised(
        &chrome::line(line, width, BACKGROUND),
        width,
        accent,
    ));
    if !compact {
        lines.push(raised(&chrome::empty(width), width, accent));
    }
    lines.push(cap(width, RAISED, true));
    (lines, spots)
}

/// The column where the card's text starts: the frame, one border cell and two padding cells.
pub(crate) const TEXT_COLUMN: usize = 4;
pub(crate) const MIN_TEXT_ROWS: usize = 3;
/// The card rows besides its text rows: top edge, padding, send row, padding, bottom edge.
pub(crate) const CARD_ROWS: usize = 5;

pub(crate) fn text_width(card: usize) -> usize {
    card.saturating_sub(2 * TEXT_COLUMN).max(1)
}

/// The most text rows the card grows to: about two fifths of the terminal.
pub(crate) fn max_text_rows(height: usize) -> usize {
    (height * 2 / 5)
        .saturating_sub(CARD_ROWS)
        .max(MIN_TEXT_ROWS)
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
    fn narrow_header_shortens_the_title_before_the_wordmark_and_keeps_tabs_and_mode() {
        let ready = app_with_title("FixtureRenameCheck", true);
        let (lines_80, _) = top_bar(&ready, (80, 24), 0, None);
        let row_80 = lines_80[0].text.as_str();
        assert!(row_80.contains("BOARD"), "{row_80:?}");
        assert!(row_80.contains("FOCUS"), "{row_80:?}");
        assert!(row_80.contains("TIMELINE"), "{row_80:?}");
        assert!(row_80.contains("SANDBOXED"), "{row_80:?}");
        assert!(row_80.starts_with(" YCoding   Fixtu…"), "{row_80:?}");

        let syncing = app_with_title("FixtureRenameCheck", false);
        let (lines_100, _) = top_bar(&syncing, (100, 30), 0, None);
        let row_100 = lines_100[0].text.as_str();
        assert!(row_100.contains("BOARD"), "{row_100:?}");
        assert!(row_100.contains("FOCUS"), "{row_100:?}");
        assert!(row_100.contains("TIMELINE"), "{row_100:?}");
        assert!(row_100.contains("SANDBOXED"), "{row_100:?}");
        assert!(
            !row_100.contains("Synchronizing session…") && !row_100.contains("ready"),
            "{row_100:?}"
        );
    }
}
