use std::collections::{BTreeMap, BTreeSet};

use gpui::{MouseButton, TestAppContext};

use super::*;
use crate::project_home::{
    Observation,
    controls::{
        FamilyWork, ProjectSubagent, ProjectTaskAction, ProjectWork, StoppedKey, StoppedTarget,
        WorkRead,
    },
};
use crate::team::ShellRecord;

struct ProjectHarness {
    state: ui::State,
    sent: Rc<RefCell<Vec<Intent>>>,
}

impl Render for ProjectHarness {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let sent = self.sent.clone();
        div().size_full().flex().flex_col().child(Page {
            jump: None,
            state: self.state.clone(),
            submit: crate::gpui_view::recorded::submit(&sent),
            palette: crate::presentation::shell_palette("studio", true),
        })
    }
}

fn fixture_state() -> ui::State {
    let mut state = ui::State {
        page: ui::Page::Projects,
        ..Default::default()
    };
    state.connection.generation = 1;
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 5,
        version: "fixture".into(),
        pid: 1,
    };
    let group_x = ui::ProjectGroup {
        id: "cgrp_x".into(),
        name: "Project X".into(),
        outcome: None,
        revision: 4,
        active: true,
        master: ui::Participant {
            session_id: "ses_a".into(),
            title: "Master A".into(),
            directory: "/work/x".into(),
            state: "running".into(),
        },
        members: vec![ui::Participant {
            session_id: "ses_b".into(),
            title: "Member B".into(),
            directory: "/work/x".into(),
            state: "running".into(),
        }],
    };
    let group_y = ui::ProjectGroup {
        id: "cgrp_y".into(),
        name: "Project Y".into(),
        outcome: None,
        revision: 2,
        active: true,
        master: ui::Participant {
            session_id: "ses_y".into(),
            title: "Master Y".into(),
            directory: "/work/y".into(),
            state: "running".into(),
        },
        members: Vec::new(),
    };
    state.project_home.selected = Some("cgrp_x".into());
    state.projects = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: vec![group_x.clone(), group_y.clone()],
    });
    state.project_home.controls.work.insert(
        "cgrp_x".into(),
        WorkRead {
            generation: 1,
            revision: 5,
            group_revision: 4,
            refreshing: false,
            work: Observation {
                value: Some(ProjectWork {
                    shortened: false,
                    running_partial: false,
                    families: vec![FamilyWork {
                        root_id: "ses_a".into(),
                        tasks: vec![ProjectSubagent {
                            run: 1,
                            root_id: "ses_a".into(),
                            session_id: "ses_sub_a".into(),
                            title: "Worker".into(),
                            state: "running".into(),
                            started_at: Some(100),
                            updated: Some(100),
                            agent: None,
                            model: None,
                        }],
                        shells: vec![ShellRecord {
                            id: "sh_a_run".into(),
                            owner_id: "ses_a".into(),
                            command: "cargo test".into(),
                            status: "running".into(),
                            started_at: 101.0,
                            completed_at: None,
                            cwd: Some("/work/x".into()),
                            shell: None,
                            pid: Some(101),
                            exit: None,
                            owner_agent: None,
                            owner_title: None,
                            project_id: Some("prj_shared".into()),
                        }],
                    }],
                }),
                error: None,
            },
        },
    );
    let key = StoppedKey {
        generation: 1,
        revision: 5,
        group_id: "cgrp_x".into(),
        group_revision: 4,
    };
    state.project_home.controls.stopped.insert(
        key,
        BTreeSet::from([StoppedTarget::Shell {
            root_id: "ses_a".into(),
            shell_id: "sh_a_run".into(),
            owner_id: "ses_a".into(),
            started_at: Some(101),
        }]),
    );
    state
}

