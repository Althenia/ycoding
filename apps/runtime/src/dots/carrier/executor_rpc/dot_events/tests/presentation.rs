use super::delivery::{Connection, call, subscribe, subscriptions, target, wait_for};
use super::*;
use ycoding_core::ycoding_schema::parse_json;

fn permission_asked(feed: &Feed, event_id: &str, session_id: &str, request_id: &str) {
    feed.publish(Ephemeral {
        id: event_id.into(),
        created: crate::ids::now_millis(),
        session: Some(session::Id::new(session_id).unwrap()),
        location: None,
        metadata: None,
        data: Data::PermissionAsked(Box::new(
            permission::Request::decode(
                &parse_json(&format!(
                    r#"{{"id":"{request_id}","sessionID":"{session_id}","action":"bash","resources":["*"],"metadata":{{}},"always":[]}}"#
                ))
                .unwrap(),
            )
            .unwrap(),
        )),
    });
}

fn coordination_updated(feed: &Feed, event_id: &str, revision: u64) {
    feed.publish(Ephemeral {
        id: event_id.into(),
        created: crate::ids::now_millis(),
        session: None,
        location: None,
        metadata: None,
        data: Data::CoordinationUpdated(Box::new(coordination::UpdatedData {
            group_id: coordination::GroupId::new("cgrp_test_1").unwrap(),
            revision: coordination::Revision::new(revision as i64).unwrap(),
            session_id: None,
        })),
    });
}

