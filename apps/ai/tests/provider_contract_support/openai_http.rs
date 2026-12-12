use super::{model, request};
use compio::{
    BufResult,
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    runtime::JoinHandle,
    time::timeout,
};
use futures_channel::oneshot;
use futures_util::FutureExt;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use ycoding_ai::{
    llm::{Event, FinishReason, Request},
    provider_error::Reason,
    route::{Attempt, AttemptPhase, AttemptStage, Executor},
};

const WAIT: Duration = Duration::from_secs(3);
const TIMEOUT: Duration = Duration::from_millis(200);
const TEXT: &str =
    "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"partial\"}\n\n";

async fn exchange(
    path: &'static str,
    head: String,
    chunks: Vec<&'static str>,
    hold_open: bool,
) -> (String, oneshot::Sender<()>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (release, finish) = oneshot::channel();
    let server = compio::runtime::spawn(async move {
        timeout(WAIT, async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let boundary = loop {
                let BufResult(res, chunk) = socket.read(Vec::with_capacity(4096)).await;
                let count = res.unwrap();
                assert_ne!(count, 0);
                bytes.extend_from_slice(&chunk[..count]);
                if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let head_str = std::str::from_utf8(&bytes[..boundary]).unwrap();
            let mut lines = head_str.split("\r\n");
            assert_eq!(lines.next().unwrap(), format!("POST {path} HTTP/1.1"));
            let length = lines
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            assert!(length > 0);
            while bytes.len() - boundary < length {
                let BufResult(res, chunk) = socket.read(Vec::with_capacity(4096)).await;
                let count = res.unwrap();
                assert_ne!(count, 0);
                bytes.extend_from_slice(&chunk[..count]);
            }
            let chunked = head.contains("Transfer-Encoding: chunked");
            socket.write_all(head).await.0.unwrap();
            for chunk in chunks {
                if chunked {
                    socket
                        .write_all(format!("{:x}\r\n", chunk.len()))
                        .await
                        .0
                        .unwrap();
                }
                socket.write_all(chunk).await.0.unwrap();
                if chunked {
                    socket.write_all(b"\r\n").await.0.unwrap();
                }
                socket.flush().await.unwrap();
            }
            socket.flush().await.unwrap();
            if hold_open {
                let _ = finish.await;
            }
            socket.shutdown().await.unwrap();
        })
        .await
        .unwrap();
        assert!(
            listener.accept().now_or_never().is_none(),
            "the request was replayed"
        );
    });
    (base, release, server)
}

fn responses(base: &str) -> Request {
    request(model("openai-responses", base, "gpt-6.2-sol"))
}

fn headers(status: &str, length: usize) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {length}\r\nX-Request-ID: fixture-request\r\nX-Echo: synthetic-key\r\nX-Access-Token: other-secret\r\nSet-Cookie: session=fixture-cookie\r\n\r\n"
    )
}

fn observed(client: cyper::Client) -> (Executor, Arc<Mutex<Vec<Attempt>>>) {
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&attempts);
    let mut executor = Executor::new(client);
    executor.observer = Some(Arc::new(move |attempt| {
        sink.lock().unwrap().push(attempt);
        Ok(())
    }));
    (executor, attempts)
}

#[compio::test]
async fn openai_http_abrupt_body_close_keeps_partial_output_and_safe_context() {
    let (base, _, server) = exchange(
        "/v1/responses?key=private-query",
        headers("200 OK", TEXT.len() + 100),
        vec![TEXT],
        false,
    )
    .await;
    let (executor, attempts) = observed(Executor::http_client().unwrap());
    let mut request = responses(&base);
    request
        .http
        .query
        .insert("key".into(), "private-query".into());
    let mut stream = executor.stream(&request).await.unwrap();
    let mut text = String::new();
    let error = loop {
        match stream.next().await {
            Ok(Some(Event::TextDelta(delta))) => text.push_str(delta.text.as_str().unwrap()),
            Ok(Some(_)) => {}
            Ok(None) => panic!("truncated stream succeeded"),
            Err(error) => break error,
        }
    };
    server.await.unwrap();
    assert_eq!(text, "partial");
    assert_eq!(error.reason, Reason::Transport, "{error}");
    assert_eq!(error.transport_kind, Some("ConnectionClosed"));
    assert!(error.message.contains("closed"), "{error}");
    let http = error.http.as_ref().unwrap();
    assert_eq!(http.status, Some(200));
    assert_eq!(http.request_id.as_deref(), Some("fixture-request"));
    for secret in [
        "synthetic-key",
        "other-secret",
        "private-query",
        "fixture-cookie",
    ] {
        assert!(!format!("{error:?}").contains(secret));
    }
    assert!(stream.next().await.unwrap().is_none());
    let attempts = attempts.lock().unwrap();
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        (attempts[1].phase, attempts[1].stage),
        (AttemptPhase::Failed, Some(AttemptStage::Stream))
    );
}

