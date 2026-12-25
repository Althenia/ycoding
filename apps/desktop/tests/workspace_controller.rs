mod workspace_support;

use maitake_sync::WaitQueue;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use workspace_support::{Script, get, json_domain, operation, request_data, success};
use ycoding_desktop::{
    Workspace, WorkspaceError,
    client::ClientError,
    workspace::{Draft, DraftTarget, PageInput},
};

mod session_tools;

#[compio::test]
async fn defer_reads_effective_state_before_toggling_only_deferral() {
    use ycoding_desktop::application::SessionChange;
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    for deferred in [false, true] {
        let client = Script::new(move |request| {
            Box::pin(async move {
                let body = request_data(&request);
                assert_eq!(
                    get(&body, "params"),
                    &json_domain(json!({"sessionID": SESSION}))
                );
                let next = match operation(&request).diagnostic_name.as_str() {
                    "session.autonomy.get" => deferred,
                    "session.autonomy.set" => {
                        assert_eq!(
                            get(&body, "payload"),
                            &json_domain(json!({"defer": !deferred}))
                        );
                        !deferred
                    }
                    name => panic!("unexpected {name}"),
                };
                Ok(success(
                    request,
                    json!({"data":{
                        "mode":"normal",
                        "permissions":"manual",
                        "guardrails":"manual",
                        "answers":"manual",
                        "effective":{"permissions":"manual","guardrails":"manual","answers":"manual",
                            "inherited":{},"deferred":next,"guardrailsEnabled":true,"execution":"sandboxed"}
                    }}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        workspace
            .manage_session(1, SESSION, SessionChange::Defer)
            .await
            .unwrap();
        assert_eq!(
            client
                .calls()
                .iter()
                .map(|call| operation(call).diagnostic_name.as_str())
                .collect::<Vec<_>>(),
            ["session.autonomy.get", "session.autonomy.set"],
        );
    }
}

#[compio::test]
async fn sandbox_toggles_and_sets_execution_mode_via_autonomy_set() {
    use ycoding_desktop::application::SessionChange;
    use ycoding_desktop::ui::ExecutionMode;
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    for (current, next) in [("sandboxed", "full_access"), ("full_access", "sandboxed")] {
        let client = Script::new(move |request| {
            Box::pin(async move {
                let body = request_data(&request);
                assert_eq!(
                    get(&body, "params"),
                    &json_domain(json!({"sessionID": SESSION}))
                );
                let mode = match operation(&request).diagnostic_name.as_str() {
                    "session.autonomy.get" => current,
                    "session.autonomy.set" => {
                        assert_eq!(
                            get(&body, "payload"),
                            &json_domain(json!({"execution": next}))
                        );
                        next
                    }
                    name => panic!("unexpected {name}"),
                };
                Ok(success(
                    request,
                    json!({"data":{
                        "mode":"normal",
                        "permissions":"manual",
                        "guardrails":"manual",
                        "answers":"manual",
                        "effective":{"permissions":"manual","guardrails":"manual","answers":"manual",
                            "inherited":{},"deferred":false,"guardrailsEnabled":true,"execution":mode}
                    }}),
                ))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        workspace
            .manage_session(1, SESSION, SessionChange::Sandbox)
            .await
            .unwrap();
        assert_eq!(
            client
                .calls()
                .iter()
                .map(|call| operation(call).diagnostic_name.as_str())
                .collect::<Vec<_>>(),
            ["session.autonomy.get", "session.autonomy.set"],
        );
    }

    let stale_client = Script::new(|request| {
        Box::pin(async move {
            assert_eq!(operation(&request).diagnostic_name, "session.autonomy.get");
            Ok(success(
                request,
                json!({"data":{
                    "mode":"normal",
                    "permissions":"manual",
                    "guardrails":"manual",
                    "answers":"manual",
                    "effective":{"permissions":"manual","guardrails":"manual","answers":"manual",
                        "inherited":{},"deferred":false,"guardrailsEnabled":true,"execution":"full_access"}
                }}),
            ))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, stale_client.clone()).unwrap();
    assert!(matches!(
        workspace
            .manage_session(
                1,
                SESSION,
                SessionChange::SetExecution {
                    expected: Some(ExecutionMode::Sandboxed),
                    execution: ExecutionMode::FullAccess,
                },
            )
            .await,
        Err(WorkspaceError::NotSent(_))
    ));
    assert_eq!(stale_client.calls().len(), 1);
}

#[compio::test]
async fn approve_for_me_sets_all_three_categories_and_validates_confirmation() {
    use ycoding_desktop::application::SessionChange;
    use ycoding_desktop::ui::Autonomy;
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        Box::pin(async move {
            assert_eq!(operation(&request).diagnostic_name, "session.autonomy.set");
            let body = request_data(&request);
            assert_eq!(
                get(&body, "params"),
                &json_domain(json!({"sessionID": SESSION}))
            );
            assert_eq!(
                get(&body, "payload"),
                &json_domain(json!({
                    "permissions": "approve_for_me",
                    "guardrails": "approve_for_me",
                    "answers": "approve_for_me"
                }))
            );
            Ok(success(
                request,
                json!({"data":{
                    "mode":"normal",
                    "permissions":"approve_for_me",
                    "guardrails":"approve_for_me",
                    "answers":"approve_for_me",
                    "effective":{
                        "permissions":"approve_for_me",
                        "guardrails":"approve_for_me",
                        "answers":"approve_for_me",
                        "inherited":{},
                        "deferred":false,
                        "guardrailsEnabled":true,
                        "execution":"sandboxed"
                    }
                }}),
            ))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    workspace
        .manage_session(
            1,
            SESSION,
            SessionChange::SetApproval(Autonomy::ApproveForMe),
        )
        .await
        .unwrap();
    assert_eq!(client.calls().len(), 1);

    let defaults_client = Script::new(|request| {
        Box::pin(async move {
            let body = request_data(&request);
            let guardrails = match operation(&request).diagnostic_name.as_str() {
                "autonomyDefaults.get" => "manual",
                "autonomyDefaults.set" => {
                    assert_eq!(
                        get(&body, "payload"),
                        &json_domain(json!({"guardrails": "approve_for_me"}))
                    );
                    "approve_for_me"
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(
                request,
                json!({"data":{"permissions":"manual","guardrails":guardrails,"answers":"manual"}}),
            ))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, defaults_client.clone()).unwrap();
    workspace
        .manage_session(
            1,
            SESSION,
            SessionChange::SaveAutonomyDefault {
                category: ycoding_desktop::ui::AutonomyCategory::Guardrails,
                mode: Autonomy::ApproveForMe,
                previous: Autonomy::Manual,
            },
        )
        .await
        .unwrap();
    assert_eq!(defaults_client.calls().len(), 2);
}

#[compio::test]
async fn redo_checks_the_staged_revert_before_clearing_it() {
    use ycoding_desktop::application::SessionChange;
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    for (staged, expected, allowed) in [
        (false, "msg_test", false),
        (true, "msg_old", false),
        (true, "msg_test", true),
    ] {
        let client = Script::new(move |request| {
            Box::pin(async move {
                let data = match operation(&request).diagnostic_name.as_str() {
                    "session.get" => {
                        let mut data = json!({"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}});
                        if staged {
                            data["revert"] = json!({"messageID":"msg_test"});
                        }
                        json!({"data":data})
                    }
                    "session.revert.clear" => json!({"data":{}}),
                    other => panic!("unexpected {other}"),
                };
                Ok(success(request, data))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        let result = workspace
            .manage_session(1, SESSION, SessionChange::Redo(expected.into()))
            .await;
        assert_eq!(result.is_ok(), allowed);
        assert_eq!(
            client
                .calls()
                .iter()
                .filter(|call| operation(call).diagnostic_name == "session.revert.clear")
                .count(),
            usize::from(allowed)
        );
    }
}

#[compio::test]
async fn disconnected_workspace_does_not_send() {
    assert!(matches!(
        Workspace::default().stop("ses_example").await,
        Err(WorkspaceError::NotSent(_))
    ));
}

#[compio::test]
async fn pending_edit_checks_the_open_revision_without_withdrawing_or_resending() {
    use ycoding_desktop::ui::PendingInputAction;
    let client = Script::new(|request| {
        Box::pin(async move {
            let result = match operation(&request).diagnostic_name.as_str() {
                "session.pending.list" => json!({"data":[
                    {"id":"msg_a","sessionID":"ses_fixture","admittedSeq":1,"timeCreated":1,"editRevision":0,"type":"user","delivery":"queue","data":{"text":"first"}},
                    {"id":"msg_b","sessionID":"ses_fixture","admittedSeq":2,"timeCreated":2,"type":"user","delivery":"queue","data":{"text":"second"}}
                ]}),
                "session.pending.edit" => {
                    workspace_support::assert_request_data(
                        &request,
                        json!({"params":{"sessionID":"ses_fixture","messageID":"msg_a"},"payload":{"expectedRevision":0,"text":"New\n  text "}}),
                    );
                    json!({"data":{"editRevision":1}})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, result))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let rows = workspace
        .pending_inputs("ses_fixture")
        .await
        .unwrap()
        .value
        .data;
    assert_eq!(rows[0].edit_revision, Some(0));
    assert_eq!(rows[1].edit_revision, None);
    let change = |expected_revision| PendingInputAction::Edit {
        expected_revision,
        text: "New\n  text ".into(),
        token: 1,
    };
    for (id, revision) in [("msg_a", 1), ("msg_b", 0), ("msg_missing", 0)] {
        assert!(matches!(
            workspace
                .change_pending_input(1, "ses_fixture", id, change(revision))
                .await,
            Err(WorkspaceError::NotSent(_))
        ));
    }
    workspace
        .change_pending_input(1, "ses_fixture", "msg_a", change(0))
        .await
        .unwrap();
    assert_eq!(
        client
            .calls()
            .iter()
            .filter(|r| operation(r).diagnostic_name == "session.pending.edit")
            .count(),
        1
    );
}

#[compio::test]
async fn pending_messages_keep_user_order_and_actions_recheck_the_live_revision() {
    use ycoding_desktop::ui::{PendingDelivery, PendingInputAction};
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const FIRST: &str = "msg_22345678-1234-4abc-8def-123456789abc";
    const SECOND: &str = "msg_32345678-1234-4abc-8def-123456789abc";
    const SYNTHETIC: &str = "msg_42345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        Box::pin(async move {
            let data = match operation(&request).diagnostic_name.as_str() {
                "session.pending.list" => json!({"data":[
                {"id":FIRST,"sessionID":SESSION,"admittedSeq":1,"timeCreated":1,"type":"user","delivery":"queue","data":{"text":"first"}},
                {"id":SYNTHETIC,"sessionID":SESSION,"admittedSeq":2,"timeCreated":2,"type":"synthetic","delivery":"queue","data":{"text":"internal"}},
                {"id":"msg_52345678-1234-4abc-8def-123456789abc","sessionID":SESSION,"admittedSeq":3,"timeCreated":3,"type":"user","delivery":"queue","data":{"text":"internal","metadata":{"source":"system"}}},
                {"id":"msg_62345678-1234-4abc-8def-123456789abc","sessionID":SESSION,"admittedSeq":4,"timeCreated":4,"type":"user","delivery":"queue","data":{"text":"Project notification: internal"}},
                {"id":SECOND,"sessionID":SESSION,"admittedSeq":3,"timeCreated":3,"type":"user","delivery":"steer","data":{"text":"second"}}
                ]}),
                "session.pending.remove" | "session.pending.steer" => json!({"data":{}}),
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let items = workspace.pending_inputs(SESSION).await.unwrap();
    assert_eq!(items.revision, 1);
    assert_eq!(
        items
            .value
            .data
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        [FIRST, SECOND]
    );
    assert_eq!(items.value.data[0].delivery, PendingDelivery::Queue);
    assert_eq!(items.value.data[1].delivery, PendingDelivery::Steer);
    assert!(
        workspace
            .change_pending_input(1, SESSION, SYNTHETIC, PendingInputAction::Remove)
            .await
            .is_err()
    );
    assert!(
        workspace
            .change_pending_input(2, SESSION, FIRST, PendingInputAction::Steer)
            .await
            .is_err()
    );
    assert!(matches!(
        workspace
            .change_pending_input(1, SESSION, SECOND, PendingInputAction::Steer)
            .await,
        Err(WorkspaceError::NotSent(_))
    ));
    workspace
        .change_pending_input(1, SESSION, SECOND, PendingInputAction::Remove)
        .await
        .unwrap();
    workspace
        .change_pending_input(1, SESSION, FIRST, PendingInputAction::Steer)
        .await
        .unwrap();
    let mutations: Vec<_> = client
        .calls()
        .into_iter()
        .filter(|call| {
            matches!(
                operation(call).diagnostic_name.as_str(),
                "session.pending.remove" | "session.pending.steer"
            )
        })
        .collect();
    assert_eq!(mutations.len(), 2);
    assert_eq!(
        operation(&mutations[0]).diagnostic_name,
        "session.pending.remove"
    );
    assert_eq!(
        text_of(get(
            get(&request_data(&mutations[0]), "params"),
            "messageID"
        )),
        SECOND
    );
    assert_eq!(
        operation(&mutations[1]).diagnostic_name,
        "session.pending.steer"
    );
    assert_eq!(
        text_of(get(
            get(&request_data(&mutations[1]), "params"),
            "messageID"
        )),
        FIRST
    );
}

#[compio::test]
async fn pending_messages_refuse_rows_owned_by_another_session() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        Box::pin(async move {
            Ok(success(
                request,
                json!({"data":[{
                    "id":"msg_22345678-1234-4abc-8def-123456789abc",
                    "sessionID":"ses_22345678-1234-4abc-8def-123456789abc",
                    "admittedSeq":1,"timeCreated":1,"type":"user","delivery":"queue","data":{"text":"wrong owner"}
                }]}),
            ))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client).unwrap();
    assert!(workspace.pending_inputs(SESSION).await.is_err());
}

#[compio::test]
async fn namespaced_command_does_not_wait_for_skills_or_agents() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_22345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        Box::pin(async move {
            let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
            let data = match operation(&request).diagnostic_name.as_str() {
                "session.get" => {
                    json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}}})
                }
                "command.list" => {
                    json!({"location":location,"data":[{"name":"dev:check","template":"Review"}]})
                }
                "skill.list" | "agent.list" => {
                    panic!("a delayed skill or agent listing must not block dispatch")
                }
                "session.command" => {
                    json!({"data":{"admittedSeq":1,"id":MESSAGE,"sessionID":SESSION,"timeCreated":1,"type":"user","delivery":"queue"}})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        target: DraftTarget::Existing,
        text: "/dev:check changes".into(),
        picks: Vec::new(),
    };
    assert_eq!(workspace.send(&draft).await.unwrap().value, SESSION);
    let calls = client.calls();
    let call = calls
        .iter()
        .find(|call| operation(call).diagnostic_name == "session.command")
        .unwrap();
    let body = request_data(call);
    let payload = get(&body, "payload");
    assert_eq!(text_of(get(payload, "id")), MESSAGE);
    assert_eq!(text_of(get(payload, "command")), "dev:check");
    assert_eq!(text_of(get(payload, "arguments")), "changes");
}

#[compio::test]
async fn listed_backend_command_is_admitted_as_a_command_not_a_prompt() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_22345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        Box::pin(async move {
            let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
            let data = match operation(&request).diagnostic_name.as_str() {
                "session.get" => {
                    json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}}})
                }
                "command.list" => {
                    json!({"location":location,"data":[{"name":"review","template":"Review"}]})
                }
                "skill.list" | "agent.list" => json!({"location":location,"data":[]}),
                "session.command" => {
                    json!({"data":{"admittedSeq":1,"id":MESSAGE,"sessionID":SESSION,"timeCreated":1,"type":"user","delivery":"queue"}})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        target: DraftTarget::Existing,
        text: "/review changes".into(),
        picks: Vec::new(),
    };
    assert_eq!(workspace.send(&draft).await.unwrap().value, SESSION);
    let calls = client.calls();
    let call = calls
        .iter()
        .find(|call| operation(call).diagnostic_name == "session.command")
        .unwrap();
    let body = request_data(call);
    let payload = get(&body, "payload");
    assert_eq!(text_of(get(payload, "id")), MESSAGE);
    assert_eq!(text_of(get(payload, "command")), "review");
    assert_eq!(text_of(get(payload, "arguments")), "changes");
}

#[compio::test]
async fn unlisted_slash_text_is_sent_as_a_prompt() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_22345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        Box::pin(async move {
            let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
            let data = match operation(&request).diagnostic_name.as_str() {
                "session.get" => {
                    json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}}})
                }
                "command.list" | "skill.list" | "agent.list" => {
                    json!({"location":location,"data":[]})
                }
                "session.prompt" => {
                    json!({"data":{"admittedSeq":1,"id":MESSAGE,"sessionID":SESSION,"timeCreated":1,"type":"user","delivery":"queue"}})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        target: DraftTarget::Existing,
        text: "/unknown text".into(),
        picks: Vec::new(),
    };
    assert_eq!(workspace.send(&draft).await.unwrap().value, SESSION);
    let calls = client.calls();
    let call = calls
        .iter()
        .find(|call| operation(call).diagnostic_name == "session.prompt")
        .unwrap();
    let body = request_data(call);
    assert_eq!(text_of(get(get(&body, "payload"), "text")), "/unknown text");
}

#[compio::test]
async fn slash_text_is_not_sent_when_command_catalog_fails() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        Box::pin(async move {
            let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
            let data = match operation(&request).diagnostic_name.as_str() {
                "session.get" => {
                    json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}}})
                }
                "command.list" => return Err(ClientError::Unavailable),
                "skill.list" | "agent.list" => json!({"location":location,"data":[]}),
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: "msg_22345678-1234-4abc-8def-123456789abc".into(),
        target: DraftTarget::Existing,
        text: "/review changes".into(),
        picks: Vec::new(),
    };
    assert!(matches!(
        workspace.send(&draft).await,
        Err(WorkspaceError::NotSent(_))
    ));
    assert!(client.calls().iter().all(|call| !matches!(
        operation(call).diagnostic_name.as_str(),
        "session.prompt" | "session.command"
    )));
}

#[compio::test]
async fn session_cursor_stays_bound_and_refresh_keeps_earlier_cursor() {
    let client = Script::new(|request| {
        Box::pin(async move {
            assert_eq!(operation(&request).diagnostic_name, "session.list");
            Ok(success(
                request,
                json!({"data":{"data":[],"cursor":{"next":"first"}}}),
            ))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let first = workspace
        .sessions(PageInput {
            search: format!("  {}  ", "é".repeat(128)),
            cursor: None,
        })
        .await
        .unwrap();
    let cursor = first.value.next.unwrap();
    workspace.sessions(PageInput::default()).await.unwrap();
    workspace
        .sessions(PageInput {
            search: String::new(),
            cursor: Some((first.revision, cursor.clone())),
        })
        .await
        .unwrap();
    let beyond = workspace
        .sessions(PageInput {
            search: "é".repeat(129),
            cursor: None,
        })
        .await;
    assert!(beyond.is_err());
    let calls = client.calls();
    assert_eq!(calls.len(), 3);
    for request in &calls {
        let body = request_data(request);
        let query = get(&body, "query");
        assert_eq!(get(query, "background"), &json_domain(json!("exclude")));
        assert_eq!(get(query, "limit"), &json_domain(json!(40)));
    }
    assert_eq!(
        get(get(&request_data(&calls[0]), "query"), "search"),
        &json_domain(json!("é".repeat(128)))
    );
    assert_eq!(
        get(get(&request_data(&calls[2]), "query"), "cursor"),
        &json_domain(json!("first"))
    );
    workspace.disconnect();
    workspace.connect(2, client.clone()).unwrap();
    assert!(
        workspace
            .sessions(PageInput {
                search: String::new(),
                cursor: Some((1, cursor.clone()))
            })
            .await
            .is_err()
    );
    assert!(
        workspace
            .sessions(PageInput {
                search: String::new(),
                cursor: Some((2, cursor))
            })
            .await
            .is_err()
    );
    assert_eq!(client.calls().len(), 3);
}

#[compio::test]
async fn pin_late_result_is_unconfirmed_and_is_not_sent_again() {
    let entered = Arc::new(WaitQueue::new());
    let finish = Arc::new(WaitQueue::new());
    let client = Script::new({
        let (entered, finish) = (entered.clone(), finish.clone());
        move |request| {
            let (entered, finish) = (entered.clone(), finish.clone());
            Box::pin(async move {
                entered.wake();
                let _ = finish.wait().await;
                Ok(success(request, json!({"data":{}})))
            })
        }
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let pending = compio::runtime::spawn({
        let workspace = workspace.clone();
        async move { workspace.pin(1, "ses_example", true).await }
    });
    compio::time::timeout(std::time::Duration::from_secs(2), entered.wait())
        .await
        .unwrap()
        .unwrap();
    workspace.connect(2, client.clone()).unwrap();
    finish.wake();
    assert!(matches!(
        pending.await.unwrap(),
        Err(WorkspaceError::NotConfirmed(_))
    ));
    assert!(matches!(
        workspace.pin(1, "ses_example", false).await,
        Err(WorkspaceError::NotSent(_))
    ));
    assert_eq!(client.calls().len(), 1);
    assert_eq!(operation(&client.calls()[0]).diagnostic_name, "session.pin");
}

#[compio::test]
async fn reply_reactions_send_rate_clear_and_regenerate_for_the_reply() {
    use ycoding_desktop::ui::{Rating, Reaction};
    let client = Script::new(|request| {
        let data = match operation(&request).diagnostic_name.as_str() {
            "session.regenerate" => {
                json!({"data":{"admittedSeq":4,"id":"msg_22345678-1234-4abc-8def-123456789abc","sessionID":"ses_example","timeCreated":1,"type":"user","delivery":"steer"}})
            }
            _ => json!({"data":{}}),
        };
        Box::pin(async move { Ok(success(request, data)) })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    for reaction in [
        Reaction::Rate(Some(Rating::Down)),
        Reaction::Rate(None),
        Reaction::Regenerate,
    ] {
        workspace
            .react(1, "ses_example", "msg_reply", reaction)
            .await
            .unwrap();
    }
    let calls = client.calls();
    let sent: Vec<_> = calls
        .iter()
        .map(|call| operation(call).diagnostic_name.as_str())
        .collect();
    assert_eq!(
        sent,
        [
            "session.message.rate",
            "session.message.rate",
            "session.regenerate"
        ]
    );
    workspace_support::assert_request_data(
        &calls[0],
        json!({"params":{"sessionID":"ses_example"},"payload":{"messageID":"msg_reply","rating":"down"}}),
    );
    workspace_support::assert_request_data(
        &calls[1],
        json!({"params":{"sessionID":"ses_example"},"payload":{"messageID":"msg_reply"}}),
    );
    workspace_support::assert_request_data(
        &calls[2],
        json!({"params":{"sessionID":"ses_example"},"payload":{"messageID":"msg_reply"}}),
    );
    workspace.connect(2, client.clone()).unwrap();
    assert!(matches!(
        workspace
            .react(1, "ses_example", "msg_reply", Reaction::Regenerate)
            .await,
        Err(WorkspaceError::NotSent(_))
    ));
    assert_eq!(client.calls().len(), 3);
}

#[compio::test]
async fn explicit_draft_retry_keeps_both_ids_and_rechecks_inventory() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_22345678-1234-4abc-8def-123456789abc";
    let prompts = AtomicUsize::new(0);
    let client = Script::new(move |request| {
        let result = match operation(&request).diagnostic_name.as_str() {
            "project.inventory" => Ok(success(
                request,
                json!({"data":{"data":[{"projectID":"prj_example","projectWorktree":"/synthetic","directory":"/synthetic","sessions":0,"timeActive":0,"available":true}],"cursor":{}}}),
            )),
            "session.create" => Ok(success(
                request,
                json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Draft","location":{"directory":"/synthetic"}}}),
            )),
            "session.prompt" if prompts.fetch_add(1, Ordering::SeqCst) == 0 => {
                Err(ClientError::Unavailable)
            }
            "session.prompt" => Ok(success(
                request,
                json!({"data":{"admittedSeq":1,"id":MESSAGE,"sessionID":SESSION,"timeCreated":1,"type":"user","delivery":"queue"}}),
            )),
            operation => panic!("unexpected {operation}"),
        };
        Box::pin(async move { result })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        target: DraftTarget::New {
            directory: Some("/synthetic".into()),
        },
        text: "Exact draft".into(),
        picks: Vec::new(),
    };
    assert!(matches!(
        workspace.send(&draft).await,
        Err(WorkspaceError::NotConfirmed(_))
    ));
    assert_eq!(client.calls().len(), 3);
    assert_eq!(workspace.send(&draft).await.unwrap().value, SESSION);
    let calls = client.calls();
    assert_eq!(
        calls
            .iter()
            .map(|request| operation(request).diagnostic_name.as_str())
            .collect::<Vec<_>>(),
        [
            "project.inventory",
            "session.create",
            "session.prompt",
            "project.inventory",
            "session.create",
            "session.prompt"
        ]
    );
    assert_eq!(calls[1].payload, calls[4].payload);
    assert_eq!(calls[2].payload, calls[5].payload);
    assert_eq!(
        get(get(&request_data(&calls[1]), "payload"), "id"),
        &json_domain(json!(SESSION))
    );
    assert_eq!(
        get(get(&request_data(&calls[2]), "payload"), "id"),
        &json_domain(json!(MESSAGE))
    );
}

#[compio::test]
async fn directory_status_resolves_decisions_to_their_root_and_fences_stale_revisions() {
    let client = Script::new(|request| {
        Box::pin(async move {
            let data = match operation(&request).diagnostic_name.as_str() {
                "session.outstanding" => {
                    json!({"data":["ses_root"],"running":["ses_root"],"failed":[],"lost":[]})
                }
                "decision.list" => {
                    json!({"data":[{"id":"per_read","kind":"permission","sessionID":"ses_child","sessionTitle":"Child","directory":"/synthetic","summary":"Allow read?","decide":[]}]})
                }
                "session.get" => {
                    let ycoding_protocol::v5::scope::Target::Session(id) =
                        request.scope.target.as_ref().unwrap()
                    else {
                        panic!("expected session scope")
                    };
                    let mut row = json!({"id":id,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}});
                    if id == "ses_child" {
                        row["parentID"] = json!("ses_root");
                    } else {
                        assert_eq!(id, "ses_root");
                    }
                    json!({"data":row})
                }
                name => panic!("unexpected {name}"),
            };
            Ok(success(request, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let (running, waiting) = workspace.directory_activity(1).await;
    assert_eq!(running.unwrap(), ["ses_root".to_owned()].into());
    assert_eq!(waiting.unwrap(), ["ses_root".to_owned()].into());
    assert_eq!(workspace.directory_activity(2).await, (None, None));
    assert_eq!(client.calls().len(), 4);
}

#[compio::test]
async fn active_session_switches_once_with_the_listed_effort_without_sending_stop() {
    use ycoding_desktop::workspace::{ModelChoice, ModelIdentity};
    let client = Script::new(|request| {
        Box::pin(async move {
            let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
            let model = json!({"id":"code","modelID":"api-code","providerID":"fixture","name":"Code","capabilities":{"tools":true,"input":["text"],"output":["text"]},"variants":[{"id":"high"}],"time":{"released":1},"cost":[],"status":"active","enabled":true,"limit":{"context":4096,"output":96}});
            let result = match operation(&request).diagnostic_name.as_str() {
                "session.get" => {
                    json!({"data":{"id":"ses_active","projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Active","location":{"directory":"/synthetic"}}})
                }
                "session.active" => json!({"data":{"ses_active":{"type":"running"}}}),
                "model.list" => json!({"location":location,"data":[model]}),
                "agent.list" => json!({"location":location,"data":[]}),
                "model.default" => {
                    let mut selected = model;
                    selected["selection"] = json!({"id":"code","providerID":"fixture"});
                    json!({"location":location,"data":selected})
                }
                "session.switchModel" => {
                    let body = request_data(&request);
                    assert_eq!(
                        get(get(&body, "params"), "sessionID"),
                        &json_domain(json!("ses_active"))
                    );
                    assert_eq!(
                        get(get(&body, "payload"), "model"),
                        &json_domain(json!({"id":"code","providerID":"fixture","variant":"high"}))
                    );
                    json!({"data":{}})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, result))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let choice = ModelChoice {
        identity: ModelIdentity {
            id: "code".into(),
            provider_id: "fixture".into(),
        },
        variant: Some("high".into()),
        profile: None,
    };
    workspace
        .switch_model(1, "ses_active", choice)
        .await
        .unwrap();
    assert_eq!(
        client
            .calls()
            .iter()
            .filter(|request| operation(request).diagnostic_name == "session.switchModel")
            .count(),
        1
    );
}

#[compio::test]
async fn staged_controls_reconcile_uncertain_writes_before_admitting_the_first_prompt() {
    use ycoding_desktop::{
        ui::Autonomy,
        workspace::{DraftProgress, ModelChoice, ModelIdentity},
    };
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_22345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        Box::pin(async move {
            let selection = json!({"providerID":"fixture","id":"code","variant":"high"});
            let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
            let body = request_data(&request);
            let result = match operation(&request).diagnostic_name.as_str() {
                "session.create" | "session.get" => {
                    json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Draft","location":{"directory":"/synthetic"},"model":selection}})
                }
                "session.active" => json!({"data":{}}),
                "model.list" => {
                    json!({"location":location, "data":[{"id":"code","modelID":"api-code","providerID":"fixture","name":"Code","capabilities":{"tools":true,"input":["text"],"output":["text"]},"variants":[{"id":"high"}],"time":{"released":1},"cost":[],"status":"active","enabled":true,"limit":{"context":4096,"output":96}}]})
                }
                "agent.list" => json!({"location":location,"data":[]}),
                "model.default" => {
                    json!({"location":location,"data":{"id":"code","modelID":"api-code","providerID":"fixture","name":"Code","capabilities":{"tools":true,"input":["text"],"output":["text"]},"variants":[{"id":"high"}],"time":{"released":1},"cost":[],"status":"active","enabled":true,"limit":{"context":4096,"output":96},"selection":{"id":"code","providerID":"fixture"}}})
                }
                "session.switchModel" => {
                    let model = get(get(&body, "payload"), "model");
                    assert_eq!(get(model, "variant"), &json_domain(json!("high")));
                    return Err(ClientError::Unavailable);
                }
                "session.autonomy.set" => {
                    for key in ["permissions", "guardrails", "answers"] {
                        assert_eq!(
                            get(get(&body, "payload"), key),
                            &json_domain(json!("manual"))
                        );
                    }
                    return Err(ClientError::Unavailable);
                }
                "session.autonomy.get" => {
                    json!({"data":{"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual","effective":{"permissions":"manual","guardrails":"manual","answers":"manual","inherited":{},"deferred":false,"guardrailsEnabled":true,"execution":"sandboxed"}}})
                }
                "session.prompt" => {
                    json!({"data":{"admittedSeq":1,"id":MESSAGE,"sessionID":SESSION,"timeCreated":1,"type":"user","delivery":"queue"}})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, result))
        })
    });
    let workspace = Workspace::new(Some("/synthetic".into())).unwrap();
    workspace.connect(1, client.clone()).unwrap();
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        target: DraftTarget::New { directory: None },
        text: "Exact draft".into(),
        picks: Vec::new(),
    };
    let model = ModelChoice {
        identity: ModelIdentity {
            id: "code".into(),
            provider_id: "fixture".into(),
        },
        variant: Some("high".into()),
        profile: None,
    };
    let mut progress = DraftProgress::default();
    for _ in 0..2 {
        assert!(matches!(
            workspace
                .send_staged(&draft, Some(&model), Some(Autonomy::Manual), &mut progress)
                .await,
            Err(WorkspaceError::NotConfirmed(_))
        ));
        assert!(
            client
                .calls()
                .iter()
                .all(|call| operation(call).diagnostic_name != "session.prompt")
        );
    }
    assert_eq!(
        workspace
            .send_staged(&draft, Some(&model), Some(Autonomy::Manual), &mut progress)
            .await
            .unwrap()
            .value,
        SESSION
    );
    let calls = client.calls();
    for name in [
        "session.create",
        "session.switchModel",
        "session.autonomy.set",
        "session.autonomy.get",
        "session.prompt",
    ] {
        assert_eq!(
            calls
                .iter()
                .filter(|call| operation(call).diagnostic_name == name)
                .count(),
            1,
            "{name}"
        );
    }
}

#[compio::test]
async fn composer_catalog_reads_commands_and_skills_for_the_directory() {
    let client = Script::new(|request| {
        Box::pin(async move {
            let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
            let data = match operation(&request).diagnostic_name.as_str() {
                "command.list" => {
                    json!({"location":location,"data":[{"name":"review","template":"Review","description":"Review changes"}]})
                }
                "skill.list" => {
                    json!({"location":location,"data":[{"id":"garm","name":"Garm","slash":true,"autoinvoke":false,"location":"/synthetic/.ycoding/skills/garm","content":"Guard"}]})
                }
                "agent.list" => {
                    let agent = |name: &str, hidden: bool| json!({"id":name,"name":name,"description":format!("{name} agent"),"mode":"all","hidden":hidden,"request":{"settings":{},"headers":{},"body":{}},"permissions":[]});
                    json!({"location":location,"data":[agent("build",false),agent("secret",true)]})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, data))
        })
    });
    let workspace = Workspace::new(Some("/synthetic".into())).unwrap();
    workspace.connect(3, client.clone()).unwrap();
    let catalog = workspace
        .composer_catalog(3, ycoding_desktop::workspace::Source::Directory(None))
        .await
        .unwrap();
    assert_eq!(catalog.revision, 3);
    assert_eq!(catalog.value.commands[0].name, "review");
    assert_eq!(catalog.value.skills[0].name, "Garm");
    assert_eq!(catalog.value.command_error, None);
    assert_eq!(catalog.value.agent_error, None);
    assert_eq!(
        catalog
            .value
            .agents
            .iter()
            .map(|agent| agent.name.as_str())
            .collect::<Vec<_>>(),
        ["build"]
    );
    let calls = client.calls();
    assert_eq!(calls.len(), 3);
    for call in &calls {
        let data = request_data(call);
        let query = get(&data, "query");
        assert_eq!(
            get(get(query, "location"), "directory"),
            &json_domain(json!("/synthetic"))
        );
    }
    assert!(
        workspace
            .composer_catalog(2, ycoding_desktop::workspace::Source::Directory(None))
            .await
            .is_err()
    );
}

#[compio::test]
async fn file_search_lists_or_finds_relative_entries_at_the_source_location() {
    let client = Script::new(|request| {
        Box::pin(async move {
            let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
            let data = match operation(&request).diagnostic_name.as_str() {
                "fs.list" => {
                    json!({"location":location,"data":[{"path":"src","type":"directory"}]})
                }
                "fs.find" => {
                    json!({"location":location,"data":[{"path":"src/main.rs","type":"file"}]})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, data))
        })
    });
    let workspace = Workspace::new(Some("/synthetic".into())).unwrap();
    workspace.connect(4, client.clone()).unwrap();
    let source = || ycoding_desktop::workspace::Source::Directory(None);
    let listed = workspace.find_files(4, source(), "").await.unwrap();
    assert_eq!(listed.revision, 4);
    assert_eq!(
        listed.value,
        [ycoding_desktop::slash::FileEntry {
            path: "src".into(),
            directory: true
        }]
    );
    let found = workspace.find_files(4, source(), "main").await.unwrap();
    assert_eq!(found.value[0].path, "src/main.rs");
    assert!(workspace.find_files(4, source(), "a\0b").await.is_err());
    assert!(workspace.find_files(3, source(), "main").await.is_err());
    let calls = client.calls();
    assert_eq!(
        calls
            .iter()
            .map(|call| operation(call).diagnostic_name.as_str())
            .collect::<Vec<_>>(),
        ["fs.list", "fs.find"]
    );
    let query = get(&request_data(&calls[1]), "query").clone();
    assert_eq!(get(&query, "query"), &json_domain(json!("main")));
    assert_eq!(get(&query, "limit"), &json_domain(json!(20)));
    assert_eq!(
        get(get(&query, "location"), "directory"),
        &json_domain(json!("/synthetic"))
    );
}

const MEMBER: &str = "ses_32345678-1234-4abc-8def-123456789abc";

#[compio::test]
async fn member_attach_and_detach_use_the_named_operations_and_check_confirmation() {
    use ycoding_desktop::application::ProjectChange;
    let client = Script::new(|request| {
        Box::pin(async move {
            match operation(&request).diagnostic_name.as_str() {
                "coordination.attach" => Ok(success(
                    request,
                    json!({"data":{"groupID":"cgrp_1","sessionID":MEMBER,"location":{"directory":"/synthetic"},"ownerSessionID":MEMBER,"reconciled":false}}),
                )),
                "coordination.detach" => Ok(success(
                    request,
                    json!({"data":{"sessionID":MEMBER,"removed":false}}),
                )),
                _ => Err(ClientError::Unavailable),
            }
        })
    });
    let workspace = Workspace::default();
    workspace.connect(5, client.clone()).unwrap();
    let attached = workspace
        .change_project(
            5,
            ProjectChange::Attach {
                id: "cgrp_1".into(),
                session_id: MEMBER.into(),
            },
        )
        .await;
    assert_eq!(
        attached.unwrap_err(),
        WorkspaceError::Read(
            "The Project change was confirmed, but the Projects view could not be refreshed."
        )
    );
    let attach = request_data(&client.calls()[0]);
    assert_eq!(
        get(get(&attach, "params"), "groupID"),
        &json_domain(json!("cgrp_1"))
    );
    assert_eq!(
        get(get(&attach, "payload"), "sessionID"),
        &json_domain(json!(MEMBER))
    );
    let detached = workspace
        .change_project(
            5,
            ProjectChange::Detach {
                id: "cgrp_1".into(),
                session_id: MEMBER.into(),
                stop: false,
            },
        )
        .await;
    assert_eq!(
        detached.unwrap_err(),
        WorkspaceError::NotConfirmed(
            "Member removal was not confirmed. Refresh Projects before retrying."
        )
    );
    let calls = client.calls();
    let detach = calls
        .iter()
        .find(|call| operation(call).diagnostic_name == "coordination.detach")
        .unwrap();
    let detach = request_data(detach);
    assert_eq!(
        get(get(&detach, "params"), "sessionID"),
        &json_domain(json!(MEMBER))
    );
    assert!(
        workspace
            .change_project(
                4,
                ProjectChange::Detach {
                    id: "cgrp_1".into(),
                    session_id: MEMBER.into(),
                    stop: false,
                },
            )
            .await
            .is_err()
    );
    assert_eq!(client.calls().len(), calls.len());
}

#[compio::test]
async fn deleting_or_creating_a_member_refuses_an_unread_project() {
    use ycoding_desktop::application::ProjectChange;
    let client = Script::new(|request| {
        Box::pin(async move {
            assert_eq!(operation(&request).diagnostic_name, "coordination.get");
            Err(ClientError::Unavailable)
        })
    });
    let workspace = Workspace::default();
    workspace.connect(5, client.clone()).unwrap();
    for change in [
        ProjectChange::DeleteMember {
            id: "cgrp_1".into(),
            revision: 2,
            session_id: MEMBER.into(),
        },
        ProjectChange::NewMember {
            id: "cgrp_1".into(),
            revision: 2,
            directory: "/synthetic".into(),
            title: None,
        },
    ] {
        assert!(matches!(
            workspace.change_project(5, change).await,
            Err(WorkspaceError::NotSent(_))
        ));
    }
    assert_eq!(client.calls().len(), 2);
}

#[compio::test]
async fn sibling_ids_page_through_every_subagent_and_report_an_unreadable_list() {
    const PARENT: &str = "ses_42345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|_| Box::pin(async { Err(ClientError::Unavailable) }));
    let workspace = Workspace::default();
    workspace.connect(6, client.clone()).unwrap();
    assert!(workspace.subagent_ids(PARENT).await.is_err());
    let call = request_data(&client.calls()[0]);
    assert_eq!(
        get(get(&call, "params"), "parentID"),
        &json_domain(json!(PARENT))
    );
    assert_eq!(get(get(&call, "query"), "limit"), &json_domain(json!(10)));
    assert!(workspace.subagent_ids("not-a-session").await.is_err());
    assert_eq!(client.calls().len(), 1);
}

fn text_of(domain: &ycoding_protocol::domain_json::Domain) -> String {
    let ycoding_protocol::domain_json::Domain::Text(units) = domain else {
        panic!("expected text")
    };
    String::from_utf16(units).unwrap()
}

#[compio::test]
async fn picked_files_and_agents_reach_the_prompt_with_utf16_mentions() {
    use ycoding_desktop::slash::MentionPick;
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_22345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        assert_eq!(operation(&request).diagnostic_name, "session.prompt");
        Box::pin(async move {
            Ok(success(
                request,
                json!({"data":{"admittedSeq":1,"id":MESSAGE,"sessionID":SESSION,"timeCreated":1,"type":"user","delivery":"queue"}}),
            ))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let file = MentionPick::File {
        display: "@src/main.rs".into(),
        uri: "file:///synthetic/src/main.rs".into(),
    };
    let agent = MentionPick::Agent {
        display: "@review".into(),
        name: "review".into(),
    };
    let edited_away = MentionPick::Agent {
        display: "@gone".into(),
        name: "gone".into(),
    };
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        target: DraftTarget::Existing,
        text: "🙂 Ask @review about @src/main.rs".into(),
        picks: vec![file, agent, edited_away],
    };
    assert_eq!(workspace.send(&draft).await.unwrap().value, SESSION);
    let calls = client.calls();
    assert_eq!(calls.len(), 1);
    let body = request_data(&calls[0]);
    let payload = get(&body, "payload");
    assert_eq!(get(payload, "text"), &json_domain(json!(draft.text)));
    let ycoding_protocol::domain_json::Domain::List(files) = get(payload, "files") else {
        panic!("expected files")
    };
    let ycoding_protocol::domain_json::Domain::List(agents) = get(payload, "agents") else {
        panic!("expected agents")
    };
    assert_eq!(files.len(), 1);
    assert_eq!(agents.len(), 1);
    assert_eq!(
        text_of(get(&files[0], "uri")),
        "file:///synthetic/src/main.rs"
    );
    assert_eq!(text_of(get(&files[0], "name")), "main.rs");
    assert_eq!(text_of(get(&agents[0], "name")), "review");
    for (item, start, end, text) in [
        (&files[0], 21, 33, "@src/main.rs"),
        (&agents[0], 7, 14, "@review"),
    ] {
        let mention = get(item, "mention");
        assert_eq!(get(mention, "start"), &json_domain(json!(start)));
        assert_eq!(get(mention, "end"), &json_domain(json!(end)));
        assert_eq!(text_of(get(mention, "text")), text);
    }

    let plain = Draft {
        text: "No mentions here".into(),
        picks: vec![MentionPick::Agent {
            display: "@review".into(),
            name: "review".into(),
        }],
        ..draft.clone()
    };
    workspace.send(&plain).await.unwrap();
    let body = request_data(&client.calls()[1]);
    let ycoding_protocol::domain_json::Domain::Object(fields) = get(&body, "payload") else {
        panic!("expected payload")
    };
    let keys: Vec<_> = fields
        .iter()
        .map(|(key, _)| String::from_utf16(key).unwrap())
        .filter(|key| key == "files" || key == "agents")
        .collect();
    assert!(keys.is_empty(), "{keys:?}");

    for picks in [
        vec![MentionPick::Agent {
            display: "@review".into(),
            name: "two words".into(),
        }],
        vec![MentionPick::File {
            display: "@review".into(),
            uri: "https://example.test/review".into(),
        }],
        vec![MentionPick::File {
            display: "@review".into(),
            uri: "file://remote.example/review".into(),
        }],
    ] {
        assert!(matches!(
            workspace
                .send(&Draft {
                    picks,
                    ..draft.clone()
                })
                .await,
            Err(WorkspaceError::NotSent("Invalid message."))
        ));
    }
    assert_eq!(client.calls().len(), 2);
}

#[compio::test]
async fn stashed_mention_picks_restore_into_the_prompt_with_their_offsets() {
    use ycoding_desktop::{settings, slash::MentionPick, stash};
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_32345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        assert_eq!(operation(&request).diagnostic_name, "session.prompt");
        Box::pin(async move {
            Ok(success(
                request,
                json!({"data":{"admittedSeq":1,"id":MESSAGE,"sessionID":SESSION,"timeCreated":1,"type":"user","delivery":"queue"}}),
            ))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let directory = std::env::temp_dir().join(format!(
        "ycoding-desktop-stash-picks-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join("settings.json");
    let text = "🙂 Ask @review about @src/main.rs [Pasted ~3 lines]";
    let pastes = [ycoding_desktop::paste::PastedText {
        label: "[Pasted ~3 lines]".into(),
        text: "first\nsecond\nthird".into(),
    }];
    let picks = [
        MentionPick::File {
            display: "@src/main.rs".into(),
            uri: "file:///synthetic/src/main.rs".into(),
        },
        MentionPick::Agent {
            display: "@review".into(),
            name: "review".into(),
        },
    ];
    let (saved, _) = stash::toggle(&[], text, &picks, &pastes, None, "stash_a".into(), 1);
    settings::save_stashes(&file, &saved).unwrap();
    let (rest, restored) = stash::toggle(
        &settings::load_stashes(&file),
        "",
        &[],
        &[],
        None,
        "stash_b".into(),
        2,
    );
    assert!(rest.is_empty());
    let restored = restored.unwrap();
    assert_eq!(restored.picks, picks);
    assert_eq!(restored.pastes, pastes);
    assert_eq!(restored.text, text);
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        target: DraftTarget::Existing,
        text: restored.text,
        picks: restored.picks,
    };
    workspace.send(&draft).await.unwrap();
    let body = request_data(&client.calls()[0]);
    let payload = get(&body, "payload");
    let ycoding_protocol::domain_json::Domain::List(files) = get(payload, "files") else {
        panic!("expected files")
    };
    let ycoding_protocol::domain_json::Domain::List(agents) = get(payload, "agents") else {
        panic!("expected agents")
    };
    assert_eq!(
        text_of(get(&files[0], "uri")),
        "file:///synthetic/src/main.rs"
    );
    assert_eq!(text_of(get(&agents[0], "name")), "review");
    for (item, start, end, text) in [
        (&files[0], 21, 33, "@src/main.rs"),
        (&agents[0], 7, 14, "@review"),
    ] {
        let mention = get(item, "mention");
        assert_eq!(get(mention, "start"), &json_domain(json!(start)));
        assert_eq!(get(mention, "end"), &json_domain(json!(end)));
        assert_eq!(text_of(get(mention, "text")), text);
    }
    std::fs::remove_dir_all(&directory).unwrap();
}

#[compio::test]
async fn compact_and_rename_send_their_session_operations() {
    use ycoding_desktop::application::SessionChange;
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    let mismatch = Arc::new(AtomicUsize::new(0));
    let client = Script::new({
        let mismatch = mismatch.clone();
        move |request| {
            let body = request_data(&request);
            let data = match operation(&request).diagnostic_name.as_str() {
                "session.compact" => {
                    let id = if mismatch.load(Ordering::SeqCst) == 1 {
                        "cmp_other".to_owned()
                    } else {
                        text_of(get(get(&body, "payload"), "id"))
                    };
                    json!({"data":{"id":id,"sessionID":SESSION,"trigger":"manual","status":"ended","requestedThrough":{"messageID":"msg_last","seq":3},"timeCreated":1}})
                }
                "session.rename" => json!({"data":{}}),
                other => panic!("unexpected {other}"),
            };
            Box::pin(async move { Ok(success(request, data)) })
        }
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    assert_eq!(
        workspace
            .manage_session(1, SESSION, SessionChange::Compact)
            .await
            .unwrap()
            .value,
        None
    );
    workspace
        .manage_session(1, SESSION, SessionChange::Rename(" New title ".into()))
        .await
        .unwrap();
    mismatch.store(1, Ordering::SeqCst);
    assert!(matches!(
        workspace
            .manage_session(1, SESSION, SessionChange::Compact)
            .await,
        Err(WorkspaceError::NotConfirmed(_))
    ));
    let calls = client.calls();
    assert_eq!(
        calls
            .iter()
            .map(|call| operation(call).diagnostic_name.as_str())
            .collect::<Vec<_>>(),
        ["session.compact", "session.rename", "session.compact"]
    );
    let compact = request_data(&calls[0]);
    assert_eq!(
        get(get(&compact, "params"), "sessionID"),
        &json_domain(json!(SESSION))
    );
    let compaction = text_of(get(get(&compact, "payload"), "id"));
    assert!(
        compaction.starts_with("cmp_") && compaction.len() == 40,
        "{compaction}"
    );
    assert_ne!(
        get(get(&request_data(&calls[2]), "payload"), "id"),
        get(get(&compact, "payload"), "id")
    );
    let rename = request_data(&calls[1]);
    assert_eq!(
        get(get(&rename, "params"), "sessionID"),
        &json_domain(json!(SESSION))
    );
    assert_eq!(
        get(get(&rename, "payload"), "title"),
        &json_domain(json!("New title"))
    );
}

#[compio::test]
async fn live_subagent_answer_sends_only_literal_text_to_the_exact_current_question() {
    use ycoding_desktop::{pending::PendingAnswer, ui::Decision};
    const PARENT: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const CHILD: &str = "ses_22345678-1234-4abc-8def-123456789abc";
    const QUESTION: &str = "qst_exact";
    const TEXT: &str = "/goal is literal\nsecond line";

    let blocked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let review = blocked.clone();
    let client = Script::new(move |request| {
        let review = review.clone();
        Box::pin(async move {
            let task = json!({
                "sessionID":CHILD,"parentID":PARENT,"description":"Task","agent":"general",
                "model":{"providerID":"openai","id":"gpt-5.6"},"background":true,
                "state":"waiting","revision":1,"time":{"created":1,"updated":1},
                "question":{"id":QUESTION,"text":"Continue?","time":1}
            });
            let value = request_data(&request);
            let data = match operation(&request).diagnostic_name.as_str() {
                "session.get" => {
                    let child =
                        get(get(&value, "params"), "sessionID") == &json_domain(json!(CHILD));
                    let mut session = json!({
                        "id":if child { CHILD } else { PARENT },
                        "projectID":"prj_example","scope":"bound","cost":0,
                        "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},
                        "time":{"created":1,"updated":1},"title":"Session","location":{"directory":"/synthetic"}
                    });
                    if child {
                        session["parentID"] = json!(PARENT);
                    }
                    json!({"data":session})
                }
                "session.subagent.list" => {
                    let parent =
                        get(get(&value, "params"), "parentID") == &json_domain(json!(PARENT));
                    let count = usize::from(parent);
                    let tasks = if parent { vec![task] } else { vec![] };
                    json!({"data":{"data":tasks,"summary":{"total":count,"active":count,"running":0,"waiting":count},"cursor":{}}})
                }
                "session.guardrail.request.list" if review.load(Ordering::SeqCst) => {
                    json!({"data":[{
                        "id":"grq_test","rootSessionID":PARENT,"sessionID":CHILD,
                        "action":"shell","resources":[],"ruleIDs":[],"reason":"Needs review"
                    }]})
                }
                "session.guardrail.request.list"
                | "session.permission.list"
                | "session.form.list"
                | "session.question.list"
                | "session.review.list" => json!({"data":[]}),
                "session.subagent.answer" => {
                    let params = get(&value, "params");
                    assert_eq!(get(params, "parentID"), &json_domain(json!(PARENT)));
                    assert_eq!(get(params, "childID"), &json_domain(json!(CHILD)));
                    assert_eq!(get(params, "questionID"), &json_domain(json!(QUESTION)));
                    assert_eq!(get(&value, "payload"), &json_domain(json!({"text":TEXT})));
                    json!({"data":task})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    for selected in [PARENT, CHILD] {
        let pending = workspace.pending(selected).await.unwrap();
        assert_eq!(pending.value.data.child_questions[0].id, QUESTION);
        for (question, passes) in [("qst_stale", false), (QUESTION, true)] {
            let result = workspace
                .answer(PendingAnswer {
                    revision: 1,
                    selected_session_id: selected.into(),
                    owner_session_id: CHILD.into(),
                    request_id: question.into(),
                    decision: Decision::ChildQuestion {
                        parent_id: PARENT.into(),
                        text: TEXT.into(),
                    },
                })
                .await;
            assert_eq!(result.is_ok(), passes, "{result:?}");
        }
    }
    blocked.store(true, Ordering::SeqCst);
    let pending = workspace.pending(PARENT).await.unwrap();
    let guards = pending.value.data.guardrails.unwrap();
    assert_eq!(guards[0].owner_session_id, CHILD);
    let result = workspace
        .answer(PendingAnswer {
            revision: 1,
            selected_session_id: PARENT.into(),
            owner_session_id: CHILD.into(),
            request_id: QUESTION.into(),
            decision: Decision::ChildQuestion {
                parent_id: PARENT.into(),
                text: TEXT.into(),
            },
        })
        .await;
    assert_eq!(
        result,
        Err(WorkspaceError::NotSent(
            "Resolve the pending review before answering."
        ))
    );
    assert_eq!(
        client
            .calls()
            .iter()
            .filter(|call| operation(call).diagnostic_name == "session.subagent.answer")
            .count(),
        2
    );
}

#[compio::test]
async fn picker_catalog_preserves_reported_context_and_selected_profile() {
    use ycoding_desktop::workspace::Source;
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    let client = Script::new(|request| {
        Box::pin(async move {
            let selection =
                json!({"providerID":"fixture","id":"code","variant":"high","profile":"Work"});
            let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
            let model = json!({
                "id":"code","modelID":"api-code","providerID":"fixture","name":"Code",
                "capabilities":{"tools":true,"input":["text"],"output":["text"]},
                "variants":[{"id":"low"}],"time":{"released":1},"cost":[],"status":"active","enabled":true,
                "limit":{"context":128512,"output":96},
                "profiles":[{"name":"Work","active":false,"variants":["high"]},{"name":"Home","active":true,"variants":["low"]}]
            });
            let result = match operation(&request).diagnostic_name.as_str() {
                "session.get" => {
                    json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Draft","location":{"directory":"/synthetic"},"model":selection}})
                }
                "session.active" => json!({"data":{}}),
                "model.list" => json!({"location":location,"data":[model]}),
                "agent.list" => json!({"location":location,"data":[]}),
                "model.default" => {
                    let mut model = model;
                    model["selection"] =
                        json!({"providerID":"fixture","id":"code","profile":"Home"});
                    json!({"location":location,"data":model})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, result))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client).unwrap();

    let catalog = workspace
        .models(Source::Session(SESSION.into()))
        .await
        .unwrap()
        .value;
    let current = catalog.current.unwrap();
    assert_eq!(current.profile.as_deref(), Some("Work"));
    assert_eq!(current.variant.as_deref(), Some("high"));
    assert_eq!(catalog.default.unwrap().profile.as_deref(), Some("Home"));
    assert_eq!(catalog.items[0].context_limit, 128_512);
    assert!(!catalog.items[0].profiles[0].active);
    assert_eq!(catalog.items[0].profiles[1].name, "Home");
    assert!(catalog.items[0].profiles[1].active);
}

#[compio::test]
async fn sessions_exclude_background_and_parse_session_origin() {
    const PLAIN: &str = "ses_12345678-1234-4abc-8def-123456789001";
    const EXECUTOR: &str = "ses_12345678-1234-4abc-8def-123456789002";
    const UNATTRIBUTED: &str = "ses_12345678-1234-4abc-8def-123456789003";
    let record = |id: &str, title: &str, origin: Option<&str>| {
        let mut value = json!({
            "id": id,
            "projectID": "prj_example",
            "scope": "bound",
            "cost": 0,
            "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}},
            "time": {"created": 1, "updated": 10},
            "title": title,
            "location": {"directory": "/synthetic"}
        });
        if let Some(origin) = origin {
            value["origin"] = json!(origin);
        }
        value
    };
    let client = Script::new(move |request| {
        let plain = record(PLAIN, "Dots · unattributed", None);
        let executor = record(EXECUTOR, "Thread task", Some("dots-executor"));
        let unattributed = record(UNATTRIBUTED, "Ordinary name", Some("dots-unattributed"));
        Box::pin(async move {
            let result = match operation(&request).diagnostic_name.as_str() {
                "session.list" => json!({
                    "data": {
                        "data": [plain, executor, unattributed],
                        "cursor": {}
                    }
                }),
                "session.get" => json!({ "data": executor }),
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, result))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();

    let page = workspace
        .sessions(PageInput::default())
        .await
        .unwrap()
        .value;
    assert_eq!(
        page.items
            .iter()
            .map(|item| (item.id.as_str(), item.origin.as_deref()))
            .collect::<Vec<_>>(),
        [
            (PLAIN, None),
            (EXECUTOR, Some("dots-executor")),
            (UNATTRIBUTED, Some("dots-unattributed")),
        ]
    );
    let single = workspace.session(EXECUTOR).await.unwrap().value;
    assert_eq!(single.origin.as_deref(), Some("dots-executor"));

    let calls = client.calls();
    assert_eq!(calls.len(), 2);
    let list_body = request_data(&calls[0]);
    assert_eq!(
        get(get(&list_body, "query"), "background"),
        &json_domain(json!("exclude"))
    );
}

#[compio::test]
async fn slash_skill_requires_a_verified_command_miss_and_preserves_the_input_id() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_22345678-1234-4abc-8def-123456789abc";
    let client = Script::new(move |request| {
        Box::pin(async move {
            let location =
                json!({"directory":"/work","project":{"id":"prj_1","directory":"/work"}});
            let response = match operation(&request).diagnostic_name.as_str() {
                "session.get" => {
                    json!({"data":{"id":SESSION,"projectID":"prj_1","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Fixture","location":{"directory":"/work"}}})
                }
                "command.list" => json!({"location":location,"data":[]}),
                "skill.list" => {
                    json!({"location":location,"data":[{"id":"audit","name":"Audit","slash":true,"autoinvoke":false,"location":"/work/.ycoding/skills/audit","content":"private"}]})
                }
                "session.skill" => {
                    workspace_support::assert_request_data(
                        &request,
                        json!({"params":{"sessionID":SESSION},"payload":{"id":MESSAGE,"skill":"audit"}}),
                    );
                    json!({"data":{}})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, response))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        target: DraftTarget::Existing,
        text: "/audit".into(),
        picks: vec![],
    };
    assert_eq!(workspace.send(&draft).await.unwrap().value, SESSION);
    assert_eq!(client.calls().len(), 4);
}

#[compio::test]
async fn a_session_branch_is_read_from_its_own_folder_and_absent_without_git() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    for (git, expected) in [
        (
            json!({"current":"feat/child","default":"main"}),
            Some("feat/child"),
        ),
        (json!({}), None),
    ] {
        let client = Script::new(move |request| {
            let git = git.clone();
            Box::pin(async move {
                let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
                let data = match operation(&request).diagnostic_name.as_str() {
                    "session.get" => {
                        json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Test","location":{"directory":"/synthetic"}}})
                    }
                    "vcs.branch" => json!({"location":location,"data":git}),
                    other => panic!("unexpected {other}"),
                };
                Ok(success(request, data))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(1, client.clone()).unwrap();
        assert_eq!(
            ycoding_desktop::files::session_branch(&workspace, 1, SESSION)
                .await
                .as_deref(),
            expected
        );
        assert_eq!(
            client
                .calls()
                .iter()
                .map(|call| operation(call).diagnostic_name.clone())
                .collect::<Vec<_>>(),
            ["session.get", "vcs.branch"]
        );
        assert_eq!(
            ycoding_desktop::files::session_branch(&workspace, 2, SESSION).await,
            None
        );
        assert_eq!(client.calls().len(), 2);
    }
}

#[compio::test]
async fn newer_helper_sessions_never_push_a_persons_chats_out_of_the_list() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const HELPER: &str = "ses_compaction_000000000000000000000001";
    let answered = Arc::new(AtomicUsize::new(0));
    let client = Script::new(move |request| {
        let answered = answered.clone();
        Box::pin(async move {
            assert_eq!(operation(&request).diagnostic_name, "session.list");
            let info = |id: &str, title: &str| json!({"id":id,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":title,"location":{"directory":"/synthetic"}});
            let page = if answered.fetch_add(1, Ordering::SeqCst) == 0 {
                let mut helper = info(HELPER, "Compaction");
                helper["parentID"] = json!(SESSION);
                json!({"data":{"data":[helper],"cursor":{"next":"helpers"}}})
            } else {
                json!({"data":{"data":[info(SESSION, "My chat")],"cursor":{"next":"older"}}})
            };
            Ok(success(request, page))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let first = workspace.sessions(PageInput::default()).await.unwrap();
    assert_eq!(
        first
            .value
            .items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        [SESSION, HELPER]
    );
    assert_eq!(first.value.next.as_deref(), Some("older"));
    workspace
        .sessions(PageInput {
            search: String::new(),
            cursor: Some((first.revision, "older".into())),
        })
        .await
        .unwrap();
    let calls = client.calls();
    assert_eq!(calls.len(), 3);
    for request in &calls[1..] {
        let body = request_data(request);
        assert_eq!(
            get(get(&body, "query"), "parentID"),
            &json_domain(json!(null))
        );
    }
}

#[compio::test]
async fn a_first_message_with_no_folder_picked_creates_the_chat_in_the_server_folder() {
    const SESSION: &str = "ses_12345678-1234-4abc-8def-123456789abc";
    const MESSAGE: &str = "msg_22345678-1234-4abc-8def-123456789abc";
    let mut client = Script::new(move |request| {
        let result = match operation(&request).diagnostic_name.as_str() {
            "location.get" => Ok(success(
                request,
                json!({"data":{"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}}}),
            )),
            "session.create" => Ok(success(
                request,
                json!({"data":{"id":SESSION,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Draft","location":{"directory":"/synthetic"}}}),
            )),
            "session.prompt" => Ok(success(
                request,
                json!({"data":{"admittedSeq":1,"id":MESSAGE,"sessionID":SESSION,"timeCreated":1,"type":"user","delivery":"queue"}}),
            )),
            operation => panic!("unexpected {operation}"),
        };
        Box::pin(async move { result })
    });
    Arc::get_mut(&mut client).unwrap().matching_contract = true;
    let workspace = Workspace::default();
    workspace.connect(1, client.clone()).unwrap();
    let draft = Draft {
        revision: 1,
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        target: DraftTarget::New { directory: None },
        text: "hello there".into(),
        picks: Vec::new(),
    };

    assert_eq!(workspace.send(&draft).await.unwrap().value, SESSION);

    assert_eq!(
        client
            .calls()
            .iter()
            .map(|request| operation(request).diagnostic_name.as_str())
            .collect::<Vec<_>>(),
        ["location.get", "session.create", "session.prompt"]
    );
}

#[compio::test]
async fn commands_with_no_folder_picked_are_read_from_the_server_folder() {
    let mut client = Script::new(|request| {
        Box::pin(async move {
            let location = json!({"directory":"/synthetic","project":{"id":"prj_example","directory":"/synthetic"}});
            let data = match operation(&request).diagnostic_name.as_str() {
                "location.get" => json!({"data":location}),
                "command.list" | "skill.list" | "agent.list" => {
                    json!({"location":location,"data":[]})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(request, data))
        })
    });
    Arc::get_mut(&mut client).unwrap().matching_contract = true;
    let workspace = Workspace::default();
    workspace.connect(1, client).unwrap();

    let catalog = workspace
        .composer_catalog(1, ycoding_desktop::workspace::Source::Directory(None))
        .await
        .unwrap();

    assert_eq!(catalog.value.directory, "/synthetic");
    assert_eq!(catalog.value.command_error, None);
}
