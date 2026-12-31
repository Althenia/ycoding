mod support;

use futures_channel::oneshot;
use prost::{Message, Name};
use std::time::Duration;
use support::*;
use ycoding_core::exec::timeout;
use ycoding_protocol::{OPERATIONS, connection::Decision, limits, v5};
use ycoding_runtime::{Dispatcher, Failure, LocalAuth, standard};

fn global() -> v5::Scope {
    v5::Scope {
        target: Some(v5::scope::Target::Global(v5::Empty {})),
    }
}

async fn bounded<F: std::future::Future>(future: F) -> F::Output {
    timeout(Duration::from_secs(60), future)
        .await
        .expect("wire flow exceeded its deadline")
}

async fn until(client: &mut Client, done: impl Fn(&Client) -> bool) {
    timeout(Duration::from_secs(10), async {
        while !done(client) {
            assert!(client.close.is_none(), "closed: {:?}", client.close);
            client.step().await;
        }
    })
    .await
    .expect("wire flow did not reach its completion signal");
}

async fn open(address: std::net::SocketAddr) -> Client {
    Client::open(address, &[("Authorization", basic("secret"))])
        .await
        .unwrap()
}

#[compio::test]
async fn a_cancelled_local_mutation_still_occupies_handler_capacity_until_it_settles() {
    bounded(async {
        let (entered, started) = async_channel::bounded(1);
        let (release, released) = see::sync::channel(false);
        let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
        dispatcher
            .handle("keepAwake.set", move |_, _: v5::KeepAwakeSetRequest| {
                let entered = entered.clone();
                let mut released = released.clone();
                async move {
                    let _ = entered.try_send(());
                    let _ = released.wait_for(|value| *value).await.unwrap();
                    Ok(v5::KeepAwakeSetResult {
                        data: v5::KeepAwakeStatus {
                            state: 3,
                            ..Default::default()
                        },
                    })
                }
            })
            .unwrap();
        dispatcher
            .handle("server.get", |_, _: v5::ServerGetRequest| async {
                Ok(v5::ServerGetResult {
                    urls: v5::ServerGetResultUrls { items: vec![] },
                })
            })
            .unwrap();
        let server = start(
            services(LocalAuth::with_password("secret"), false),
            dispatcher,
        )
        .await;
        let mut client = open(server.address()).await;
        let payload = v5::KeepAwakeSetRequest {
            payload: v5::KeepAwakeSetRequestPayload { enabled: true },
        }
        .encode_to_vec();
        let running = client
            .send("keepAwake.set", machine(), payload.clone())
            .await;
        started.recv().await.unwrap();
        let now = client.now();
        client.connection.cancel_request(&running, now).unwrap();
        client.pump().await;
        let mut queued = Vec::new();
        for _ in 1..(limits::PENDING_REQUESTS - 8) {
            queued.push(
                client
                    .send("keepAwake.set", machine(), payload.clone())
                    .await,
            );
        }
        let _: v5::ServerGetResult =
            success(client.call("server.get", machine(), Vec::new()).await);
        let refusal = client
            .call("keepAwake.set", machine(), payload.clone())
            .await;
        let _ = release.send_replace(true);
        let error = rejected(refusal);
        assert_eq!(error.type_name, v5::InvalidRequestError::full_name());
        let error = v5::InvalidRequestError::decode(error.payload.as_slice()).unwrap();
        assert_eq!(units(&error.message), "Request worker is overloaded");
        for id in &queued {
            let _: v5::KeepAwakeSetResult = success(client.settle(id).await);
        }
        let _: v5::KeepAwakeSetResult =
            success(client.call("keepAwake.set", machine(), payload).await);
        let _: v5::ServerGetResult =
            success(client.call("server.get", machine(), Vec::new()).await);
        server.shutdown().await.unwrap();
    })
    .await;
}

async fn subscribe(client: &mut Client, session: &str) -> String {
    let scope = session_scope(session);
    let request = client
        .send(
            "event.subscribe",
            global(),
            v5::EventSubscribeRequest {
                scope: scope.clone(),
            }
            .encode_to_vec(),
        )
        .await;
    client.subscribe_events(&request, scope).await
}

fn snapshot_request(session: &str) -> Vec<u8> {
    v5::SessionSnapshotRequest {
        params: v5::SessionSnapshotRequestParams {
            session_id: text(session),
        },
        query: v5::SessionSnapshotQuery {
            limit: Some(100),
            before: None,
            known_head: None,
            transcript: None,
            ..Default::default()
        },
    }
    .encode_to_vec()
}