#[compio::test]
async fn openai_http_request_deadline_and_idle_read_have_distinct_stages() {
    for after_headers in [false, true] {
        let head = if after_headers {
            headers("200 OK", 100)
        } else {
            String::new()
        };
        let (base, release, server) = exchange("/v1/responses", head, vec![], true).await;
        let client = Executor::http_client().unwrap();
        let mut executor = Executor::new(client);
        if after_headers {
            executor.read_timeout = Some(TIMEOUT);
        } else {
            executor.request_timeout = Some(TIMEOUT);
        }
        let error = executor.generate(&responses(&base)).await.unwrap_err();
        release.send(()).unwrap();
        server.await.unwrap();
        assert_eq!(error.reason, Reason::Transport, "{error}");
        assert!(error.message.contains("timed out"), "{error}");
        assert!(
            error.message.contains(if after_headers {
                "response body"
            } else {
                "response headers"
            }),
            "{error}"
        );
        assert_eq!(error.http.unwrap().status, after_headers.then_some(200));
    }
}

#[compio::test]
async fn openai_http_abrupt_error_body_preserves_status_and_retry_hint() {
    let head = "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: 100\r\nX-Request-ID: fixture-limit\r\nRetry-After: 2\r\nX-RateLimit-Remaining-Tokens: 1234\r\n\r\n";
    let (base, _, server) = exchange(
        "/v1/responses",
        head.into(),
        vec!["{\"token\":\"other-secret"],
        false,
    )
    .await;
    let error = Executor::new(Executor::http_client().unwrap())
        .generate(&responses(&base))
        .await
        .unwrap_err();
    server.await.unwrap();
    assert_eq!(error.reason, Reason::RateLimit);
    assert_eq!(error.status, Some(429));
    assert_eq!(error.retry_after_ms, Some(2000.0));
    assert_eq!(
        error.rate_limit.as_ref().unwrap().remaining["tokens"],
        "1234"
    );
    assert!(
        error.message.contains("response body") && error.message.contains("closed"),
        "{error}"
    );
    assert_eq!(
        error.http.as_ref().unwrap().request_id.as_deref(),
        Some("fixture-limit")
    );
    assert!(!format!("{error:?}").contains("other-secret"));
}

#[compio::test]
async fn openai_http_clean_eof_without_terminal_reports_request_context() {
    let (base, _, server) = exchange(
        "/v1/responses",
        headers("200 OK", TEXT.len()),
        vec![TEXT],
        false,
    )
    .await;
    let error = Executor::new(Executor::http_client().unwrap())
        .generate(&responses(&base))
        .await
        .unwrap_err();
    server.await.unwrap();
    assert_eq!(error.reason, Reason::Transport, "{error}");
    assert!(error.message.contains("terminal"), "{error}");
    assert_eq!(
        error.http.unwrap().request_id.as_deref(),
        Some("fixture-request")
    );
}

#[compio::test]
async fn openai_http_malformed_frame_does_not_discard_earlier_output() {
    const BODY: &str = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"partial\"}\n\n",
        "data: not-json\n\n",
    );
    let (base, _, server) = exchange(
        "/v1/responses",
        headers("200 OK", BODY.len()),
        vec![BODY],
        false,
    )
    .await;
    let executor = Executor::new(Executor::http_client().unwrap());
    let mut stream = executor.stream(&responses(&base)).await.unwrap();
    let mut text = String::new();
    let error = loop {
        match stream.next().await {
            Ok(Some(Event::TextDelta(delta))) => text.push_str(delta.text.as_str().unwrap()),
            Ok(Some(_)) => {}
            Ok(None) => panic!("malformed stream succeeded"),
            Err(error) => break error,
        }
    };
    server.await.unwrap();
    assert_eq!(text, "partial");
    assert_eq!(error.reason, Reason::InvalidProviderOutput);
    assert_eq!(
        error.http.unwrap().request_id.as_deref(),
        Some("fixture-request")
    );
}

