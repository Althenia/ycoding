use super::*;
use std::sync::atomic::AtomicBool;
use ycoding_core::ycoding_schema::{parse_json, session_orchestration, session_status_event};

pub(super) struct Connection {
    pub(super) context: StdioContext,
    pub(super) open: Arc<AtomicBool>,
    pub(super) accepting: Arc<AtomicBool>,
    pub(super) frames: Arc<Mutex<Vec<JsonValue>>>,
}

impl Connection {
    pub(super) fn new(connection_id: &str, thread_id: Option<&str>) -> Self {
        let open = Arc::new(AtomicBool::new(true));
        let accepting = Arc::new(AtomicBool::new(true));
        let frames = Arc::new(Mutex::new(Vec::new()));
        let push = {
            let open = open.clone();
            let accepting = accepting.clone();
            let frames = frames.clone();
            let still_open = open.clone();
            StdioPush::new(
                connection_id,
                Arc::new(move |line| {
                    if !open.load(Ordering::Acquire) || !accepting.load(Ordering::Acquire) {
                        return false;
                    }
                    frames.lock().unwrap().push(parse_json(line).unwrap());
                    true
                }),
                Arc::new(move || still_open.load(Ordering::Acquire)),
            )
        };
        Self {
            context: StdioContext {
                thread_id: thread_id.map(str::to_owned),
                cwd: Some("/tmp".into()),
                push: Some(push),
            },
            open,
            accepting,
            frames,
        }
    }

    pub(super) fn close(&self) {
        self.open.store(false, Ordering::Release);
    }

    pub(super) fn frames(&self) -> usize {
        self.frames.lock().unwrap().len()
    }
}

pub(super) async fn call(
    router: &DotEventRouter,
    name: &str,
    arguments: JsonValue,
    context: &StdioContext,
) -> (JsonValue, bool) {
    router
        .call(name, &arguments, context, None, Cancellation::default())
        .await
        .unwrap()
}

pub(super) fn is_error(outcome: &(JsonValue, bool)) -> bool {
    get(&outcome.0, "isError") == Some(&JsonValue::Bool(true))
}

pub(super) fn rendered(outcome: &(JsonValue, bool)) -> String {
    stringify_json(&outcome.0)
}

pub(super) async fn subscribe(
    router: &DotEventRouter,
    context: &StdioContext,
    request_id: &str,
    session_id: &str,
    extra: &[(&str, JsonValue)],
) -> (JsonValue, bool) {
    let mut arguments = ObjectEncoder::new()
        .field("requestID", request_id)
        .field("sessionID", session_id);
    for (key, value) in extra {
        arguments = arguments.field(key, value);
    }
    call(router, "events_subscribe", arguments.finish(), context).await
}

pub(super) fn target(value: &str) -> (&'static str, JsonValue) {
    ("target", JsonValue::String(value.into()))
}

fn profile(value: &str) -> (&'static str, JsonValue) {
    ("profile", JsonValue::String(value.into()))
}

pub(super) async fn subscriptions(
    router: &DotEventRouter,
    context: &StdioContext,
) -> Vec<JsonValue> {
    let listed = structured(
        call(
            router,
            "events_subscriptions",
            ObjectEncoder::new().finish(),
            context,
        )
        .await,
    );
    match get(&listed, "subscriptions") {
        Some(JsonValue::Array(items)) => items.clone(),
        other => panic!("missing subscriptions: {other:?}"),
    }
}

pub(super) fn number(value: &JsonValue, key: &str) -> f64 {
    match get(value, key) {
        Some(JsonValue::Number(number)) => *number,
        other => panic!("expected numeric {key}, got {other:?} in {value:?}"),
    }
}

pub(super) async fn wait_for<F, Fut>(description: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if check().await {
            return;
        }
        ycoding_core::exec::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {description}");
}

pub(super) async fn complete(sessions: &store::Service, event_id: &str, session_id: &str) {
    sessions
        .publish(NewEvent {
            id: event_id.into(),
            aggregate_id: session_id.into(),
            created: crate::ids::now_millis(),
            type_: "session.execution.succeeded.1".into(),
            data: ObjectEncoder::new().field("sessionID", session_id).finish(),
        })
        .await
        .unwrap();
}

pub(super) fn admission(value: &str) -> Result<JsonValue, String> {
    Ok(ObjectEncoder::new().field("admission", value).finish())
}

async fn task_update(
    sessions: &store::Service,
    child: &str,
    event_id: &str,
    change: session_orchestration::Change,
) {
    sessions
        .publish(NewEvent {
            id: event_id.into(),
            aggregate_id: child.into(),
            created: crate::ids::now_millis(),
            type_: "session.task.updated.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", child)
                .field("change", &change)
                .finish(),
        })
        .await
        .unwrap();
}

pub(super) async fn start_task(sessions: &store::Service, parent: &str, child: &str) {
    use ycoding_core::ycoding_schema::{
        agent, model, provider, session_delivery, session_message, tool_invocation,
    };

    let launch = session_orchestration::Change::Launched {
        parent_id: session::Id::new(parent).unwrap(),
        source: tool_invocation::Source::External(tool_invocation::ExternalSource {
            invocation_id: "inv_child".into(),
        }),
        invocation_id: "inv_child".into(),
        input_id: session_message::Id::decode(&JsonValue::String("msg_child".into())).unwrap(),
        description: "Check repository state".into(),
        agent: agent::Id::decode(&JsonValue::String("general".into())).unwrap(),
        model: Box::new(model::Ref {
            provider_id: provider::Id("openai".into()),
            id: "gpt-5".into(),
            variant: None,
            profile: None,
        }),
        prompt_digest: "c".repeat(64).into(),
        background: true,
        delivery: session_delivery::Delivery::Queue,
        usage_anchor: Box::new(None),
    };
    task_update(sessions, child, "evt_launch", launch).await;
    task_update(
        sessions,
        child,
        "evt_start",
        session_orchestration::Change::Started,
    )
    .await;
}

