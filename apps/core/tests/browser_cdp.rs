use compio::io::{AsyncReadExt, AsyncWriteExt};
use serde_json::{Value, json};
use std::time::Duration;
use ycoding_core::platform::browser::{
    capture,
    cdp::{Client, DuplexStream, MAX_MESSAGE_BYTES, duplex},
};

async fn request(stream: &mut DuplexStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let byte = stream.read_u8().await.unwrap();
        if byte == 0 {
            break;
        }
        bytes.push(byte);
    }
    serde_json::from_slice(&bytes).unwrap()
}

#[compio::test]
async fn lost_transport_closes_and_rejects_pending_and_future_commands() {
    let (client, mut server) = duplex(4096);
    let (read, write) = client.into_split();
    let cdp = Client::connect(read, write, Duration::from_secs(1));
    let pending = cdp.send("Browser.getVersion", json!({}), None, None, None);
    let result = futures_util::join!(pending, async {
        request(&mut server).await;
        drop(server);
    });
    assert_eq!(result.0.unwrap_err().message, "Chrome control pipe closed");
    ycoding_core::exec::timeout(Duration::from_secs(1), cdp.closed())
        .await
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(1), cdp.closed())
        .await
        .unwrap();
    assert_eq!(
        cdp.send("Browser.getVersion", json!({}), None, None, None)
            .await
            .unwrap_err()
            .message,
        "Chrome control pipe is closed"
    );
    cdp.shutdown().await.unwrap();
}

#[compio::test]
async fn canceled_command_late_result_cannot_settle_the_next_command() {
    let (client, mut server) = duplex(4096);
    let (read, write) = client.into_split();
    let cdp = Client::connect(read, write, Duration::from_secs(1));
    let (cancel, signal) = see::sync::channel(false);
    let first = cdp.send("Page.navigate", json!({}), Some("page"), Some(signal), None);
    let (first, id) = futures_util::join!(first, async {
        let cmd = request(&mut server).await;
        cancel.send(true).unwrap();
        cmd["id"].clone()
    });
    assert!(first.unwrap_err().cancelled);
    let current = cdp.send("Target.getTargetInfo", json!({}), None, None, None);
    let (result, ()) = futures_util::join!(current, async {
        server
            .write_all(format!("{}\0", json!({"id":id,"result":{"late":true}})))
            .await
            .0
            .unwrap();
        let next = request(&mut server).await;
        server
            .write_all(format!(
                "{}\0",
                json!({"id":next["id"],"result":{"current":true}})
            ))
            .await
            .0
            .unwrap();
    });
    assert_eq!(result.unwrap(), json!({"current":true}));
    cdp.shutdown().await.unwrap();
}

#[compio::test]
async fn incomplete_frames_and_command_timeout_are_bounded() {
    let (client, mut server) = duplex(MAX_MESSAGE_BYTES + 1024);
    let (read, write) = client.into_split();
    let cdp = Client::connect(read, write, Duration::from_secs(1));
    let (result, ()) = futures_util::join!(
        cdp.send("Accessibility.getFullAXTree", json!({}), None, None, None),
        async {
            request(&mut server).await;
            server
                .write_all(vec![b'x'; MAX_MESSAGE_BYTES + 1])
                .await
                .0
                .unwrap();
        }
    );
    assert_eq!(
        result.unwrap_err().message,
        "Chrome control message exceeded the configured limit"
    );
    cdp.shutdown().await.unwrap();
    let (client, _server) = duplex(4096);
    let (read, write) = client.into_split();
    let timed = Client::connect(read, write, Duration::from_millis(1));
    assert_eq!(
        timed
            .send("Page.captureScreenshot", json!({}), None, None, None)
            .await
            .unwrap_err()
            .message,
        "Chrome command timed out: Page.captureScreenshot"
    );
    timed.shutdown().await.unwrap();
}

#[compio::test]
async fn capture_uses_real_pipe_and_does_not_dispatch_a_password_screenshot() {
    for password in [false, true] {
        let (client, mut server) = duplex(4096);
        let (read, write) = client.into_split();
        let cdp = Client::connect(read, write, Duration::from_secs(1));
        let (result, count) = futures_util::join!(
            capture::capture_page(&cdp, "page", None),
            async {
                let inspect = request(&mut server).await;
                assert_eq!(inspect["method"], "DOM.getDocument");
                assert_eq!(inspect["params"], json!({"depth":32,"pierce":true}));
                server.write_all(format!("{}\0", json!({"id":inspect["id"],"result":{"root":{"nodeName":"INPUT","attributes":["type",if password {"password"} else {"text"}]}}})).into_bytes()).await.0.unwrap();
                if password {
                    return 1;
                }
                let screenshot = request(&mut server).await;
                assert_eq!(screenshot["method"], "Page.captureScreenshot");
                server
                    .write_all(format!(
                        "{}\0",
                        json!({"id":screenshot["id"],"result":{"data":"AAAA"}})
                    ))
                    .await
                    .0
                    .unwrap();
                2
            }
        );
        if password {
            assert!(result.is_err());
            assert_eq!(count, 1);
        } else {
            let capture = result.unwrap();
            assert_eq!(capture.data, "AAAA");
            assert_eq!(capture.bytes, 3);
        }
        cdp.shutdown().await.unwrap();
    }
}

#[compio::test]
async fn a_second_shutdown_queued_behind_the_first_returns() {
    use futures_util::FutureExt;
    let (client, _server) = duplex(4096);
    let (read, write) = client.into_split();
    let cdp = Client::connect(read, write, Duration::from_secs(1));
    let mut first = std::pin::pin!(cdp.shutdown());
    assert!(first.as_mut().now_or_never().is_none());
    let mut second = std::pin::pin!(cdp.shutdown());
    assert!(second.as_mut().now_or_never().is_none());
    let (first, second) = ycoding_core::exec::timeout(Duration::from_secs(5), async {
        futures_util::join!(first, second)
    })
    .await
    .expect("a second shutdown queued behind the first waited forever");
    first.unwrap();
    second.unwrap();
}