#[gpui::test]
fn project_page_renders_live_counts_and_dispatches_scoped_stop_restart_remove_restore(
    cx: &mut TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view(|_, _| ProjectHarness {
        state: fixture_state(),
        sent: sent.clone(),
    });
    cx.run_until_parked();

    let stop = cx
        .debug_bounds("project-stop-cgrp_x")
        .expect("Stop tasks control on Project X");
    let restart = cx
        .debug_bounds("project-restart-cgrp_x")
        .expect("Restart tasks control on Project X");
    let remove = cx
        .debug_bounds("project-remove-list-cgrp_x")
        .expect("Remove from list control on Project X");
    assert!(
        cx.debug_bounds("project-running-count-cgrp_x").is_some(),
        "live running count badge on Project X"
    );

    cx.simulate_click(stop.center(), gpui::Modifiers::none());
    cx.simulate_click(restart.center(), gpui::Modifiers::none());
    cx.simulate_click(remove.center(), gpui::Modifiers::none());
    assert_eq!(
        &sent.borrow()[..],
        &[
            Intent::ControlProjectTasks {
                revision: 5,
                group_id: "cgrp_x".into(),
                group_revision: 4,
                action: ProjectTaskAction::Stop,
            },
            Intent::ControlProjectTasks {
                revision: 5,
                group_id: "cgrp_x".into(),
                group_revision: 4,
                action: ProjectTaskAction::Restart,
            },
            Intent::ControlProjectTasks {
                revision: 5,
                group_id: "cgrp_x".into(),
                group_revision: 4,
                action: ProjectTaskAction::Remove,
            },
        ]
    );

    sent.borrow_mut().clear();
    view.update(cx, |harness, cx| {
        harness
            .state
            .project_home
            .controls
            .remove_from_list("cgrp_x".into());
        harness.state.project_home.selected = Some("cgrp_y".into());
        cx.notify();
    });
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("project-detail-cgrp_y").is_some(),
        "sibling Project Y stays visible when Project X is removed"
    );
    let restore = cx
        .debug_bounds("project-restore-cgrp_x")
        .expect("Restore control for removed Project X");
    cx.simulate_mouse_down(restore.center(), MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_up(restore.center(), MouseButton::Left, gpui::Modifiers::none());
    assert_eq!(
        &sent.borrow()[..],
        &[Intent::RestoreProjectFromList("cgrp_x".into())]
    );
}

struct OverviewHarness {
    jump: Option<ProjectScreenTarget>,
    state: ui::State,
    sent: Rc<RefCell<Vec<Intent>>>,
}

impl Render for OverviewHarness {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let sent = self.sent.clone();
        let jump = self.jump.take();
        div().size_full().flex().flex_col().child(Page {
            jump,
            state: self.state.clone(),
            submit: crate::gpui_view::recorded::submit(&sent),
            palette: crate::presentation::shell_palette("studio", true),
        })
    }
}

struct TeamJumpHarness {
    state: ui::State,
    sent: Rc<RefCell<Vec<Intent>>>,
}

impl Render for TeamJumpHarness {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let sent = self.sent.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(crate::gpui_view::team_page::Page {
                jump: None,
                state: self.state.clone(),
                submit: crate::gpui_view::recorded::submit(&sent),
                palette: crate::presentation::shell_palette("studio", true),
                open_request: None,
            })
    }
}

