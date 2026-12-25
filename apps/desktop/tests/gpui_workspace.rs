#![cfg(target_os = "macos")]
use gpui::{Context, TestAppContext, Window, div, prelude::*, px};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    team_control::{Outcome, Target},
    ui::{self, Intent},
};

struct Workspace {
    state: ui::State,
    actions: Rc<RefCell<Vec<Intent>>>,
}
impl Render for Workspace {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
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
                Rc::new(move |intent| {
                    if !matches!(intent, Intent::ReadBranch { .. }) {
                        actions.borrow_mut().push(intent)
                    }
                }),
                None,
                master_draft,
                None,
                ycoding_desktop::presentation::shell_palette("light", false),
                true,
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
            outcome: None,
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

fn projects_state() -> ui::State {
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
            outcome: None,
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
    state
}

#[gpui::test]
fn project_home_reads_in_outcome_order_at_the_native_width_floor(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state: projects_state(),
        actions: output,
    });
    cx.simulate_resize(gpui::size(px(1000.), px(600.)));
    let home = cx.debug_bounds("project-detail-cgrp_example").unwrap();
    let sections = [
        "project-home-outcome",
        "project-home-next",
        "project-home-inbox",
        "project-home-priorities",
        "project-home-responsibilities",
        "project-home-results",
        "project-home-provenance",
    ];
    let mut bottom = home.top();
    for section in sections {
        let bounds = cx
            .debug_bounds(section)
            .unwrap_or_else(|| panic!("Missing Project home section: {section}"));
        assert!(
            bounds.top() >= bottom,
            "{section} overlaps the preceding section"
        );
        assert!(bounds.left() >= home.left() && bounds.right() <= home.right());
        bottom = bounds.bottom();
    }
    assert!(
        cx.debug_bounds("swarm-lane-toggle-cgrp_example-working")
            .is_none()
    );
    assert!(actions.borrow().is_empty(), "rendering is not an action");
}

#[gpui::test]
fn project_home_opens_its_master_conversation_only_on_activation(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let state = projects_state();
    let ui::Read::Ready(projects) = &state.projects else {
        unreachable!()
    };
    let target = ycoding_desktop::project_home::Target::for_group(&state, &projects.value[0], 5);
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    cx.simulate_resize(gpui::size(px(1000.), px(600.)));
    assert!(actions.borrow().is_empty());
    let conversation = cx
        .debug_bounds("project-conversation-ses_master")
        .expect("named Project conversation entry");
    cx.simulate_click(conversation.center(), Default::default());
    assert_eq!(
        actions.borrow().as_slice(),
        &[Intent::OpenProjectConversation(target)]
    );
}

