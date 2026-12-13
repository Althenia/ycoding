use compio::{BufResult, io::AsyncWriteExt, net::TcpStream};
use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, BufRead, Read as _, Write},
    time::Duration,
};
use url::Url;

pub(crate) const HELP: &str = "\
Usage: ycoding mcp [flags]

  --stdio            Run the MCP stdio transport (default)
  --server <url>     Connect to a server
  --standalone       Run with a private server
  -h, --help         Print this help without a backend
";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Options {
    pub server: Option<String>,
    pub standalone: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Invocation {
    Help,
    Run(Options),
}

pub(crate) fn parse(args: Vec<OsString>) -> io::Result<Invocation> {
    let mut server = None;
    let mut standalone = false;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let text = arg
            .to_str()
            .ok_or_else(|| io::Error::other("Invalid UTF-8 argument"))?;
        match text {
            "-h" | "--help" => return Ok(Invocation::Help),
            "--stdio" => {}
            "--standalone" => standalone = true,
            "--server" => {
                let next = iter
                    .next()
                    .and_then(|value| value.into_string().ok())
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| io::Error::other("Missing value for --server"))?;
                server = Some(next);
            }
            other if other.starts_with("--server=") => {
                let value = other.trim_start_matches("--server=");
                if value.trim().is_empty() {
                    return Err(io::Error::other("Missing value for --server"));
                }
                server = Some(value.to_owned());
            }
            other => return Err(io::Error::other(format!("Unexpected argument: {other}"))),
        }
    }
    if server.is_some() && standalone {
        return Err(io::Error::other(
            "Cannot combine --server with --standalone",
        ));
    }
    Ok(Invocation::Run(Options { server, standalone }))
}

pub(crate) fn run(options: Options) -> io::Result<()> {
    let runtime = compio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let args = crate::launch::Arguments::operator(options.server, options.standalone);
        let location = args.location()?;
        let never = std::future::pending::<()>();
        let mut never = std::pin::pin!(never);
        let Some((mut target, _, _)) =
            crate::launch::Target::prepare(args, location, never.as_mut()).await?
        else {
            return Err(io::Error::other("connection cancelled"));
        };
        let result = async {
            let client = target.connect_operator().await?;
            let origin = client.origin().clone();
            let password = client.password().map(str::to_owned);
            let bridged = bridge_stdio(&origin, password.as_deref()).await;
            let closed = client.shutdown().await.map_err(io::Error::other);
            bridged.and(closed)
        }
        .await;
        let closed = target.close().await;
        result.and(closed)
    })
}

const MAX_LINE: usize = 16 * 1024 * 1024;
const MAX_IN_FLIGHT: usize = 16;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(8);
const CALL_TIMEOUT: Duration = Duration::from_secs(3600);

fn oversized() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "MCP message exceeds byte limit")
}

async fn bridge_stdio(origin: &Url, password: Option<&str>) -> io::Result<()> {
    bridge(io::stdin(), io::stdout(), origin, password)
        .await
        .map(drop)
}

