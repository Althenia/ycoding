use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{future::Future, path::Path, time::Duration};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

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
    let root = std::path::PathBuf::from(std::env::var_os("HOME")?).join(".claude/ide");
    let mut found = Vec::new();
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        let Some(port) = path
            .file_stem()
            .and_then(|p| p.to_str())
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p > 0)
        else {
            continue;
        };
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        let Some(value) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        else {
            continue;
        };
        if value["transport"].as_str().is_some_and(|t| t != "ws") {
            continue;
        }
        let score = value["workspaceFolders"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|folder| Path::new(directory).starts_with(folder))
            .map(str::len)
            .max()
            .unwrap_or(0);
        if score == 0 {
            continue;
        }
        let modified = entry.metadata().ok().and_then(|m| m.modified().ok());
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

pub(crate) async fn run(mut directory: watch::Receiver<String>, sender: mpsc::Sender<Value>) {
    drive(&mut directory, sender, Duration::from_secs(1), connect).await;
}

async fn drive<F, Fut>(
    directory: &mut watch::Receiver<String>,
    sender: mpsc::Sender<Value>,
    retry: Duration,
    mut connect: F,
) where
    F: FnMut(String, mpsc::Sender<Value>) -> Fut,
    Fut: Future<Output = bool>,
{
    let mut delay = 1u64;
    loop {
        let current = directory.borrow_and_update().clone();
        let attempt = connect(current, sender.clone());
        let connected = tokio::select! {
            changed = directory.changed() => {
                if changed.is_err() { return; }
                if sender.send(json!({"method":"editor.disconnected"})).await.is_err() { return; }
                delay = 1;
                continue;
            }
            connected = attempt => connected,
        };
        if sender.is_closed() {
            return;
        }
        if connected {
            delay = 1;
        }
        tokio::select! {
            changed = directory.changed() => {
                if changed.is_err() { return; }
                delay = 1;
            }
            _ = tokio::time::sleep(retry * delay as u32) => {
                delay = (delay * 2).min(10);
            }
        }
    }
}

async fn connect(directory: String, sender: mpsc::Sender<Value>) -> bool {
    let selected = tokio::task::spawn_blocking(move || connection(&directory))
        .await
        .ok()
        .flatten();
    if let Some((url, token)) = selected
        && let Ok(mut request) = url.into_client_request()
    {
        if let Some(token) = token {
            let Ok(header) = token.parse() else {
                return false;
            };
            request
                .headers_mut()
                .insert("x-claude-code-ide-authorization", header);
        }
        let connected = tokio_tungstenite::connect_async(request).await;
        if let Ok((mut socket, _)) = connected {
            if sender
                .send(json!({"method":"editor.connected"}))
                .await
                .is_err()
            {
                return true;
            }
            if socket.send(Message::Text(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"ycoding","version":"0.0.0"}}}).to_string().into())).await.is_ok() {
                    loop {
                        let message = socket.next().await;
                        let Some(Ok(message)) = message else { break; };
                        let Message::Text(text)=message else {continue};
                        let Ok(value)=serde_json::from_str::<Value>(&text) else {continue};
                        if value["id"]==1 && value.get("result").is_some() {if socket.send(Message::Text(json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string().into())).await.is_err(){break;}continue;}
                        if matches!(value["method"].as_str(),Some("selection_changed"|"at_mentioned")) && sender.send(value).await.is_err(){return true;}
                    }
                }
            if sender
                .send(json!({"method":"editor.disconnected"}))
                .await
                .is_err()
            {
                return true;
            }
            return true;
        }
    }
    false
}

pub(crate) fn selection(params: &Value) -> Option<Value> {
    let path = params["filePath"].as_str()?;
    let mut ranges = params["ranges"].as_array().cloned().unwrap_or_default();
    if ranges.is_empty() && params["text"].is_string() && params["selection"].is_object() {
        ranges.push(json!({"text":params["text"],"selection":params["selection"]}));
    }
    if ranges.is_empty()
        || ranges.iter().any(|r| {
            !r["text"].is_string()
                || !r["selection"]["start"]["line"].is_number()
                || !r["selection"]["start"]["character"].is_number()
                || !r["selection"]["end"]["line"].is_number()
                || !r["selection"]["end"]["character"].is_number()
        })
    {
        return None;
    }
    Some(json!({"filePath":path,"source":"websocket","ranges":ranges}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn editor_socket_reconnects_and_follows_location() {
        let (locations, mut directory) = watch::channel("/first".to_owned());
        let (events, _received) = mpsc::channel(8);
        let (attempts, mut observed) = mpsc::unbounded_channel();
        let worker = tokio::spawn(async move {
            drive(&mut directory, events, Duration::ZERO, move |path, _| {
                let attempts = attempts.clone();
                async move {
                    let (close, closed) = tokio::sync::oneshot::channel();
                    attempts.send((path, close)).unwrap();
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
        worker.abort();
    }

    #[test]
    fn websocket_selection_normalizes_legacy_and_range_forms() {
        let range = json!({"text":"x","selection":{"start":{"line":1,"character":1},"end":{"line":1,"character":2}}});
        assert_eq!(
            selection(&json!({"filePath":"/project/a","text":"x","selection":range["selection"]})),
            selection(&json!({"filePath":"/project/a","ranges":[range]}))
        );
        assert!(selection(&json!({"filePath":"x","ranges":[]})).is_none());
    }
}
