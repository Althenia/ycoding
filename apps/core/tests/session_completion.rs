use futures_channel::oneshot;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use ycoding_core::{
    job,
    session::{
        completion::{Active, Completion, Page, Receipt},
        pending,
        store::Service,
    },
};
use ycoding_schema::{
    DomainDecode, JsonValue, event, model, parse_json, session, session_message, session_pending,
};
use ycoding_store::{
    Client, Store,
    session::{
        Document, Event, EventTable, NewEvent, Notification, NotificationTable, Pending,
        PendingTable, SessionTable, Task, TaskTable, append,
    },
};

#[path = "session_support/mod.rs"]
mod support;

static EVENTS: AtomicUsize = AtomicUsize::new(0);

struct Exchange<'a> {
    declaration: bool,
    text: &'a str,
    finish: &'a str,
    phase: Option<&'a str>,
    executed: bool,
    failed_step: bool,
    terminal: &'a str,
    before_declaration: &'a dyn Fn(&Client),
    after_declaration: &'a dyn Fn(&Client),
}

impl Default for Exchange<'_> {
    fn default() -> Self {
        Self {
            declaration: true,
            text: "Implemented and verified.",
            finish: "stop",
            phase: None,
            executed: false,
            failed_step: false,
            terminal: "succeeded",
            before_declaration: &|_| {},
            after_declaration: &|_| {},
        }
    }
}

fn value(value: serde_json::Value) -> JsonValue {
    parse_json(&value.to_string()).unwrap()
}

fn record(store: &Client, id: &str, session: &str, type_: &str, data: serde_json::Value) {
    let (id, session, type_, data) = (
        format!("evt_{id}_{}", EVENTS.fetch_add(1, Ordering::SeqCst)),
        session.to_owned(),
        type_.to_owned(),
        value(data),
    );
    store
        .submit(move |tx| {
            append(
                tx,
                &NewEvent {
                    id: id.as_str().into(),
                    aggregate_id: session.as_str().into(),
                    created: 10,
                    type_: type_.as_str().into(),
                    data,
                },
                None,
            )
            .map(|_| ())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn admit(store: &Client, session: &str, input: &str) {
    std::thread::scope(|scope| {
        scope.spawn(|| {
            compio::runtime::Runtime::new().unwrap().block_on(async {
                Service::new(store.clone()).admit_input(pending::Request {
                    id: session_message::Id::new(input).unwrap(),
                    session_id: session::Id::new(session).unwrap(),
                    input: session_pending::Message::decode(&value(json!({"type": "user", "data": {"text": "Do and verify this work"}, "delivery": "steer"}))).unwrap(),
                    event_id: event::Id::new(format!("evt_admitted_{}", EVENTS.fetch_add(1, Ordering::SeqCst))).unwrap(),
                    created: 10,
                }).await.unwrap();
            });
        }).join().unwrap();
    });
}

fn promote(store: &Client, session: &str, input: &str) {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                compio::runtime::Runtime::new().unwrap().block_on(async {
                    Service::new(store.clone())
                        .promote_input(&session::Id::new(session).unwrap(), &input.into(), 10)
                        .await
                        .unwrap();
                });
            })
            .join()
            .unwrap();
    });
}

fn started(store: &Client, session: &str) {
    record(
        store,
        "started",
        session,
        "session.execution.started.1",
        json!({"sessionID": session}),
    );
}

fn step(store: &Client, session: &str, message: &str) {
    record(
        store,
        "step",
        session,
        "session.step.started.1",
        json!({"sessionID": session, "assistantMessageID": message}),
    );
}

