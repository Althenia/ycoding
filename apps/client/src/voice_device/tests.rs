use super::*;
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct ManualAudio {
    pcm: VecDeque<[i16; FRAME_SAMPLES]>,
    pending: Vec<Vec<i16>>,
    played: u64,
    interrupted: usize,
    muted: bool,
    lost: bool,
}

impl Device for ManualAudio {
    fn mute(&mut self, muted: bool) {
        self.muted = muted;
        self.pcm.clear();
    }

    fn read(&mut self) -> Option<[i16; FRAME_SAMPLES]> {
        self.pcm.pop_front()
    }

    fn play(&mut self, samples: &[i16]) -> bool {
        self.pending.push(samples.to_vec());
        true
    }

    fn played(&self) -> u64 {
        self.played
    }

    fn interrupt(&mut self) -> u64 {
        self.pending.clear();
        self.interrupted += 1;
        std::mem::take(&mut self.played)
    }

    fn running(&self) -> bool {
        !self.lost
    }
}

#[derive(Default, Clone)]
struct ManualLink(Rc<RefCell<Vec<VoiceCommand>>>);

impl Link for ManualLink {
    fn send(&self, command: VoiceCommand) -> Result<(), String> {
        self.0.borrow_mut().push(command);
        Ok(())
    }

    async fn recv(&mut self) -> Result<Option<VoiceEvent>, String> {
        std::future::pending().await
    }
}

fn response(id: &str, sample: i16, len: usize) -> VoiceEvent {
    VoiceEvent::Audio {
        output_id: id.into(),
        pcm: sample.to_le_bytes().repeat(len),
    }
}

#[test]
fn interrupt_reports_only_device_played_samples_and_rejects_stale_audio() {
    let mut audio = ManualAudio::default();
    let link = ManualLink::default();
    let mut session = Live::default();
    for _ in 0..3 {
        session
            .event(&mut audio, &link, response("first", -902, 480))
            .unwrap();
    }
    assert!(audio.pending == vec![vec![-902; 480]; 3]);
    audio.played = 480;
    session.interrupt(&mut audio, &link).unwrap();
    session.interrupt(&mut audio, &link).unwrap();
    assert_eq!(audio.interrupted, 1);
    assert!(audio.pending.is_empty());
    assert!(
        matches!(link.0.borrow().as_slice(), [VoiceCommand::Interrupt { output_id, played_samples: 480 }] if output_id == "first")
    );

    session
        .event(&mut audio, &link, response("first", 7, 480))
        .unwrap();
    session
        .event(&mut audio, &link, response("second", 3210, 170))
        .unwrap();
    assert!(audio.pending == vec![vec![3210; 170]]);
}

#[test]
fn interleaved_segments_keep_a_cumulative_cursor_for_each_output_id() {
    let mut audio = ManualAudio::default();
    let link = ManualLink::default();
    let mut session = Live::default();
    for event in [
        response("a", 7, 480),
        response("b", 8, 200),
        response("a", 9, 480),
    ] {
        session.event(&mut audio, &link, event).unwrap();
    }
    audio.played = 680;
    session.interrupt(&mut audio, &link).unwrap();
    assert!(
        matches!(link.0.borrow().as_slice(), [VoiceCommand::Interrupt { output_id, played_samples: 480 }] if output_id == "a")
    );
}

#[test]
fn drained_output_stays_interruptible_without_sticking_on_speaking() {
    let mut audio = ManualAudio::default();
    let link = ManualLink::default();
    let mut session = Live::default();
    let status = VoiceEvent::Status(VoiceStatus::Speaking);
    session.event(&mut audio, &link, status).unwrap();
    session
        .event(&mut audio, &link, response("a", 900, FRAME_SAMPLES))
        .unwrap();
    assert_eq!(session.state(&audio), State::Speaking);
    audio.played = FRAME_SAMPLES as u64;
    audio.pcm.push_back([300; FRAME_SAMPLES]);
    session.tick(&mut audio, &link).unwrap();
    assert_eq!(session.state(&audio), State::Listening);
    let status = VoiceEvent::Status(VoiceStatus::Interrupted);
    session.event(&mut audio, &link, status).unwrap();
    session
        .event(&mut audio, &link, response("a", 700, FRAME_SAMPLES))
        .unwrap();
    assert!(audio.pending.is_empty());
    assert!(matches!(
        link.0.borrow().as_slice(),
        [VoiceCommand::Audio(_), VoiceCommand::Interrupt { output_id, played_samples: 480 }] if output_id == "a"
    ));
}

