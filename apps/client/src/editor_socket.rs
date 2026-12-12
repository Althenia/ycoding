use compio_ws::tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig};
use futures_util::{FutureExt, pin_mut, select, select_biased};
use see::sync as watch;
use serde_json::{Value, json};
use std::{future::Future, io::Read, path::Path, time::Duration};

const MAX_MESSAGE: usize = 2 * 1024 * 1024;

fn connection(directory: &str) -> Option<(String, Option<String>)> {
    for key in ["CLAUDE_CODE_SSE_PORT", "YCODING_EDITOR_SSE_PORT"] {
        if let Some(port) = std::env::var(key)
            .ok()
            .and_then(|v| v.parse::<u16>().ok())
            .filter(|p| *p > 0)
        {
            return Some((format!("ws://127.0.0.1:{port}"), None));
        }
    }
    discover(
        Path::new(&std::env::var_os("HOME")?)
            .join(".claude/ide")
            .as_path(),
        directory,
    )
}

fn discover(root: &Path, directory: &str) -> Option<(String, Option<String>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        let Some(port) = path
            .file_stem()
            .and_then(|p| p.to_str())
            .filter(|p| p.bytes().all(|c| c.is_ascii_digit()))
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p > 0)
        else {
            continue;
        };
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        let Some(metadata) = entry
            .metadata()
            .ok()
            .filter(|m| m.is_file() && m.len() <= 65536)
        else {
            continue;
        };
        let mut bytes = Vec::new();
        let Some(value) = std::fs::File::open(&path)
            .ok()
            .and_then(|file| file.take(65537).read_to_end(&mut bytes).ok())
            .filter(|size| *size <= 65536)
            .and_then(|_| serde_json::from_slice::<Value>(&bytes).ok())
        else {
            continue;
        };
        if value.get("transport").is_some_and(|t| t != "ws")
            || value
                .get("authToken")
                .is_some_and(|t| t.as_str().is_none_or(|s| s.encode_utf16().count() > 8192))
        {
            continue;
        }
        let score = value["workspaceFolders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|folder| crate::editor::workspace_score(folder, Path::new(directory)))
            .max()
            .unwrap_or(0);
        if score == 0 {
            continue;
        }
        let modified = metadata.modified().ok();
        found.push((
            score,
            modified,
            port,
            value["authToken"].as_str().map(str::to_owned),
        ));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let (_, _, port, token) = found.into_iter().next()?;
    Some((format!("ws://127.0.0.1:{port}"), token))
}

pub async fn run(mut directory: see::sync::Receiver<String>, sender: async_channel::Sender<Value>) {
    drive(&mut directory, sender, Duration::from_secs(1), connect).await;
}

async fn drive<F, Fut>(
    directory: &mut watch::Receiver<String>,
    sender: async_channel::Sender<Value>,
    retry: Duration,
    mut connect: F,
) where
    F: FnMut(String, async_channel::Sender<Value>) -> Fut,
    Fut: Future<Output = bool>,
{
    let mut delay = 1u64;
    loop {
        let current = directory.borrow_and_update().clone();
        let connected = {
            let closed = sender.closed().fuse();
            let changed = directory.changed().fuse();
            let attempt = connect(current.clone(), sender.clone()).fuse();
            pin_mut!(closed, changed, attempt);
            select_biased! {
                _ = closed => return,
                changed = changed => {
                    if changed.is_err() {
                        return;
                    }
                    if sender
                        .send(json!({"method":"editor.disconnected","directory":current}))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    delay = 1;
                    continue;
                }
                connected = attempt => connected,
            }
        };
        if sender.is_closed() {
            return;
        }
        if connected {
            delay = 1;
        }
        {
            let closed = sender.closed().fuse();
            let changed = directory.changed().fuse();
            let wait = compio::time::sleep(retry * delay as u32).fuse();
            pin_mut!(closed, changed, wait);
            select! {
                _ = closed => return,
                changed = changed => {
                    if changed.is_err() {
                        return;
                    }
                    delay = 1;
                }
                _ = wait => {
                    delay = (delay * 2).min(10);
                }
            }
        }
    }
}

async fn connect(directory: String, sender: async_channel::Sender<Value>) -> bool {
    let folder = directory.clone();
    let selected = compio::runtime::spawn_blocking(move || connection(&folder))
        .await
        .ok()
        .flatten();
    let Some((url, token)) = selected else {
        let _ = sender
            .send(json!({"method":"editor.unavailable","directory":directory}))
            .await;
        return false;
    };
    let connected = connect_to(&directory, &sender, url, token).await;
    let _ = sender
        .send(json!({"method":"editor.disconnected","directory":directory}))
        .await;
    connected
}

async fn connect_to(
    directory: &str,
    sender: &async_channel::Sender<Value>,
    url: String,
    token: Option<String>,
) -> bool {
    if let Ok(mut request) = url.into_client_request() {
        if let Some(token) = token {
            let Ok(header) = token.parse() else {
                return false;
            };
            request
                .headers_mut()
                .insert("x-claude-code-ide-authorization", header);
        }
        let _ = compio::rustls::crypto::ring::default_provider().install_default();
        let limits = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let connected = compio::time::timeout(
            crate::terminal::TIMEOUT,
            Box::pin(compio_ws::connect_async_with_config(request, limits)),
        )
        .await;
        if let Ok(Ok((mut socket, _))) = connected {
            if sender
                .send(json!({"method":"editor.connected","directory":directory}))
                .await
                .is_err()
            {
                return true;
            }
            if socket.send(Message::Text(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"ycoding","version":"0.0.0"}}}).to_string().into())).await.is_ok() {
                    loop {
                        let Ok(message) = socket.read().await else { break; };
                        let text = match message {
                            Message::Text(text) => text,
                            Message::Ping(_) => { if socket.flush().await.is_err() { break; } continue; }
                            Message::Close(_) => break,
                            _ => continue,
                        };
                        let Ok(mut value)=serde_json::from_str::<Value>(&text) else {continue};
                        if value["id"]==1 && value["result"].is_object() {if socket.send(Message::Text(json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string().into())).await.is_err(){break;}continue;}
                        if matches!(value["method"].as_str(),Some("selection_changed"|"at_mentioned")) {
                            value["directory"] = json!(directory);
                            if sender.send(value).await.is_err(){return true;}
                        }
                    }
                }
            return true;
        }
    }
    false
}