fn declaration(store: &Client, session: &str, options: &Exchange<'_>) {
    if options.declaration {
        step(store, session, "msg_work_declaration");
        (options.before_declaration)(store);
        record(
            store,
            "input",
            session,
            "session.tool.input.started.1",
            json!({"sessionID": session, "assistantMessageID": "msg_work_declaration", "callID": "complete", "name": "task_complete"}),
        );
        record(
            store,
            "called",
            session,
            "session.tool.called.1",
            json!({"sessionID": session, "assistantMessageID": "msg_work_declaration", "callID": "complete", "input": {}, "executed": options.executed}),
        );
        record(
            store,
            "success",
            session,
            "session.tool.success.1",
            json!({"sessionID": session, "assistantMessageID": "msg_work_declaration", "callID": "complete", "structured": {"recorded": true}, "content": [], "executed": options.executed}),
        );
        (options.after_declaration)(store);
        record(
            store,
            "ended",
            session,
            "session.step.ended.1",
            json!({"sessionID": session, "assistantMessageID": "msg_work_declaration", "finish": "tool-calls"}),
        );
    }
}

fn final_reply(store: &Client, session: &str, options: &Exchange<'_>) {
    step(store, session, "msg_work_final");
    let mut ended = json!({"sessionID": session, "assistantMessageID": "msg_work_final", "ordinal": 0, "text": options.text});
    if let Some(phase) = options.phase {
        ended["phase"] = phase.into();
    }
    record(store, "text", session, "session.text.ended.1", ended);
    if options.failed_step {
        record(
            store,
            "failed",
            session,
            "session.step.failed.1",
            json!({"sessionID": session, "assistantMessageID": "msg_work_final", "error": {"type": "aborted", "message": "Final response interrupted"}}),
        );
    } else {
        record(
            store,
            "ended",
            session,
            "session.step.ended.1",
            json!({"sessionID": session, "assistantMessageID": "msg_work_final", "finish": options.finish}),
        );
    }
}

fn exchange(store: &Client, session: &str, options: &Exchange<'_>) {
    declaration(store, session, options);
    final_reply(store, session, options);
    let terminal = match options.terminal {
        "succeeded" => json!({"sessionID": session}),
        "failed" => {
            json!({"sessionID": session, "error": {"type": "unknown", "message": "run failed"}})
        }
        _ => json!({"sessionID": session, "reason": "user"}),
    };
    record(
        store,
        "terminal",
        session,
        &format!("session.execution.{}.1", options.terminal),
        terminal,
    );
}

fn settled(store: &Client, session: &str, options: &Exchange<'_>) {
    let input = if session == "ses_one" {
        "msg_work_input".to_owned()
    } else {
        format!("msg_work_input_{session}")
    };
    admit(store, session, &input);
    started(store, session);
    promote(store, session, &input);
    exchange(store, session, options);
}

fn active(ids: &[&str]) -> Active {
    let ids = ids
        .iter()
        .map(|id| session::Id::new(*id).unwrap())
        .collect::<Vec<_>>();
    Arc::new(move || ids.clone())
}

fn completion(store: &Store, jobs: &job::Jobs) -> Completion {
    Completion::new(Service::new(store.client()), jobs.clone())
}