#[test]
fn pcm_is_exact_and_muting_flushes_input_but_not_playback() {
    let mut audio = ManualAudio::default();
    let link = ManualLink::default();
    let mut session = Live::default();
    audio.pcm.push_back([-2345; FRAME_SAMPLES]);
    session.tick(&mut audio, &link).unwrap();
    session
        .event(&mut audio, &link, response("second", 3210, 480))
        .unwrap();
    audio.pcm.push_back([1234; FRAME_SAMPLES]);
    session.mute(&mut audio, &link, true).unwrap();
    assert!(audio.muted);
    assert_eq!(session.state(&audio), State::Muted);
    assert_eq!(audio.pending.len(), 1);
    session.tick(&mut audio, &link).unwrap();
    session.mute(&mut audio, &link, false).unwrap();
    assert!(
        matches!(link.0.borrow().as_slice(), [VoiceCommand::Audio(pcm), VoiceCommand::Mute(true), VoiceCommand::Mute(false)] if *pcm == (-2345_i16).to_le_bytes().repeat(FRAME_SAMPLES))
    );
}

#[test]
fn sustained_echo_cancelled_input_barges_in_before_forwarding_the_trigger_frame() {
    let mut audio = ManualAudio::default();
    let link = ManualLink::default();
    let mut session = Live::default();
    session
        .event(&mut audio, &link, response("first", 7, 480))
        .unwrap();
    for level in [30, 4000, 30, 4000, -4000, 4000] {
        audio.pcm.push_back([level; FRAME_SAMPLES]);
        session.tick(&mut audio, &link).unwrap();
    }
    let commands = link.0.borrow();
    assert_eq!(commands.len(), 7);
    assert!(
        matches!(&commands[5], VoiceCommand::Interrupt { output_id, played_samples: 0 } if output_id == "first")
    );
    assert!(matches!(&commands[6], VoiceCommand::Audio(_)));
    assert!(audio.pending.is_empty());
}

#[test]
fn loss_fails_without_sending_queued_capture_and_new_device_can_restart() {
    let mut audio = ManualAudio {
        lost: true,
        ..ManualAudio::default()
    };
    audio.pcm.push_back([100; FRAME_SAMPLES]);
    let link = ManualLink::default();
    let mut session = Live::default();
    assert_eq!(session.tick(&mut audio, &link).unwrap_err(), DEVICE_LOST);
    assert!(link.0.borrow().is_empty());

    let mut restarted = ManualAudio::default();
    restarted.pcm.push_back([800; FRAME_SAMPLES]);
    Live::default().tick(&mut restarted, &link).unwrap();
    assert!(matches!(link.0.borrow().as_slice(), [VoiceCommand::Audio(pcm)] if pcm.len() == 960));
}

#[test]
fn output_overflow_fails_instead_of_queueing_unbounded_audio() {
    let mut audio = ManualAudio::default();
    let link = ManualLink::default();
    let mut session = Live::default();
    for _ in 0..PLAYBACK_FRAMES {
        session
            .event(&mut audio, &link, response("first", 7, 480))
            .unwrap();
    }
    assert_eq!(
        session
            .event(&mut audio, &link, response("first", 7, 480))
            .unwrap_err(),
        PLAYBACK_FULL
    );
    assert_eq!(audio.pending.len(), DEVICE_BUFFERS);
}

