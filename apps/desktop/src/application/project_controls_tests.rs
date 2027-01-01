use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use serde_json::{Value, json};

use super::workspace_page_tests::workspace_support;
use super::*;
use crate::project_home::controls::ProjectTaskAction;

fn domain_to_json(domain: ycoding_client::Domain) -> Value {
    match domain {
        ycoding_client::Domain::Null => Value::Null,
        ycoding_client::Domain::Bool(value) => Value::Bool(value),
        ycoding_client::Domain::Number(value) => json!(value),
        ycoding_client::Domain::Text(units) => Value::String(String::from_utf16_lossy(&units)),
        ycoding_client::Domain::Bytes(bytes) => json!(bytes),
        ycoding_client::Domain::List(items) => {
            Value::Array(items.into_iter().map(domain_to_json).collect())
        }
        ycoding_client::Domain::Object(entries) => Value::Object(
            entries
                .into_iter()
                .map(|(key, value)| (String::from_utf16_lossy(&key), domain_to_json(value)))
                .collect(),
        ),
    }
}

fn request_json(request: &ycoding_protocol::v5::Request) -> Value {
    domain_to_json(workspace_support::request_data(request))
}

fn task_json(
    session_id: &str,
    parent_id: &str,
    description: &str,
    state: &str,
    created: u64,
) -> Value {
    json!({
        "sessionID": session_id,
        "parentID": parent_id,
        "description": description,
        "agent": "worker",
        "model": {"providerID": "openai", "id": "gpt-5"},
        "background": true,
        "state": state,
        "run": 1,
        "revision": 1,
        "time": {"created": created, "updated": created}
    })
}

fn group_json(id: &str, name: &str, revision: u64, master: &str, members: &[&str]) -> Value {
    json!({
        "id": id,
        "name": name,
        "revision": revision,
        "active": true,
        "settings": {"concurrency": 2},
        "time": {"created": 1, "updated": 2},
        "master": {
            "sessionID": master,
            "title": format!("Master {master}"),
            "location": {"directory": format!("/work/{id}")},
            "state": "running",
            "lastActivity": 1,
            "pending": []
        },
        "members": members.iter().map(|member| json!({
            "sessionID": member,
            "title": format!("Member {member}"),
            "location": {"directory": format!("/work/{id}")},
            "state": "running",
            "lastActivity": 1,
            "pending": []
        })).collect::<Vec<_>>()
    })
}

fn project_group(
    id: &str,
    name: &str,
    revision: u64,
    master: &str,
    members: &[&str],
) -> ui::ProjectGroup {
    ui::ProjectGroup {
        id: id.into(),
        name: name.into(),
        outcome: None,
        revision,
        active: true,
        master: ui::Participant {
            session_id: master.into(),
            title: format!("Master {master}"),
            directory: format!("/work/{id}"),
            state: "running".into(),
        },
        members: members
            .iter()
            .map(|member| ui::Participant {
                session_id: (*member).into(),
                title: format!("Member {member}"),
                directory: format!("/work/{id}"),
                state: "running".into(),
            })
            .collect(),
    }
}

fn ready_projects_snapshot(revision: u64, groups: Vec<ui::ProjectGroup>) -> Snapshot {
    let snapshot = Snapshot::default();
    connection_ready(
        &mut View::default(),
        &snapshot,
        revision,
        "test".into(),
        1,
        ui::Mode::Shared,
        None,
    );
    update(&snapshot, |state| {
        state.page = ui::Page::Projects;
        state.project_home.selected = groups.first().map(|group| group.id.clone());
        state.projects = ui::Read::Ready(ui::AtRevision {
            revision,
            value: groups,
        });
    });
    snapshot
}