fn rename_request(session: &str, title: &str) -> Vec<u8> {
    v5::SessionRenameRequest {
        params: v5::SessionRenameRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionRenameRequestPayload { title: text(title) },
    }
    .encode_to_vec()
}

async fn rename(client: &mut Client, session: &str, title: &str) {
    let _: v5::SessionRenameResult = success(
        client
            .call(
                "session.rename",
                session_scope(session),
                rename_request(session, title),
            )
            .await,
    );
}

fn renamed(client: &Client, sub: &str) -> Vec<(String, u64, String)> {
    client
        .batches
        .iter()
        .filter(|batch| batch.subscription_id == sub)
        .flat_map(|batch| {
            assert_eq!(batch.source_epoch, client.source_epoch);
            &batch.events
        })
        .map(|record| {
            assert_eq!(record.event.type_name, v5::PublicEvent::full_name());
            let event = v5::PublicEvent::decode(record.event.payload.as_slice()).unwrap();
            let Some(v5::public_event::Kind::SessionRenamed(event)) = event.kind else {
                panic!("unexpected event in isolated Session");
            };
            let durable = record.durable.as_ref().unwrap();
            assert_eq!(durable.aggregate_id, units(&event.data.session_id));
            assert_eq!(durable.sequence, event.durable.seq);
            assert_eq!(units(&event.source_epoch), client.source_epoch);
            (
                durable.aggregate_id.clone(),
                durable.sequence,
                units(&event.data.title),
            )
        })
        .collect()
}

fn hydrate(client: &mut Client, sub: &str, epoch: &str) {
    let now = client.now();
    for decision in client
        .connection
        .complete_hydration(sub, epoch.into(), now)
        .unwrap()
    {
        match decision {
            Decision::Events(batch) => client.batches.push_back(batch),
            Decision::Resync(resync) => client.resyncs.push(resync),
            other => panic!("unexpected hydration decision: {other:?}"),
        }
    }
}