fn receipts(store: &Store, session: &str) -> Vec<Event> {
    let snapshot = store.client().snapshot().unwrap();
    let mut rows = snapshot
        .scan::<EventTable>(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            10_000,
        )
        .unwrap()
        .into_iter()
        .filter(|event| {
            event.aggregate_id.as_str() == Some(session)
                && event.type_.as_str() == Some("session.work.completed.1")
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|row| row.seq);
    rows
}

async fn complete(store: &Store, jobs: &job::Jobs, session: &str, running: &[&str]) {
    completion(store, jobs)
        .complete(&session::Id::new(session).unwrap(), active(running))
        .await
        .unwrap();
}

async fn assert_no_commit(store: &Store, scenario: &str) {
    let result = completion(store, &job::Jobs::new())
        .commit(&session::Id::new("ses_one").unwrap(), active(&["ses_one"]))
        .await
        .unwrap();
    assert_eq!(result, None, "{scenario}");
    assert_eq!(receipts(store, "ses_one"), [], "{scenario}");
}

fn child(store: &Client, id: &str, parent: &str) {
    let (id, parent) = (id.to_owned(), parent.to_owned());
    store
        .submit(move |tx| {
            let mut row = support::record(&id);
            row.parent_id = Some(parent.as_str().into());
            SessionTable::insert(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[compio::test]
async fn verified_work_is_recorded_once_after_the_declaration_and_final_response_settle() {
    let store = support::store();
    let jobs = job::Jobs::new();
    settled(&store, "ses_one", &Exchange::default());

    futures_util::join!(
        complete(&store, &jobs, "ses_one", &["ses_one"]),
        complete(&store, &jobs, "ses_one", &["ses_one"]),
    );
    complete(&store, &jobs, "ses_one", &["ses_one"]).await;

    let completed = receipts(&store, "ses_one");
    assert_eq!(completed.len(), 1);
    let id = completed[0].id.to_utf8().unwrap();
    assert!(id.starts_with("evt_work_") && id.len() == "evt_work_".len() + 24);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&ycoding_schema::stringify_json(
            &completed[0].data
        ))
        .unwrap(),
        json!({"sessionID": "ses_one", "inputID": "msg_work_input", "assistantMessageID": "msg_work_final"})
    );
    let snapshot = store.client().snapshot().unwrap();
    let last = |type_: &str| {
        snapshot
            .scan::<EventTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                10_000,
            )
            .unwrap()
            .into_iter()
            .filter(|event| event.type_.as_str() == Some(type_))
            .map(|event| event.seq)
            .max()
            .unwrap()
    };
    assert!(completed[0].seq > last("session.step.ended.1"));
    assert!(completed[0].seq > last("session.execution.succeeded.1"));
}

#[compio::test]
async fn only_the_caller_that_publishes_the_completion_receives_its_durable_receipt() {
    let store = support::store();
    let jobs = job::Jobs::new();
    settled(&store, "ses_two", &Exchange::default());
    let id = session::Id::new("ses_two").unwrap();
    let service = completion(&store, &jobs);
    let (first, second) = futures_util::join!(
        service.commit(&id, active(&["ses_two"])),
        service.commit(&id, active(&["ses_two"])),
    );
    let receipt = first
        .unwrap()
        .xor(second.unwrap())
        .expect("exactly one publisher");
    let completed = receipts(&store, "ses_two");
    assert_eq!(completed.len(), 1);
    let event = &completed[0];
    assert_eq!(receipt.id.as_lossless(), &event.id);
    assert_eq!(receipt.seq, event.seq);
    assert_eq!(receipt.created, event.created);
    assert_eq!(receipt.session_id, id);
    assert_eq!(
        receipt.input_id,
        session_message::Id::new("msg_work_input_ses_two").unwrap()
    );
    assert_eq!(
        receipt.assistant_message_id,
        session_message::Id::new("msg_work_final").unwrap()
    );
    assert_eq!(
        service
            .latest(Page {
                after: None,
                limit: 1
            })
            .unwrap()
            .data,
        [receipt]
    );
    assert_eq!(
        completion(&store, &jobs)
            .commit(&id, active(&["ses_two"]))
            .await
            .unwrap(),
        None
    );
    assert_eq!(receipts(&store, "ses_two"), completed);
    admit(&store, "ses_two", "msg_new_work");
    assert_eq!(
        service.commit(&id, active(&["ses_two"])).await.unwrap(),
        None
    );
    assert_eq!(receipts(&store, "ses_two"), completed);
}

#[compio::test]
async fn commit_does_not_report_a_declaration_or_final_reply_before_execution_settles() {
    let store = support::store();
    admit(&store, "ses_one", "msg_work_input");
    started(&store, "ses_one");
    promote(&store, "ses_one", "msg_work_input");
    let options = Exchange::default();
    declaration(&store, "ses_one", &options);
    assert_no_commit(&store, "declaration without a final reply").await;
    final_reply(&store, "ses_one", &options);
    assert_no_commit(&store, "final reply without execution success").await;
}

#[compio::test]
async fn replies_without_an_explicit_final_declaration_are_not_verified_work() {
    let scenarios = [
        (
            "ordinary reply",
            Exchange {
                declaration: false,
                ..Exchange::default()
            },
        ),
        (
            "blank final reply",
            Exchange {
                text: " \n\t",
                ..Exchange::default()
            },
        ),
        (
            "commentary without final reply",
            Exchange {
                phase: Some("commentary"),
                ..Exchange::default()
            },
        ),
        (
            "truncated final reply",
            Exchange {
                finish: "length",
                ..Exchange::default()
            },
        ),
        (
            "failed final step",
            Exchange {
                failed_step: true,
                ..Exchange::default()
            },
        ),
        (
            "provider-executed declaration",
            Exchange {
                executed: true,
                ..Exchange::default()
            },
        ),
        (
            "failed execution",
            Exchange {
                terminal: "failed",
                ..Exchange::default()
            },
        ),
        (
            "interrupted execution",
            Exchange {
                terminal: "interrupted",
                ..Exchange::default()
            },
        ),
    ];
    for (name, options) in scenarios {
        let store = support::store();
        settled(&store, "ses_one", &options);
        assert_no_commit(&store, name).await;
        complete(&store, &job::Jobs::new(), "ses_one", &["ses_one"]).await;
        assert_eq!(receipts(&store, "ses_one"), [], "{name}");
    }
}

#[compio::test]
async fn work_admitted_during_or_before_the_declaring_step_requires_a_fresh_declaration() {
    let admitted_after: &dyn Fn(&Client) = &|store| admit(store, "ses_one", "msg_new_work");
    let removed_after: &dyn Fn(&Client) = &|store| {
        admit(store, "ses_one", "msg_removed_work");
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    compio::runtime::Runtime::new().unwrap().block_on(async {
                        Service::new(store.clone())
                            .control_pending(
                                &session::Id::new("ses_one").unwrap(),
                                &session_message::Id::new("msg_removed_work").unwrap(),
                                pending::Control::Remove,
                                10,
                            )
                            .await
                            .unwrap();
                    });
                })
                .join()
                .unwrap();
        });
    };
    let promoted_after: &dyn Fn(&Client) = &|store| {
        admit(store, "ses_one", "msg_new_work");
        promote(store, "ses_one", "msg_new_work");
    };
    let newer_steer_first: &dyn Fn(&Client) = &|store| {
        admit(store, "ses_one", "msg_newer_steer");
        promote(store, "ses_one", "msg_newer_steer");
    };
    for (name, options) in [
        (
            "queue during the declaring step",
            Exchange {
                after_declaration: admitted_after,
                ..Exchange::default()
            },
        ),
        (
            "removed input during the declaring step",
            Exchange {
                after_declaration: removed_after,
                ..Exchange::default()
            },
        ),
        (
            "steer during the declaring step",
            Exchange {
                after_declaration: promoted_after,
                ..Exchange::default()
            },
        ),
        (
            "newer steer before the declaration",
            Exchange {
                before_declaration: newer_steer_first,
                ..Exchange::default()
            },
        ),
    ] {
        let store = support::store();
        settled(&store, "ses_one", &options);
        assert_no_commit(&store, name).await;
        complete(&store, &job::Jobs::new(), "ses_one", &["ses_one"]).await;
        assert_eq!(receipts(&store, "ses_one"), [], "{name}");
    }
}

