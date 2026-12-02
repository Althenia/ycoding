use crate::terminal::{self, Frame};
use crossterm::style::{Attribute, Color};

pub(crate) fn hex(color: Option<Color>) -> String {
    match color {
        Some(Color::Rgb { r, g, b }) => format!("{r:02x}{g:02x}{b:02x}"),
        _ => "??????".into(),
    }
}

pub(crate) fn encode(frame: &Frame, (x, y, w, h): (usize, usize, usize, usize)) -> String {
    let mut out = vec![format!("panel {x} {y} {w} {h}")];
    for line in &frame.lines[y..y + h] {
        let cells = terminal::cells(line, frame.width)[x..x + w].to_vec();
        let text = cells.iter().map(|(_, t)| t.as_str()).collect::<String>();
        out.push(format!("|{}", text.trim_end()));
        let mut runs: Vec<(String, usize)> = Vec::new();
        for (style, text) in cells.iter().filter(|(_, t)| !t.is_empty()) {
            let blank = text == " ";
            let bold = !blank && style.attributes.has(Attribute::Bold);
            let key = format!(
                "{}/{}{}",
                if blank {
                    "-".into()
                } else {
                    hex(style.foreground_color)
                },
                hex(style.background_color),
                if bold { "b" } else { "" }
            );
            match runs.last_mut() {
                Some((last, n)) if *last == key => *n += 1,
                _ => runs.push((key, 1)),
            }
        }
        out.push(format!(
            "~{}",
            runs.iter()
                .map(|(k, n)| format!("{n}:{k}"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    out.join("\n") + "\n"
}

pub(crate) fn compare(name: &str, expected: &str, actual: &str) -> Option<String> {
    if expected == actual {
        return None;
    }
    let line = expected
        .lines()
        .zip(actual.lines())
        .position(|(a, b)| a != b)
        .unwrap_or(0);
    Some(format!(
        "{name}: first difference at fixture line {}\n expected {}\n   actual {}",
        line + 1,
        expected.lines().nth(line).unwrap_or(""),
        actual.lines().nth(line).unwrap_or("")
    ))
}

/// Projects the dialog text out of an encoded screen by its painted panel ink.
/// Coordinates and side gutters can differ between the recorded Bun viewport
/// and the centered native renderer.
pub(crate) fn relocated_dialog_text(encoded: &str) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    let mut rows = encoded.lines().skip(1);
    let mut text = String::new();
    while let (Some(line), Some(style)) = (rows.next(), rows.next()) {
        let mut at = 0;
        let mut left = None;
        let mut right = 0;
        for run in style.trim_start_matches('~').split_whitespace() {
            let Some((count, tone)) = run.split_once(':') else {
                continue;
            };
            let Ok(count) = count.parse::<usize>() else {
                continue;
            };
            let bg = tone
                .rsplit_once('/')
                .map_or("", |(_, bg)| bg.get(..6).unwrap_or(bg));
            if matches!(bg, "1d2128" | "79b8ff") {
                left.get_or_insert(at);
                right = at + count;
            }
            at += count;
        }
        if let Some(left) = left {
            text.extend(
                line.strip_prefix('|')
                    .unwrap_or(line)
                    .graphemes(true)
                    .skip(left)
                    .take(right - left),
            );
            text.push(' ');
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn compare_relocated_dialog(name: &str, expected: &str, actual: &str) -> Option<String> {
    compare(
        name,
        &relocated_dialog_text(expected),
        &relocated_dialog_text(actual),
    )
}

pub(crate) fn fixture(name: &str) -> String {
    let path = format!("{FIXTURES}/{name}");
    std::fs::read_to_string(&path).unwrap_or_else(|error| missing(&path, error))
}

pub(crate) fn fixture_names(prefix: &str, suffix: &str) -> Vec<String> {
    let mut names = std::fs::read_dir(FIXTURES)
        .unwrap_or_else(|error| missing(FIXTURES, error))
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            let stem = name.strip_suffix(suffix)?;
            stem.starts_with(prefix).then(|| stem.to_owned())
        })
        .collect::<Vec<_>>();
    names.sort();
    if names.is_empty() {
        missing(&format!("{FIXTURES}/{prefix}*{suffix}"), "no files")
    }
    names
}

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn missing(path: &str, error: impl std::fmt::Display) -> ! {
    panic!(
        "{path}: {error}. Run script/tui-oracle-fixtures.sh to generate the Bun oracle fixtures."
    )
}

pub(crate) fn localize(frame: &mut Frame) {
    let version = format!("v{}", crate::launch::VERSION);
    let extra = terminal::cell_width(&version).saturating_sub(6);
    let Some(line) = frame
        .lines
        .iter_mut()
        .find(|line| line.spans.iter().any(|(_, text)| *text == version))
    else {
        return;
    };
    for (_, text) in &mut line.spans {
        if *text == version {
            *text = "vlocal".into();
        }
    }
    if let Some((_, fill)) = line
        .spans
        .iter_mut()
        .filter(|(_, text)| !text.is_empty() && text.trim().is_empty())
        .max_by_key(|(_, text)| text.len())
    {
        fill.push_str(&" ".repeat(extra));
    }
    line.text = line.spans.iter().map(|(_, text)| text.as_str()).collect();
}