#[compio::test]
async fn project_controls_stop_and_restart_only_affected_roster_members_and_isolate_siblings() {
    use workspace_support::{operation, success};

    let task_states = Arc::new(Mutex::new(BTreeMap::from([
        ("ses_sub_a".to_owned(), "running".to_owned()),
        ("ses_sub_old".to_owned(), "cancelled".to_owned()),
    ])));
    let shell_states = Arc::new(Mutex::new(BTreeMap::from([
        ("sh_a_run".to_owned(), "running".to_owned()),
        ("sh_a_old".to_owned(), "killed".to_owned()),
        ("sh_b_run".to_owned(), "running".to_owned()),
        ("sh_y_run".to_owned(), "running".to_owned()),
    ])));
    let mutated = Arc::new(Mutex::new(Vec::<String>::new()));

    let task_states_cb = task_states.clone();
    let shell_states_cb = shell_states.clone();
    let mutated_cb = mutated.clone();

    let client = workspace_support::Script::new(move |request| {
        let task_states = task_states_cb.clone();
        let shell_states = shell_states_cb.clone();
        let mutated = mutated_cb.clone();
        Box::pin(async move {
            let op = operation(&request).diagnostic_name.as_str();
            let scope_session = ["ses_a", "ses_b", "ses_c", "ses_y"]
                .into_iter()
                .find(|id| request.scope.target == Some(workspace::session_scope(id)));
            assert_ne!(
                scope_session,
                Some("ses_c"),
                "outside session ses_c sharing repository project_id must never be inspected or mutated"
            );
            let result = match op {
                "coordination.get" => {
                    let data = request_json(&request);
                    let group_id = data["params"]["groupID"].as_str().unwrap();
                    match group_id {
                        "cgrp_x" => {
                            json!({"data": group_json("cgrp_x", "Project X", 4, "ses_a", &["ses_b"])})
                        }
                        "cgrp_y" => {
                            json!({"data": group_json("cgrp_y", "Project Y", 2, "ses_y", &[])})
                        }
                        other => panic!("unexpected groupID {other}"),
                    }
                }
                "session.subagent.list" => {
                    let root = scope_session.expect("session scope");
                    let states = task_states.lock().unwrap();
                    let rows = match root {
                        "ses_a" => vec![task_json(
                            "ses_sub_a",
                            "ses_a",
                            "Build worker",
                            &states["ses_sub_a"],
                            100,
                        )],
                        "ses_b" => vec![task_json(
                            "ses_sub_old",
                            "ses_b",
                            "Prior stopped worker",
                            &states["ses_sub_old"],
                            50,
                        )],
                        "ses_y" => vec![],
                        other => panic!("unexpected subagent root {other}"),
                    };
                    json!({"data": {"data": rows, "summary": {"total": 1, "active": 0, "running": 0, "waiting": 0}, "cursor": {}}})
                }
                "session.team.shell.list" => {
                    let root = scope_session.expect("session scope");
                    let states = shell_states.lock().unwrap();
                    let rows = match root {
                        "ses_a" => vec![
                            json!({"id":"sh_a_run","ownerID":"ses_a","projectID":"prj_shared","command":"cargo test","status":states["sh_a_run"],"startedAt":101,"pid":101}),
                            json!({"id":"sh_a_old","ownerID":"ses_a","projectID":"prj_shared","command":"old build","status":states["sh_a_old"],"startedAt":20,"pid":20}),
                        ],
                        "ses_b" => vec![
                            json!({"id":"sh_b_run","ownerID":"ses_b","projectID":"prj_shared","command":"bun test","status":states["sh_b_run"],"startedAt":102,"pid":102}),
                        ],
                        "ses_y" => vec![
                            json!({"id":"sh_y_run","ownerID":"ses_y","projectID":"prj_other","command":"watch","status":states["sh_y_run"],"startedAt":103,"pid":103}),
                        ],
                        other => panic!("unexpected shell root {other}"),
                    };
                    json!({"data": rows, "truncated": false})
                }
                "session.subagent.cancel" => {
                    let root = scope_session.expect("session scope");
                    assert_ne!(root, "ses_y", "sibling project root must not be mutated");
                    let data = request_json(&request);
                    let child = data["params"]["childID"].as_str().unwrap();
                    mutated
                        .lock()
                        .unwrap()
                        .push(format!("{root}:cancel:{child}"));
                    task_states
                        .lock()
                        .unwrap()
                        .insert(child.to_owned(), "cancelled".to_owned());
                    json!({"data": task_json(child, root, "Build worker", "cancelled", 100)})
                }
                "session.subagent.message" => {
                    assert_eq!(
                        request_json(&request)["payload"]["text"],
                        "Restart the task."
                    );
                    let root = scope_session.expect("session scope");
                    assert_ne!(root, "ses_y", "sibling project root must not be mutated");
                    let data = request_json(&request);
                    let child = data["params"]["childID"].as_str().unwrap();
                    mutated
                        .lock()
                        .unwrap()
                        .push(format!("{root}:resume:{child}"));
                    task_states
                        .lock()
                        .unwrap()
                        .insert(child.to_owned(), "running".to_owned());
                    json!({"data": task_json(child, root, "Build worker", "running", 100)})
                }
                "session.team.shell.control" => {
                    let root = scope_session.expect("session scope");
                    assert_ne!(root, "ses_y", "sibling project root must not be mutated");
                    let data = request_json(&request);
                    let shell_id = data["payload"]["shellID"].as_str().unwrap();
                    let action = data["payload"]["action"].as_str().unwrap();
                    mutated
                        .lock()
                        .unwrap()
                        .push(format!("{root}:{action}:{shell_id}"));
                    if action == "stop" {
                        shell_states
                            .lock()
                            .unwrap()
                            .insert(shell_id.to_owned(), "killed".to_owned());
                        json!({})
                    } else if action == "restart" {
                        shell_states
                            .lock()
                            .unwrap()
                            .insert(shell_id.to_owned(), "running".to_owned());
                        json!({"shellID": format!("{shell_id}_new")})
                    } else {
                        panic!("unexpected shell action {action}")
                    }
                }
                other => panic!("unexpected operation {other}"),
            };
            Ok(success(request, result))
        })
    });

    let workspace = Workspace::default();
    workspace.connect(2, client.clone()).unwrap();
    let group_x = project_group("cgrp_x", "Project X", 4, "ses_a", &["ses_b"]);
    let group_y = project_group("cgrp_y", "Project Y", 2, "ses_y", &[]);
    let snapshot = ready_projects_snapshot(2, vec![group_x.clone(), group_y.clone()]);

    refresh_project_work(&workspace, &snapshot, 2).await;
    {
        let state = lock(&snapshot);
        let work_x = state
            .project_home
            .controls
            .work_for(&state, &group_x)
            .and_then(|entry| entry.work.value.as_ref())
            .expect("live work for cgrp_x");
        assert_eq!(work_x.running_count(), 3);
        assert_eq!(work_x.running_tasks(), 1);
        assert_eq!(work_x.running_shells(), 2);
        let work_y = state
            .project_home
            .controls
            .work_for(&state, &group_y)
            .and_then(|entry| entry.work.value.as_ref())
            .expect("live work for cgrp_y");
        assert_eq!(work_y.running_count(), 1);
    }

    assert_eq!(
        control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Stop
        )
        .await,
        Ok(())
    );
    {
        let state = lock(&snapshot);
        assert!(state.project_home.controls.can_restart(&state, &group_x));
        assert!(!state.project_home.controls.can_restart(&state, &group_y));
        assert_eq!(shell_states.lock().unwrap()["sh_y_run"], "running");
    }

    assert_eq!(
        control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Restart
        )
        .await,
        Ok(())
    );
    let mut actions = mutated.lock().unwrap().clone();
    actions.sort();
    assert_eq!(
        actions,
        vec![
            "ses_a:cancel:ses_sub_a",
            "ses_a:restart:sh_a_run",
            "ses_a:resume:ses_sub_a",
            "ses_a:stop:sh_a_run",
            "ses_b:restart:sh_b_run",
            "ses_b:stop:sh_b_run",
        ]
    );

    assert!(
        control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Restart
        )
        .await
        .is_err(),
        "second restart without a new stop must fail closed"
    );
    assert_eq!(mutated.lock().unwrap().len(), 6);
}

