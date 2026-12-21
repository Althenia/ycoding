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

fn latency_peer() -> Peer {
    Peer::authenticate(
        &Enrolled::new("https://relay.invalid", "device-latency".into()).unwrap(),
        &Credential::new(
            "latency-test".into(),
            now_ms() + 60_000,
            "https://relay.invalid".into(),
            "device-latency".into(),
        ),
        now_ms(),
    )
    .unwrap()
}

#[compio::test]
#[ignore = "isolated runtime component of the warm relay read benchmark"]
async fn remote_todo_dispatch_benchmark() {
    let _shared = GLOBAL_POOL.read().await;
    let fixture = remote_derived_support::Fixture::new().await;
    let environment = fixture.environment(true);
    let dispatcher = standard().unwrap();
    let peer = latency_peer();
    let operation_id = operation("session.todo.list").operation_id;
    let payload = v5::SessionTodoListRequest {
        params: v5::SessionTodoListRequestParams {
            session_id: support::text(&fixture.root),
        },
    }
    .encode_to_vec();
    let mut samples = Vec::with_capacity(40);
    for index in 0..=40 {
        let request = v5::Request {
            request_id: format!("read-{index}"),
            operation_id,
            scope: support::session_scope(&fixture.root),
            payload: payload.clone(),
        };
        let started = std::time::Instant::now();
        let settled = dispatcher
            .invoke_remote(environment.clone(), "latency-remote".into(), &peer, request)
            .await;
        let elapsed = started.elapsed().as_micros();
        let Some(Settled::Result(result)) = settled else {
            panic!("todo read did not settle")
        };
        let Some(v5::result::Outcome::Success(response)) = result.outcome else {
            panic!("todo read rejected: {:?}", result.outcome)
        };
        assert_eq!(response.type_name, v5::SessionTodoListResult::full_name());
        let result: v5::SessionTodoListResult = decode_strict(&response.payload).unwrap();
        assert!(result.data.items.is_empty());
        if index > 0 {
            samples.push(elapsed);
        }
    }
    summarize_us("remote_todo_dispatch", samples);
    drop(environment);
    fixture.close().await;
}

