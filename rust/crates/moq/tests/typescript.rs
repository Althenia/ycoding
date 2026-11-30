use axum::{
    Router,
    extract::{State, WebSocketUpgrade},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader, Lines},
    net::TcpListener,
    process::{Child, ChildStdout, Command},
    sync::mpsc,
    time::timeout,
};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use ycoding_moq::{
    AGENT_PATH, Carrier, Incoming, SUBPROTOCOL, accept_websocket, dial_websocket,
    offers_subprotocol,
};

const WAIT: Duration = Duration::from_secs(60);
const FRAMES: usize = 9_000;

struct Peer {
    child: Child,
    lines: Lines<BufReader<ChildStdout>>,
}

impl Peer {
    fn spawn(arguments: &[&str]) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let mut child = Command::new("bun")
            .arg("rust/crates/moq/tests/fixture/typescript-peer.ts")
            .args(arguments)
            .current_dir(root)
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("bun is required for the TypeScript carrier interop checks");
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        Self { child, lines }
    }

    async fn line(&mut self) -> String {
        timeout(WAIT, self.lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("the TypeScript peer exited early")
    }
}

fn frame(index: usize) -> Vec<u8> {
    vec![(index % 251) as u8; 1 + index % 300]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rust_initiator_and_typescript_responder_exchange_many_frames_and_a_coded_close() {
    let mut peer = Peer::spawn(&["listen", "-", &FRAMES.to_string(), "4409"]);
    let port = peer.line().await;
    let port = port.strip_prefix("LISTENING ").unwrap();
    let request = format!("ws://127.0.0.1:{port}{AGENT_PATH}")
        .into_client_request()
        .unwrap();
    let mut carrier = timeout(WAIT, dial_websocket(request, 1 << 20))
        .await
        .unwrap()
        .unwrap();
    for index in 0..FRAMES {
        assert!(carrier.send(frame(index)));
    }
    for index in 0..FRAMES {
        let Incoming::Frame(bytes) = timeout(WAIT, carrier.recv()).await.unwrap() else {
            panic!("expected echo {index}");
        };
        assert_eq!(bytes.as_ref(), frame(index).as_slice(), "echo {index}");
    }
    assert!(carrier.send(frame(FRAMES)));
    assert_eq!(
        timeout(WAIT, carrier.recv()).await.unwrap(),
        Incoming::Closed {
            code: Some(4409),
            reason: "fixture close".into()
        }
    );
    assert_eq!(peer.line().await, format!("ECHOED {FRAMES}"));
    assert_eq!(peer.line().await, "DONE");
    peer.child.wait().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typescript_initiator_and_rust_responder_exchange_many_frames_and_a_coded_close() {
    let (accepted, mut carriers) = mpsc::channel(1);
    let router = Router::new()
        .route(AGENT_PATH, get(upgrade))
        .with_state(accepted);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut peer = Peer::spawn(&[
        "dial",
        &format!("ws://{address}{AGENT_PATH}"),
        &FRAMES.to_string(),
        "4401",
    ]);
    let mut carrier: Carrier = timeout(WAIT, carriers.recv()).await.unwrap().unwrap();
    assert_eq!(peer.line().await, "READY");
    for index in 0..FRAMES {
        let Incoming::Frame(bytes) = timeout(WAIT, carrier.recv()).await.unwrap() else {
            panic!("expected frame {index}");
        };
        assert_eq!(bytes.as_ref(), frame(index).as_slice(), "frame {index}");
        assert!(carrier.send(bytes.to_vec()));
    }
    assert_eq!(peer.line().await, format!("ECHOED {FRAMES}"));
    assert_eq!(
        timeout(WAIT, carrier.recv()).await.unwrap(),
        Incoming::Closed {
            code: Some(4401),
            reason: "fixture close".into()
        }
    );
    assert_eq!(peer.line().await, "DONE");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rust_close_codes_reach_the_typescript_carrier() {
    let (accepted, mut carriers) = mpsc::channel(1);
    let router = Router::new()
        .route(AGENT_PATH, get(upgrade))
        .with_state(accepted);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut peer = Peer::spawn(&["dial", &format!("ws://{address}{AGENT_PATH}"), "1", "1000"]);
    let mut carrier: Carrier = timeout(WAIT, carriers.recv()).await.unwrap().unwrap();
    assert_eq!(peer.line().await, "READY");
    assert!(matches!(
        timeout(WAIT, carrier.recv()).await.unwrap(),
        Incoming::Frame(_)
    ));
    carrier.close(1012, "restarting").await;
    assert_eq!(peer.line().await, "CLOSE 1012 restarting");
}

async fn upgrade(
    State(accepted): State<mpsc::Sender<Carrier>>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    if !offers_subprotocol(&headers) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    upgrade
        .protocols([SUBPROTOCOL])
        .on_upgrade(move |socket| async move {
            let carrier = accept_websocket(socket, 1 << 20).await.unwrap();
            accepted.send(carrier).await.unwrap();
        })
}
