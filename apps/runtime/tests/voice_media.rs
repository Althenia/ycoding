mod support;
use support::{Client, WAIT, services, start};
use ycoding_core::exec::timeout;
use ycoding_moq::{REQUEST_ERROR_NOT_SUPPORTED, TrackEvent};
use ycoding_runtime::{LocalAuth, standard};

#[compio::test]
async fn negotiation_refuses_voice_without_a_handler_but_keeps_control() {
    let server = start(services(LocalAuth::disabled(), false), standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let mut output = client
        .socket
        .carrier
        .subscribe_track("voice/v1/first/out")
        .unwrap();
    let event = timeout(WAIT, output.recv()).await.unwrap();
    assert!(
        matches!(
            event,
            Some(TrackEvent::Rejected {
                code: REQUEST_ERROR_NOT_SUPPORTED,
                ..
            })
        ),
        "unsupported voice must be scoped to its subscription"
    );
    assert!(client.established);
    let _: v5::HealthGetResult = success(client.call("health.get", machine(), vec![]).await);
    drop(client);
    server.shutdown().await.unwrap();
}

#[path = "support/voice.rs"]
mod echo;
#[path = "support/voice_remote.rs"]
mod remote;

use std::ops::Bound;
use support::{insert_session, machine, success, world};
use ycoding_core::{ycoding_schema::parse_json, ycoding_store::session::EventTable};
use ycoding_protocol::{
    v5::{self, voice_packet::Body},
    voice::{self, Direction},
};
use ycoding_runtime::voice_media::{VoiceEvent, VoiceProvider, VoiceStart, VoiceStatus};

fn start_options(epoch: &str) -> VoiceStart {
    VoiceStart {
        session_id: "ses_voice".into(),
        client_epoch: epoch.into(),
        provider: VoiceProvider::GeminiLive,
        options: Default::default(),
    }
}

async fn health(client: &ycoding_client::Client) {
    assert_ne!(
        client
            .call(
                "health.get",
                ycoding_client::Scope::Machine,
                ycoding_client::from_json(parse_json("{}").unwrap())
            )
            .await
            .unwrap(),
        ycoding_client::Domain::Null
    );
}

async fn local(server: &ycoding_runtime::Server, ended: &async_channel::Receiver<String>) {
    let origin = format!("http://{}", server.address());
    let connect = || {
        ycoding_client::Client::connect(
            ycoding_client::Endpoint::explicit(&origin, Some("synthetic".into())).unwrap(),
        )
    };
    assert!(
        ycoding_client::Client::connect(ycoding_client::Endpoint::explicit(&origin, None).unwrap())
            .await
            .is_err()
    );
    let client = connect().await.unwrap();
    for index in 0..3 {
        let epoch = format!("native_{index}");
        let stream = timeout(WAIT, client.start_voice(start_options(&epoch)))
            .await
            .unwrap()
            .unwrap();
        stream.send_audio(&[37; 960]).unwrap();
        assert!(
            matches!(timeout(WAIT, stream.recv()).await.unwrap(),Some(VoiceEvent::Audio {output_id,pcm}) if output_id=="item" && pcm == [37;960])
        );
        assert!(matches!(
            timeout(WAIT, stream.recv()).await.unwrap(),
            Some(VoiceEvent::Status(VoiceStatus::Interrupted))
        ));
        stream.interrupt("old", 0).unwrap();
        stream.interrupt("item", 481).unwrap();
        stream.interrupt("item", 233).unwrap();
        stream.interrupt("item", 233).unwrap();
        assert!(matches!(
            timeout(WAIT, stream.recv()).await.unwrap(),
            Some(VoiceEvent::Status(VoiceStatus::Listening))
        ));
        for frame in [38, 39] {
            stream.send_audio(&[frame; 960]).unwrap();
            assert!(
                matches!(timeout(WAIT, stream.recv()).await.unwrap(), Some(VoiceEvent::Audio {output_id, pcm}) if output_id == "next" && pcm == [frame; 960])
            );
            stream.interrupt("item", 0).unwrap();
        }
        stream.interrupt("next", 961).unwrap();
        stream.interrupt("next", 713).unwrap();
        assert!(matches!(
            timeout(WAIT, stream.recv()).await.unwrap(),
            Some(VoiceEvent::Status(VoiceStatus::Listening))
        ));
        stream.mute(true).unwrap();
        assert!(matches!(
            timeout(WAIT, stream.recv()).await.unwrap(),
            Some(VoiceEvent::Status(VoiceStatus::Thinking))
        ));
        stream.send_audio(&[37; 960]).unwrap();
        stream.mute(false).unwrap();
        assert!(matches!(
            timeout(WAIT, stream.recv()).await.unwrap(),
            Some(VoiceEvent::Status(VoiceStatus::Listening))
        ));
        health(&client).await;
        stream.stop().unwrap();
        assert_eq!(timeout(WAIT, ended.recv()).await.unwrap().unwrap(), epoch);
        assert!(
            timeout(WAIT, client.start_voice(start_options(&epoch)))
                .await
                .unwrap()
                .is_err()
        );
        health(&client).await;
    }
    let stream = client.start_voice(start_options("lost")).await.unwrap();
    client.shutdown().await.unwrap();
    assert_eq!(timeout(WAIT, ended.recv()).await.unwrap().unwrap(), "lost");
    assert!(stream.send_audio(&[0; 960]).is_err());
    let next = connect().await.unwrap();
    assert!(next.start_voice(start_options("lost")).await.is_err());
    let stream = next.start_voice(start_options("reconnect")).await.unwrap();
    drop(stream);
    assert_eq!(
        timeout(WAIT, ended.recv()).await.unwrap().unwrap(),
        "reconnect"
    );
    health(&next).await;
    next.shutdown().await.unwrap();
}

async fn packet(track: &mut ycoding_moq::TrackReceiver) -> v5::VoicePacket {
    let Some(TrackEvent::Frame {
        subgroup: 0,
        payload,
    }) = timeout(WAIT, track.recv()).await.unwrap()
    else {
        panic!("voice packet missing")
    };
    voice::decode(&payload, Direction::Out).unwrap()
}

async fn faults(ended: &async_channel::Receiver<String>) {
    let server = start(services(LocalAuth::disabled(), true), standard().unwrap()).await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();
    let mut sibling = client
        .socket
        .carrier
        .subscribe_track("session/ses_voice/live")
        .unwrap();
    timeout(WAIT, sibling.take_accepted().unwrap())
        .await
        .unwrap()
        .unwrap();
    for index in 0..4 {
        let epoch = format!("raw_{index}");
        let mut out = client
            .socket
            .carrier
            .subscribe_track(format!("voice/v1/{epoch}/out"))
            .unwrap();
        let reverse = timeout(WAIT, client.socket.carrier.accept_track())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reverse.track(), format!("voice/v1/{epoch}/in"));
        let input = reverse.accept(1);
        let send = |sequence, epoch: &str, id: &str, body| {
            let packet = v5::VoicePacket {
                client_epoch: epoch.into(),
                conversation_id: id.into(),
                sequence,
                body: Some(body),
            };
            assert!(input.send(voice::encode(&packet, Direction::In).unwrap()));
        };
        let blocked = index == 3;
        send(
            1,
            &epoch,
            "",
            Body::Start(v5::VoiceStart {
                session_id: if blocked {
                    "ses_voice_blocked"
                } else {
                    "ses_voice"
                }
                .into(),
                provider: v5::VoiceProvider::GeminiLive as i32,
                ..Default::default()
            }),
        );
        let ready = packet(&mut out).await;
        assert!(matches!(ready.body, Some(Body::Ready(_))));
        let id = ready.conversation_id;
        if blocked {
            for seq in 2..=18 {
                send(seq, &epoch, &id, Body::Muted(true));
            }
        } else {
            send(20, "stale", &id, Body::Stop(v5::Empty {}));
            send(21, &epoch, "old", Body::Stop(v5::Empty {}));
            send(2, &epoch, &id, Body::Muted(true));
            send(2, &epoch, &id, Body::Stop(v5::Empty {}));
            send(3, &epoch, &id, Body::Muted(false));
            for expected in [v5::VoiceStatus::Thinking, v5::VoiceStatus::Listening] {
                assert!(
                    matches!(packet(&mut out).await.body,Some(Body::Status(status)) if status==expected as i32)
                );
            }
            let audio = || {
                Body::Audio(v5::VoiceAudio {
                    pcm: vec![37; 960],
                    output_id: None,
                })
            };
            let cut = |item: &str, played_samples| {
                Body::Interrupt(v5::VoiceInterrupt {
                    output_id: item.into(),
                    played_samples,
                })
            };
            send(4, &epoch, &id, audio());
            assert!(
                matches!(packet(&mut out).await.body, Some(Body::Audio(a)) if a.output_id.as_deref() == Some("item"))
            );
            assert!(
                matches!(packet(&mut out).await.body, Some(Body::Status(s)) if s == v5::VoiceStatus::Interrupted as i32)
            );
            send(5, &epoch, &id, cut("item", 481));
            send(6, &epoch, &id, cut("item", 233));
            assert!(
                matches!(packet(&mut out).await.body, Some(Body::Status(s)) if s == v5::VoiceStatus::Listening as i32)
            );
            for seq in [7, 9] {
                send(seq, &epoch, &id, audio());
                assert!(
                    matches!(packet(&mut out).await.body, Some(Body::Audio(a)) if a.output_id.as_deref() == Some("next"))
                );
                send(seq + 1, &epoch, &id, cut("item", 0));
            }
            send(100, "old", &id, cut("next", 0));
            send(101, &epoch, "old", cut("next", 0));
            send(9, &epoch, &id, cut("next", 0));
            send(11, &epoch, &id, cut("next", 713));
            assert!(
                matches!(packet(&mut out).await.body, Some(Body::Status(s)) if s == v5::VoiceStatus::Listening as i32)
            );
            assert!(input.send(vec![0; voice::PACKET_BYTES + 1]));
        }
        let expected = if blocked {
            v5::VoiceError::Overloaded
        } else {
            v5::VoiceError::Invalid
        };
        assert!(
            matches!(packet(&mut out).await.body,Some(Body::Error(code)) if code==expected as i32)
        );
        assert_eq!(timeout(WAIT, ended.recv()).await.unwrap().unwrap(), epoch);
        let _: v5::HealthGetResult = success(client.call("health.get", machine(), vec![]).await);
        assert!(
            world()
                .core
                .sessions
                .change(
                    &ycoding_core::ycoding_schema::session::Id::new("ses_voice").unwrap(),
                    ycoding_core::session::lifecycle::Change::Rename(
                        format!("Sibling {index}").into()
                    )
                )
                .await
                .unwrap()
        );
        assert!(matches!(
            timeout(WAIT, sibling.recv()).await.unwrap(),
            Some(TrackEvent::Frame { subgroup: 0, .. })
        ));
    }
    drop((sibling, client));
    server.shutdown().await.unwrap();
}

