use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, BufRead, Write},
};
#[cfg(test)]
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
};
use url::Url;

pub(crate) const HELP: &str = "\
Usage: ycoding mcp [flags]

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
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let args = crate::launch::Arguments::operator(options.server, options.standalone);
        let never = std::future::pending::<()>();
        tokio::pin!(never);
        let Some((mut target, _, _)) = crate::launch::Target::prepare(args, never.as_mut()).await?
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

async fn bridge_stdio(origin: &Url, password: Option<&str>) -> io::Result<()> {
    let (tx, mut rx) = mpsc::channel::<io::Result<String>>(64);
    std::thread::spawn(move || {
        let stdin = io::stdin();
        let mut locked = stdin.lock();
        loop {
            let mut line = String::new();
            match locked.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if tx.blocking_send(Ok(line)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = tx.blocking_send(Err(error));
                    break;
                }
            }
        }
    });
    let mut stdout = io::stdout();
    while let Some(item) = rx.recv().await {
        let line = item?;
        if let Some(reply) = handle_line(&line, origin, password).await {
            stdout.write_all(reply.as_bytes())?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) async fn bridge<R, W>(
    mut reader: R,
    mut writer: W,
    origin: &Url,
    password: Option<&str>,
) -> io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        if let Some(reply) = handle_line(&line, origin, password).await {
            writer.write_all(reply.as_bytes()).await?;
            writer.write_all(b"\n").await?;
            writer.flush().await?;
        }
    }
}

async fn handle_line(line: &str, origin: &Url, password: Option<&str>) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let id = request_id(trimmed);
    match post_mcp(origin, password, trimmed).await {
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

fn request_id(line: &str) -> Option<Value> {
    let parsed: Value = serde_json::from_str(line).ok()?;
    parsed.get("id").cloned()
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
    let mut stream = TcpStream::connect((host, port)).await?;
    let mut request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host_header}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(password) = password {
        let token = crate::terminal::base64(format!("ycoding:{password}").as_bytes());
        request.push_str(&format!("Authorization: Basic {token}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.flush().await?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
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
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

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
    fn forwards_json_rpc_lines_with_basic_auth_ignores_202_and_recovers_from_errors() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let received = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
            let captured = received.clone();

            let server = tokio::spawn(async move {
                for step in 0..3 {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let read = socket.read(&mut buf).await.unwrap();
                        if read == 0 {
                            break;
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
                                captured.lock().unwrap().push((path, auth, body));
                                break;
                            }
                        }
                    }
                    let response = match step {
                        0 => {
                            let body = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#;
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        1 => "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned(),
                        _ => {
                            let body = "unauthorized";
                            format!(
                                "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                    };
                    socket.write_all(response.as_bytes()).await.unwrap();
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
            let mut out = Vec::new();
            bridge(
                BufReader::new(input.as_bytes()),
                &mut out,
                &origin,
                Some("secret-pass"),
            )
            .await
            .unwrap();
            server.await.unwrap();

            let requests = received.lock().unwrap();
            assert_eq!(requests.len(), 3);
            assert!(requests[0].0.starts_with("POST /mcp HTTP/1.1"));
            assert_eq!(
                requests[0].1,
                format!("Basic {}", crate::terminal::base64(b"ycoding:secret-pass"))
            );

            let lines: Vec<Value> = String::from_utf8(out)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(lines.len(), 2, "202 Accepted must not emit a stdout line");
            assert_eq!(lines[0]["id"], 1);
            assert_eq!(lines[0]["result"]["tools"], json!([]));
            assert_eq!(lines[1]["id"], 2);
            assert_eq!(lines[1]["error"]["code"], -32001);
        });
    }
}