#[compio::test]
async fn a_revert_committed_after_the_declaring_step_discards_the_completion_but_an_older_one_does_not()
 {
    let store = support::store();
    record(
        &store,
        "revert",
        "ses_one",
        "session.revert.committed.1",
        json!({"sessionID": "ses_one", "to": "msg_old"}),
    );
    settled(&store, "ses_one", &Exchange::default());
    complete(&store, &job::Jobs::new(), "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one").len(), 1);

    let store = support::store();
    let reverted: &dyn Fn(&Client) = &|store| {
        record(
            store,
            "revert",
            "ses_one",
            "session.revert.committed.1",
            json!({"sessionID": "ses_one", "to": "msg_work_input"}),
        );
    };
    settled(
        &store,
        "ses_one",
        &Exchange {
            after_declaration: reverted,
            ..Exchange::default()
        },
    );
    assert_no_commit(&store, "committed revert after declaration").await;
    complete(&store, &job::Jobs::new(), "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one"), []);
}

#[compio::test]
async fn a_change_racing_the_publication_rejects_the_completion_atomically() {
    for (change, check_receipt) in [
        ("admission", false),
        ("revert", false),
        ("admission", true),
        ("revert", true),
    ] {
        let store = support::store();
        settled(&store, "ses_one", &Exchange::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let racing: Active = {
            let (store, calls) = (store.clone(), calls.clone());
            Arc::new(move || {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    match change {
                        "admission" => admit(&store, "ses_one", "msg_racing_work"),
                        _ => record(
                            &store,
                            "revert",
                            "ses_one",
                            "session.revert.committed.1",
                            json!({"sessionID": "ses_one", "to": "msg_work_final"}),
                        ),
                    }
                }
                vec![session::Id::new("ses_one").unwrap()]
            })
        };
        let service = completion(&store, &job::Jobs::new());
        let id = session::Id::new("ses_one").unwrap();
        if check_receipt {
            assert_eq!(service.commit(&id, racing).await.unwrap(), None, "{change}");
        } else {
            service.complete(&id, racing).await.unwrap();
        }
        assert!(calls.load(Ordering::SeqCst) >= 1, "{change}");
        assert_eq!(receipts(&store, "ses_one"), [], "{change}");
    }
}