#[gpui::test]
fn project_overview_renders_v3_cards_responsive_grid_and_detail_navigation(
    cx: &mut TestAppContext,
) {
    let mut state = fixture_state();
    state.project_home.controls.stopped.clear();
    if let Some(read) = state.project_home.controls.work.get_mut("cgrp_x")
        && let Some(work) = read.work.value.as_mut()
    {
        work.families.push(FamilyWork {
            root_id: "ses_b".into(),
            tasks: Vec::new(),
            shells: vec![ShellRecord {
                id: "sh_b_run".into(),
                owner_id: "ses_b".into(),
                command: "bun test".into(),
                status: "running".into(),
                started_at: 102.0,
                completed_at: None,
                cwd: Some("/work/x".into()),
                shell: None,
                pid: Some(102),
                exit: None,
                owner_agent: None,
                owner_title: None,
                project_id: Some("prj_shared".into()),
            }],
        });
    }
    state.project_home.controls.work.insert(
        "cgrp_y".into(),
        WorkRead {
            generation: 1,
            revision: 5,
            group_revision: 2,
            refreshing: false,
            work: Observation {
                value: Some(ProjectWork {
                    shortened: false,
                    running_partial: false,
                    families: vec![FamilyWork {
                        root_id: "ses_y".into(),
                        tasks: Vec::new(),
                        shells: vec![ShellRecord {
                            id: "sh_y_run".into(),
                            owner_id: "ses_y".into(),
                            command: "sleep 30".into(),
                            status: "running".into(),
                            started_at: 103.0,
                            completed_at: None,
                            cwd: Some("/work/y".into()),
                            shell: None,
                            pid: Some(103),
                            exit: None,
                            owner_agent: None,
                            owner_title: None,
                            project_id: Some("prj_y".into()),
                        }],
                    }],
                }),
                error: None,
            },
        },
    );

    let sent = Rc::new(RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view(|_, _| OverviewHarness {
        jump: Some(ProjectScreenTarget::Overview),
        state,
        sent: sent.clone(),
    });
    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    cx.run_until_parked();

    let grid = cx
        .debug_bounds("projects-overview-grid")
        .expect("v3 Projects overview grid must render on screen 07");
    let card_x = cx
        .debug_bounds("project-card-cgrp_x")
        .expect("Project X card in overview grid");
    let card_y = cx
        .debug_bounds("project-card-cgrp_y")
        .expect("Project Y card in overview grid");
    assert!(
        card_y.left() >= card_x.right(),
        "wide viewport must place two project cards side-by-side"
    );
    assert!(
        card_x.left() >= grid.left() && card_y.right() <= grid.right(),
        "cards must stay inside the overview grid bounds"
    );

    let shell_b = cx
        .debug_bounds("project-shell-cgrp_x-sh_b_run")
        .expect("member family shell row on Project X card");
    assert_eq!(grid.size.width, px(1020.));
    assert_eq!(card_y.left() - card_x.right(), px(15.));
    assert!((shell_b.size.height - px(69.)).abs() <= px(1.));
    cx.simulate_click(shell_b.center(), gpui::Modifiers::none());
    let team_btn = cx
        .debug_bounds("project-open-team-cgrp_x")
        .expect("Team button on Project X card");
    cx.simulate_click(team_btn.center(), gpui::Modifiers::none());
    assert_eq!(
        &sent.borrow()[..],
        &[
            Intent::OpenProjectTeam {
                revision: 5,
                group_id: "cgrp_x".into(),
                root_session_id: "ses_b".into(),
            },
            Intent::OpenProjectTeam {
                revision: 5,
                group_id: "cgrp_x".into(),
                root_session_id: "ses_a".into(),
            },
        ]
    );
    sent.borrow_mut().clear();

    cx.simulate_resize(gpui::size(px(760.), px(840.)));
    cx.run_until_parked();
    let narrow_x = cx
        .debug_bounds("project-card-cgrp_x")
        .expect("Project X card at narrow width");
    let narrow_y = cx
        .debug_bounds("project-card-cgrp_y")
        .expect("Project Y card at narrow width");
    assert!(
        narrow_y.top() >= narrow_x.bottom(),
        "narrow viewport must stack project cards vertically"
    );
    assert!(
        narrow_x.right() <= px(760.) && narrow_y.right() <= px(760.),
        "narrow cards must not overflow viewport width"
    );

    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    cx.run_until_parked();
    let open_home = cx
        .debug_bounds("project-open-home-cgrp_x")
        .expect("Project Home link on Project X card");
    cx.simulate_click(open_home.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        &sent.borrow()[..],
        &[
            Intent::SelectProject("cgrp_x".into()),
            Intent::ReadProjectBoard(ProjectBoardTarget {
                revision: 5,
                group_id: "cgrp_x".into(),
                group_revision: 4,
            }),
        ]
    );
    assert!(cx.debug_bounds("project-v3-banner-art").is_some());
    press(cx, "projects-more");
    assert!(
        cx.debug_bounds("project-detail-cgrp_x").is_some(),
        "clicking Project Home must open detail view"
    );
    let back = cx
        .debug_bounds("project-back-overview")
        .expect("All projects back button in detail view");
    cx.simulate_click(back.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("projects-overview-grid").is_some(),
        "All projects must return to v3 overview grid"
    );

    sent.borrow_mut().clear();
    let key = StoppedKey {
        generation: 1,
        revision: 5,
        group_id: "cgrp_x".into(),
        group_revision: 4,
    };
    view.update(cx, |harness, cx| {
        harness.state.project_home.controls.stopped.insert(
            key,
            BTreeSet::from([StoppedTarget::Shell {
                root_id: "ses_a".into(),
                shell_id: "sh_a_run".into(),
                owner_id: "ses_a".into(),
                started_at: Some(101),
            }]),
        );
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("project-stop-cgrp_x").is_none(),
        "overview card swaps Stop tasks for Restart tasks in place"
    );
    let restart = cx
        .debug_bounds("project-restart-cgrp_x")
        .expect("Restart tasks button on overview card");
    cx.simulate_click(restart.center(), gpui::Modifiers::none());
    assert_eq!(
        &sent.borrow()[..],
        &[Intent::ControlProjectTasks {
            revision: 5,
            group_id: "cgrp_x".into(),
            group_revision: 4,
            action: ProjectTaskAction::Restart,
        }]
    );
}

#[gpui::test]
fn team_page_applies_project_team_jump_even_before_chat_session_loads(cx: &mut TestAppContext) {
    let mut state = fixture_state();
    state.page = ui::Page::Team;
    state.chat.selected_session = Some("ses_b".into());
    state.chat.session = None;
    state
        .project_home
        .record_team_jump(1, "cgrp_x".into(), "ses_b".into());
    state.team = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: ui::Team {
            session_id: "ses_b".into(),
            children: Vec::new(),
            shells: vec![ui::TeamShell {
                id: "sh_b_run".into(),
                owner_session_id: "ses_b".into(),
                status: "running".into(),
                directory: "/work/x".into(),
                pid: Some(102),
            }],
            ..Default::default()
        },
    });
    state.team_shell_records = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: vec![ShellRecord {
            id: "sh_b_run".into(),
            owner_id: "ses_b".into(),
            command: "bun test".into(),
            status: "running".into(),
            started_at: 102.0,
            completed_at: None,
            cwd: Some("/work/x".into()),
            shell: None,
            pid: Some(102),
            exit: None,
            owner_agent: None,
            owner_title: None,
            project_id: Some("prj_shared".into()),
        }],
    });

    let sent = Rc::new(RefCell::new(Vec::new()));
    let (_, cx) = cx.add_window_view(|_, _| TeamJumpHarness {
        state,
        sent: sent.clone(),
    });
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("team-read-status").is_none(),
        "Team page must render jumped family immediately even before chat.session finishes loading"
    );
    assert!(
        cx.debug_bounds("team-filters-clear").is_some(),
        "Project filter must be active after jumping from a Project card"
    );
}