#[compio::test]
async fn project_controls_reject_stale_revision_and_truncated_shell_list_without_dispatch() {
    use workspace_support::{operation, success};

    let mode = Arc::new(AtomicUsize::new(0));
    let get_calls = Arc::new(AtomicUsize::new(0));
    let mutations = Arc::new(AtomicUsize::new(0));

    let mode_cb = mode.clone();
    let get_calls_cb = get_calls.clone();
    let mutations_cb = mutations.clone();

    let client = workspace_support::Script::new(move |request| {
        let mode = mode_cb.clone();
        let get_calls = get_calls_cb.clone();
        let mutations = mutations_cb.clone();
        Box::pin(async move {
            let op = operation(&request).diagnostic_name.as_str();
            let case = mode.load(Ordering::SeqCst);
            let result = match op {
                "coordination.get" => {
                    let call = get_calls.fetch_add(1, Ordering::SeqCst);
                    let rev = match case {
                        0 => 5,
                        1 if call >= 1 => 5,
                        _ => 4,
                    };
                    json!({"data": group_json("cgrp_x", "Project X", rev, "ses_a", &["ses_b"])})
                }
                "session.subagent.list" => {
                    let rows = if case == 3 {
                        vec![task_json(
                            "ses_sub_cancelling",
                            "ses_a",
                            "Stopping worker",
                            "cancelling",
                            100,
                        )]
                    } else {
                        vec![]
                    };
                    json!({"data": {"data": rows, "summary": {"total": 1, "active": 0, "running": 0, "waiting": 0}, "cursor": {}}})
                }
                "session.team.shell.list" => {
                    let root = ["ses_a", "ses_b", "ses_c", "ses_y"]
                        .into_iter()
                        .find(|id| request.scope.target == Some(workspace::session_scope(id)));
                    if case == 2 && root == Some("ses_b") {
                        json!({"data": [], "truncated": true})
                    } else {
                        json!({"data": [{"id":"sh_run","ownerID":root.unwrap(),"command":"watch","status":"running","startedAt":101,"pid":101}], "truncated": false})
                    }
                }
                "session.subagent.cancel"
                | "session.subagent.message"
                | "session.team.shell.control" => {
                    mutations.fetch_add(1, Ordering::SeqCst);
                    json!({})
                }
                other => panic!("unexpected operation {other}"),
            };
            Ok(success(request, result))
        })
    });

    let workspace = Workspace::default();
    workspace.connect(2, client).unwrap();
    let group_x = project_group("cgrp_x", "Project X", 4, "ses_a", &["ses_b"]);
    let snapshot = ready_projects_snapshot(2, vec![group_x]);

    for case in [0usize, 1, 2, 3] {
        mode.store(case, Ordering::SeqCst);
        get_calls.store(0, Ordering::SeqCst);
        let outcome = control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Stop,
        )
        .await;
        assert!(outcome.is_err(), "case {case} must fail closed");
        if case == 2 {
            assert!(
                outcome
                    .unwrap_err()
                    .contains("Project shell list was truncated"),
                "a truncated shell list must be named as the cause"
            );
        }
    }
    assert_eq!(
        mutations.load(Ordering::SeqCst),
        0,
        "no mutation may be dispatched when revision changed, shell list is truncated, or a task is cancelling"
    );
}