fn sent_texts(messenger: &MockMessenger) -> Vec<String> {
    messenger
        .sent()
        .iter()
        .map(|message| {
            text(get(message, "payload").and_then(|payload| get(payload, "text")))
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn board(name: &str, revision: u64) -> BoardSummary {
    BoardSummary {
        name: name.into(),
        revision,
        ..BoardSummary::default()
    }
}

fn scripted_board(script: Vec<Option<BoardSummary>>) -> BoardReader {
    let script = Arc::new(Mutex::new(VecDeque::from(script)));
    Arc::new(move |_group| {
        let next = script.lock().unwrap().pop_front().flatten();
        Box::pin(async move { next })
    })
}

const BANNED: [&str; 7] = [
    "[YCoding Event]",
    "Follow-up tools",
    "sourceID",
    "without polling",
    "Event delivery is informational",
    "mcp__ycoding_app__",
    "state=",
];

#[compio::test]
async fn directly_watched_task_has_one_result_for_work_and_task_settlement() {
    fixture!(sessions, messenger, router, _host, _feed, "ses_parent" => "ses_watched");
    let connection = Connection::new("watched", Some("thr_task_1"));
    subscribe(&router, &connection.context, "watched", "ses_watched", &[]).await;
    for (id, kind, fields) in [
        (
            "evt_receipt",
            "session.work.completed.1",
            r#"{"sessionID":"ses_watched","inputID":"msg_child","assistantMessageID":"msg_final"}"#,
        ),
        (
            "evt_terminal",
            "session.task.updated.1",
            r#"{"sessionID":"ses_watched","change":{"type":"completed"}}"#,
        ),
    ] {
        sessions
            .publish(NewEvent {
                id: id.into(),
                aggregate_id: "ses_watched".into(),
                created: crate::ids::now_millis(),
                type_: kind.into(),
                data: parse_json(fields).unwrap(),
            })
            .await
            .unwrap();
    }
    wait_for("both terminal frames", || async {
        connection.frames() == 2
    })
    .await;
    wait_for_sent(&messenger, 1).await;
    let messages = sent_texts(&messenger);
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("verified complete"));
    assert!(!messages[0].contains("subagent completed"));
    router.shutdown().await;
}

#[compio::test]
async fn direct_watch_wakes_for_an_ordinary_reply_without_certifying_work() {
    let fixture = crate::production::tests::fixture("{}", "{}");
    let sessions = fixture.sessions();
    let client = fixture.client();
    let messenger = MockMessenger::new();
    let host = HostFixture::new().await;
    let router = DotEventRouter::with_messenger(
        Feed::attach(&client),
        sessions.clone(),
        Some(messenger.clone()),
        Some(host.host.clone()),
    );
    assert!(router.0.store_client.set(client).is_ok());
    let connection = Connection::new("reply", Some("thr_task_1"));
    subscribe(&router, &connection.context, "reply", "ses_one", &[]).await;
    super::super::reply::tests::reply(
        &sessions,
        r#"{"assistantMessageID":"msg_out","ordinal":0,"text":"Hello!"}"#,
    )
    .await;
    wait_for_sent(&messenger, 1).await;
    let messages = sent_texts(&messenger);
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("reply available"));
    assert!(messages[0].contains("session_messages"));
    assert!(!messages[0].contains("complete"));
    router.shutdown().await;
}

#[compio::test]
async fn profiles_are_advertised_validated_and_part_of_route_identity() {
    fixture!(_sessions, _messenger, router, _host, _feed, "ses_profiles");
    let definition = definitions_for(true)
        .into_iter()
        .find(|d| d.name.as_str() == Some("events_subscribe"))
        .unwrap();
    let properties = get(&definition.input_schema, "properties").unwrap();
    let profile = get(properties, "profile").unwrap();
    assert_eq!(
        get(profile, "enum"),
        Some(&parse_json(r#"["supervisor","decisions","milestones","verbose"]"#).unwrap())
    );
    let conn = Connection::new("profiles", Some("thr_task_1"));
    let request = |name: &str| ("profile", JsonValue::String(name.into()));
    let first = structured(subscribe(&router, &conn.context, "one", "ses_profiles", &[]).await);
    assert_eq!(text(get(&first, "profile")), Some("supervisor"));
    let same = structured(
        subscribe(
            &router,
            &conn.context,
            "two",
            "ses_profiles",
            &[request("supervisor")],
        )
        .await,
    );
    assert_eq!(get(&first, "subscriptionID"), get(&same, "subscriptionID"));
    for (id, name) in [("one", "verbose"), ("three", "unknown")] {
        let rejected =
            subscribe(&router, &conn.context, id, "ses_profiles", &[request(name)]).await;
        assert!(super::delivery::is_error(&rejected));
    }
    assert_eq!(subscriptions(&router, &conn.context).await.len(), 1);
    router.shutdown().await;
}

#[compio::test]
async fn completion_wake_is_a_short_label_with_one_next_action_and_a_reference_line() {
    fixture!(sessions, messenger, router, _host, _feed, "ses_present");
    let ctx = StdioContext {
        thread_id: Some("thr_task_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    subscribe(
        &router,
        &ctx,
        "req-present",
        "ses_present",
        &[
            target("current"),
            ("profile", JsonValue::String("verbose".into())),
        ],
    )
    .await;
    super::delivery::complete(&sessions, "evt_present_done", "ses_present").await;
    wait_for_sent(&messenger, 1).await;

    let body = sent_texts(&messenger).remove(0);
    let lines = body.lines().collect::<Vec<_>>();
    assert_eq!(lines[0], "Test Session: completed", "{body}");
    assert!(
        lines[1].starts_with("Next: ") && lines[1].contains("session_messages"),
        "{body}"
    );
    assert_eq!(lines[2], "Ref #1: session ses_present.", "{body}");
    assert_eq!(lines.len(), 3, "{body}");
    assert!(body.len() < 160, "{body}");
    for banned in BANNED {
        assert!(!body.contains(banned), "{banned} leaked into {body}");
    }
    router.shutdown().await;
}

#[compio::test]
async fn supervisor_does_not_wake_for_an_already_settled_request() {
    fixture!(_sessions, messenger, router, _host, feed, "ses_settled");
    let pending = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = pending.clone();
    let router = router.with_pending_reader(Arc::new(move |_, _, _| {
        if !seen.load(Ordering::Acquire) {
            return vec![];
        }
        vec![PendingDecision {
            session_id: "ses_settled".into(),
            request_id: "per_open".into(),
            parent_session_id: None,
            kind: "permission",
            summary: "Permission".into(),
            follow_up_tools: vec![],
            is_question_form: false,
        }]
    }));
    let connection = Connection::new("settled", Some("thr_task_1"));
    subscribe(&router, &connection.context, "settled", "ses_settled", &[]).await;
    permission_asked(&feed, "evt_closed", "ses_settled", "per_closed");
    pending.store(true, Ordering::Release);
    permission_asked(&feed, "evt_open", "ses_settled", "per_open");
    wait_for("both requests mirrored", || async {
        connection.frames() == 2
    })
    .await;
    wait_for_sent(&messenger, 1).await;
    let bodies = sent_texts(&messenger);
    assert_eq!(bodies.len(), 1);
    assert!(!bodies[0].contains("per_closed"));
    assert!(bodies[0].contains("per_open"));
    router.shutdown().await;
}

#[compio::test]
async fn busy_thread_batches_open_decisions_and_discards_cancelled_requests() {
    fixture!(_sessions, messenger, router, _host, feed, "ses_busy");
    let connection = Connection::new("busy", Some("thr_task_1"));
    subscribe(&router, &connection.context, "busy", "ses_busy", &[]).await;
    messenger.send_outcomes.lock().unwrap().push_back((
        Duration::from_millis(100),
        Err(MessengerError::busy("turn already active")),
    ));
    permission_asked(&feed, "evt_b1", "ses_busy", "per_old");
    wait_for("first send", || async { !messenger.attempts().is_empty() }).await;
    feed.publish(Ephemeral {
        id: "evt_cancel".into(),
        created: crate::ids::now_millis(),
        session: Some(session::Id::new("ses_busy").unwrap()),
        location: None,
        metadata: None,
        data: Data::PermissionCancelled(Box::new(
            permission::CancelledData::decode(
                &parse_json(r#"{"sessionID":"ses_busy","requestID":"per_old"}"#).unwrap(),
            )
            .unwrap(),
        )),
    });
    permission_asked(&feed, "evt_b2", "ses_busy", "per_new");
    permission_asked(&feed, "evt_b3", "ses_busy", "per_other");
    wait_for("raw frames", || async { connection.frames() == 4 }).await;
    wait_for_sent(&messenger, 1).await;
    let bodies = sent_texts(&messenger);
    assert_eq!(bodies.len(), 1);
    assert!(!bodies[0].contains("per_old"));
    assert!(bodies[0].contains("per_new") && bodies[0].contains("per_other"));
    router.shutdown().await;
}

#[compio::test]
async fn actionable_wake_keeps_exact_ids_for_text_only_hosts_and_approves_nothing() {
    fixture!(_sessions, messenger, router, _host, feed, "ses_actionable");
    let ctx = StdioContext {
        thread_id: Some("thr_task_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    subscribe(
        &router,
        &ctx,
        "req-actionable",
        "ses_actionable",
        &[target("current")],
    )
    .await;
    permission_asked(&feed, "evt_perm_1", "ses_actionable", "per_1");
    permission_asked(&feed, "evt_perm_1_again", "ses_actionable", "per_1");
    wait_for_sent(&messenger, 1).await;
    ycoding_core::exec::sleep(Duration::from_millis(60)).await;

    let bodies = sent_texts(&messenger);
    assert_eq!(
        bodies.len(),
        1,
        "the same pending request wakes once: {bodies:?}"
    );
    let lines = bodies[0].lines().collect::<Vec<_>>();
    assert_eq!(lines[0], "Test Session: waiting for a permission decision");
    assert!(
        lines[1].contains("session_permission_reply"),
        "{}",
        bodies[0]
    );
    assert!(lines[1].contains("approves nothing"), "{}", bodies[0]);
    assert_eq!(
        lines[2], "Ref #1: session ses_actionable, request per_1.",
        "{}",
        bodies[0]
    );
    router.shutdown().await;
}

#[compio::test]
async fn structured_hosts_get_ids_as_metadata_and_identity_is_stable_across_formats() {
    fixture!(_sessions, messenger, router, _host, feed, "ses_formats");
    let dot = StdioContext {
        thread_id: Some("thr_task_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    let dot_sub = structured(
        subscribe(
            &router,
            &dot,
            "req-dot",
            "ses_formats",
            &[target("current")],
        )
        .await,
    );
    let connection = Connection::new("sess-1:proc-formats", Some("thr_sub_ephemeral"));
    subscribe(
        &router,
        &connection.context,
        "req-mcp",
        "ses_formats",
        &[target("current")],
    )
    .await;

    let waiter = {
        let router = router.clone();
        let context = connection.context.clone();
        ycoding_core::exec::spawn(async move {
            call(
                &router,
                "events_wait",
                ObjectEncoder::new()
                    .field("sessionID", "ses_formats")
                    .field("timeoutMs", &5_000.0)
                    .finish(),
                &context,
            )
            .await
        })
    };
    ycoding_core::exec::sleep(Duration::from_millis(50)).await;
    permission_asked(&feed, "evt_formats_1", "ses_formats", "per_formats");
    wait_for_sent(&messenger, 1).await;
    wait_for("MCP frame", || {
        let frames = connection.frames.clone();
        async move { frames.lock().unwrap().len() == 1 }
    })
    .await;

    let frame = connection.frames.lock().unwrap()[0].clone();
    let data = get(get(&frame, "params").unwrap(), "data").unwrap();
    let wake_text = text(get(data, "wakeText")).unwrap();
    assert_eq!(
        wake_text,
        "Test Session: waiting for a permission decision\nNext: answer it with session_permission_reply; this event approves nothing."
    );
    for leaked in ["ses_formats", "per_formats", "evt_formats_1", "evsub_"] {
        assert!(!wake_text.contains(leaked), "{leaked} in {wake_text}");
    }
    let event = get(data, "event").unwrap();
    assert_eq!(text(get(event, "sessionID")), Some("ses_formats"));
    assert_eq!(text(get(event, "requestID")), Some("per_formats"));
    assert_eq!(text(get(event, "sourceID")), Some("evt_formats_1"));
    assert_eq!(get(data, "seq"), Some(&JsonValue::Number(1.0)));
    let presentation = get(data, "presentation").unwrap();
    assert_eq!(
        get(presentation, "actionable"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(text(get(presentation, "label")), Some("Test Session"));
    let advice = get(data, "advice").unwrap();
    assert!(
        stringify_json(get(advice, "followUpTools").unwrap()).contains("session_permission_reply")
    );
    assert!(text(get(advice, "disclaimer")).is_some());
    assert!(get(event, "wakeText").is_none() && get(event, "disclaimer").is_none());

    let dot_message = messenger.sent().remove(0);
    let payload = get(&dot_message, "payload").unwrap();
    let dot_sub_id = text(get(&dot_sub, "subscriptionID")).unwrap();
    assert_eq!(
        text(get(payload, "clientMessageID")),
        Some(format!("evw-{dot_sub_id}-1").as_str())
    );
    let dot_text = text(get(payload, "text")).unwrap();
    assert!(dot_text.contains("request per_formats"), "{dot_text}");

    let waited = structured(waiter.await.unwrap());
    let Some(JsonValue::Array(events)) = get(&waited, "events") else {
        panic!("missing events: {waited:?}");
    };
    assert_eq!(text(get(&events[0], "sourceID")), Some("evt_formats_1"));
    assert_eq!(text(get(&events[0], "requestID")), Some("per_formats"));
    assert_eq!(
        text(get(&events[0], "summary")),
        Some("Test Session: waiting for a permission decision")
    );
    router.shutdown().await;
}

#[compio::test]
async fn unchanged_board_updates_are_suppressed_and_real_changes_stay_concise() {
    fixture!(_sessions, messenger, router, _host, feed, "ses_board");
    let reviews = BoardSummary {
        reviews: 1,
        ..board("POS", 2)
    };
    let reader = scripted_board(vec![
        Some(board("POS", 1)),
        Some(board("POS", 1)),
        Some(reviews.clone()),
        Some(reviews.clone()),
        Some(BoardSummary {
            completed: 2,
            revision: 3,
            ..reviews
        }),
    ]);
    let router = router.with_board_reader(reader);
    let ctx = StdioContext {
        thread_id: Some("thr_task_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    let machine = structured(
        call(
            &router,
            "events_subscribe",
            ObjectEncoder::new()
                .field("requestID", "req-board-wide")
                .field("profile", "verbose")
                .field("target", "current")
                .field(
                    "events",
                    &vec![JsonValue::String("coordination.updated".into())],
                )
                .finish(),
            &ctx,
        )
        .await,
    );
    assert!(get(&machine, "subscriptionID").is_some());

    for (index, revision) in [1, 1, 2, 2, 3].into_iter().enumerate() {
        coordination_updated(&feed, &format!("evt_board_{index}"), revision);
        ycoding_core::exec::sleep(Duration::from_millis(40)).await;
    }
    wait_for_sent(&messenger, 3).await;
    ycoding_core::exec::sleep(Duration::from_millis(80)).await;

    let bodies = sent_texts(&messenger);
    assert_eq!(
        bodies.len(),
        3,
        "unchanged board updates must not wake: {bodies:?}"
    );
    assert_eq!(bodies[0], "POS: board updated");
    assert_eq!(
        bodies[1],
        "POS: waiting for a decision\nNext: open the board with coordination_board; this event approves nothing.\nRef #2: group cgrp_test_1."
    );
    assert_eq!(bodies[2], "POS: 2 tasks completed");
    for body in &bodies {
        for banned in BANNED {
            assert!(!body.contains(banned), "{banned} leaked into {body}");
        }
    }
    router.shutdown().await;
}

#[compio::test]
async fn board_updates_are_never_suppressed_when_the_board_cannot_be_read() {
    fixture!(_sessions, messenger, router, _host, feed, "ses_blind");
    let router = router.with_board_reader(scripted_board(vec![None, None]));
    let ctx = StdioContext {
        thread_id: Some("thr_task_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    let subscribed = structured(
        call(
            &router,
            "events_subscribe",
            ObjectEncoder::new()
                .field("requestID", "req-blind")
                .field("profile", "verbose")
                .field("target", "current")
                .field(
                    "events",
                    &vec![JsonValue::String("coordination.updated".into())],
                )
                .finish(),
            &ctx,
        )
        .await,
    );
    assert!(get(&subscribed, "subscriptionID").is_some());
    coordination_updated(&feed, "evt_blind_1", 4);
    coordination_updated(&feed, "evt_blind_2", 4);
    wait_for_sent(&messenger, 2).await;
    assert_eq!(subscriptions(&router, &ctx).await.len(), 1);
    router.shutdown().await;
}

#[compio::test]
async fn a_replayed_feed_event_wakes_once() {
    fixture!(_sessions, messenger, router, _host, feed, "ses_replay");
    let ctx = StdioContext {
        thread_id: Some("thr_task_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    call(
        &router,
        "events_subscribe",
        ObjectEncoder::new()
            .field("requestID", "req-replay")
            .field("profile", "verbose")
            .field("target", "current")
            .field(
                "events",
                &vec![JsonValue::String("coordination.updated".into())],
            )
            .finish(),
        &ctx,
    )
    .await;
    coordination_updated(&feed, "evt_replayed", 7);
    coordination_updated(&feed, "evt_replayed", 7);
    wait_for_sent(&messenger, 1).await;
    ycoding_core::exec::sleep(Duration::from_millis(80)).await;
    assert_eq!(messenger.sent().len(), 1);
    router.shutdown().await;
}