#[gpui::test]
fn project_members_excludes_other_projects_and_keeps_detach_disabled_when_busy(
    cx: &mut TestAppContext,
) {
    let mut state = fixture_state();
    let session_row = |id: &str| ui::SessionRow {
        id: id.into(),
        title: id.into(),
        directory: Some("/work/x".into()),
        parent_id: None,
        origin: None,
        activity: 1,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    };
    state.sessions = ui::Read::Ready(ui::AtRevision {
        revision: 5,
        value: ui::SessionPage {
            items: vec![
                session_row("ses_a"),
                session_row("ses_b"),
                session_row("ses_y"),
                session_row("ses_free"),
            ],
            next: None,
        },
    });
    let ui::Read::Ready(projects) = &state.projects else {
        unreachable!()
    };
    let eligible: Vec<&str> = eligible_attach_sessions(&state, &projects.value[0])
        .into_iter()
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(
        eligible,
        vec!["ses_free"],
        "sessions owned by another Project must not be offered for attach"
    );

    state.project_busy = true;
    let sent = Rc::new(RefCell::new(Vec::new()));
    let (_, cx) = cx.add_window_view(|_, _| OverviewHarness {
        jump: Some(ProjectScreenTarget::Members),
        state,
        sent: sent.clone(),
    });
    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    cx.run_until_parked();

    assert!(cx.debug_bounds("project-v3-open-master").is_some());
    press(cx, "projects-more");
    assert!(
        cx.debug_bounds("project-open-ses_a").is_some(),
        "Master row must expose Open action"
    );
    assert!(
        cx.debug_bounds("project-open-ses_b").is_some(),
        "Member row must expose Open action"
    );
    let detach = cx
        .debug_bounds("project-detach-ses_b")
        .expect("Detach button must stay rendered while busy so rows do not shift");
    cx.simulate_click(detach.center(), gpui::Modifiers::none());
    assert!(
        sent.borrow().is_empty(),
        "Detach must not dispatch while project_busy is true"
    );
}