#[compio::test]
async fn authenticated_duplex_streams_are_isolated_and_ephemeral() {
    let log = support::runtime_log();
    let offset = log.len();
    insert_session("ses_voice", "/project", None).await;
    insert_session("ses_voice_blocked", "/project", None).await;
    let ended = echo::register(&world().core);
    let server = start(
        services(LocalAuth::with_password("synthetic"), true),
        standard().unwrap(),
    )
    .await;
    local(&server, &ended).await;
    server.shutdown().await.unwrap();
    faults(&ended).await;
    remote::exercise(&ended).await;
    assert!(ended.is_empty());
    assert!(!log.since(offset).contains("37, 37, 37, 37"));
    let events = world()
        .store
        .snapshot()
        .unwrap()
        .scan::<EventTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX)
        .unwrap();
    assert!(
        events
            .iter()
            .filter(|event| event
                .aggregate_id
                .as_str()
                .is_some_and(|id| id.starts_with("ses_voice")))
            .all(|event| event.type_.as_str() == Some("session.renamed.1"))
    );
}

#[compio::test]
async fn route_check_emits_ready_then_one_end_and_refusal_only_error() {
    use std::sync::Arc;
    use ycoding_moq::{PublishDoneCode, PublishDoneStatus};
    use ycoding_protocol::connection::Budgets;
    use ycoding_runtime::{
        Boxed, Identity, Services,
        voice_media::{VoiceContext, VoiceDuplex, VoiceError, VoiceHandler},
    };

    struct CheckProbe;
    impl VoiceHandler for CheckProbe {
        fn run(
            &self,
            _context: VoiceContext,
            start: VoiceStart,
            _stream: VoiceDuplex,
        ) -> Boxed<Result<(), VoiceError>> {
            assert!(start.options.check);
            let missing = start.options.profile.as_deref() == Some("missing");
            Box::pin(async move {
                if missing {
                    Err(VoiceError::Unavailable)
                } else {
                    Ok(())
                }
            })
        }
    }

    let fresh = support::fresh_world();
    fresh
        .core
        .register_voice_handler(Arc::new(CheckProbe))
        .unwrap();
    let server = start(
        Services {
            identity: Identity {
                version: "9.9.9-test".into(),
                pid: std::process::id() as u64,
                source_epoch: "source-epoch-test".into(),
            },
            auth: LocalAuth::disabled(),
            cors: Vec::new(),
            budgets: Budgets::default(),
            core: Some(fresh.core.clone()),
        },
        standard().unwrap(),
    )
    .await;
    let mut client = Client::open(server.address(), &[]).await.unwrap();

    for (provider, tag) in [
        (v5::VoiceProvider::GeminiLive, "gemini"),
        (v5::VoiceProvider::OpenAiRealtime, "openai"),
    ] {
        for (ok, profile, epoch) in [
            (true, "valid", format!("check_ok_{tag}")),
            (false, "missing", format!("check_refused_{tag}")),
        ] {
            let mut out = client
                .socket
                .carrier
                .subscribe_track(format!("voice/v1/{epoch}/out"))
                .unwrap();
            let reverse = timeout(WAIT, client.socket.carrier.accept_track())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reverse.track(), format!("voice/v1/{epoch}/in"));
            let input = reverse.accept(1);
            let start_packet = v5::VoicePacket {
                client_epoch: epoch.clone(),
                conversation_id: String::new(),
                sequence: 1,
                body: Some(Body::Start(v5::VoiceStart {
                    session_id: "ses_rich".into(),
                    provider: provider as i32,
                    profile: Some(profile.into()),
                    check: Some(true),
                    ..Default::default()
                })),
            };
            assert!(input.send(voice::encode(&start_packet, Direction::In).unwrap()));
            if ok {
                let ready = packet(&mut out).await;
                assert!(matches!(ready.body, Some(Body::Ready(_))));
                assert!(!ready.conversation_id.is_empty());
                let end = packet(&mut out).await;
                assert!(matches!(end.body, Some(Body::End(_))));
                assert_eq!(end.conversation_id, ready.conversation_id);
            } else {
                let refused = packet(&mut out).await;
                assert!(matches!(
                    refused.body,
                    Some(Body::Error(code)) if code == v5::VoiceError::Unavailable as i32
                ));
                assert!(refused.conversation_id.is_empty());
            }
            let closed = timeout(WAIT, out.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for TrackEnded for {epoch}"));
            assert!(
                matches!(
                    closed,
                    Some(TrackEvent::Done {
                        code: PublishDoneStatus::Known(PublishDoneCode::TrackEnded),
                        ..
                    })
                ),
                "expected TrackEnded immediately after terminal packet for {epoch}, got {closed:?}"
            );
        }
    }

    drop(client);
    server.shutdown().await.unwrap();
}
