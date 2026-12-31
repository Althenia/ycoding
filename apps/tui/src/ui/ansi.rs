use crate::ink::Depth;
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

fn pen(cell: &CanvasCell, depth: Depth) -> Pen {
    let style = cell.text_style();
    let tint = |color: Option<Color>| color.and_then(|color| quantize(color, depth));
    Pen {
        fg: tint(style.and_then(|style| style.color)),
        bg: tint(cell.background_color),
        weight: style
            .map(|style| style.weight)
            .filter(|w| *w != Weight::Normal),
        italic: style.is_some_and(|style| style.italic),
        underline: style.is_some_and(|style| style.underline),
        invert: style.is_some_and(|style| style.invert),
    }
}

fn glyphs(canvas: &Canvas, y: usize, depth: Depth) -> Vec<Glyph<'_>> {
    let mut row = Vec::with_capacity(canvas.width());
    let mut x = 0;
    while x < canvas.width() {
        let Some(cell) = canvas.cell(x, y) else { break };
        let text = cell.text().unwrap_or(" ");
        let measured = text.width();
        let width = measured.max(1).min(canvas.width() - x);
        row.push(Glyph {
            x,
            width,
            text: if width == measured { text } else { " " },
            pen: pen(cell, depth),
            link: cell.hyperlink.as_ref(),
        });
        x += width;
    }
    row
}

/// A colour as the terminal can show it: unchanged in truecolour, the nearest xterm-256 step,
/// the ANSI role at 16 colours, and nothing under `NO_COLOR`.
fn quantize(color: Color, depth: Depth) -> Option<Color> {
    let Color::Rgb { r, g, b } = color else {
        return (depth != Depth::None).then_some(color);
    };
    match depth {
        Depth::None => None,
        Depth::Ansi16 => Some(
            [
                Color::Black,
                Color::DarkRed,
                Color::DarkGreen,
                Color::DarkYellow,
                Color::DarkBlue,
                Color::DarkMagenta,
                Color::DarkCyan,
                Color::Grey,
                Color::DarkGrey,
                Color::Red,
                Color::Green,
                Color::Yellow,
                Color::Blue,
                Color::Magenta,
                Color::Cyan,
                Color::White,
            ][usize::from(crate::ink::ansi16(r, g, b))],
        ),
        Depth::Ansi256 => Some(Color::AnsiValue(crate::ink::ansi256(r, g, b))),
        Depth::True => Some(color),
    }
}