#[gpui::test]
fn project_settings_refreshes_on_workspace_load_and_blocks_stale_toggles(cx: &mut TestAppContext) {
    let mut state = fixture_state();
    state.workspace = ui::Read::Loading;
    let sent = Rc::new(RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view(|_, _| OverviewHarness {
        jump: Some(ProjectScreenTarget::Settings),
        state,
        sent: sent.clone(),
    });
    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    cx.run_until_parked();

    let workspace_row = ui::DisplayRow {
        title: "Project X".into(),
        session_id: None,
        details: DisplayValue::Fields(BTreeMap::from([
            ("id".into(), DisplayValue::Text("cgrp_x".into())),
            (
                "settings".into(),
                DisplayValue::Fields(BTreeMap::from([
                    ("concurrency".into(), DisplayValue::Number(3.)),
                    (
                        "delegatedDecisions".into(),
                        DisplayValue::Fields(BTreeMap::from([(
                            "categories".into(),
                            DisplayValue::List(vec![DisplayValue::Text("permission".into())]),
                        )])),
                    ),
                ])),
            ),
        ])),
    };
    view.update(cx, |harness, cx| {
        harness.state.workspace = ui::Read::Ready(ui::AtRevision {
            revision: 5,
            value: vec![workspace_row],
        });
        cx.notify();
    });
    cx.run_until_parked();

    press(cx, "projects-more");
    let save = cx
        .debug_bounds("project-settings-save-delegation-cgrp_x")
        .expect("Save delegation button in Settings");
    cx.simulate_click(save.center(), gpui::Modifiers::none());
    assert_eq!(
        &sent.borrow()[..],
        &[Intent::UpdateProject {
            revision: 5,
            project: "cgrp_x".into(),
            name: None,
            master_session_id: None,
            members: None,
            concurrency: None,
            delegated_decisions: Some(DelegatedDecisions {
                categories: vec![DecisionCategory::Permission],
                actions: None,
                resources: None,
                expires_at: None,
            }),
        }],
        "settings state must refresh when workspace settings finish loading"
    );

    sent.borrow_mut().clear();
    view.update(cx, |harness, cx| {
        harness.state.project_busy = true;
        cx.notify();
    });
    cx.run_until_parked();

    let question = cx
        .debug_bounds("project-settings-cat-question-cgrp_x")
        .expect("Question category toggle");
    cx.simulate_click(question.center(), gpui::Modifiers::none());
    let save_busy = cx
        .debug_bounds("project-settings-save-delegation-cgrp_x")
        .expect("Save delegation button while busy");
    cx.simulate_click(save_busy.center(), gpui::Modifiers::none());
    assert!(
        sent.borrow().is_empty(),
        "Save delegation must not dispatch while busy"
    );

    view.update(cx, |harness, cx| {
        harness.state.project_busy = false;
        cx.notify();
    });
    cx.run_until_parked();
    let save_after = cx
        .debug_bounds("project-settings-save-delegation-cgrp_x")
        .expect("Save delegation button after busy clears");
    cx.simulate_click(save_after.center(), gpui::Modifiers::none());
    assert_eq!(
        &sent.borrow()[..],
        &[Intent::UpdateProject {
            revision: 5,
            project: "cgrp_x".into(),
            name: None,
            master_session_id: None,
            members: None,
            concurrency: None,
            delegated_decisions: Some(DelegatedDecisions {
                categories: vec![DecisionCategory::Permission],
                actions: None,
                resources: None,
                expires_at: None,
            }),
        }],
        "category toggle clicked while busy must not mutate delegation state"
    );
}

#[gpui::test]
fn swarm_board_stays_in_execution_when_stale_and_scopes_owner_open_to_roster(
    cx: &mut TestAppContext,
) {
    let mut stale = fixture_state();
    stale.project_home.catalog_error = Some("Catalog stale".into());
    let sent = Rc::new(RefCell::new(Vec::new()));
    let (_, cx) = cx.add_window_view(|_, _| OverviewHarness {
        jump: Some(ProjectScreenTarget::SwarmBoard),
        state: stale,
        sent: sent.clone(),
    });
    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    cx.run_until_parked();

    press(cx, "projects-more");
    assert!(
        cx.debug_bounds("project-execution-scroll").is_some(),
        "Swarm board jump must stay in execution view when catalog is stale"
    );
    assert!(
        cx.debug_bounds("project-home-outcome").is_none(),
        "Swarm board jump must not silently fall back to Project Home when stale"
    );

    let mut ready = fixture_state();
    ready.project_board = Some(ui::ProjectBoardRead {
        target: ProjectBoardTarget {
            revision: 5,
            group_id: "cgrp_x".into(),
            group_revision: 4,
        },
        read: Read::Ready(ui::ProjectBoard {
            nodes: vec![
                ui::ProjectBoardEntry {
                    session_id: "ses_a".into(),
                    text: "Lead · master · running".into(),
                    parent_id: None,
                },
                ui::ProjectBoardEntry {
                    session_id: "ses_b".into(),
                    text: "Member B · member · running".into(),
                    parent_id: Some("ses_a".into()),
                },
            ],
            tasks: vec![
                ui::ProjectBoardTask {
                    id: "task_build".into(),
                    session_id: "ses_a".into(),
                    title: "Fix build · blocked · Owner ses_a".into(),
                    state: "running".into(),
                    owner_id: "ses_b".into(),
                    dependencies: vec![],
                    summary: Some("summary · Owner ses_a".into()),
                },
                ui::ProjectBoardTask {
                    id: "task_external".into(),
                    session_id: "ses_y".into(),
                    title: "External task".into(),
                    state: "running".into(),
                    owner_id: "ses_y".into(),
                    dependencies: vec![],
                    summary: None,
                },
            ],
            handoffs: Vec::new(),
            reviews: Vec::new(),
        }),
        open: true,
    });
    let sent_board = Rc::new(RefCell::new(Vec::new()));
    let (_, cx) = cx.add_window_view(|_, _| OverviewHarness {
        jump: Some(ProjectScreenTarget::SwarmBoard),
        state: ready,
        sent: sent_board.clone(),
    });
    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("project-v3-owner-0").is_some());
    press(cx, "projects-more");

    let open_b = cx
        .debug_bounds("swarm-task-open-task_build")
        .expect("roster member task must expose Open owner action");
    assert!(
        cx.debug_bounds("swarm-task-open-task_external").is_none(),
        "external session outside Project roster must not expose Open owner action"
    );
    let node = cx.debug_bounds("project-Owners-1").expect("member row");
    assert!(node.size.width > px(0.));
    assert!(
        cx.debug_bounds("project-Owners-open-1").is_some(),
        "owner navigation must use the node Session, not its display title"
    );
    cx.simulate_click(open_b.center(), gpui::Modifiers::none());
    assert_eq!(
        &sent_board.borrow()[..],
        &[Intent::SelectSession {
            revision: 5,
            session_id: "ses_b".into(),
        }]
    );
    let task = cx.debug_bounds("swarm-task-session-task_build").unwrap();
    cx.simulate_click(task.center(), gpui::Modifiers::none());
    assert!(
        matches!(sent_board.borrow().last(),Some(Intent::SelectSession{revision:5,session_id}) if session_id=="ses_a")
    );
    assert!(
        cx.debug_bounds("swarm-task-session-task_external")
            .is_none()
    );
}

