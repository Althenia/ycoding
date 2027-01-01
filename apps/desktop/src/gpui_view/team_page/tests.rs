use super::*;
use std::cell::RefCell;

struct Workspace {
    state: ui::State,
    jump: Option<usize>,
    theme: &'static str,
    sent: Rc<RefCell<Vec<Intent>>>,
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let sent = self.sent.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(crate::gpui_view::workspace_rows(
                &self.state,
                crate::gpui_view::recorded::submit(&sent),
                self.jump.take(),
                None,
                None,
                crate::presentation::shell_palette(self.theme, true),
                false,
            ))
    }
}

fn workspace(jump: usize, sent: Rc<RefCell<Vec<Intent>>>) -> Workspace {
    let mut state = ui::State {
        page: ui::Page::Team,
        ..Default::default()
    };
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 7,
        version: "fixture".into(),
        pid: 5,
    };
    state.chat.selected_session = Some("ses_root".into());
    state.chat.session = Some(ui::SessionRow {
        id: "ses_root".into(),
        title: "Release".into(),
        directory: Some("/repo".into()),
        parent_id: None,
        origin: None,
        activity: 1,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: true,
        waiting: false,
    });
    state.team = Read::Ready(ui::AtRevision {
        revision: 7,
        value: Team {
            session_id: "ses_root".into(),
            total: 2,
            active: 1,
            children: vec![
                ui::TeamChild {
                    session_id: "ses_other".into(),
                    run: Some(1),
                    title: "Write docs".into(),
                    agent: Some("Author".into()),
                    status: "running".into(),
                    ..Default::default()
                },
                ui::TeamChild {
                    session_id: "ses_owner".into(),
                    run: Some(1),
                    title: "Build".into(),
                    agent: Some("Builder".into()),
                    status: "completed".into(),
                    ..Default::default()
                },
            ],
            shells: vec![ui::TeamShell {
                id: "sh_build".into(),
                owner_session_id: "ses_owner".into(),
                status: "running".into(),
                directory: "/repo".into(),
                pid: Some(45),
            }],
            ..Default::default()
        },
    });
    state.team_shell_records = Read::Ready(ui::AtRevision { revision: 7, value: vec![team::parse_shell_record(&serde_json::json!({"id":"sh_build","ownerID":"ses_owner","status":"running","command":"make release","pid":45,"startedAt":1000,"cwd":"/repo"})).unwrap()] });
    Workspace {
        state,
        jump: Some(jump),
        theme: "dark",
        sent,
    }
}

fn click(cx: &mut gpui::VisualTestContext, id: &'static str) {
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    cx.simulate_click(bounds.center(), Default::default());
}