#[gpui::test]
fn project_home_reconnect_preserves_inbox_geometry_without_active_navigation(
    cx: &mut TestAppContext,
) {
    use ycoding_desktop::project_home::{Observation, Projection, Target};
    let mut state = projects_state();
    let ui::Read::Ready(projects) = &state.projects else {
        unreachable!()
    };
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/project-home.json")).unwrap();
    state.project_home.projection = Some(Projection {
        target: Target::for_group(&state, &projects.value[0], 5),
        refreshing: false,
        brief: Observation::default(),
        inbox: Observation {
            value: Some(ycoding_client::project::inbox(&fixture["detail"])),
            error: None,
        },
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (root, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    let inbox = cx.debug_bounds("project-inbox-open-0").unwrap();
    let conversation = cx.debug_bounds("project-conversation-ses_master").unwrap();
    cx.simulate_click(conversation.center(), Default::default());
    assert!(matches!(
        &actions.borrow()[..],
        [Intent::OpenProjectConversation(_)]
    ));
    actions.borrow_mut().clear();
    cx.simulate_keystrokes("enter");
    assert!(matches!(
        &actions.borrow()[..],
        [Intent::OpenProjectConversation(_)]
    ));
    actions.borrow_mut().clear();
    let focused = cx
        .update(|window, cx| window.focused(cx))
        .expect("conversation focus");
    cx.update(|_, cx| {
        root.update(cx, |workspace, cx| {
            workspace.state.connection.phase = ui::ConnectionPhase::Reconnecting;
            workspace.state.connection.generation += 1;
            cx.notify();
        })
    });
    assert_eq!(cx.debug_bounds("project-inbox-open-0"), Some(inbox));
    assert_eq!(
        cx.debug_bounds("project-conversation-ses_master"),
        Some(conversation)
    );
    assert_eq!(cx.update(|window, cx| window.focused(cx)), Some(focused));
    cx.simulate_keystrokes("enter");
    cx.simulate_click(inbox.center(), Default::default());
    assert!(actions.borrow().is_empty());
    cx.update(|_, cx| {
        root.update(cx, |workspace, cx| {
            workspace.state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 6,
                version: "new".into(),
                pid: 1,
            };
            if let ui::Read::Ready(projects) = &mut workspace.state.projects {
                projects.revision = 6;
            }
            cx.notify();
        })
    });
    cx.simulate_click(inbox.center(), Default::default());
    assert!(
        actions.borrow().is_empty(),
        "prior inbox is not actionable on the new revision"
    );
    cx.update(|_, cx| {
        root.update(cx, |workspace, cx| {
            let ui::Read::Ready(projects) = &workspace.state.projects else {
                unreachable!()
            };
            let target = Target::for_group(&workspace.state, &projects.value[0], 6);
            workspace
                .state
                .project_home
                .projection
                .as_mut()
                .unwrap()
                .target = target;
            cx.notify();
        })
    });
    cx.simulate_click(inbox.center(), Default::default());
    assert_eq!(
        actions.borrow().as_slice(),
        &[Intent::SelectSession {
            revision: 6,
            session_id: "ses_relay".into()
        }]
    );
}

#[gpui::test]
fn project_board_sections_collapse_independently(cx: &mut TestAppContext) {
    let mut state = projects_state();
    state.project_board = Some(ui::ProjectBoardRead {
        target: ui::ProjectBoardTarget {
            revision: 5,
            group_id: "cgrp_example".into(),
            group_revision: 2,
        },
        read: ui::Read::Ready(ui::ProjectBoard {
            tasks: vec![ui::ProjectBoardTask {
                id: "task_build".into(),
                session_id: "ses_master".into(),
                title: "Build".into(),
                state: "running".into(),
                owner_id: "ses_master".into(),
                dependencies: vec![],
                summary: None,
            }],
            nodes: vec![ui::ProjectBoardEntry {
                session_id: "ses_master".into(),
                text: "Owner · master".into(),
                parent_id: None,
            }],
            ..Default::default()
        }),
        open: true,
    });
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: Default::default(),
    });
    let toggle = cx
        .debug_bounds("swarm-lane-toggle-cgrp_example-working")
        .unwrap();
    assert!(cx.debug_bounds("swarm-task-working-0").is_some());
    cx.simulate_click(toggle.center(), Default::default());
    assert!(cx.debug_bounds("swarm-task-working-0").is_none());
    assert!(cx.debug_bounds("project-Owners-0").is_some());
    cx.simulate_click(toggle.center(), Default::default());
    assert!(cx.debug_bounds("swarm-task-working-0").is_some());
}

#[gpui::test]
fn project_delete_dispatches_the_confirmed_intent_for_that_project(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let state = projects_state();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    let sessions = cx.debug_bounds("project-sessions-cgrp_example").unwrap();
    cx.simulate_click(sessions.center(), Default::default());
    let delete = cx.debug_bounds("project-delete-cgrp_example").unwrap();
    cx.simulate_click(delete.center(), Default::default());
    assert_eq!(
        actions.borrow().as_slice(),
        &[Intent::DeleteProject {
            revision: 5,
            project: "cgrp_example".into(),
            name: "Build".into(),
        }],
    );
}

#[gpui::test]
fn new_project_opens_a_form_that_dispatches_nothing_until_filled(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let state = projects_state();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    assert!(cx.debug_bounds("projects-create-form").is_none());
    let new = cx.debug_bounds("projects-new").unwrap();
    cx.simulate_click(new.center(), Default::default());
    assert!(cx.debug_bounds("projects-create-form").is_some());

    let create = cx.debug_bounds("projects-create").unwrap();
    cx.simulate_click(create.center(), Default::default());
    assert!(actions.borrow().is_empty());

    let cancel = cx.debug_bounds("projects-create-cancel").unwrap();
    cx.simulate_click(cancel.center(), Default::default());
    assert!(actions.borrow().is_empty());
    assert!(cx.debug_bounds("projects-create-form").is_none());
}

#[gpui::test]
fn new_project_form_exposes_optional_outcome_field(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let state = projects_state();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    let new = cx.debug_bounds("projects-new").unwrap();
    cx.simulate_click(new.center(), Default::default());
    assert!(cx.debug_bounds("projects-create-form").is_some());
    assert!(cx.debug_bounds("projects-create-outcome").is_some());
}

