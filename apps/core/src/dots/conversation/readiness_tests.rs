use super::*;
use async_channel as mpsc;
use futures_channel::oneshot;
use ycoding_schema::parse_json;

#[compio::test]
async fn readiness_reports_valid_pages_before_a_later_listing_failure() {
    let placement = Placement {
        configuration: Configuration::Enabled {
            access_revision: 1,
            profile: "fixture".into(),
            credential_id: "fixture".into(),
            account_id: "fixture".into(),
            account_generation: 1,
        },
        environment_id: "local".into(),
        roots: vec![("plugin".into(), "/fixture/plugin".into())],
    };
    let calls = std::cell::RefCell::new(Vec::new());
    let page = parse_json(r#"{"data":[{"id":"eligible","threadSource":"aeon","environments":[{"environmentId":"local"}]},{"id":"other","threadSource":"aeon","environments":[{"environmentId":"elsewhere"}]}],"nextCursor":"next"}"#).unwrap();
    let request = |method, params| {
        let reply = match (method, string(&params, "cursor")) {
            ("thread/list", None) => ReadinessReply::Result(page.clone()),
            ("thread/environmentReady", _) => ReadinessReply::Result(JsonValue::Null),
            _ => ReadinessReply::Failed,
        };
        calls.borrow_mut().push((method, params));
        std::future::ready(reply)
    };
    let mut state = ReadinessState::default();
    assert!(!scan(&placement, &mut state, &request).await);
    assert!(!scan(&placement, &mut state, &request).await);
    let calls = calls.into_inner();
    assert_eq!(
        calls.iter().map(|(method, _)| *method).collect::<Vec<_>>(),
        [
            "thread/list",
            "thread/environmentReady",
            "thread/list",
            "thread/list",
            "thread/list"
        ]
    );
    assert_eq!(calls[1].1, parse_json(r#"{"threadId":"eligible","environmentId":"local","selectedCapabilityRoots":[{"id":"plugin","location":{"type":"environment","environmentId":"local","path":"/fixture/plugin"}}]}"#).unwrap());
    assert_eq!(string(&calls[2].1, "cursor"), Some("next"));
}

#[compio::test]
async fn reconnect_discards_an_outstanding_list_and_failed_reports_retry() {
    let configuration = Configuration::Enabled {
        access_revision: 1,
        profile: "fixture".into(),
        credential_id: "fixture".into(),
        account_id: "fixture".into(),
        account_generation: 1,
    };
    let placement = |id: &str| Placement {
        configuration: configuration.clone(),
        environment_id: id.into(),
        roots: Vec::new(),
    };
    let (placements, input) = watch::channel(Some(placement("first")));
    let (_active_tx, active_rx) = broadcast::broadcast(8);
    let (tx, requests) = mpsc::unbounded();
    let config = configuration.clone();
    let mut task = crate::exec::spawn(async move {
        follow(input, active_rx, &config, |method, params| {
            let (reply, answer) = oneshot::channel();
            tx.try_send((method, params, reply)).unwrap();
            async move { answer.await.unwrap() }
        })
        .await
    });
    let page = parse_json(r#"{"data":[{"id":"a","threadSource":"aeon","environments":[{"environmentId":"second"}]},{"id":"b","threadSource":"cloud_threads.create","environments":[{"environmentId":"second"}]}],"nextCursor":null}"#).unwrap();
    crate::exec::timeout(Duration::from_secs(12), async {
        let (method, _, mut first) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/list");
        let _ = placements.send_replace(Some(placement("second")));
        first.cancellation().await;
        let (method, _, list) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/list");
        list.send(ReadinessReply::Result(page.clone())).unwrap();
        for _ in 0..2 {
            let (method, params, reply) = requests.recv().await.unwrap();
            assert_eq!(method, "thread/environmentReady");
            assert_eq!(string(&params, "environmentId"), Some("second"));
            match string(&params, "threadId") {
                Some("a") => reply.send(ReadinessReply::Result(JsonValue::Null)).unwrap(),
                Some("b") => reply.send(ReadinessReply::Failed).unwrap(),
                _ => panic!("unexpected thread"),
            }
        }
        let (method, _, list) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/list");
        list.send(ReadinessReply::Result(page)).unwrap();
        let (method, params, mut retry) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/environmentReady");
        assert_eq!(string(&params, "threadId"), Some("b"));
        let _ = placements.send_replace(None);
        retry.cancellation().await;
        assert!(requests.try_recv().is_err());
    })
    .await
    .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
}

#[compio::test]
async fn unplaced_threads_settle_cleanly_until_an_active_notification_wakes_them() {
    assert!(is_placement_not_found(
        Some("t-1"),
        Some(5),
        Some("Some requested entity was not found: thread placement t-1 not found")
    ));
    assert!(!is_placement_not_found(
        Some("t-1"),
        Some(5),
        Some("Some requested entity was not found: thread placement t-2 not found")
    ));
    assert!(!is_placement_not_found(
        Some("t-1"),
        Some(13),
        Some("Some requested entity was not found: thread placement t-1 not found")
    ));

    let configuration = Configuration::Enabled {
        access_revision: 1,
        profile: "fixture".into(),
        credential_id: "fixture".into(),
        account_id: "fixture".into(),
        account_generation: 1,
    };
    let placement = Placement {
        configuration: configuration.clone(),
        environment_id: "local".into(),
        roots: Vec::new(),
    };
    let (_placements, input) = watch::channel(Some(placement));
    let (mut active_tx, active_rx) = broadcast::broadcast(8);
    active_tx.set_overflow(true);
    let (tx, requests) = mpsc::unbounded();
    let config = configuration.clone();
    let mut task = crate::exec::spawn(async move {
        follow(input, active_rx, &config, |method, params| {
            let (reply, answer) = oneshot::channel();
            tx.try_send((method, params, reply)).unwrap();
            async move { answer.await.unwrap() }
        })
        .await
    });
    let page = parse_json(
        r#"{"data":[{"id":"idle-thread","threadSource":"aeon","environments":[{"environmentId":"local"}]}],"nextCursor":null}"#,
    )
    .unwrap();
    crate::exec::timeout(Duration::from_secs(6), async {
        let (method, _, list) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/list");
        list.send(ReadinessReply::Result(page.clone())).unwrap();
        let (method, params, ready) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/environmentReady");
        assert_eq!(string(&params, "threadId"), Some("idle-thread"));
        ready.send(ReadinessReply::PlacementNotFound).unwrap();

        // No immediate retry backoff after PlacementNotFound.
        assert!(
            crate::exec::timeout(Duration::from_millis(200), requests.recv())
                .await
                .is_err()
        );

        // Waking the thread clears its unplaced state and reports readiness immediately.
        active_tx.try_broadcast("idle-thread".into()).unwrap();
        let (method, _, list) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/list");
        list.send(ReadinessReply::Result(page)).unwrap();
        let (method, params, ready) = requests.recv().await.unwrap();
        assert_eq!(method, "thread/environmentReady");
        assert_eq!(string(&params, "threadId"), Some("idle-thread"));
        ready.send(ReadinessReply::Result(JsonValue::Null)).unwrap();
    })
    .await
    .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
}