#[compio::test]
async fn project_controls_remove_stops_owned_tasks_preserves_siblings_and_restores() {
    use workspace_support::{operation, success};

    let shell_states = Arc::new(Mutex::new(BTreeMap::from([
        ("sh_x_run".to_owned(), "running".to_owned()),
        ("sh_y_run".to_owned(), "running".to_owned()),
    ])));
    let truncate_x = Arc::new(AtomicUsize::new(1));
    let stopped = Arc::new(Mutex::new(Vec::<String>::new()));

    let shell_states_cb = shell_states.clone();
    let truncate_x_cb = truncate_x.clone();
    let stopped_cb = stopped.clone();

    let client = workspace_support::Script::new(move |request| {
        let shell_states = shell_states_cb.clone();
        let truncate_x = truncate_x_cb.clone();
        let stopped = stopped_cb.clone();
        Box::pin(async move {
            let op = operation(&request).diagnostic_name.as_str();
            assert_ne!(
                op, "coordination.delete",
                "Remove from list must not delete the Project or its files"
            );
            assert_ne!(
                op, "session.remove",
                "Remove from list must not delete Sessions"
            );
            let result = match op {
                "coordination.get" => {
                    json!({"data": group_json("cgrp_x", "Project X", 4, "ses_a", &[])})
                }
                "session.subagent.list" => {
                    json!({"data": {"data": [], "summary": {"total": 0, "active": 0, "running": 0, "waiting": 0}, "cursor": {}}})
                }
                "session.team.shell.list" => {
                    if truncate_x.load(Ordering::SeqCst) == 1 {
                        json!({"data": [], "truncated": true})
                    } else {
                        let states = shell_states.lock().unwrap();
                        json!({"data": [{"id":"sh_x_run","ownerID":"ses_a","command":"cargo test","status":states["sh_x_run"],"startedAt":101,"pid":101}], "truncated": false})
                    }
                }
                "session.team.shell.control" => {
                    let data = request_json(&request);
                    let shell_id = data["payload"]["shellID"].as_str().unwrap();
                    assert_eq!(data["payload"]["action"].as_str(), Some("stop"));
                    stopped.lock().unwrap().push(shell_id.to_owned());
                    shell_states
                        .lock()
                        .unwrap()
                        .insert(shell_id.to_owned(), "killed".to_owned());
                    json!({})
                }
                other => panic!("unexpected operation {other}"),
            };
            Ok(success(request, result))
        })
    });

    let workspace = Workspace::default();
    workspace.connect(2, client).unwrap();
    let group_x = project_group("cgrp_x", "Project X", 4, "ses_a", &[]);
    let group_y = project_group("cgrp_y", "Project Y", 2, "ses_y", &[]);
    let snapshot = ready_projects_snapshot(2, vec![group_x, group_y]);

    assert!(
        control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Remove,
        )
        .await
        .is_err(),
        "truncated shell list must block removal"
    );
    assert!(
        !lock(&snapshot).project_home.controls.is_removed("cgrp_x"),
        "failed removal must keep Project in list"
    );

    truncate_x.store(0, Ordering::SeqCst);
    assert_eq!(
        control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Remove,
        )
        .await,
        Ok(())
    );
    assert_eq!(*stopped.lock().unwrap(), vec!["sh_x_run"]);
    assert_eq!(shell_states.lock().unwrap()["sh_y_run"], "running");
    {
        let state = lock(&snapshot);
        assert!(state.project_home.controls.is_removed("cgrp_x"));
        assert!(!state.project_home.controls.is_removed("cgrp_y"));
        assert_eq!(state.project_home.selected.as_deref(), Some("cgrp_y"));
    }

    assert!(restore_project_from_list(&snapshot, "cgrp_x"));
    assert!(!lock(&snapshot).project_home.controls.is_removed("cgrp_x"));
}