#[gpui::test]
fn project_home_renders_optional_project_outcome_note(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let mut state = projects_state();
    if let ui::Read::Ready(projects) = &mut state.projects {
        projects.value[0].outcome = Some("Ship v3 desktop parity".into());
    }
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    assert!(cx.debug_bounds("project-home-outcome-note").is_some());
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
        removed: false,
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
    let more = cx.debug_bounds("team-options").unwrap().center();
    cx.simulate_click(more, Default::default());
    let tab = cx
        .debug_bounds("team-ops-views-subagents")
        .expect("Subagents tab");
    cx.simulate_click(tab.center(), Default::default());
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
    assert!(cx.debug_bounds("team-content").unwrap().contains(&first));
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
        removed: false,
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
    state.usage_query.ledger_quotas_open = true;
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
    let more = cx.debug_bounds("team-options").unwrap().center();
    cx.simulate_click(more, Default::default());
    let tab = cx
        .debug_bounds("team-ops-views-subagents")
        .expect("Subagents tab");
    cx.simulate_click(tab.center(), Default::default());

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

fn participant(session_id: &str, title: &str, state: &str) -> ui::Participant {
    ui::Participant {
        session_id: session_id.into(),
        title: title.into(),
        directory: format!("/synthetic/{session_id}"),
        state: state.into(),
    }
}

#[gpui::test]
fn projects_list_selects_a_project_into_the_detail_pane_by_click_and_arrow_keys(
    cx: &mut TestAppContext,
) {
    let mut state = projects_state();
    let ui::Read::Ready(projects) = &mut state.projects else {
        unreachable!()
    };
    projects.value[0].members = vec![participant("ses_member", "Member", "running")];
    projects.value.push(ui::ProjectGroup {
        id: "cgrp_docs".into(),
        name: "Docs".into(),
        outcome: None,
        revision: 1,
        active: false,
        master: participant("ses_docs", "Docs master", "idle"),
        members: Vec::new(),
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    let list = cx.debug_bounds("project-row-cgrp_example").unwrap();
    let detail = cx.debug_bounds("project-detail-cgrp_example").unwrap();
    assert!(
        detail.left() > list.right(),
        "the detail pane sits beside the list"
    );
    assert!(cx.debug_bounds("project-roster-ses_master").is_none());
    let sessions = cx.debug_bounds("project-sessions-cgrp_example").unwrap();
    cx.simulate_click(sessions.center(), Default::default());
    assert!(cx.debug_bounds("project-roster-ses_master").is_some());
    assert!(cx.debug_bounds("project-roster-ses_member").is_some());
    assert!(cx.debug_bounds("project-detail-cgrp_docs").is_none());

    let docs = cx.debug_bounds("project-row-cgrp_docs").unwrap();
    cx.simulate_click(docs.center(), Default::default());
    assert!(cx.debug_bounds("project-detail-cgrp_docs").is_some());
    assert!(cx.debug_bounds("project-detail-cgrp_example").is_none());
    assert!(cx.debug_bounds("project-roster-ses_docs").is_none());

    cx.simulate_keystrokes("up");
    assert!(cx.debug_bounds("project-detail-cgrp_example").is_some());
    cx.simulate_keystrokes("down");
    assert!(cx.debug_bounds("project-detail-cgrp_docs").is_some());
    assert_eq!(
        actions.borrow().as_slice(),
        &[
            Intent::SelectProject("cgrp_docs".into()),
            Intent::SelectProject("cgrp_example".into()),
            Intent::SelectProject("cgrp_docs".into()),
        ],
        "selection only requests a Project read"
    );
    let sessions = cx.debug_bounds("project-sessions-cgrp_docs").unwrap();
    cx.simulate_click(sessions.center(), Default::default());
    assert!(cx.debug_bounds("project-roster-ses_docs").is_some());
    let open = cx
        .debug_bounds("project-open-ses_docs")
        .expect("Open Session control");
    cx.simulate_click(open.center(), Default::default());
    assert_eq!(
        &actions.borrow()[3..],
        &[Intent::SelectSession {
            revision: 5,
            session_id: "ses_docs".into()
        }]
    );
}

#[gpui::test]
fn workspaces_list_selects_a_directory_and_shows_its_project_working_copies(
    cx: &mut TestAppContext,
) {
    let entry = |name: &str, project: &str, directory: &str, branch: Option<&str>| {
        let mut fields: std::collections::BTreeMap<String, ui::DisplayValue> = [
            ("projectID", ui::DisplayValue::Text(project.into())),
            ("directory", ui::DisplayValue::Text(directory.into())),
            (
                "worktree",
                ui::DisplayValue::Text("/synthetic/atlas".into()),
            ),
            ("available", ui::DisplayValue::Flag(true)),
            ("sessions", ui::DisplayValue::Number(2.)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        if let Some(branch) = branch {
            fields.insert("branch".to_owned(), ui::DisplayValue::Text(branch.into()));
        }
        ui::DisplayRow {
            title: name.into(),
            details: ui::DisplayValue::Fields(fields),
            session_id: None,
        }
    };
    let mut state = ui::State {
        page: ui::Page::Workspaces,
        ..Default::default()
    };
    state.connection.mode = Some(ui::Mode::Own);
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 5,
        version: "test".into(),
        pid: 1,
    };
    state.workspace = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: vec![
            entry(
                "Atlas",
                "prj_atlas",
                "/synthetic/atlas",
                Some("experience-parity"),
            ),
            entry("Guidebook", "prj_guide", "/synthetic/guidebook", None),
            entry(
                "Atlas notes",
                "prj_atlas",
                "/synthetic/atlas-notes",
                Some(""),
            ),
        ],
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    let coord_nav = cx
        .debug_bounds("workspace-coord-nav")
        .expect("Project coordination left nav");
    let hero = cx
        .debug_bounds("workspace-hero")
        .expect("Current workspace landscape hero card");
    let register = cx
        .debug_bounds("workspace-register")
        .expect("Registered workspaces list");
    let list = cx.debug_bounds("workspace-row-0").unwrap();
    let action_bar = cx
        .debug_bounds("workspace-actions")
        .expect("Workspace actions bar");
    assert!(
        hero.left() > coord_nav.right(),
        "Project coordination nav sits left of the hero card"
    );
    assert!(
        register.left() > coord_nav.right(),
        "Project coordination nav sits left of the workspace list"
    );
    assert!(
        register.top() >= hero.bottom(),
        "the workspace list sits below the landscape hero card"
    );
    assert!(
        action_bar.top() >= register.bottom(),
        "Add folder / New chat / New project sit beneath the workspace list"
    );
    assert!(
        cx.debug_bounds("workspace-detail-0").is_none(),
        "details and tracked copies start collapsed"
    );
    assert!(cx.debug_bounds("workspace-add-folder").is_some());
    assert!(cx.debug_bounds("workspace-new-chat").is_some());
    assert!(cx.debug_bounds("workspace-new-project").is_some());
    assert!(cx.debug_bounds("workspace-refresh").is_none());
    assert!(cx.debug_bounds("workspace-details-toggle").is_none());
    let more = cx.debug_bounds("workspace-more").unwrap();
    cx.simulate_click(more.center(), Default::default());
    assert!(cx.debug_bounds("workspace-refresh").is_some());

    let toggle = cx
        .debug_bounds("workspace-details-toggle")
        .expect("Workspace details disclosure toggle");
    cx.simulate_click(toggle.center(), Default::default());
    let detail = cx.debug_bounds("workspace-detail-0").unwrap();
    assert!(
        detail.top() >= list.bottom(),
        "details sit below the single-column list rather than splitting beside it"
    );
    assert!(cx.debug_bounds("workspace-copy-0").is_some());
    assert!(cx.debug_bounds("workspace-copy-2").is_some());
    assert!(cx.debug_bounds("workspace-copy-1").is_none());
    assert!(cx.debug_bounds("workspace-branch-0").is_some());
    assert!(cx.debug_bounds("workspace-owner-0").is_some());

    let guide = cx.debug_bounds("workspace-row-1").unwrap();
    cx.simulate_click(guide.center(), Default::default());
    assert!(cx.debug_bounds("workspace-detail-1").is_some());
    assert!(cx.debug_bounds("workspace-copy-1").is_some());
    assert!(cx.debug_bounds("workspace-copy-0").is_none());
    assert!(cx.debug_bounds("workspace-branch-1").is_none());
    assert!(cx.debug_bounds("workspace-owner-1").is_some());

    cx.simulate_keystrokes("down");
    assert!(cx.debug_bounds("workspace-detail-2").is_some());
    assert!(cx.debug_bounds("workspace-branch-2").is_none());
    assert!(cx.debug_bounds("workspace-owner-2").is_some());
    cx.simulate_keystrokes("up up");
    assert!(cx.debug_bounds("workspace-detail-0").is_some());
    assert!(actions.borrow().is_empty(), "selection reads nothing");

    cx.simulate_resize(gpui::size(px(950.), px(816.)));
    let coord_nav_950 = cx.debug_bounds("workspace-coord-nav").unwrap();
    let hero_950 = cx.debug_bounds("workspace-hero").unwrap();
    assert!(hero_950.left() > coord_nav_950.right());
    assert!(cx.debug_bounds("workspace-register").unwrap().top() >= hero_950.bottom());
}

#[gpui::test]
fn workspaces_actions_lead_with_a_filled_new_chat_and_each_invokes(cx: &mut TestAppContext) {
    struct CatalogView {
        state: ui::State,
        intents: Rc<RefCell<Vec<Intent>>>,
        add_folders: Rc<RefCell<usize>>,
        new_chats: Rc<RefCell<Vec<String>>>,
        screens: Rc<RefCell<Vec<usize>>>,
    }
    impl gpui::Render for CatalogView {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let intents = self.intents.clone();
            let add_folders = self.add_folders.clone();
            let new_chats = self.new_chats.clone();
            let screens = self.screens.clone();
            div().size_full().child(gpui_view::workspace_catalog(
                &self.state,
                Rc::new(move |intent| {
                    if !matches!(intent, Intent::ReadBranch { .. }) {
                        intents.borrow_mut().push(intent)
                    }
                }),
                None,
                gpui_view::WorkspaceActions {
                    add_folder: Some(Rc::new(move || *add_folders.borrow_mut() += 1)),
                    new_chat: Some(Rc::new(move |dir| new_chats.borrow_mut().push(dir))),
                    new_chat_location: false,
                    open_screen: Some(Rc::new(move |id| screens.borrow_mut().push(id))),
                },
                ycoding_desktop::presentation::shell_palette("dark", true),
            ))
        }
    }
    let entry = |name: &str, directory: &str| ui::DisplayRow {
        title: name.into(),
        details: ui::DisplayValue::Fields(
            [
                ("projectID", ui::DisplayValue::Text("prj_atlas".into())),
                ("directory", ui::DisplayValue::Text(directory.into())),
                (
                    "worktree",
                    ui::DisplayValue::Text("/synthetic/atlas".into()),
                ),
                ("branch", ui::DisplayValue::Text("experience-parity".into())),
                ("available", ui::DisplayValue::Flag(true)),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
        ),
        session_id: None,
    };
    let mut state = ui::State {
        page: ui::Page::Workspaces,
        ..Default::default()
    };
    state.connection.mode = Some(ui::Mode::Own);
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 7,
        version: "test".into(),
        pid: 1,
    };
    state.workspace = ui::Read::Ready(ui::AtRevision {
        revision: 7,
        value: vec![
            entry("Atlas", "/synthetic/atlas"),
            entry("Docs", "/synthetic/docs"),
        ],
    });
    let intents = Rc::new(RefCell::new(Vec::new()));
    let add_folders = Rc::new(RefCell::new(0usize));
    let new_chats = Rc::new(RefCell::new(Vec::new()));
    let screens = Rc::new(RefCell::new(Vec::new()));
    let view_intents = intents.clone();
    let view_add = add_folders.clone();
    let view_chats = new_chats.clone();
    let view_screens = screens.clone();
    let (_, cx) = cx.add_window_view(move |_, _| CatalogView {
        state,
        intents: view_intents,
        add_folders: view_add,
        new_chats: view_chats,
        screens: view_screens,
    });
    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    let palette = ycoding_desktop::presentation::shell_palette("dark", true);
    let more = cx.debug_bounds("workspace-more").unwrap();
    cx.simulate_click(more.center(), Default::default());
    let buttons = [
        "workspace-new-chat",
        "workspace-add-folder",
        "workspace-new-project",
        "workspace-refresh",
    ]
    .map(|id| cx.debug_bounds(id).unwrap());
    let filled_and_bordered = cx.update(|window, _| {
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        buttons.map(|button| {
            quads
                .iter()
                .filter(|quad| {
                    [
                        (quad.bounds.origin.x.0, button.origin.x),
                        (quad.bounds.origin.y.0, button.origin.y),
                        (quad.bounds.size.width.0, button.size.width),
                    ]
                    .into_iter()
                    .all(|(painted, laid_out)| (painted / scale - f32::from(laid_out)).abs() < 1.)
                })
                .fold((false, false), |(filled, bordered), quad| {
                    (
                        filled || quad.background == gpui::rgb(palette.accent_solid).into(),
                        bordered || quad.border_widths.top.0 > 0.,
                    )
                })
        })
    });
    assert_eq!(
        filled_and_bordered,
        [(true, false), (false, true), (false, true), (false, true)],
        "New chat alone is filled; Add folder, New project and Refresh are bordered"
    );
    let row_1 = cx.debug_bounds("workspace-row-1").unwrap();
    cx.simulate_click(row_1.center(), Default::default());

    let add_folder = cx.debug_bounds("workspace-add-folder").unwrap().center();
    cx.simulate_click(add_folder, Default::default());
    let new_chat = cx.debug_bounds("workspace-new-chat").unwrap().center();
    cx.simulate_click(new_chat, Default::default());
    let new_project = cx.debug_bounds("workspace-new-project").unwrap().center();
    cx.simulate_click(new_project, Default::default());
    let coord_84 = cx.debug_bounds("workspace-coord-84").unwrap().center();
    cx.simulate_click(coord_84, Default::default());
    let refresh = cx.debug_bounds("workspace-refresh").unwrap().center();
    cx.simulate_click(refresh, Default::default());

    assert_eq!(*add_folders.borrow(), 1);
    assert_eq!(
        new_chats.borrow().as_slice(),
        &["/synthetic/docs".to_owned()]
    );
    assert_eq!(screens.borrow().as_slice(), &[82, 84]);
    assert_eq!(intents.borrow().as_slice(), &[Intent::Refresh]);
}

#[gpui::test]
fn workspace_rows_are_flat_and_mark_the_current_and_the_unavailable_folder(
    cx: &mut TestAppContext,
) {
    struct Rows(ui::State);
    impl gpui::Render for Rows {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            div().size_full().child(gpui_view::workspace_catalog(
                &self.0,
                Rc::new(|_| {}),
                None,
                gpui_view::WorkspaceActions::default(),
                ycoding_desktop::presentation::shell_palette("dark", true),
            ))
        }
    }
    let row = |name: &str, available: bool| ui::DisplayRow {
        title: name.into(),
        details: ui::DisplayValue::Fields(
            [
                (
                    "directory",
                    ui::DisplayValue::Text(format!("/synthetic/{name}")),
                ),
                ("available", ui::DisplayValue::Flag(available)),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
        ),
        session_id: None,
    };
    let mut state = ui::State {
        page: ui::Page::Workspaces,
        ..Default::default()
    };
    state.connection.mode = Some(ui::Mode::Own);
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 7,
        version: "test".into(),
        pid: 1,
    };
    state.workspace = ui::Read::Ready(ui::AtRevision {
        revision: 7,
        value: vec![row("atlas", true), row("offline", false)],
    });
    let (_, cx) = cx.add_window_view(move |_, _| Rows(state));
    cx.simulate_resize(gpui::size(px(950.), px(816.)));

    let register = cx.debug_bounds("workspace-register").unwrap();
    let first = cx.debug_bounds("workspace-row-0").unwrap();
    assert_eq!(register.top(), first.top(), "no header sits above the rows");
    assert!(cx.debug_bounds("workspace-row-chevron-0").is_some());
    assert!(cx.debug_bounds("workspace-row-chevron-1").is_some());
    assert!(cx.debug_bounds("workspace-row-check-0").is_some());
    assert!(cx.debug_bounds("workspace-row-check-1").is_none());
    assert!(cx.debug_bounds("workspace-row-unavailable-0").is_none());
    assert!(cx.debug_bounds("workspace-row-unavailable-1").is_some());

    let second = cx.debug_bounds("workspace-row-1").unwrap();
    cx.simulate_click(second.center(), Default::default());
    assert!(cx.debug_bounds("workspace-row-check-1").is_some());
    assert!(cx.debug_bounds("workspace-row-check-0").is_none());
}

#[cfg(feature = "visual-fixture")]
#[test]
fn workbench_layout_and_window_survive_a_native_relaunch_and_reset_at_640x480_and_1360x860() {
    let executable = std::env::current_exe().expect("test executable");
    let fixture = executable
        .ancestors()
        .map(|directory| directory.join("examples/visual_scene"))
        .find(|example| example.is_file())
        .expect("build the fixture first: cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene");
    for viewport in ["640x480", "1360x860"] {
        let output = std::env::temp_dir().join(format!(
            "ycoding-workbench-journey-{}-{viewport}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&output);
        for phase in ["arrange", "relaunch"] {
            let run = std::process::Command::new(&fixture)
                .args(["--offscreen", "--workbench-journey"])
                .arg(&output)
                .arg(viewport)
                .output()
                .expect("run the workbench journey");
            assert!(
                run.status.success(),
                "{viewport} {phase}: {}{}",
                String::from_utf8_lossy(&run.stdout),
                String::from_utf8_lossy(&run.stderr)
            );
            let report: serde_json::Value = serde_json::from_slice(
                &std::fs::read(output.join(format!("{phase}.json"))).expect("journey report"),
            )
            .expect("journey report JSON");
            assert!(report["error"].is_null(), "{viewport} {phase}: {report}");
        }
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(output.join("relaunch.json")).unwrap()).unwrap();
        for result in ["relaunchRestores", "resetScoped"] {
            assert!(
                !report["results"][result].is_null(),
                "{viewport}: {result} missing"
            );
        }
        std::fs::remove_dir_all(&output).expect("remove the journey's temporary preferences");
    }
}

#[gpui::test]
fn team_shows_the_master_above_indented_children_in_aligned_single_line_columns(
    cx: &mut TestAppContext,
) {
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
        title: "Refactor session pagination".into(),
        directory: None,
        parent_id: None,
        origin: None,
        activity: 0,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: true,
        waiting: false,
    });
    let child = |name: &str, status: &str, tokens| ui::TeamChild {
        session_id: format!("ses_{name}"),
        title: format!("Own {name} work"),
        agent: Some(name.into()),
        status: status.into(),
        provider: Some("fixture-provider-with-a-long-name".into()),
        model: Some("fixture-model-with-a-long-name".into()),
        created: Some(1_000),
        updated: Some(61_000),
        tokens,
        ..Default::default()
    };
    state.team = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: ui::Team {
            session_id: "ses_master".into(),
            total: 2,
            active: 0,
            children: vec![
                child("first", "completed", Some(12_400)),
                child("second", "failed", None),
            ],
            ..Default::default()
        },
    });
    let (_, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: Rc::new(RefCell::new(Vec::new())),
    });
    let more = cx.debug_bounds("team-options").unwrap().center();
    cx.simulate_click(more, Default::default());
    let tab = cx
        .debug_bounds("team-ops-views-subagents")
        .expect("Subagents tab");
    cx.simulate_click(tab.center(), Default::default());
    cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(900.)));
    macro_rules! bounds {
        ($name:expr) => {{
            let name: String = $name.into();
            cx.debug_bounds(name.clone().leak())
                .unwrap_or_else(|| panic!("{name} is missing"))
        }};
    }
    let master = bounds!("team-master-row");
    let header = bounds!("team-table-columns");
    assert!(
        master.bottom() <= header.top(),
        "the master leads the family"
    );
    bounds!("team-chip-ses_master");
    for id in ["ses_first", "ses_second"] {
        let row = bounds!(&format!("team-child-{id}"));
        assert!(
            row.left() >= master.left() + gpui::px(16.),
            "{id} hangs under the master: {row:?} vs {master:?}"
        );
        let chip = bounds!(&format!("team-chip-{id}"));
        assert!(
            chip.size.height >= gpui::px(20.) && chip.size.height <= gpui::px(26.),
            "{id} status is a chip: {chip:?}"
        );
        assert!(chip.top() >= row.top() && chip.bottom() <= row.bottom());
        for column in ["assignment", "model", "elapsed", "tokens"] {
            let cell = bounds!(&format!("team-cell-{column}-{id}"));
            let label = bounds!(&format!("team-col-{column}"));
            assert!(
                (cell.left() - label.left()).abs() <= gpui::px(1.),
                "{id} {column} aligns with its header: {cell:?} vs {label:?}"
            );
            assert!(
                cell.size.height <= gpui::px(20.),
                "{id} {column} stays on one line: {cell:?}"
            );
        }
    }
}

