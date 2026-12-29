use crate::{
    chrome::{BACKGROUND, ERROR, INFO, SEPARATOR, SUBDUED, TEXT},
    dialog::style,
    sheet_view::Pulse,
    terminal::{Line, Node},
};

pub(crate) const MIN_WIDTH: usize = 100;

pub(crate) struct Spine {
    pub more_above: bool,
    pub running: bool,
    pub gate: bool,
    pub at_end: bool,
    pub pulse: Pulse,
    pub hues: [crate::style::Color; 8],
}

fn glyph(node: Node, spine: &Spine) -> (&'static str, crate::style::ContentStyle) {
    let pulse = spine.pulse;
    match node {
        Node::Prompt => ("●", style(INFO, BACKGROUND, true)),
        Node::Reply => ("○", style(TEXT, BACKGROUND, false)),
        Node::Tool => ("◦", style(SUBDUED, BACKGROUND, false)),
        Node::Subagent(hue) => (
            "├",
            style(spine.hues[usize::from(hue) % 8], BACKGROUND, true),
        ),
        Node::Gate => ("◆", style(pulse.ink(), BACKGROUND, true)),
        Node::Error => ("◉", style(ERROR, BACKGROUND, true)),
    }
}

pub(crate) fn put(
    line: &mut Line,
    width: usize,
    marks: &[(usize, &str, crate::style::ContentStyle)],
) {
    if !line.text.starts_with(' ') && !line.text.is_empty() {
        return;
    }
    let mut cells = crate::terminal::cells(line, width);
    if cells.len() < 3 || marks.iter().any(|(column, ..)| cells[*column].1 != " ") {
        return;
    }
    for (column, text, ink) in marks {
        cells[*column] = (*ink, (*text).into());
    }
    let mut spans: Vec<(crate::style::ContentStyle, String)> = Vec::new();
    for (style, text) in cells.into_iter().filter(|(_, text)| !text.is_empty()) {
        match spans.last_mut() {
            Some((last, value)) if *last == style => value.push_str(&text),
            _ => spans.push((style, text)),
        }
    }
    line.text = spans.iter().map(|(_, text)| text.as_str()).collect();
    line.spans = spans;
}

/// Draws the thread down the left gutter: a node on every event row, solid between nodes, and
/// from the last node to the live edge a dashed segment that flows while the turn runs. A pending
/// gate ends the thread in a terracotta diamond that breathes with its wire.
pub(crate) fn paint(lines: &mut [Line], width: usize, spine: &Spine) {
    let Some(last) = lines.len().checked_sub(1) else {
        return;
    };
    let first = lines.iter().position(|line| line.node.is_some());
    let tail = lines.iter().rposition(|line| line.node.is_some());
    let begin = if spine.more_above { Some(0) } else { first };
    let live = spine.at_end && (spine.gate || spine.running);
    let end = if live { Some(last) } else { tail };
    let (Some(begin), Some(end)) = (begin, end) else {
        return;
    };
    let flowing = |row: usize, ink| {
        let step = if spine.pulse.motion() {
            spine.pulse.step()
        } else {
            0
        };
        if (row + 3 - step % 3) % 3 == 2 {
            (" ", ink)
        } else {
            ("╎", ink)
        }
    };
    let trail = tail.unwrap_or(0);
    for (row, line) in lines.iter_mut().enumerate().take(end + 1).skip(begin) {
        let node = line.node;
        if !spine.running && !spine.gate && matches!(node, None | Some(Node::Prompt | Node::Reply))
        {
            continue;
        }
        let pending_end = spine.gate && live && row == last;
        let (text, ink) = match (node, pending_end) {
            (_, true) => ("◆", style(spine.pulse.ink(), BACKGROUND, true)),
            (Some(node), false) => glyph(node, spine),
            (None, false) if live && row > trail => {
                let colour = if spine.gate { spine.pulse.ink() } else { INFO };
                let (text, colour) = flowing(row - trail - 1, colour);
                (text, style(colour, BACKGROUND, false))
            }
            (None, false) => ("│", style(SEPARATOR, BACKGROUND, false)),
        };
        let mut marks = vec![(1, text, ink)];
        if let Some(Node::Subagent(hue)) = node {
            marks.push((
                2,
                "─",
                style(spine.hues[usize::from(hue) % 8], BACKGROUND, false),
            ));
        }
        put(line, width, &marks);
    }
}