fn color(out: &mut Vec<u8>, base: u8, color: Option<Color>) {
    let index = |value: u8| format!("{};5;{value}", base + 8);
    let basic = |value: u8| {
        if value < 8 {
            format!("{}", base + value)
        } else {
            format!("{}", base + 52 + value)
        }
    };
    let code = match color {
        None | Some(Color::Reset) => format!("{}", base + 9),
        Some(Color::Rgb { r, g, b }) => format!("{};2;{r};{g};{b}", base + 8),
        Some(Color::AnsiValue(value)) => index(value),
        Some(Color::Black) => basic(0),
        Some(Color::DarkRed) => basic(1),
        Some(Color::DarkGreen) => basic(2),
        Some(Color::DarkYellow) => basic(3),
        Some(Color::DarkBlue) => basic(4),
        Some(Color::DarkMagenta) => basic(5),
        Some(Color::DarkCyan) => basic(6),
        Some(Color::Grey) => basic(7),
        Some(Color::DarkGrey) => basic(8),
        Some(Color::Red) => basic(9),
        Some(Color::Green) => basic(10),
        Some(Color::Yellow) => basic(11),
        Some(Color::Blue) => basic(12),
        Some(Color::Magenta) => basic(13),
        Some(Color::Cyan) => basic(14),
        Some(Color::White) => basic(15),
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

pub(super) fn landscape(
    canvas: &mut Canvas,
    patch: &crate::intro::Patch,
    depth: Depth,
    out: &mut Vec<u8>,
) {
    let (width, height) = patch.screen();
    if (width, height) != (canvas.width(), canvas.height()) {
        return;
    }
    let mut at = None;
    let mut current = Pen::default();
    let mut region = canvas.subview_mut(0, 0, 0, 0, width, height);
    for (x, y, glyph, ink) in patch.cells() {
        let Some(cell) = region.cell(x as isize, y as isize) else {
            continue;
        };
        let prior = cell.text().unwrap_or(" ");
        if cell.hyperlink.is_some()
            || !matches!(prior.chars().next(), Some(' ' | '\u{2801}'..='\u{28ff}'))
        {
            continue;
        }
        let ink = super::screen::color(ink);
        let mut bytes = [0u8; 4];
        let text: &str = glyph.encode_utf8(&mut bytes);
        let mut style = cell.text_style().copied().unwrap_or_default();
        if prior == text && (glyph == ' ' || style.color == Some(ink)) {
            continue;
        }
        let mut next = pen(cell, depth);
        next.fg = quantize(ink, depth);
        if at.is_none() {
            out.extend_from_slice(b"\x1b[0m");
        }
        if at != Some((x, y)) {
            let _ = write!(out, "\x1b[{};{}H", y + 1, x + 1);
        }
        transition(out, &mut current, next);
        out.extend_from_slice(text.as_bytes());
        style.color = Some(ink);
        region.set_text(x as isize, y as isize, text, style);
        at = Some((x + 1, y));
    }
    if at.is_some() {
        out.extend_from_slice(b"\x1b[0m");
    }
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

pub(crate) fn diff(prev: Option<&Canvas>, next: &Canvas, depth: Depth, out: &mut Vec<u8>) {
    let prev = prev.filter(|prev| prev.width() == next.width() && prev.height() == next.height());
    let mut current = Pen::default();
    out.extend_from_slice(b"\x1b[0m");
    if prev.is_none() {
        out.extend_from_slice(b"\x1b[H\x1b[2J");
    }
    let mut link: Option<&Arc<str>> = None;
    for y in 0..next.height() {
        if prev.is_some() && (0..next.width()).all(|x| !changed(prev, next, x, y)) {
            continue;
        }
        let row = glyphs(next, y, depth);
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
        diff(None, &next, Depth::True, &mut out);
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
        diff(Some(&next), &next, Depth::True, &mut out);
        assert_eq!(out, b"\x1b[0m\x1b[0m");
        let mut resized = Vec::new();
        diff(
            Some(&next),
            &canvas(&["same"], 6),
            Depth::True,
            &mut resized,
        );
        assert!(resized.starts_with(b"\x1b[0m\x1b[H\x1b[2J"));
    }

    #[test]
    fn single_cell_change_rewrites_only_its_neighborhood() {
        let prev = canvas(&["spinner ⠋ waiting for the model"], 40);
        let next = canvas(&["spinner ⠙ waiting for the model"], 40);
        let mut out = Vec::new();
        diff(Some(&prev), &next, Depth::True, &mut out);
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(text.contains("⠙"));
        assert!(!text.contains("spinner"));
        let mut parser = screen(b"", 1, 40);
        let mut first = Vec::new();
        diff(None, &prev, Depth::True, &mut first);
        parser.process(&first);
        parser.process(&out);
        assert_eq!(
            parser.screen().contents().trim_end(),
            "spinner ⠙ waiting for the model"
        );
    }

    #[test]
    fn colour_tiers_quantize_and_no_color_keeps_glyphs_and_weight_only() {
        let mut next = Canvas::new(4, 1);
        let mut view = next.subview_mut(0, 0, 0, 0, 4, 1);
        let mut style = CanvasTextStyle::default();
        style.color = Some(Color::Rgb {
            r: 130,
            g: 180,
            b: 255,
        });
        style.weight = Weight::Bold;
        view.set_text(0, 0, "ab", style);
        let written = |depth| {
            let mut out = Vec::new();
            diff(None, &next, depth, &mut out);
            String::from_utf8(out).unwrap()
        };
        assert!(written(Depth::True).contains("\x1b[38;2;130;180;255m"));
        assert!(written(Depth::Ansi256).contains("\x1b[38;5;111m"));
        assert!(written(Depth::Ansi16).contains("\x1b[94m"));
        let plain = written(Depth::None);
        assert!(!plain.contains("38;") && !plain.contains("\x1b[9"));
        assert!(plain.contains("\x1b[1m") && plain.contains("ab"));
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
        diff(None, &next, Depth::True, &mut out);
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(text.contains("\x1b[1m"));
        assert!(text.contains("\x1b[38;2;1;2;3m"));
        assert!(text.contains("\x1b[48;5;4m"));
        assert!(text.contains("\x1b]8;;https://x.test/a%20b%07\x1b\\"));
        assert!(!text.contains('\u{7}'));
        let mut mono = Vec::new();
        diff(None, &next, Depth::None, &mut mono);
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
        diff(None, &prev, Depth::True, &mut out);
        diff(Some(&prev), &next, Depth::True, &mut out);
        parser.process(&out);
        assert_eq!(parser.screen().contents().trim_end(), "wid");
    }
}
