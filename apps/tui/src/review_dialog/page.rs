//! The full decision page shared by questions, forms, guardrails, permissions and recovery.
use super::{Cells, PANEL, SUBDUED, TEXT, chrome, style, terminal};
use crate::{
    decision,
    dialog::{self, INFO},
    terminal::Line,
};
use std::ops::Range;

pub(crate) const MIN_WIDTH: usize = 40;
pub(crate) const MIN_HEIGHT: usize = 20;
/// Rows the page adds above and below the question card.
pub(super) const CHROME: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    Requests,
    History,
}

pub(super) struct Frame {
    pub(super) lines: Vec<Line>,
    pub(super) offset: usize,
    pub(super) links: Vec<(usize, Range<usize>, Link)>,
}

pub(crate) fn fits((width, height): (usize, usize)) -> bool {
    width >= MIN_WIDTH && height >= MIN_HEIGHT
}

pub(crate) fn title(category: &str) -> &'static str {
    match category {
        "guardrail" => "Guardrail decision",
        "permission" => "Access request",
        "recovery" => "Restart recovery",
        "form" => "Structured request",
        _ => "Agent question",
    }
}

pub(crate) fn since(created: Option<u64>, now: u64) -> String {
    let Some(created) = created else {
        return "Waiting · time not reported".to_owned();
    };
    let seconds = now.saturating_sub(created) / 1000;
    let age = match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => format!("{}h {}m", seconds / 3600, seconds % 3600 / 60),
    };
    format!("Waiting · {age}")
}

pub(super) fn frame(
    request: &decision::Pending,
    now: u64,
    (width, height): (usize, usize),
    left: usize,
    card: Vec<Line>,
) -> Frame {
    let content = width.saturating_sub(left * 2);
    let row = |cells: Cells| {
        dialog::row(
            width,
            cells
                .into_iter()
                .map(|(column, text, ink)| {
                    let text = terminal::trim_cells(&text, content.saturating_sub(column));
                    (left + column, text, ink)
                })
                .collect(),
        )
    };
    let blank = || dialog::row(width, Vec::new());
    let (_, asker) = request.asker();
    let mut lines = vec![
        row(vec![(
            0,
            "DECISIONS & RECOVERY".to_owned(),
            style(chrome::LABEL, PANEL, false),
        )]),
        row(vec![(
            0,
            title(request.category()).to_owned(),
            style(TEXT, PANEL, true),
        )]),
        blank(),
        row(vec![(0, terminal::safe(&asker), style(TEXT, PANEL, true))]),
        row(vec![(
            0,
            since(request.created(), now),
            style(SUBDUED, PANEL, false),
        )]),
        blank(),
    ];
    let offset = lines.len();
    lines.extend(card);
    lines.push(blank());
    let requests = "All requests";
    let history = "Decision history";
    let gap = 3;
    let second = requests.len() + gap;
    let at = lines.len();
    lines.push(row(vec![
        (0, requests.to_owned(), style(INFO, PANEL, false)),
        (second, history.to_owned(), style(INFO, PANEL, false)),
    ]));
    let links = vec![
        (at, left..left + requests.len(), Link::Requests),
        (
            at,
            left + second..left + second + history.len(),
            Link::History,
        ),
    ];
    let room = height.saturating_sub(2);
    while lines.len() < room {
        lines.push(blank());
    }
    Frame {
        lines,
        offset,
        links,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiting_request_states_its_age_and_never_invents_one() {
        assert_eq!(since(Some(1_000), 135_000), "Waiting · 2m 14s");
        assert_eq!(since(None, 135_000), "Waiting · time not reported");
    }

    #[test]
    fn each_category_has_its_page_title() {
        assert_eq!(title("permission"), "Access request");
        assert_eq!(title("question"), "Agent question");
    }
}
