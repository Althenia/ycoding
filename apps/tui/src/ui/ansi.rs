use iocraft::{Canvas, CanvasCell, Color, Weight};
use std::{io::Write as _, sync::Arc};
use unicode_width::UnicodeWidthStr as _;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Pen {
    fg: Option<Color>,
    bg: Option<Color>,
    weight: Option<Weight>,
    italic: bool,
    underline: bool,
    invert: bool,
}

struct Glyph<'a> {
    x: usize,
    width: usize,
    text: &'a str,
    pen: Pen,
    link: Option<&'a Arc<str>>,
}

fn pen(cell: &CanvasCell, monochrome: bool) -> Pen {
    let style = cell.text_style();
    Pen {
        fg: style.and_then(|style| style.color).filter(|_| !monochrome),
        bg: cell.background_color.filter(|_| !monochrome),
        weight: style
            .map(|style| style.weight)
            .filter(|w| *w != Weight::Normal),
        italic: style.is_some_and(|style| style.italic),
        underline: style.is_some_and(|style| style.underline),
        invert: style.is_some_and(|style| style.invert),
    }
}

fn glyphs(canvas: &Canvas, y: usize, monochrome: bool) -> Vec<Glyph<'_>> {
    let mut row = Vec::with_capacity(canvas.width());
    let mut x = 0;
    while x < canvas.width() {
        let Some(cell) = canvas.cell(x, y) else { break };
        let (text, width) = match cell.text() {
            Some(text) if text.width() > 0 => (text, text.width()),
            Some(_) | None => (" ", 1),
        };
        let width = width.min(canvas.width() - x);
        row.push(Glyph {
            x,
            width,
            text: if width == text.width() { text } else { " " },
            pen: pen(cell, monochrome),
            link: cell.hyperlink.as_ref(),
        });
        x += width;
    }
    row
}

fn color(out: &mut Vec<u8>, base: u8, color: Option<Color>) {
    let index = |value: u8| format!("{};5;{value}", base + 8);
    let code = match color {
        None | Some(Color::Reset) => format!("{}", base + 9),
        Some(Color::Rgb { r, g, b }) => format!("{};2;{r};{g};{b}", base + 8),
        Some(Color::AnsiValue(value)) => index(value),
        Some(Color::Black) => index(0),
        Some(Color::DarkRed) => index(1),
        Some(Color::DarkGreen) => index(2),
        Some(Color::DarkYellow) => index(3),
        Some(Color::DarkBlue) => index(4),
        Some(Color::DarkMagenta) => index(5),
        Some(Color::DarkCyan) => index(6),
        Some(Color::Grey) => index(7),
        Some(Color::DarkGrey) => index(8),
        Some(Color::Red) => index(9),
        Some(Color::Green) => index(10),
        Some(Color::Yellow) => index(11),
        Some(Color::Blue) => index(12),
        Some(Color::Magenta) => index(13),
        Some(Color::Cyan) => index(14),
        Some(Color::White) => index(15),
    };
    let _ = write!(out, "\x1b[{code}m");
}

fn transition(out: &mut Vec<u8>, from: &mut Pen, to: Pen) {
    if from == &to {
        return;
    }
    let lost = (from.weight.is_some() && from.weight != to.weight)
        || (from.italic && !to.italic)
        || (from.underline && !to.underline)
        || (from.invert && !to.invert);
    if lost {
        out.extend_from_slice(b"\x1b[0m");
        *from = Pen::default();
    }
    if from.weight != to.weight {
        out.extend_from_slice(match to.weight {
            Some(Weight::Bold) => b"\x1b[1m",
            Some(Weight::Light) => b"\x1b[2m",
            _ => b"",
        });
    }
    if to.italic && !from.italic {
        out.extend_from_slice(b"\x1b[3m");
    }
    if to.underline && !from.underline {
        out.extend_from_slice(b"\x1b[4m");
    }
    if to.invert && !from.invert {
        out.extend_from_slice(b"\x1b[7m");
    }
    if from.fg != to.fg {
        color(out, 30, to.fg);
    }
    if from.bg != to.bg {
        color(out, 40, to.bg);
    }
    *from = to;
}

