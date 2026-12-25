use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ycoding_core::{generation_activity, session::store, usage_dashboard, usage_view};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, parse_json, provider_request, usage_dashboard as domain,
};
use ycoding_store::{Metadata, Options, Store, native};

#[path = "autonomy_support/mod.rs"]
mod autonomy_support;
#[path = "report_support/demand.rs"]
mod demand_support;
#[path = "report_support/prepared.rs"]
mod prepared_support;
#[path = "report_support/mod.rs"]
mod report_support;

fn input(value: &str) -> domain::Input {
    domain::Input::decode(&parse_json(value).unwrap()).unwrap()
}

fn status(value: &impl DomainEncode) -> String {
    let JsonValue::Object(fields) = value.encode() else {
        panic!("object expected")
    };
    let Some(JsonValue::String(status)) = fields.get(&"status".into()) else {
        panic!("status expected")
    };
    status.to_utf8().unwrap()
}

#[test]
fn canonical_capacity_failure_is_actionable_and_ready_data_survives() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([49; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let _reports = report_support::start(client.clone());
    let views = usage_view::Service::new(store::Service::new(client.clone()), None);
    let service = usage_dashboard::Service::new(
        views.clone(),
        generation_activity::Service::new(0, 0),
        Arc::new(|| (1_800_000_000_010, 0)),
    );
    let query = input("{}");
    views.canonical_capacity_blocked(true);
    assert!(
        matches!(service.read(domain::Quota::Preparing, &query), domain::Info::Error { message, .. } if message == "YCoding storage budget is exhausted. Reclaim storage and retry Usage.".into())
    );
    views.canonical_capacity_blocked(false);
    assert!(matches!(
        service.read(domain::Quota::Preparing, &query),
        domain::Info::Preparing { .. }
    ));
    prepared_support::publish(&client, &views);
    service.read(domain::Quota::Preparing, &query);
    client.analytics().unwrap().prepare_presentations().unwrap();
    views.canonical_capacity_blocked(true);
    assert!(matches!(
        service.read(domain::Quota::Preparing, &query),
        domain::Info::Ready(_)
    ));
}

fn staged_history(client: &ycoding_store::Client) {
    use ycoding_store::{resources::UsageAnalyticsRequestTable, session::Document};

    client
        .submit(|tx| {
            for id in 0..12 {
                UsageAnalyticsRequestTable::insert(
                    tx,
                    &ycoding_store::resources::UsageAnalyticsRequest {
                        id: format!("prq_staged_{id}").into(),
                        session_id: "ses_staged".into(),
                        project_id: "prj_staged".into(),
                        directory: "/synthetic/staged".into(),
                        workspace_id: None,
                        session_updated: 1_800_000_000_000,
                        agent: "build".into(),
                        source: "step".into(),
                        model: Document::new(
                            parse_json(r#"{"providerID":"fixture","id":"staged"}"#).unwrap(),
                        )?,
                        usage_anchor: None,
                        task_path: Document::new(parse_json("[]").unwrap())?,
                        request: id + 1,
                        attempts: 2,
                        continuation: "full".into(),
                        invalidation: "first-request".into(),
                        prompt_cache_key: "stagekey".into(),
                        usage_reported: Some(1),
                        cache_read_reported: Some(1),
                        cache_write_reported: None,
                        tokens: Document::new(
                            parse_json(r#"{"input":5,"output":2,"reasoning":0,"cache":{"read":3,"write":0}}"#)
                                .unwrap(),
                        )?,
                        cost: Some(0.25),
                        timing: None,
                        time_created: 1_799_999_999_990 + id,
                        outcome: Some("completed".into()),
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    while ycoding_store::usage_cells::consume(client)
        .unwrap()
        .position
        .behind()
        > 0
    {}
}

#[test]
fn a_new_range_is_queued_once_within_the_limit_and_keeps_the_last_totals() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use ycoding_store::analytics::{CUSTOM_PRESENTATION_LIMIT, PresentationChange};

    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([50; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let _reports = report_support::start(client.clone());
    staged_history(&client);
    let views = usage_view::Service::new(store::Service::new(client.clone()), None);
    prepared_support::publish(&client, &views);
    let pricing_calls = Arc::new(AtomicUsize::new(0));
    let calls = pricing_calls.clone();
    let service = usage_dashboard::Service::new(
        usage_view::Service::new(
            store::Service::new(client.clone()),
            Some(Arc::new(move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(None)
            })),
        ),
        generation_activity::Service::new(0, 0),
        Arc::new(|| (1_800_000_000_010, 0)),
    );
    let queued = Arc::new(AtomicUsize::new(0));
    let observed = queued.clone();
    let _observation = client
        .analytics()
        .unwrap()
        .observe_presentations(move |change| {
            if matches!(change, PresentationChange::Queued) {
                observed.fetch_add(1, Ordering::SeqCst);
            }
        });
    let range = |from: u64| {
        input(&format!(
            r#"{{"breakdown":{{"group":"day","from":{from},"to":1800000000000}}}}"#
        ))
    };
    let read = |from: u64| {
        let domain::Info::Ready(ready) = service.read(domain::Quota::Preparing, &range(from))
        else {
            panic!("the last totals must stay readable")
        };
        assert_eq!(ready.summary.logical.get(), 12);
        ready.breakdown.is_some()
    };

    for _ in 0..5 {
        assert!(!read(1_799_999_999_000));
    }
    assert_eq!(queued.load(Ordering::SeqCst), 1);

    for offset in 1..(CUSTOM_PRESENTATION_LIMIT as u64 + 8) {
        assert!(!read(1_799_999_999_000 + offset));
    }
    assert_eq!(queued.load(Ordering::SeqCst), CUSTOM_PRESENTATION_LIMIT);
    assert_eq!(pricing_calls.load(Ordering::SeqCst), 0);

    client.analytics().unwrap().prepare_presentations().unwrap();
    assert!(read(1_799_999_999_000));
}

#[test]
fn first_dashboard_read_returns_at_once_and_requested_groups_become_ready_from_staged_history() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([48; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let _reports = report_support::start(client.clone());
    staged_history(&client);
    let views = usage_view::Service::new(store::Service::new(client.clone()), None);
    prepared_support::publish(&client, &views);
    let service = usage_dashboard::Service::new(
        views,
        generation_activity::Service::new(0, 0),
        Arc::new(|| (1_800_000_000_010, 0)),
    );

    for group in [
        "hour",
        "day",
        "month",
        "model",
        "provider-model",
        "session",
        "project",
        "agent",
        "prompt",
        "task",
    ] {
        let query = input(&format!(
            r#"{{"breakdown":{{"group":"{group}","from":1799999999993,"to":1800000000000,"limit":1}}}}"#,
        ));
        let started = std::time::Instant::now();
        let first = service.read(domain::Quota::Preparing, &query);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "{group}: the first read must not wait for preparation"
        );
        assert!(matches!(first, domain::Info::Ready(ready) if ready.breakdown.is_none()));
        let refresh = domain::Input {
            refresh: Some(true),
            ..query.clone()
        };
        assert!(matches!(
            service.read(domain::Quota::Preparing, &refresh),
            domain::Info::Ready(ready) if ready.breakdown.is_none() && ready.summary.logical.get() == 12
        ));
        client.analytics().unwrap().prepare_presentations().unwrap();
        let domain::Info::Ready(ready) = service.read(domain::Quota::Preparing, &query) else {
            panic!("{group}: requested staged rows did not become ready")
        };
        let report = ready.breakdown.unwrap();
        assert_eq!(report.rows.len(), 1, "{group}");
        assert_eq!(report.total.logical.get(), 7, "{group}");
        assert_eq!(report.total.physical.get(), 14, "{group}");
        let JsonValue::Object(total) = report.total.encode() else {
            panic!("report totals object expected");
        };
        let expected =
            parse_json(r#"{"input":35,"output":14,"reasoning":0,"cache":{"read":21,"write":0}}"#)
                .unwrap();
        assert_eq!(total.get(&"tokens".into()), Some(&expected), "{group}");
        assert_eq!(
            total.get(&"cost".into()),
            Some(&parse_json("1.75").unwrap()),
            "{group}"
        );
    }
}

#[test]
fn an_independent_presentation_producer_runs_while_another_waits() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([32; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let _reports = report_support::start(client.clone());
    let views = usage_view::Service::new(store::Service::new(client.clone()), None);
    prepared_support::publish(&client, &views);
    let view = views.read_prepared(&[]).unwrap().unwrap();
    let value = ycoding_store::analytics::UsagePresentation {
        summary: Some(view.summary),
        reports: vec![],
        as_of: view.as_of,
        revision: view.revision,
        price_refs: vec![],
    };
    let handle = client.analytics().unwrap();
    let (independent_started, wait_for_independent) = std::sync::mpsc::channel();
    let wait_for_independent = std::sync::Mutex::new(wait_for_independent);
    let first = value.clone();
    assert!(
        handle
            .presentation("a-held".into(), false, move || {
                wait_for_independent
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(2))
                    .map_err(|_| {
                        ycoding_store::Error::Rejected("independent Usage producer did not start")
                    })?;
                Ok(first.clone())
            })
            .unwrap()
            .is_none()
    );
    assert!(
        handle
            .presentation("b-independent".into(), false, move || {
                let _ = independent_started.send(());
                Ok(value.clone())
            })
            .unwrap()
            .is_none()
    );

    handle.prepare_presentations().unwrap();

    for key in ["a-held", "b-independent"] {
        let ready = handle
            .presentation(key.into(), false, || panic!("ready value must be reused"))
            .unwrap()
            .unwrap();
        assert!(ready.summary.is_some());
    }
}

#[compio::test]
async fn cold_dashboard_read_does_not_start_any_producer() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([31; 16], 1),
    )
    .unwrap();
    let _reports = report_support::start_with(store.client(), false);
    let pricing_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls = pricing_calls.clone();
    let service = usage_dashboard::Service::new(
        usage_view::Service::new(
            store::Service::new(store.client()),
            Some(Arc::new(move |_| {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(None)
            })),
        ),
        generation_activity::Service::new(0, 0),
        Arc::new(|| (1000, 0)),
    );
    assert!(!ycoding_store::usage_cells::ready(&store.snapshot().unwrap()).unwrap());
    for request in [
        input(r#"{"daily":{"group":"day"}}"#),
        input(r#"{"daily":{"group":"day"},"refresh":true}"#),
    ] {
        assert_eq!(
            status(&service.read(domain::Quota::Preparing, &request)),
            "preparing"
        );
    }
    service.shutdown().await.unwrap();
    assert!(!ycoding_store::usage_cells::ready(&store.snapshot().unwrap()).unwrap());
    assert_eq!(pricing_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[compio::test]
async fn reads_never_wait_on_preparation_or_quota_and_reports_equal_the_accounting_oracle() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([8; 16], 1),
    )
    .unwrap();
    let _reports = report_support::start(store.client());
    let sessions = store::Service::new(store.client());
    let views = usage_view::Service::new(sessions.clone(), None);
    let service = usage_dashboard::Service::new(
        views.clone(),
        generation_activity::Service::new(0, 0),
        Arc::new(|| (1000, 1_000_000_000)),
    );
    let request = input(r#"{"daily":{"group":"day"},"monthly":{"group":"model"}}"#);
    let before = Instant::now();
    assert_eq!(
        status(&service.read(domain::Quota::Preparing, &request)),
        "preparing"
    );
    assert!(before.elapsed() < Duration::from_millis(100));
    prepared_support::publish(&store.client(), &views);
    let refresh = domain::Input {
        refresh: Some(true),
        ..request.clone()
    };
    assert!(matches!(
        service.read(domain::Quota::Preparing, &refresh),
        domain::Info::Ready(ready) if ready.daily.is_none() && ready.monthly.is_none()
    ));
    store
        .client()
        .analytics()
        .unwrap()
        .prepare_presentations()
        .unwrap();
    let result = service.read(domain::Quota::Preparing, &request).encode();
    let JsonValue::Object(fields) = result else {
        panic!("object expected")
    };
    assert_eq!(
        fields.get(&"status".into()),
        Some(&JsonValue::String("ready".into()))
    );
    assert!(fields.get(&"breakdown".into()).is_none());
    assert!(fields.get(&"monthly".into()).is_some());
    let daily =
        provider_request::ReportInput::decode(&parse_json(r#"{"group":"day"}"#).unwrap()).unwrap();
    assert_eq!(
        fields.get(&"daily".into()),
        Some(
            &{
                demand_support::prepare(&store.client(), None, std::slice::from_ref(&daily))
                    .unwrap();
                sessions.usage_report_all(&daily)
            }
            .unwrap()
            .encode()
        )
    );
    let JsonValue::Object(quota) = fields.get(&"quota".into()).unwrap() else {
        panic!("quota expected")
    };
    assert_eq!(
        quota.get(&"status".into()),
        Some(&JsonValue::String("preparing".into()))
    );
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn refresh_does_not_repair_failed_publication_or_retire_prepared_results() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([9; 16], 1),
    )
    .unwrap();
    let _reports = report_support::start(store.client());
    let views = usage_view::Service::new(store::Service::new(store.client()), None);
    let service = usage_dashboard::Service::new(
        views.clone(),
        generation_activity::Service::new(0, 0),
        Arc::new(|| (1000, 0)),
    );
    let request = input(r#"{"daily":{"group":"day"}}"#);
    assert_eq!(
        status(&service.read(domain::Quota::Preparing, &request)),
        "preparing"
    );
    store.client().analytics().unwrap().fail_usage().unwrap();
    let refresh = input(r#"{"daily":{"group":"day"},"refresh":true}"#);
    for query in [&request, &refresh] {
        assert_eq!(
            status(&service.read(domain::Quota::Preparing, query)),
            "error"
        );
    }
    prepared_support::publish(&store.client(), &views);
    let read = service.read(domain::Quota::Preparing, &request);
    assert!(matches!(read, domain::Info::Ready(ready) if ready.daily.is_none()));
    assert_eq!(
        service.read(domain::Quota::Preparing, &refresh).encode(),
        service.read(domain::Quota::Preparing, &request).encode()
    );
    store
        .client()
        .analytics()
        .unwrap()
        .prepare_presentations()
        .unwrap();
    let before = service.read(domain::Quota::Preparing, &request);
    assert!(matches!(&before, domain::Info::Ready(ready) if ready.daily.is_some()));
    assert_eq!(
        service.read(domain::Quota::Preparing, &refresh).encode(),
        before.encode()
    );
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn warm_dashboard_reads_have_a_representative_bounded_cost() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([10; 16], 1),
    )
    .unwrap();
    let _reports = report_support::start(store.client());
    let views = usage_view::Service::new(store::Service::new(store.client()), None);
    prepared_support::publish(&store.client(), &views);
    let service = usage_dashboard::Service::new(
        views,
        generation_activity::Service::new(0, 0),
        Arc::new(|| (1000, 0)),
    );
    let request = input(
        r#"{"daily":{"group":"day"},"monthly":{"group":"model"},"breakdown":{"group":"provider-profile-model","limit":25}}"#,
    );
    service.read(
        domain::Quota::Preparing,
        &domain::Input {
            refresh: Some(true),
            ..request.clone()
        },
    );
    store
        .client()
        .analytics()
        .unwrap()
        .prepare_presentations()
        .unwrap();
    let read = service.read(domain::Quota::Preparing, &request);
    assert!(matches!(
        read,
        domain::Info::Ready(ready)
            if ready.daily.is_some() && ready.monthly.is_some() && ready.breakdown.is_some()
    ));
    let start = Instant::now();
    for _ in 0..1000 {
        assert_eq!(
            status(&service.read(domain::Quota::Preparing, &request)),
            "ready"
        );
    }
    assert!(start.elapsed() < Duration::from_secs(2));
    service.shutdown().await.unwrap();
}

#[compio::test]
async fn provider_limits_accompany_preparing_and_failed_accounting() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([11; 16], 1),
    )
    .unwrap();
    let _reports = report_support::start(store.client());
    let views = usage_view::Service::new(store::Service::new(store.client()), None);
    let service = usage_dashboard::Service::new(
        views,
        generation_activity::Service::new(0, 0),
        Arc::new(|| (1000, 0)),
    );
    let carried = domain::Quota::Error {
        message: "Provider quotas are unavailable".into(),
    };
    let quota_of = |info: &domain::Info| {
        let JsonValue::Object(fields) = info.encode() else {
            panic!("object expected")
        };
        fields.get(&"quota".into()).cloned()
    };
    let request = input(r#"{"daily":{"group":"day"}}"#);
    let preparing = service.read(carried.clone(), &request);
    assert_eq!(status(&preparing), "preparing");
    assert_eq!(quota_of(&preparing), Some(carried.encode()));
    store.client().analytics().unwrap().fail_usage().unwrap();
    let failed = service.read(carried.clone(), &request);
    assert_eq!(status(&failed), "error");
    assert_eq!(quota_of(&failed), Some(carried.encode()));
    service.shutdown().await.unwrap();
}

#[test]
fn publication_racing_commits_retries_later_instead_of_failing() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use ycoding_store::{
        resources::{Kv, KvTable, UsageAnalyticsRequest, UsageAnalyticsRequestTable},
        session::Document,
    };

    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([50; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let _reports = report_support::start(client.clone());
    let views = usage_view::Service::new(store::Service::new(client.clone()), None);
    prepared_support::publish(&client, &views);
    let stop = Arc::new(AtomicBool::new(false));
    let writer = std::thread::spawn({
        let client = client.clone();
        let stop = stop.clone();
        move || {
            for id in 0_i64.. {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                client
                    .submit(move |tx| {
                        KvTable::put(
                            tx,
                            &Kv {
                                key: "synthetic-unrelated-commit".into(),
                                value: Document::new(parse_json(&id.to_string()).unwrap())?,
                                time_created: id,
                                time_updated: id,
                            },
                        )
                    })
                    .unwrap()
                    .wait()
                    .unwrap();
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut failure = None;
    let mut id = 0;
    while failure.is_none() && Instant::now() < deadline {
        id += 1;
        client
            .submit(move |tx| {
                tx.put::<UsageAnalyticsRequestTable>(&UsageAnalyticsRequest {
                    id: format!("prq_racing_{}", id % 4).into(),
                    session_id: "ses_staged".into(),
                    project_id: "prj_staged".into(),
                    directory: "/synthetic/staged".into(),
                    workspace_id: None,
                    session_updated: 1_800_000_000_000,
                    agent: "build".into(),
                    source: "step".into(),
                    model: Document::new(
                        parse_json(r#"{"providerID":"fixture","id":"staged"}"#).unwrap(),
                    )?,
                    usage_anchor: None,
                    task_path: Document::new(parse_json("[]").unwrap())?,
                    request: 1,
                    attempts: 2,
                    continuation: "full".into(),
                    invalidation: "first-request".into(),
                    prompt_cache_key: "stagekey".into(),
                    usage_reported: Some(1),
                    cache_read_reported: Some(1),
                    cache_write_reported: None,
                    tokens: Document::new(
                        parse_json(
                            r#"{"input":5,"output":2,"reasoning":0,"cache":{"read":3,"write":0}}"#,
                        )
                        .unwrap(),
                    )?,
                    cost: Some(0.25),
                    timing: None,
                    time_created: 1_799_999_999_000 + id,
                    outcome: Some("completed".into()),
                })
            })
            .unwrap()
            .wait()
            .unwrap();
        failure = views.publish().err();
    }
    stop.store(true, Ordering::Release);
    writer.join().unwrap();
    assert!(failure.is_none(), "{failure:?}");
    prepared_support::publish(&client, &views);
}

#[test]
fn dashboard_task_rows_report_current_duration_and_owner() {
    use ycoding_schema::{session_message, tool_invocation};
    use ycoding_store::{
        project,
        resources::UsageAnalyticsRequestTable,
        session::{Document, Session, SessionTable, Task, TaskTable},
    };

    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([51; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let _reports = report_support::start(client.clone());
    let task = |session: &str, state: &str, updated: i64| Task {
        session_id: session.into(),
        parent_id: "ses_owner".into(),
        parent_assistant_message_id: Some(format!("msg_{session}").into()),
        tool_call_id: Some(format!("call_{session}").into()),
        source: Some(
            Document::from_domain(&tool_invocation::Source::Assistant(
                tool_invocation::AssistantSource {
                    message_id: session_message::Id::new(format!("msg_{session}")).unwrap(),
                    call_id: format!("call_{session}").as_str().into(),
                },
            ))
            .unwrap(),
        ),
        invocation_id: Some(format!("call_{session}").into()),
        input_id: format!("msg_input_{session}").into(),
        description: "Explore".into(),
        agent: "explore".into(),
        model: Document::new(parse_json(r#"{"providerID":"fixture","id":"staged"}"#).unwrap())
            .unwrap(),
        prompt_digest: "d".repeat(64).as_str().into(),
        background: 1,
        delivery: "steer".into(),
        state: state.into(),
        progress: None,
        progress_time: None,
        question_id: None,
        question: None,
        question_data: None,
        question_time: None,
        attempt_started: 1_700_000_000_000,
        owner_pid: None,
        owner_started: None,
        revision: 0,
        time_created: 1_700_000_000_000,
        time_updated: updated,
        usage_anchor: None,
    };
    let done = task("ses_done", "completed", 1_700_000_065_000);
    let busy = task("ses_busy", "running", 1_700_000_000_000);
    client
        .submit(move |tx| {
            project::ProjectTable::insert(
                tx,
                &project::Project {
                    id: "prj_one".into(),
                    worktree: "/project".into(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            SessionTable::insert(
                tx,
                &Session {
                    title: "Release run".into(),
                    ..autonomy_support::record("ses_owner")
                },
            )?;
            SessionTable::insert(tx, &autonomy_support::record("ses_done"))?;
            SessionTable::insert(tx, &autonomy_support::record("ses_busy"))?;
            TaskTable::put(tx, &done)?;
            TaskTable::put(tx, &busy)?;
            for (index, session) in ["ses_done", "ses_busy", "ses_gone"].into_iter().enumerate() {
                UsageAnalyticsRequestTable::insert(
                    tx,
                    &ycoding_store::resources::UsageAnalyticsRequest {
                        id: format!("prq_{session}").into(),
                        session_id: session.into(),
                        project_id: "prj_staged".into(),
                        directory: "/synthetic/staged".into(),
                        workspace_id: None,
                        session_updated: 1_700_000_000_000,
                        agent: "explore".into(),
                        source: "step".into(),
                        model: Document::new(
                            parse_json(r#"{"providerID":"fixture","id":"staged"}"#).unwrap(),
                        )?,
                        usage_anchor: None,
                        task_path: Document::new(
                            parse_json(&format!(r#"["{session}"]"#)).unwrap(),
                        )?,
                        request: index as i64 + 1,
                        attempts: 1,
                        continuation: "full".into(),
                        invalidation: "first-request".into(),
                        prompt_cache_key: "taskkey".into(),
                        usage_reported: Some(1),
                        cache_read_reported: Some(1),
                        cache_write_reported: None,
                        tokens: Document::new(
                            parse_json(r#"{"input":5,"output":2,"reasoning":0,"cache":{"read":0,"write":0}}"#)
                                .unwrap(),
                        )?,
                        cost: Some(0.25),
                        timing: None,
                        time_created: 1_700_000_000_000 + index as i64,
                        outcome: Some("completed".into()),
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    while ycoding_store::usage_cells::consume(&client)
        .unwrap()
        .position
        .behind()
        > 0
    {}
    let views = usage_view::Service::new(store::Service::new(client.clone()), None);
    prepared_support::publish(&client, &views);
    let service = usage_dashboard::Service::new(
        views,
        generation_activity::Service::new(0, 0),
        Arc::new(|| (1_800_000_000_010, 0)),
    );
    let query = input(r#"{"breakdown":{"group":"task"}}"#);
    service.read(domain::Quota::Preparing, &query);
    client.analytics().unwrap().prepare_presentations().unwrap();
    let rows = || {
        let domain::Info::Ready(ready) = service.read(domain::Quota::Preparing, &query) else {
            panic!("the prepared task rows must be readable")
        };
        let mut rows = ready
            .breakdown
            .unwrap()
            .rows
            .into_iter()
            .map(|row| {
                let Some(provider_request::ReportDimensions::Task {
                    session_id: Some(id),
                    ..
                }) = &row.dimensions
                else {
                    panic!("a task row names its Session")
                };
                (
                    id.as_lossless().to_utf8().unwrap(),
                    row.duration.as_ref().map(|duration| {
                        (
                            duration.milliseconds.get(),
                            duration.running,
                            duration.resumed,
                        )
                    }),
                    row.owner.as_ref().map(|owner| {
                        (
                            owner.session_id.as_lossless().to_utf8().unwrap(),
                            owner.title.as_ref().map(|title| title.to_utf8().unwrap()),
                        )
                    }),
                )
            })
            .collect::<Vec<_>>();
        rows.sort_by(|left, right| left.0.cmp(&right.0));
        rows
    };
    let owner = Some(("ses_owner".to_owned(), Some("Release run".to_owned())));
    let first = rows();
    assert_eq!(first.len(), 3);
    assert_eq!(first[0].0, "ses_busy");
    assert!(matches!(first[0].1, Some((elapsed, true, false)) if elapsed > 65_000));
    assert_eq!(first[0].2, owner);
    assert_eq!(
        first[1],
        ("ses_done".to_owned(), Some((65_000, false, false)), owner)
    );
    assert_eq!(first[2], ("ses_gone".to_owned(), None, None));

    let finished = task("ses_busy", "completed", 1_700_000_120_000);
    client
        .submit(move |tx| TaskTable::put(tx, &finished))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(rows()[0].1, Some((120_000, false, false)));
}
