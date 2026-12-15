use super::*;
use compio::io::{AsyncRead, AsyncWriteExt};
use compio::net::{TcpListener, TcpStream};
use compio_ws::WebSocketStream;
use compio_ws::tungstenite::{Message, client::IntoClientRequest};
use serde_json::{Value, json};

const MEETING: &str = "https://meet.google.com/abc-defg-hij";
const PREFIX: &str = "wss://audio.example.test/meet";
const LIST: &str = "GET /api/v1/bots?deduplication_key=attempt_1";
const POLL: &str = "GET /api/v1/bots/bot_123";
const LEAVE: &str = "POST /api/v1/bots/bot_123/leave";

#[test]
fn only_exact_meet_codes_and_urls_are_accepted() {
    for value in [MEETING, "abc-defg-hij"] {
        assert_eq!(meet_url(value).as_deref(), Some(MEETING));
    }
    for invalid in [
        "",
        "abc-def-ghi",
        "abc-deFg-hij",
        "abc-defg-hi1",
        "abc-defg-hij ",
        "https://meet.google.com.attendee.test/abc-defg-hij",
        "https://user@meet.google.com/abc-defg-hij",
        "https://meet.google.com:443/abc-defg-hij",
        "http://meet.google.com/abc-defg-hij",
        "https://meet.google.com/%61bc-defg-hij",
        "https://meet.google.com/abc-defg-hij?authuser=1",
        "https://meet.google.com/abc-defg-hij#x",
        "https://meet.google.com/xyz/../abc-defg-hij",
        "https://meet.google.com/abc-defg-hij/",
    ] {
        assert_eq!(meet_url(invalid), None);
    }
}

#[test]
fn private_api_and_callback_have_separate_authority() {
    let base = "http://127.0.0.1:8080";
    let config =
        |url: &str, callback: &str| Config::new(url.into(), "synthetic".into(), callback.into());
    assert!(config(base, PREFIX).unwrap().with_callback_port(0).is_err());
    for invalid in [
        "http://localhost:8080",
        "https://app.attendee.dev",
        "http://127.0.0.1:0",
        "http://127.0.0.1:8080/api",
        "http://127.0.0.1:8080@other.test",
    ] {
        assert!(config(invalid, PREFIX).is_err());
    }
    for invalid in [
        "ws://audio.example.test",
        "wss://user@audio.example.test",
        "wss://audio.example.test?key=1",
        "wss://audio.example.test/#x",
    ] {
        assert!(config(base, invalid).is_err());
    }
    assert!(Config::new(base.into(), "bad\r\nheader".into(), PREFIX.into()).is_err());
}

fn bot(state: &str) -> Value {
    json!({"id":"bot_123", "state":state, "meeting_url":MEETING,"deduplication_key":"attempt_1", "events":[]})
}

fn denied() -> Value {
    let mut value = bot("fatal_error");
    value["events"] = json!([{"type":"could_not_join", "sub_type":"meeting_join_request_denied"}]);
    value
}

pub(in crate::meeting) fn mixed() -> Value {
    json!({"bot_id":"bot_123","trigger":"realtime_audio.mixed", "data":{"chunk":"AID//wAA/38=", "sample_rate":16000,"timestamp_ms":1703123456789_u64}})
}

pub(in crate::meeting) struct Peer {
    listener: TcpListener,
    port: u16,
}

struct Fixture {
    peer: Peer,
    commands: Sender<Command>,
    events: Receiver<Event>,
    released: Receiver<()>,
}

impl std::ops::Deref for Fixture {
    type Target = Peer;

    fn deref(&self) -> &Peer {
        &self.peer
    }
}

pub(in crate::meeting) async fn peer() -> (Peer, Config) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = Config::new(
        format!("http://{}", listener.local_addr().unwrap()),
        "synthetic".into(),
        PREFIX.into(),
    )
    .unwrap()
    .with_callback_port(port)
    .unwrap();
    (Peer { listener, port }, config)
}

async fn start() -> (Fixture, impl Future<Output = Result<(), Error>> + Send) {
    let (peer, config) = peer().await;
    let (commands, rx) = async_channel::bounded(16);
    let (tx, events) = async_channel::bounded(8);
    let (release, released) = async_channel::bounded(1);
    let fixture = Fixture {
        peer,
        commands,
        events,
        released,
    };
    let transport = run(config, MEETING.into(), "attempt_1".into(), rx, tx, release);
    (fixture, transport)
}