struct ReconnectHarness {
    state: ui::State,
    sent: Rc<RefCell<Vec<Intent>>>,
    jump: Option<ProjectScreenTarget>,
}

impl Render for ReconnectHarness {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let sent = self.sent.clone();
        div().size_full().flex().flex_col().child(Page {
            jump: self.jump,
            state: self.state.clone(),
            submit: crate::gpui_view::recorded::submit(&sent),
            palette: crate::presentation::shell_palette("studio", true),
        })
    }
}

fn press(cx: &mut gpui::VisualTestContext, id: &'static str) {
    let bounds = cx.debug_bounds(id).expect(id);
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn member_changes_are_off_with_the_reason_while_reconnecting_and_work_afterwards(
    cx: &mut TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view(|_, _| ReconnectHarness {
        state: fixture_state(),
        sent: sent.clone(),
        jump: Some(ProjectScreenTarget::Members),
    });
    cx.run_until_parked();
    press(cx, "project-v3-new-member");
    assert!(cx.debug_bounds("project-reconnecting").is_none());

    view.update(cx, |harness, cx| {
        harness.state.connection.phase = ui::ConnectionPhase::Reconnecting;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("project-reconnecting").is_some());
    press(cx, "project-v3-detach-0");
    press(cx, "project-v3-create-member");
    assert_eq!(sent.borrow().len(), 0);
    assert!(cx.debug_bounds("project-v3-create-member").is_some());

    view.update(cx, |harness, cx| {
        harness.state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "fixture".into(),
            pid: 1,
        };
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("project-reconnecting").is_none());
    press(cx, "project-v3-detach-0");
    press(cx, "project-v3-create-member");
    assert_eq!(sent.borrow().len(), 2);
}

#[gpui::test]
fn the_new_project_form_stays_while_reconnecting_and_creates_nothing(cx: &mut TestAppContext) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view(|_, _| ReconnectHarness {
        state: fixture_state(),
        sent: sent.clone(),
        jump: None,
    });
    cx.run_until_parked();
    press(cx, "projects-new");
    assert!(cx.debug_bounds("projects-create").is_some());

    view.update(cx, |harness, cx| {
        harness.state.connection.phase = ui::ConnectionPhase::Reconnecting;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("project-reconnecting").is_some());
    press(cx, "projects-create");
    assert!(
        sent.borrow()
            .iter()
            .all(|intent| !matches!(intent, Intent::CreateProject { .. }))
    );
    assert!(cx.debug_bounds("projects-create").is_some());
}

#[gpui::test]
fn a_rejected_member_change_keeps_the_form_says_why_and_closes_once_it_works(
    cx: &mut TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view(|_, _| ReconnectHarness {
        state: fixture_state(),
        sent: sent.clone(),
        jump: Some(ProjectScreenTarget::Members),
    });
    cx.run_until_parked();
    press(cx, "project-v3-new-member");
    press(cx, "project-v3-create-member");
    assert_eq!(sent.borrow().len(), 1);
    assert!(cx.debug_bounds("project-v3-create-member").is_some());

    view.update(cx, |harness, cx| {
        harness.state.project_changes.failure =
            Some("The Project change was not saved. Synthetic refusal.".into());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("project-change-failure").is_some());
    press(cx, "project-v3-create-member");
    assert_eq!(sent.borrow().len(), 2);
    assert_eq!(sent.borrow()[0], sent.borrow()[1]);

    view.update(cx, |harness, cx| {
        harness.state.project_changes.failure = None;
        harness
            .state
            .project_changes
            .record(&ui::ProjectRequest::Add("cgrp_x".into()), true);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("project-change-failure").is_none());
    assert!(cx.debug_bounds("project-v3-create-member").is_none());
}

#[gpui::test]
fn a_removal_refused_for_running_work_offers_stop_and_remove_for_that_member(
    cx: &mut TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view(|_, _| ReconnectHarness {
        state: fixture_state(),
        sent: sent.clone(),
        jump: Some(ProjectScreenTarget::Members),
    });
    cx.run_until_parked();
    let refuse = |cx: &mut gpui::VisualTestContext, reason: &str| {
        view.update(cx, |harness, cx| {
            harness.state.project_changes.failure = Some(reason.into());
            harness.state.project_changes.stoppable = Some(("cgrp_x".into(), "ses_member".into()));
            cx.notify();
        });
        cx.run_until_parked();
    };
    refuse(
        cx,
        "Not sent: Session ses_member is not a member of this Project",
    );
    assert!(cx.debug_bounds("project-stop-and-remove").is_none());

    refuse(
        cx,
        "Not sent: Session ses_member was not removed from the Project because work is running now. Use Stop and remove, or interrupt and cancel it first: Session ses_member is executing.",
    );
    press(cx, "project-stop-and-remove");
    assert_eq!(
        *sent.borrow(),
        vec![Intent::ChangeMember {
            revision: 5,
            change: ui::MemberChange::StopAndDetach {
                project: "cgrp_x".into(),
                session_id: "ses_member".into(),
            },
        }]
    );
}

#[gpui::test]
fn own_reply_a_refused_member_form_stays_open_when_another_change_succeeds(
    cx: &mut TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view(|_, _| ReconnectHarness {
        state: fixture_state(),
        sent: sent.clone(),
        jump: Some(ProjectScreenTarget::Members),
    });
    cx.run_until_parked();
    press(cx, "project-v3-new-member");
    press(cx, "project-v3-create-member");
    assert_eq!(sent.borrow().len(), 1);

    view.update(cx, |harness, cx| {
        harness
            .state
            .project_changes
            .record(&ui::ProjectRequest::Add("cgrp_x".into()), false);
        cx.notify();
    });
    cx.run_until_parked();
    view.update(cx, |harness, cx| {
        harness
            .state
            .project_changes
            .record(&ui::ProjectRequest::Update("cgrp_x".into()), true);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("project-v3-create-member").is_some());
}

struct NewProjectHarness(ui::State);

impl Render for NewProjectHarness {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().flex().flex_col().child(Page {
            jump: Some(ProjectScreenTarget::NewProject),
            state: self.0.clone(),
            submit: Rc::new(|_| {}),
            palette: crate::presentation::shell_palette("studio", true),
        })
    }
}

#[gpui::test]
fn the_new_project_form_is_shown_without_the_register_under_it(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| NewProjectHarness(fixture_state()));
    assert!(cx.debug_bounds("projects-create-form").is_some());
    assert!(cx.debug_bounds("projects-register").is_none());
}

#[test]
fn a_running_command_list_with_gaps_is_never_counted_exactly() {
    let complete = ProjectWork {
        families: Vec::new(),
        shortened: true,
        running_partial: false,
    };
    assert_eq!(complete.running_label(), "0 running");
    let partial = ProjectWork {
        running_partial: true,
        ..complete
    };
    assert_eq!(partial.running_label(), "0+ running");
}

#[gpui::test]
fn project_overview_says_when_the_command_list_is_shortened(cx: &mut TestAppContext) {
    let mut state = fixture_state();
    state
        .project_home
        .controls
        .work
        .get_mut("cgrp_x")
        .and_then(|read| read.work.value.as_mut())
        .expect("Project X work")
        .shortened = true;
    let (_, cx) = cx.add_window_view(|_, _| OverviewHarness {
        jump: Some(ProjectScreenTarget::Overview),
        state,
        sent: Rc::new(RefCell::new(Vec::new())),
    });
    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("project-commands-shortened-cgrp_x")
            .is_some(),
        "shortened note on Project X"
    );
}

#[gpui::test]
fn a_project_card_asks_for_the_branch_of_its_master_session(cx: &mut TestAppContext) {
    let mut state = fixture_state();
    state.project_home.overview = true;
    let ui::Read::Ready(projects) = &state.projects else {
        panic!("the fixture lists its projects");
    };
    let masters: Vec<(u64, String)> = projects
        .value
        .iter()
        .map(|group| (5, group.master.session_id.clone()))
        .collect();
    let sent = Rc::new(RefCell::new(Vec::new()));
    let recorded = sent.clone();
    let (_, cx) = cx.add_window_view(move |_, _| ProjectHarness {
        state,
        sent: recorded,
    });
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    cx.run_until_parked();
    let reads = crate::gpui_view::recorded::branch_reads();
    assert!(
        !masters.is_empty() && masters.iter().all(|read| reads.contains(read)),
        "{reads:?}"
    );
    assert!(sent.borrow().is_empty());
}

#[gpui::test]
fn project_home_reads_the_board_once_without_opening_it(cx: &mut gpui::TestAppContext) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let (_, cx) = cx.add_window_view(|_, _| OverviewHarness {
        jump: Some(ProjectScreenTarget::Home),
        state: fixture_state(),
        sent: sent.clone(),
    });
    cx.simulate_resize(gpui::size(px(1280.), px(840.)));
    cx.run_until_parked();
    let reads = sent
        .borrow()
        .iter()
        .filter(|intent| matches!(intent, Intent::ReadProjectBoard(_)))
        .count();
    assert_eq!(reads, 1, "{:?}", sent.borrow());
    assert!(
        !sent
            .borrow()
            .iter()
            .any(|intent| matches!(intent, Intent::ToggleProjectBoard(_)))
    );
}