pub(crate) fn hyperlink(out: &mut Vec<u8>, target: Option<&str>) {
    out.extend_from_slice(b"\x1b]8;;");
    if let Some(target) = target {
        for byte in target.bytes() {
            if byte.is_ascii_graphic() {
                out.push(byte);
            } else {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out.extend_from_slice(b"\x1b\\");
}

fn changed(prev: Option<&Canvas>, next: &Canvas, x: usize, y: usize) -> bool {
    prev.and_then(|prev| prev.cell(x, y)) != next.cell(x, y)
}

fn spans(prev: Option<&Canvas>, next: &Canvas, y: usize, row: &[Glyph<'_>]) -> Vec<(usize, usize)> {
    const GAP: usize = 6;
    let prev_row = prev;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (index, glyph) in row.iter().enumerate() {
        let dirty = prev_row.is_none()
            || (glyph.x..glyph.x + glyph.width).any(|x| changed(prev_row, next, x, y));
        if !dirty {
            continue;
        }
        match spans.last_mut() {
            Some((_, end)) if index <= *end + GAP => *end = index + 1,
            _ => spans.push((index, index + 1)),
        }
    }
    spans
}

pub(crate) fn diff(prev: Option<&Canvas>, next: &Canvas, monochrome: bool, out: &mut Vec<u8>) {
    let prev = prev.filter(|prev| prev.width() == next.width() && prev.height() == next.height());
    let mut current = Pen::default();
    out.extend_from_slice(b"\x1b[0m");
    if prev.is_none() {
        out.extend_from_slice(b"\x1b[H\x1b[2J");
    }
    let mut link: Option<&Arc<str>> = None;
    for y in 0..next.height() {
        let row = glyphs(next, y, monochrome);
        for (start, end) in spans(prev, next, y, &row) {
            let _ = write!(out, "\x1b[{};{}H", y + 1, row[start].x + 1);
            for glyph in &row[start..end] {
                if glyph.link != link {
                    hyperlink(out, glyph.link.map(|target| &**target));
                    link = glyph.link;
                }
                transition(out, &mut current, glyph.pen);
                out.extend_from_slice(glyph.text.as_bytes());
            }
            if link.is_some() {
                hyperlink(out, None);
                link = None;
            }
        }
    }
    out.extend_from_slice(b"\x1b[0m");
}

#[cfg(test)]
mod tests {
    use super::*;
    use iocraft::CanvasTextStyle;

    fn canvas(rows: &[&str], width: usize) -> Canvas {
        let mut canvas = Canvas::new(width, rows.len());
        let mut view = canvas.subview_mut(0, 0, 0, 0, width, rows.len());
        for (y, text) in rows.iter().enumerate() {
            view.set_text(0, y as isize, text, CanvasTextStyle::default());
        }
        canvas
    }

    fn screen(bytes: &[u8], rows: u16, cols: u16) -> vt100::Parser {
        let mut parser = vt100::Parser::new(rows, cols, 0);
        parser.process(bytes);
        parser
    }

    #[test]
    fn full_write_places_wide_and_plain_cells() {
        let next = canvas(&["A界B", "next"], 8);
        let mut out = Vec::new();
        diff(None, &next, false, &mut out);
        let parser = screen(&out, 2, 8);
        assert_eq!(parser.screen().cell(0, 0).unwrap().contents(), "A");
        assert_eq!(parser.screen().cell(0, 1).unwrap().contents(), "界");
        assert_eq!(parser.screen().cell(0, 3).unwrap().contents(), "B");
        assert_eq!(parser.screen().cell(1, 3).unwrap().contents(), "t");
    }

    #[test]
    fn unchanged_canvas_writes_only_the_reset() {
        let next = canvas(&["same"], 8);
        let mut out = Vec::new();
        diff(Some(&next), &next, false, &mut out);
        assert_eq!(out, b"\x1b[0m\x1b[0m");
        let mut resized = Vec::new();
        diff(Some(&next), &canvas(&["same"], 6), false, &mut resized);
        assert!(resized.starts_with(b"\x1b[0m\x1b[H\x1b[2J"));
    }

    #[test]
    fn single_cell_change_rewrites_only_its_neighborhood() {
        let prev = canvas(&["spinner ⠋ waiting for the model"], 40);
        let next = canvas(&["spinner ⠙ waiting for the model"], 40);
        let mut out = Vec::new();
        diff(Some(&prev), &next, false, &mut out);
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(text.contains("⠙"));
        assert!(!text.contains("spinner"));
        let mut parser = screen(b"", 1, 40);
        let mut first = Vec::new();
        diff(None, &prev, false, &mut first);
        parser.process(&first);
        parser.process(&out);
        assert_eq!(
            parser.screen().contents().trim_end(),
            "spinner ⠙ waiting for the model"
        );
    }

    #[test]
    fn styles_colors_and_links_are_typed_sequences() {
        let mut next = Canvas::new(6, 1);
        let mut view = next.subview_mut(0, 0, 0, 0, 6, 1);
        let mut style = CanvasTextStyle::default();
        style.color = Some(Color::Rgb { r: 1, g: 2, b: 3 });
        style.weight = Weight::Bold;
        view.set_text(0, 0, "ab", style);
        view.set_background_color(0, 0, 2, 1, Color::AnsiValue(4));
        view.set_hyperlink(0, 0, 2, 1, Some(Arc::from("https://x.test/a b\u{7}")));
        let mut out = Vec::new();
        diff(None, &next, false, &mut out);
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(text.contains("\x1b[1m"));
        assert!(text.contains("\x1b[38;2;1;2;3m"));
        assert!(text.contains("\x1b[48;5;4m"));
        assert!(text.contains("\x1b]8;;https://x.test/a%20b%07\x1b\\"));
        assert!(!text.contains('\u{7}'));
        let mut mono = Vec::new();
        diff(None, &next, true, &mut mono);
        let mono = String::from_utf8(mono).unwrap();
        assert!(!mono.contains("38;2"));
        assert!(!mono.contains("48;5"));
    }

    #[test]
    fn shrinking_clears_stale_rows_and_columns() {
        let prev = canvas(&["wide row", "second"], 8);
        let next = canvas(&["wid"], 3);
        let mut parser = screen(b"", 2, 8);
        let mut out = Vec::new();
        diff(None, &prev, false, &mut out);
        diff(Some(&prev), &next, false, &mut out);
        parser.process(&out);
        assert_eq!(parser.screen().contents().trim_end(), "wid");
    }
}