async fn scenario(expected: Result<(), Error>, test: impl AsyncFnOnce(&Fixture)) {
    let (fixture, transport) = start().await;
    let scenario = Box::pin(test(&fixture));
    let (result, ()) = timeout(
        Duration::from_secs(8),
        futures_util::future::join(transport, scenario),
    )
    .await
    .unwrap();
    assert_eq!(result, expected);
    assert!(fixture.events.is_closed() && fixture.events.is_empty());
    assert!(fixture.released.is_closed());
    assert_eq!(
        fixture.released.len(),
        usize::from(expected != Err(Error::Departure))
    );
}

impl Peer {
    pub(in crate::meeting) async fn no_request(&self) {
        assert!(
            timeout(Duration::from_millis(35), self.listener.accept())
                .await
                .is_err()
        );
    }

    pub(in crate::meeting) fn settings(&self) -> Value {
        json!({"attendeeUrl":format!("http://{}",self.listener.local_addr().unwrap()),"callbackUrl":PREFIX,"callbackPort":self.port})
    }

    async fn request(&self, route: &str) -> (TcpStream, Option<Value>) {
        let (stream, body, _) = self.expect(&[route]).await;
        (stream, body)
    }

    async fn expect(&self, routes: &[&str]) -> (TcpStream, Option<Value>, String) {
        let (mut stream, _) = self.listener.accept().await.unwrap();
        let mut buf = Vec::new();
        loop {
            let compio::BufResult(n, chunk) = stream.read(Vec::with_capacity(4096)).await;
            assert_ne!(n.unwrap(), 0);
            buf.extend_from_slice(&chunk);
            assert!(buf.len() <= 16384);
            let Some(split) = buf.windows(4).position(|bytes| bytes == b"\r\n\r\n") else {
                continue;
            };
            let mut lines = std::str::from_utf8(&buf[..split]).unwrap().split("\r\n");
            let route = lines.next().unwrap().strip_suffix(" HTTP/1.1").unwrap();
            assert!(
                routes.contains(&route),
                "unexpected connector request {route}"
            );
            let mut headers = http::HeaderMap::new();
            for line in lines {
                let (name, value) = line.split_once(": ").unwrap();
                assert!(
                    headers
                        .insert(
                            http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                            value.parse().unwrap()
                        )
                        .is_none()
                );
            }
            assert_eq!(
                headers["host"],
                self.listener.local_addr().unwrap().to_string()
            );
            assert_eq!(headers["content-type"], "application/json");
            assert!(headers["authorization"] == "Token synthetic");
            assert!(!headers.contains_key("cookie"));
            let len = headers
                .get("content-length")
                .map_or(0, |v| v.to_str().unwrap().parse::<usize>().unwrap());
            let body = &buf[split + 4..];
            if body.len() >= len {
                assert_eq!(body.len(), len);
                assert_eq!(len > 0, route == "POST /api/v1/bots");
                return (
                    stream,
                    (len > 0).then(|| serde_json::from_slice(body).unwrap()),
                    route.to_owned(),
                );
            }
        }
    }

    async fn reply(&self, route: &str, value: Value) {
        let (stream, _) = self.request(route).await;
        respond(stream, "200 OK", value).await;
    }

    async fn create(&self, phase: Option<&str>) -> String {
        self.create_for("attempt_1", phase).await
    }