fn reveal_and_click(cx: &mut gpui::VisualTestContext, selector: &'static str, height: f32) {
    for _ in 0..24 {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is offered"));
        let (top, bottom) = (f32::from(bounds.top()), f32::from(bounds.bottom()));
        if top >= 0. && bottom <= height {
            return cx.simulate_click(bounds.center(), Default::default());
        }
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(gpui::px(310.), gpui::px(height / 2.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(
                gpui::px(0.),
                gpui::px(height / 2. - (top + bottom) / 2.),
            )),
            ..Default::default()
        });
    }
    panic!("{selector} cannot be scrolled into the {height}px viewport");
}

#[gpui::test]
fn team_kill_shell_distinguishes_requested_accepted_failed_and_exited(cx: &mut TestAppContext) {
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
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    let team = |shell_status: &str| ui::Team {
        session_id: "ses_master".into(),
        total: 1,
        active: 1,
        children: vec![ui::TeamChild {
            session_id: "ses_first".into(),
            title: "Own first work".into(),
            agent: Some("first".into()),
            status: "running".into(),
            ..Default::default()
        }],
        shells: vec![ui::TeamShell {
            id: "sh_one".into(),
            owner_session_id: "ses_master".into(),
            status: shell_status.into(),
            directory: "/work/project".into(),
            pid: Some(42),
        }],
        ..Default::default()
    };
    state.team = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: team("running"),
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let output = actions.clone();
    let (view, cx) = cx.add_window_view(move |_, _| Workspace {
        state,
        actions: output,
    });
    let more = cx.debug_bounds("team-options").unwrap().center();
    cx.simulate_click(more, Default::default());
    let tab = cx
        .debug_bounds("team-ops-views-subagents")
        .expect("Subagents tab");
    cx.simulate_click(tab.center(), Default::default());
    cx.simulate_resize(gpui::size(gpui::px(620.), gpui::px(600.)));
    let shell = Target::Shell("sh_one".into());
    let kill = "team-kill-shell-sh_one";
    let label = |cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, _| match &view.state.team {
            ui::Read::Ready(team) => view.state.team_controls.label(&team.value, 5, &shell),
            _ => None,
        })
    };
    let step = |cx: &mut gpui::VisualTestContext,
                change: &dyn Fn(
        &mut ui::State,
    ) -> Option<ycoding_desktop::team_control::Command>| {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                let command = change(&mut view.state);
                cx.notify();
                command
            })
        })
    };

    assert!(label(cx).is_none());
    reveal_and_click(cx, kill, 600.);
    assert_eq!(
        actions.borrow()[..],
        [Intent::TeamControl {
            revision: 5,
            master_id: "ses_master".into(),
            target: shell.clone(),
        }]
    );
    reveal_and_click(cx, "team-cancel-ses_first", 600.);
    assert!(matches!(
        actions.borrow().last(),
        Some(Intent::TeamControl { revision: 5, master_id, target: Target::Subagent(child) }) if master_id == "ses_master" && child == "ses_first"
    ));

    let requested = |state: &mut ui::State| match &state.team {
        ui::Read::Ready(team) => {
            state
                .team_controls
                .request(&team.value, 5, Target::Shell("sh_one".into()))
        }
        _ => None,
    };
    let command = step(cx, &requested).expect("the application accepts the first request");
    assert_eq!(
        label(cx).as_deref(),
        Some("Kill requested. Waiting for the backend.")
    );
    assert!(
        cx.debug_bounds(kill).is_none(),
        "a pending kill cannot be sent again"
    );
    assert!(step(cx, &requested).is_none());

    step(cx, &|state| {
        assert!(state.team_controls.settle(&command, Outcome::Confirmed));
        None
    });
    assert_eq!(
        label(cx).as_deref(),
        Some("Kill accepted by the backend. Waiting for the reported state to change.")
    );
    assert!(
        cx.debug_bounds(kill).is_none(),
        "an accepted kill is not the shell exiting"
    );

    step(cx, &|state| {
        state.team = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: team("exited"),
        });
        if let ui::Read::Ready(team) = &state.team {
            state.team_controls.observe(&team.value, 5);
        }
        None
    });
    assert!(label(cx).is_none(), "the exited shell retires the request");
    assert!(
        cx.debug_bounds(kill).is_none(),
        "an exited shell offers no kill"
    );

    step(cx, &|state| {
        state.team = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: team("running"),
        });
        None
    });
    let retry = step(cx, &requested).expect("a shell that is running again can be requested");
    step(cx, &|state| {
        assert!(
            state
                .team_controls
                .settle(&retry, Outcome::Failed("Not sent: no connection.".into()))
        );
        None
    });
    assert_eq!(label(cx).as_deref(), Some("Not sent: no connection."));
    assert!(
        cx.debug_bounds(kill).is_some(),
        "a failed kill can be retried"
    );
}