#[compio::test]
async fn concurrent_session_and_telemetry_flows_preserve_a_held_snapshot_and_publication_order() {
    bounded(async {
        let session = "ses_wire_concurrent";
        insert_session(session, "/project", None).await;
        let server = start(
            services(LocalAuth::with_password("secret"), true),
            standard().unwrap(),
        )
        .await;
        let mut client = open(server.address()).await;
        rename(&mut client, session, "before snapshot").await;
        let sub = subscribe(&mut client, session).await;
        client.connection.begin_hydration(&sub).unwrap();
        client.hold = true;
        let read = client
            .send(
                "session.snapshot",
                session_scope(session),
                snapshot_request(session),
            )
            .await;
        let (held, read_ordinal) = client.settle_held(&read).await;
        let held: v5::SessionSnapshotResult = success(held);
        assert_eq!(units(&held.data.session.title), "before snapshot");
        assert_eq!(held.data.watermark.seq, Some(0));
        assert_eq!(units(&held.data.watermark.aggregate_id), session);
        assert_eq!(units(&held.data.source_epoch), client.source_epoch);

        let first = client
            .send(
                "session.rename",
                session_scope(session),
                rename_request(session, "first publication"),
            )
            .await;
        let consent = client
            .send(
                "telemetry.consent.set",
                machine(),
                v5::TelemetryConsentSetRequest {
                    payload: v5::TelemetryConsentInput {
                        enabled: true,
                        notice_version: 1.0,
                    },
                }
                .encode_to_vec(),
            )
            .await;
        let second = client
            .send(
                "session.rename",
                session_scope(session),
                rename_request(session, "second publication"),
            )
            .await;
        assert_eq!(client.connection.stats().pending_requests, 3);
        let (result, first_ordinal) = client.settle_held(&first).await;
        let _: v5::SessionRenameResult = success(result);
        let (result, consent_ordinal) = client.settle_held(&consent).await;
        let consent: v5::TelemetryConsentSetResult = success(result);
        assert!(consent.data.enabled);
        let (result, second_ordinal) = client.settle_held(&second).await;
        let _: v5::SessionRenameResult = success(result);
        until(&mut client, |client| {
            client.connection.stats().hydration_bytes > 0
        })
        .await;
        assert!(client.batches.is_empty(), "publication escaped hydration");
        assert_eq!(units(&held.data.session.title), "before snapshot");
        assert_eq!(held.data.watermark.seq, Some(0));
        client.hold = false;
        for ordinal in [read_ordinal, first_ordinal, consent_ordinal, second_ordinal] {
            client.consume(ordinal);
        }
        hydrate(&mut client, &sub, &units(&held.data.source_epoch));
        until(&mut client, |client| renamed(client, &sub).len() == 2).await;
        assert_eq!(
            renamed(&client, &sub),
            vec![
                (session.into(), 1, "first publication".into()),
                (session.into(), 2, "second publication".into())
            ]
        );
        let latest: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope(session),
                    snapshot_request(session),
                )
                .await,
        );
        assert_eq!(latest.data.watermark.seq, Some(2));
        assert_eq!(units(&latest.data.session.title), "second publication");
        assert!(latest.data.messages.items.is_empty());
        let consent: v5::TelemetryConsentGetResult = success(
            client
                .call("telemetry.consent.get", machine(), Vec::new())
                .await,
        );
        assert!(consent.data.consent.unwrap().enabled);
        assert!(client.events.is_empty(), "a request settled more than once");
        assert!(client.resyncs.is_empty());
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn colliding_request_ids_on_two_connections_keep_results_and_subscriptions_isolated() {
    bounded(async {
        let sessions = ["ses_wire_peer_a", "ses_wire_peer_b"];
        for session in sessions {
            insert_session(session, "/project", None).await;
        }
        let server = start(
            services(LocalAuth::with_password("secret"), true),
            standard().unwrap(),
        )
        .await;
        let mut owner = open(server.address()).await;
        let mut peer = open(server.address()).await;
        assert_ne!(owner.epoch, peer.epoch);
        let left = owner
            .send(
                "session.snapshot",
                session_scope(sessions[0]),
                snapshot_request(sessions[0]),
            )
            .await;
        let right = peer
            .send(
                "session.snapshot",
                session_scope(sessions[1]),
                snapshot_request(sessions[1]),
            )
            .await;
        assert_eq!(left, right);
        let (left, right) = futures_util::join!(owner.settle(&left), peer.settle(&right));
        let left: v5::SessionSnapshotResult = success(left);
        let right: v5::SessionSnapshotResult = success(right);
        assert_eq!(units(&left.data.session.id), sessions[0]);
        assert_eq!(units(&right.data.session.id), sessions[1]);
        let own_sub = subscribe(&mut owner, sessions[0]).await;
        let peer_sub = subscribe(&mut peer, sessions[1]).await;
        assert_ne!(own_sub, peer_sub);
        let denied = rejected(
            peer.call(
                "event.unsubscribe",
                global(),
                v5::EventUnsubscribeRequest {
                    subscription_id: own_sub.clone(),
                }
                .encode_to_vec(),
            )
            .await,
        );
        assert_eq!(denied.type_name, v5::InvalidRequestError::full_name());
        let error = v5::InvalidRequestError::decode(denied.payload.as_slice()).unwrap();
        assert_eq!(units(&error.message), "unknown subscription");
        let left = owner
            .send(
                "session.rename",
                session_scope(sessions[0]),
                rename_request(sessions[0], "owner title"),
            )
            .await;
        let right = peer
            .send(
                "session.rename",
                session_scope(sessions[1]),
                rename_request(sessions[1], "peer title"),
            )
            .await;
        let (left, right) = futures_util::join!(owner.settle(&left), peer.settle(&right));
        let _: v5::SessionRenameResult = success(left);
        let _: v5::SessionRenameResult = success(right);
        futures_util::join!(
            until(&mut owner, |client| renamed(client, &own_sub).len() == 1),
            until(&mut peer, |client| renamed(client, &peer_sub).len() == 1)
        );
        assert_eq!(
            renamed(&owner, &own_sub),
            vec![(sessions[0].into(), 0, "owner title".into())]
        );
        assert_eq!(
            renamed(&peer, &peer_sub),
            vec![(sessions[1].into(), 0, "peer title".into())]
        );
        assert!(
            owner
                .batches
                .iter()
                .all(|batch| batch.subscription_id == own_sub)
        );
        assert!(
            peer.batches
                .iter()
                .all(|batch| batch.subscription_id == peer_sub)
        );
        assert!(owner.ended.is_empty() && peer.ended.is_empty());
        assert!(owner.events.is_empty() && peer.events.is_empty());
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn concurrent_request_id_reuse_closes_only_its_connection_before_second_dispatch() {
    bounded(async {
        let session = "ses_wire_duplicate";
        insert_session(session, "/project", None).await;
        let rename = operation("session.rename").operation_id;
        let (invoked, invocations) = async_channel::unbounded();
        let mut dispatcher = standard().unwrap();
        dispatcher.observe_local_invocations(move |request| {
            if request.operation_id == rename {
                let _ = invoked.try_send(request.request_id.clone());
            }
        });
        let server = start(
            services(LocalAuth::with_password("secret"), true),
            dispatcher,
        )
        .await;
        let mut owner = open(server.address()).await;
        let mut peer = open(server.address()).await;
        let sub = subscribe(&mut peer, session).await;
        let (started, wait) = oneshot::channel();
        let (release, gate) = async_channel::bounded::<()>(1);
        let writer = world()
            .store
            .submit(move |_| {
                started.send(()).unwrap();
                gate.recv_blocking().unwrap();
                Ok(())
            })
            .unwrap();
        wait.await.unwrap();
        let request = owner
            .send(
                "session.rename",
                session_scope(session),
                rename_request(session, "first dispatch"),
            )
            .await;
        assert_eq!(invocations.recv().await, Ok(request.clone()));
        owner
            .socket
            .send_binary(
                &v5::Frame {
                    revision: 5,
                    connection_epoch: Some(owner.epoch.clone()),
                    ledger: Some(v5::LedgerClass::Normal as i32),
                    delivery_ordinal: Some(2),
                    tiny_consumed_through: None,
                    body: Some(v5::frame::Body::Request(v5::Request {
                        request_id: request,
                        operation_id: rename,
                        scope: session_scope(session),
                        payload: rename_request(session, "duplicate must not dispatch"),
                    })),
                }
                .encode_to_vec(),
            )
            .await;
        assert_eq!(owner.closed().await, (1002, "malformed".into()));
        release.try_send(()).unwrap();
        writer.await.unwrap();
        until(&mut peer, |client| renamed(client, &sub).len() == 1).await;
        let result: v5::SessionSnapshotResult = success(
            peer.call(
                "session.snapshot",
                session_scope(session),
                snapshot_request(session),
            )
            .await,
        );
        assert_eq!(units(&result.data.session.title), "first dispatch");
        assert_eq!(result.data.watermark.seq, Some(0));
        assert_eq!(
            renamed(&peer, &sub),
            vec![(session.into(), 0, "first dispatch".into())]
        );
        assert!(peer.close.is_none());
        server.shutdown().await.unwrap();
    })
    .await;
}

#[compio::test]
async fn source_epoch_replacement_resyncs_a_stale_snapshot_without_delivering_stale_events() {
    bounded(async {
        let session = "ses_wire_epoch";
        insert_session(session, "/project", None).await;
        let server = start(
            services(LocalAuth::with_password("secret"), true),
            standard().unwrap(),
        )
        .await;
        let mut previous = open(server.address()).await;
        let _old_sub = subscribe(&mut previous, session).await;
        rename(&mut previous, session, "old source").await;
        let old: v5::SessionSnapshotResult = success(
            previous
                .call(
                    "session.snapshot",
                    session_scope(session),
                    snapshot_request(session),
                )
                .await,
        );
        let old_epoch = previous.epoch.clone();
        server.shutdown().await.unwrap();
        assert_eq!(previous.closed().await.0, 1012);

        let mut replacement = services(LocalAuth::with_password("secret"), true);
        replacement.identity.source_epoch = "replacement-source".into();
        let server = start(replacement, standard().unwrap()).await;
        let mut client = open(server.address()).await;
        assert_ne!(client.epoch, old_epoch);
        assert_ne!(client.source_epoch, units(&old.data.source_epoch));
        let sub = subscribe(&mut client, session).await;
        client.connection.begin_hydration(&sub).unwrap();
        rename(&mut client, session, "new source during stale read").await;
        until(&mut client, |client| {
            client.connection.stats().hydration_bytes > 0
        })
        .await;
        hydrate(&mut client, &sub, &units(&old.data.source_epoch));
        assert!(
            client.batches.is_empty(),
            "mismatched epoch events reached the projection"
        );
        assert_eq!(client.resyncs.len(), 1);
        assert_eq!(client.resyncs[0].scope, session_scope(session));
        assert_eq!(client.resyncs[0].source_epoch, "replacement-source");
        assert_eq!(client.resyncs[0].message_id, None);
        client.connection.begin_hydration(&sub).unwrap();
        let canonical: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope(session),
                    snapshot_request(session),
                )
                .await,
        );
        hydrate(&mut client, &sub, &units(&canonical.data.source_epoch));
        assert_eq!(
            units(&canonical.data.session.title),
            "new source during stale read"
        );
        assert_eq!(canonical.data.watermark.seq, Some(1));
        assert!(canonical.data.messages.items.is_empty());
        rename(&mut client, session, "fresh after canonical reload").await;
        until(&mut client, |client| renamed(client, &sub).len() == 1).await;
        assert_eq!(
            renamed(&client, &sub),
            vec![(session.into(), 2, "fresh after canonical reload".into())]
        );
        assert_eq!(client.resyncs.len(), 1);
        assert!(client.close.is_none());
        assert!(
            world()
                .core
                .sessions
                .pending_list(&ycoding_core::ycoding_schema::session::Id::new(session).unwrap())
                .unwrap()
                .is_empty()
        );
        assert!(script(session).requests().is_empty());
        server.shutdown().await.unwrap();
    })
    .await;
}

fn prompt_request(session: &str, words: &str) -> Vec<u8> {
    v5::SessionPromptRequest {
        params: v5::SessionPromptRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionPromptRequestPayload {
            text: text(words),
            ..Default::default()
        },
    }
    .encode_to_vec()
}

#[compio::test]
async fn three_prompts_in_flight_on_one_connection_are_admitted_in_order_without_holding_another_session()
 {
    async fn expect_refusal(client: &mut Client, id: &str) {
        let error = rejected(client.settle(id).await);
        assert_eq!(error.type_name, v5::InvalidRequestError::full_name());
        let error = v5::InvalidRequestError::decode(error.payload.as_slice()).unwrap();
        assert_eq!(units(&error.message), "refused");
    }

    bounded(async {
        let ordered = "ses_wire_order";
        let sibling = "ses_wire_other";
        for session in [ordered, sibling] {
            insert_session(session, "/project", None).await;
        }
        let (entered, started) = async_channel::unbounded();
        let (release, released) = see::sync::channel(false);
        let mut dispatcher = Dispatcher::new(OPERATIONS.clone());
        dispatcher
            .handle(
                "session.prompt",
                move |invocation, request: v5::SessionPromptRequest| {
                    let entered = entered.clone();
                    let mut released = released.clone();
                    async move {
                        invocation.session(&request.params.session_id)?;
                        let words = units(&request.payload.text);
                        let _ = entered.try_send(words.clone());
                        if words == "one" {
                            let _ = released.wait_for(|value| *value).await.unwrap();
                        }
                        Err::<v5::SessionPromptResult, _>(Failure::Invalid("refused".into()))
                    }
                },
            )
            .unwrap();
        let server = start(
            services(LocalAuth::with_password("secret"), true),
            dispatcher,
        )
        .await;
        let mut client = open(server.address()).await;
        let mut sent = Vec::new();
        for (session, words) in [
            (ordered, "one"),
            (ordered, "two"),
            (ordered, "three"),
            (sibling, "other"),
        ] {
            sent.push(
                client
                    .send(
                        "session.prompt",
                        session_scope(session),
                        prompt_request(session, words),
                    )
                    .await,
            );
        }
        let first = timeout(Duration::from_secs(10), async {
            expect_refusal(&mut client, &sent[3]).await;
            [started.recv().await.unwrap(), started.recv().await.unwrap()]
        })
        .await
        .expect("another Session waited for the held prompt");
        assert!(first.contains(&"one".to_string()) && first.contains(&"other".to_string()));
        assert!(started.is_empty(), "a later prompt overtook the held one");
        let _ = release.send_replace(true);
        for id in &sent[..3] {
            expect_refusal(&mut client, id).await;
        }
        assert_eq!(started.recv().await.unwrap(), "two");
        assert_eq!(started.recv().await.unwrap(), "three");
        assert!(started.is_empty());
        assert!(client.close.is_none());
        server.shutdown().await.unwrap();
    })
    .await;
}