    async fn create_for(&self, key: &str, phase: Option<&str>) -> String {
        self.reply(
            &format!("GET /api/v1/bots?deduplication_key={key}"),
            json!({"results":[],"next":null}),
        )
        .await;
        let (stream, value) = self.request("POST /api/v1/bots").await;
        let value = value.unwrap();
        let callback = value["websocket_settings"]["audio"]["url"]
            .as_str()
            .unwrap()
            .to_owned();
        let token = callback.strip_prefix(&format!("{PREFIX}/")).unwrap();
        assert!(token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()));
        let mut request = value;
        request["websocket_settings"]["audio"]["url"] = json!("redacted");
        assert_eq!(
            request,
            json!({
                "bot_name":"YCoding AI (bot)","meeting_url":MEETING,"deduplication_key":key,
                "recording_settings":{"format":"none"}, "debug_settings":{"create_debug_recording":false},
                "transcription_settings":{"enabled":false},
                "google_meet_settings":{"use_login":false,"ui_interaction_mode":"robotic"},
                "automatic_leave_settings":{"max_uptime_seconds":3600,"waiting_room_timeout_seconds":120,"wait_for_host_to_start_meeting_timeout_seconds":120,"only_participant_in_meeting_timeout_seconds":60},
                "websocket_settings":{"audio":{"url":"redacted","sample_rate":16000}}
            })
        );
        if let Some(state) = phase {
            let mut created = bot(state);
            created["deduplication_key"] = json!(key);
            respond(stream, "201 Created", created).await;
        }
        callback
    }

    pub(in crate::meeting) async fn admit(
        &self,
        key: &str,
        phase: &str,
    ) -> WebSocketStream<TcpStream> {
        let callback = self.create_for(key, Some(phase)).await;
        self.socket(&callback).await
    }

    pub(in crate::meeting) async fn deny(&self, key: &str) {
        self.create_for(key, Some("waiting_room")).await;
        let mut value = denied();
        value["deduplication_key"] = json!(key);
        self.reply(POLL, value).await;
    }

    pub(in crate::meeting) async fn depart(&self, key: &str) {
        loop {
            let (stream, _, route) = self.expect(&[POLL, LEAVE]).await;
            let mut state = bot(if route == LEAVE {
                "ended"
            } else {
                "joined_not_recording"
            });
            state["deduplication_key"] = json!(key);
            respond(stream, "200 OK", state).await;
            if route == LEAVE {
                return;
            }
        }
    }

    async fn socket(&self, callback: &str) -> WebSocketStream<TcpStream> {
        let stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, self.port))
            .await
            .unwrap();
        Box::pin(compio_ws::client_async(callback, stream))
            .await
            .unwrap()
            .0
    }
}

impl Fixture {
    async fn reject_invalid_callbacks(&self, callback: &str) {
        let wrong = format!("{callback}/wrong").into_client_request().unwrap();
        let mut origin = callback.into_client_request().unwrap();
        origin
            .headers_mut()
            .insert("origin", "https://audio.example.test".parse().unwrap());
        let mut host = callback.into_client_request().unwrap();
        host.headers_mut()
            .insert("host", "other.example.test".parse().unwrap());
        for request in [wrong, origin, host] {
            let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port))
                .await
                .unwrap();
            let result =
                Box::pin(compio_ws::client_async::<_, TcpStream, _>(request, stream)).await;
            assert!(
                matches!(result,Err(compio_ws::tungstenite::Error::Http(resp)) if resp.status()==403)
            );
            assert!(self.events.is_empty());
        }
    }
    async fn admitted(&self) -> WebSocketStream<TcpStream> {
        let socket = self.admit("attempt_1", "joined_recording").await;
        assert!(matches!(self.events.recv().await, Ok(Event::Waiting)));
        assert!(matches!(self.events.recv().await, Ok(Event::Admitted)));
        socket
    }
}

async fn respond(mut stream: TcpStream, status: &str, value: Value) {
    let body = value.to_string();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.into_bytes()).await.0.unwrap();
}

#[compio::test]
async fn lobby_and_authenticated_duplex_audio_then_confirmed_leave() {
    scenario(Ok(()), async |f| {
        let callback = f.create(Some("waiting_room")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Waiting)));
        f.commands.send(Command::Play { generation: 0, pcm: vec![42;480] }).await.unwrap();
        f.reply(POLL, bot("joined_not_recording")).await;
        f.reject_invalid_callbacks(&callback).await;
        let mut socket = f.socket(&callback).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Admitted)));
        socket.send(Message::text(mixed().to_string())).await.unwrap();
        assert!(matches!(f.events.recv().await, Ok(Event::Audio(pcm)) if pcm==[-32768,-1,0,32767]));
        for command in [
            Command::Play { generation: 1, pcm: vec![33; 960] },
            Command::Clear { generation: 2 },
            Command::Play { generation: 1, pcm: vec![12; 480] },
            Command::Play { generation: 2, pcm: vec![-100, 0, 100] },
        ] {
            f.commands.try_send(command).unwrap();
        }
        let output = socket.read().await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(output.to_text().unwrap()).unwrap(),
            json!({"trigger":"realtime_audio.bot_output","data":{"chunk":"nP8AAGQA","sample_rate":24000}})
        );
        f.commands.send(Command::Leave).await.unwrap();
        f.reply(LEAVE,bot("leaving")).await;
        f.reply(POLL,bot("ended")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Left)));
    }).await;
}

