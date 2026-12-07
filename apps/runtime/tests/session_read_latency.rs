mod remote_derived_support;
mod support;
mod connector_support {
    pub const WAIT: std::time::Duration = super::support::WAIT;
}

use prost::{Message, Name};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use support::{machine, operation, start, units};
use ycoding_client::{Client, Domain, Endpoint, Scope, from_json, to_json};
use ycoding_core::exec::timeout;
use ycoding_core::{
    ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, parse_json},
    ycoding_store::session::{NewEvent, append},
};
use ycoding_protocol::{decode_strict, v5};
use ycoding_runtime::{
    Environment, Settled,
    connector::{Credential, Enrolled, Peer},
    standard,
};

struct CountingAllocator;
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static DEALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(ptr, layout, new_size) };
        if !next.is_null() {
            DEALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        next
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn alloc_snapshot() -> (u64, u64, u64) {
    let alloc = ALLOC_BYTES.load(Ordering::Relaxed);
    let dealloc = DEALLOC_BYTES.load(Ordering::Relaxed);
    let count = ALLOC_COUNT.load(Ordering::Relaxed);
    (alloc, alloc.saturating_sub(dealloc), count)
}

const BURST: usize = 48;

fn domain_json(body: &str) -> Domain {
    from_json(parse_json(body).unwrap())
}

fn json_text(value: &JsonValue, path: &[&str]) -> Option<String> {
    let mut current = value;
    for key in path {
        let JsonValue::Object(map) = current else {
            return None;
        };
        current = map.get(&(*key).into())?;
    }
    let JsonValue::String(text) = current else {
        return None;
    };
    text.to_utf8().ok()
}

fn json_string_list(value: &JsonValue, path: &[&str]) -> Vec<String> {
    let mut current = value;
    for key in path {
        let JsonValue::Object(map) = current else {
            return Vec::new();
        };
        let Some(next) = map.get(&(*key).into()) else {
            return Vec::new();
        };
        current = next;
    }
    let JsonValue::Array(items) = current else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item {
            JsonValue::String(text) => text.to_utf8().ok(),
            _ => None,
        })
        .collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

async fn append_execution_event(session_id: &str, event_id: &str, event_type: &str) {
    let sid = session_id.to_owned();
    let eid = event_id.to_owned();
    let kind = event_type.to_owned();
    remote_derived_support::world()
        .store
        .submit(move |tx| {
            append(
                tx,
                &NewEvent {
                    id: eid.into(),
                    aggregate_id: sid.clone().into(),
                    created: now_ms(),
                    type_: kind.into(),
                    data: ObjectEncoder::new()
                        .field("sessionID", &LosslessString::from(sid.as_str()))
                        .finish(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

async fn invoke_remote<Q: Message, R: Message + Name + Default>(
    environment: &Arc<Environment>,
    name: &str,
    scope: v5::Scope,
    request: Q,
) -> R {
    let peer = Peer::authenticate(
        &Enrolled::new("https://relay.invalid", "device-latency".into()).unwrap(),
        &Credential::new(
            "latency-test".into(),
            now_ms() + 60_000,
            "https://relay.invalid".into(),
            "device-latency".into(),
        ),
        now_ms(),
    )
    .unwrap();
    let Some(Settled::Result(result)) = standard()
        .unwrap()
        .invoke_remote(
            environment.clone(),
            "latency-remote".into(),
            &peer,
            v5::Request {
                request_id: "latency-remote-req".into(),
                operation_id: operation(name).operation_id,
                scope,
                payload: request.encode_to_vec(),
            },
        )
        .await
    else {
        panic!("missing typed remote settlement for {name}");
    };
    let Some(v5::result::Outcome::Success(payload)) = result.outcome else {
        panic!("remote {name} was rejected: {:?}", result.outcome);
    };
    assert_eq!(payload.type_name, R::full_name());
    decode_strict(&payload.payload).unwrap()
}

#[compio::test]
async fn a_burst_beyond_the_pending_request_budget_queues_instead_of_failing() {
    timeout(Duration::from_secs(60), async {
        let fixture = remote_derived_support::Fixture::new().await;
        let server = start(
            fixture.environment(true).services.clone(),
            standard().unwrap(),
        )
        .await;
        let origin = format!("http://{}", server.address());
        let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
            .await
            .unwrap();
        let calls = (0..BURST)
            .map(|_| {
                let client = client.clone();
                ycoding_core::exec::spawn(async move {
                    client
                        .call("health.get", Scope::Machine, domain_json("{}"))
                        .await
                })
            })
            .collect::<Vec<_>>();
        let mut failed = Vec::new();
        for call in calls {
            if let Err(error) = call.await.unwrap() {
                failed.push(error.to_string());
            }
        }
        assert!(
            failed.is_empty(),
            "{} of {BURST} calls failed: {:?}",
            failed.len(),
            failed.first()
        );
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        fixture.close().await;
    })
    .await
    .unwrap();
}

#[compio::test]
async fn local_startup_and_session_switch_reads_resolve_under_concurrent_burst_and_keep_identity() {
    timeout(Duration::from_secs(60), async {
        let fixture = remote_derived_support::Fixture::new().await;
        let alpha = fixture.root.clone();
        let beta = fixture.other.clone();
        let directory = fixture.directory.clone();
        let server = start(
            fixture.environment(true).services.clone(),
            standard().unwrap(),
        )
        .await;
        let origin = format!("http://{}", server.address());
        let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
            .await
            .unwrap();

        let startup_bg = (0..40)
            .map(|index| {
                let client = client.clone();
                ycoding_core::exec::spawn(async move {
                    match index % 4 {
                        0 => {
                            client
                                .call("health.get", Scope::Machine, domain_json("{}"))
                                .await
                        }
                        1 => {
                            client
                                .call("session.active", Scope::Machine, domain_json("{}"))
                                .await
                        }
                        2 => {
                            client
                                .call(
                                    "session.outstanding",
                                    Scope::Machine,
                                    domain_json(r#"{"query":{}}"#),
                                )
                                .await
                        }
                        _ => {
                            client
                                .call("decision.list", Scope::Machine, domain_json("{}"))
                                .await
                        }
                    }
                })
            })
            .collect::<Vec<_>>();

        let (get_alpha, snap_alpha) = futures_util::join!(
            client.call(
                "session.get",
                Scope::Session(alpha.clone()),
                domain_json(&format!(r#"{{"params":{{"sessionID":"{alpha}"}}}}"#)),
            ),
            client.call(
                "session.snapshot",
                Scope::Session(alpha.clone()),
                domain_json(&format!(
                    r#"{{"params":{{"sessionID":"{alpha}"}},"query":{{"limit":100}}}}"#
                )),
            ),
        );
        let get_alpha = to_json(get_alpha.unwrap()).unwrap();
        let snap_alpha = to_json(snap_alpha.unwrap()).unwrap();
        assert_eq!(
            json_text(&get_alpha, &["data", "id"]).as_deref(),
            Some(alpha.as_str())
        );
        assert_eq!(
            json_text(&get_alpha, &["data", "location", "directory"]).as_deref(),
            Some(directory.as_str())
        );
        assert_eq!(
            json_text(&snap_alpha, &["data", "session", "id"]).as_deref(),
            Some(alpha.as_str())
        );
        assert_eq!(
            json_text(&snap_alpha, &["data", "watermark", "aggregateID"]).as_deref(),
            Some(alpha.as_str())
        );
        for task in startup_bg {
            task.await.unwrap().unwrap();
        }

        let switch_bg = (0..40)
            .map(|_| {
                let client = client.clone();
                ycoding_core::exec::spawn(async move {
                    client
                        .call(
                            "session.list",
                            Scope::Machine,
                            domain_json(r#"{"query":{"limit":50}}"#),
                        )
                        .await
                })
            })
            .collect::<Vec<_>>();

        let (get_beta, snap_beta) = futures_util::join!(
            client.call(
                "session.get",
                Scope::Session(beta.clone()),
                domain_json(&format!(r#"{{"params":{{"sessionID":"{beta}"}}}}"#)),
            ),
            client.call(
                "session.snapshot",
                Scope::Session(beta.clone()),
                domain_json(&format!(
                    r#"{{"params":{{"sessionID":"{beta}"}},"query":{{"limit":100}}}}"#
                )),
            ),
        );
        let get_beta = to_json(get_beta.unwrap()).unwrap();
        let snap_beta = to_json(snap_beta.unwrap()).unwrap();
        assert_eq!(
            json_text(&get_beta, &["data", "id"]).as_deref(),
            Some(beta.as_str())
        );
        assert_eq!(
            json_text(&get_beta, &["data", "location", "directory"]).as_deref(),
            Some(directory.as_str())
        );
        assert_eq!(
            json_text(&snap_beta, &["data", "session", "id"]).as_deref(),
            Some(beta.as_str())
        );
        assert_eq!(
            json_text(&snap_beta, &["data", "watermark", "aggregateID"]).as_deref(),
            Some(beta.as_str())
        );
        for task in switch_bg {
            task.await.unwrap().unwrap();
        }

        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        fixture.close().await;
    })
    .await
    .unwrap();
}

#[compio::test]
async fn local_and_remote_report_authoritative_running_promptly_over_index_and_status_reads() {
    timeout(Duration::from_secs(60), async {
        let fixture = remote_derived_support::Fixture::new().await;
        let environment = fixture.environment(true);
        let server = start(environment.services.clone(), standard().unwrap()).await;
        let origin = format!("http://{}", server.address());
        let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
            .await
            .unwrap();
        assert!(client.supports_tracks());
        let mut index = client.subscribe_index().await.unwrap();

        let running_id = fixture.root.clone();
        remote_derived_support::activate(&running_id).await;
        append_execution_event(
            &running_id,
            "evt_latency_run_start",
            "session.execution.started.1",
        )
        .await;

        let mut saw_running_notice = false;
        timeout(Duration::from_secs(5), async {
            while let Some(event) = index.next().await.unwrap() {
                let value = to_json(event).unwrap();
                if json_text(&value, &["kind"]).as_deref() == Some("INDEX_NOTICE_SESSION_STATE")
                    && json_text(&value, &["session_id"]).as_deref() == Some(running_id.as_str())
                    && json_text(&value, &["state"]).as_deref()
                        == Some("INDEX_SESSION_STATE_RUNNING")
                {
                    assert_eq!(
                        json_text(&value, &["root_session_id"]).as_deref(),
                        Some(running_id.as_str())
                    );
                    saw_running_notice = true;
                    break;
                }
            }
        })
        .await
        .expect("local index track must deliver Running notice promptly");
        assert!(saw_running_notice);

        let local_outstanding = to_json(
            client
                .call(
                    "session.outstanding",
                    Scope::Machine,
                    domain_json(r#"{"query":{}}"#),
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(
            json_string_list(&local_outstanding, &["running"])
                .iter()
                .any(|id| id == &running_id),
            "local session.outstanding must report running session: {local_outstanding:?}"
        );

        let remote_status: v5::SessionStatusResult = invoke_remote(
            &environment,
            "session.status",
            machine(),
            v5::SessionStatusRequest {},
        )
        .await;
        assert!(
            remote_status
                .running
                .items
                .iter()
                .map(units)
                .any(|id| id == running_id),
            "remote session.status must report running session"
        );

        let remote_list: v5::SessionListResult = invoke_remote(
            &environment,
            "session.list",
            machine(),
            v5::SessionListRequest {
                query: v5::SessionsQuery {
                    limit: Some(50),
                    order: Some(v5::SessionsQueryOrder::SessionsqueryOrderActive as i32),
                    parent_id: Some(v5::SessionsQueryParentId {
                        kind: Some(v5::sessions_query_parent_id::Kind::Clear(v5::Empty {})),
                    }),
                    ..Default::default()
                },
            },
        )
        .await;
        assert!(
            remote_list
                .data
                .status
                .as_ref()
                .is_some_and(|status| status.running.iter().any(|id| id == &running_id)),
            "remote session.list(order=active) must mark running session"
        );

        remote_derived_support::stop(&running_id).await;
        append_execution_event(
            &running_id,
            "evt_latency_run_stop",
            "session.execution.interrupted.1",
        )
        .await;

        let mut saw_idle_notice = false;
        timeout(Duration::from_secs(5), async {
            while let Some(event) = index.next().await.unwrap() {
                let value = to_json(event).unwrap();
                if json_text(&value, &["kind"]).as_deref() == Some("INDEX_NOTICE_SESSION_STATE")
                    && json_text(&value, &["session_id"]).as_deref() == Some(running_id.as_str())
                    && json_text(&value, &["state"]).as_deref() == Some("INDEX_SESSION_STATE_IDLE")
                {
                    saw_idle_notice = true;
                    break;
                }
            }
        })
        .await
        .expect("local index track must deliver Idle notice promptly after settlement");
        assert!(saw_idle_notice);

        let local_after = to_json(
            client
                .call(
                    "session.outstanding",
                    Scope::Machine,
                    domain_json(r#"{"query":{}}"#),
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(
            !json_string_list(&local_after, &["running"])
                .iter()
                .any(|id| id == &running_id)
        );

        let remote_after: v5::SessionStatusResult = invoke_remote(
            &environment,
            "session.status",
            machine(),
            v5::SessionStatusRequest {},
        )
        .await;
        assert!(
            !remote_after
                .running
                .items
                .iter()
                .map(units)
                .any(|id| id == running_id)
        );

        drop(index);
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        fixture.close().await;
    })
    .await
    .unwrap();
}

#[compio::test]
async fn local_client_reconnect_recovery_reestablishes_session_snapshot_and_index_without_stale_running()
 {
    timeout(Duration::from_secs(60), async {
        let fixture = remote_derived_support::Fixture::new().await;
        let session_id = fixture.root.clone();
        let server = start(
            fixture.environment(true).services.clone(),
            standard().unwrap(),
        )
        .await;
        let origin = format!("http://{}", server.address());
        let endpoint = || Endpoint::explicit(&origin, None).unwrap();

        let first = Client::connect(endpoint()).await.unwrap();
        let mut index = first.subscribe_index().await.unwrap();
        let _live = first.subscribe_session(&session_id).await.unwrap();
        let initial_snap = to_json(
            first
                .call(
                    "session.snapshot",
                    Scope::Session(session_id.clone()),
                    domain_json(&format!(
                        r#"{{"params":{{"sessionID":"{session_id}"}},"query":{{"limit":100}}}}"#
                    )),
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            json_text(&initial_snap, &["data", "session", "id"]).as_deref(),
            Some(session_id.as_str())
        );

        remote_derived_support::activate(&session_id).await;
        append_execution_event(
            &session_id,
            "evt_latency_rec_start",
            "session.execution.started.1",
        )
        .await;
        timeout(Duration::from_secs(5), async {
            while let Some(event) = index.next().await.unwrap() {
                let value = to_json(event).unwrap();
                if json_text(&value, &["kind"]).as_deref() == Some("INDEX_NOTICE_SESSION_STATE")
                    && json_text(&value, &["session_id"]).as_deref() == Some(session_id.as_str())
                    && json_text(&value, &["state"]).as_deref()
                        == Some("INDEX_SESSION_STATE_RUNNING")
                {
                    break;
                }
            }
        })
        .await
        .expect("initial connection must observe Running");

        drop(index);
        drop(_live);
        first.close("simulated disconnect").await.unwrap();

        remote_derived_support::stop(&session_id).await;
        append_execution_event(
            &session_id,
            "evt_latency_rec_stop",
            "session.execution.interrupted.1",
        )
        .await;

        let recovered = Client::connect(endpoint()).await.unwrap();
        let _reconnected_index = recovered.subscribe_index().await.unwrap();
        let _reconnected_live = recovered.subscribe_session(&session_id).await.unwrap();
        let (get_after, snap_after, active_after, outstanding_after) = futures_util::join!(
            recovered.call(
                "session.get",
                Scope::Session(session_id.clone()),
                domain_json(&format!(r#"{{"params":{{"sessionID":"{session_id}"}}}}"#)),
            ),
            recovered.call(
                "session.snapshot",
                Scope::Session(session_id.clone()),
                domain_json(&format!(
                    r#"{{"params":{{"sessionID":"{session_id}"}},"query":{{"limit":100}}}}"#
                )),
            ),
            recovered.call("session.active", Scope::Machine, domain_json("{}")),
            recovered.call(
                "session.outstanding",
                Scope::Machine,
                domain_json(r#"{"query":{}}"#),
            ),
        );
        let get_after = to_json(get_after.unwrap()).unwrap();
        let snap_after = to_json(snap_after.unwrap()).unwrap();
        let active_after = to_json(active_after.unwrap()).unwrap();
        let outstanding_after = to_json(outstanding_after.unwrap()).unwrap();

        assert_eq!(
            json_text(&get_after, &["data", "id"]).as_deref(),
            Some(session_id.as_str())
        );
        assert_eq!(
            json_text(&snap_after, &["data", "session", "id"]).as_deref(),
            Some(session_id.as_str())
        );
        assert_eq!(
            json_text(&snap_after, &["data", "watermark", "aggregateID"]).as_deref(),
            Some(session_id.as_str())
        );
        let JsonValue::Object(active_root) = &active_after else {
            panic!("expected session.active object: {active_after:?}");
        };
        let Some(JsonValue::Object(active_map)) = active_root.get(&"data".into()) else {
            panic!("expected session.active data map: {active_after:?}");
        };
        assert!(
            active_map.get(&session_id.as_str().into()).is_none(),
            "reconnected session.active must not show stale Running"
        );
        assert!(
            !json_string_list(&outstanding_after, &["running"])
                .iter()
                .any(|id| id == &session_id),
            "reconnected session.outstanding must not show stale Running"
        );

        drop(_reconnected_index);
        drop(_reconnected_live);
        recovered.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        fixture.close().await;
    })
    .await
    .unwrap();
}

fn summarize_us(label: &str, mut samples: Vec<u128>) {
    if samples.is_empty() {
        println!("bench_us metric={label} count=0");
        return;
    }
    samples.sort_unstable();
    let p = |pct: usize| samples[(samples.len() * pct).div_ceil(100) - 1];
    println!(
        "bench_us metric={label} count={} p50={} p95={} p99={} max={}",
        samples.len(),
        p(50),
        p(95),
        p(99),
        samples[samples.len() - 1]
    );
}

fn summarize_us_alloc(label: &str, mut samples: Vec<u128>, alloc_bytes: u64, alloc_count: u64) {
    if samples.is_empty() {
        println!("bench_us metric={label} count=0");
        return;
    }
    let n = samples.len() as u64;
    samples.sort_unstable();
    let p = |pct: usize| samples[(samples.len() * pct).div_ceil(100) - 1];
    println!(
        "bench_us metric={label} count={} p50={} p95={} p99={} max={} alloc_bytes_per_op={} allocs_per_op={}",
        samples.len(),
        p(50),
        p(95),
        p(99),
        samples[samples.len() - 1],
        alloc_bytes / n,
        alloc_count / n,
    );
}

#[compio::test]
async fn storage_bounded_growth_snapshot_retention_and_reclamation() {
    use ycoding_core::ycoding_store::{
        KeyPart, Metadata, Options, Store, native,
        project::{Project, ProjectTable},
        session::{Session, SessionTable},
        tuple_key,
    };

    let dir = std::env::temp_dir().join(format!(
        "ycoding-storage-bound-{}-{}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("core.redb");
    let store = Store::initialize(
        &db_path,
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([42; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let sessions = ycoding_core::session::store::Service::new(client.clone());

    client
        .submit(|tx| {
            tx.put::<ProjectTable>(&Project {
                id: "proj_bound".into(),
                worktree: "/tmp/bound".into(),
                vcs: None,
                name: Some("bound".into()),
                icon_url: None,
                icon_url_override: None,
                icon_color: None,
                commands: None,
                sandboxes: Vec::new(),
                time_created: 1,
                time_updated: 1,
                time_initialized: None,
            })?;
            for idx in 0..20_i64 {
                tx.put::<SessionTable>(&Session {
                    id: format!("ses_bound_{idx:02}").into(),
                    project_id: "proj_bound".into(),
                    workspace_id: None,
                    parent_id: None,
                    fork_session_id: None,
                    fork_message_id: None,
                    fork_seq: None,
                    directory: "/tmp/bound".into(),
                    path: None,
                    title: format!("Initial title {idx}").into(),
                    cost: 0.0,
                    tokens_input: 0,
                    tokens_output: 0,
                    tokens_reasoning: 0,
                    tokens_cache_read: 0,
                    tokens_cache_write: 0,
                    revert: None,
                    permission: None,
                    autonomy: None,
                    autonomy_revision: 0,
                    orchestration_revision: 0,
                    agent: Some("build".into()),
                    model: None,
                    profile_binding: None,
                    daybreak: None,
                    time_created: 100 + idx,
                    time_updated: 100 + idx,
                    time_archived: None,
                    time_active: Some(100 + idx),
                    time_pinned: None,
                    time_suspended: None,
                    usage_pruned_through: None,
                    origin: None,
                    scope: "bound".into(),
                })?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();

    let baseline = client.storage_metrics().unwrap();
    assert_eq!(client.active_snapshots(), 0);
    assert!(baseline.physical_bytes > 0);
    assert!(baseline.logical_live_bytes > 0);

    let rounds = 200_i64;
    for round in 0..rounds {
        let idx = round % 20;
        let id: LosslessString = format!("ses_bound_{idx:02}").into();
        let title: LosslessString = format!("Updated title {idx} round {round}").into();
        let ts = 1_000 + round;
        client
            .submit(move |tx| {
                let mut row = tx
                    .get::<SessionTable>(&tuple_key(&[KeyPart::String(&id)]))?
                    .unwrap();
                row.title = title;
                row.time_updated = ts;
                row.time_active = Some(ts);
                tx.put::<SessionTable>(&row)
            })
            .unwrap()
            .await
            .unwrap();
        let listed = sessions
            .list(&ycoding_core::session::list::Query {
                limit: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(listed.len(), 5);
    }

    assert_eq!(
        client.active_snapshots(),
        0,
        "reads must not leak long-lived snapshots"
    );
    let after_churn = client.storage_metrics().unwrap();
    let held_snap = client.snapshot().unwrap();
    assert_eq!(client.active_snapshots(), 1);
    assert!(
        !client.reclaim_compacted().unwrap().await.unwrap(),
        "reclaim_compacted must report false when an active snapshot prevents compaction"
    );
    drop(held_snap);
    assert_eq!(client.active_snapshots(), 0);

    let _ = client.reclaim_compacted().unwrap().await.unwrap();
    let after_reclaim_1 = client.storage_metrics().unwrap();

    for round in rounds..(rounds * 2) {
        let idx = round % 20;
        let id: LosslessString = format!("ses_bound_{idx:02}").into();
        let title: LosslessString = format!("Updated title {idx} round {round}").into();
        let ts = 1_000 + round;
        client
            .submit(move |tx| {
                let mut row = tx
                    .get::<SessionTable>(&tuple_key(&[KeyPart::String(&id)]))?
                    .unwrap();
                row.title = title;
                row.time_updated = ts;
                row.time_active = Some(ts);
                tx.put::<SessionTable>(&row)
            })
            .unwrap()
            .await
            .unwrap();
    }
    let _ = client.reclaim_compacted().unwrap().await.unwrap();
    let after_reclaim_2 = client.storage_metrics().unwrap();

    let delta_bytes = after_churn
        .physical_bytes
        .saturating_sub(baseline.physical_bytes);
    let bytes_per_mutation = delta_bytes as f64 / rounds as f64;
    let amp_ratio =
        after_reclaim_2.physical_bytes as f64 / after_reclaim_2.logical_live_bytes.max(1) as f64;
    println!(
        "storage_metrics baseline_phys={} baseline_live={} after_churn_phys={} reclaimable={} after_reclaim1_phys={} after_reclaim2_phys={} live_final={} index_bytes={} amp_ratio={:.2} bytes_per_mut={:.1} writes={}",
        baseline.physical_bytes,
        baseline.logical_live_bytes,
        after_churn.physical_bytes,
        after_churn.estimated_reclaimable_bytes,
        after_reclaim_1.physical_bytes,
        after_reclaim_2.physical_bytes,
        after_reclaim_2.logical_live_bytes,
        after_reclaim_2.index_bytes,
        amp_ratio,
        bytes_per_mutation,
        after_reclaim_2.committed_writes,
    );
    assert!(
        after_reclaim_2.physical_bytes <= after_reclaim_1.physical_bytes.saturating_mul(2),
        "repeated bounded-state mutations must stabilize after reclamation: r1={} r2={}",
        after_reclaim_1.physical_bytes,
        after_reclaim_2.physical_bytes
    );

    store.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[compio::test]
#[ignore = "cqrs performance and storage benchmark"]
async fn cqrs_read_event_and_storage_benchmark() {
    use std::time::Instant;
    use ycoding_core::session::list::{Order, Query};

    let fixture = remote_derived_support::Fixture::new().await;
    let total_sessions = 250_usize;
    let mut created_ids = Vec::with_capacity(total_sessions);
    for idx in 0..total_sessions {
        let id = format!("ses_bench_{idx:04}");
        let parent = if idx >= 220 {
            Some(format!("ses_bench_{:04}", idx - 220))
        } else {
            None
        };
        remote_derived_support::create(
            &id,
            &fixture.project,
            &fixture.directory,
            parent.as_deref(),
            "build",
        )
        .await;
        created_ids.push(id);
    }
    remote_derived_support::activate(&created_ids[0]).await;
    remote_derived_support::activate(&created_ids[1]).await;
    remote_derived_support::settle_views().await;

    let env = fixture.environment(true);
    let core = env.services.core.as_ref().unwrap();
    let _ = core.sessions.index_snapshot().unwrap();

    let mut idx_lookup = Vec::with_capacity(200);
    for i in 0..200 {
        let id = ycoding_core::ycoding_schema::session::Id::new(
            created_ids[i % total_sessions].as_str(),
        )
        .unwrap();
        let t0 = Instant::now();
        let found = core.sessions.get_cached(&id).unwrap();
        assert!(found.is_some());
        idx_lookup.push(t0.elapsed().as_micros());
    }
    summarize_us("hot_index_lookup", idx_lookup);

    let mut local_list = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let page = core
            .sessions
            .list(&Query {
                order: Order::Descending,
                limit: Some(25),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.len(), 25);
        local_list.push(t0.elapsed().as_micros());
    }
    summarize_us("local_session_list_25", local_list);

    let mut remote_active = Vec::with_capacity(200);
    let (a0, _, c0) = alloc_snapshot();
    for _ in 0..200 {
        let t0 = Instant::now();
        let res: v5::SessionListResult = invoke_remote(
            &env,
            "session.list",
            machine(),
            v5::SessionListRequest {
                query: v5::SessionsQuery {
                    order: Some(v5::SessionsQueryOrder::SessionsqueryOrderActive as i32),
                    limit: Some(25),
                    ..Default::default()
                },
            },
        )
        .await;
        assert_eq!(res.data.data.items.len(), 25);
        remote_active.push(t0.elapsed().as_micros());
    }
    let (a1, _, c1) = alloc_snapshot();
    summarize_us_alloc(
        "remote_session_list_active_25",
        remote_active,
        a1.saturating_sub(a0),
        c1.saturating_sub(c0),
    );

    let mut remote_pinned = Vec::with_capacity(200);
    let (a0, _, c0) = alloc_snapshot();
    for _ in 0..200 {
        let t0 = Instant::now();
        let res: v5::SessionListResult = invoke_remote(
            &env,
            "session.list",
            machine(),
            v5::SessionListRequest {
                query: v5::SessionsQuery {
                    order: Some(v5::SessionsQueryOrder::SessionsqueryOrderPinned as i32),
                    limit: Some(25),
                    ..Default::default()
                },
            },
        )
        .await;
        assert_eq!(res.data.data.items.len(), 25);
        remote_pinned.push(t0.elapsed().as_micros());
    }
    let (a1, _, c1) = alloc_snapshot();
    summarize_us_alloc(
        "remote_session_list_pinned_25",
        remote_pinned,
        a1.saturating_sub(a0),
        c1.saturating_sub(c0),
    );

    let mut remote_status = Vec::with_capacity(200);
    let (a0, _, c0) = alloc_snapshot();
    for _ in 0..200 {
        let t0 = Instant::now();
        let _res: v5::SessionStatusResult = invoke_remote(
            &env,
            "session.status",
            machine(),
            v5::SessionStatusRequest {},
        )
        .await;
        remote_status.push(t0.elapsed().as_micros());
    }
    let (a1, _, c1) = alloc_snapshot();
    summarize_us_alloc(
        "remote_session_status",
        remote_status,
        a1.saturating_sub(a0),
        c1.saturating_sub(c0),
    );

    let pool = ycoding_core::exec::CorePool::new(4).unwrap();
    let diag = pool.diagnostics();
    println!(
        "core_pool_info cores={} driver={}",
        diag.cores, diag.driver_name
    );
    let mut dispatch_samples = Vec::with_capacity(400);
    for i in 0..400 {
        let t0 = Instant::now();
        let out = pool
            .spawn_on_core(i % 4, async move { i + 1 })
            .await
            .unwrap();
        assert_eq!(out, i + 1);
        dispatch_samples.push(t0.elapsed().as_micros());
    }
    summarize_us("core_pool_cross_core_dispatch", dispatch_samples);
    pool.shutdown();

    let server = start(env.services.clone(), standard().unwrap()).await;
    let origin = format!("http://{}", server.address());
    let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
        .await
        .unwrap();
    let mut decision_list = Vec::with_capacity(200);
    let (a0, _, c0) = alloc_snapshot();
    for _ in 0..200 {
        let t0 = Instant::now();
        let _res = client
            .call("decision.list", Scope::Machine, domain_json("{}"))
            .await
            .unwrap();
        decision_list.push(t0.elapsed().as_micros());
    }
    let (a1, _, c1) = alloc_snapshot();
    summarize_us_alloc(
        "local_decision_list_e2e",
        decision_list,
        a1.saturating_sub(a0),
        c1.saturating_sub(c0),
    );
    let mut index_sub = client.subscribe_index().await.unwrap();
    let mut commit_to_client = Vec::with_capacity(200);
    for i in 0..200 {
        let sid = created_ids[i % 10].clone();
        let eid = format!("evt_bench_c2c_{i}");
        let t0 = Instant::now();
        append_execution_event(&sid, &eid, "session.execution.started.1").await;
        let delivered = timeout(Duration::from_secs(5), async {
            while let Some(event) = index_sub.next().await.unwrap() {
                let value = to_json(event).unwrap();
                if json_text(&value, &["session_id"]).as_deref() == Some(sid.as_str()) {
                    return t0.elapsed().as_micros();
                }
            }
            panic!("index subscription closed");
        })
        .await
        .unwrap();
        commit_to_client.push(delivered);
    }
    summarize_us("local_commit_to_client_index", commit_to_client);
    drop(index_sub);
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
    remote_derived_support::stop(&created_ids[0]).await;
    remote_derived_support::stop(&created_ids[1]).await;
    fixture.close().await;
}

#[compio::test]
#[ignore = "cqrs inventory scale benchmark across 250, 1000, 10000 and 100000 sessions"]
async fn cqrs_scale_inventory_benchmark() {
    use std::time::Instant;
    use ycoding_core::{
        session::{
            list::{Order, Query, Scope as ListScope},
            store::Service as SessionStore,
        },
        ycoding_schema::session as session_schema,
        ycoding_store::{
            KeyPart, Metadata, Options, Store, native,
            project::{Project, ProjectTable},
            session::{Session, SessionTable},
            tuple_key,
        },
    };

    let tiers: &[usize] = &[250, 1_000, 10_000, 100_000];
    let project_count = 20_usize;

    for &tier in tiers {
        let dir = std::env::temp_dir().join(format!(
            "ycoding-cqrs-scale-{tier}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("core.redb");
        let store = Store::initialize(
            &db_path,
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([77; 16], 1),
        )
        .unwrap();
        let client = store.client();

        let seed_t0 = Instant::now();
        client
            .submit(move |tx| {
                for p in 0..project_count {
                    tx.put::<ProjectTable>(&Project {
                        id: format!("proj_{p:02}").into(),
                        worktree: format!("/tmp/scale/proj_{p:02}").into(),
                        vcs: None,
                        name: Some(format!("proj_{p:02}").into()),
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        commands: None,
                        sandboxes: Vec::new(),
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                    })?;
                }
                tx.put::<ProjectTable>(&Project {
                    id: "proj_rare".into(),
                    worktree: "/tmp/scale/proj_rare".into(),
                    vcs: None,
                    name: Some("proj_rare".into()),
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    commands: None,
                    sandboxes: Vec::new(),
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                })?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();

        let batch_size = 1_000_usize;
        let mut seeded = 0_usize;
        while seeded < tier {
            let start_idx = seeded;
            let end_idx = (seeded + batch_size).min(tier);
            client
                .submit(move |tx| {
                    for idx in start_idx..end_idx {
                        let (project_id, directory) = if idx < 50 {
                            (
                                LosslessString::from("proj_rare"),
                                LosslessString::from("/tmp/scale/proj_rare"),
                            )
                        } else {
                            let p = idx % project_count;
                            (
                                format!("proj_{p:02}").into(),
                                format!("/tmp/scale/proj_{p:02}").into(),
                            )
                        };
                        let parent_id = if idx >= 100 && idx % 10 == 9 {
                            Some(format!("ses_s_{:06}", idx % 100).into())
                        } else {
                            None
                        };
                        let ts = 10_000 + idx as i64;
                        tx.put::<SessionTable>(&Session {
                            id: format!("ses_s_{idx:06}").into(),
                            project_id,
                            workspace_id: None,
                            parent_id,
                            fork_session_id: None,
                            fork_message_id: None,
                            fork_seq: None,
                            directory,
                            path: None,
                            title: format!("Scale session {idx}").into(),
                            cost: 0.0,
                            tokens_input: 0,
                            tokens_output: 0,
                            tokens_reasoning: 0,
                            tokens_cache_read: 0,
                            tokens_cache_write: 0,
                            revert: None,
                            permission: None,
                            autonomy: None,
                            autonomy_revision: 0,
                            orchestration_revision: 0,
                            agent: Some("build".into()),
                            model: None,
                            profile_binding: None,
                            daybreak: None,
                            time_created: ts,
                            time_updated: ts,
                            time_archived: None,
                            time_active: Some(ts),
                            time_pinned: if idx < 10 { Some(ts) } else { None },
                            time_suspended: None,
                            usage_pruned_through: None,
                            origin: None,
                            scope: "bound".into(),
                        })?;
                    }
                    Ok(())
                })
                .unwrap()
                .await
                .unwrap();
            seeded = end_idx;
        }
        let seed_ms = seed_t0.elapsed().as_millis();

        let (ha0, live0, hc0) = alloc_snapshot();
        let h_t0 = Instant::now();
        let sessions = SessionStore::new(client.clone());
        let initial_snap = sessions.index_snapshot().unwrap();
        let hydrate_us = h_t0.elapsed().as_micros();
        let (ha1, live1, hc1) = alloc_snapshot();
        assert_eq!(initial_snap.len(), tier);
        drop(initial_snap);
        println!(
            "scale_tier={tier} seed_ms={seed_ms} hydrate_us={hydrate_us} hydrate_alloc_bytes={} hydrate_allocs={} retained_live_bytes={}",
            ha1.saturating_sub(ha0),
            hc1.saturating_sub(hc0),
            live1.saturating_sub(live0),
        );

        let read_iters = 300_usize;

        let mut lookup_samples = Vec::with_capacity(read_iters);
        let (a0, _, c0) = alloc_snapshot();
        for i in 0..read_iters {
            let sid = session_schema::Id::new(format!("ses_s_{:06}", (i * 997) % tier)).unwrap();
            let t0 = Instant::now();
            let found = sessions.get_cached(&sid).unwrap();
            assert!(found.is_some());
            lookup_samples.push(t0.elapsed().as_micros());
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_hot_lookup"),
            lookup_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );

        let mut list_samples = Vec::with_capacity(read_iters);
        let (a0, _, c0) = alloc_snapshot();
        for _ in 0..read_iters {
            let t0 = Instant::now();
            let page = sessions
                .list(&Query {
                    order: Order::Descending,
                    limit: Some(25),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(page.len(), 25);
            list_samples.push(t0.elapsed().as_micros());
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_list_desc_25"),
            list_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );

        let scoped_project: LosslessString = "proj_19".into();
        let mut scoped_samples = Vec::with_capacity(read_iters);
        let (a0, _, c0) = alloc_snapshot();
        for _ in 0..read_iters {
            let t0 = Instant::now();
            let page = sessions
                .list(&Query {
                    scope: ListScope::Project(scoped_project.clone()),
                    order: Order::Descending,
                    limit: Some(25),
                    ..Default::default()
                })
                .unwrap();
            assert!(!page.is_empty());
            scoped_samples.push(t0.elapsed().as_micros());
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_list_project_25"),
            scoped_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );

        let rare_project: LosslessString = "proj_rare".into();
        let mut rare_samples = Vec::with_capacity(read_iters);
        let (a0, _, c0) = alloc_snapshot();
        for _ in 0..read_iters {
            let t0 = Instant::now();
            let page = sessions
                .list(&Query {
                    scope: ListScope::Project(rare_project.clone()),
                    order: Order::Descending,
                    limit: Some(25),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(page.len(), 25);
            rare_samples.push(t0.elapsed().as_micros());
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_list_rare_project_25"),
            rare_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );

        let mut out_samples = Vec::with_capacity(read_iters);
        let (a0, _, c0) = alloc_snapshot();
        for _ in 0..read_iters {
            let t0 = Instant::now();
            let snap = sessions.index_snapshot().unwrap();
            let work = snap.outstanding_durable(true);
            let reviews = snap.open_reviews_all_unarchived();
            assert!(work.running.is_empty());
            assert!(reviews.is_empty());
            out_samples.push(t0.elapsed().as_micros());
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_outstanding_and_reviews"),
            out_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );

        let mut publish_samples = Vec::with_capacity(200);
        let (a0, _, c0) = alloc_snapshot();
        let max_pub_iters = 200_usize;
        let pub_budget = Duration::from_secs(12);
        let pub_start = Instant::now();
        for i in 0..max_pub_iters {
            if i >= 20 && pub_start.elapsed() > pub_budget {
                break;
            }
            let sid = format!("ses_s_{:06}", i % 50);
            let eid = format!("evt_scale_pub_{tier}_{i}");
            let ts = 1_000_000 + i as i64;
            let t0 = Instant::now();
            client
                .submit(move |tx| {
                    let key = tuple_key(&[KeyPart::String(&LosslessString::from(sid.as_str()))]);
                    let mut row = tx.get::<SessionTable>(&key)?.unwrap();
                    row.title = format!("Mutated {i}").into();
                    row.time_updated = ts;
                    row.time_active = Some(ts);
                    tx.put::<SessionTable>(&row)?;
                    append(
                        tx,
                        &NewEvent {
                            id: eid.into(),
                            aggregate_id: sid.clone().into(),
                            created: ts,
                            type_: "session.updated.1".into(),
                            data: ObjectEncoder::new()
                                .field("sessionID", &LosslessString::from(sid.as_str()))
                                .finish(),
                        },
                        None,
                    )?;
                    Ok(())
                })
                .unwrap()
                .await
                .unwrap();
            let _ = sessions.index_snapshot().unwrap();
            publish_samples.push(t0.elapsed().as_micros());
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_single_entity_publish"),
            publish_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );

        let mut suspend_samples = Vec::with_capacity(200);
        let (a0, _, c0) = alloc_snapshot();
        let suspend_start = Instant::now();
        for i in 0..200_usize {
            if i >= 20 && suspend_start.elapsed() > pub_budget {
                break;
            }
            let sid = format!("ses_s_{:06}", i % 50);
            let sid_check = LosslessString::from(sid.as_str());
            let ts = 1_500_000 + i as i64;
            let rev_before = sessions.index_snapshot().unwrap().revision;
            let t0 = Instant::now();
            client
                .submit(move |tx| {
                    let key = tuple_key(&[KeyPart::String(&LosslessString::from(sid.as_str()))]);
                    let mut row = tx.get::<SessionTable>(&key)?.unwrap();
                    row.time_suspended = Some(ts);
                    row.time_updated = ts;
                    tx.put::<SessionTable>(&row)?;
                    Ok(())
                })
                .unwrap()
                .await
                .unwrap();
            let snap = sessions.index_snapshot().unwrap();
            assert!(snap.revision > rev_before);
            assert_eq!(snap.get(&sid_check).unwrap().updated, ts);
            suspend_samples.push(t0.elapsed().as_micros());
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_eventless_suspend_publish"),
            suspend_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );

        let mut exec_samples = Vec::with_capacity(200);
        let (a0, _, c0) = alloc_snapshot();
        let exec_start = Instant::now();
        for i in 0..200_usize {
            if i >= 20 && exec_start.elapsed() > pub_budget {
                break;
            }
            let sid = format!("ses_s_{:06}", i % 10);
            let eid = format!("evt_scale_exec_{tier}_{i}");
            let kind = if i.is_multiple_of(2) {
                "session.execution.started.1"
            } else {
                "session.execution.interrupted.1"
            };
            let ts = 2_000_000 + i as i64;
            let t0 = Instant::now();
            client
                .submit(move |tx| {
                    append(
                        tx,
                        &NewEvent {
                            id: eid.into(),
                            aggregate_id: sid.clone().into(),
                            created: ts,
                            type_: kind.into(),
                            data: ObjectEncoder::new()
                                .field("sessionID", &LosslessString::from(sid.as_str()))
                                .finish(),
                        },
                        None,
                    )?;
                    Ok(())
                })
                .unwrap()
                .await
                .unwrap();
            let _ = sessions.index_snapshot().unwrap();
            exec_samples.push(t0.elapsed().as_micros());
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_execution_marker_publish"),
            exec_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );

        let stop = Arc::new(AtomicBool::new(false));
        let mut reader_tasks = Vec::new();
        for r in 0..4_usize {
            let stop = Arc::clone(&stop);
            let sessions = sessions.clone();
            let scoped: LosslessString = format!("proj_{:02}", r % project_count).into();
            reader_tasks.push(ycoding_core::exec::spawn(async move {
                let mut lat = Vec::new();
                let mut step = 0_usize;
                while !stop.load(Ordering::Relaxed) {
                    let t0 = Instant::now();
                    if step.is_multiple_of(2) {
                        let page = sessions
                            .list(&Query {
                                scope: ListScope::Project(scoped.clone()),
                                order: Order::Descending,
                                limit: Some(25),
                                ..Default::default()
                            })
                            .unwrap();
                        assert!(!page.is_empty());
                    } else {
                        let snap = sessions.index_snapshot().unwrap();
                        let _ = snap.outstanding_durable(false);
                    }
                    lat.push(t0.elapsed().as_micros());
                    step += 1;
                    ycoding_core::exec::yield_now().await;
                }
                lat
            }));
        }

        let mut conc_write_samples = Vec::with_capacity(100);
        let cw_start = Instant::now();
        let (_, base_live, _) = alloc_snapshot();
        let mut peak_live = base_live;
        for i in 0..100_usize {
            if i >= 15 && cw_start.elapsed() > pub_budget {
                break;
            }
            let sid = format!("ses_s_{:06}", i % 25);
            let eid = format!("evt_scale_cw_{tier}_{i}");
            let ts = 3_000_000 + i as i64;
            let t0 = Instant::now();
            client
                .submit(move |tx| {
                    let key = tuple_key(&[KeyPart::String(&LosslessString::from(sid.as_str()))]);
                    let mut row = tx.get::<SessionTable>(&key)?.unwrap();
                    row.title = format!("Conc {i}").into();
                    row.time_updated = ts;
                    row.time_active = Some(ts);
                    tx.put::<SessionTable>(&row)?;
                    append(
                        tx,
                        &NewEvent {
                            id: eid.into(),
                            aggregate_id: sid.clone().into(),
                            created: ts,
                            type_: "session.updated.1".into(),
                            data: ObjectEncoder::new()
                                .field("sessionID", &LosslessString::from(sid.as_str()))
                                .finish(),
                        },
                        None,
                    )?;
                    Ok(())
                })
                .unwrap()
                .await
                .unwrap();
            conc_write_samples.push(t0.elapsed().as_micros());
            let (_, now_live, _) = alloc_snapshot();
            peak_live = peak_live.max(now_live);
        }
        stop.store(true, Ordering::Relaxed);
        let mut conc_read_samples = Vec::new();
        for task in reader_tasks {
            conc_read_samples.extend(task.await.unwrap());
        }
        summarize_us(&format!("t{tier}_concurrent_write"), conc_write_samples);
        summarize_us(&format!("t{tier}_concurrent_read"), conc_read_samples);
        let metrics = client.storage_metrics().unwrap();
        assert_eq!(client.active_snapshots(), 0);
        println!(
            "scale_tier={tier} peak_concurrent_live_delta_bytes={} physical_bytes={} live_bytes={} active_snapshots={}",
            peak_live.saturating_sub(base_live),
            metrics.physical_bytes,
            metrics.logical_live_bytes,
            client.active_snapshots(),
        );

        drop(sessions);
        store.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[compio::test]
async fn core_pool_saturation_and_deferred_wake_benchmark() {
    use std::time::Instant;
    use ycoding_core::exec::{CORE_JOB_QUEUE_CAPACITY, CorePool, DispatchError, TaskError};

    timeout(Duration::from_secs(30), async {
        let pool = CorePool::new(1).unwrap();

        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (gate_tx, gate_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let blocker = pool.spawn_on_core(0, async move {
            let _ = entered_tx.send(());
            let _ = gate_rx.recv();
        });
        ycoding_core::exec::spawn_blocking(move || {
            entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("core 0 worker did not enter saturation gate")
        })
        .await
        .unwrap();

        let mut queued = Vec::with_capacity(CORE_JOB_QUEUE_CAPACITY);
        let mut saw_full = false;
        for idx in 0..(CORE_JOB_QUEUE_CAPACITY + 32) {
            match pool.try_spawn_on_core(0, async move { idx }) {
                Ok(handle) => queued.push(handle),
                Err(DispatchError::Full) => {
                    saw_full = true;
                    break;
                }
                Err(DispatchError::Closed) => panic!("core pool closed unexpectedly"),
            }
        }
        assert!(saw_full, "core 0 queue must saturate at bounded capacity");
        assert!(
            queued.len() >= CORE_JOB_QUEUE_CAPACITY.saturating_sub(1),
            "expected near-capacity queued jobs, got {}",
            queued.len()
        );

        let overload_t0 = Instant::now();
        let overloaded = pool.spawn_on_core(0, async { 99_usize }).await;
        let overload_detect_us = overload_t0.elapsed().as_micros();
        assert_eq!(overloaded, Err(TaskError::Overloaded));
        assert!(overloaded.unwrap_err().is_overloaded());

        let mut cancelled_handle = queued.pop().unwrap();
        cancelled_handle.abort();

        let diag_saturated = pool.diagnostics();
        assert!(
            diag_saturated.rejected_jobs >= 2,
            "expected rejected_jobs >= 2 under saturation, got {}",
            diag_saturated.rejected_jobs
        );

        let pool_for_wake = Arc::clone(&pool);
        let deferred_wake = ycoding_core::exec::spawn(async move {
            let handle = pool_for_wake
                .spawn_on_core_bounded(0, async { 42_usize })
                .await;
            handle.await.unwrap()
        });
        ycoding_core::exec::yield_now().await;

        let recover_t0 = Instant::now();
        gate_tx.send(()).unwrap();
        blocker.await.unwrap();
        assert_eq!(deferred_wake.await.unwrap(), 42);
        let recovery_us = recover_t0.elapsed().as_micros();

        let cancelled = cancelled_handle.await;
        assert_eq!(cancelled, Err(TaskError::Cancelled));
        assert!(cancelled.unwrap_err().is_cancelled());

        for handle in queued {
            let _ = handle.await.unwrap();
        }
        println!(
            "core_pool_saturation capacity={} rejected_jobs={} overload_detect_us={} recovery_us={}",
            CORE_JOB_QUEUE_CAPACITY,
            diag_saturated.rejected_jobs,
            overload_detect_us,
            recovery_us,
        );
        pool.shutdown();
    })
    .await
    .unwrap();
}