async fn task_progress(sessions: &store::Service, child: &str) {
    task_update(
        sessions,
        child,
        "evt_progress",
        session_orchestration::Change::Progressed {
            progress: session_orchestration::Progress {
                text: "Checking repository state".into(),
                time: NonNegativeInt::new(crate::ids::now_millis()).unwrap(),
            },
        },
    )
    .await;
}

async fn verified_work(sessions: &store::Service, session_id: &str) {
    sessions
        .publish(NewEvent {
            id: format!("evt_verified_{session_id}").into(),
            aggregate_id: session_id.into(),
            created: crate::ids::now_millis(),
            type_: "session.work.completed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", session_id)
                .field("inputID", format!("msg_input_{session_id}").as_str())
                .field(
                    "assistantMessageID",
                    format!("msg_output_{session_id}").as_str(),
                )
                .finish(),
        })
        .await
        .unwrap();
}

async fn mirrored(connection: &Connection, expected: &[&str]) {
    wait_for("raw event frames", || async {
        connection.frames() >= expected.len()
    })
    .await;
    let frames = connection.frames.lock().unwrap();
    let sources = frames
        .iter()
        .map(|frame| {
            let data = get(get(frame, "params").unwrap(), "data").unwrap();
            text(get(get(data, "event").unwrap(), "sourceID")).unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(sources, expected);
}

async fn single_wake(messenger: &MockMessenger) -> String {
    wait_for_sent(messenger, 1).await;
    let sent = messenger.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(messenger.attempts().len(), 1);
    assert_eq!(
        text(get(get(&sent[0], "params").unwrap(), "threadID")),
        Some("thr_task_1")
    );
    text(get(get(&sent[0], "payload").unwrap(), "text"))
        .unwrap()
        .to_owned()
}

macro_rules! fixture {
    ($sessions:ident, $messenger:ident, $router:ident, $host:ident, $feed:ident $(, $session:literal $(=> $child:literal)?)+) => {
        let production = crate::production::tests::fixture("{}", "{}");
        let client = production.client();
        let $sessions = production.sessions();
        let locations = production.locations();
        let (root, _) = production.root_location(&locations);
        $(
            create_session(&$sessions, &root.project_id, &root.location, $session, None).await;
            $(
                create_session(&$sessions, &root.project_id, &root.location, $child, Some($session)).await;
                super::delivery::start_task(&$sessions, $session, $child).await;
            )?
        )+
        let $feed = Feed::attach(&client);
        let $messenger = MockMessenger::new();
        let $host = HostFixture::new().await;
        let $router = DotEventRouter::with_messenger_and_retries(
            $feed.clone(),
            $sessions.clone(),
            Some($messenger.clone()),
            Some($host.host.clone()),
            vec![Duration::from_millis(10), Duration::from_millis(10)],
        );
    };
}

#[compio::test]
async fn supervisor_wakes_once_for_verified_work_and_preserves_raw_frames() {
    fixture!(sessions, messenger, router, _host, _feed, "ses_work");
    let connection = Connection::new("work", Some("thr_task_1"));
    let result = subscribe(&router, &connection.context, "watch", "ses_work", &[]).await;
    assert!(!is_error(&result));
    complete(&sessions, "evt_success", "ses_work").await;
    sessions
        .publish(NewEvent {
            id: "evt_verified".into(),
            aggregate_id: "ses_work".into(),
            created: crate::ids::now_millis(),
            type_: "session.work.completed.1".into(),
            data: ObjectEncoder::new()
                .field("sessionID", "ses_work")
                .field("inputID", "msg_input")
                .field("assistantMessageID", "msg_output")
                .finish(),
        })
        .await
        .unwrap();
    wait_for("both raw frames", || async { connection.frames() == 2 }).await;
    wait_for_sent(&messenger, 1).await;
    let sent = messenger.sent();
    assert_eq!(sent.len(), 1);
    assert!(stringify_json(&sent[0]).contains("verified complete"));
    router.shutdown().await;
}

#[compio::test]
async fn supervisor_mirrors_descendant_progress_results_and_idle_without_waking() {
    fixture!(sessions, messenger, router, _host, feed, "ses_parent" => "ses_child");
    let connection = Connection::new("family", Some("thr_task_1"));
    let subscribed =
        structured(subscribe(&router, &connection.context, "watch", "ses_parent", &[]).await);
    assert_eq!(text(get(&subscribed, "deliveryMode")), Some("dot_thread"));
    assert_eq!(text(get(&subscribed, "profile")), Some("supervisor"));
    assert_eq!(number(&subscribed, "suppressedCount"), 0.0);
    assert_eq!(number(&subscribed, "coalescedCount"), 0.0);

    task_progress(&sessions, "ses_child").await;
    complete(&sessions, "evt_success", "ses_child").await;
    verified_work(&sessions, "ses_child").await;
    task_update(
        &sessions,
        "ses_child",
        "evt_done",
        session_orchestration::Change::Completed { excerpt: None },
    )
    .await;
    mirrored(
        &connection,
        &[
            "evt_progress",
            "evt_success",
            "evt_verified_ses_child",
            "evt_done",
        ],
    )
    .await;
    let child = session::Id::new("ses_child").unwrap();
    feed.publish(Ephemeral {
        id: "evt_idle".into(),
        created: crate::ids::now_millis(),
        session: Some(child.clone()),
        location: None,
        metadata: None,
        data: Data::SessionStatus(Box::new(session_status_event::StatusData {
            session_id: child,
            status: session_status_event::Info::Idle,
        })),
    });
    mirrored(
        &connection,
        &[
            "evt_progress",
            "evt_success",
            "evt_verified_ses_child",
            "evt_done",
            "evt_idle",
        ],
    )
    .await;
    let entry = subscriptions(&router, &connection.context).await.remove(0);
    assert_eq!(number(&entry, "suppressedCount"), 5.0);
    assert_eq!(number(&entry, "transportSentCount"), 0.0);
    assert!(messenger.attempts().is_empty());
    router.shutdown().await;
}

#[compio::test]
async fn supervisor_wakes_for_a_descendant_question_after_quiet_progress() {
    fixture!(sessions, messenger, router, _host, _feed, "ses_parent" => "ses_child");
    let connection = Connection::new("questions", Some("thr_task_1"));
    let result = subscribe(
        &router,
        &connection.context,
        "watch",
        "ses_parent",
        &[profile("supervisor")],
    )
    .await;
    assert!(!is_error(&result), "{result:?}");
    task_progress(&sessions, "ses_child").await;
    mirrored(&connection, &["evt_progress"]).await;
    assert!(messenger.attempts().is_empty());
    task_update(
        &sessions,
        "ses_child",
        "evt_question",
        session_orchestration::Change::QuestionAsked {
            question: session_orchestration::Question {
                id: session_orchestration::QuestionId("qst_child".into()),
                text: "Which branch should I check?".into(),
                data: None,
                time: NonNegativeInt::new(crate::ids::now_millis()).unwrap(),
                deferred: None,
            },
        },
    )
    .await;
    mirrored(&connection, &["evt_progress", "evt_question"]).await;
    let wake = single_wake(&messenger).await;
    assert!(
        wake.contains("ses_child") && wake.contains("qst_child"),
        "{wake}"
    );
    assert!(wake.contains("session_subagent_answer"), "{wake}");
    assert!(!wake.contains("progressed"), "{wake}");
    router.shutdown().await;
}

#[compio::test]
async fn decisions_mirrors_verified_results_without_waking() {
    fixture!(sessions, messenger, router, _host, _feed, "ses_results");
    let connection = Connection::new("decisions", Some("thr_task_1"));
    let subscribed = structured(
        subscribe(
            &router,
            &connection.context,
            "watch",
            "ses_results",
            &[profile("decisions")],
        )
        .await,
    );
    assert_eq!(text(get(&subscribed, "deliveryMode")), Some("dot_thread"));
    assert_eq!(text(get(&subscribed, "profile")), Some("decisions"));
    verified_work(&sessions, "ses_results").await;
    mirrored(&connection, &["evt_verified_ses_results"]).await;
    let entry = subscriptions(&router, &connection.context).await.remove(0);
    assert_eq!(number(&entry, "suppressedCount"), 1.0);
    assert_eq!(number(&entry, "transportSentCount"), 0.0);
    assert!(messenger.attempts().is_empty());
    router.shutdown().await;
}

#[compio::test]
async fn milestones_wakes_for_explicit_task_completion_but_not_progress() {
    fixture!(sessions, messenger, router, _host, _feed, "ses_parent" => "ses_child");
    let connection = Connection::new("milestones", Some("thr_task_1"));
    let events = JsonValue::Array(vec![JsonValue::String("session.task.updated".into())]);
    let subscribed = structured(
        subscribe(
            &router,
            &connection.context,
            "watch",
            "ses_parent",
            &[profile("milestones"), ("events", events)],
        )
        .await,
    );
    assert_eq!(text(get(&subscribed, "profile")), Some("milestones"));
    task_progress(&sessions, "ses_child").await;
    mirrored(&connection, &["evt_progress"]).await;
    let entry = subscriptions(&router, &connection.context).await.remove(0);
    assert_eq!(number(&entry, "suppressedCount"), 1.0);
    assert!(messenger.attempts().is_empty());

    task_update(
        &sessions,
        "ses_child",
        "evt_done",
        session_orchestration::Change::Completed { excerpt: None },
    )
    .await;
    mirrored(&connection, &["evt_progress", "evt_done"]).await;
    let wake = single_wake(&messenger).await;
    assert!(wake.contains("subagent completed"), "{wake}");
    assert!(!wake.contains("progressed"), "{wake}");
    router.shutdown().await;
}

#[compio::test]
async fn overlapping_subscriptions_mirror_each_match_but_wake_the_recipient_once() {
    fixture!(sessions, messenger, router, _host, _feed, "ses_overlap");
    let broad = Connection::new("all", Some("thr_task_1"));
    let narrow = Connection::new("results", Some("thr_task_1"));
    let all = structured(subscribe(&router, &broad.context, "all", "ses_overlap", &[]).await);
    let events = JsonValue::Array(vec![JsonValue::String("session.completed".into())]);
    let results = structured(
        subscribe(
            &router,
            &narrow.context,
            "results",
            "ses_overlap",
            &[("events", events)],
        )
        .await,
    );
    assert_ne!(
        text(get(&all, "subscriptionID")).unwrap(),
        text(get(&results, "subscriptionID")).unwrap()
    );
    verified_work(&sessions, "ses_overlap").await;
    mirrored(&broad, &["evt_verified_ses_overlap"]).await;
    mirrored(&narrow, &["evt_verified_ses_overlap"]).await;
    let wake = single_wake(&messenger).await;
    assert_eq!(wake.matches("verified complete").count(), 1, "{wake}");
    assert_eq!(wake.matches("ses_overlap").count(), 1, "{wake}");
    let entries = subscriptions(&router, &broad.context).await;
    assert_eq!(entries.len(), 2);
    assert!(
        entries.iter().any(|entry| {
            number(entry, "coalescedCount") + number(entry, "suppressedCount") > 0.0
        }),
        "duplicate wake not accounted for: {entries:?}"
    );
    router.shutdown().await;
}

#[compio::test]
async fn supervisor_batches_distinct_verified_outcomes_for_one_recipient() {
    fixture!(
        sessions,
        messenger,
        router,
        _host,
        _feed,
        "ses_alpha",
        "ses_beta"
    );
    let alpha = Connection::new("alpha", Some("thr_task_1"));
    let beta = Connection::new("beta", Some("thr_task_1"));
    for (connection, session_id) in [(&alpha, "ses_alpha"), (&beta, "ses_beta")] {
        let result = subscribe(&router, &connection.context, session_id, session_id, &[]).await;
        assert!(!is_error(&result), "{result:?}");
    }
    futures_util::future::join(
        verified_work(&sessions, "ses_alpha"),
        verified_work(&sessions, "ses_beta"),
    )
    .await;
    mirrored(&alpha, &["evt_verified_ses_alpha"]).await;
    mirrored(&beta, &["evt_verified_ses_beta"]).await;
    let wake = single_wake(&messenger).await;
    assert!(wake.contains("verified complete"), "{wake}");
    for id in ["ses_alpha", "ses_beta"] {
        assert_eq!(wake.matches(id).count(), 1, "{wake}");
    }
    let entries = subscriptions(&router, &alpha.context).await;
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .any(|entry| number(entry, "coalescedCount") > 0.0),
        "{entries:?}"
    );
    router.shutdown().await;
}

#[compio::test]
async fn ordinary_thread_route_tracks_transport_send_host_receipt_and_wake_separately() {
    fixture!(sessions, messenger, router, _host, _feed, "ses_ordinary");
    let ctx = StdioContext {
        thread_id: Some("thr_task_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    let subscribed = structured(
        subscribe(
            &router,
            &ctx,
            "req-ordinary",
            "ses_ordinary",
            &[target("current"), profile("verbose")],
        )
        .await,
    );
    assert_eq!(text(get(&subscribed, "deliveryMode")), Some("dot_thread"));
    assert_eq!(
        text(get(get(&subscribed, "receiver").unwrap(), "kind")),
        Some("dot_thread")
    );
    assert_eq!(
        text(get(get(&subscribed, "wake").unwrap(), "support")),
        Some("supported")
    );

    messenger.push_send_outcome(Duration::ZERO, admission("started"));
    messenger.push_send_outcome(Duration::ZERO, admission("steered"));
    messenger.push_send_outcome(Duration::ZERO, admission("unknown"));
    for index in 0..3 {
        complete(&sessions, &format!("evt_ordinary_{index}"), "ses_ordinary").await;
        let expected = index + 1;
        wait_for("ordered send attempt", || {
            let messenger = messenger.clone();
            async move { messenger.attempts().len() >= expected }
        })
        .await;
    }
    wait_for("transport sends recorded", || {
        let router = router.clone();
        let ctx = ctx.clone();
        async move {
            subscriptions(&router, &ctx)
                .await
                .first()
                .is_some_and(|entry| {
                    get(entry, "transportSentCount") == Some(&JsonValue::Number(3.0))
                })
        }
    })
    .await;
    let entry = subscriptions(&router, &ctx).await.remove(0);
    assert_eq!(
        number(&entry, "hostReceivedCount"),
        2.0,
        "only started and steered admissions are host receipts: {entry:?}"
    );
    assert_eq!(
        number(&entry, "recipientWakeCount"),
        1.0,
        "only a started turn is a recipient wake: {entry:?}"
    );
    assert_eq!(
        text(get(&entry, "lastError")),
        Some("delivery admission unknown")
    );
    router.shutdown().await;
}

#[compio::test]
async fn mcp_frames_are_transport_sends_only_and_never_host_receipt_or_wake() {
    fixture!(sessions, messenger, router, _host, _feed, "ses_mcp");
    let connection = Connection::new("sess-1:proc-ephemeral", Some("thr_sub_ephemeral"));

    let listed = structured(
        call(
            &router,
            "events_list",
            ObjectEncoder::new().finish(),
            &connection.context,
        )
        .await,
    );
    let capabilities = get(&listed, "deliveryCapabilities").expect("delivery capabilities");
    assert_eq!(
        text(get(get(capabilities, "mcp").unwrap(), "wake")),
        Some("unsupported")
    );
    assert_eq!(
        text(get(get(capabilities, "mcp").unwrap(), "hostReceipt")),
        Some("none")
    );
    assert_eq!(
        text(get(get(capabilities, "dot_thread").unwrap(), "wake")),
        Some("dot_admission")
    );

    let subscribed = structured(
        subscribe(
            &router,
            &connection.context,
            "req-mcp",
            "ses_mcp",
            &[target("current")],
        )
        .await,
    );
    assert_eq!(text(get(&subscribed, "deliveryMode")), Some("mcp"));
    let receiver = get(&subscribed, "receiver").expect("receiver");
    assert_eq!(text(get(receiver, "kind")), Some("mcp_connection"));
    assert_eq!(
        text(get(receiver, "connectionID")),
        Some("sess-1:proc-ephemeral")
    );
    let wake = get(&subscribed, "wake").expect("wake");
    assert_eq!(text(get(wake, "support")), Some("unsupported"));
    assert_eq!(text(get(wake, "code")), Some("wake.unsupported"));
    assert!(
        text(get(wake, "action"))
            .unwrap_or_default()
            .contains("events_wait")
    );
    assert!(
        text(get(&subscribed, "instructions"))
            .unwrap_or_default()
            .contains("transport sends"),
        "instructions must not promise a wake: {subscribed:?}"
    );

    complete(&sessions, "evt_mcp_1", "ses_mcp").await;
    wait_for("MCP frame", || {
        let frames = connection.frames.clone();
        async move { frames.lock().unwrap().len() == 1 }
    })
    .await;
    let entry = subscriptions(&router, &connection.context).await.remove(0);
    assert_eq!(number(&entry, "transportSentCount"), 1.0);
    assert_eq!(number(&entry, "hostReceivedCount"), 0.0);
    assert_eq!(number(&entry, "recipientWakeCount"), 0.0);
    assert_eq!(get(&entry, "lastHostReceivedAt"), None);
    assert_eq!(get(&entry, "lastRecipientWakeAt"), None);
    assert!(
        messenger.attempts().is_empty(),
        "no Dot thread send for an MCP route"
    );

    connection.accepting.store(false, Ordering::Release);
    complete(&sessions, "evt_mcp_2", "ses_mcp").await;
    wait_for("refused frame recorded", || {
        let router = router.clone();
        let context = connection.context.clone();
        async move {
            subscriptions(&router, &context)
                .await
                .first()
                .is_some_and(|entry| {
                    text(get(entry, "lastError")) == Some("established MCP connection closed")
                })
        }
    })
    .await;
    let entry = subscriptions(&router, &connection.context).await.remove(0);
    assert_eq!(
        number(&entry, "transportSentCount"),
        1.0,
        "a refused frame is not a transport send"
    );
    router.shutdown().await;
}

#[compio::test]
async fn require_wake_reports_an_actionable_capability_error_when_the_route_cannot_wake() {
    fixture!(_sessions, _messenger, router, _host, _feed, "ses_require");
    let connection = Connection::new("sess-1:proc-require", Some("thr_sub_ephemeral"));
    let rejected = subscribe(
        &router,
        &connection.context,
        "req-require",
        "ses_require",
        &[target("current"), ("requireWake", JsonValue::Bool(true))],
    )
    .await;
    assert!(is_error(&rejected), "{rejected:?}");
    let body = rendered(&rejected);
    assert!(body.contains("wake.unsupported"), "{body}");
    assert!(body.contains("events_wait"), "{body}");
    assert!(
        subscriptions(&router, &connection.context).await.is_empty(),
        "an unsupported wake must not leave a registration behind"
    );

    let ordinary = StdioContext {
        thread_id: Some("thr_task_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    let accepted = subscribe(
        &router,
        &ordinary,
        "req-require-ordinary",
        "ses_require",
        &[target("current"), ("requireWake", JsonValue::Bool(true))],
    )
    .await;
    assert!(!is_error(&accepted), "{accepted:?}");
    router.shutdown().await;
}

#[compio::test]
async fn receiver_must_belong_to_the_authenticated_connection_thread() {
    fixture!(_sessions, _messenger, router, _host, _feed, "ses_receiver");
    let connection = Connection::new("sess-1:proc-sub", Some("thr_sub_ephemeral"));
    for (request_id, receiver) in [
        ("req-dot", "dot"),
        ("req-root", "thr_root_1"),
        ("req-task", "thr_task_1"),
    ] {
        let rejected = subscribe(
            &router,
            &connection.context,
            request_id,
            "ses_receiver",
            &[target(receiver)],
        )
        .await;
        assert!(
            is_error(&rejected),
            "an unlisted subagent connection must not receive for {receiver}: {rejected:?}"
        );
    }
    assert!(subscriptions(&router, &connection.context).await.is_empty());

    let coordinator = StdioContext {
        thread_id: Some("thr_root_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    let delegated = structured(
        subscribe(
            &router,
            &coordinator,
            "req-delegated",
            "ses_receiver",
            &[target("thr_task_1")],
        )
        .await,
    );
    assert_eq!(
        text(get(&delegated, "resolvedThreadID")),
        Some("thr_task_1")
    );

    let task = StdioContext {
        thread_id: Some("thr_task_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    let to_root = structured(
        subscribe(
            &router,
            &task,
            "req-to-root",
            "ses_receiver",
            &[target("dot")],
        )
        .await,
    );
    assert_eq!(text(get(&to_root, "resolvedThreadID")), Some("thr_root_1"));
    router.shutdown().await;
}

#[compio::test]
async fn closed_connection_retires_its_subscription_and_resubscribe_is_idempotent() {
    fixture!(sessions, _messenger, router, _host, _feed, "ses_reconnect");
    let first = Connection::new("sess-1:proc-first", Some("thr_sub_ephemeral"));
    let subscribed = structured(
        subscribe(
            &router,
            &first.context,
            "req-first",
            "ses_reconnect",
            &[target("current")],
        )
        .await,
    );
    let again = structured(
        subscribe(
            &router,
            &first.context,
            "req-first-again",
            "ses_reconnect",
            &[target("current")],
        )
        .await,
    );
    assert_eq!(
        text(get(&again, "subscriptionID")),
        text(get(&subscribed, "subscriptionID")),
        "the same connection, scope and events share one subscription"
    );
    assert_eq!(subscriptions(&router, &first.context).await.len(), 1);

    complete(&sessions, "evt_reconnect_1", "ses_reconnect").await;
    wait_for("first frame", || {
        let frames = first.frames.clone();
        async move { frames.lock().unwrap().len() == 1 }
    })
    .await;

    first.close();
    assert!(
        subscriptions(&router, &first.context).await.is_empty(),
        "a closed connection must not leave a registered subscription"
    );

    let second = Connection::new("sess-1:proc-second", Some("thr_sub_ephemeral"));
    let resubscribed = subscribe(
        &router,
        &second.context,
        "req-first",
        "ses_reconnect",
        &[target("current")],
    )
    .await;
    assert!(
        !is_error(&resubscribed),
        "the retired request ID is reusable after reconnect: {resubscribed:?}"
    );
    let resubscribed = structured(resubscribed);
    assert_eq!(
        text(get(&resubscribed, "mcpConnectionID")),
        Some("sess-1:proc-second")
    );

    complete(&sessions, "evt_reconnect_2", "ses_reconnect").await;
    wait_for("second frame", || {
        let frames = second.frames.clone();
        async move { frames.lock().unwrap().len() == 1 }
    })
    .await;
    ycoding_core::exec::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        second.frames(),
        1,
        "one event is handled once per connection"
    );
    assert_eq!(
        first.frames(),
        1,
        "the retired connection receives nothing more"
    );
    assert_eq!(subscriptions(&router, &second.context).await.len(), 1);
    router.shutdown().await;
}

#[compio::test]
async fn connection_bound_subscription_is_private_to_its_connection() {
    fixture!(_sessions, _messenger, router, _host, _feed, "ses_private");
    let owner = Connection::new("sess-1:proc-owner", Some("thr_sub_owner"));
    let other = Connection::new("sess-1:proc-other", Some("thr_sub_other"));
    let subscribed = structured(
        subscribe(
            &router,
            &owner.context,
            "req-owner",
            "ses_private",
            &[target("current")],
        )
        .await,
    );
    let subscription_id = text(get(&subscribed, "subscriptionID")).unwrap().to_owned();

    assert!(subscriptions(&router, &other.context).await.is_empty());
    let foreign = structured(
        call(
            &router,
            "events_unsubscribe",
            ObjectEncoder::new()
                .field("requestID", "req-foreign-unsub")
                .field("subscriptionID", subscription_id.as_str())
                .finish(),
            &other.context,
        )
        .await,
    );
    assert_eq!(get(&foreign, "removed"), Some(&JsonValue::Bool(false)));
    assert_eq!(subscriptions(&router, &owner.context).await.len(), 1);

    let own = structured(
        call(
            &router,
            "events_unsubscribe",
            ObjectEncoder::new()
                .field("requestID", "req-owner-unsub")
                .field("subscriptionID", subscription_id.as_str())
                .finish(),
            &owner.context,
        )
        .await,
    );
    assert_eq!(get(&own, "removed"), Some(&JsonValue::Bool(true)));
    router.shutdown().await;
}

#[compio::test]
async fn repeated_thread_subscription_sends_each_event_once() {
    fixture!(sessions, messenger, router, _host, _feed, "ses_once");
    let ctx = StdioContext {
        thread_id: Some("thr_task_1".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    let first = structured(
        subscribe(
            &router,
            &ctx,
            "req-once-a",
            "ses_once",
            &[target("current"), profile("verbose")],
        )
        .await,
    );
    let second = structured(
        subscribe(
            &router,
            &ctx,
            "req-once-b",
            "ses_once",
            &[target("current"), profile("verbose")],
        )
        .await,
    );
    assert_eq!(
        text(get(&second, "subscriptionID")),
        text(get(&first, "subscriptionID"))
    );
    complete(&sessions, "evt_once", "ses_once").await;
    wait_for_sent(&messenger, 1).await;
    ycoding_core::exec::sleep(Duration::from_millis(60)).await;
    assert_eq!(messenger.attempts().len(), 1);
    router.shutdown().await;
}

#[compio::test]
async fn disconnected_mcp_connection_resyncs_pending_decisions_on_reconnect_without_leaking_to_closed_peer()
 {
    fixture!(sessions, _messenger, router, _host, _feed, "ses_resync");
    let open_decisions = Arc::new(Mutex::new(Vec::<PendingDecision>::new()));
    let router = {
        let open_decisions = open_decisions.clone();
        router.with_pending_reader(Arc::new(move |session_id, _, _| {
            open_decisions
                .lock()
                .unwrap()
                .iter()
                .filter(|item| session_id.is_none_or(|target| item.session_id == target))
                .cloned()
                .collect()
        }))
    };

    let first = Connection::new("sess-1:proc-resync-1", Some("thr_sub_ephemeral"));
    let initial = structured(
        subscribe(
            &router,
            &first.context,
            "req-resync",
            "ses_resync",
            &[target("current")],
        )
        .await,
    );
    assert_eq!(text(get(&initial, "deliveryMode")), Some("mcp"));
    assert_eq!(get(&initial, "pendingCount"), Some(&JsonValue::Number(0.0)));

    complete(&sessions, "evt_resync_before_drop", "ses_resync").await;
    wait_for("initial frame on first connection", || {
        let frames = first.frames.clone();
        async move { frames.lock().unwrap().len() == 1 }
    })
    .await;

    first.close();
    assert!(
        subscriptions(&router, &first.context).await.is_empty(),
        "closing the connection must immediately retire its subscription"
    );

    open_decisions.lock().unwrap().push(PendingDecision {
        kind: "permission",
        session_id: "ses_resync".into(),
        parent_session_id: None,
        request_id: "per_during_drop".into(),
        summary: "bash: git status".into(),
        follow_up_tools: vec![
            "mcp__ycoding_app__session_permission_list",
            "mcp__ycoding_app__session_permission_reply",
        ],
        is_question_form: false,
    });
    complete(&sessions, "evt_resync_during_drop", "ses_resync").await;
    ycoding_core::exec::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        first.frames(),
        1,
        "events fired while disconnected must never deliver to the closed connection"
    );

    let second = Connection::new("sess-1:proc-resync-2", Some("thr_sub_ephemeral"));
    let resynced = structured(
        subscribe(
            &router,
            &second.context,
            "req-resync",
            "ses_resync",
            &[target("current")],
        )
        .await,
    );
    assert_eq!(text(get(&resynced, "deliveryMode")), Some("mcp"));
    assert_eq!(
        text(get(&resynced, "mcpConnectionID")),
        Some("sess-1:proc-resync-2")
    );
    assert_eq!(
        text(get(get(&resynced, "wake").unwrap(), "support")),
        Some("unsupported")
    );
    assert_eq!(
        get(&resynced, "pendingCount"),
        Some(&JsonValue::Number(1.0)),
        "reconnecting must surface decisions opened during disconnect: {resynced:?}"
    );
    let pending = match get(&resynced, "pending") {
        Some(JsonValue::Array(items)) => items,
        other => panic!("missing pending array: {other:?}"),
    };
    assert_eq!(text(get(&pending[0], "requestID")), Some("per_during_drop"));
    assert_eq!(text(get(&pending[0], "kind")), Some("permission"));
    assert!(
        text(get(&resynced, "nextAction"))
            .unwrap_or_default()
            .contains("events_wait"),
        "resynced MCP subscription must direct caller to resolve pending items and use events_wait"
    );
    assert_eq!(number(&resynced, "transportSentCount"), 0.0);
    assert_eq!(number(&resynced, "hostReceivedCount"), 0.0);
    assert_eq!(number(&resynced, "recipientWakeCount"), 0.0);

    complete(&sessions, "evt_resync_after_reconnect", "ses_resync").await;
    wait_for("live frame on reconnected connection", || {
        let frames = second.frames.clone();
        async move { frames.lock().unwrap().len() == 1 }
    })
    .await;
    let second_frame = second.frames.lock().unwrap()[0].clone();
    let second_event = get(
        get(get(&second_frame, "params").unwrap(), "data").unwrap(),
        "event",
    )
    .unwrap();
    assert_eq!(
        text(get(second_event, "sourceID")),
        Some("evt_resync_after_reconnect")
    );
    let entry = subscriptions(&router, &second.context).await.remove(0);
    assert_eq!(number(&entry, "transportSentCount"), 1.0);
    assert_eq!(number(&entry, "hostReceivedCount"), 0.0);
    assert_eq!(number(&entry, "recipientWakeCount"), 0.0);
    assert_eq!(first.frames(), 1);

    router.shutdown().await;
}

#[compio::test]
async fn durable_coordinator_socket_disconnect_reconnects_and_delivers_with_stable_idempotency_key()
{
    use compio_ws::tungstenite::Message as WsMessage;
    use std::sync::atomic::AtomicUsize;
    use ycoding_core::dots::access::{
        ComputerAttach, ComputerDetach, ComputerRemove, ComputerStatus, Transport, TransportStatus,
    };
    use ycoding_core::dots::conversation;

    struct NoopTransport;
    impl Transport for NoopTransport {
        fn status(&self) -> ycoding_core::dots::access::StatusFuture<'_> {
            Box::pin(async {
                Ok(TransportStatus {
                    state: "connected".into(),
                    hostname: Some("localhost".into()),
                    name: Some("test-host".into()),
                    problem: None,
                })
            })
        }
        fn computer(&self) -> ycoding_core::dots::access::ComputerFuture<'_> {
            Box::pin(async {
                Ok(ComputerStatus {
                    state: ycoding_core::dots::access::ComputerState::Attached,
                    name: Some("test-host".into()),
                    target: None,
                    problem: None,
                    readiness: None,
                    usable_for_tasks: None,
                    dot_environment: None,
                })
            })
        }
        fn attach_computer(
            &self,
            _: ComputerAttach,
        ) -> ycoding_core::dots::access::ComputerFuture<'_> {
            self.computer()
        }
        fn detach_computer(
            &self,
            _: ComputerDetach,
        ) -> ycoding_core::dots::access::ComputerFuture<'_> {
            self.computer()
        }
        fn remove_computer(
            &self,
            _: ComputerRemove,
        ) -> ycoding_core::dots::access::ComputerFuture<'_> {
            self.computer()
        }
    }

    struct ReconnectingSocket {
        generation: usize,
        incoming: async_channel::Receiver<Option<WsMessage>>,
        replies: async_channel::Sender<Option<WsMessage>>,
        connected: async_channel::Sender<()>,
        ws_requests: Arc<Mutex<Vec<(usize, String, JsonValue)>>>,
        initialized: bool,
    }

    impl conversation::Socket for ReconnectingSocket {
        fn ready(
            &mut self,
        ) -> conversation::SocketFuture<'_, Result<(), conversation::SocketError>> {
            Box::pin(async { Ok(()) })
        }

        fn start_send(&mut self, message: WsMessage) -> Result<(), conversation::SocketError> {
            let Ok(raw) = message.to_text() else {
                return Ok(());
            };
            let Ok(value) = parse_json(raw) else {
                return Ok(());
            };
            let Some(method) = text(get(&value, "method")) else {
                return Ok(());
            };
            if method == "initialized" {
                self.initialized = true;
                return Ok(());
            }
            let Some(id) = get(&value, "id").cloned() else {
                return Ok(());
            };
            let params = get(&value, "params").cloned().unwrap_or(JsonValue::Null);
            if matches!(
                method,
                "thread/resume" | "turn/start" | "turn/addUserMessage"
            ) {
                self.ws_requests.lock().unwrap().push((
                    self.generation,
                    method.to_owned(),
                    params.clone(),
                ));
            }
            let reply = match method {
                "initialize" => ObjectEncoder::new()
                    .field("id", &id)
                    .field("result", &ObjectEncoder::new().finish())
                    .finish(),
                "thread/list" => ObjectEncoder::new()
                    .field("id", &id)
                    .field(
                        "result",
                        &ObjectEncoder::new()
                            .field("data", &Vec::<JsonValue>::new())
                            .field("nextCursor", &JsonValue::Null)
                            .finish(),
                    )
                    .finish(),
                "thread/resume" => {
                    let thread_id = text(get(&params, "threadId")).unwrap_or_default();
                    ObjectEncoder::new()
                        .field("id", &id)
                        .field(
                            "result",
                            &ObjectEncoder::new()
                                .field(
                                    "thread",
                                    &ObjectEncoder::new()
                                        .field("id", thread_id)
                                        .field("threadSource", "aeon_child")
                                        .finish(),
                                )
                                .finish(),
                        )
                        .finish()
                }
                "turn/start" => ObjectEncoder::new()
                    .field("id", &id)
                    .field(
                        "result",
                        &ObjectEncoder::new()
                            .field(
                                "turn",
                                &ObjectEncoder::new()
                                    .field("id", "turn_after_reconnect")
                                    .finish(),
                            )
                            .finish(),
                    )
                    .finish(),
                _ => ObjectEncoder::new()
                    .field("id", &id)
                    .field("result", &ObjectEncoder::new().finish())
                    .finish(),
            };
            let _ = self
                .replies
                .try_send(Some(WsMessage::Text(stringify_json(&reply).into())));
            Ok(())
        }

        fn flush(
            &mut self,
        ) -> conversation::SocketFuture<'_, Result<(), conversation::SocketError>> {
            Box::pin(async { Ok(()) })
        }

        fn next(
            &mut self,
        ) -> conversation::SocketFuture<'_, Option<Result<WsMessage, conversation::SocketError>>>
        {
            if std::mem::take(&mut self.initialized) {
                let _ = self.connected.try_send(());
            }
            Box::pin(async {
                match self.incoming.recv().await {
                    Ok(Some(message)) => Some(Ok(message)),
                    _ => None,
                }
            })
        }
    }

    let production = crate::production::tests::fixture("{}", "{}");
    let client = production.client();
    let sessions = production.sessions();
    let locations = production.locations();
    let (root, _) = production.root_location(&locations);
    let feed = Feed::attach(&client);
    let host = HostFixture::new().await;
    let attachment = host
        .access
        .attach_transport(Arc::new(NoopTransport))
        .unwrap();

    let (connected_tx, connected_rx) = async_channel::unbounded::<()>();
    let ws_requests = Arc::new(Mutex::new(Vec::<(usize, String, JsonValue)>::new()));
    let generation = Arc::new(AtomicUsize::new(0));
    let drop_handles = Arc::new(Mutex::new(
        Vec::<async_channel::Sender<Option<WsMessage>>>::new(),
    ));

    let connect: conversation::Connect = {
        let connected = connected_tx.clone();
        let ws_requests = ws_requests.clone();
        let generation = generation.clone();
        let drop_handles = drop_handles.clone();
        Arc::new(move |_| {
            let gen_id = generation.fetch_add(1, Ordering::AcqRel) + 1;
            let (tx, rx) = async_channel::unbounded();
            drop_handles.lock().unwrap().push(tx.clone());
            let socket = ReconnectingSocket {
                generation: gen_id,
                incoming: rx,
                replies: tx,
                connected: connected.clone(),
                ws_requests: ws_requests.clone(),
                initialized: false,
            };
            Box::pin(async move { Ok(Box::new(socket) as Box<dyn conversation::Socket>) })
        })
    };

    let rest: conversation::RestDriver = Arc::new(|client, request| {
        Box::pin(async move {
            let (status, body) = match (request.method().as_str(), request.url().path()) {
                ("GET", "/backend-api/tbo") => (
                    200,
                    r#"{"items":[{"id":"dot_1","status":"active"}],"cursor":null}"#,
                ),
                ("GET", "/backend-api/tbo/dot_1/root-thread") => {
                    (200, r#"{"root_thread_id":"thr_root_1"}"#)
                }
                ("GET", "/backend-api/tbo/dot_1/threads") => (
                    200,
                    r#"{"items":[{"thread_id":"thr_root_1"},{"thread_id":"thr_coord_reconnect"}],"cursor":null}"#,
                ),
                ("GET", "/backend-api/tbo/dot_1/tasks") => {
                    (200, r#"{"data":[],"next_cursor":null}"#)
                }
                (method, path) => panic!("unexpected REST request {method} {path}"),
            };
            synthetic_rest_response(client, status, body).await
        })
    });

    let conversation = conversation::Service::start(
        host.host.clone(),
        &attachment,
        connect,
        rest,
        watch::channel(None).1,
    )
    .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), connected_rx.recv())
        .await
        .unwrap()
        .unwrap();

    let router = DotEventRouter::with_messenger_and_retries(
        feed.clone(),
        sessions.clone(),
        Some(Arc::new(ConversationMessenger(conversation.clone()))),
        Some(host.host.clone()),
        vec![
            Duration::from_millis(250),
            Duration::from_millis(500),
            Duration::from_millis(1_000),
            Duration::from_millis(1_500),
        ],
    );
    create_session(
        &sessions,
        &root.project_id,
        &root.location,
        "ses_ws_reconnect",
        None,
    )
    .await;

    let coord_ctx = StdioContext {
        thread_id: Some("thr_coord_reconnect".into()),
        cwd: Some("/tmp".into()),
        push: None,
    };
    let subscribed = structured(
        subscribe(
            &router,
            &coord_ctx,
            "req-coord-reconnect",
            "ses_ws_reconnect",
            &[target("current"), profile("verbose")],
        )
        .await,
    );
    assert_eq!(text(get(&subscribed, "deliveryMode")), Some("dot_thread"));

    let first_socket = drop_handles.lock().unwrap()[0].clone();
    let _ = first_socket.try_send(None);
    ycoding_core::exec::sleep(Duration::from_millis(50)).await;

    complete(&sessions, "evt_ws_during_drop", "ses_ws_reconnect").await;

    ycoding_core::exec::timeout(Duration::from_secs(5), connected_rx.recv())
        .await
        .unwrap()
        .unwrap();
    wait_for("coordinator wake delivered after WS reconnect", || {
        let router = router.clone();
        let coord_ctx = coord_ctx.clone();
        async move {
            subscriptions(&router, &coord_ctx)
                .await
                .first()
                .is_some_and(|entry| {
                    get(entry, "hostReceivedCount") == Some(&JsonValue::Number(1.0))
                })
        }
    })
    .await;

    let entry = subscriptions(&router, &coord_ctx).await.remove(0);
    assert_eq!(number(&entry, "transportSentCount"), 1.0);
    assert_eq!(number(&entry, "hostReceivedCount"), 1.0);
    assert_eq!(number(&entry, "recipientWakeCount"), 1.0);
    assert_eq!(get(&entry, "lastError"), None);

    {
        let requests = ws_requests.lock().unwrap();
        assert!(
            requests.iter().any(|(gen_id, method, params)| {
                *gen_id == 2
                    && method == "thread/resume"
                    && text(get(params, "threadId")) == Some("thr_coord_reconnect")
            }),
            "reconnect must resync thread/resume on the second socket: {requests:?}"
        );
        let turns = requests
            .iter()
            .filter(|(gen_id, method, params)| {
                *gen_id == 2
                    && method == "turn/start"
                    && text(get(params, "threadId")) == Some("thr_coord_reconnect")
            })
            .collect::<Vec<_>>();
        assert_eq!(
            turns.len(),
            1,
            "coordinator must receive the matching event exactly once on socket 2: {requests:?}"
        );
        let turn_text = get(&turns[0].2, "input")
            .and_then(|input| match input {
                JsonValue::Array(items) => items.first(),
                _ => None,
            })
            .and_then(|item| text(get(item, "text")))
            .unwrap_or_default();
        assert!(
            turn_text.contains("Test Session: completed")
                && turn_text.contains("Ref #1: session ses_ws_reconnect."),
            "delivered wake text after reconnect must be concise with session ref: {turn_text}"
        );
    }

    router.shutdown().await;
    attachment.release();
    conversation.close().await.unwrap();
}
