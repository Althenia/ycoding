use crate::terminal::{self, Frame};
use crossterm::style::{Attribute, Color};

pub(crate) fn hex(color: Option<Color>) -> String {
    match color {
        Some(Color::Rgb { r, g, b }) => format!("{r:02x}{g:02x}{b:02x}"),
        _ => "??????".into(),
    }
}

pub(crate) fn encode(frame: &Frame, (x, y, w, h): (usize, usize, usize, usize)) -> String {
    let mut out = vec![format!("panel {x} {y} {w} {h}")];
    for line in &frame.lines[y..y + h] {
        let cells = terminal::cells(line, frame.width)[x..x + w].to_vec();
        let text = cells.iter().map(|(_, t)| t.as_str()).collect::<String>();
        out.push(format!("|{}", text.trim_end()));
        let mut runs: Vec<(String, usize)> = Vec::new();
        for (style, text) in cells.iter().filter(|(_, t)| !t.is_empty()) {
            let blank = text == " ";
            let bold = !blank && style.attributes.has(Attribute::Bold);
            let key = format!(
                "{}/{}{}",
                if blank {
                    "-".into()
                } else {
                    hex(style.foreground_color)
                },
                hex(style.background_color),
                if bold { "b" } else { "" }
            );
            match runs.last_mut() {
                Some((last, n)) if *last == key => *n += 1,
                _ => runs.push((key, 1)),
            }
        }
        out.push(format!(
            "~{}",
            runs.iter()
                .map(|(k, n)| format!("{n}:{k}"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    out.join("\n") + "\n"
}

pub(crate) fn compare(name: &str, expected: &str, actual: &str) -> Option<String> {
    if expected == actual {
        return None;
    }
    let line = expected
        .lines()
        .zip(actual.lines())
        .position(|(a, b)| a != b)
        .unwrap_or(0);
    Some(format!(
        "{name}: first difference at fixture line {}\n expected {}\n   actual {}",
        line + 1,
        expected.lines().nth(line).unwrap_or(""),
        actual.lines().nth(line).unwrap_or("")
    ))
}

/// Projects the dialog text out of an encoded screen by its painted panel ink.
/// Coordinates and side gutters can differ between the recorded Bun viewport
/// and the centered native renderer.
pub(crate) fn relocated_dialog_text(encoded: &str) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    let mut rows = encoded.lines().skip(1);
    let mut text = String::new();
    while let (Some(line), Some(style)) = (rows.next(), rows.next()) {
        let mut at = 0;
        let mut left = None;
        let mut right = 0;
        for run in style.trim_start_matches('~').split_whitespace() {
            let Some((count, tone)) = run.split_once(':') else {
                continue;
            };
            let Ok(count) = count.parse::<usize>() else {
                continue;
            };
            let bg = tone
                .rsplit_once('/')
                .map_or("", |(_, bg)| bg.get(..6).unwrap_or(bg));
            if matches!(bg, "1d2128" | "79b8ff") {
                left.get_or_insert(at);
                right = at + count;
            }
            at += count;
        }
        if let Some(left) = left {
            text.extend(
                line.strip_prefix('|')
                    .unwrap_or(line)
                    .graphemes(true)
                    .skip(left)
                    .take(right - left),
            );
            text.push(' ');
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn compare_relocated_dialog(name: &str, expected: &str, actual: &str) -> Option<String> {
    compare(
        name,
        &relocated_dialog_text(expected),
        &relocated_dialog_text(actual),
    )
}

pub(crate) fn fixture(name: &str) -> String {
    let path = format!("{FIXTURES}/{name}");
    std::fs::read_to_string(&path).unwrap_or_else(|error| missing(&path, error))
}

pub(crate) fn fixture_names(prefix: &str, suffix: &str) -> Vec<String> {
    let mut names = std::fs::read_dir(FIXTURES)
        .unwrap_or_else(|error| missing(FIXTURES, error))
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            let stem = name.strip_suffix(suffix)?;
            stem.starts_with(prefix).then(|| stem.to_owned())
        })
        .collect::<Vec<_>>();
    names.sort();
    if names.is_empty() {
        missing(&format!("{FIXTURES}/{prefix}*{suffix}"), "no files")
    }
    names
}

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn missing(path: &str, error: impl std::fmt::Display) -> ! {
    panic!("required native TUI test fixture {path}: {error}")
}

pub(crate) fn localize(frame: &mut Frame) {
    let version = format!("v{}", crate::launch::VERSION);
    let extra = terminal::cell_width(&version).saturating_sub(6);
    let Some(line) = frame
        .lines
        .iter_mut()
        .find(|line| line.spans.iter().any(|(_, text)| *text == version))
    else {
        return;
    };
    for (_, text) in &mut line.spans {
        if *text == version {
            *text = "vlocal".into();
        }
    }
    if let Some((_, fill)) = line
        .spans
        .iter_mut()
        .filter(|(_, text)| !text.is_empty() && text.trim().is_empty())
        .max_by_key(|(_, text)| text.len())
    {
        fill.push_str(&" ".repeat(extra));
    }
    line.text = line.spans.iter().map(|(_, text)| text.as_str()).collect();
}

pub(crate) struct Peer {
    socket: ycoding_moq::Carrier,
    connection: ycoding_protocol::connection::Connection,
}

const PEER_SOURCE: &str = "epoch_fixture";
const PEER_CONNECTION: &str = "conn_fixture";

pub(crate) async fn peer() -> (ycoding_client::Client, Peer) {
    use compio::{
        BufResult,
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
    };
    use std::collections::BTreeSet;
    use ycoding_client::{Client, Endpoint};
    use ycoding_moq::{Incoming, Listener, Mapping, Options};
    use ycoding_protocol::{
        OPERATIONS,
        connection::{Budgets, Config, Connection},
        decode_strict, limits, v5,
    };

    let mut listener = Listener::bind("127.0.0.1".parse().unwrap()).unwrap();
    let health = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://127.0.0.1:{}/", health.local_addr().unwrap().port());
    let document = serde_json::json!({
        "healthy": true,
        "version": "fixture",
        "pid": 4242,
        "sourceEpoch": PEER_SOURCE,
        "moq": {"port": listener.port(), "certificateSha256": listener.certificate_sha256()},
    })
    .to_string();
    let health_task = compio::runtime::spawn(async move {
        let (mut socket, _) = health.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let BufResult(res, byte) = socket.read_exact([0u8; 1]).await;
            res.unwrap();
            request.push(byte[0]);
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{document}",
            document.len()
        );
        socket.write_all(response.into_bytes()).await.0.unwrap();
    });
    let options = Options::new(limits::CLIENT_FRAME_BYTES);
    let (client, peer) = futures_util::join!(
        Client::connect(Endpoint::explicit(&origin, None).unwrap()),
        async {
            let request = listener.accept().await.unwrap();
            let socket = request.accept_with_options(options).await.unwrap();
            let tracks = socket.mapping() == Mapping::Tracks;
            let connection = Connection::new(
                Config {
                    local_role: v5::PeerRole::Server,
                    peer_role: v5::PeerRole::LocalClient,
                    source_epoch: PEER_SOURCE.into(),
                    connection_epoch: PEER_CONNECTION.into(),
                    budgets: Budgets::default(),
                    authorized_sessions: BTreeSet::new(),
                    authorized_workspaces: BTreeSet::new(),
                    reservation: None,
                    event_types: BTreeSet::new(),
                    tracks,
                },
                OPERATIONS.clone(),
                0,
            )
            .unwrap();
            let mut peer = Peer { socket, connection };
            let Incoming::Frame(bytes) = peer.socket.recv().await else {
                panic!("expected open frame");
            };
            let token = peer.connection.admit_incoming(bytes.len() as u64).unwrap();
            let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
            assert!(
                peer.connection
                    .accept_incoming(&token, frame, 0)
                    .unwrap()
                    .is_empty()
            );
            peer.flush();
            peer
        }
    );
    health_task.await.unwrap();
    (client.unwrap(), peer)
}

impl Peer {
    fn flush(&mut self) {
        use prost::Message as _;
        use ycoding_protocol::connection::Decision;
        while let Some(prepared) = self.connection.prepare_handoff(0) {
            let bytes = prepared.frame().encode_to_vec();
            assert!(matches!(
                self.connection
                    .handoff(prepared, bytes.len() as u64, 0)
                    .unwrap()
                    .as_slice(),
                [Decision::Send(_)]
            ));
            assert!(self.socket.send(bytes));
        }
    }

    /// Answers the next request with `data` as its successful result and
    /// returns the request's operation name and body.
    pub(crate) async fn answer(&mut self, data: serde_json::Value) -> (String, serde_json::Value) {
        self.settle(Some(Ok(data))).await
    }

    /// Answers the next request with a typed `type_name` error carrying `data`.
    pub(crate) async fn reject(
        &mut self,
        type_name: &str,
        data: serde_json::Value,
    ) -> (String, serde_json::Value) {
        self.settle(Some(Err((type_name, data)))).await
    }

    /// Accepts the next request without ever settling it.
    pub(crate) async fn ignore(&mut self) -> (String, serde_json::Value) {
        self.settle(None).await
    }

    async fn settle(
        &mut self,
        reply: Option<Result<serde_json::Value, (&str, serde_json::Value)>>,
    ) -> (String, serde_json::Value) {
        use prost::Message as _;
        use ycoding_moq::Incoming;
        use ycoding_protocol::{
            OPERATIONS, connection::Decision, decode_strict, domain_json, limits, v5,
        };
        loop {
            let Incoming::Frame(bytes) = self.socket.recv().await else {
                panic!("unexpected close before a request");
            };
            let token = self.connection.admit_incoming(bytes.len() as u64).unwrap();
            let frame = decode_strict::<v5::Frame>(&bytes).unwrap();
            let is_request = matches!(frame.body, Some(v5::frame::Body::Request(_)));
            let ordinal = frame.delivery_ordinal;
            let decisions = self.connection.accept_incoming(&token, frame, 0).unwrap();
            if is_request {
                self.connection
                    .consume(v5::LedgerClass::Normal, ordinal.unwrap(), 0)
                    .unwrap();
            }
            for decision in decisions {
                let Decision::Request(request) = decision else {
                    continue;
                };
                let operation = OPERATIONS
                    .iter()
                    .find(|op| op.operation_id == request.operation_id)
                    .unwrap();
                let body = crate::wire::decode(
                    domain_json::decode(&operation.request_type, &request.payload).unwrap(),
                )
                .unwrap();
                let Some(reply) = reply else {
                    self.flush();
                    return (operation.diagnostic_name.clone(), body);
                };
                let typed = |type_name: &str, data| v5::TypedPayload {
                    type_name: type_name.to_owned(),
                    payload: domain_json::encode(
                        type_name,
                        &crate::wire::encode(data),
                        limits::INLINE_BODY_BYTES as usize,
                    )
                    .unwrap(),
                };
                let result = v5::frame::Body::Result(v5::Result {
                    request_id: request.request_id,
                    operation_id: request.operation_id,
                    settlement: operation.settlement,
                    outcome: Some(match reply {
                        Ok(data) => {
                            v5::result::Outcome::Success(typed(&operation.result_type, data))
                        }
                        Err((type_name, data)) => {
                            v5::result::Outcome::Error(typed(type_name, data))
                        }
                    }),
                });
                let reserved = v5::Frame {
                    revision: limits::REVISION as u32,
                    connection_epoch: Some(PEER_CONNECTION.into()),
                    ledger: Some(v5::LedgerClass::Normal as i32),
                    delivery_ordinal: Some(u64::MAX),
                    tiny_consumed_through: Some(u64::MAX),
                    body: Some(result.clone()),
                }
                .encoded_len() as u64;
                self.connection.enqueue(result, reserved, 0).unwrap();
                self.flush();
                return (operation.diagnostic_name.clone(), body);
            }
            self.flush();
        }
    }
}
