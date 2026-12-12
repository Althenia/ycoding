mod remote_derived_support;
mod support;
mod connector_support {
    pub const WAIT: std::time::Duration = super::support::WAIT;
}

use prost::{Message, Name};
use std::{sync::Arc, time::Duration};
use support::{machine, operation, start, units};
use tokio::time::timeout;
use ycoding_client::{Client, Domain, Endpoint, Scope, from_json, to_json};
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
                tokio::spawn(async move {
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
                tokio::spawn(async move {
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

        let (get_alpha, snap_alpha) = tokio::join!(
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
                tokio::spawn(async move {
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

        let (get_beta, snap_beta) = tokio::join!(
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
        let (get_after, snap_after, active_after, outstanding_after) = tokio::join!(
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
