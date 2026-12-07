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
        &[target("current")],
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