#[compio::test]
async fn lost_create_response_reconciles_denial_without_another_join() {
    scenario(Ok(()), async |f| {
        f.create(None).await;
        f.reply(LIST, json!({"next":null,"results":[bot("waiting_room")]}))
            .await;
        assert!(matches!(f.events.recv().await, Ok(Event::Waiting)));
        f.reply(POLL, denied()).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Denied)));
    })
    .await;
}

#[compio::test]
async fn early_callback_answers_pings_but_never_relays_lobby_audio() {
    scenario(Ok(()), async |f| {
        let callback = f.create(Some("waiting_room")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Waiting)));
        let mut socket = f.socket(&callback).await;
        f.commands
            .try_send(Command::Play {
                generation: 0,
                pcm: vec![1; 480],
            })
            .unwrap();
        socket
            .send(Message::text(mixed().to_string()))
            .await
            .unwrap();
        socket.send(Message::Ping(vec![11].into())).await.unwrap();
        assert!(matches!(socket.read().await,Ok(Message::Pong(data)) if data.as_ref()==[11]));
        assert!(f.events.is_empty());
        f.reply(POLL, bot("joined_not_recording")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Admitted)));
        socket.send(Message::Ping(vec![12].into())).await.unwrap();
        assert!(matches!(socket.read().await,Ok(Message::Pong(data)) if data.as_ref()==[12]));
        f.commands.send(Command::Leave).await.unwrap();
        f.reply(LEAVE, bot("ended")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Left)));
    })
    .await;
}

#[compio::test]
async fn same_attempt_never_recreates_a_denied_bot() {
    scenario(Ok(()), async |f| {
        f.reply(LIST, json!({"next":null,"results":[denied()]}))
            .await;
        assert!(matches!(f.events.recv().await, Ok(Event::Denied)));
    })
    .await;
}

#[compio::test]
async fn ambiguous_or_unrelated_bots_are_not_controlled() {
    let mut other = bot("joining");
    other["deduplication_key"] = json!("other");
    for results in [vec![other], vec![bot("joining"), bot("waiting_room")]] {
        scenario(Err(Error::Identity), async |f| {
            f.reply(LIST, json!({"next":null,"results":results})).await;
            assert!(matches!(f.events.recv().await, Ok(Event::Failed)));
        })
        .await;
    }
}

#[compio::test]
async fn leave_in_lobby_does_not_require_a_callback() {
    scenario(Ok(()), async |f| {
        f.create(Some("waiting_room")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Waiting)));
        f.commands.send(Command::Leave).await.unwrap();
        drop(f.request(LEAVE).await);
        f.reply(POLL, bot("ended")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Left)));
    })
    .await;
}

#[compio::test]
async fn terminal_denial_during_departure_is_not_a_successful_leave() {
    scenario(Ok(()), async |f| {
        f.create(Some("leaving")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Waiting)));
        f.reply(POLL, denied()).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Denied)));
    })
    .await;
}

#[compio::test]
async fn terminal_failure_during_departure_releases_the_attempt_but_reports_failure() {
    scenario(Err(Error::Interrupted), async |f| {
        f.create(Some("waiting_room")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Waiting)));
        f.commands.send(Command::Leave).await.unwrap();
        f.reply(LEAVE, bot("fatal_error")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Failed)));
    })
    .await;
}

#[compio::test]
async fn post_processing_is_not_terminal_departure_proof() {
    scenario(Ok(()), async |f| {
        f.create(Some("waiting_room")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Waiting)));
        f.commands.send(Command::Leave).await.unwrap();
        f.reply(LEAVE, bot("post_processing")).await;
        let (stream, _) = select_biased! {
            _ = f.events.recv().fuse() => panic!("departure announced before a terminal state"),
            next = f.request(POLL).fuse() => next,
        };
        assert!(f.released.is_empty());
        respond(stream, "200 OK", bot("ended")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Left)));
    })
    .await;
}

