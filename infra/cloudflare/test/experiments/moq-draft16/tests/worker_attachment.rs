use moq_tokio::moq_net;
use qmux::ws::{
    Upgraded, tokio_tungstenite,
    tungstenite::{
        client::IntoClientRequest,
        http::{HeaderValue, header},
    },
};
use std::{
    fmt::Write as _,
    io::{self, Write as _},
    time::{Duration, Instant},
};

const PROTOCOL: &str = "qmux-01.moqt-16";
const NAMESPACE: &str = "ycoding/attachment";
const PIECE_BYTES: usize = 65_536;
const TOTAL_BYTES: usize = PIECE_BYTES + 1;

#[tokio::test(flavor = "current_thread")]
async fn worker_attachment_draft16() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let url = std::env::var("MOQ_ATTACHMENT_URL").expect("set the loopback Worker URL");
        let endpoint = url
            .strip_prefix("http://")
            .expect("expected a loopback HTTP URL");
        let mut request = format!("ws://{endpoint}")
            .into_client_request()
            .expect("invalid Worker URL");
        assert_eq!(request.uri().host(), Some("127.0.0.1"));
        assert!(request.uri().port_u16().is_some());
        let mut transfers = request
            .uri()
            .query()
            .expect("missing query")
            .split('&')
            .filter_map(|item| item.strip_prefix("transferID="));
        let transfer = transfers.next().expect("missing transferID").to_owned();
        assert!(transfers.next().is_none());
        assert!(
            !transfer.is_empty()
                && transfer
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        );

        let mode = std::env::var("MOQ_ATTACHMENT_MODE").expect("set the attachment mode");
        assert!(matches!(mode.as_str(), "interrupted" | "complete"));
        let interrupted = mode == "interrupted";
        let cookie =
            std::env::var("MOQ_ATTACHMENT_COOKIE").expect("set the synthetic session cookie");
        let mut cookie = HeaderValue::from_str(&cookie).expect("invalid session cookie header");
        cookie.set_sensitive(true);
        let origin = std::env::var("MOQ_ATTACHMENT_ORIGIN").expect("set the allowed origin");
        let origin = HeaderValue::from_str(&origin).expect("invalid origin header");
        request.headers_mut().insert(header::COOKIE, cookie);
        request.headers_mut().insert(header::ORIGIN, origin);
        request.headers_mut().insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_static(PROTOCOL),
        );
        let (socket, response) = tokio_tungstenite::connect_async(request)
            .await
            .expect("Worker WebSocket upgrade failed");
        let selected = response
            .headers()
            .get(header::SEC_WEBSOCKET_PROTOCOL)
            .expect("no selected subprotocol");
        assert_eq!(selected, PROTOCOL);
        let transport = Upgraded::new(socket).with_alpn(PROTOCOL).connect();
        let revision = moq_net::Version::from_alpn("moqt-16").expect("draft-16 not supported");
        let origin = moq_tokio::origin::spawn();
        let consumer = origin.consume();
        let mut announcements = consumer.announced();
        let (session, driver) = moq_net::Client::new()
            .with_versions([revision].into())
            .with_subscriber(origin)
            .connect(
                Instant::now(),
                moq_tokio::transport::Session::new(transport),
            )
            .await
            .expect("draft-16 setup failed");
        assert_eq!(session.version(), revision);
        {
            let mut output = io::stdout().lock();
            writeln!(output, "\nMOQ_ATTACHMENT_CONNECTED").unwrap();
            output.flush().unwrap();
        }
        let driver = tokio::spawn(moq_net::time::run(driver));

        let announcement = announcements
            .next()
            .await
            .expect("attachment namespace not advertised");
        assert!(announcement.kind.is_active());
        assert_eq!(announcement.prefix.as_str(), NAMESPACE);
        let broadcast = consumer
            .request_broadcast(moq_net::Path::new(NAMESPACE))
            .await
            .expect("namespace cannot be consumed");
        let mut track = broadcast
            .track(&transfer)
            .expect("attachment track")
            .subscribe(None)
            .await
            .expect("attachment not subscribed");
        let mut group = track.recv_group().await.unwrap().expect("attachment group");
        assert_eq!(group.sequence, 0);

        let mut total = 0;
        loop {
            match group.read_frame().await {
                Ok(Some(frame)) => {
                    let payload = frame.payload.as_ref();
                    let end = total + payload.len();
                    assert!(
                        end <= if interrupted {
                            PIECE_BYTES
                        } else {
                            TOTAL_BYTES
                        }
                    );
                    assert!(!payload.is_empty());
                    let mut hex = String::with_capacity(payload.len() * 2);
                    for (index, byte) in (total..end).zip(payload) {
                        assert_eq!(*byte, (index % 251) as u8);
                        write!(hex, "{byte:02x}").unwrap();
                    }
                    total = end;
                    let mut output = io::stdout().lock();
                    writeln!(output, "MOQ_ATTACHMENT_OBJECT {hex}").unwrap();
                    if total == PIECE_BYTES {
                        writeln!(output, "MOQ_ATTACHMENT_FIRST_PIECE {PIECE_BYTES}").unwrap();
                    }
                    output.flush().unwrap();
                }
                Ok(None) if !interrupted => break,
                Err(_) if interrupted && total == PIECE_BYTES => break,
                result => panic!("unexpected attachment result after {total} bytes: {result:?}"),
            }
        }
        if interrupted {
            assert_eq!(total, PIECE_BYTES);
            let _ = session.closed().await;
        } else {
            assert_eq!(total, TOTAL_BYTES);
            session.abort(moq_net::Error::Cancel);
        }
        driver.await.unwrap();
    })
    .await
    .expect("attachment probe timed out");
}
