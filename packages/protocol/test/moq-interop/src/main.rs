use moq_net::{Error, SessionError};
use std::{
    io::Write as _,
    time::{Duration, Instant},
};

const ALPN: &str = "moqt-16";
const NAMESPACE: &str = "ycoding/v5";

fn say(line: String) {
    let mut output = std::io::stdout().lock();
    writeln!(output, "{line}").unwrap();
    output.flush().unwrap();
}

fn pattern(index: usize, size: usize) -> Vec<u8> {
    (0..size)
        .map(|offset| ((index * 31 + offset) % 251) as u8)
        .collect()
}

fn describe(err: &Error) -> String {
    match err {
        Error::Session(SessionError::App(code)) => format!("app {code}"),
        other => format!("other {other:?}"),
    }
}

struct Peer {
    session: moq_net::Session,
    outgoing: moq_net::group::Producer,
    subscription: moq_net::track::Subscriber,
    _track: moq_net::track::Producer,
    _broadcast: moq_net::broadcast::Producer,
}

async fn establish(
    session: moq_tokio::transport::Session<qmux::Session>,
    server: bool,
    own: &str,
    other: &str,
) -> Peer {
    let revision = moq_net::Version::from_alpn(ALPN).expect("draft-16 unsupported");
    let publish = moq_tokio::origin::spawn();
    let broadcast = publish.create_broadcast(NAMESPACE).expect("broadcast");
    let track = broadcast.create_track(own, None).expect("track");
    broadcast.announce(Default::default()).expect("announce");
    let outgoing = track.create_group(0u64.into()).expect("group");
    let subscribe = moq_tokio::origin::spawn();
    let consumer = subscribe.consume();
    let mut announced = consumer.announced();
    let (session, driver) = if server {
        moq_net::Server::new()
            .with_versions([revision].into())
            .with_publisher(&publish)
            .with_subscriber(subscribe)
            .accept(Instant::now(), session)
            .await
            .expect("draft-16 accept failed")
    } else {
        moq_net::Client::new()
            .with_versions([revision].into())
            .with_publisher(&publish)
            .with_subscriber(subscribe)
            .connect(Instant::now(), session)
            .await
            .expect("draft-16 connect failed")
    };
    assert_eq!(session.version(), revision);
    tokio::spawn(moq_net::time::run(driver));
    say("SETUP".into());
    let announcement = announced.next().await.expect("namespace not advertised");
    assert!(announcement.kind.is_active());
    assert_eq!(announcement.prefix.as_str(), NAMESPACE);
    let remote = consumer
        .request_broadcast(moq_net::Path::new(NAMESPACE))
        .await
        .expect("namespace cannot be consumed");
    let subscription = remote
        .track(other)
        .expect("remote track")
        .subscribe(None)
        .await
        .expect("remote track not subscribed");
    say("SUBSCRIBED".into());
    Peer {
        session,
        outgoing,
        subscription,
        _track: track,
        _broadcast: broadcast,
    }
}

// moq-net surfaces a group only after its first object arrives, so neither side may wait for it before sending.
async fn group(peer: &mut Peer) -> moq_net::group::Consumer {
    let incoming = peer
        .subscription
        .recv_group()
        .await
        .expect("remote group failed")
        .expect("remote track ended");
    assert_eq!(incoming.sequence, 0);
    incoming
}

async fn listen() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    say(format!(
        "LISTENING {}",
        listener.local_addr().unwrap().port()
    ));
    let (socket, _) = listener.accept().await.unwrap();
    let transport = qmux::ws::Server::new()
        .with_protocol(ALPN, &[qmux::Version::QMux01])
        .require_protocol()
        .accept(socket)
        .await
        .expect("WebSocket accept failed");
    let mut peer = establish(
        moq_tokio::transport::Session::new(transport),
        true,
        "responder",
        "initiator",
    )
    .await;
    let mut incoming = group(&mut peer).await;
    let mut echoed = 0usize;
    loop {
        tokio::select! {
            frame = incoming.read_frame() => match frame {
                Ok(Some(frame)) => {
                    say(format!("FRAME {} {}", echoed, frame.payload.len()));
                    peer.outgoing
                        .write_frame(moq_net::Timestamp::now(), frame.payload.clone())
                        .expect("echo failed");
                    echoed += 1;
                }
                result => {
                    let err = peer.session.closed().await;
                    say(format!("CLOSED {} after {echoed} frames ({result:?})", describe(&err)));
                    return;
                }
            },
            err = peer.session.closed() => {
                say(format!("CLOSED {} after {echoed} frames", describe(&err)));
                return;
            }
        }
    }
}

async fn dial(url: String, frames: usize, code: u16) {
    let transport = qmux::ws::Client::new()
        .with_protocol(ALPN, &[qmux::Version::QMux01])
        .require_protocol()
        .connect(&url)
        .await
        .expect("WebSocket connect failed");
    let mut peer = establish(
        moq_tokio::transport::Session::new(transport),
        false,
        "initiator",
        "responder",
    )
    .await;
    let sizes = [1usize, 100, 16_382, 16_383, 70_000, 131_000];
    for index in 0..frames {
        let payload = pattern(index, sizes[index % sizes.len()]);
        peer.outgoing
            .write_frame(moq_net::Timestamp::now(), payload)
            .expect("write failed");
    }
    let mut incoming = group(&mut peer).await;
    for index in 0..frames {
        let frame = incoming
            .read_frame()
            .await
            .expect("echo failed")
            .expect("echo ended");
        assert_eq!(
            frame.payload.as_ref(),
            pattern(index, sizes[index % sizes.len()]).as_slice(),
            "echo {index} differs"
        );
    }
    say(format!("ECHOED {frames}"));
    peer.session.abort(Error::App(code));
    tokio::time::sleep(Duration::from_millis(200)).await;
    say("DONE".into());
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    moq_tokio::Log::default().init().expect("log");
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let work = async {
        match arguments.first().map(String::as_str) {
            Some("listen") => listen().await,
            Some("dial") => {
                dial(
                    arguments.get(1).expect("missing URL").clone(),
                    arguments.get(2).map_or(12, |value| value.parse().unwrap()),
                    arguments
                        .get(3)
                        .map_or(4409, |value| value.parse().unwrap()),
                )
                .await
            }
            _ => panic!("usage: moq-interop listen | dial <ws-url> [frames] [code]"),
        }
    };
    tokio::time::timeout(Duration::from_secs(30), work)
        .await
        .expect("interop probe timed out");
}
