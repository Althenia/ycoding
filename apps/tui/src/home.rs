use crate::{
    atelier::{self, Hotspot, Intent},
    chrome::{self, BACKGROUND, ERROR, INFO, LABEL, RAISED, SUBDUED, TEXT, WARNING},
    dialog::{self, PANEL},
    palette::Command,
    projects::Canvas,
    session::{App, Modal},
    terminal::{self, Frame, Ink, Line},
    view,
};

/// The landing block: 96 columns, centred, or shifted left to leave the living canvas room.
const SHEET_MAX: usize = 96;
const SHEET_MIN: usize = 60;
const CARD_ROWS: usize = 4;
const RECENT_ROWS: usize = 5;
const CARD_MIN: usize = 20;
/// The living canvas beside the block: its narrowest width and its gap from the block.
const ART_MIN: usize = 34;
const ART_MAX: usize = 44;
const ART_GAP: usize = 4;
const ART_ROWS: usize = 16;
const SUGGESTIONS: [(&str, &str, &str); 4] = [
    ("◇", "Explain this repo", "map the layout"),
    ("◎", "Fix failing tests", "run, read, patch"),
    ("±", "Review my diff", "findings, fixes"),
    ("⌕", "Find a regression", "bisect with tests"),
];
const WORDMARK: [&str; 10] = [
    "##..##  .#####  ......  ....##  ##  ......  ......",
    "##..##  ##....  ......  ....##  ..  ......  ......",
    ".####.  ##....  .####.  .#####  ##  #####.  .#####",
    "..##..  ##....  ##..##  ##..##  ##  ##..##  ##..##",
    "..##..  ##....  ##..##  ##..##  ##  ##..##  ##..##",
    "..##..  ##....  ##..##  ##..##  ##  ##..##  ##..##",
    "..##..  ##....  ##..##  ##..##  ##  ##..##  .#####",
    "..##..  .#####  .####.  .#####  ##  ##..##  ....##",
    "......  ......  ......  ......  ..  ......  ....##",
    "......  ......  ......  ......  ..  ......  #####.",
];
const WORDMARK_ROWS: usize = 5;

/// The wordmark's half-block rows: each cell joins an upper and a lower pixel into `▀`, `▄`,
/// `█` or a space.
pub(crate) fn wordmark() -> Vec<String> {
    WORDMARK
        .chunks(2)
        .map(|pair| {
            pair[0]
                .chars()
                .zip(pair[1].chars())
                .map(|cell| match cell {
                    ('#', '#') => '█',
                    ('#', _) => '▀',
                    (_, '#') => '▄',
                    _ => ' ',
                })
                .collect()
        })
        .collect()
}

pub(crate) struct Geometry {
    pub left: usize,
    pub width: usize,
    pub sheet_top: usize,
    pub draft: Vec<String>,
    pub caret: (usize, usize),
    pub viewport: usize,
    text_rows: usize,
    pub zone: Option<(usize, usize)>,
    /// The living canvas beside the block: left column, top row, width and height.
    pub side: Option<(usize, usize, usize, usize)>,
    mark: Option<usize>,
    title: Option<usize>,
    picker: Option<usize>,
    chips: Option<usize>,
    cards: Option<usize>,
    end: usize,
    tray: Vec<Line>,
}

impl Geometry {
    pub(crate) fn text_left(&self) -> usize {
        self.left + atelier::TEXT_COLUMN
    }

    pub(crate) fn text_width(&self) -> usize {
        atelier::text_width(self.width)
    }
}

pub(crate) struct Item {
    pub intent: Intent,
}

/// A filled landing card: a half-block cap row in the card colour above and below its content
/// rows, and a cobalt `▌` edge while the keyboard is on it.
struct Card {
    x: usize,
    row: usize,
    rows: usize,
    width: usize,
    fill: crate::style::Color,
    on: bool,
}

impl Card {
    fn fits(&self, end: usize) -> bool {
        self.x + self.width <= end
    }

    fn paint(&self, canvas: &mut Canvas) {
        let end = self.x + self.width;
        canvas.text(
            self.x,
            self.row,
            end,
            &atelier::edge(self.width, false),
            self.fill,
            false,
        );
        for offset in 1..self.rows - 1 {
            canvas.band(self.x, self.row + offset, self.width, self.fill);
            canvas.text(
                self.x,
                self.row + offset,
                end,
                &" ".repeat(self.width),
                TEXT,
                false,
            );
            if self.on {
                canvas.text(self.x, self.row + offset, end, "▌", INFO, false);
            }
        }
        canvas.text(
            self.x,
            self.row + self.rows - 1,
            end,
            &atelier::edge(self.width, true),
            self.fill,
            false,
        );
    }

