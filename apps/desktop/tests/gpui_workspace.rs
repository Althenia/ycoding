#![cfg(target_os = "macos")]
use gpui::{Context, TestAppContext, Window, div, prelude::*, px};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    ui::{self, Intent},
};

struct Workspace {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
}
impl Render for Workspace {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        let master_draft = (self.state.page == ui::Page::Team).then(|| {
            div()
                .h(px(44.))
                .flex_none()
                .debug_selector(|| "master-draft".into())
                .child("A draft belongs to the Master Session")
                .into_any_element()
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(gpui_view::workspace_rows(
                &self.state,
                Rc::new(move |intent| actions.borrow_mut().push(intent)),
                window.viewport_size().width,
                master_draft,
                None,
                ycoding_desktop::presentation::shell_palette("light", false),
            ))
    }
}

#[gpui::test]
fn workspace_opens_only_a_row_from_the_active_revision(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 5,
        version: "test".into(),
        pid: 1,
    };
    state.workspace = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: vec![ui::DisplayRow {
            title: "Child".into(),
            details: ui::DisplayValue::Text("Ready".into()),
            session_id: Some("ses_example".into()),
        }],
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert!(
        matches!(&actions.borrow()[..], [Intent::SelectSession { revision: 5, session_id }] if session_id == "ses_example")
    );
}

#[gpui::test]
fn stale_workspace_rows_do_not_offer_actions(cx: &mut TestAppContext) {
    let mut state = ui::State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 6,
        version: "test".into(),
        pid: 1,
    };
    state.workspace = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: vec![ui::DisplayRow {
            title: "Old child".into(),
            details: ui::DisplayValue::Empty,
            session_id: Some("ses_example".into()),
        }],
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    assert!(actions.borrow().is_empty());
}

#[gpui::test]
fn project_board_is_requested_only_when_opened(cx: &mut TestAppContext) {
    let mut state = ui::State {
        page: ui::Page::Projects,
        ..Default::default()
    };
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 5,
        version: "test".into(),
        pid: 1,
    };
    state.workspace = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: Vec::new(),
    });
    state.projects = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: vec![ui::ProjectGroup {
            id: "cgrp_example".into(),
            name: "Build".into(),
            revision: 2,
            active: true,
            master: ui::Participant {
                session_id: "ses_master".into(),
                title: "Master".into(),
                directory: "/synthetic".into(),
                state: "idle".into(),
            },
            members: Vec::new(),
        }],
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    assert!(actions.borrow().is_empty());
    let toggle = cx.debug_bounds("project-board-cgrp_example").unwrap();
    cx.simulate_click(toggle.center(), Default::default());
    assert_eq!(
        actions.borrow().as_slice(),
        &[Intent::ToggleProjectBoard(ui::ProjectBoardTarget {
            revision: 5,
            group_id: "cgrp_example".into(),
            group_revision: 2,
        })],
    );
}