async fn invoke_remote<Q: Message, R: Message + Name + Default>(
    environment: &Arc<Environment>,
    name: &str,
    scope: v5::Scope,
    request: Q,
) -> R {
    let peer = latency_peer();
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
    let _shared = GLOBAL_POOL.read().await;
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
async fn sustained_native_session_lists_stay_within_the_terminal_read_deadline() {
    use ycoding_core::ycoding_schema::stringify_json;

    let _shared = GLOBAL_POOL.read().await;
    timeout(Duration::from_secs(60), async {
        let fixture = remote_derived_support::Fixture::new().await;
        let mut dispatcher = standard().unwrap();
        let invoked = Arc::new(AtomicU64::new(0));
        let observed = invoked.clone();
        dispatcher.observe_local_invocations(move |_| {
            observed.fetch_add(1, Ordering::Relaxed);
        });
        let server = start(fixture.environment(true).services.clone(), dispatcher).await;
        let origin = format!("http://{}", server.address());
        let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
            .await
            .unwrap();
        let directory = stringify_json(&JsonValue::String(fixture.directory.as_str().into()));
        let roots = domain_json(&format!(
            r#"{{"query":{{"directory":{directory},"parentID":null,"background":"exclude","limit":50}}}}"#
        ));
        let children = domain_json(&format!(
            r#"{{"query":{{"parentID":"{}","limit":200}}}}"#, fixture.root
        ));
        let child = domain_json(&format!(r#"{{"params":{{"sessionID":"{}"}}}}"#, fixture.child));
        let budget = ycoding_protocol::connection::Budgets::default();
        let calls = 2 * budget.client_rate + 8;
        let read_timeout = Duration::from_secs(8);
        let mut missed = Vec::new();
        let mut samples = Vec::new();
        for i in 0..calls {
            let (op, scope, request) = match i % 4 {
                0 => ("session.list", Scope::Machine, roots.clone()),
                1 | 3 => ("session.list", Scope::Machine, children.clone()),
                _ => ("session.get", Scope::Session(fixture.child.clone()), child.clone()),
            };
            let started = std::time::Instant::now();
            let reply = timeout(read_timeout, client.call(op, scope, request)).await;
            let elapsed = started.elapsed().as_micros();
            if op == "session.list" {
                samples.push(elapsed);
            }
            let Ok(reply) = reply else {
                missed.push((i + 1, op, invoked.load(Ordering::Relaxed), elapsed));
                continue;
            };
            let result = to_json(reply.unwrap()).unwrap();
            match i % 4 {
                0 => {
                    let items = page_items(&result);
                    assert_eq!(items.len(), 2);
                    for id in [&fixture.root, &fixture.other] {
                        assert!(items.iter().any(|row| json_text(row, &["id"]).as_ref() == Some(id)));
                    }
                }
                1 | 3 => {
                    let items = page_items(&result);
                    assert_eq!(items.len(), 1);
                    assert_eq!(json_text(&items[0], &["id"]).as_ref(), Some(&fixture.child));
                }
                _ => assert_eq!(json_text(&result, &["data", "id"]).as_ref(), Some(&fixture.child)),
            }
        }
        summarize_us("native_session_list_sustained", samples);
        let list = |query| client.call("session.list", Scope::Machine, query);
        let invalid = domain_json(r#"{"query":{"cursor":"invalid cursor"}}"#);
        let rejected = timeout(read_timeout, list(invalid)).await.unwrap();
        assert!(matches!(rejected, Err(ycoding_client::Error::Server { type_name, .. })
            if type_name == "ycoding.v5.InvalidCursorError"));
        let recovered = timeout(read_timeout, list(roots)).await.unwrap().unwrap();
        assert_eq!(page_len(&to_json(recovered).unwrap()), 2);
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        fixture.close().await;
        assert!(missed.is_empty(), "timed out (call, operation, invoked, µs): {missed:?}");
        assert_eq!(invoked.load(Ordering::Relaxed), (calls + 2) as u64);
    })
    .await
    .unwrap();
}

#[compio::test]
async fn stalled_session_commands_and_waits_leave_prepared_reads_and_sibling_writes_runnable() {
    use futures_util::{StreamExt, poll, stream::FuturesUnordered};
    use ycoding_core::ycoding_schema::{session, stringify_json};

    let _shared = GLOBAL_POOL.read().await;
    timeout(Duration::from_secs(60), async {
        let fixture = remote_derived_support::Fixture::new().await;
        let busy = fixture.root.clone();
        let sibling = fixture.other.clone();
        let id = session::Id::new(busy.as_str()).unwrap();
        let execution = remote_derived_support::world().core.execution;
        let mut dispatcher = standard().unwrap();
        let backlog_size = ycoding_protocol::limits::PENDING_REQUESTS as usize * 2;
        let (entered, invocations) = async_channel::bounded(2 * (backlog_size + 1));
        let scope = support::session_scope(&busy);
        dispatcher.observe_local_invocations(move |request| {
            if request.scope == scope {
                let _ = entered.try_send(request.operation_id);
            }
        });
        let server = start(fixture.environment(true).services.clone(), dispatcher).await;
        let origin = format!("http://{}", server.address());
        let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
            .await
            .unwrap();
        let params = |id: &str| domain_json(&format!(r#"{{"params":{{"sessionID":"{id}"}}}}"#));
        let get = |id: &str| client.call("session.get", Scope::Session(id.into()), params(id));
        let directory = stringify_json(&JsonValue::String(fixture.directory.as_str().into()));
        let turn = format!("msg_{busy}");
        let start = domain_json(&format!(
            r#"{{"params":{{"sessionID":"{busy}"}},"payload":{{"directory":{directory},"id":"{turn}","text":"hold this turn"}}}}"#
        ));
        let mut transition = Some(execution.transition(&id).await.unwrap());
        let mut rounds = Vec::new();
        for (blocked, request) in [("session.turn.start", start), ("session.wait", params(&busy))] {
            let mut backlog = (0..backlog_size)
                .map(|_| client.call(blocked, Scope::Session(busy.clone()), request.clone()))
                .collect::<FuturesUnordered<_>>();
            assert!(poll!(backlog.next()).is_pending());
            let probes = timeout(Duration::from_secs(5), async {
                let expected = operation(blocked).operation_id;
                while invocations.recv().await.unwrap() != expected {}
                let rename = client.call(
                    "session.rename",
                    Scope::Session(sibling.clone()),
                    domain_json(&format!(
                        r#"{{"params":{{"sessionID":"{sibling}"}},"payload":{{"title":"{blocked}"}}}}"#
                    )),
                );
                let (same, write) = futures_util::join!(get(&busy), rename);
                (same, write, get(&sibling).await)
            })
            .await;
            assert!(poll!(backlog.next()).is_pending(), "{blocked} escaped its gate");
            if let Some(guard) = transition.take() {
                drop(guard);
            } else {
                remote_derived_support::stop(&busy).await;
            }
            let replies = backlog.collect::<Vec<_>>().await;
            assert_eq!(execution.is_active(&id), blocked == "session.turn.start");
            rounds.push((blocked, probes, replies));
        }
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        fixture.close().await;

        for (blocked, probes, replies) in rounds {
            let (same, write, other) = probes.unwrap_or_else(|_| panic!("{blocked} stalled probes"));
            write.unwrap();
            let same = to_json(same.unwrap()).unwrap();
            let other = to_json(other.unwrap()).unwrap();
            assert_eq!(json_text(&same, &["data", "id"]).as_deref(), Some(busy.as_str()));
            assert_eq!(json_text(&other, &["data", "id"]).as_deref(), Some(sibling.as_str()));
            assert_eq!(json_text(&other, &["data", "title"]).as_deref(), Some(blocked));
            for reply in replies {
                let value = to_json(reply.unwrap()).unwrap();
                if blocked == "session.turn.start" {
                    assert_eq!(json_text(&value, &["data", "turnID"]).as_deref(), Some(turn.as_str()));
                } else {
                    assert_eq!(value, parse_json(r#"{"data":{}}"#).unwrap());
                }
            }
        }
    })
    .await
    .unwrap();
}

#[compio::test]
async fn local_startup_and_session_switch_reads_resolve_under_concurrent_burst_and_keep_identity() {
    let _shared = GLOBAL_POOL.read().await;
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
    let _shared = GLOBAL_POOL.read().await;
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
    let _shared = GLOBAL_POOL.read().await;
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

#[compio::test]
#[ignore = "release-mode native lifecycle and connection benchmark"]
async fn native_attachment_churn_releases_every_live_subscription() {
    use std::time::Instant;
    use ycoding_core::event_feed::Feed;

    let _exclusive = GLOBAL_POOL.write().await;
    let fixture = remote_derived_support::Fixture::new().await;
    let mut services = fixture.environment(true).services.clone();
    let feed = Feed::attach(&remote_derived_support::world().store);
    services.core.as_mut().unwrap().events = feed.clone();
    let server = start(services, standard().unwrap()).await;
    let origin = format!("http://{}", server.address());
    let baseline = feed.subscribers();
    let mut ready = Vec::with_capacity(500);
    let mut restored = Vec::with_capacity(500);
    let mut reads = Vec::with_capacity(500);
    let started = Instant::now();
    print_resources("before_native_churn");
    for cycle in 0..500 {
        let id = if cycle % 2 == 0 {
            &fixture.root
        } else {
            &fixture.other
        };
        timeout(Duration::from_secs(10), async {
            let begin = Instant::now();
            let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
                .await
                .unwrap();
            ready.push(begin.elapsed().as_micros());
            assert!(client.supports_tracks());
            let live = client.subscribe_session(id).await.unwrap();
            let request = domain_json(&format!(
                r#"{{"params":{{"sessionID":"{id}"}},"query":{{"limit":25}}}}"#
            ));
            let read = Instant::now();
            let page = client
                .call("session.snapshot", Scope::Session(id.clone()), request)
                .await
                .unwrap();
            reads.push(read.elapsed().as_micros());
            let page = to_json(page).unwrap();
            assert_eq!(
                json_text(&page, &["data", "session", "id"]).as_ref(),
                Some(id)
            );
            assert_eq!(
                json_text(&page, &["data", "watermark", "aggregateID"]).as_ref(),
                Some(id)
            );
            restored.push(begin.elapsed().as_micros());
            assert!(feed.subscribers() > baseline);
            if cycle % 5 == 0 {
                client.close("interrupt active subscription").await.unwrap();
                drop(live);
            } else {
                drop(live);
                client.shutdown().await.unwrap();
            }
            while feed.subscribers() != baseline {
                ycoding_core::exec::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("cycle {cycle}: attachment or teardown stalled"));
        if cycle % 50 == 49 {
            print_resources(&format!("drained_{}", cycle + 1));
        }
    }
    println!(
        "native_cycles={} elapsed_ms={} subscribers={}",
        ready.len(),
        started.elapsed().as_millis(),
        feed.subscribers()
    );
    summarize_us("native_ready", ready);
    summarize_us("native_snapshot", reads);
    summarize_us("native_ready_to_consistent", restored);
    server.shutdown().await.unwrap();
    fixture.close().await;
    assert_eq!(feed.subscribers(), baseline);
    print_resources("after_native_shutdown");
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

#[cfg(target_os = "macos")]
fn process_memory() -> (u64, u64) {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    let status = unsafe {
        libc::proc_pid_rusage(
            std::process::id() as libc::c_int,
            libc::RUSAGE_INFO_V4,
            info.as_mut_ptr().cast(),
        )
    };
    assert_eq!(status, 0, "proc_pid_rusage failed");
    let info = unsafe { info.assume_init() };
    (info.ri_resident_size, info.ri_lifetime_max_phys_footprint)
}

#[cfg(target_os = "linux")]
fn process_memory() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|value| {
                value
                    .trim()
                    .trim_end_matches("kB")
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
            .unwrap_or(0)
            * 1024
    };
    (field("VmRSS:"), field("VmHWM:"))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn process_memory() -> (u64, u64) {
    (0, 0)
}

fn open_descriptors() -> usize {
    std::fs::read_dir(if cfg!(target_os = "linux") {
        "/proc/self/fd"
    } else {
        "/dev/fd"
    })
    .map_or(0, Iterator::count)
}

fn print_resources(label: &str) {
    let (rss, peak) = process_memory();
    let (_, live, _) = alloc_snapshot();
    println!(
        "resources label={label} rss_bytes={rss} peak_bytes={peak} live_heap_bytes={live} open_fds={}",
        open_descriptors()
    );
}

fn print_storage(label: &str, metrics: &ycoding_core::ycoding_store::StorageMetrics) {
    println!(
        "storage label={label} physical_bytes={} live_bytes={} index_bytes={} reclaimable_bytes={} active_snapshots={} committed_writes={}",
        metrics.physical_bytes,
        metrics.logical_live_bytes,
        metrics.index_bytes,
        metrics.estimated_reclaimable_bytes,
        metrics.active_snapshots,
        metrics.committed_writes,
    );
}

fn scale_tiers() -> Vec<usize> {
    std::env::var("YCODING_SCALE_TIERS")
        .ok()
        .map(|value| {
            value
                .split(',')
                .map(|tier| tier.trim().parse::<usize>().unwrap())
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| vec![250, 1_000, 10_000, 100_000])
}

fn demand_session_usage(
    sessions: &ycoding_core::session::store::Service,
    id: &ycoding_core::ycoding_schema::session::Id,
) {
    sessions.request_usage(Some(id), None, None).unwrap();
}

async fn health_request(origin: &str) -> u128 {
    let address = origin.strip_prefix("http://").unwrap().to_owned();
    ycoding_core::exec::spawn_blocking(move || {
        use std::io::{Read, Write};
        let started = std::time::Instant::now();
        let mut stream = std::net::TcpStream::connect(&address).unwrap();
        write!(
            stream,
            "GET /api/health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        started.elapsed().as_micros()
    })
    .await
    .unwrap()
}

#[compio::test]
async fn storage_bounded_growth_snapshot_retention_and_page_reuse() {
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
                    time_removed: None,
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

    let pipeline = ycoding_core::session::read_pipeline::ReadPipeline::for_client(&client);
    pipeline.sync().await.unwrap();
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

    pipeline.sync().await.unwrap();
    assert_eq!(
        client.active_snapshots(),
        0,
        "reads must not leak long-lived snapshots"
    );
    let after_churn = client.storage_metrics().unwrap();
    let held_snap = client.snapshot().unwrap();
    assert_eq!(client.active_snapshots(), 1);
    drop(held_snap);
    assert_eq!(client.active_snapshots(), 0);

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
    let after_rechurn = client.storage_metrics().unwrap();

    let delta_bytes = after_churn
        .physical_bytes
        .saturating_sub(baseline.physical_bytes);
    let bytes_per_mutation = delta_bytes as f64 / rounds as f64;
    let amp_ratio =
        after_rechurn.physical_bytes as f64 / after_rechurn.logical_live_bytes.max(1) as f64;
    println!(
        "storage_metrics baseline_phys={} baseline_live={} after_churn_phys={} reclaimable={} after_rechurn_phys={} live_final={} index_bytes={} amp_ratio={:.2} bytes_per_mut={:.1} writes={}",
        baseline.physical_bytes,
        baseline.logical_live_bytes,
        after_churn.physical_bytes,
        after_churn.estimated_reclaimable_bytes,
        after_rechurn.physical_bytes,
        after_rechurn.logical_live_bytes,
        after_rechurn.index_bytes,
        amp_ratio,
        bytes_per_mutation,
        after_rechurn.committed_writes,
    );
    assert!(
        after_rechurn.physical_bytes <= after_churn.physical_bytes.saturating_mul(2),
        "repeated bounded-state mutations must stabilize through page reuse: first={} second={}",
        after_churn.physical_bytes,
        after_rechurn.physical_bytes
    );

    store.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[compio::test]
async fn session_snapshot_stays_prompt_while_retention_deletes_a_large_family() {
    let _shared = GLOBAL_POOL.read().await;
    use std::time::Instant;
    use ycoding_core::ycoding_store::{
        Metadata, Options, Store, backup, native,
        project::{Project, ProjectTable},
        session::{Message, MessageTable, Session, SessionTable},
    };

    const DAY: i64 = 24 * 60 * 60 * 1000;
    const NOW: i64 = 100 * DAY;
    const STALE: i64 = NOW - 30 * DAY;
    const CHILDREN: usize = 39;
    const MESSAGES: usize = 150;
    const BOUND: Duration = Duration::from_millis(250);

    fn session(id: &str, parent: Option<&str>, updated: i64) -> Session {
        Session {
            id: id.into(),
            project_id: "proj_family".into(),
            workspace_id: None,
            parent_id: parent.map(Into::into),
            fork_session_id: None,
            fork_message_id: None,
            fork_seq: None,
            directory: "/tmp/family".into(),
            path: None,
            title: id.into(),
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
            time_created: updated,
            time_updated: updated,
            time_archived: None,
            time_removed: None,
            time_active: None,
            time_pinned: None,
            time_suspended: None,
            usage_pruned_through: None,
            origin: None,
            scope: "bound".into(),
        }
    }

    fn transcript(
        client: &ycoding_core::ycoding_store::Client,
        id: &str,
        parent: Option<&str>,
        updated: i64,
        messages: usize,
    ) {
        let row = session(id, parent, updated);
        let id = id.to_owned();
        let pad = "x".repeat(8 * 1024);
        let data = parse_json(&format!(
            r#"{{"time":{{"created":{updated}}},"agent":"build","model":{{"id":"m1","providerID":"p1"}},"content":[],"metadata":{{"pad":"{pad}"}}}}"#
        ))
        .unwrap();
        client
            .submit(move |tx| {
                tx.put::<SessionTable>(&row)?;
                for seq in 0..messages as i64 {
                    tx.put::<MessageTable>(&Message {
                        id: format!("msg_{id}_{seq:04}").as_str().into(),
                        session_id: id.as_str().into(),
                        type_: "assistant".into(),
                        seq,
                        time_created: updated,
                        time_updated: updated,
                        data: data.clone(),
                    })?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
    }

    let dir = std::env::temp_dir().join(format!(
        "ycoding-retention-read-{}-{}",
        std::process::id(),
        now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::initialize(
        dir.join("core.redb"),
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([43; 16], 1),
    )
    .unwrap();
    let client = store.client();
    client
        .submit(|tx| {
            tx.put::<ProjectTable>(&Project {
                id: "proj_family".into(),
                worktree: "/tmp/family".into(),
                vcs: None,
                name: Some("family".into()),
                icon_url: None,
                icon_url_override: None,
                icon_color: None,
                commands: None,
                sandboxes: Vec::new(),
                time_created: 1,
                time_updated: 1,
                time_initialized: None,
            })?;
            tx.put::<SessionTable>(&session("ses_live", None, NOW))
        })
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        client.prepare_pruning(NOW, |_| Ok(u64::MAX)).unwrap(),
        backup::Status::Ready
    );
    transcript(&client, "ses_stale_root", None, STALE, MESSAGES);
    for child in 0..CHILDREN {
        transcript(
            &client,
            &format!("ses_stale_child_{child:02}"),
            Some("ses_stale_root"),
            STALE,
            MESSAGES,
        );
    }
    transcript(&client, "ses_kept", None, NOW, 4 * MESSAGES);

    let sessions = ycoding_core::session::store::Service::new(client.clone());
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    let kept = ycoding_core::ycoding_schema::session::Id::new("ses_kept").unwrap();
    assert_eq!(sessions.get_async(&kept).await.unwrap().unwrap().id, kept);
    let mut reduced = sessions.snapshot(&kept, 100, None, &activity).unwrap();
    assert_eq!(reduced.messages.len(), 100);
    let watermark = reduced.watermark;
    reduced.retain_newest(25);
    let expected = sessions.snapshot(&kept, 25, None, &activity).unwrap();
    assert_eq!(reduced.messages.len(), 25);
    assert_eq!(reduced.messages, expected.messages);
    assert_eq!(reduced.before, expected.before);
    assert_eq!(reduced.watermark, watermark);

    let done = Arc::new(AtomicBool::new(false));
    let reader = {
        let client = client.clone();
        let done = done.clone();
        std::thread::spawn(move || {
            let sessions = ycoding_core::session::store::Service::new(client);
            let activity = ycoding_core::generation_activity::Service::new(0, 0);
            let live = ycoding_core::ycoding_schema::session::Id::new("ses_live").unwrap();
            let mut latencies = Vec::new();
            while !done.load(Ordering::Acquire) {
                let started = Instant::now();
                let snapshot = sessions.snapshot(&live, 100, None, &activity).unwrap();
                latencies.push(started.elapsed());
                assert_eq!(snapshot.session.id, live);
                std::thread::sleep(Duration::from_millis(2));
            }
            latencies
        })
    };

    let sessions = ycoding_core::session::store::Service::new(client.clone());
    let started = Instant::now();
    let sweep = sessions.retain(NOW, 7, Vec::new).await.unwrap();
    let swept = started.elapsed();
    done.store(true, Ordering::Release);
    let mut latencies = reader.join().unwrap();
    latencies.sort_unstable();
    let slowest = *latencies.last().unwrap();
    println!(
        "retention_sweep_ms={} snapshot_reads={} snapshot_p50_us={} snapshot_max_ms={}",
        swept.as_millis(),
        latencies.len(),
        latencies[latencies.len() / 2].as_micros(),
        slowest.as_millis()
    );

    assert!(sweep.failures.is_empty(), "{:?}", sweep.failures);
    assert_eq!(sweep.deleted, CHILDREN + 1);
    assert!(
        slowest < BOUND,
        "session snapshot waited {slowest:?} behind retention maintenance"
    );

    drop((sessions, client));
    store.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[compio::test]
#[ignore = "cqrs performance and storage benchmark"]
async fn cqrs_read_event_and_storage_benchmark() {
    let _shared = GLOBAL_POOL.read().await;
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
    print_resources("cqrs_before_local_calls");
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
    let slowest = decision_list
        .iter()
        .enumerate()
        .max_by_key(|(_, elapsed)| *elapsed)
        .unwrap();
    println!(
        "decision_list first_us={} max_index={} max_us={}",
        decision_list[0], slowest.0, slowest.1
    );
    summarize_us("local_decision_list_warm", decision_list[1..].to_vec());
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
    print_resources("cqrs_after_index_delivery");
    drop(index_sub);
    let mut acknowledgements = Vec::with_capacity(200);
    let mut reads = Vec::with_capacity(200);
    for i in 0..200 {
        let id = &created_ids[2 + i % 10];
        let title = format!("committed-{i}");
        let scope = || Scope::Session(id.clone());
        let (_, elapsed) = timed_call(
            &client,
            "session.rename",
            scope(),
            &format!(r#"{{"params":{{"sessionID":"{id}"}},"payload":{{"title":"{title}"}}}}"#),
        )
        .await;
        acknowledgements.push(elapsed);
        let (row, elapsed) = timed_call(
            &client,
            "session.get",
            scope(),
            &format!(r#"{{"params":{{"sessionID":"{id}"}}}}"#),
        )
        .await;
        reads.push(elapsed);
        assert_eq!(json_text(&row, &["data", "title"]), Some(title));
    }
    summarize_us("local_rename_ack", acknowledgements);
    summarize_us("local_read_after_ack", reads);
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
            KeyPart, Metadata, Options, Store,
            analytics::Maintenance,
            native,
            project::{Project, ProjectTable},
            session::{Session, SessionTable},
            tuple_key, usage_cells,
        },
    };

    let tiers = scale_tiers();
    println!(
        "cqrs_scale profile={}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    let project_count = 20_usize;

    for &tier in &tiers {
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
                            time_removed: None,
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
        print_storage(
            &format!("t{tier}_seeded"),
            &client.storage_metrics().unwrap(),
        );
        print_resources(&format!("t{tier}_hydrated"));

        let read_iters = 300_usize;

        let analytics_dir = dir.join("analytics");
        let engine =
            ycoding_core::ycoding_store::analytics::reports::start(client.clone(), &analytics_dir)
                .unwrap();
        let cells_t0 = Instant::now();
        while !usage_cells::maintain(&client).unwrap() {}
        while usage_cells::consume(&client).unwrap().position.behind() > 0 {}
        while engine.maintain().unwrap() == Maintenance::Pending {}
        let cells_us = cells_t0.elapsed().as_micros();
        let views = ycoding_core::usage_view::Service::new(sessions.clone(), None);
        let (pa0, _, pc0) = alloc_snapshot();
        let publish_t0 = Instant::now();
        assert!(views.publish().unwrap());
        let publish_us = publish_t0.elapsed().as_micros();
        let (pa1, _, pc1) = alloc_snapshot();
        let standard_t0 = Instant::now();
        views.register_standard(now_ms()).unwrap();
        engine.prepare_presentations().unwrap();
        let standard_us = standard_t0.elapsed().as_micros();
        println!(
            "scale_tier={tier} usage_cells_us={cells_us} usage_publish_us={publish_us} usage_publish_alloc_bytes={} usage_publish_allocs={} usage_standard_prepare_us={standard_us}",
            pa1.saturating_sub(pa0),
            pc1.saturating_sub(pc0),
        );

        let mut summary_samples = Vec::with_capacity(read_iters);
        let (a0, _, c0) = alloc_snapshot();
        for _ in 0..read_iters {
            let t0 = Instant::now();
            assert!(views.read_prepared(&[]).unwrap().is_some());
            summary_samples.push(t0.elapsed().as_micros());
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_usage_prepared_summary_read"),
            summary_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );

        let family = session_schema::Id::new("ses_s_000009").unwrap();
        let prepare_t0 = Instant::now();
        demand_session_usage(&sessions, &family);
        engine.prepare_presentations().unwrap();
        println!(
            "scale_tier={tier} usage_session_prepare_us={}",
            prepare_t0.elapsed().as_micros()
        );
        let mut session_samples = Vec::with_capacity(read_iters);
        let (a0, _, c0) = alloc_snapshot();
        for _ in 0..read_iters {
            let t0 = Instant::now();
            sessions.usage(&family, None).unwrap();
            session_samples.push(t0.elapsed().as_micros());
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_usage_prepared_session_read"),
            session_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );

        let mut republish_samples = Vec::with_capacity(5);
        let mut refresh_samples = Vec::with_capacity(5);
        let (a0, _, c0) = alloc_snapshot();
        let renamed = session_schema::Id::new("ses_s_000019").unwrap();
        for round in 0..5_i64 {
            let before = engine.usage_data().unwrap().unwrap();
            assert!(
                sessions
                    .change(
                        &renamed,
                        ycoding_core::session::lifecycle::Change::Rename(
                            format!("Republished {round}").into()
                        )
                    )
                    .await
                    .unwrap()
            );
            while !usage_cells::maintain(&client).unwrap() {}
            while usage_cells::consume(&client).unwrap().position.behind() > 0 {}
            while engine.maintain().unwrap() == Maintenance::Pending {}
            let t0 = Instant::now();
            assert!(views.publish().unwrap());
            republish_samples.push(t0.elapsed().as_micros());
            sessions.usage(&family, None).unwrap();
            let t0 = Instant::now();
            engine.prepare_presentations().unwrap();
            refresh_samples.push(t0.elapsed().as_micros());
            let after = engine.usage_data().unwrap().unwrap();
            assert_ne!(before.revision, after.revision);
            assert!(std::ptr::eq(
                &before.sessions[renamed.as_lossless()],
                &after.sessions[renamed.as_lossless()]
            ));
            assert_eq!(
                views.read_prepared(&[]).unwrap().unwrap().revision,
                after.revision
            );
        }
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_usage_republish"),
            republish_samples,
            a1.saturating_sub(a0),
            c1.saturating_sub(c0),
        );
        summarize_us(
            &format!("t{tier}_usage_publication_refresh"),
            refresh_samples,
        );
        print_resources(&format!("t{tier}_usage_prepared"));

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
            let work = ycoding_core::session::outstanding::read_from_snapshot(&snap, true);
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

        let live = sessions.live_source(ycoding_core::session::index::Live::Running);
        let mut live_samples = Vec::with_capacity(read_iters);
        let (a0, _, c0) = alloc_snapshot();
        for i in 0..read_iters {
            let child = LosslessString::from(format!("ses_s_{:06}", 109 + (i % 10) * 10));
            let t0 = Instant::now();
            live.publish(std::collections::BTreeSet::from([child.clone()]));
            let snap = sessions.index_snapshot().unwrap();
            assert!(snap.activity.running.contains(&child));
            assert_eq!(snap.activity.running_roots.len(), 1);
            live.publish(std::collections::BTreeSet::new());
            live_samples.push(t0.elapsed().as_micros());
        }
        drop(live);
        let (a1, _, c1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_live_running_publish_and_withdraw"),
            live_samples,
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
                        let _ =
                            ycoding_core::session::outstanding::read_from_snapshot(&snap, false);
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
        print_storage(&format!("t{tier}_churned"), &metrics);
        print_resources(&format!("t{tier}_end"));

        drop(views);
        engine.shutdown().unwrap();
        drop(sessions);
        store.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

struct Pacer {
    window: Duration,
    cap: usize,
    sent: std::collections::VecDeque<std::time::Instant>,
}

impl Pacer {
    fn new() -> Self {
        let budgets = ycoding_protocol::connection::Budgets::default();
        Self {
            window: Duration::from_millis(budgets.rate_window_ms * 2),
            cap: budgets.client_rate,
            sent: Default::default(),
        }
    }

    async fn admit(&mut self, count: usize) {
        loop {
            let now = std::time::Instant::now();
            while self
                .sent
                .front()
                .is_some_and(|sent| now.duration_since(*sent) >= self.window)
            {
                self.sent.pop_front();
            }
            let Some(oldest) = self.sent.front().copied() else {
                break;
            };
            if self.sent.len() + count <= self.cap {
                break;
            }
            ycoding_core::exec::sleep(self.window - now.duration_since(oldest)).await;
        }
        let now = std::time::Instant::now();
        self.sent.extend(std::iter::repeat_n(now, count));
    }
}

const WIRE_PROJECTS: usize = 20;
const WIRE_NAVIGATION: [&str; 11] = [
    "session.get",
    "session.snapshot",
    "session.pending.list",
    "session.active",
    "session.autonomy.get",
    "session.todo.list",
    "session.permission.list",
    "session.question.list",
    "session.guardrail.request.list",
    "session.review.list",
    "session.subagent.list",
];

async fn seed_wire_projects() {
    use ycoding_core::ycoding_store::project::{Project, ProjectTable};
    remote_derived_support::world()
        .store
        .submit(move |tx| {
            for p in 0..WIRE_PROJECTS {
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
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
}

async fn seed_wire_sessions(range: std::ops::Range<usize>) {
    use ycoding_core::ycoding_store::session::{Session, SessionTable};
    let batch = 1_000_usize;
    let mut next = range.start;
    while next < range.end {
        let (from, to) = (next, (next + batch).min(range.end));
        remote_derived_support::world()
            .store
            .submit(move |tx| {
                for idx in from..to {
                    let p = idx % WIRE_PROJECTS;
                    let parent_id = if idx >= 100 && idx % 10 == 9 {
                        Some(format!("ses_s_{:06}", idx % 100).into())
                    } else {
                        None
                    };
                    let ts = 10_000 + idx as i64;
                    tx.put::<SessionTable>(&Session {
                        id: format!("ses_s_{idx:06}").into(),
                        project_id: format!("proj_{p:02}").into(),
                        workspace_id: None,
                        parent_id,
                        fork_session_id: None,
                        fork_message_id: None,
                        fork_seq: None,
                        directory: format!("/tmp/scale/proj_{p:02}").into(),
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
                        time_removed: None,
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
        next = to;
    }
}

async fn timed_call(
    client: &Client,
    operation: &str,
    scope: Scope,
    request: &str,
) -> (JsonValue, u128) {
    let started = std::time::Instant::now();
    let result = client
        .call(operation, scope, domain_json(request))
        .await
        .unwrap_or_else(|error| panic!("{operation}: {error}"));
    let elapsed = started.elapsed().as_micros();
    (to_json(result).unwrap(), elapsed)
}

fn page_len(value: &JsonValue) -> usize {
    page_items(value).len()
}

fn page_items(value: &JsonValue) -> &[JsonValue] {
    let JsonValue::Object(map) = value else {
        return &[];
    };
    let Some(JsonValue::Object(data)) = map.get(&"data".into()) else {
        return &[];
    };
    match data.get(&"data".into()) {
        Some(JsonValue::Array(items)) => items,
        _ => &[],
    }
}

#[compio::test]
#[ignore = "runtime wire benchmark: session.list, navigation and reconnect at 250, 1000, 10000 and 100000 sessions"]
async fn runtime_wire_scale_benchmark() {
    let _shared = GLOBAL_POOL.read().await;
    use std::time::Instant;

    let tiers = scale_tiers();
    println!(
        "wire_scale profile={} client_rate={} rate_window_ms={}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        ycoding_protocol::connection::Budgets::default().client_rate,
        ycoding_protocol::connection::Budgets::default().rate_window_ms,
    );

    let fixture = remote_derived_support::Fixture::new().await;
    let mut targets = vec![
        fixture.child.clone(),
        fixture.other.clone(),
        fixture.root.clone(),
    ];
    for index in 0..3 {
        let id = format!("ses_scale_child_{index}");
        remote_derived_support::create(
            &id,
            &fixture.project,
            &fixture.child_directory,
            Some(&fixture.root),
            "build",
        )
        .await;
        targets.push(id);
    }
    remote_derived_support::settle_views().await;
    let parent = fixture.root.clone();
    let environment = fixture.environment(true);
    let sessions = environment.services.core.as_ref().unwrap().sessions.clone();
    let server = start(environment.services.clone(), standard().unwrap()).await;
    let origin = format!("http://{}", server.address());
    seed_wire_projects().await;

    let mut seeded = 0_usize;
    for &tier in &tiers {
        let seed_started = Instant::now();
        seed_wire_sessions(seeded..tier).await;
        seeded = tier;
        let seed_ms = seed_started.elapsed().as_millis();
        let indexed_started = Instant::now();
        let indexed = sessions.index_snapshot().unwrap().len();
        println!(
            "wire_scale tier={tier} seed_ms={seed_ms} indexed={indexed} index_read_us={}",
            indexed_started.elapsed().as_micros()
        );
        assert!(indexed >= tier);

        let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
            .await
            .unwrap();
        assert!(client.supports_tracks());
        let mut pacer = Pacer::new();

        pacer.admit(1).await;
        let (first, first_us) = timed_call(
            &client,
            "session.list",
            Scope::Machine,
            r#"{"query":{"limit":25}}"#,
        )
        .await;
        assert_eq!(page_len(&first), 25);
        println!(
            "bench_us metric=t{tier}_wire_session_list_first count=1 p50={first_us} p95={first_us} p99={first_us} max={first_us}"
        );

        let lists: [(&str, &str, usize); 4] = [
            ("session_list_desc_25", r#"{"query":{"limit":25}}"#, 25),
            (
                "session_list_asc_25",
                r#"{"query":{"order":"asc","limit":25}}"#,
                25,
            ),
            (
                "session_list_roots_50",
                r#"{"query":{"parentID":null,"background":"exclude","limit":50}}"#,
                50,
            ),
            (
                "session_list_picker_directory_50",
                r#"{"query":{"directory":"/tmp/scale/proj_05","parentID":null,"background":"exclude","limit":50}}"#,
                if tier >= 1_000 { 50 } else { 1 },
            ),
        ];
        for (label, request, at_least) in lists {
            let mut samples = Vec::new();
            for _ in 0..30 {
                pacer.admit(1).await;
                let (page, us) = timed_call(&client, "session.list", Scope::Machine, request).await;
                assert!(page_len(&page) >= at_least, "{label}: {}", page_len(&page));
                samples.push(us);
            }
            summarize_us(&format!("t{tier}_wire_{label}"), samples);
        }

        let mut health = Vec::with_capacity(30);
        for _ in 0..30 {
            health.push(health_request(&origin).await);
        }
        summarize_us(&format!("t{tier}_wire_health"), health);

        let mut subscription = None;
        let mut switches = Vec::new();
        let mut per_operation = vec![Vec::new(); WIRE_NAVIGATION.len()];
        let mut requests = Vec::new();
        let mut first_snapshots = Vec::new();
        let (na0, _, nc0) = alloc_snapshot();
        for round in 0..4 {
            for target in &targets {
                pacer.admit(WIRE_NAVIGATION.len()).await;
                let started = Instant::now();
                let next = client
                    .subscribe_session(target.clone())
                    .await
                    .unwrap_or_else(|error| panic!("round {round}: subscribe {target}: {error}"));
                drop(subscription.replace(next));
                let params = format!(r#"{{"params":{{"sessionID":"{target}"}}}}"#);
                let session = Scope::Session(target.clone());
                let read = |index: usize, scope: Scope, request: String| {
                    let client = client.clone();
                    async move {
                        let (_, us) =
                            timed_call(&client, WIRE_NAVIGATION[index], scope, &request).await;
                        (index, us)
                    }
                };
                let reads = futures_util::future::join_all([
                    read(0, session.clone(), params.clone()),
                    read(
                        1,
                        session.clone(),
                        format!(
                            r#"{{"params":{{"sessionID":"{target}"}},"query":{{"limit":100}}}}"#
                        ),
                    ),
                    read(2, session.clone(), params.clone()),
                    read(3, Scope::Machine, "{}".into()),
                    read(4, session.clone(), params.clone()),
                    read(5, session.clone(), params.clone()),
                    read(6, session.clone(), params.clone()),
                    read(7, session.clone(), params.clone()),
                    read(8, session.clone(), params.clone()),
                    read(9, session.clone(), params.clone()),
                    read(
                        10,
                        Scope::Session(parent.clone()),
                        format!(r#"{{"params":{{"parentID":"{parent}"}},"query":{{}}}}"#),
                    ),
                ])
                .await;
                switches.push(started.elapsed().as_micros());
                for (index, us) in reads {
                    if round == 0 && index == 1 {
                        first_snapshots.push(us);
                    }
                    per_operation[index].push(us);
                    requests.push(us);
                }
            }
        }
        drop(subscription);
        let (na1, _, nc1) = alloc_snapshot();
        summarize_us(&format!("t{tier}_wire_first_snapshot"), first_snapshots);
        summarize_us_alloc(
            &format!("t{tier}_wire_navigation_switch"),
            switches,
            na1.saturating_sub(na0),
            nc1.saturating_sub(nc0),
        );
        summarize_us(&format!("t{tier}_wire_navigation_request"), requests);
        for (index, samples) in per_operation.into_iter().enumerate() {
            summarize_us(
                &format!("t{tier}_wire_navigation_{}", WIRE_NAVIGATION[index]),
                samples,
            );
        }
        client.shutdown().await.unwrap();

        let (mut connects, mut resubscribes, mut snapshots, mut totals) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (ra0, _, rc0) = alloc_snapshot();
        for _ in 0..15 {
            let started = Instant::now();
            let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
                .await
                .unwrap();
            let connected = started.elapsed().as_micros();
            let index = client.subscribe_index().await.unwrap();
            let session = client.subscribe_session(parent.clone()).await.unwrap();
            let resubscribed = started.elapsed().as_micros();
            let (snapshot, _) = timed_call(
                &client,
                "session.snapshot",
                Scope::Session(parent.clone()),
                &format!(r#"{{"params":{{"sessionID":"{parent}"}},"query":{{"limit":100}}}}"#),
            )
            .await;
            let total = started.elapsed().as_micros();
            assert_eq!(
                json_text(&snapshot, &["data", "session", "id"]).as_deref(),
                Some(parent.as_str())
            );
            connects.push(connected);
            resubscribes.push(resubscribed - connected);
            snapshots.push(total - resubscribed);
            totals.push(total);
            drop((index, session));
            client.shutdown().await.unwrap();
        }
        summarize_us(&format!("t{tier}_wire_reconnect_connect"), connects);
        summarize_us(&format!("t{tier}_wire_reconnect_resubscribe"), resubscribes);
        summarize_us(&format!("t{tier}_wire_reconnect_snapshot"), snapshots);
        let (ra1, _, rc1) = alloc_snapshot();
        summarize_us_alloc(
            &format!("t{tier}_wire_reconnect_total"),
            totals,
            ra1.saturating_sub(ra0),
            rc1.saturating_sub(rc0),
        );
        let store = &remote_derived_support::world().store;
        print_storage(&format!("t{tier}_wire"), &store.storage_metrics().unwrap());
        print_resources(&format!("t{tier}_wire"));
    }

    let cycles = std::env::var("YCODING_SUSTAINED_CYCLES")
        .ok()
        .map_or(2_000, |value| value.parse::<usize>().unwrap());
    let store = remote_derived_support::world().store.clone();
    let mut window = Vec::new();
    let mut checkpoint = alloc_snapshot();
    let checkpoint_every = (cycles / 8).max(1);
    print_storage("sustained_start", &store.storage_metrics().unwrap());
    print_resources("sustained_start");
    for cycle in 0..cycles {
        let target = targets[cycle % targets.len()].clone();
        let started = Instant::now();
        let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
            .await
            .unwrap();
        let index = client.subscribe_index().await.unwrap();
        let session_track = client.subscribe_session(target.clone()).await.unwrap();
        let params = format!(r#"{{"params":{{"sessionID":"{target}"}}}}"#);
        let session = Scope::Session(target.clone());
        let reads = WIRE_NAVIGATION
            .iter()
            .enumerate()
            .map(|(index, operation)| {
                let client = client.clone();
                let (scope, request) = match index {
                    1 => (
                        session.clone(),
                        format!(
                            r#"{{"params":{{"sessionID":"{target}"}},"query":{{"limit":100}}}}"#
                        ),
                    ),
                    3 => (Scope::Machine, "{}".into()),
                    10 => (
                        Scope::Session(parent.clone()),
                        format!(r#"{{"params":{{"parentID":"{parent}"}},"query":{{}}}}"#),
                    ),
                    _ => (session.clone(), params.clone()),
                };
                async move { timed_call(&client, operation, scope, &request).await }
            });
        futures_util::future::join_all(reads).await;
        drop((index, session_track));
        client.shutdown().await.unwrap();
        window.push(started.elapsed().as_micros());
        if (cycle + 1) % checkpoint_every == 0 || cycle + 1 == cycles {
            let next = alloc_snapshot();
            summarize_us_alloc(
                &format!("sustained_cycles_{}", cycle + 1),
                std::mem::take(&mut window),
                next.0.saturating_sub(checkpoint.0),
                next.2.saturating_sub(checkpoint.2),
            );
            checkpoint = next;
            let metrics = store.storage_metrics().unwrap();
            print_storage(&format!("sustained_cycles_{}", cycle + 1), &metrics);
            print_resources(&format!("sustained_cycles_{}", cycle + 1));
        }
    }
    print_storage("sustained_end", &store.storage_metrics().unwrap());

    server.shutdown().await.unwrap();
    fixture.close().await;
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

static GLOBAL_POOL: maitake_sync::RwLock<()> = maitake_sync::RwLock::new(());

struct GlobalPoolGuard(Arc<ycoding_core::exec::CorePool>);

impl GlobalPoolGuard {
    fn install(cores: usize) -> Self {
        let pool = ycoding_core::exec::CorePool::new(cores).unwrap();
        ycoding_core::exec::CorePool::install_global(Arc::clone(&pool));
        Self(pool)
    }
}

impl Drop for GlobalPoolGuard {
    fn drop(&mut self) {
        ycoding_core::exec::CorePool::clear_global();
        self.0.shutdown();
    }
}

async fn reads_stay_prompt_with_blocked_cores(
    cores: usize,
    blocked: impl FnOnce(usize, usize) -> Vec<usize>,
    sessions: impl FnOnce(&remote_derived_support::Fixture) -> Vec<String>,
) {
    let _serial = GLOBAL_POOL.write().await;
    timeout(Duration::from_secs(60), async {
        let guard = GlobalPoolGuard::install(cores);
        let pool = Arc::clone(&guard.0);

        let fixture = remote_derived_support::Fixture::new().await;
        let sessions = sessions(&fixture);
        let alpha_core = pool.core_for_session(&fixture.root);
        let server = start(
            fixture.environment(true).services.clone(),
            standard().unwrap(),
        )
        .await;
        let origin = format!("http://{}", server.address());
        let client = Client::connect(Endpoint::explicit(&origin, None).unwrap())
            .await
            .unwrap();

        let mut wedges = Vec::new();
        let mut releases = Vec::new();
        for core in blocked(alpha_core, cores) {
            let (entered_tx, entered_rx) = std::sync::mpsc::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            wedges.push(pool.spawn_on_core(core, async move {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
            }));
            entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("core entered wedge");
            releases.push(release_tx);
        }
        compio::time::sleep(Duration::from_millis(350)).await;

        let calls = (0..12)
            .map(|index| {
                let client = client.clone();
                let session = sessions[(index / 2) % sessions.len()].clone();
                ycoding_core::exec::spawn(async move {
                    if index % 2 == 0 {
                        client
                            .call(
                                "session.list",
                                Scope::Machine,
                                domain_json(r#"{"query":{"limit":10}}"#),
                            )
                            .await
                    } else {
                        client
                            .call(
                                "session.get",
                                Scope::Session(session.clone()),
                                domain_json(&format!(
                                    r#"{{"params":{{"sessionID":"{session}"}}}}"#
                                )),
                            )
                            .await
                    }
                })
            })
            .collect::<Vec<_>>();

        let completed = timeout(Duration::from_secs(2), async {
            for call in calls {
                call.await.unwrap().unwrap();
            }
        })
        .await;

        for release in releases {
            let _ = release.send(());
        }
        for wedge in wedges {
            wedge.await.unwrap();
        }

        completed.expect("reads must not time out while CorePool workers are blocked");

        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        fixture.close().await;
    })
    .await
    .unwrap();
}

#[compio::test]
async fn session_list_and_session_get_stay_prompt_when_a_core_pool_worker_is_blocked() {
    reads_stay_prompt_with_blocked_cores(
        2,
        |alpha_core, _| vec![alpha_core],
        |fixture| vec![fixture.root.clone()],
    )
    .await;
    reads_stay_prompt_with_blocked_cores(
        2,
        |alpha_core, cores| vec![(alpha_core + 1) % cores],
        |fixture| vec![fixture.root.clone()],
    )
    .await;
}

#[compio::test]
async fn reads_stay_prompt_when_two_of_three_core_pool_workers_are_blocked() {
    reads_stay_prompt_with_blocked_cores(
        3,
        |alpha_core, cores| vec![alpha_core, (alpha_core + 1) % cores],
        |fixture| vec![fixture.root.clone()],
    )
    .await;
}

#[compio::test]
async fn simultaneous_reads_across_distinct_sessions_stay_prompt_while_a_core_is_blocked() {
    reads_stay_prompt_with_blocked_cores(
        2,
        |alpha_core, _| vec![alpha_core],
        |fixture| {
            vec![
                fixture.root.clone(),
                fixture.child.clone(),
                fixture.other.clone(),
            ]
        },
    )
    .await;
}

#[compio::test]
async fn off_session_reads_settle_with_an_error_when_the_core_pool_has_stopped() {
    let _serial = GLOBAL_POOL.write().await;
    timeout(Duration::from_secs(60), async {
        let guard = GlobalPoolGuard::install(2);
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
        let list = || {
            client.call(
                "session.list",
                Scope::Machine,
                domain_json(r#"{"query":{"limit":10}}"#),
            )
        };
        list().await.unwrap();

        guard.0.shutdown();
        let outcome = timeout(Duration::from_secs(10), list())
            .await
            .expect("a read the stopped core pool cannot run must settle instead of hanging");
        assert!(
            outcome.is_err(),
            "a read that never ran must settle with a failure"
        );

        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        fixture.close().await;
    })
    .await
    .unwrap();
}

#[compio::test]
async fn failed_duckdb_does_not_block_health_writes_or_navigation_over_moq() {
    let _shared = GLOBAL_POOL.read().await;
    timeout(Duration::from_secs(20), async {
        use ycoding_core::ycoding_store::analytics::{Engine, reports::SOURCES};

        let fixture = remote_derived_support::Fixture::new().await;
        let root = fixture.path.join("not-an-analytics-directory");
        std::fs::write(&root, b"not a directory").unwrap();
        let store = remote_derived_support::world().store.clone();
        let analytics =
            Engine::start_with_operations(store, root, SOURCES, "0.16.8", "test").unwrap();
        assert!(analytics.maintain().is_err());

        let id = format!("{}_with_analytics_down", fixture.root);
        remote_derived_support::create(&id, &fixture.project, &fixture.directory, None, "build")
            .await;
        let server = start(
            fixture.environment(true).services.clone(),
            standard().unwrap(),
        )
        .await;
        let endpoint = Endpoint::explicit(&format!("http://{}", server.address()), None).unwrap();
        let client = Client::connect(endpoint).await.unwrap();
        let params = domain_json(&format!(r#"{{"params":{{"sessionID":"{id}"}}}}"#));
        let (health, monitoring, session) = futures_util::join!(
            client.call("health.get", Scope::Machine, domain_json("{}")),
            client.call("monitoring.get", Scope::Machine, domain_json("{}")),
            client.call("session.get", Scope::Session(id.clone()), params),
        );
        health.unwrap();
        let monitoring = to_json(monitoring.unwrap()).unwrap();
        let session = to_json(session.unwrap()).unwrap();
        assert_eq!(
            json_text(&monitoring, &["data", "live", "state"]).as_deref(),
            Some("healthy")
        );
        assert_eq!(
            json_text(&monitoring, &["data", "historical", "availability"]).as_deref(),
            Some("unavailable")
        );
        assert_eq!(
            json_text(&session, &["data", "id"]).as_deref(),
            Some(id.as_str())
        );
        client.shutdown().await.unwrap();
        server.shutdown().await.unwrap();
        analytics.shutdown().unwrap();
        fixture.close().await;
    })
    .await
    .unwrap();
}
