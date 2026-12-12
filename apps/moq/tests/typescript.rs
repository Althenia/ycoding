use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use compio::{
    BufResult,
    io::AsyncRead,
    net::TcpListener,
    process::{Child, ChildStdout, Command},
    time::timeout,
};
use compio_ws::tungstenite::client::IntoClientRequest;
use cyper_axum::ws::WebSocketUpgrade;
use std::{path::Path, process::Stdio, time::Duration};
use ycoding_moq::{
    AGENT_PATH, Carrier, Incoming, SUBPROTOCOL, accept_websocket, dial_websocket,
    offers_subprotocol,
};

const WAIT: Duration = Duration::from_secs(60);
const FRAMES: usize = 9_000;

struct Peer {
    child: Option<Child>,
    stdout: ChildStdout,
    buf: Vec<u8>,
}

impl Peer {
    fn spawn(arguments: &[&str]) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut command = Command::new("bun");
        command
            .arg("apps/moq/tests/fixture/typescript-peer.ts")
            .args(arguments)
            .current_dir(root)
            .stdout(Stdio::piped())
            .unwrap();
        let mut child = command
            .spawn()
            .expect("bun is required for the TypeScript carrier interop checks");
        let stdout = child.stdout.take().unwrap();
        Self {
            child: Some(child),
            stdout,
            buf: Vec::new(),
        }
    }

    async fn line(&mut self) -> String {
        timeout(WAIT, async {
            loop {
                if let Some(pos) = self.buf.iter().position(|&byte| byte == b'\n') {
                    let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
                    if line.last() == Some(&b'\n') {
                        line.pop();
                    }
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return String::from_utf8(line).unwrap();
                }
                let BufResult(result, chunk) = self.stdout.read(Vec::with_capacity(1024)).await;
                let count = result.unwrap();
                assert!(count > 0, "the TypeScript peer exited early");
                self.buf.extend_from_slice(&chunk[..count]);
            }
        })
        .await
        .expect("timed out waiting for TypeScript peer output")
    }

    async fn wait(mut self) {
        if let Some(child) = self.child.take() {
            let status = timeout(WAIT, child.wait())
                .await
                .expect("timed out waiting for TypeScript peer exit")
                .unwrap();
            assert!(status.success(), "TypeScript peer failed with {status}");
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
        }
    }
}

fn frame(index: usize) -> Vec<u8> {
    vec![(index % 251) as u8; 1 + index % 300]
}

#[compio::test]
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
    peer.wait().await;
}

#[compio::test]
async fn typescript_initiator_and_rust_responder_exchange_many_frames_and_a_coded_close() {
    let (accepted, carriers) = async_channel::bounded(1);
    let router = Router::new()
        .route(AGENT_PATH, get(upgrade))
        .with_state(accepted);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    compio::runtime::spawn(async move { cyper_axum::serve(listener, router).await.unwrap() })
        .detach();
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
    peer.wait().await;
}

#[compio::test]
async fn rust_close_codes_reach_the_typescript_carrier() {
    let (accepted, carriers) = async_channel::bounded(1);
    let router = Router::new()
        .route(AGENT_PATH, get(upgrade))
        .with_state(accepted);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    compio::runtime::spawn(async move { cyper_axum::serve(listener, router).await.unwrap() })
        .detach();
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
    State(accepted): State<async_channel::Sender<Carrier>>,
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