#[gpui::test]
fn team_inspects_without_opening_and_only_opens_the_selected_child(cx: &mut TestAppContext) {
    let mut state = ui::State {
        page: ui::Page::Team,
        ..Default::default()
    };
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 5,
        version: "test".into(),
        pid: 1,
    };
    state.chat.session = Some(ui::SessionRow {
        id: "ses_master".into(),
        title: "Master".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 0,
        archived: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    let child = |name: &str, status: &str| ui::TeamChild {
        session_id: format!("ses_{name}"),
        title: format!("Own {name} work"),
        agent: Some(name.into()),
        status: status.into(),
        ..Default::default()
    };
    state.team = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: ui::Team {
            session_id: "ses_master".into(),
            total: 2,
            active: 2,
            next: Some("team-next".into()),
            children: vec![child("first", "running"), child("second", "waiting")],
            ..Default::default()
        },
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (view, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    cx.simulate_resize(gpui::size(gpui::px(620.), gpui::px(600.)));
    assert!(
        cx.debug_bounds("team-roster")
            .expect("Team roster")
            .bottom()
            <= cx
                .debug_bounds("team-inspector")
                .expect("Selected child")
                .top()
    );
    assert!(cx.debug_bounds("team-table-columns").is_some());
    assert!(cx.debug_bounds("team-selected-ses_first").is_some());
    let grid = cx.debug_bounds("team-layout-grid").unwrap().center();
    cx.simulate_click(grid, Default::default());
    assert!(cx.debug_bounds("team-table-columns").is_none());
    let first = cx.debug_bounds("team-card-ses_first").unwrap().center();
    cx.simulate_click(first, Default::default());
    cx.update(|window, cx| {
        window.focus_next(cx);
        window.focus_next(cx);
    });
    cx.simulate_keystrokes("space");
    assert!(cx.debug_bounds("team-selected-ses_second").is_some());
    assert!(
        cx.debug_bounds("team-content").unwrap().bottom()
            <= cx.debug_bounds("master-draft").unwrap().top()
    );
    assert!(actions.borrow().is_empty());

    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(900.)));
    assert!(
        cx.debug_bounds("team-roster").unwrap().right()
            <= cx.debug_bounds("team-inspector").unwrap().left()
    );
    assert!(cx.debug_bounds("team-selected-ses_second").is_some());
    let open = cx.debug_bounds("team-open-selected").unwrap().center();
    cx.simulate_click(open, Default::default());
    assert!(
        matches!(&actions.borrow()[..], [Intent::OpenTeamChild { revision: 5, master_id, child_id }] if master_id == "ses_master" && child_id == "ses_second")
    );
    let more = cx.debug_bounds("team-more").unwrap().center();
    cx.simulate_click(more, Default::default());
    assert!(
        matches!(actions.borrow().last(), Some(Intent::MoreTeam { revision: 5, master_id, cursor }) if master_id == "ses_master" && cursor == "team-next")
    );

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.state.chat.session.as_mut().unwrap().id = "ses_other_master".into();
            cx.notify();
        });
    });
    assert!(cx.debug_bounds("team-open-selected").is_none());
}

#[gpui::test]
fn team_and_usage_retain_content_read_only_across_reconnect_gap(cx: &mut TestAppContext) {
    let mut state = ui::State {
        page: ui::Page::Team,
        ..Default::default()
    };
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 5,
        version: "test".into(),
        pid: 1,
    };
    state.chat.session = Some(ui::SessionRow {
        id: "ses_master".into(),
        title: "Master".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 0,
        archived: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    state.team = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: ui::Team {
            session_id: "ses_master".into(),
            total: 1,
            active: 1,
            children: vec![ui::TeamChild {
                session_id: "ses_first".into(),
                title: "First child".into(),
                agent: Some("first".into()),
                status: "running".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
    });
    state.usage = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: ycoding_desktop::usage::Report {
            rows: vec![ycoding_desktop::usage::Row {
                label: "Provider A".into(),
                lines: vec!["100 tokens".into()],
                incident: None,
                accounting: None,
                detail: None,
                quota: Some(ycoding_desktop::usage::QuotaProvider {
                    account: Some("Team".into()),
                    status: Some("available".into()),
                    windows: vec![],
                }),
            }],
            ..Default::default()
        },
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (view, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });

    for phase in [
        ui::ConnectionPhase::Reconnecting,
        ui::ConnectionPhase::Ready {
            revision: 6,
            version: "test".into(),
            pid: 1,
        },
    ] {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.state.connection.phase = phase.clone();
                cx.notify();
            });
        });
        assert!(cx.debug_bounds("team-roster").is_some());
        assert!(cx.debug_bounds("team-selected-ses_first").is_some());
        let open = cx.debug_bounds("team-open-selected").unwrap().center();
        cx.simulate_click(open, Default::default());
        assert!(actions.borrow().is_empty());
    }

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.state.page = ui::Page::Usage;
            view.state.connection.phase = ui::ConnectionPhase::Reconnecting;
            cx.notify();
        });
    });
    assert!(cx.debug_bounds("usage-quota-card-0").is_some());

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 6,
                version: "test".into(),
                pid: 1,
            };
            cx.notify();
        });
    });
    assert!(cx.debug_bounds("usage-quota-card-0").is_some());
}
