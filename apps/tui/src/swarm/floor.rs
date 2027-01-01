//! The desks across the top of the Office floor, one per agent.
use super::{Canvas, INFO, Node, QUIET, SUCCESS, TEXT, WARNING, truncate};

const DESK: usize = 18;
const ROWS: usize = 6;
const MIN_HEIGHT: usize = 34;

pub(super) fn rows((width, height): (usize, usize), agents: usize) -> usize {
    if height < MIN_HEIGHT || width.saturating_sub(4) < DESK || agents == 0 {
        0
    } else {
        ROWS
    }
}

/// Draws the desks and returns the rows they use.
pub(super) fn draw(
    canvas: &mut Canvas,
    nodes: &[Node<'_>],
    selected: usize,
    (width, height): (usize, usize),
) -> usize {
    let used = rows((width, height), nodes.len());
    if used == 0 {
        return 0;
    }
    let room = width.saturating_sub(4) / DESK;
    let first = selected.saturating_sub(room - 1);
    for (at, (index, node)) in nodes.iter().enumerate().skip(first).take(room).enumerate() {
        let x = 2 + at * DESK;
        let right = x + DESK - 2;
        let chosen = index == selected;
        let ink = match node.row.bucket {
            "running" => SUCCESS,
            "waiting" | "paused" | "failed" | "blocked" => WARNING,
            _ => QUIET,
        };
        if chosen {
            canvas.sheet((x, 2, DESK - 1, ROWS - 1), ("", INFO));
        }
        canvas.text(x + 6, 3, right, "(•‿•)", ink, true);
        canvas.text(x + 2, 4, right, "▀▀▀▀▀▀▀▀▀▀▀▀▀", ink, false);
        canvas.text(
            x + 2,
            5,
            right,
            &truncate(node.row.title, DESK - 4),
            if chosen { TEXT } else { QUIET },
            chosen,
        );
    }
    used
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desks_appear_only_when_the_floor_is_tall_enough() {
        assert_eq!(rows((120, 42), 3), ROWS);
        assert_eq!(rows((120, 32), 3), 0);
        assert_eq!(rows((120, 42), 0), 0);
    }
}