#[compio::test]
async fn socket_loss_leaves_over_http_and_reports_interruption() {
    scenario(Err(Error::Audio), async |f| {
        drop(f.admitted().await);
        f.depart("attempt_1").await;
        assert!(matches!(f.events.recv().await, Ok(Event::Failed)));
    })
    .await;
}

#[compio::test]
async fn wrong_bot_audio_fails_closed_and_unconfirmed_leave_is_not_success() {
    scenario(Err(Error::Departure), async |f| {
        let mut socket = f.admitted().await;
        let mut frame = mixed();
        frame["bot_id"] = json!("bot_other");
        socket.send(Message::text(frame.to_string())).await.unwrap();
        drop(f.request(LEAVE).await);
        f.reply(POLL, bot("joined_recording")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Failed)));
    })
    .await;
}

#[test]
fn invalid_and_oversized_pcm_never_reach_the_coordinator() {
    for invalid in [
        json!(""),
        json!("AAAA"),
        json!("AQ=="),
        json!("AB/= "),
        json!("AB/="),
        json!("A".repeat(42672)),
        json!(null),
    ] {
        let mut frame = mixed();
        frame["data"]["chunk"] = invalid;
        assert_eq!(
            audio::decode(&frame.to_string(), "bot_123"),
            Err(Error::Audio)
        );
    }
    let mut frame = mixed();
    frame["data"]["sample_rate"] = json!(24000);
    assert_eq!(
        audio::decode(&frame.to_string(), "bot_123"),
        Err(Error::Audio)
    );
    let mut frame = mixed();
    frame["trigger"] = json!("realtime_audio.bot_output");
    assert_eq!(
        audio::decode(&frame.to_string(), "bot_123"),
        Err(Error::Audio)
    );
}

#[compio::test]
async fn clear_supersedes_a_queued_overrun_before_playback() {
    scenario(Ok(()), async |f| {
        let mut socket = f.admitted().await;
        for _ in 0..6 {
            f.commands.try_send(Command::Play { generation: 1, pcm: vec![7; 48_000] }).unwrap();
        }
        f.commands.try_send(Command::Clear { generation: 2 }).unwrap();
        f.commands.try_send(Command::Play { generation: 2, pcm: vec![-100, 0, 100] }).unwrap();
        let frame = futures_util::select_biased! {
            frame = socket.read().fuse() => frame.unwrap(),
            _ = f.request(LEAVE).fuse() => panic!("superseded audio forced the participant to leave"),
        };
        let data: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(data["data"]["chunk"], "nP8AAGQA");
        f.commands.try_send(Command::Leave).unwrap();
        f.reply(LEAVE, bot("ended")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Left)));
    }).await;
}

#[compio::test]
async fn leave_preempts_every_queued_frame_even_when_output_is_full() {
    scenario(Ok(()), async |f| {
        let _socket = f.admitted().await;
        for _ in 0..f.commands.capacity().unwrap() {
            f.commands
                .try_send(Command::Play {
                    generation: 1,
                    pcm: vec![7; 48_000],
                })
                .unwrap();
        }
        f.commands.force_send(Command::Leave).unwrap();
        f.reply(LEAVE, bot("ended")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Left)));
    })
    .await;
}

#[compio::test]
async fn only_the_surviving_generation_drains_after_its_last_paced_frame() {
    scenario(Ok(()), async |f| {
        let mut socket = f.admitted().await;
        let started = std::time::Instant::now();
        for command in [
            Command::Play {
                generation: 1,
                pcm: vec![7; 480],
            },
            Command::Drain { generation: 1 },
            Command::Clear { generation: 2 },
            Command::Play {
                generation: 2,
                pcm: vec![0; 960],
            },
            Command::Drain { generation: 2 },
        ] {
            f.commands.try_send(command).unwrap();
        }
        for _ in 0..2 {
            let frame = socket.read().await.unwrap();
            let data: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(data["data"]["chunk"], "A".repeat(1280));
        }
        assert!(matches!(
            f.events.recv().await,
            Ok(Event::Drained { generation: 2 })
        ));
        assert!(started.elapsed() >= Duration::from_millis(38));
        f.commands.try_send(Command::Leave).unwrap();
        f.reply(LEAVE, bot("ended")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Left)));
    })
    .await;
}