#[compio::test]
async fn an_old_declaration_is_not_backfilled_after_a_newer_execution_starts() {
    let store = support::store();
    let jobs = job::Jobs::new();
    settled(&store, "ses_one", &Exchange::default());
    started(&store, "ses_one");
    exchange(
        &store,
        "ses_one",
        &Exchange {
            declaration: false,
            ..Exchange::default()
        },
    );
    complete(&store, &jobs, "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one"), []);

    started(&store, "ses_one");
    exchange(&store, "ses_one", &Exchange::default());
    complete(&store, &jobs, "ses_one", &["ses_one"]).await;
    let completed = receipts(&store, "ses_one");
    assert_eq!(completed.len(), 1);
    complete(&store, &jobs, "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one"), completed);
}

#[compio::test]
async fn work_is_not_certified_outside_the_settling_execution() {
    let store = support::store();
    settled(&store, "ses_one", &Exchange::default());
    complete(&store, &job::Jobs::new(), "ses_one", &[]).await;
    complete(&store, &job::Jobs::new(), "ses_one", &["ses_two"]).await;
    assert_eq!(receipts(&store, "ses_one"), []);
}

#[compio::test]
async fn a_child_declaration_never_certifies_the_parent() {
    let store = support::store();
    child(&store, "ses_child", "ses_one");
    settled(&store, "ses_child", &Exchange::default());
    let jobs = job::Jobs::new();

    complete(&store, &jobs, "ses_one", &["ses_one"]).await;
    complete(&store, &jobs, "ses_child", &["ses_child"]).await;

    assert_eq!(receipts(&store, "ses_one"), []);
    assert_eq!(receipts(&store, "ses_child").len(), 1);
}