#[compio::test]
async fn controls_and_cancellation_flow_through_the_device_loop() {
    let (controls, input) = async_channel::bounded(4);
    let (stop, stopped) = async_channel::bounded(1);
    let (states, updates) = async_channel::bounded(4);
    let publisher = Publish {
        states,
        drain: updates.clone(),
    };
    let mut device = ManualAudio::default();
    let mut link = ManualLink::default();
    let (result, ()) = futures_util::join!(
        drive(&mut device, &mut link, input, &stopped, &publisher),
        async {
            assert_eq!(updates.recv().await.unwrap(), State::Listening);
            controls.send(Control::Mute(true)).await.unwrap();
            assert_eq!(updates.recv().await.unwrap(), State::Muted);
            controls.send(Control::Interrupt).await.unwrap();
            controls.send(Control::Mute(false)).await.unwrap();
            assert_eq!(updates.recv().await.unwrap(), State::Listening);
            stop.close();
        }
    );
    assert_eq!(result, Ok(()));
    assert_eq!(device.interrupted, 0);
    assert!(matches!(
        link.0.borrow().as_slice(),
        [VoiceCommand::Mute(true), VoiceCommand::Mute(false)]
    ));
}

#[compio::test]
async fn native_device_pcm_and_controls_cross_the_real_client_transport_for_both_providers() {
    use ycoding_moq::{Incoming, Options, TrackEvent, TrackReceiver};
    use ycoding_protocol::{
        OPERATIONS,
        connection::{Budgets, Config, Connection},
        decode_strict, limits, v5,
        v5::voice_packet::Body,
        voice::{Direction, decode, encode},
    };
    use ycoding_schema::voice::VoiceStart;

    async fn packet(track: &mut TrackReceiver) -> v5::VoicePacket {
        let Some(TrackEvent::Frame { payload, .. }) = track.recv().await else {
            panic!("expected a voice input packet");
        };
        decode(&payload, Direction::In).unwrap()
    }

    compio::time::timeout(Duration::from_secs(10), async {
        for (provider, wire_provider, epoch) in [
            (Provider::GeminiLive, v5::VoiceProvider::GeminiLive, "gemini-epoch"),
            (Provider::OpenAIRealtime, v5::VoiceProvider::OpenAiRealtime, "openai-epoch"),
        ] {
            let (local, mut server) = crate::tests::carrier_pair(Options::new(limits::CLIENT_FRAME_BYTES)).await;
            let mut protocol = Connection::new(Config {
                local_role: v5::PeerRole::Server,
                peer_role: v5::PeerRole::LocalClient,
                source_epoch: "device-test-source".into(),
                connection_epoch: "device-test-connection".into(),
                budgets: Budgets::default(),
                authorized_sessions: Default::default(),
                authorized_workspaces: Default::default(),
                reservation: None,
                event_types: Default::default(),
                tracks: true,
            }, OPERATIONS.clone(), 0).unwrap();
            let requests = server.take_track_requests().unwrap();
            let (checked, keep_alive) = futures_channel::oneshot::channel();
            futures_util::join!(
                async {
                    let client = Client::from_carrier(local, url::Url::parse("http://127.0.0.1/").unwrap(), "device-test-source".into(), "device-test".into(), 42).await.unwrap();
                    let mut link = Transport(client.start_voice(VoiceStart { session_id: "ses_voice_device".into(), provider, client_epoch: epoch.into(), options: Default::default() }).await.unwrap());
                    let mut device = ManualAudio::default();
                    let mut live = Live::default();
                    device.pcm.push_back([-902; FRAME_SAMPLES]);
                    live.tick(&mut device, &link).unwrap();
                    let first = link_event(&mut link).await;
                    live.event(&mut device, &link, first).unwrap();
                    assert!(device.pending == vec![vec![1234; FRAME_SAMPLES]]);
                    let second = link_event(&mut link).await;
                    live.event(&mut device, &link, second).unwrap();
                    device.played = FRAME_SAMPLES as u64;
                    live.interrupt(&mut device, &link).unwrap();
                    assert!(device.pending.is_empty());
                    live.mute(&mut device, &link, true).unwrap();
                    link.send(VoiceCommand::Stop).unwrap();
                    keep_alive.await.unwrap();
                },
                async {
                    let Incoming::Frame(hello) = server.recv().await else { panic!("missing Hello") };
                    let admission = protocol.admit_incoming(hello.len() as u64).unwrap();
                    protocol.accept_incoming(&admission, decode_strict(&hello).unwrap(), 0).unwrap();
                    while let Some(handoff) = protocol.prepare_handoff(0) {
                        use prost::Message;
                        let ready = handoff.frame().encode_to_vec();
                        protocol.handoff(handoff, ready.len() as u64, 0).unwrap();
                        assert!(server.send(ready));
                    }
                    let request = requests.recv().await.unwrap();
                    assert_eq!(request.track(), format!("voice/v1/{epoch}/out"));
                    let output = request.accept(1);
                    let mut input = server.subscribe_track(format!("voice/v1/{epoch}/in")).unwrap();
                    let start = packet(&mut input).await;
                    assert_eq!((start.client_epoch.as_str(), start.conversation_id.as_str(), start.sequence), (epoch, "", 1));
                    assert!(matches!(start.body, Some(Body::Start(start)) if start.session_id == "ses_voice_device" && start.provider == wire_provider as i32));
                    let send = |epoch: &str, sequence, body| {
                        assert!(output.send(encode(&v5::VoicePacket {
                            client_epoch: epoch.into(), sequence, conversation_id: "conversation".into(), body: Some(body),
                        }, Direction::Out).unwrap()));
                    };
                    let pcm = || Body::Audio(v5::VoiceAudio { pcm: 1234_i16.to_le_bytes().repeat(FRAME_SAMPLES), output_id: Some("output".into()) });
                    send(epoch, 1, Body::Ready(v5::Empty {}));
                    send("stale-epoch", 2, Body::Audio(v5::VoiceAudio { pcm: 7_i16.to_le_bytes().repeat(FRAME_SAMPLES), output_id: Some("stale-output".into()) }));
                    send(epoch, 2, pcm());
                    send(epoch, 2, Body::End(v5::Empty {}));
                    send(epoch, 3, pcm());
                    for sequence in 2..=5 {
                        let command = packet(&mut input).await;
                        assert_eq!((command.client_epoch.as_str(), command.conversation_id.as_str(), command.sequence), (epoch, "conversation", sequence));
                        match (sequence, command.body.unwrap()) {
                            (2, Body::Audio(audio)) => assert!(audio.pcm == (-902_i16).to_le_bytes().repeat(FRAME_SAMPLES)),
                            (3, Body::Interrupt(value)) => assert_eq!((value.output_id.as_str(), value.played_samples), ("output", 480)),
                            (4, Body::Muted(true)) | (5, Body::Stop(_)) => {},
                            _ => panic!("unexpected voice input command"),
                        }
                    }
                    checked.send(()).unwrap();
                }
            );
        }
    }).await.unwrap();
}