#[compio::test]
async fn output_queue_overrun_stops_playback_and_forces_leave() {
    scenario(Err(Error::Backpressure), async |f| {
        let _socket = f.admitted().await;
        f.commands
            .try_send(Command::Play {
                generation: 1,
                pcm: vec![0; 240001],
            })
            .unwrap();
        f.reply(LEAVE, bot("ended")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Failed)));
    })
    .await;
}

#[compio::test]
async fn stopping_the_coordinator_drops_pending_audio_and_leaves() {
    scenario(Err(Error::Closed), async |f| {
        let _socket = f.admitted().await;
        f.commands
            .try_send(Command::Play {
                generation: 1,
                pcm: vec![0; 480],
            })
            .unwrap();
        f.commands.close();
        f.reply(LEAVE, bot("ended")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Failed)));
    })
    .await;
}

#[compio::test]
async fn cancelling_run_during_creation_still_closes_the_resulting_bot() {
    let (fixture, transport) = start().await;
    timeout(Duration::from_secs(8), async {
        let task = compio::runtime::spawn(transport);
        fixture.reply(LIST, json!({"results":[],"next":null})).await;
        let (stream, _) = fixture.request("POST /api/v1/bots").await;
        assert!(task.cancel().await.is_none());
        fixture.commands.closed().await;
        assert!(fixture.commands.is_closed());
        respond(stream, "201 Created", bot("joining")).await;
        fixture.reply(LEAVE, bot("ended")).await;
        assert!(matches!(fixture.events.recv().await, Ok(Event::Waiting)));
        assert!(matches!(fixture.events.recv().await, Ok(Event::Failed)));
        assert!(fixture.events.recv().await.is_err());
        assert_eq!(fixture.released.recv().await, Ok(()));
        assert!(fixture.released.recv().await.is_err());
    })
    .await
    .unwrap();
}

#[compio::test]
async fn uncertain_creation_fences_replacement_even_after_empty_reconciliation() {
    let (fixture, transport) = start().await;
    let peer = async {
        fixture.create(None).await;
        for _ in 0..2 {
            fixture.reply(LIST, json!({"next":null,"results":[]})).await;
        }
        assert!(matches!(fixture.events.recv().await, Ok(Event::Failed)));
    };
    let (result, ()) = timeout(
        Duration::from_secs(4),
        futures_util::future::join(transport, peer),
    )
    .await
    .unwrap();
    assert_eq!(result, Err(Error::Api));
    assert!(fixture.released.is_closed() && fixture.released.is_empty());
}

#[compio::test]
async fn failed_preflight_and_cancellation_before_post_release_the_claim() {
    for interrupted in [false, true] {
        let (fixture, transport) = start().await;
        let preflight = async {
            let (stream, _) = fixture.request(LIST).await;
            if interrupted {
                fixture.commands.try_send(Command::Leave).unwrap();
                respond(stream, "200 OK", json!({"next":null,"results":[]})).await;
                assert!(matches!(fixture.events.recv().await, Ok(Event::Left)));
            } else {
                respond(stream, "503 Unavailable", json!({})).await;
                assert!(matches!(fixture.events.recv().await, Ok(Event::Failed)));
            }
            assert_eq!(fixture.released.try_recv(), Ok(()));
        };
        let (result, ()) = timeout(
            Duration::from_secs(4),
            futures_util::future::join(transport, preflight),
        )
        .await
        .unwrap();
        assert_eq!(result, if interrupted { Ok(()) } else { Err(Error::Api) });
        assert!(fixture.released.is_closed() && fixture.released.is_empty());
    }
}