    fn spots(&self, spots: &mut Vec<Hotspot>, intent: Intent) {
        for offset in 0..self.rows {
            spots.push(Hotspot {
                row: self.row + offset + 1,
                cols: self.x..self.x + self.width,
                intent: intent.clone(),
            });
        }
    }
}

pub(crate) struct Recent {
    pub id: String,
    pub title: String,
    pub place: String,
    pub when: String,
    pub state: &'static str,
}

pub(crate) fn cards(app: &App) -> Vec<Recent> {
    let now = app.presentation_time();
    let mut roots = crate::switcher::known_roots(app)
        .into_iter()
        .filter(|session| session["time"]["archived"].is_null())
        .collect::<Vec<_>>();
    roots.sort_by_key(|session| std::cmp::Reverse(session["time"]["updated"].as_u64()));
    roots
        .into_iter()
        .take(3)
        .filter_map(|session| {
            let id = crate::wire::field(&session, "id")?.to_owned();
            let directory = crate::wire::field(&session["location"], "directory").unwrap_or("");
            let place = std::path::Path::new(directory)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            Some(Recent {
                state: crate::switcher::state(app, &id),
                title: terminal::safe(
                    crate::wire::field(&session, "title").unwrap_or("Untitled Session"),
                ),
                place: terminal::safe(&place),
                when: session["time"]["updated"]
                    .as_u64()
                    .map(|updated| crate::switcher::relative(updated, now.max(updated)))
                    .unwrap_or_default(),
                id,
            })
        })
        .collect()
}

/// A Session title set over at most two rows of `room` cells, broken between words, with `…` when
/// it runs longer.
fn title_rows(title: &str, room: usize) -> Vec<String> {
    let mut first = String::new();
    let mut words = title.split_whitespace().peekable();
    while let Some(word) = words.peek() {
        let next = if first.is_empty() {
            (*word).to_owned()
        } else {
            format!("{first} {word}")
        };
        if terminal::cell_width(&next) > room {
            break;
        }
        first = next;
        words.next();
    }
    if first.is_empty() {
        return vec![terminal::trim_cells(title, room)];
    }
    let rest = words.collect::<Vec<_>>().join(" ");
    if rest.is_empty() {
        return vec![first];
    }
    vec![first, terminal::trim_cells(&rest, room)]
}

pub(crate) fn items(app: &App) -> Vec<Item> {
    SUGGESTIONS
        .iter()
        .map(|(_, text, _)| Item {
            intent: Intent::Prefill((*text).into()),
        })
        .chain(cards(app).into_iter().map(|card| Item {
            intent: Intent::Switch(card.id),
        }))
        .collect()
}