async fn bridge<W: Write + Send + 'static>(
    reader: impl io::Read + Send + 'static,
    mut stdout: W,
    origin: &Url,
    password: Option<&str>,
) -> io::Result<W> {
    let (tx, rx) = async_channel::bounded::<io::Result<String>>(2);
    std::thread::spawn(move || {
        let mut locked = io::BufReader::new(reader);
        loop {
            let mut line = String::new();
            match locked
                .by_ref()
                .take((MAX_LINE + 1) as u64)
                .read_line(&mut line)
            {
                Ok(n) if n > MAX_LINE => {
                    let _ = tx.send_blocking(Err(oversized()));
                    break;
                }
                Ok(0) => break,
                Ok(_) => {
                    if tx.send_blocking(Ok(line)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = tx.send_blocking(Err(error));
                    break;
                }
            }
        }
    });
    let (out_tx, out_rx) = async_channel::bounded::<String>(2);
    let writer = compio::runtime::spawn_blocking(move || -> io::Result<W> {
        while let Ok(reply) = out_rx.recv_blocking() {
            stdout.write_all(reply.as_bytes())?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
        Ok(stdout)
    });
    let dispatched = dispatch(rx, out_tx, origin, password).await;
    let write_result = writer
        .await
        .map_err(|error| io::Error::other(format!("stdout writer failed: {error}")))?;
    dispatched.and(write_result)
}

async fn dispatch(
    rx: async_channel::Receiver<io::Result<String>>,
    out_tx: async_channel::Sender<String>,
    origin: &Url,
    password: Option<&str>,
) -> io::Result<()> {
    type Lane = FuturesUnordered<compio::runtime::JoinHandle<io::Result<()>>>;
    let mut requests = Lane::new();
    let mut pings = Lane::new();
    let mut notifications = Lane::new();
    let mut read_error = None;
    while let Ok(item) = rx.recv().await {
        let line = match item {
            Ok(line) => line,
            Err(error) => {
                read_error = Some(error);
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let (id, lane, limit, timeout) = {
            let message = serde_json::from_str::<Value>(&line).ok();
            let method = message
                .as_ref()
                .and_then(|v| v.get("method"))
                .and_then(Value::as_str);
            let id = match message.as_ref() {
                Some(value) if method.is_some() => value.get("id").cloned(),
                Some(value) if value.get("result").is_some() || value.get("error").is_some() => {
                    None
                }
                _ => Some(Value::Null),
            };
            let (lane, limit, timeout) = match method {
                _ if id.is_none() => (&mut notifications, 1, CONTROL_TIMEOUT),
                Some("ping") => (&mut pings, 1, CONTROL_TIMEOUT),
                Some("tools/call") => (&mut requests, MAX_IN_FLIGHT, CALL_TIMEOUT),
                _ => (&mut requests, MAX_IN_FLIGHT, CONTROL_TIMEOUT),
            };
            (id, lane, limit, timeout)
        };
        while let Some(Some(done)) = lane.next().now_or_never() {
            done??;
        }
        if lane.len() >= limit {
            if let Some(id) = id {
                let reply = error_json(id, -32000, "MCP bridge overloaded; request not sent");
                out_tx.send(reply).await.map_err(io::Error::other)?;
                continue;
            }
            if let Some(done) = lane.next().await {
                done??;
            }
        }
        let origin = origin.clone();
        let password = password.map(str::to_owned);
        let out_tx = out_tx.clone();
        lane.push(compio::runtime::spawn(async move {
            if let Some(reply) =
                handle_line(line.trim(), id, &origin, password.as_deref(), timeout).await
            {
                out_tx.send(reply).await.map_err(io::Error::other)?;
            }
            Ok(())
        }));
    }
    for mut lane in [requests, pings, notifications] {
        while let Some(done) = lane.next().await {
            done??;
        }
    }
    read_error.map_or(Ok(()), Err)
}

async fn handle_line(
    line: &str,
    id: Option<Value>,
    origin: &Url,
    password: Option<&str>,
    timeout: Duration,
) -> Option<String> {
    let result = compio::time::timeout(timeout, post_mcp(origin, password, line)).await;
    match result.unwrap_or_else(|_| Err(timed_out())) {
        Ok((202, _)) => None,
        Ok((200, body)) => {
            let body = body.trim();
            (!body.is_empty()).then(|| body.to_owned())
        }
        Ok((status, body)) => id.map(|id| {
            let message = if body.trim().is_empty() {
                format!("MCP server returned HTTP {status}")
            } else {
                format!("MCP server returned HTTP {status}: {}", body.trim())
            };
            error_json(id, -32001, &message)
        }),
        Err(error) => id.map(|id| error_json(id, -32001, &error.to_string())),
    }
}

fn timed_out() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "MCP request timed out; outcome unknown",
    )
}

fn error_json(id: Value, code: i32, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
    .to_string()
}

async fn post_mcp(origin: &Url, password: Option<&str>, body: &str) -> io::Result<(u16, String)> {
    if origin.scheme() != "http" {
        return Err(io::Error::other(format!(
            "Unsupported MCP scheme: {}",
            origin.scheme()
        )));
    }
    let host = origin
        .host_str()
        .ok_or_else(|| io::Error::other("MCP endpoint is missing a host"))?;
    let port = origin
        .port_or_known_default()
        .ok_or_else(|| io::Error::other("MCP endpoint is missing a port"))?;
    let host_header = match origin.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    let mut request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host_header}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(password) = password {
        let token = crate::terminal::base64(format!("ycoding:{password}").as_bytes());
        request.push_str(&format!("Authorization: Basic {token}\r\n"));
    }
    request.push_str("\r\n");
    let mut stream = compio::time::timeout(CONTROL_TIMEOUT, async {
        let mut stream = TcpStream::connect((host, port)).await?;
        stream.write_all(request).await.0?;
        stream.write_all(body.to_owned()).await.0?;
        compio::io::AsyncWrite::flush(&mut stream).await?;
        Ok::<_, io::Error>(stream)
    })
    .await
    .map_err(|_| timed_out())??;

    let mut raw = Vec::new();
    loop {
        let BufResult(read, bytes) =
            compio::io::AsyncRead::read(&mut stream, Vec::with_capacity(16 * 1024)).await;
        let count = read?;
        if count == 0 {
            break;
        }
        if raw.len() + count > MAX_LINE {
            return Err(oversized());
        }
        raw.extend_from_slice(&bytes[..count]);
    }
    parse_http_response(&raw)
}

fn parse_http_response(raw: &[u8]) -> io::Result<(u16, String)> {
    let header_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| io::Error::other("Malformed HTTP response from MCP server"))?;
    let head = String::from_utf8_lossy(&raw[..header_end]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| io::Error::other("Missing HTTP status code from MCP server"))?;
    let chunked = head.lines().any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
        })
    });
    let payload = &raw[header_end + 4..];
    let bytes = if chunked {
        decode_chunked(payload)?
    } else {
        payload.to_vec()
    };
    let body = String::from_utf8(bytes)
        .map_err(|_| io::Error::other("MCP server response was not UTF-8"))?;
    Ok((status, body))
}