#[gpui::test]
fn team_tree_running_shell_retains_stopped_parent_and_opens_its_owner(
    cx: &mut gpui::TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let input = workspace(8, sent.clone());
    let (_, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    click(cx, "team-options");
    click(cx, "team-filter-state-toggle");
    click(cx, "team-filter-state-active");
    let agent = cx
        .debug_bounds("tree-agent-detail-ses_owner")
        .expect("stopped owner remains");
    let shell = cx
        .debug_bounds("shell-open-output-sh_build")
        .expect("owned running process");
    assert_eq!(shell.left() - agent.left(), px(54.));
    assert_eq!(agent.size.height, px(87.));
    assert!(shell.top() >= agent.bottom(), "{agent:?} → {shell:?}");
    click(cx, "shell-open-output-sh_build");
    assert!(
        matches!(&sent.borrow()[..], [Intent::LoadTeamShellOutput { revision: 7, owner_id, shell_id, cursor: 0, limit: 16384 }] if owner_id == "ses_owner" && shell_id == "sh_build")
    );
    click(cx, "team-shell-open-owner-sh_build");
    click(cx, "team-detail-open-ses_owner");
    assert!(
        matches!(sent.borrow().last(), Some(Intent::OpenTeamChild {revision: 7, master_id, child_id}) if master_id == "ses_root" && child_id == "ses_owner")
    );
}

#[gpui::test]
fn team_output_follows_ordered_pages_keeps_scrollback_on_error_and_rejects_replaced_process(
    cx: &mut gpui::TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let input = workspace(12, sent.clone());
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    assert_eq!(
        sent.borrow().len(),
        1,
        "opening output loads exactly one page"
    );
    let update = |cx: &mut gpui::VisualTestContext, value| {
        view.update(cx, |w, cx| {
            w.state.team_shell_output = Some(("sh_build".into(), value));
            cx.notify();
        });
        cx.run_until_parked();
    };
    update(
        cx,
        Read::Ready(team::ShellOutputPage {
            output: "test\n".repeat(100),
            cursor: 500,
            size: 900,
            truncated: false,
        }),
    );
    assert!(
        matches!(sent.borrow().last(),Some(Intent::LoadTeamShellOutput{cursor:500,owner_id,..}) if owner_id=="ses_owner")
    );
    let pane = cx.debug_bounds("team-shell-output-pane").unwrap();
    assert!(pane.bottom() <= px(936.), "{pane:?}");
    cx.simulate_event(gpui::ScrollEvent {
        position: pane.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(250.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-shell-output-tail").unwrap().bottom() > pane.bottom());
    update(cx, Read::Failed("Lost stream".into()));
    assert!(cx.debug_bounds("team-shell-output-error").is_some());
    assert!(cx.debug_bounds("team-shell-output-pane").is_some());
    click(cx, "team-shell-output-load-sh_build");
    assert_eq!(sent.borrow().len(), 3);
    update(
        cx,
        Read::Ready(team::ShellOutputPage {
            output: "more\n".repeat(80),
            cursor: 900,
            size: 900,
            truncated: false,
        }),
    );
    assert!(
        cx.debug_bounds("team-shell-output-tail").unwrap().bottom()
            > cx.debug_bounds("team-shell-output-pane").unwrap().bottom()
    );
    click(cx, "team-shell-output-latest-sh_build");
    let pane = cx.debug_bounds("team-shell-output-pane").unwrap();
    let tail = cx.debug_bounds("team-shell-output-tail").unwrap();
    assert!(pane.bottom() >= tail.bottom() && pane.top() < tail.bottom());
    view.update(cx, |w, cx| {
        let Read::Ready(data) = &mut w.state.team else {
            unreachable!()
        };
        data.value.shells[0].owner_session_id = "ses_other".into();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-shell-output-pane").is_none());
    assert!(cx.debug_bounds("team-shell-detail-stop-sh_build").is_none());
    assert_eq!(
        sent.borrow().len(),
        3,
        "no read or stop against a reused PID"
    );
}

#[gpui::test]
fn team_shell_exit_drains_final_bytes_stops_following_and_keeps_the_owner_link(
    cx: &mut gpui::TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let input = workspace(12, sent.clone());
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    let detail = cx.debug_bounds("team-detail-scroll").unwrap();
    assert_eq!(detail.size.width, px(358.));
    let list = cx.debug_bounds("shell-open-output-sh_build").unwrap();
    assert!(list.right() <= detail.left());
    let read = |cx: &mut gpui::VisualTestContext, output: &str, cursor| {
        view.update(cx, |w, cx| {
            w.state.team_shell_output = Some((
                "sh_build".into(),
                Read::Ready(team::ShellOutputPage {
                    output: output.into(),
                    cursor,
                    size: cursor,
                    truncated: false,
                }),
            ));
            cx.notify();
        });
        cx.run_until_parked();
    };
    read(cx, "one", 3);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(matches!(
        &sent.borrow()[..],
        [_, Intent::LoadTeamShellOutput { cursor: 3, .. }]
    ));
    read(cx, "two", 6);
    view.update(cx, |w, cx| {
        let Read::Ready(data) = &mut w.state.team else {
            unreachable!()
        };
        data.value.shells[0].status = "exited".into();
        let Read::Ready(records) = &mut w.state.team_shell_records else {
            unreachable!()
        };
        records.value[0].status = "exited".into();
        records.value[0].completed_at = Some(4000.);
        records.value[0].exit = Some(1.);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(matches!(
        &sent.borrow()[..],
        [_, _, Intent::LoadTeamShellOutput { cursor: 6, .. }]
    ));
    read(cx, "end", 9);
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert_eq!(sent.borrow().len(), 3);
    assert!(cx.debug_bounds("team-shell-detail-stop-sh_build").is_none());
    assert!(cx.debug_bounds("team-shell-exit-sh_build-1").is_some());
    assert!(cx.debug_bounds("team-shell-session").is_some());
    assert!(cx.debug_bounds("team-shell-command").is_some());
    assert!(cx.debug_bounds("team-shell-output-tail").is_some());
    click(cx, "team-shell-detail-restart-sh_build");
    assert!(
        matches!(sent.borrow().last(), Some(Intent::TeamShellControl {revision:7,master_id,shell_id,action:ShellAction::Restart,expected_pid:Some(45)}) if master_id=="ses_root" && shell_id=="sh_build")
    );
    click(cx, "team-shell-open-owner-sh_build");
    assert!(cx.debug_bounds("team-detail-open-ses_owner").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("team-detail-scroll").is_none());
    assert_eq!(
        cx.debug_bounds("shell-open-output-sh_build").unwrap().top(),
        list.top()
    );
}

#[gpui::test]
fn team_project_filter_survives_missing_catalog_and_running_view_never_leaks_other_family(
    cx: &mut gpui::TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut input = workspace(9, sent.clone());
    input.state.projects = Read::Ready(ui::AtRevision {
        revision: 7,
        value: vec![ui::ProjectGroup {
            id: "docs".into(),
            name: "Docs".into(),
            outcome: None,
            revision: 1,
            active: true,
            master: ui::Participant {
                session_id: "ses_other".into(),
                title: "Docs".into(),
                directory: "/docs".into(),
                state: "running".into(),
            },
            members: vec![],
        }],
    });
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    click(cx, "team-filter-project-toggle");
    click(cx, "team-filter-project-docs");
    assert!(cx.debug_bounds("team-agent-detail-ses_other").is_some());
    assert!(cx.debug_bounds("team-agent-detail-ses_owner").is_none());
    click(cx, "team-agent-detail-ses_other");
    click(cx, "team-project-link-docs");
    assert_eq!(&sent.borrow()[..], [Intent::SelectProject("docs".into())]);
    click(cx, "team-agent-back");
    view.update(cx, |w, cx| {
        w.jump = Some(12);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        sent.borrow().len(),
        1,
        "a shell outside the selected project must not be read on a direct jump"
    );
    click(cx, "team-shell-back");
    click(cx, "team-options");
    click(cx, "team-ops-views-running");
    assert!(cx.debug_bounds("running-agent-detail-ses_other").is_some());
    assert!(cx.debug_bounds("shell-open-output-sh_build").is_none());
    view.update(cx, |w, cx| {
        w.state.projects = Read::Loading;
        cx.notify()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("running-agent-detail-ses_other").is_none());
    assert!(cx.debug_bounds("shell-open-output-sh_build").is_none());
    click(cx, "team-filters-clear");
    assert!(cx.debug_bounds("shell-open-output-sh_build").is_some());
}

#[gpui::test]
fn team_agent_steering_is_scoped_and_remount_does_not_reuse_the_admission_id(
    cx: &mut gpui::TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    for text in ["first", "second"] {
        let input = workspace(11, sent.clone());
        let (_, cx) = cx.add_window_view(move |_, _| input);
        cx.simulate_resize(gpui::size(px(1363.), px(1120.)));
        click(cx, "team-agent-message-input-ses_other");
        cx.simulate_input(text);
        cx.simulate_keystrokes("enter enter");
        assert!(
            matches!(sent.borrow().last(),Some(Intent::SubagentMessage{revision:7,child_id,master_id,text:body,delivery,..}) if child_id=="ses_other" && master_id=="ses_root" && body==text && delivery=="steer")
        );
    }
    assert!(
        matches!(&sent.borrow()[..],[Intent::SubagentMessage{message_id:first,..}, Intent::SubagentMessage{message_id:second,..}] if first!=second && first.starts_with("msg_") && second.starts_with("msg_"))
    );
}

#[gpui::test]
fn team_remove_waits_for_scoped_receipt_before_undo(cx: &mut gpui::TestAppContext) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut input = workspace(12, sent.clone());
    let Read::Ready(list) = &mut input.state.team else {
        unreachable!()
    };
    list.value.shells[0].status = "exited".into();
    let Read::Ready(records) = &mut input.state.team_shell_records else {
        unreachable!()
    };
    records.value[0].status = "exited".into();
    records.value[0].completed_at = Some(2000.);
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    click(cx, "team-shell-detail-remove-sh_build");
    assert!(matches!(
        sent.borrow().last(),
        Some(Intent::TeamShellControl {
            revision: 7,
            action: ShellAction::Remove,
            expected_pid: Some(45),
            ..
        })
    ));
    assert!(cx.debug_bounds("team-ops-undo-button").is_none());
    let request = view.update(cx, |w, _| {
        crate::team_control::ShellControls::begin(
            &mut w.state,
            sent.borrow().last().unwrap().clone(),
        )
        .unwrap()
    });
    view.update(cx, |w, cx| {
        let Read::Ready(data) = &mut w.state.team else {
            unreachable!()
        };
        data.value.shells.clear();
        let Read::Ready(records) = &mut w.state.team_shell_records else {
            unreachable!()
        };
        records.value.clear();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-ops-undo-button").is_none());
    assert_eq!(sent.borrow().len(), 2);
    view.update(cx, |w, cx| {
        assert!(w.state.team_shell_controls.settle(&request, Ok(None)));
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "team-ops-undo-button");
    assert!(
        matches!(&sent.borrow()[..],[_,_,Intent::TeamShellControl{revision:7,master_id,shell_id,action:ShellAction::Restore,expected_pid:None}] if master_id=="ses_root" && shell_id=="sh_build")
    );
}

#[gpui::test]
fn team_shell_restart_follows_only_the_confirmed_new_execution(cx: &mut gpui::TestAppContext) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut input = workspace(12, sent.clone());
    let Read::Ready(list) = &mut input.state.team else {
        unreachable!()
    };
    list.value.shells[0].status = "exited".into();
    let Read::Ready(records) = &mut input.state.team_shell_records else {
        unreachable!()
    };
    records.value[0].status = "exited".into();
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    click(cx, "team-shell-detail-restart-sh_build");
    view.update(cx, |w, cx| {
        let request = crate::team_control::ShellControls::begin(
            &mut w.state,
            sent.borrow().last().unwrap().clone(),
        )
        .unwrap();
        assert!(
            w.state
                .team_shell_controls
                .settle(&request, Ok(Some("sh_new".into())))
        );
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("team-shell-detail-restart-sh_build")
            .is_none()
    );
    view.update(cx, |w, cx| {
        let Read::Ready(list) = &mut w.state.team else {
            unreachable!()
        };
        let Read::Ready(records) = &mut w.state.team_shell_records else {
            unreachable!()
        };
        for id in ["sh_other", "sh_new"] {
            let mut next = list.value.shells[0].clone();
            next.id = id.into();
            next.status = "running".into();
            list.value.shells.push(next);
            let mut record = records.value[0].clone();
            record.id = id.into();
            record.status = "running".into();
            record.started_at = 4000.;
            records.value.push(record);
        }
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        matches!(&sent.borrow()[..],[_,_,Intent::LoadTeamShellOutput{revision:7,shell_id,owner_id,cursor:0,..}] if shell_id=="sh_new" && owner_id=="ses_owner")
    );
    assert!(cx.debug_bounds("team-shell-detail-stop-sh_new").is_some());
}

#[gpui::test]
fn team_stopped_owner_only_stops_its_running_shell_and_can_navigate_to_lead(
    cx: &mut gpui::TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut input = workspace(9, sent.clone());
    input.theme = "light";
    let Read::Ready(list) = &mut input.state.team else {
        unreachable!()
    };
    list.value.shells.push(ui::TeamShell {
        id: "sh_else".into(),
        owner_session_id: "ses_other".into(),
        status: "running".into(),
        pid: Some(46),
        directory: "/repo".into(),
    });
    let (_, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(620.), px(936.)));
    click(cx, "team-agent-detail-ses_owner");
    let panel = cx.debug_bounds("team-detail-scroll").unwrap();
    assert!(panel.right() <= px(620.) && panel.left() >= px(0.));
    assert!(cx.debug_bounds("team-agent-detail-ses_owner").is_none());
    click(cx, "team-stop-subtree-ses_owner");
    assert!(
        matches!(&sent.borrow()[..],[Intent::TeamShellControl{revision:7,master_id,shell_id,action:ShellAction::Stop,expected_pid:Some(45)}] if master_id=="ses_root" && shell_id=="sh_build")
    );
    assert!(cx.debug_bounds("team-remove-agent-ses_owner").is_none());
    assert!(cx.debug_bounds("team-linked-shell-sh_else").is_none());
    click(cx, "team-detail-lead-ses_owner");
    assert!(
        matches!(sent.borrow().last(),Some(Intent::SelectSession{revision:7,session_id}) if session_id=="ses_root")
    );
    click(cx, "team-linked-shell-sh_build");
    assert!(
        matches!(sent.borrow().last(),Some(Intent::LoadTeamShellOutput{owner_id,shell_id,..}) if owner_id=="ses_owner" && shell_id=="sh_build")
    );
}

#[gpui::test]
fn team_stopped_child_requires_archive_receipt_before_undo(cx: &mut gpui::TestAppContext) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut input = workspace(9, sent.clone());
    let Read::Ready(team) = &mut input.state.team else {
        unreachable!()
    };
    team.value.shells.clear();
    input.state.team_shell_records = Read::Ready(ui::AtRevision {
        revision: 7,
        value: Vec::new(),
    });
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    click(cx, "team-agent-detail-ses_owner");
    click(cx, "team-remove-agent-ses_owner");
    assert_eq!(
        sent.borrow().len(),
        1,
        "remove must send an archive instead of only hiding the row"
    );
    assert!(cx.debug_bounds("team-ops-undo-button").is_none());
    view.update(cx, |w, cx| {
        let request =
            crate::team_control::AgentArchives::begin(&mut w.state, sent.borrow()[0].clone())
                .unwrap();
        assert!(w.state.team_archives.settle(&request, Ok(())));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-agent-detail-ses_owner").is_none());
    click(cx, "team-ops-undo-button");
    assert!(
        matches!(sent.borrow().last(),Some(Intent::ArchiveTeamChild{revision:7,master_id,child_id,archived:false,..}) if master_id=="ses_root"&&child_id=="ses_owner")
    );
    view.update(cx, |w, cx| {
        let Read::Ready(team) = &mut w.state.team else {
            unreachable!()
        };
        team.value.children[1].status = "running".into();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-agent-detail-ses_owner").is_some());
    assert!(cx.debug_bounds("team-remove-agent-ses_owner").is_none());
}

#[gpui::test]
fn team_shell_stalled_page_offers_retry_and_keeps_the_last_cursor(cx: &mut gpui::TestAppContext) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let input = workspace(12, sent.clone());
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    view.update(cx, |w, cx| {
        w.state.team_shell_output = Some((
            "sh_build".into(),
            Read::Ready(team::ShellOutputPage {
                output: String::new(),
                cursor: 0,
                size: 9,
                truncated: false,
            }),
        ));
        cx.notify();
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-shell-output-error").is_some());
    assert_eq!(sent.borrow().len(), 1);
    click(cx, "team-shell-output-load-sh_build");
    assert!(matches!(
        &sent.borrow()[..],
        [_, Intent::LoadTeamShellOutput { cursor: 0, .. }]
    ));
}

#[gpui::test]
fn team_changed_agent_execution_retires_detail_and_never_sends_its_draft(
    cx: &mut gpui::TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let input = workspace(11, sent.clone());
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(1120.)));
    click(cx, "team-agent-message-input-ses_other");
    cx.simulate_input("keep scoped");
    view.update(cx, |w, cx| {
        let Read::Ready(team) = &mut w.state.team else {
            unreachable!()
        };
        team.value.children[0].created = Some(9000);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("team-agent-message-input-ses_other")
            .is_none()
    );
    click(cx, "team-agent-detail-ses_other");
    click(cx, "team-agent-message-input-ses_other");
    cx.simulate_keystrokes("enter");
    assert!(sent.borrow().is_empty());
}

#[gpui::test]
fn team_keyboard_moves_through_visible_rows_without_acting_on_the_owner(
    cx: &mut gpui::TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let input = workspace(8, sent.clone());
    let (_, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    click(cx, "tree-agent-detail-ses_owner");
    cx.simulate_keystrokes("escape down");
    assert!(sent.borrow().is_empty());
    cx.simulate_keystrokes("enter");
    assert!(
        matches!(&sent.borrow()[..],[Intent::LoadTeamShellOutput {owner_id,shell_id,..}] if owner_id=="ses_owner" && shell_id=="sh_build")
    );
    cx.simulate_keystrokes("escape home enter");
    assert!(cx.debug_bounds("team-detail-open-ses_other").is_some());
    assert_eq!(sent.borrow().len(), 1);
}

fn machine_status(revision: u64, id: &str) -> Read<ui::AtRevision<ui::SystemView>> {
    use ui::DisplayValue::{Fields, Text};
    let device = Fields(
        [
            ("deviceID".into(), Text(id.into())),
            ("name".into(), Text("Studio".into())),
        ]
        .into(),
    );
    Read::Ready(ui::AtRevision {
        revision,
        value: ui::SystemView {
            source: ui::ModelSource::Session("ses_root".into()),
            sections: [("Remote".into(), Fields([("device".into(), device)].into()))].into(),
            notices: vec![],
            pairing: None,
            dots_attachment: None,
            dots_consent_binding: None,
        },
    })
}

#[gpui::test]
fn revamp_team_machine_scope_combines_with_folder_and_rejects_replaced_identity(
    cx: &mut gpui::TestAppContext,
) {
    let mut input = across_folders();
    input.jump = Some(39);
    input.state.system = machine_status(7, "dev_current");
    let sent = input.sent.clone();
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    assert!(cx.debug_bounds("team-machine-option-all").is_some());
    click(cx, "team-machine-option-active");
    assert!(cx.debug_bounds("team-machine-option-active").is_none());
    assert!(cx.debug_bounds("team-filters-clear").is_some());
    assert!(cx.debug_bounds("tree-agent-detail-ses_owner").is_some());
    click(cx, "team-filter-project-toggle");
    click(cx, "team-filter-project-dir:/docs");
    assert!(cx.debug_bounds("tree-agent-detail-ses_owner").is_none());
    click(cx, "tree-agent-detail-ses_other");
    assert!(cx.debug_bounds("team-detail-open-ses_other").is_some());
    view.update(cx, |w, cx| {
        w.state.system = machine_status(7, "dev_other");
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-empty-machine").is_some());
    assert!(cx.debug_bounds("tree-agent-detail-ses_other").is_none());
    assert!(cx.debug_bounds("team-detail-open-ses_other").is_none());
    assert!(cx.debug_bounds("team-lead-open").is_none());
    click(cx, "team-machine-filter-toggle");
    click(cx, "team-machine-option-all");
    assert!(cx.debug_bounds("tree-agent-detail-ses_owner").is_none());
    assert!(cx.debug_bounds("tree-agent-detail-ses_other").is_some());
    click(cx, "team-filters-clear");
    assert!(cx.debug_bounds("tree-agent-detail-ses_owner").is_some());
    assert!(sent.borrow().is_empty());
}

#[gpui::test]
fn revamp_team_machine_requires_current_identity_and_refresh_never_pairs(
    cx: &mut gpui::TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut input = workspace(39, sent.clone());
    input.state.system = machine_status(6, "dev_old");
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(950.), px(816.)));
    assert!(cx.debug_bounds("team-machine-option-active").is_none());
    click(cx, "team-machine-refresh");
    assert!(matches!(&sent.borrow()[..], [Intent::RefreshRemote {
        revision: 7,
        source: ui::ModelSource::Session(id),
        discard_pairing: false,
    }] if id == "ses_root"));
    view.update(cx, |w, cx| {
        w.state.system = machine_status(7, "dev_ready");
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "team-machine-option-active");
    view.update(cx, |w, cx| {
        w.state.connection.phase = ui::ConnectionPhase::Reconnecting;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-empty-machine").is_some());
    click(cx, "team-machine-filter-toggle");
    assert!(cx.debug_bounds("team-machine-option-active").is_none());
    assert!(cx.debug_bounds("team-machine-refresh").is_none());
    assert_eq!(sent.borrow().len(), 1);
}

#[gpui::test]
fn team_machine_disclosure_keeps_one_runtime_and_drops_out_of_scope_project_actions(
    cx: &mut gpui::TestAppContext,
) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let mut input = workspace(39, sent.clone());
    input.state.connection.mode = Some(ui::Mode::Shared);
    input.state.projects = Read::Ready(ui::AtRevision {
        revision: 7,
        value: vec![ui::ProjectGroup {
            id: "docs".into(),
            name: "Docs".into(),
            outcome: None,
            revision: 1,
            active: true,
            master: ui::Participant {
                session_id: "ses_other".into(),
                title: "Docs".into(),
                directory: "/docs".into(),
                state: "running".into(),
            },
            members: vec![],
        }],
    });
    let (view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    assert!(cx.debug_bounds("team-machine-single-source").is_some());
    assert!(cx.debug_bounds("team-machine-option-all").is_none());
    assert!(cx.debug_bounds("team-machine-option-active").is_none());
    click(cx, "team-filter-project-toggle");
    click(cx, "team-filter-project-docs");
    assert!(cx.debug_bounds("tree-agent-detail-ses_owner").is_none());
    assert!(cx.debug_bounds("shell-open-output-sh_build").is_none());
    click(cx, "tree-agent-detail-ses_other");
    click(cx, "team-machine-filter-toggle");
    assert!(cx.debug_bounds("team-machine-single-source").is_some());
    assert!(cx.debug_bounds("team-detail-open-ses_other").is_some());
    view.update(cx, |w, cx| {
        let Read::Ready(projects) = &mut w.state.projects else {
            unreachable!()
        };
        projects.revision = 6;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-detail-open-ses_other").is_none());
    assert!(cx.debug_bounds("tree-agent-detail-ses_other").is_none());
    assert!(cx.debug_bounds("tree-agent-detail-ses_owner").is_none());
    assert!(cx.debug_bounds("team-filters-clear").is_some());
    view.update(cx, |w, cx| {
        w.state.connection.generation += 1;
        w.state.connection.mode = Some(ui::Mode::Own);
        w.state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 8,
            version: "fixture".into(),
            pid: 8,
        };
        let Read::Ready(team) = &mut w.state.team else {
            unreachable!()
        };
        team.revision = 8;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("team-filters-clear").is_none());
    assert!(cx.debug_bounds("tree-agent-detail-ses_owner").is_some());
    assert!(sent.borrow().is_empty());
}

fn across_folders() -> Workspace {
    let mut input = workspace(8, Rc::new(RefCell::new(Vec::new())));
    let mut row = input.state.chat.session.clone().unwrap();
    row.id = "ses_other".into();
    row.directory = Some("/docs".into());
    input.state.sessions = Read::Ready(ui::AtRevision {
        revision: 7,
        value: ui::SessionPage {
            items: vec![row],
            next: None,
        },
    });
    input
}

#[gpui::test]
fn team_project_filter_offers_the_folders_of_agents_and_shells(cx: &mut gpui::TestAppContext) {
    let input = across_folders();
    let (_view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    assert!(cx.debug_bounds("team-filter-project-toggle").is_some());
    click(cx, "team-filter-project-toggle");
    click(cx, "team-filter-project-dir:/docs");
    assert!(cx.debug_bounds("tree-agent-detail-ses_other").is_some());
    assert!(cx.debug_bounds("tree-agent-detail-ses_owner").is_none());
    assert!(cx.debug_bounds("shell-open-output-sh_build").is_none());
    click(cx, "team-filter-project-toggle");
    click(cx, "team-filter-project-dir:/repo");
    assert!(cx.debug_bounds("tree-agent-detail-ses_other").is_none());
    assert!(cx.debug_bounds("tree-agent-detail-ses_owner").is_some());
    assert!(cx.debug_bounds("shell-open-output-sh_build").is_some());
}

#[gpui::test]
fn team_project_and_state_filters_combine_and_an_empty_result_names_its_cause(
    cx: &mut gpui::TestAppContext,
) {
    let input = across_folders();
    let (_view, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    click(cx, "team-filter-project-toggle");
    click(cx, "team-filter-project-dir:/docs");
    click(cx, "team-options");
    click(cx, "team-ops-views-shells");
    assert!(cx.debug_bounds("team-empty-project").is_some());
    click(cx, "team-empty-clear");
    assert!(cx.debug_bounds("team-empty-project").is_none());
    assert!(cx.debug_bounds("shell-open-output-sh_build").is_some());
}

#[gpui::test]
fn a_command_detail_asks_for_the_branch_of_the_session_that_owns_it(cx: &mut gpui::TestAppContext) {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let input = workspace(12, sent.clone());
    let (_, cx) = cx.add_window_view(move |_, _| input);
    cx.simulate_resize(gpui::size(px(1363.), px(936.)));
    cx.run_until_parked();
    assert!(crate::gpui_view::recorded::branch_reads().contains(&(7, "ses_owner".to_owned())));
}

#[test]
fn project_choices_name_every_named_project_and_keep_the_folders() {
    let text = String::from;
    let folders = Folders {
        lead: None,
        children: vec![(text("ses_child"), text("/synthetic/workspace"))],
        shells: Vec::new(),
    };
    let projects = [
        (text("cgrp_named"), text("Acceptance proj"), BTreeSet::new()),
        (text("cgrp_unnamed"), text(" "), BTreeSet::new()),
    ];
    assert_eq!(
        project_choices(&projects, &folders),
        [
            (text("cgrp_named"), text("Acceptance proj")),
            (text("dir:/synthetic/workspace"), text("workspace")),
        ]
    );
}