pub(crate) fn geometry(app: &App, (width, height): (usize, usize)) -> Geometry {
    let sheet = if width < SHEET_MIN + 8 {
        width.max(1)
    } else {
        width.saturating_sub(4).min(SHEET_MAX)
    };
    let beside = crate::intro::eligible(app, (width, height))
        && width >= sheet + ART_GAP + ART_MIN + 4
        && height >= ART_ROWS + 8;
    let centred = width.saturating_sub(sheet) / 2;
    let left = if beside {
        centred.min(width - sheet - ART_GAP - ART_MIN - 2).max(2)
    } else {
        centred
    };
    let bars = atelier::bar_rows(height);
    let avail = height.saturating_sub(2 * bars);
    let tray = if height >= 20
        && app.slash.is_none()
        && matches!(app.modal, Modal::None)
        && !crate::actions::engaged(app)
    {
        crate::image_view::tray(app, sheet)
    } else {
        Vec::new()
    };
    let has_cards = !cards(app).is_empty();
    let mut show = [
        true,
        true,
        has_cards,
        sheet >= terminal::cell_width(&wordmark()[0]) + 2,
    ];
    let fixed = |show: &[bool; 4]| {
        tray.len()
            + usize::from(show[0]) * 3
            + usize::from(show[1]) * (1 + CARD_ROWS)
            + usize::from(show[2]) * (2 + RECENT_ROWS)
            + usize::from(show[3]) * (WORDMARK_ROWS + 1)
    };
    let total = |show: &[bool; 4]| fixed(show) + atelier::CARD_ROWS + atelier::MIN_TEXT_ROWS;
    for drop in [3, 2, 1, 0] {
        if total(&show) <= avail {
            break;
        }
        show[drop] = false;
    }
    let room = |show: &[bool; 4]| {
        fixed(show) + atelier::CARD_ROWS + atelier::MIN_TEXT_ROWS + crate::intro::ZONE_MIN <= avail
    };
    if !beside && show[3] && crate::intro::eligible(app, (width, height)) && !room(&show) {
        let plain = [show[0], show[1], show[2], false];
        show[3] = !room(&plain);
    }
    let viewport = avail
        .saturating_sub(fixed(&show) + atelier::CARD_ROWS)
        .clamp(1, atelier::max_text_rows(height));
    let (draft, caret) = app.draft.view(atelier::text_width(sheet), viewport);
    let text_rows = draft.len().max(atelier::MIN_TEXT_ROWS.min(viewport));
    let rows = fixed(&show) + atelier::CARD_ROWS + text_rows;
    let zone = (!beside)
        .then(|| crate::intro::zone(app, (width, height), avail.saturating_sub(rows)))
        .flatten();
    let lift = zone.unwrap_or(0);
    let top = bars + avail.saturating_sub(rows + lift) / 2 + lift;
    let mut at = top;
    let mark = show[3].then_some(at);
    at += usize::from(show[3]) * (WORDMARK_ROWS + 1);
    let title = show[0].then_some(at);
    let picker = show[0].then_some(at + 1);
    at += usize::from(show[0]) * 3;
    let sheet_top = at + tray.len();
    at = sheet_top + atelier::CARD_ROWS + text_rows;
    let chips = show[1].then_some(at + 1);
    at += usize::from(show[1]) * (1 + CARD_ROWS);
    let cards = show[2].then_some(at + 2);
    at += usize::from(show[2]) * (2 + RECENT_ROWS);
    let end = at;
    let side = beside.then(|| {
        let x = left + sheet + ART_GAP;
        let w = width.saturating_sub(x + 2).min(ART_MAX);
        let rows = (end - top).max(ART_ROWS);
        (x, (top + end).saturating_sub(rows) / 2, w, rows)
    });
    Geometry {
        end,
        left,
        width: sheet,
        sheet_top,
        draft,
        caret,
        viewport,
        text_rows,
        zone: zone.map(|rows| (top - rows, rows)),
        side,
        mark,
        title,
        picker,
        chips,
        cards,
        tray,
    }
}

fn pad(line: &Line, left: usize, inner: usize, total: usize) -> Line {
    let cells = terminal::cells(line, inner);
    let mut padded: Vec<(crate::style::ContentStyle, String)> = (0..left)
        .map(|_| (dialog::style(TEXT, BACKGROUND, false), " ".into()))
        .collect();
    padded.extend(cells);
    let mut padded = chrome::line(padded, total, BACKGROUND);
    padded.images = line
        .images
        .iter()
        .cloned()
        .map(|mut slice| {
            slice.col += left as u16;
            slice
        })
        .collect();
    padded
}

fn draft_rows(app: &App, geometry: &Geometry) -> Vec<Line> {
    let sheet = geometry.width;
    let text_width = geometry.text_width();
    let column = atelier::TEXT_COLUMN;
    let mut rows = vec![chrome::empty(sheet)];
    if app.draft.text().is_empty() {
        rows.push(chrome::body(
            "Message YCoding…",
            chrome::PLACEHOLDER,
            column,
            sheet,
        ));
    }
    for (index, text) in geometry
        .draft
        .iter()
        .enumerate()
        .filter(|_| !app.draft.text().is_empty())
    {
        let mut line = chrome::body(text, chrome::DRAFT, column, sheet);
        view::highlight_clipboard(
            &mut line,
            app.draft
                .clipboard_columns(index, text_width, geometry.viewport),
            column,
            sheet,
        );
        terminal::highlight_skills(
            &mut line,
            app.draft
                .skill_columns(index, text_width, geometry.viewport, &app.skill_catalog),
            column,
            sheet,
        );
        view::highlight_draft_selection(
            &mut line,
            app.draft
                .selected_columns(index, text_width, geometry.viewport),
            text,
            column,
            sheet,
        );
        rows.push(line);
    }
    rows.resize_with(1 + geometry.text_rows, || chrome::empty(sheet));
    rows
}