#[compio::test]
async fn project_open_team_switches_to_actual_family_root_loads_shells_and_filters_project() {
    let client = workspace_support::Script::new(|_| {
        Box::pin(async move { panic!("no network call expected during state transition") })
    });
    let workspace = Workspace::default();
    workspace.connect(2, client).unwrap();

    let group_x = project_group("cgrp_x", "Project X", 4, "ses_a", &["ses_b"]);
    let group_y = project_group("cgrp_y", "Project Y", 2, "ses_y", &[]);
    let snapshot = ready_projects_snapshot(2, vec![group_x, group_y]);
    update(&snapshot, |state| {
        state.chat.selected_session = Some("ses_unrelated".into());
    });

    let mut view = View {
        selected: Some("ses_unrelated".into()),
        ..Default::default()
    };
    let mut pending = Reads::default();

    assert!(
        !open_project_team(
            &workspace,
            &mut view,
            &snapshot,
            &mut pending,
            1,
            "cgrp_x".into(),
            "ses_b".into(),
        ),
        "stale revision must be rejected"
    );
    assert!(
        !open_project_team(
            &workspace,
            &mut view,
            &snapshot,
            &mut pending,
            2,
            "cgrp_x".into(),
            "ses_y".into(),
        ),
        "root outside group roster must be rejected"
    );
    assert_eq!(lock(&snapshot).page, ui::Page::Projects);
    assert_eq!(
        lock(&snapshot).chat.selected_session.as_deref(),
        Some("ses_unrelated")
    );

    assert!(
        open_project_team(
            &workspace,
            &mut view,
            &snapshot,
            &mut pending,
            2,
            "cgrp_x".into(),
            "ses_b".into(),
        ),
        "roster root in active revision must jump to Team for that exact family"
    );
    let state = lock(&snapshot);
    assert_eq!(state.page, ui::Page::Team);
    assert_eq!(state.chat.selected_session.as_deref(), Some("ses_b"));
    assert_eq!(view.selected.as_deref(), Some("ses_b"));
    assert!(pending.page, "jumping to Team must schedule Team page read");
    let jump = state
        .project_home
        .team_jump
        .as_ref()
        .expect("team_jump must record group and root");
    assert_eq!(jump.group_id, "cgrp_x");
    assert_eq!(jump.root_session_id, "ses_b");
}

