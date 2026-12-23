//! The current-workspace card and page actions above the Workspaces list.
use super::{Canvas, INFO, QUIET, TEXT, abbreviate, truncate_left};

pub(super) const ROWS: usize = 5;
const MIN_HEIGHT: usize = 20;

pub(super) fn rows(height: usize) -> usize {
    if height >= MIN_HEIGHT { ROWS } else { 0 }
}

pub(super) fn draw(
    canvas: &mut Canvas,
    (width, height): (usize, usize),
    current: &str,
    home: Option<&str>,
    add: &str,
) {
    if rows(height) == 0 {
        return;
    }
    let right = width - 3;
    let room = right.saturating_sub(5).max(4);
    canvas.band(3, 3, width - 6, crate::chrome::BAND);
    canvas.band(3, 4, width - 6, crate::chrome::BAND);
    canvas.text(5, 3, right, "CURRENT WORKSPACE", QUIET, false);
    let shown = if current.is_empty() {
        "not reported".to_owned()
    } else {
        truncate_left(&abbreviate(current, home), room)
    };
    canvas.text(5, 4, right, &shown, TEXT, true);
    let actions = if add.is_empty() {
        "New chat: home · New project: /projects".to_owned()
    } else {
        format!("{add} Add folder · New chat: home · New project: /projects")
    };
    canvas.text(3, 6, right, &actions, INFO, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tall_terminal_names_the_current_workspace_and_an_unknown_one_is_not_invented() {
        let text = |current: &str, height| {
            let mut canvas = Canvas::new((100, height));
            draw(&mut canvas, (100, height), current, None, "ctrl+n");
            canvas
                .frame(None)
                .lines
                .iter()
                .map(|line| line.text.clone())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let tall = text("/srv/app", 30);
        assert!(tall.contains("CURRENT WORKSPACE") && tall.contains("/srv/app"));
        assert!(tall.contains("ctrl+n Add folder"));
        assert!(text("", 30).contains("not reported"));
        assert!(!text("/srv/app", 16).contains("CURRENT WORKSPACE"));
    }
}
