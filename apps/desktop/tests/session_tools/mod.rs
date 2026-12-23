use super::{Script, get, operation, request_data, success, text_of};
use serde_json::{Value, json};
use ycoding_desktop::{
    Workspace, WorkspaceError,
    client::Cancellation,
    session_tools::{Action, Memory, Output, Owner, Purpose, Request, Session},
    ui::{ModelChoice, ModelIdentity},
};
use ycoding_protocol::v5::scope::Target;

const ROOT: &str = "ses_12345678-1234-4abc-8def-123456789abc";
const BTW: &str = "ses_22345678-1234-4abc-8def-123456789abc";
const TURN: &str = "msg_32345678-1234-4abc-8def-123456789abc";
const DIRECTORY: &str = "/synthetic";

fn record(id: &str, parent: Option<&str>) -> Value {
    let mut item = json!({"id":id,"projectID":"prj_example","scope":"bound","cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}},"time":{"created":1,"updated":1},"title":"Test","location":{"directory":DIRECTORY,"workspaceID":"ws_selected"}});
    if let Some(parent) = parent {
        item["parentID"] = json!(parent);
        item["agent"] = json!("btw");
    }
    item
}

fn request(owner: &str, action: Action) -> Request {
    Request {
        revision: 7,
        token: 1,
        owner: Owner::Session(Session {
            id: owner.into(),
            directory: DIRECTORY.into(),
            workspace_id: Some("ws_selected".into()),
            parent_id: (owner == BTW).then(|| ROOT.into()),
            btw: owner == BTW,
            standalone: false,
        }),
        action,
    }
}

fn projected(owner: &str, parent: Option<&str>) -> Value {
    json!({"data":{"sourceEpoch":"epoch_synthetic","session":record(owner,parent),"watermark":{"type":"log.synced","aggregateID":owner},"messages":[{"type":"user","id":TURN,"time":{"created":1},"text":"Review the draft"}]}})
}

fn admission(body: &ycoding_protocol::domain_json::Domain, kind: &str) -> Value {
    let payload = get(body, "payload");
    json!({"data":{"id":text_of(get(payload,"id")),"sessionID":text_of(get(get(body,"params"),"sessionID")),"admittedSeq":1,"timeCreated":1,"type":kind,"delivery":"steer"}})
}

#[compio::test]
async fn session_tools_shell_editor_and_parent_use_the_confirmed_owner() {
    let client = Script::new(|incoming| {
        Box::pin(async move {
            let body = request_data(&incoming);
            let data = match operation(&incoming).diagnostic_name.as_str() {
                "session.get" => {
                    let id = text_of(get(get(&body, "params"), "sessionID"));
                    json!({"data":record(&id,(id==BTW).then_some(ROOT))})
                }
                "session.active" => json!({"data":{}}),
                "session.shell" => {
                    assert!(
                        matches!(&incoming.scope.target, Some(Target::Session(owner)) if owner == ROOT)
                    );
                    assert_eq!(
                        text_of(get(get(&body, "payload"), "command")),
                        "synthetic shell text"
                    );
                    json!({"data":{}})
                }
                "session.synthetic" => {
                    assert!(
                        matches!(&incoming.scope.target, Some(Target::Session(owner)) if owner == ROOT)
                    );
                    assert_eq!(get(get(&body, "payload"), "resume"), &json_domain(false));
                    admission(&body, "synthetic")
                }
                "session.prompt" => {
                    assert!(
                        matches!(&incoming.scope.target, Some(Target::Session(owner)) if owner == ROOT)
                    );
                    assert_eq!(text_of(get(get(&body, "payload"), "delivery")), "steer");
                    assert_eq!(
                        text_of(get(get(&body, "payload"), "text")),
                        "Reviewed conclusion"
                    );
                    admission(&body, "user")
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(incoming, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(7, client.clone()).unwrap();
    let cancel = Cancellation::default();
    for (owner, action) in [
        (ROOT, Action::Shell("synthetic shell text".into())),
        (ROOT, Action::EditorContext("Pasted context".into())),
        (BTW, Action::MessageParent("Reviewed conclusion".into())),
    ] {
        assert!(matches!(
            workspace
                .session_tool(&request(owner, action), &cancel)
                .await,
            Ok(Output::Notice(_))
        ));
    }
    let prior = client.calls().len();
    let mut stale = request(ROOT, Action::Shell("not sent".into()));
    stale.revision = 6;
    assert!(matches!(
        workspace.session_tool(&stale, &cancel).await,
        Err(WorkspaceError::NotSent(_))
    ));
    assert_eq!(client.calls().len(), prior);
    let mut moved = request(ROOT, Action::EditorContext("not sent".into()));
    let Owner::Session(owner) = &mut moved.owner else {
        panic!("Session owner")
    };
    owner.workspace_id = Some("ws_stale".into());
    assert!(matches!(
        workspace.session_tool(&moved, &cancel).await,
        Err(WorkspaceError::NotSent(_))
    ));
    assert_eq!(client.calls().len(), prior + 1);
}

fn json_domain(value: impl Into<Value>) -> ycoding_protocol::domain_json::Domain {
    super::json_domain(value.into())
}

#[compio::test]
async fn session_tools_block_running_shell_and_staged_editor_context() {
    for staged in [false, true] {
        let client = Script::new(move |incoming| {
            Box::pin(async move {
                let data = match operation(&incoming).diagnostic_name.as_str() {
                    "session.get" => {
                        let mut row = record(ROOT, None);
                        if staged {
                            row["revert"] = json!({"messageID":TURN});
                        }
                        json!({"data":row})
                    }
                    "session.active" if !staged => json!({"data":{(ROOT):{"type":"running"}}}),
                    other => panic!("unexpected write or read: {other}"),
                };
                Ok(success(incoming, data))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(7, client).unwrap();
        let action = if staged {
            Action::EditorContext("Context".into())
        } else {
            Action::Shell("synthetic".into())
        };
        assert!(matches!(
            workspace
                .session_tool(&request(ROOT, action), &Cancellation::default())
                .await,
            Err(WorkspaceError::NotSent(_))
        ));
    }
}

#[compio::test]
async fn session_tools_side_chat_seeds_history_and_cancellation_stops_later_writes() {
    for (explicit, cancel_after_context) in [(true, false), (false, true), (false, false)] {
        let cancellation = Cancellation::default();
        let signal = cancellation.clone();
        let client = Script::new(move |incoming| {
            let signal = signal.clone();
            Box::pin(async move {
                let body = request_data(&incoming);
                let payload = || get(&body, "payload");
                let data = match operation(&incoming).diagnostic_name.as_str() {
                    "session.get" => json!({"data":record(BTW,Some(ROOT))}),
                    "session.active" if explicit => json!({"data":{}}),
                    "agent.list" if explicit => {
                        json!({"location":{"directory":DIRECTORY,"workspaceID":"ws_selected","project":{"id":"prj_example","directory":DIRECTORY}},"data":[]})
                    }
                    name @ ("model.list" | "model.default") if explicit => {
                        let location = json!({"directory":DIRECTORY,"workspaceID":"ws_selected","project":{"id":"prj_example","directory":DIRECTORY}});
                        let mut model = json!({"id":"code","modelID":"api-code","providerID":"fixture","name":"Code","capabilities":{"tools":true,"input":["text"],"output":["text"]},"variants":[{"id":"high"}],"time":{"released":1},"cost":[],"status":"active","enabled":true,"limit":{"context":4096,"output":96},"profiles":[{"name":"work","active":true,"variants":["high"]}]});
                        if name == "model.list" {
                            json!({"location":location,"data":[model]})
                        } else {
                            model.as_object_mut().unwrap().remove("profiles");
                            model["selection"] = json!({"id":"code","providerID":"fixture"});
                            json!({"location":location,"data":model})
                        }
                    }
                    "session.snapshot" => projected(BTW, Some(ROOT)),
                    "session.create" => {
                        assert!(matches!(incoming.scope.target, Some(Target::Location(_))));
                        assert_eq!(text_of(get(payload(), "parentID")), BTW);
                        assert_eq!(text_of(get(payload(), "agent")), "btw");
                        if explicit {
                            let model = get(payload(), "model");
                            assert_eq!(text_of(get(model, "profile")), "work");
                            assert_eq!(text_of(get(model, "variant")), "high");
                        }
                        json!({"data":record(&text_of(get(payload(),"id")), Some(BTW))})
                    }
                    "session.synthetic" => {
                        assert!(
                            text_of(get(payload(), "text")).ends_with("User:\nReview the draft")
                        );
                        assert_eq!(get(payload(), "resume"), &json_domain(false));
                        if cancel_after_context {
                            signal.cancel();
                        }
                        admission(&body, "synthetic")
                    }
                    "session.prompt" if explicit => {
                        assert_eq!(text_of(get(payload(), "text")), "Optional question");
                        admission(&body, "user")
                    }
                    other => panic!("unexpected {other}"),
                };
                Ok(success(incoming, data))
            })
        });
        let workspace = Workspace::default();
        workspace.connect(7, client.clone()).unwrap();
        let result = workspace
            .session_tool(
                &request(
                    BTW,
                    Action::SideChat {
                        message: if explicit || cancel_after_context {
                            "Optional question".into()
                        } else {
                            String::new()
                        },
                        model: explicit.then(|| ModelChoice {
                            identity: ModelIdentity {
                                id: "code".into(),
                                provider_id: "fixture".into(),
                            },
                            profile: Some("work".into()),
                            variant: Some("high".into()),
                        }),
                    },
                ),
                &cancellation,
            )
            .await;
        let id = match result {
            Ok(Output::Opened(id)) if !cancel_after_context => id,
            Err(WorkspaceError::SideChatSetup(id)) if cancel_after_context => id,
            other => panic!("{other:?}"),
        };
        let calls: Vec<_> = client
            .calls()
            .into_iter()
            .filter(|call| {
                matches!(
                    operation(call).diagnostic_name.as_str(),
                    "session.create" | "session.synthetic" | "session.prompt"
                )
            })
            .collect();
        assert_eq!(calls.len(), if explicit { 3 } else { 2 });
        assert!(calls[1..].iter().all(
            |request| matches!(&request.scope.target, Some(Target::Session(owner)) if owner == &id)
        ));
    }
}

#[compio::test]
async fn session_tools_assistance_returns_reviewable_text_and_preserves_memory_choices() {
    let client = Script::new(|incoming| {
        Box::pin(async move {
            let body = request_data(&incoming);
            let data = match operation(&incoming).diagnostic_name.as_str() {
                "session.get" => json!({"data":record(ROOT,None)}),
                "session.prediction" => {
                    assert_eq!(
                        get(get(&body, "payload"), "memory"),
                        &json_domain(json!(["knowledge"]))
                    );
                    assert_eq!(
                        text_of(get(get(&body, "payload"), "hint")),
                        "A synthetic hint"
                    );
                    json!({"data":{"data":{"status":"unavailable"}}})
                }
                "session.promptGenerate" => {
                    let payload = get(&body, "payload");
                    assert_eq!(text_of(get(payload, "mode")), "goal");
                    assert_eq!(
                        get(payload, "memory"),
                        &json_domain(json!(["repository", "knowledge"]))
                    );
                    json!({"data":{"data":{"status":"generated","text":"Review the files"}}})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(incoming, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(7, client.clone()).unwrap();
    let cancel = Cancellation::default();
    let prediction = workspace
        .session_tool(
            &request(
                ROOT,
                Action::Predict {
                    hint: "A synthetic hint".into(),
                    memory: vec![Memory::Knowledge],
                },
            ),
            &cancel,
        )
        .await;
    assert_eq!(prediction, Ok(Output::Assistance(None)));
    let generated = workspace
        .session_tool(
            &request(
                ROOT,
                Action::Generate {
                    intent: "Review intent".into(),
                    purpose: Purpose::Goal,
                    memory: vec![Memory::Repository, Memory::Knowledge],
                },
            ),
            &cancel,
        )
        .await;
    assert_eq!(
        generated,
        Ok(Output::Assistance(Some("Review the files".into())))
    );
    assert_eq!(client.calls().len(), 4);
}

#[compio::test]
async fn session_tools_terminals_check_location_and_selected_owner() {
    let client = Script::new(|incoming| {
        Box::pin(async move {
            let data = match operation(&incoming).diagnostic_name.as_str() {
                "session.get" => json!({"data":record(ROOT,None)}),
                name @ ("pty.list" | "pty.get") => {
                    let body = request_data(&incoming);
                    let query = get(&body, "query");
                    assert_eq!(text_of(get(query, "sessionID")), ROOT);
                    assert_eq!(
                        text_of(get(get(query, "location"), "workspace")),
                        "ws_selected"
                    );
                    let location = json!({"directory":DIRECTORY,"workspaceID":"ws_selected","project":{"id":"prj_example","directory":DIRECTORY}});
                    let item = json!({"id":"pty_test","title":"Build output","command":"synthetic","args":["--flag"],"cwd":DIRECTORY,"sessionID":ROOT,"status":"exited","exitCode":0,"pid":42,"generation":1,"size":{"cols":80,"rows":24},"control":{"owner":"agent","fence":1},"output":{"startOffset":0,"endOffset":0,"truncated":false},"limits":{"maxRuntimeSeconds":60,"maxRetainedBytes":1024,"maxInputBytes":1024}});
                    let mut foreign = item.clone();
                    foreign["id"] = json!("pty_foreign");
                    foreign["sessionID"] = json!(BTW);
                    if name == "pty.list" {
                        json!({"location":location,"data":[item,foreign]})
                    } else if text_of(get(get(&body, "params"), "ptyID")) == "pty_test" {
                        json!({"location":location,"data":item})
                    } else {
                        json!({"location":location,"data":foreign})
                    }
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(incoming, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(7, client).unwrap();
    let cancel = Cancellation::default();
    let Ok(Output::Terminals(items)) = workspace
        .session_tool(&request(ROOT, Action::Terminals), &cancel)
        .await
    else {
        panic!("terminal list")
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "pty_test");
    let detail = workspace
        .session_tool(
            &request(ROOT, Action::Terminal(items[0].id.clone())),
            &cancel,
        )
        .await;
    assert_eq!(detail, Ok(Output::Terminal(items[0].clone())));
    assert!(
        workspace
            .session_tool(
                &request(ROOT, Action::Terminal("pty_foreign".into())),
                &cancel
            )
            .await
            .is_err()
    );
}

#[compio::test]
async fn session_tools_undo_stages_only_the_reviewed_boundary() {
    let client = Script::new(|incoming| {
        Box::pin(async move {
            let data = match operation(&incoming).diagnostic_name.as_str() {
                "session.get" => json!({"data":record(ROOT,None)}),
                "session.snapshot" => {
                    let mut snapshot = projected(ROOT, None);
                    let message = &mut snapshot["data"]["messages"][0];
                    message["files"] = json!([{"content":{"type":"managed","digest":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","bytes":3,"path":"fixtures/attachment.txt"},"mime":"text/plain","name":"attachment.txt"}]);
                    message["agents"] = json!([{"name":"reviewer"}]);
                    snapshot
                }
                "session.active" => json!({"data":{}}),
                "session.revert.stage" => {
                    let body = request_data(&incoming);
                    assert_eq!(text_of(get(get(&body, "payload"), "messageID")), TURN);
                    assert_eq!(get(get(&body, "payload"), "files"), &json_domain(true));
                    json!({"data":{"messageID":TURN}})
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(incoming, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(7, client.clone()).unwrap();
    let cancel = Cancellation::default();
    let Ok(Output::Undo(Some(preview))) = workspace
        .session_tool(&request(ROOT, Action::PreviewUndo), &cancel)
        .await
    else {
        panic!("undo preview")
    };
    assert_eq!(preview.text, "Review the draft");
    assert_eq!(
        preview.files,
        [
            json!({"uri":"ycoding-attachment://sha256/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","name":"attachment.txt"})
        ]
    );
    assert_eq!(preview.agents, [json!({"name":"reviewer"})]);
    let stale = Action::StageUndo {
        message_id: "msg_wrong".into(),
        previous: None,
    };
    assert!(matches!(
        workspace.session_tool(&request(ROOT, stale), &cancel).await,
        Err(WorkspaceError::NotSent(_))
    ));
    let action = Action::StageUndo {
        message_id: preview.id.clone(),
        previous: preview.previous.clone(),
    };
    assert_eq!(
        workspace
            .session_tool(&request(ROOT, action), &cancel)
            .await,
        Ok(Output::Staged(
            preview,
            "Conversation undone. No files changed.".into()
        ))
    );
    assert_eq!(
        client
            .calls()
            .iter()
            .filter(|call| operation(call).diagnostic_name == "session.revert.stage")
            .count(),
        1
    );
}

#[compio::test]
async fn session_tools_reply_reaches_the_chosen_side_chat_and_a_draft_is_queued() {
    let client = Script::new(|incoming| {
        Box::pin(async move {
            let body = request_data(&incoming);
            let data = match operation(&incoming).diagnostic_name.as_str() {
                "session.get" => {
                    let id = text_of(get(get(&body, "params"), "sessionID"));
                    json!({"data":record(&id,(id==BTW).then_some(ROOT))})
                }
                "session.active" => json!({"data":{}}),
                "session.prompt" => {
                    let payload = get(&body, "payload");
                    match &*text_of(get(payload, "text")) {
                        "Reviewed reply" => assert!(
                            matches!(&incoming.scope.target, Some(Target::Session(owner)) if owner == BTW)
                        ),
                        "Queued draft" => {
                            assert!(
                                matches!(&incoming.scope.target, Some(Target::Session(owner)) if owner == ROOT)
                            );
                            assert_eq!(text_of(get(payload, "delivery")), "queue");
                        }
                        other => panic!("unexpected {other}"),
                    }
                    admission(&body, "user")
                }
                other => panic!("unexpected {other}"),
            };
            Ok(success(incoming, data))
        })
    });
    let workspace = Workspace::default();
    workspace.connect(7, client.clone()).unwrap();
    let cancel = Cancellation::default();
    for action in [
        Action::Reply {
            session: BTW.into(),
            text: "Reviewed reply".into(),
        },
        Action::QueueDraft("Queued draft".into()),
    ] {
        assert!(matches!(
            workspace
                .session_tool(&request(ROOT, action), &cancel)
                .await,
            Ok(Output::Notice(_))
        ));
    }
    let stray = Action::Reply {
        session: ROOT.into(),
        text: "Not a side chat".into(),
    };
    assert!(matches!(
        workspace.session_tool(&request(ROOT, stray), &cancel).await,
        Err(WorkspaceError::NotSent(_))
    ));
}
