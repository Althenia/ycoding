use std::rc::Rc;

use gpui::{Div, div, prelude::*};

use crate::ui::{self, Intent, ProjectBoardTarget, Read};

pub(super) fn boards(
    state: &ui::State,
    projects: &[ui::ProjectGroup],
    revision: u64,
    submit: &Rc<dyn Fn(Intent)>,
) -> Div {
    let mut list = div().flex().flex_col().gap_3();
    for project in projects {
        let target = ProjectBoardTarget {
            revision,
            group_id: project.id.clone(),
            group_revision: project.revision,
        };
        let open = state
            .project_board
            .as_ref()
            .filter(|board| board.target == target);
        let name = crate::view::safe_text(&project.name);
        let label = if open.is_some() {
            "Hide Board"
        } else {
            "Open Board"
        };
        let toggle = target.clone();
        let action = submit.clone();
        let mut item =
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(name.clone())
                .child(super::action_button(
                    format!("project-board-{}", project.id),
                    label.into(),
                    format!("{label}: {name}"),
                    None,
                    Rc::new(move || action(Intent::ToggleProjectBoard(toggle.clone()))),
                ));
        if let Some(board) = open {
            item = item.child(match &board.read {
                Read::Loading => div().child("Loading Project Board…"),
                Read::Failed(error) => {
                    let action = submit.clone();
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(crate::view::safe_text(error))
                        .child(super::action_button(
                            format!("retry-project-board-{}", project.id),
                            "Retry Board".into(),
                            format!("Retry Board: {name}"),
                            None,
                            Rc::new(move || action(Intent::RetryProjectBoard(target.clone()))),
                        ))
                }
                Read::Ready(board) => board_rows(board),
                Read::Unavailable => div().child("Project Board unavailable."),
            });
        }
        list = list.child(item);
    }
    list
}

fn board_rows(board: &ui::ProjectBoard) -> Div {
    let mut content = div().flex().flex_col().gap_2();
    for (label, rows) in [
        ("Participants", &board.nodes),
        ("Tasks", &board.tasks),
        ("Handoffs", &board.handoffs),
        ("Reviews", &board.reviews),
    ] {
        let mut section = div()
            .flex()
            .flex_col()
            .child(format!("{label} ({})", rows.len()));
        for row in rows {
            section = section.child(crate::view::safe_text(row));
        }
        content = content.child(section);
    }
    content
}