#[compio::test]
async fn check_voice_refuses_missing_named_profile_before_capture_and_recovers_for_both_providers()
{
    use ycoding_moq::{Incoming, Options, TrackEvent, TrackReceiver};
    use ycoding_protocol::{
        OPERATIONS,
        connection::{Budgets, Config, Connection},
        decode_strict, limits, v5,
        v5::voice_packet::Body,
        voice::{Direction, decode, encode},
    };
    use ycoding_schema::voice::VoiceStart;

    async fn packet(track: &mut TrackReceiver) -> v5::VoicePacket {
        let Some(TrackEvent::Frame { payload, .. }) = track.recv().await else {
            panic!("expected a voice input packet");
        };
        decode(&payload, Direction::In).unwrap()
    }

    compio::time::timeout(Duration::from_secs(10), async {
        for (provider, wire_provider, profile, refused_epoch, ok_epoch, start_epoch) in [
            (
                Provider::GeminiLive,
                v5::VoiceProvider::GeminiLive,
                "studio",
                "gemini-check-refused",
                "gemini-check-ok",
                "gemini-start-ok",
            ),
            (
                Provider::OpenAIRealtime,
                v5::VoiceProvider::OpenAiRealtime,
                "work",
                "openai-check-refused",
                "openai-check-ok",
                "openai-start-ok",
            ),
        ] {
            let (local, mut server) =
                crate::tests::carrier_pair(Options::new(limits::CLIENT_FRAME_BYTES)).await;
            let mut protocol = Connection::new(
                Config {
                    local_role: v5::PeerRole::Server,
                    peer_role: v5::PeerRole::LocalClient,
                    source_epoch: "device-test-source".into(),
                    connection_epoch: "device-test-connection".into(),
                    budgets: Budgets::default(),
                    authorized_sessions: Default::default(),
                    authorized_workspaces: Default::default(),
                    reservation: None,
                    event_types: Default::default(),
                    tracks: true,
                },
                OPERATIONS.clone(),
                0,
            )
            .unwrap();
            let requests = server.take_track_requests().unwrap();
            let (done, keep_alive) = futures_channel::oneshot::channel();
            futures_util::join!(
                async {
                    let client = Client::from_carrier(
                        local,
                        url::Url::parse("http://127.0.0.1/").unwrap(),
                        "device-test-source".into(),
                        "device-test".into(),
                        42,
                    )
                    .await
                    .unwrap();
                    let request = |epoch: &str| VoiceStart {
                        session_id: "ses_voice_device".into(),
                        provider,
                        client_epoch: epoch.into(),
                        options: VoiceOptions {
                            profile: Some(profile.into()),
                            ..Default::default()
                        },
                    };
                    let mut device = ManualAudio::default();
                    let mut live = Live::default();
                    let refused = client.check_voice(request(refused_epoch)).await;
                    assert!(
                        matches!(refused, Err(crate::Error::Transport("voice unavailable"))),
                        "{provider:?} refused with {refused:?}"
                    );
                    assert!(device.pending.is_empty() && device.interrupted == 0);
                    client.check_voice(request(ok_epoch)).await.unwrap();
                    let link = Transport(client.start_voice(request(start_epoch)).await.unwrap());
                    device.pcm.push_back([-902; FRAME_SAMPLES]);
                    live.tick(&mut device, &link).unwrap();
                    link.send(VoiceCommand::Stop).unwrap();
                    keep_alive.await.unwrap();
                },
                async {
                    let Incoming::Frame(hello) = server.recv().await else {
                        panic!("missing Hello")
                    };
                    let admission = protocol.admit_incoming(hello.len() as u64).unwrap();
                    protocol
                        .accept_incoming(&admission, decode_strict(&hello).unwrap(), 0)
                        .unwrap();
                    while let Some(handoff) = protocol.prepare_handoff(0) {
                        use prost::Message;
                        let ready = handoff.frame().encode_to_vec();
                        protocol.handoff(handoff, ready.len() as u64, 0).unwrap();
                        assert!(server.send(ready));
                    }
                    let refused_req = requests.recv().await.unwrap();
                    assert_eq!(refused_req.track(), format!("voice/v1/{refused_epoch}/out"));
                    let refused_out = refused_req.accept(1);
                    let mut refused_in = server
                        .subscribe_track(format!("voice/v1/{refused_epoch}/in"))
                        .unwrap();
                    let check_start = packet(&mut refused_in).await;
                    assert!(matches!(
                        check_start.body,
                        Some(Body::Start(start))
                            if start.session_id == "ses_voice_device"
                                && start.provider == wire_provider as i32
                                && start.check == Some(true)
                                && start.profile.as_deref() == Some(profile)
                    ));
                    assert!(
                        refused_out.send(
                            encode(
                                &v5::VoicePacket {
                                    client_epoch: refused_epoch.into(),
                                    sequence: 1,
                                    conversation_id: String::new(),
                                    body: Some(Body::Error(v5::VoiceError::Unavailable as i32)),
                                },
                                Direction::Out,
                            )
                            .unwrap()
                        )
                    );

                    let ok_req = requests.recv().await.unwrap();
                    assert_eq!(ok_req.track(), format!("voice/v1/{ok_epoch}/out"));
                    let ok_out = ok_req.accept(1);
                    let mut ok_in = server
                        .subscribe_track(format!("voice/v1/{ok_epoch}/in"))
                        .unwrap();
                    let ok_start = packet(&mut ok_in).await;
                    assert!(matches!(
                        ok_start.body,
                        Some(Body::Start(start))
                            if start.session_id == "ses_voice_device"
                                && start.provider == wire_provider as i32
                                && start.check == Some(true)
                                && start.profile.as_deref() == Some(profile)
                    ));
                    for (sequence, body) in
                        [(1, Body::Ready(v5::Empty {})), (2, Body::End(v5::Empty {}))]
                    {
                        assert!(
                            ok_out.send(
                                encode(
                                    &v5::VoicePacket {
                                        client_epoch: ok_epoch.into(),
                                        sequence,
                                        conversation_id: "check-ok".into(),
                                        body: Some(body),
                                    },
                                    Direction::Out,
                                )
                                .unwrap()
                            )
                        );
                    }

                    let start_req = requests.recv().await.unwrap();
                    assert_eq!(start_req.track(), format!("voice/v1/{start_epoch}/out"));
                    let start_out = start_req.accept(1);
                    let mut start_in = server
                        .subscribe_track(format!("voice/v1/{start_epoch}/in"))
                        .unwrap();
                    let live_start = packet(&mut start_in).await;
                    assert!(matches!(
                        live_start.body,
                        Some(Body::Start(start))
                            if start.session_id == "ses_voice_device"
                                && start.provider == wire_provider as i32
                                && start.check.is_none()
                                && start.profile.as_deref() == Some(profile)
                    ));
                    assert!(
                        start_out.send(
                            encode(
                                &v5::VoicePacket {
                                    client_epoch: start_epoch.into(),
                                    sequence: 1,
                                    conversation_id: "conversation".into(),
                                    body: Some(Body::Ready(v5::Empty {})),
                                },
                                Direction::Out,
                            )
                            .unwrap()
                        )
                    );
                    let audio = packet(&mut start_in).await;
                    assert!(matches!(audio.body, Some(Body::Audio(_))));
                    let stop = packet(&mut start_in).await;
                    assert!(matches!(stop.body, Some(Body::Stop(_))));
                    done.send(()).unwrap();
                }
            );
        }
    })
    .await
    .unwrap();
}

async fn link_event(link: &mut Transport) -> VoiceEvent {
    link.recv().await.unwrap().unwrap()
}

#[test]
fn voice_device_preview_level_follows_the_played_samples() {
    assert_eq!(super::envelope_level(&[]), 0.0);
    assert_eq!(super::envelope_level(&[0; 480]), 0.0);
    let full = super::envelope_level(&[i16::MAX; 480]);
    let half = super::envelope_level(&[i16::MAX / 2, -(i16::MAX / 2)].repeat(240));
    assert!((full - 1.0).abs() < 1e-3);
    assert!((half - 0.5).abs() < 1e-3);
}

#[test]
fn sessionless_preview_id_is_distinct_from_session_ids() {
    assert!(!super::SESSIONLESS_PREVIEW_ID.is_empty());
    assert!(!super::SESSIONLESS_PREVIEW_ID.starts_with("ses_"));
    assert!(
        ycoding_schema::session::Id::new(super::SESSIONLESS_PREVIEW_ID).is_err(),
        "sentinel must never collide with a real session ID"
    );
}