fn blocker_pending(store: &Client, session: &str) {
    let session = session.to_owned();
    store
        .submit(move |tx| {
            PendingTable::insert(
                tx,
                &Pending {
                    id: "msg_child_work".into(),
                    session_id: session.as_str().into(),
                    type_: "user".into(),
                    data: value(json!({"text": "More"})),
                    delivery: Some("queue".into()),
                    admitted_seq: 1,
                    time_created: 1,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn blocker_task(store: &Client, parent: &str, task: &str, state: &str, notice: bool) {
    let (parent, task, state) = (parent.to_owned(), task.to_owned(), state.to_owned());
    store
        .submit(move |tx| {
            TaskTable::insert(
                tx,
                &Task {
                    session_id: task.as_str().into(),
                    parent_id: parent.as_str().into(),
                    parent_assistant_message_id: Some("msg_parent".into()),
                    tool_call_id: Some("call_task".into()),
                    source: Some(
                        ycoding_store::session::Document::from_domain(
                            &ycoding_schema::tool_invocation::Source::Assistant(
                                ycoding_schema::tool_invocation::AssistantSource {
                                    message_id: ycoding_schema::session_message::Id::new(
                                        "msg_parent",
                                    )
                                    .unwrap(),
                                    call_id: "call_task".into(),
                                },
                            ),
                        )
                        .unwrap(),
                    ),
                    invocation_id: Some("call_task".into()),
                    input_id: "msg_task_input".into(),
                    description: "Work".into(),
                    agent: "build".into(),
                    model: Document::<model::Ref>::new(value(
                        json!({"providerID": "local", "id": "test"}),
                    ))?,
                    prompt_digest: "0".repeat(64).as_str().into(),
                    background: 1,
                    delivery: "steer".into(),
                    state: state.as_str().into(),
                    progress: None,
                    progress_time: None,
                    question_id: None,
                    question: None,
                    question_data: None,
                    question_time: None,
                    attempt_started: 0,
                    owner_pid: None,
                    owner_started: None,
                    revision: 0,
                    time_created: 1,
                    time_updated: 1,
                    usage_anchor: None,
                },
            )?;
            if notice {
                NotificationTable::insert(
                    tx,
                    &Notification {
                        id: "ntf_task".into(),
                        task_session_id: task.as_str().into(),
                        parent_id: parent.as_str().into(),
                        type_: "completed".into(),
                        revision: 1,
                        excerpt: None,
                        delivered: 0,
                        time_created: 1,
                        time_delivered: None,
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn blocker_goal(store: &Client, session: &str) {
    let session = session.to_owned();
    store
        .submit(move |tx| {
            let mut row = tx
                .get::<SessionTable>(&ycoding_store::tuple_key(&[
                    ycoding_store::KeyPart::String(&session.as_str().into()),
                ]))?
                .unwrap();
            row.autonomy = Some(value(
                json!({"mode": "goal", "goal": {"text": "Unfinished", "status": "active"}}),
            ));
            SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[compio::test]
async fn unfinished_family_work_refuses_completion() {
    for blocker in [
        "goal",
        "task",
        "waiting task",
        "pending child",
        "notice",
        "active grandchild",
        "staged revert",
    ] {
        let store = support::store();
        child(&store, "ses_child", "ses_one");
        child(&store, "ses_grand", "ses_child");
        settled(&store, "ses_one", &Exchange::default());
        let mut running = vec!["ses_one"];
        match blocker {
            "goal" => blocker_goal(&store, "ses_child"),
            "task" => blocker_task(&store, "ses_one", "ses_child", "running", false),
            "waiting task" => blocker_task(&store, "ses_one", "ses_child", "waiting", false),
            "notice" => blocker_task(&store, "ses_one", "ses_child", "completed", true),
            "pending child" => blocker_pending(&store, "ses_grand"),
            "active grandchild" => running.push("ses_grand"),
            _ => {
                let id = "ses_grand".to_owned();
                store
                    .submit(move |tx| {
                        let mut row = tx
                            .get::<SessionTable>(&ycoding_store::tuple_key(&[
                                ycoding_store::KeyPart::String(&id.as_str().into()),
                            ]))?
                            .unwrap();
                        row.revert = Some(Document::new(value(
                            json!({"messageID": "msg_work_input"}),
                        ))?);
                        SessionTable::put(tx, &row)
                    })
                    .unwrap()
                    .wait()
                    .unwrap();
            }
        }
        complete(&store, &job::Jobs::new(), "ses_one", &running).await;
        assert_eq!(receipts(&store, "ses_one"), [], "{blocker}");
    }
}

fn review_event(store: &Client, session: &str, type_: &str, data: serde_json::Value) {
    let event = NewEvent {
        id: format!("evt_review_{}", EVENTS.fetch_add(1, Ordering::Relaxed)).into(),
        aggregate_id: session.into(),
        created: 40,
        type_: type_.into(),
        data: value(data),
    };
    store
        .submit(move |tx| append(tx, &event, None).map(|_| ()))
        .unwrap()
        .wait()
        .unwrap();
}

#[compio::test]
async fn an_open_review_item_anywhere_in_the_family_refuses_completion_until_it_settles() {
    let store = support::store();
    child(&store, "ses_child", "ses_one");
    child(&store, "ses_grand", "ses_child");
    settled(&store, "ses_one", &Exchange::default());
    review_event(
        &store,
        "ses_grand",
        "session.review.deferred.1",
        json!({
            "sessionID": "ses_grand",
            "itemID": "rvw_completion_gate",
            "kind": "question",
            "reason": "free_text",
            "origin": {"requestID": "frm_completion_gate"},
            "payload": {"type": "form", "title": "Plan", "fields": [{"key": "plan", "type": "string", "required": true}]},
        }),
    );
    complete(&store, &job::Jobs::new(), "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one"), []);
    ycoding_core::session::autonomy::Service::new(store.client())
        .set_defer(&session::Id::new("ses_one").unwrap(), true)
        .await
        .unwrap();
    complete(&store, &job::Jobs::new(), "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one"), []);
    review_event(
        &store,
        "ses_grand",
        "session.review.withdrawn.1",
        json!({"sessionID": "ses_grand", "itemID": "rvw_completion_gate", "reason": "task_closed"}),
    );
    complete(&store, &job::Jobs::new(), "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one").len(), 1);
}

async fn started_job(jobs: &job::Jobs, kind: &str, session: &str) -> oneshot::Sender<()> {
    let (release, released) = oneshot::channel::<()>();
    let info = jobs
        .start(job::StartInput {
            id: None,
            kind: kind.into(),
            title: None,
            metadata: json!({"sessionID": session}).as_object().cloned(),
            run: Box::pin(async move {
                let _ = released.await;
                Ok("done".into())
            }),
        })
        .unwrap();
    jobs.background(&info.id);
    release
}

#[compio::test]
async fn running_jobs_and_unadmitted_shell_notices_in_the_family_refuse_completion() {
    let store = support::store();
    child(&store, "ses_child", "ses_one");
    settled(&store, "ses_one", &Exchange::default());

    let jobs = job::Jobs::new();
    let release = started_job(&jobs, "verification", "ses_child").await;
    complete(&store, &jobs, "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one"), []);
    release.send(()).unwrap();
    for info in jobs.list() {
        jobs.wait(&info.id, None).await;
    }
    complete(&store, &jobs, "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one").len(), 1);

    let store = support::store();
    child(&store, "ses_child", "ses_one");
    settled(&store, "ses_one", &Exchange::default());
    let jobs = job::Jobs::new();
    let release = started_job(&jobs, "shell", "ses_child").await;
    release.send(()).unwrap();
    let id = jobs.list()[0].id.clone();
    jobs.wait(&id, None).await;
    complete(&store, &jobs, "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one"), []);
    jobs.notice_admitted(&id);
    complete(&store, &jobs, "ses_one", &["ses_one"]).await;
    assert_eq!(receipts(&store, "ses_one").len(), 1);
}

#[compio::test]
async fn the_latest_receipt_of_each_root_session_pages_by_session_id() {
    let store = support::store();
    child(&store, "ses_child", "ses_one");
    for session in ["ses_one", "ses_two", "ses_child"] {
        settled(&store, session, &Exchange::default());
        complete(&store, &job::Jobs::new(), session, &[session]).await;
    }
    let reader = completion(&store, &job::Jobs::new());
    let id = |name: &str| session::Id::new(name).unwrap();

    let first = reader
        .latest(Page {
            after: None,
            limit: 1,
        })
        .unwrap();
    assert_eq!(
        first
            .data
            .iter()
            .map(|r: &Receipt| r.session_id.clone())
            .collect::<Vec<_>>(),
        [id("ses_one")]
    );
    assert_eq!(first.next, Some(id("ses_one")));
    assert_eq!(
        first.data[0].input_id.as_lossless().as_str(),
        Some("msg_work_input")
    );
    assert_eq!(
        first.data[0].assistant_message_id.as_lossless().as_str(),
        Some("msg_work_final")
    );
    assert_eq!(first.data[0].seq, receipts(&store, "ses_one")[0].seq);

    let second = reader
        .latest(Page {
            after: Some(id("ses_one")),
            limit: 1,
        })
        .unwrap();
    assert_eq!(second.data[0].session_id, id("ses_two"));
    assert_eq!(second.next, None);
    assert!(
        reader
            .latest(Page {
                after: Some(id("ses_two")),
                limit: 1
            })
            .unwrap()
            .data
            .is_empty()
    );
    assert_eq!(
        reader
            .latest(Page {
                after: None,
                limit: 200
            })
            .unwrap()
            .data
            .len(),
        2
    );
    assert!(
        reader
            .latest(Page {
                after: None,
                limit: 0
            })
            .is_err()
    );
    assert!(
        reader
            .latest(Page {
                after: None,
                limit: 201
            })
            .is_err()
    );
}

#[compio::test]
async fn sparse_root_receipts_page_past_receiptless_roots_and_read_their_own_writes() {
    let store = support::store();
    store
        .submit(|tx| {
            for index in 0..300 {
                SessionTable::insert(tx, &support::record(&format!("ses_idle_{index:03}")))?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    child(&store, "ses_child", "ses_two");
    let reader = completion(&store, &job::Jobs::new());
    let id = |name: &str| session::Id::new(name).unwrap();
    let ids = |receipts: &[Receipt]| {
        receipts
            .iter()
            .map(|receipt| receipt.session_id.clone())
            .collect::<Vec<_>>()
    };
    let empty = reader
        .latest(Page {
            after: None,
            limit: 1,
        })
        .unwrap();
    assert!(empty.data.is_empty());
    assert_eq!(empty.next, None);

    settled(&store, "ses_two", &Exchange::default());
    complete(&store, &job::Jobs::new(), "ses_two", &["ses_two"]).await;
    let written = reader
        .latest(Page {
            after: None,
            limit: 1,
        })
        .unwrap();
    assert_eq!(ids(&written.data), [id("ses_two")]);
    assert_eq!(written.next, None);
    assert_eq!(written.data[0].seq, receipts(&store, "ses_two")[0].seq);

    settled(&store, "ses_child", &Exchange::default());
    complete(&store, &job::Jobs::new(), "ses_child", &["ses_child"]).await;
    settled(&store, "ses_one", &Exchange::default());
    complete(&store, &job::Jobs::new(), "ses_one", &["ses_one"]).await;
    let first = reader
        .latest(Page {
            after: None,
            limit: 1,
        })
        .unwrap();
    assert_eq!(ids(&first.data), [id("ses_one")]);
    assert_eq!(first.next, Some(id("ses_one")));
    let second = reader
        .latest(Page {
            after: Some(id("ses_one")),
            limit: 1,
        })
        .unwrap();
    assert_eq!(ids(&second.data), [id("ses_two")]);
    assert_eq!(second.next, None);
    let tail = reader
        .latest(Page {
            after: Some(id("ses_idle_150")),
            limit: 200,
        })
        .unwrap();
    assert_eq!(ids(&tail.data), [id("ses_one"), id("ses_two")]);

    store
        .submit(|tx| {
            tx.delete::<SessionTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&"ses_one".into()),
            ]))
            .map(|_| ())
        })
        .unwrap()
        .wait()
        .unwrap();
    let after_delete = reader
        .latest(Page {
            after: None,
            limit: 200,
        })
        .unwrap();
    assert_eq!(ids(&after_delete.data), [id("ses_two")]);
}