#[test]
fn identity_binds_origin_canonical_meeting_and_attempt_but_not_credentials() {
    let config = |base: &str, token: &str, callback: &str| {
        Config::new(base.into(), token.into(), callback.into()).unwrap()
    };
    let first = config("http://127.0.0.1:8001", "synthetic", PREFIX);
    let rotated = config(
        "http://127.0.0.1:8001/",
        "rotated",
        "wss://another.example.test",
    );
    let other = config("http://127.0.0.1:8002", "synthetic", PREFIX);
    let hash = identity(&first, MEETING, "attempt_1");
    assert!(
        hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert_eq!(hash, identity(&rotated, "abc-defg-hij", "attempt_1"));
    assert_ne!(hash, identity(&other, MEETING, "attempt_1"));
    assert_ne!(hash, identity(&first, MEETING, "attempt_2"));
    assert_ne!(hash, identity(&first, "xyz-defg-hij", "attempt_1"));
}

async fn lookup(status: &str, response: Value) -> Result<(), Error> {
    let (peer, config) = peer().await;
    let expected = identity(&config, MEETING, "attempt_1");
    let query = departed(&config, "attempt_1", &expected);
    fn is_send(_: &impl Send) {}
    is_send(&query);
    let serve = async {
        let (stream, _) = peer.request(LIST).await;
        respond(stream, status, response).await;
    };
    let (result, ()) = timeout(
        Duration::from_secs(4),
        futures_util::future::join(query, serve),
    )
    .await
    .unwrap();
    result
}

#[compio::test]
async fn departure_lookup_is_get_only_and_requires_a_unique_matching_terminal_bot() {
    for state in ["ended", "data_deleted", "fatal_error"] {
        let page = json!({"next":null,"results":[bot(state)]});
        assert_eq!(lookup("200 OK", page).await, Ok(()));
    }
    for state in [
        "ready",
        "joining",
        "waiting_room",
        "joined_recording",
        "leaving",
        "post_processing",
        "unknown",
    ] {
        let page = json!({"next":null,"results":[bot(state)]});
        assert_eq!(lookup("200 OK", page).await, Err(Error::Departure));
    }
    for (name, value) in [
        ("id", json!("bot_../other")),
        ("meeting_url", json!("abc-defg-hij")),
        ("meeting_url", json!("https://meet.google.com/xyz-defg-hij")),
        ("deduplication_key", json!("another")),
        ("events", json!(null)),
        ("state", json!(false)),
    ] {
        let mut invalid = bot("ended");
        invalid[name] = value;
        assert!(
            lookup("200 OK", json!({"next":null,"results":[invalid]}))
                .await
                .is_err()
        );
    }
    let ended = bot("ended");
    for page in [
        json!({"next":null,"results":[]}),
        json!({"next":null,"results":[ended,ended]}),
        json!({"next":"next-page","results":[ended]}),
        json!({"results":[ended]}),
        json!({"next":null,"results":null}),
    ] {
        assert!(lookup("200 OK", page).await.is_err());
    }
    assert!(
        lookup("503 Unavailable", json!({"next":null,"results":[ended]}))
            .await
            .is_err()
    );
}

#[compio::test]
async fn ingress_backpressure_never_blocks_private_leave() {
    scenario(Err(Error::Backpressure), async |f| {
        let mut socket = f.admitted().await;
        for _ in 0..9 {
            socket
                .send(Message::text(mixed().to_string()))
                .await
                .unwrap();
        }
        f.reply(LEAVE, bot("ended")).await;
        for _ in 0..8 {
            assert!(
                matches!(f.events.recv().await, Ok(Event::Audio(pcm)) if pcm==[-32768,-1,0,32767])
            );
        }
        assert!(matches!(f.events.recv().await, Ok(Event::Failed)));
    })
    .await;
}

#[compio::test]
async fn output_runs_at_pcm_speed_and_higher_generations_interrupt_it() {
    scenario(Ok(()), async |f| {
        let mut socket = f.admitted().await;
        let start = std::time::Instant::now();
        f.commands
            .try_send(Command::Play {
                generation: 1,
                pcm: vec![0; 4800],
            })
            .unwrap();
        for _ in 0..3 {
            let frame = socket.read().await.unwrap();
            let data: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(data["data"]["chunk"], "A".repeat(1280));
        }
        assert!(start.elapsed() >= Duration::from_millis(38));
        f.commands
            .try_send(Command::Play {
                generation: 2,
                pcm: vec![-100, 0, 100],
            })
            .unwrap();
        let frame = socket.read().await.unwrap();
        let data: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(data["data"]["chunk"], "nP8AAGQA");
        f.commands.send(Command::Leave).await.unwrap();
        f.reply(LEAVE, bot("ended")).await;
        assert!(matches!(f.events.recv().await, Ok(Event::Left)));
    })
    .await;
}