#[compio::test]
async fn openai_http2_reset_after_output_is_a_transport_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (reset, text_read) = oneshot::channel();
    let (release, finished) = oneshot::channel();
    let server = compio::runtime::spawn(async move {
        fn h2_frame(kind: u8, flags: u8, stream_id: u32, payload: &[u8]) -> Vec<u8> {
            let len = payload.len();
            let mut frame = Vec::with_capacity(9 + len);
            frame.extend_from_slice(&[
                ((len >> 16) & 0xff) as u8,
                ((len >> 8) & 0xff) as u8,
                (len & 0xff) as u8,
                kind,
                flags,
            ]);
            frame.extend_from_slice(&(stream_id & 0x7fff_ffff).to_be_bytes());
            frame.extend_from_slice(payload);
            frame
        }
        timeout(WAIT, async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let BufResult(res, preface) = socket.read_exact(vec![0u8; 24]).await;
            res.unwrap();
            assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
            socket
                .write_all(h2_frame(0x04, 0x00, 0, &[]))
                .await
                .0
                .unwrap();
            let stream_id = loop {
                let BufResult(res, header) = socket.read_exact([0u8; 9]).await;
                res.unwrap();
                let len = ((header[0] as usize) << 16)
                    | ((header[1] as usize) << 8)
                    | (header[2] as usize);
                let kind = header[3];
                let flags = header[4];
                let sid = u32::from_be_bytes([header[5] & 0x7f, header[6], header[7], header[8]]);
                if len > 0 {
                    let BufResult(res, _) = socket.read_exact(vec![0u8; len]).await;
                    res.unwrap();
                }
                match kind {
                    0x04 if flags & 0x01 == 0 => {
                        socket
                            .write_all(h2_frame(0x04, 0x01, 0, &[]))
                            .await
                            .0
                            .unwrap();
                    }
                    0x01 => {
                        assert!(sid > 0);
                        if flags & 0x04 == 0 {
                            loop {
                                let BufResult(res, ch) = socket.read_exact([0u8; 9]).await;
                                res.unwrap();
                                let clen = ((ch[0] as usize) << 16)
                                    | ((ch[1] as usize) << 8)
                                    | (ch[2] as usize);
                                if clen > 0 {
                                    let BufResult(res, _) =
                                        socket.read_exact(vec![0u8; clen]).await;
                                    res.unwrap();
                                }
                                if ch[4] & 0x04 != 0 {
                                    break;
                                }
                            }
                        }
                        break sid;
                    }
                    _ => {}
                }
            };
            let mut hpack = vec![0x88];
            for (name, value) in [
                ("content-type", "text/event-stream"),
                ("x-request-id", "fixture-h2-reset"),
            ] {
                hpack.push(0x00);
                hpack.push(name.len() as u8);
                hpack.extend_from_slice(name.as_bytes());
                hpack.push(value.len() as u8);
                hpack.extend_from_slice(value.as_bytes());
            }
            socket
                .write_all(h2_frame(0x01, 0x04, stream_id, &hpack))
                .await
                .0
                .unwrap();
            socket
                .write_all(h2_frame(0x00, 0x00, stream_id, TEXT.as_bytes()))
                .await
                .0
                .unwrap();
            text_read.await.unwrap();
            socket
                .write_all(h2_frame(0x03, 0x00, stream_id, &8u32.to_be_bytes()))
                .await
                .0
                .unwrap();
            let _ = finished.await;
        })
        .await
        .unwrap();
    });
    let _ = compio::rustls::crypto::ring::default_provider().install_default();
    let client = cyper::Client::builder()
        .use_rustls_default()
        .http2_prior_knowledge()
        .no_proxy()
        .build()
        .unwrap();
    let executor = Executor::new(client);
    let mut stream = executor.stream(&responses(&base)).await.unwrap();
    loop {
        if let Event::TextDelta(delta) = stream.next().await.unwrap().unwrap() {
            assert_eq!(delta.text.as_str(), Some("partial"));
            break;
        }
    }
    reset.send(()).unwrap();
    let error = stream.next().await.unwrap_err();
    let _ = release.send(());
    server.await.unwrap();
    assert_eq!(error.reason, Reason::Transport, "{error}");
    assert_eq!(error.transport_kind, Some("Http2StreamClosed"));
    assert_eq!(
        error.http.unwrap().request_id.as_deref(),
        Some("fixture-h2-reset")
    );
}

#[compio::test]
async fn openai_http_chat_done_finishes_before_socket_close_and_keeps_late_usage() {
    let chunks = vec![
        ": keepalive\r",
        "\n\r\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"answer\"}}]}\r\n\r",
        "\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3}}\r\n\r\n",
        "data: [DONE]\r",
        "\n\r\n",
    ];
    let (base, release, server) = exchange(
        "/v1/chat/completions",
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n"
            .into(),
        chunks,
        true,
    )
    .await;
    let mut executor = Executor::new(Executor::http_client().unwrap());
    executor.read_timeout = Some(TIMEOUT);
    let result = executor
        .generate(&request(model("openai-compatible-chat", &base, "gpt-4o")))
        .await;
    release.send(()).unwrap();
    server.await.unwrap();
    let response = result.unwrap();
    assert_eq!(response.finish_reason, FinishReason::Stop);
    assert_eq!(response.text().as_str(), Some("answer"));
    assert_eq!(response.usage.unwrap().input_tokens, Some(7.0));
}