fn decode_chunked(mut input: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let Some(end) = input.windows(2).position(|window| window == b"\r\n") else {
            return Err(io::Error::other("Truncated chunked HTTP response"));
        };
        let size_line = std::str::from_utf8(&input[..end])
            .map_err(|_| io::Error::other("Invalid chunk header"))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| io::Error::other("Invalid chunk size"))?;
        input = &input[end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if input.len() < size + 2 {
            return Err(io::Error::other("Truncated chunk body"));
        }
        out.extend_from_slice(&input[..size]);
        input = &input[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compio::{
        BufResult,
        io::{AsyncRead, AsyncWrite, AsyncWriteExt},
        net::TcpListener,
    };
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_help_server_standalone_and_rejects_conflicts() {
        assert_eq!(parse(os(&["--help"])).unwrap(), Invocation::Help);
        assert_eq!(parse(os(&["-h"])).unwrap(), Invocation::Help);
        assert_eq!(
            parse(os(&[])).unwrap(),
            Invocation::Run(Options {
                server: None,
                standalone: false,
            })
        );
        assert_eq!(
            parse(os(&["--server", "http://127.0.0.1:4096"])).unwrap(),
            Invocation::Run(Options {
                server: Some("http://127.0.0.1:4096".into()),
                standalone: false,
            })
        );
        assert_eq!(
            parse(os(&["--standalone"])).unwrap(),
            Invocation::Run(Options {
                server: None,
                standalone: true,
            })
        );
        assert!(parse(os(&["--server", "http://127.0.0.1:4096", "--standalone"])).is_err());
    }

    #[test]
    fn parses_stdio_flag_used_by_dots_launcher() {
        assert_eq!(
            parse(os(&["--stdio"])).unwrap(),
            Invocation::Run(Options {
                server: None,
                standalone: false,
            })
        );
        assert_eq!(
            parse(os(&["--stdio", "--server", "http://127.0.0.1:4096"])).unwrap(),
            Invocation::Run(Options {
                server: Some("http://127.0.0.1:4096".into()),
                standalone: false,
            })
        );
    }

    #[test]
    fn forwards_json_rpc_lines_with_basic_auth_ignores_202_and_recovers_from_errors() {
        let rt = compio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let received = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
            let captured = received.clone();

            let server = compio::runtime::spawn(async move {
                for _ in 0..3 {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut raw = Vec::new();
                    let body = loop {
                        let BufResult(res, buf) = socket.read(Vec::with_capacity(4096)).await;
                        let read = res.unwrap();
                        if read == 0 {
                            break String::new();
                        }
                        raw.extend_from_slice(&buf[..read]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&raw[..pos]).to_string();
                            let len = head
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())?
                                })
                                .unwrap_or(0);
                            if raw.len() >= pos + 4 + len {
                                let body = String::from_utf8_lossy(&raw[pos + 4..pos + 4 + len])
                                    .to_string();
                                let auth = head
                                    .lines()
                                    .find_map(|line| {
                                        let (k, v) = line.split_once(':')?;
                                        k.eq_ignore_ascii_case("authorization")
                                            .then(|| v.trim().to_owned())
                                    })
                                    .unwrap_or_default();
                                let path = head.lines().next().unwrap_or_default().to_owned();
                                captured.lock().unwrap().push((path, auth, body.clone()));
                                break body;
                            }
                        }
                    };
                    let parsed: Value = serde_json::from_str(&body).unwrap();
                    let response = match parsed["method"].as_str() {
                        Some("tools/list") => {
                            let body = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#;
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        Some("notifications/initialized") => {
                            "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                .to_owned()
                        }
                        _ => {
                            let body = "unauthorized";
                            format!(
                                "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                    };
                    socket.write_all(response).await.0.unwrap();
                    let _ = socket.shutdown().await;
                }
            });

            let input = [
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string(),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call"}).to_string(),
            ]
            .join("\n")
                + "\n";
            let origin = Url::parse(&format!("http://{addr}")).unwrap();
            let out = bridge(
                io::Cursor::new(input),
                Vec::new(),
                &origin,
                Some("secret-pass"),
            )
            .await
            .unwrap();
            server.await.unwrap();

            let requests = received.lock().unwrap();
            assert_eq!(requests.len(), 3);
            assert!(requests.iter().all(|(path, _, _)| path.starts_with("POST /mcp HTTP/1.1")));
            assert!(requests.iter().all(|(_, auth, _)| {
                auth == &format!("Basic {}", crate::terminal::base64(b"ycoding:secret-pass"))
            }));

            let lines: Vec<Value> = String::from_utf8(out)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(lines.len(), 2, "202 Accepted must not emit a stdout line");
            let first = lines.iter().find(|line| line["id"] == 1).unwrap();
            assert_eq!(first["result"]["tools"], json!([]));
            let second = lines.iter().find(|line| line["id"] == 2).unwrap();
            assert_eq!(second["error"]["code"], -32001);
        });
    }

    #[test]
    fn bridge_rejects_oversized_unterminated_input_before_dispatch() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            let line = vec![b'a'; 16 * 1024 * 1024 + 1];
            let origin = Url::parse("http://127.0.0.1:0").unwrap();
            let result = bridge(io::Cursor::new(line), Vec::new(), &origin, None).await;
            assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::InvalidData));
        });
    }

    #[test]
    fn stdio_stalled_http_response_reports_unknown_outcome_with_request_id() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
            let request = json!({"jsonrpc":"2.0","method":"tools/call","id":"slow",
                "params":{"name":"session_wait","arguments":{"sessionID":"ses_fixture"}}});
            let line = request.to_string();
            let (reply, (socket, received)) =
                compio::time::timeout(Duration::from_secs(5), async {
                    futures_util::join!(
                        handle_line(
                            &line,
                            Some(json!("slow")),
                            &origin,
                            None,
                            Duration::from_millis(250)
                        ),
                        receive_post(&listener)
                    )
                })
                .await
                .expect("a stalled HTTP response must release the dispatch slot");
            drop(socket);
            assert_eq!(received, request);
            let reply: Value = serde_json::from_str(&reply.unwrap()).unwrap();
            assert_eq!(reply["id"], "slow");
            assert_eq!(reply["error"]["code"], -32001);
            assert!(
                reply["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("outcome unknown")
            );
        });
    }

    #[test]
    fn stdio_saturation_keeps_cancellation_live_and_rejects_excess_calls() {
        compio::runtime::Runtime::new().unwrap().block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
            let (tx, rx) = async_channel::bounded(2);
            let (out_tx, out_rx) = async_channel::bounded::<String>(2);
            let call = |id: usize| json!({"jsonrpc":"2.0","method":"tools/call","id":id,
                "params":{"name":"session_wait","arguments":{"sessionID":"ses_fixture"}}});
            let cancel = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}});
            let ping = json!({"jsonrpc":"2.0","method":"ping","id":"check"});
            let peer = async {
                let mut held = std::collections::BTreeMap::new();
                for id in 1..=16 {
                    tx.send(Ok(call(id).to_string())).await.unwrap();
                    let (socket, message) = receive_post(&listener).await;
                    assert_eq!(message, call(id));
                    held.insert(id, socket);
                }
                tx.send(Ok(call(17).to_string())).await.unwrap();
                tx.send(Ok(ping.to_string())).await.unwrap();
                tx.send(Ok(cancel.to_string())).await.unwrap();
                drop(tx);
                let mut cancelled = false;
                let mut pinged = false;
                for _ in 0..2 {
                    let (mut socket, message) = receive_post(&listener).await;
                    if message == cancel {
                        cancelled = true;
                        socket.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.0.unwrap();
                    } else {
                        assert_eq!(message, ping, "excess tools/call reached the backend");
                        pinged = true;
                        respond(socket, json!({"jsonrpc":"2.0","id":"check","result":{}})).await;
                    }
                }
                assert!(cancelled && pinged);
                for (id, socket) in held {
                    respond(socket, json!({"jsonrpc":"2.0","id":id,"result":{"finished":id}})).await;
                }
            };
            let output = async {
                let mut replies = Vec::new();
                while let Ok(reply) = out_rx.recv().await {
                    replies.push(serde_json::from_str::<Value>(&reply).unwrap());
                }
                replies
            };
            let (result, (), replies) = compio::time::timeout(std::time::Duration::from_secs(5), async {
                futures_util::join!(dispatch(rx, out_tx, &origin, None), peer, output)
            }).await.expect("16 held calls blocked notifications/cancelled");
            result.unwrap();
            assert_eq!(replies.len(), 18, "notifications have no reply");
            for id in 1..=16 {
                assert!(replies.contains(&json!({"jsonrpc":"2.0","id":id,"result":{"finished":id}})));
            }
            assert!(replies.contains(&json!({"jsonrpc":"2.0","id":"check","result":{}})));
            let excess = replies.iter().find(|reply| reply["id"] == 17).unwrap();
            assert_eq!(excess["error"]["code"], -32000);
            assert!(excess["error"]["message"].as_str().unwrap().contains("overloaded"));
        });
    }

    async fn receive_post(listener: &TcpListener) -> (TcpStream, Value) {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut raw = Vec::new();
        loop {
            let BufResult(res, buf) = socket.read(Vec::with_capacity(4096)).await;
            let count = res.unwrap();
            assert_ne!(count, 0);
            raw.extend_from_slice(&buf[..count]);
            let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = std::str::from_utf8(&raw[..end]).unwrap();
            assert_eq!(head.lines().next(), Some("POST /mcp HTTP/1.1"));
            assert!(
                head.lines()
                    .any(|line| line == "Content-Type: application/json")
            );
            let size: usize = head
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse()
                .unwrap();
            if raw.len() >= end + 4 + size {
                return (socket, serde_json::from_slice(&raw[end + 4..]).unwrap());
            }
        }
    }

    async fn respond(mut socket: TcpStream, reply: Value) {
        let body = reply.to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response).await.0.unwrap();
    }

    #[test]
    fn bridge_handles_concurrent_requests_without_head_of_line_blocking() {
        let rt = compio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = compio::runtime::spawn(async move {
                let mut tasks = Vec::new();
                for _ in 0..2 {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    tasks.push(compio::runtime::spawn(async move {
                        let mut raw = Vec::new();
                        let body = loop {
                            let BufResult(res, buf) = socket.read(Vec::with_capacity(4096)).await;
                            let read = res.unwrap();
                            if read == 0 {
                                return;
                            }
                            raw.extend_from_slice(&buf[..read]);
                            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                let head = String::from_utf8_lossy(&raw[..pos]).to_string();
                                let len = head
                                    .lines()
                                    .find_map(|line| {
                                        let (k, v) = line.split_once(':')?;
                                        k.eq_ignore_ascii_case("content-length")
                                            .then(|| v.trim().parse::<usize>().ok())?
                                    })
                                    .unwrap_or(0);
                                if raw.len() >= pos + 4 + len {
                                    break String::from_utf8_lossy(&raw[pos + 4..pos + 4 + len])
                                        .to_string();
                                }
                            }
                        };
                        let parsed: Value = serde_json::from_str(&body).unwrap();
                        let id = parsed["id"].as_i64().unwrap();
                        if id == 1 {
                            compio::time::sleep(std::time::Duration::from_millis(80)).await;
                        }
                        let reply = json!({"jsonrpc":"2.0","id":id,"result":{}}).to_string();
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                            reply.len()
                        );
                        socket.write_all(response).await.0.unwrap();
                        let _ = socket.shutdown().await;
                    }));
                }
                for task in tasks {
                    let _ = task.await;
                }
            });

            let input = [
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call"}).to_string(),
                json!({"jsonrpc":"2.0","id":2,"method":"ping"}).to_string(),
            ]
            .join("\n")
                + "\n";
            let origin = Url::parse(&format!("http://{addr}")).unwrap();
            let out = bridge(io::Cursor::new(input), Vec::new(), &origin, None)
                .await
                .unwrap();
            server.await.unwrap();
            let ids: Vec<i64> = String::from_utf8(out)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap()["id"].as_i64().unwrap())
                .collect();
            assert_eq!(
                ids,
                vec![2, 1],
                "fast ping (id=2) must complete before slow tools/call (id=1)"
            );
        });
    }
}
