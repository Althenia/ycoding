use crate::{
    atelier::{Hotspot, Intent},
    chrome::{BACKGROUND, ERROR, INFO, SUBDUED, TEXT},
    dialog::style,
    session::App,
    sheet::{Mark, Outcome, View},
    spine,
    style::{Color, ContentStyle},
    terminal::{self, Line},
};
use unicode_segmentation::UnicodeSegmentation;

pub(crate) const MIN_WIDTH: usize = 120;
/// The map's width: a two-digit ordinal, two spaces and the unit's prompt title.
pub(crate) const COLS: usize = 32;
/// The empty columns kept between the transcript and the map on the rows it covers.
const CLEARANCE: usize = 3;
/// The widest the Focus prose wraps: a reading measure inside the full-width sheet.
const PROSE: usize = 140;

/// The folio map floats in the Focus Sheet's top-right corner: one row per resident unit, drawn
/// over the transcript without a panel, frame or reserved column.
pub(crate) fn applies(app: &App, width: usize) -> bool {
    app.id.is_some()
        && app.sheets.view == View::Focus
        && width >= MIN_WIDTH
        && crate::wire::field(&app.transcript.info, "parentID").is_none()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub id: String,
    pub number: usize,
    pub title: String,
    pub outcome: Outcome,
    pub here: bool,
}

pub(crate) fn entries(marks: &[Mark], reading: Option<usize>) -> Vec<Entry> {
    marks
        .iter()
        .enumerate()
        .map(|(at, mark)| Entry {
            id: mark.id.clone(),
            number: mark.number,
            title: mark.title.clone().unwrap_or_default(),
            outcome: mark.outcome,
            here: Some(at) == reading,
        })
        .collect()
}

fn ink(outcome: Outcome) -> Color {
    match outcome {
        Outcome::Done => TEXT,
        Outcome::Running => INFO,
        Outcome::Waiting | Outcome::Failed => ERROR,
        Outcome::Interrupted | Outcome::NoReply => SUBDUED,
    }
}

/// The measure Focus prose wraps to in a transcript `content` columns wide: at most 140 cells,
/// and short of the map's columns, so a paragraph never runs under the floating map.
pub(crate) fn prose(app: &App, content: usize) -> usize {
    let room = if applies(app, content + 5) {
        content.saturating_sub(COLS + CLEARANCE + 2)
    } else {
        content
    };
    room.clamp(1, PROSE)
}

fn blank(cell: &(ContentStyle, String)) -> bool {
    cell.1 == " "
}

/// The row with the cells from `zone` on cleared to the desk for the map. A right-aligned run
/// (row metadata such as `done 20ms`) that reaches into the zone moves left when blank cells make
/// room; a card fill there returns to the desk. None when the map would cover text.
fn clear(line: &Line, width: usize, zone: usize) -> Option<Line> {
    let mut cells = terminal::cells(line, width);
    if let Some(last) = cells.iter().rposition(|cell| !blank(cell))
        && last >= zone
    {
        let mut start = last;
        loop {
            if start > 0 && !blank(&cells[start - 1]) {
                start -= 1;
            } else if start > 1 && !blank(&cells[start - 2]) {
                start -= 2;
            } else {
                break;
            }
        }
        let shift = last + 1 - zone;
        if start < shift + 1
            || cells[start - shift - 1..start]
                .iter()
                .any(|cell| !blank(cell))
        {
            return None;
        }
        for at in start..=last {
            let (ink, text) = cells[at].clone();
            let fill = cells[at - shift].0.background_color;
            cells[at - shift] = (
                ContentStyle {
                    background_color: fill,
                    ..ink
                },
                text,
            );
        }
    }
    for cell in cells.iter_mut().skip(zone) {
        *cell = (style(TEXT, BACKGROUND, false), " ".into());
    }
    let mut spans: Vec<(ContentStyle, String)> = Vec::new();
    for (ink, text) in cells.into_iter().filter(|(_, text)| !text.is_empty()) {
        match spans.last_mut() {
            Some((last, value)) if *last == ink => value.push_str(&text),
            _ => spans.push((ink, text)),
        }
    }
    Some(Line {
        text: spans.iter().map(|(_, text)| text.as_str()).collect(),
        spans,
        ..line.clone()
    })
}

/// Floats the map in the top-right corner of the visible transcript rows, ending 2 columns before
/// the edge, and returns one hotspot per unit row, which opens that unit. The covered rows keep 3
/// empty columns before the map; when the top rows cannot make that room the map moves down to
/// the first rows that can, and it is not drawn when none can. `first_row` is the frame row of
/// `lines[0]`.
pub(crate) fn paint(
    lines: &mut [Line],
    width: usize,
    first_row: usize,
    entries: &[Entry],
) -> Vec<Hotspot> {
    let rows = lines.len();
    let shown = entries.len().min(rows);
    let here = entries.iter().position(|entry| entry.here).unwrap_or(0);
    let start = here
        .saturating_sub(rows / 2)
        .min(entries.len().saturating_sub(rows));
    let col = width.saturating_sub(COLS + 2);
    let zone = col.saturating_sub(CLEARANCE);
    let Some((top, cleared)) = (0..=rows - shown).find_map(|top| {
        lines[top..top + shown]
            .iter()
            .map(|line| clear(line, width, zone))
            .collect::<Option<Vec<_>>>()
            .map(|cleared| (top, cleared))
    }) else {
        return Vec::new();
    };
    let mut spots = Vec::new();
    for (row, (line, entry)) in cleared.into_iter().zip(&entries[start..]).enumerate() {
        let mut line = line;
        let cell = |text: &str, color: Color, bold: bool| {
            (text.to_owned(), style(color, BACKGROUND, bold))
        };
        let (ordinal, title) = if entry.here {
            (INFO, INFO)
        } else {
            (SUBDUED, ink(entry.outcome))
        };
        let mut cells: Vec<(String, ContentStyle)> = format!("{:02}", entry.number)
            .chars()
            .map(|digit| cell(&digit.to_string(), ordinal, entry.here))
            .collect();
        cells.extend([cell(" ", SUBDUED, false), cell(" ", SUBDUED, false)]);
        for part in crate::projects::truncate(&entry.title, COLS - 4).graphemes(true) {
            let width = terminal::cell_width(part);
            if width == 0 {
                continue;
            }
            cells.push(cell(part, title, entry.here));
            cells.extend((1..width).map(|_| cell("", title, entry.here)));
        }
        let marks = cells
            .iter()
            .enumerate()
            .map(|(at, (text, ink))| (col + at, text.as_str(), *ink))
            .collect::<Vec<_>>();
        spine::put(&mut line, width, &marks);
        lines[top + row] = line;
        spots.push(Hotspot {
            row: first_row + top + row,
            cols: col..col + COLS,
            intent: Intent::Event(entry.id.clone()),
        });
    }
    spots
}
