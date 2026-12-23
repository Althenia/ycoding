//! The selected task beside the list on wide terminals.

use super::{Data, INFO, Kind, QUIET, Row, TEXT, glyph, put, safe, state_word};
use crate::projects::Canvas;

pub(super) const WIDTH: usize = 46;
pub(super) const FROM: usize = 120;

pub(super) fn draw(
    canvas: &mut Canvas,
    data: &Data,
    row: &Row,
    (left, right, bottom): (usize, usize, usize),
    now: u64,
) {
    for y in 0..bottom {
        put(canvas, left, y, right, "│", QUIET, false);
    }
    let x = left + 2;
    let (symbol, ink) = glyph(row);
    let (heading, stop) = match row.kind {
        Kind::Agent => ("Subagent", "x Stop   d Remove   enter Detail"),
        Kind::Shell => ("Shell", "x Stop   d Remove   enter Detail"),
    };
    let name = match row.kind {
        Kind::Agent => safe(&row.agent),
        Kind::Shell => safe(&row.title),
    };
    let mut fields = vec![
        ("Project", data.project(&row.project)),
        ("Owner", data.title(&row.owner)),
        ("Session", data.title(&row.root)),
        ("Machine", "This machine".to_owned()),
        ("Directory", safe(&row.directory)),
        ("Branch", data.branch(&row.directory)),
    ];
    if row.kind == Kind::Agent {
        fields.push(("Model", safe(&row.model)));
    } else {
        fields.push(("Command", safe(&row.title)));
        fields.push(("Output", "enter shows it".to_owned()));
    }
    fields.push((
        "Process",
        row.pid
            .map_or_else(|| "not reported".to_owned(), |pid| pid.to_string()),
    ));
    let status = format!("{symbol} {} · {}", state_word(row), row.duration(now));
    let mut lines = vec![
        (heading.to_owned(), INFO, true),
        (String::new(), QUIET, false),
        (name, TEXT, true),
        (status, ink, false),
    ];
    if row.kind == Kind::Agent {
        lines.push((safe(&row.title), TEXT, false));
    }
    lines.push((String::new(), QUIET, false));
    lines.push((stop.to_owned(), QUIET, false));
    lines.push((String::new(), QUIET, false));
    for (y, (text, color, bold)) in lines.iter().enumerate() {
        if y < bottom {
            put(canvas, x, y, right, text, *color, *bold);
        }
    }
    let shells = data
        .rows
        .iter()
        .filter(|shell| {
            row.kind == Kind::Agent && shell.kind == Kind::Shell && shell.owner == row.id
        })
        .collect::<Vec<_>>();
    let mut linked = lines.len() + fields.len() + 1;
    if !shells.is_empty() && linked < bottom {
        put(canvas, x, linked, right, "Linked shells", INFO, true);
        for shell in shells {
            linked += 1;
            if linked < bottom {
                let text = format!("{} · {}", safe(&shell.title), state_word(shell));
                put(canvas, x, linked, right, &text, TEXT, false);
            }
        }
    }
    let value_at = x + 11;
    for (offset, (label, value)) in fields.iter().enumerate() {
        let y = lines.len() + offset;
        if y < bottom {
            put(canvas, x, y, right, label, QUIET, false);
            put(canvas, value_at, y, right, value, TEXT, false);
        }
    }
}