/// The workspace line under the greeting: the directory with the home folder as `~`.
fn place(app: &App) -> String {
    let directory = terminal::safe(&app.location.directory);
    let home = std::env::var("HOME").unwrap_or_default();
    match directory.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => directory,
    }
}

pub(crate) fn frame(
    app: &App,
    size: (usize, usize),
    entries: &[crate::slash::Entry],
) -> (Frame, Vec<Hotspot>) {
    let (width, height) = size;
    let geometry = geometry(app, size);
    let (bar, mut spots) = atelier::top_bar(app, size, 0, None);
    let bars = atelier::bar_rows(height);
    let hero = (height - bars - 1).max(1);
    let mut canvas = Canvas::filled((width, hero), BACKGROUND);
    crate::sheet_view::desk(&mut canvas, width, hero);
    let moving = crate::intro::moving(app, size);
    if let Some((row, rows)) = geometry.zone {
        let scene = (width * 7 / 10).clamp(60, 140).min(width);
        crate::intro::draw(
            &mut canvas,
            app,
            ((width - scene) / 2, row - 1),
            (scene, rows - 1),
            moving,
        );
    }
    if let Some((x, row, art, rows)) = geometry.side {
        crate::intro::draw(
            &mut canvas,
            app,
            (x, row.saturating_sub(1)),
            (art, rows),
            moving,
        );
    }
    let left = geometry.left + 1;
    let inner = geometry.width.saturating_sub(2);
    let focused = app.home_focus;
    let sheet_row = |row: usize| row.saturating_sub(1);
    let column = left.saturating_sub(1)..(left + inner + 1).min(width);
    let first = [geometry.mark, geometry.title, Some(geometry.sheet_top)]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(geometry.sheet_top);
    for row in sheet_row(first)..geometry.end.min(hero) {
        canvas.text(
            column.start,
            row,
            width,
            &" ".repeat(column.len()),
            TEXT,
            false,
        );
    }
    if let Some(row) = geometry.mark {
        let row = sheet_row(row);
        let rows = wordmark();
        let cells = terminal::cell_width(&rows[0]);
        let from = crate::ink::token(app, ERROR);
        let to = crate::ink::token(
            app,
            if crate::ink::light(app) {
                INFO
            } else {
                WARNING
            },
        );
        let inks = crate::ink::gradient(from, to, cells);
        for (offset, text) in rows.iter().enumerate() {
            for (column, glyph) in text.chars().enumerate().filter(|(_, glyph)| *glyph != ' ') {
                canvas.text(
                    left + column,
                    row + offset,
                    width,
                    &glyph.to_string(),
                    inks[column],
                    false,
                );
            }
        }
    }
    if let Some(row) = geometry.title {
        let row = sheet_row(row);
        let at = canvas.text(
            left,
            row,
            width,
            crate::intro::greeting(app.local_hour()),
            TEXT,
            true,
        );
        canvas.text(at, row, width, " What shall we build?", SUBDUED, false);
    }
    if let Some(row) = geometry.picker {
        let row = sheet_row(row);
        let place = terminal::trim_cells(&format!("▸ {} ▾", place(app)), inner);
        let cells = terminal::cell_width(&place);
        canvas.text(left, row, width, &place, INFO, false);
        spots.push(Hotspot {
            row: row + 1,
            cols: left..left + cells,
            intent: Intent::Run(Command::Workspaces),
        });
    }
    let all = items(app);
    let shelf = |count: usize| {
        let gap = 2;
        let count = count.min((inner + gap) / (CARD_MIN + gap)).max(1);
        (count, inner.saturating_sub(gap * (count - 1)) / count + gap)
    };
    if let Some(row) = geometry.chips {
        let row = sheet_row(row);
        let (count, step) = shelf(SUGGESTIONS.len());
        for (index, ((icon, title, hint), item)) in
            SUGGESTIONS.iter().zip(&all).take(count).enumerate()
        {
            let x = left + index * step;
            let on = focused == Some(index);
            let card = Card {
                x,
                row,
                rows: CARD_ROWS,
                width: step - 2,
                fill: RAISED,
                on,
            };
            if !card.fits(left + inner + 1) {
                break;
            }
            card.paint(&mut canvas);
            let room = card.width.saturating_sub(5);
            canvas.text(x + 2, row + 1, x + card.width, icon, INFO, true);
            canvas.text(
                x + 4,
                row + 1,
                x + card.width,
                &terminal::trim_cells(title, room),
                TEXT,
                true,
            );
            canvas.text(
                x + 4,
                row + 2,
                x + card.width,
                &terminal::trim_cells(hint, room),
                LABEL,
                false,
            );
            card.spots(&mut spots, item.intent.clone());
        }
    }
    if let Some(row) = geometry.cards {
        let row = sheet_row(row);
        canvas.text(
            left,
            row - 1,
            width,
            &chrome::small_caps("Recent"),
            LABEL,
            false,
        );
        let list = cards(app);
        let (count, step) = shelf(list.len().max(3));
        for (index, session) in list.iter().take(count).enumerate() {
            let x = left + index * step;
            let card = Card {
                x,
                row,
                rows: RECENT_ROWS,
                width: step - 2,
                fill: PANEL,
                on: focused == Some(SUGGESTIONS.len() + index),
            };
            if !card.fits(left + inner + 1) {
                break;
            }
            card.paint(&mut canvas);
            let (dot, ink) = match session.state {
                "running" => ("●", INFO),
                "waiting" => ("◆", WARNING),
                _ => ("○", LABEL),
            };
            canvas.text(x + 2, row + 1, x + card.width, dot, ink, true);
            let room = card.width.saturating_sub(6);
            for (offset, text) in title_rows(&session.title, room).iter().enumerate() {
                canvas.text(
                    x + 4,
                    row + 1 + offset,
                    x + card.width - 1,
                    text,
                    TEXT,
                    true,
                );
            }
            let state = if session.state == "idle" {
                ""
            } else {
                session.state
            };
            let meta = [session.place.as_str(), state, session.when.as_str()]
                .into_iter()
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            canvas.text(
                x + 4,
                row + 3,
                x + card.width - 1,
                &terminal::trim_cells(&meta, card.width.saturating_sub(6)),
                LABEL,
                false,
            );
            card.spots(&mut spots, Intent::Switch(session.id.clone()));
        }
    }
    if app.slash.is_none() && matches!(app.modal, Modal::None) && !crate::actions::engaged(app) {
        for (offset, text) in
            view::frontend_slot_lines(app, crate::frontend_extensions::Slot::HomeBottom).enumerate()
        {
            let row = (geometry.end + 1 + offset).saturating_sub(1);
            if row + 1 < hero {
                canvas.text(left + 1, row, width, &terminal::safe(text), TEXT, false);
            }
        }
    }
    let mut lines = vec![bar[0].clone()];
    lines.extend(canvas.frame(None).lines);
    for (offset, tray) in geometry.tray.iter().enumerate() {
        let row = geometry.sheet_top - geometry.tray.len() + offset;
        if let Some(target) = lines.get_mut(row) {
            *target = pad(tray, geometry.left, geometry.width, width);
        }
    }
    let body = draft_rows(app, &geometry);
    let (sheet, sheet_spots) = atelier::composer(app, geometry.width, body, true, true);
    for (offset, line) in sheet.iter().enumerate() {
        if let Some(target) = lines.get_mut(geometry.sheet_top + offset) {
            *target = pad(line, geometry.left, geometry.width, width);
        }
    }
    spots.extend(sheet_spots.into_iter().map(|spot| Hotspot {
        row: spot.row + geometry.sheet_top,
        cols: spot.cols.start + geometry.left..spot.cols.end + geometry.left,
        intent: spot.intent,
    }));
    lines[1..bars].clone_from_slice(&bar[1..bars]);
    lines.resize_with(height - bars, || Line::new("", Ink::Normal));
    let (mut footer, footer_spots) = atelier::footer(app, size, None);
    if app.slash.is_none() && matches!(app.modal, Modal::None) && !crate::actions::engaged(app) {
        view::fill_frontend_app_bottom(app, &mut footer[..1], width);
    }
    spots.extend(
        footer_spots
            .into_iter()
            .map(|spot| spot.shifted(height - bars)),
    );
    lines.extend(footer);
    lines.truncate(height);
    if let Some(selected) = app.slash {
        view::overlay_slash(
            &mut lines,
            app,
            width,
            left..left + inner,
            geometry.sheet_top,
            entries,
            selected,
        );
    }
    view::overlay_completion(
        &mut lines,
        app,
        width,
        left..left + inner,
        geometry.sheet_top,
    );
    let cursor = (
        (geometry.text_left() + geometry.caret.0).min(width - 1) as u16,
        (geometry.sheet_top + 2 + geometry.caret.1).min(height - 1) as u16,
    );
    (
        Frame {
            width,
            lines,
            cursor: Some(cursor),
        },
        spots,
    )
}