#[compio::test]
async fn project_controls_restart_uses_deterministic_message_id_per_stop() {
    use workspace_support::{operation, success};

    let task_state = Arc::new(Mutex::new(("running".to_owned(), 100u64)));
    let fail_next_message = Arc::new(AtomicUsize::new(1));
    let message_ids = Arc::new(Mutex::new(Vec::<String>::new()));

    let task_state_cb = task_state.clone();
    let fail_next_cb = fail_next_message.clone();
    let message_ids_cb = message_ids.clone();

    let client = workspace_support::Script::new(move |request| {
        let task_state = task_state_cb.clone();
        let fail_next = fail_next_cb.clone();
        let message_ids = message_ids_cb.clone();
        Box::pin(async move {
            let op = operation(&request).diagnostic_name.as_str();
            let result = match op {
                "coordination.get" => {
                    json!({"data": group_json("cgrp_x", "Project X", 4, "ses_a", &[])})
                }
                "session.subagent.list" => {
                    let (state, updated) = task_state.lock().unwrap().clone();
                    json!({
                        "data": {
                            "data": [{
                                "sessionID": "ses_sub_a",
                                "parentID": "ses_a",
                                "description": "Build worker",
                                "agent": "worker",
                                "model": {"providerID": "openai", "id": "gpt-5"},
                                "background": true,
                                "state": state,
                                "run": 1,
                                "revision": 1,
                                "time": {"created": 100, "updated": updated}
                            }],
                            "summary": {"total": 1, "active": 0, "running": 0, "waiting": 0},
                            "cursor": {}
                        }
                    })
                }
                "session.team.shell.list" => json!({"data": [], "truncated": false}),
                "session.subagent.cancel" => {
                    let mut state = task_state.lock().unwrap();
                    let next_updated = if state.1 < 150 { 150 } else { 250 };
                    *state = ("cancelled".to_owned(), next_updated);
                    json!({"data": task_json("ses_sub_a", "ses_a", "Build worker", "cancelled", 100)})
                }
                "session.subagent.message" => {
                    let data = request_json(&request);
                    let id = data["payload"]["messageID"].as_str().unwrap().to_owned();
                    message_ids.lock().unwrap().push(id);
                    if fail_next.swap(0, Ordering::SeqCst) == 1 {
                        let op = operation(&request);
                        let payload = ycoding_protocol::domain_json::encode(
                            "ycoding.v5.ConflictError",
                            &workspace_support::json_domain(json!({
                                "_tag": "ConflictError",
                                "message": "simulated transient conflict",
                            })),
                            4096,
                        )
                        .unwrap();
                        return Ok(ycoding_protocol::v5::Result {
                            request_id: request.request_id,
                            operation_id: op.operation_id,
                            settlement: op.settlement,
                            outcome: Some(ycoding_protocol::v5::result::Outcome::Error(
                                ycoding_protocol::v5::TypedPayload {
                                    type_name: "ycoding.v5.ConflictError".into(),
                                    payload,
                                },
                            )),
                        });
                    }
                    let mut state = task_state.lock().unwrap();
                    state.0 = "running".to_owned();
                    json!({"data": task_json("ses_sub_a", "ses_a", "Build worker", "running", 100)})
                }
                other => panic!("unexpected operation {other}"),
            };
            Ok(success(request, result))
        })
    });

    let workspace = Workspace::default();
    workspace.connect(2, client).unwrap();
    let group_x = project_group("cgrp_x", "Project X", 4, "ses_a", &[]);
    let snapshot = ready_projects_snapshot(2, vec![group_x]);

    assert_eq!(
        control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Stop
        )
        .await,
        Ok(())
    );
    assert!(
        control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Restart
        )
        .await
        .is_err(),
        "simulated drop should fail the first restart attempt so the retry reuses the same stop"
    );
    assert_eq!(
        control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Restart
        )
        .await,
        Ok(())
    );

    assert_eq!(
        control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Stop
        )
        .await,
        Ok(())
    );
    assert_eq!(
        control_project_tasks(
            &workspace,
            &snapshot,
            2,
            "cgrp_x",
            4,
            ProjectTaskAction::Restart
        )
        .await,
        Ok(())
    );

    let ids = message_ids.lock().unwrap().clone();
    assert_eq!(ids.len(), 3);
    let expected_first = workspace::restart_message_id("ses_sub_a", 1, Some(150));
    let expected_second = workspace::restart_message_id("ses_sub_a", 1, Some(250));
    assert_eq!(ids[0], expected_first);
    assert_eq!(ids[1], expected_first);
    assert_eq!(ids[2], expected_second);
    assert_ne!(expected_first, expected_second);
}