pub fn selection(params: &Value) -> Option<Value> {
    let path = params["filePath"].as_str()?;
    if !Path::new(path).is_absolute() {
        return None;
    }
    let legacy;
    let ranges = if let Some(ranges) = params["ranges"].as_array() {
        ranges.as_slice()
    } else {
        legacy = [json!({"text":params["text"],"selection":params["selection"]})];
        &legacy
    };
    let position = |value: &Value| value.as_u64().is_some_and(|n| n <= 9_007_199_254_740_991);
    if ranges.is_empty()
        || ranges.len() > 1024
        || ranges
            .iter()
            .filter_map(|r| r["text"].as_str())
            .map(str::len)
            .sum::<usize>()
            > 1024 * 1024
        || ranges.iter().any(|r| {
            !r["text"].is_string()
                || !position(&r["selection"]["start"]["line"])
                || !position(&r["selection"]["start"]["character"])
                || !position(&r["selection"]["end"]["line"])
                || !position(&r["selection"]["end"]["character"])
        })
    {
        return None;
    }
    Some(json!({"filePath":path,"source":"websocket","ranges":ranges}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[compio::test]
    async fn loopback_ide_initializes_and_reports_scoped_selection() {
        use crate::tests::InspectHandshake;
        use compio_ws::{accept_hdr_async, tungstenite::handshake::server::Request};
        let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (events, received) = async_channel::bounded(8);
        let server = async {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut socket = accept_hdr_async(
                tcp,
                InspectHandshake(|request: &Request| {
                    assert_eq!(
                        request.headers()["x-claude-code-ide-authorization"],
                        "synthetic"
                    );
                }),
            )
            .await
            .unwrap();
            let initial: Value =
                serde_json::from_str(socket.read().await.unwrap().into_text().unwrap().as_str())
                    .unwrap();
            assert_eq!(initial["method"], "initialize");
            assert_eq!(initial["params"]["protocolVersion"], "2025-11-25");
            socket
                .send(Message::Text(
                    json!({"jsonrpc":"2.0","id":1,"result":{}})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            let ack: Value =
                serde_json::from_str(socket.read().await.unwrap().into_text().unwrap().as_str())
                    .unwrap();
            assert_eq!(ack["method"], "notifications/initialized");
            socket.send(Message::Text(json!({"jsonrpc":"2.0","method":"selection_changed","directory":"/not-authoritative","params":{"filePath":"/synthetic/project/a.rs","text":"selected","selection":{"start":{"line":1,"character":0},"end":{"line":1,"character":8}}}}).to_string().into())).await.unwrap();
            socket.close(None).await.unwrap();
        };
        let client = async {
            assert!(connect_to("/synthetic/project", &events, url, Some("synthetic".into())).await);
            assert_eq!(received.recv().await.unwrap()["method"], "editor.connected");
            let event = received.recv().await.unwrap();
            assert_eq!(event["directory"], "/synthetic/project");
            let value = selection(&event["params"]).unwrap();
            assert_eq!(value["ranges"][0]["text"], "selected");
        };
        compio::time::timeout(crate::terminal::TIMEOUT, async {
            futures_util::join!(server, client);
        })
        .await
        .unwrap();
    }

    #[compio::test]
    async fn editor_socket_reconnects_and_follows_location() {
        let (locations, mut directory) = watch::channel("/first".to_owned());
        let (events, _received) = async_channel::bounded(8);
        let (attempts, observed) = async_channel::unbounded();
        let worker = compio::runtime::spawn(async move {
            drive(&mut directory, events, Duration::ZERO, move |path, _| {
                let attempts = attempts.clone();
                async move {
                    let (close, closed) = futures_channel::oneshot::channel();
                    attempts.try_send((path, close)).unwrap();
                    let _ = closed.await;
                    true
                }
            })
            .await;
        });
        let (first, close) = observed.recv().await.unwrap();
        assert_eq!(first, "/first");
        close.send(()).unwrap();
        let (second, _close) = observed.recv().await.unwrap();
        assert_eq!(second, "/first");
        locations.send("/second".to_owned()).unwrap();
        let (third, _close) = observed.recv().await.unwrap();
        assert_eq!(third, "/second");
        drop(worker);
    }

    #[test]
    fn websocket_selection_normalizes_legacy_and_range_forms() {
        let range = json!({"text":"x","selection":{"start":{"line":1,"character":1},"end":{"line":1,"character":2}}});
        assert_eq!(
            selection(&json!({"filePath":"/project/a","text":"x","selection":range["selection"]})),
            selection(&json!({"filePath":"/project/a","ranges":[range]}))
        );
        assert!(selection(&json!({"filePath":"x","ranges":[]})).is_none());
        assert!(selection(&json!({"filePath":"relative.rs","ranges":[range]})).is_none());
    }
}
