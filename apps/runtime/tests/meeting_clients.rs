#![cfg(unix)]

#[path = "support/launcher_service.rs"]
mod launcher;
mod support;

use launcher::{Directory, Runtime, read, string};
use prost::Message;
use std::{net::SocketAddr, os::unix::fs::PermissionsExt, process::Command, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use ycoding_core::meeting::discovery;
use ycoding_core::ycoding_schema::{JsonValue, parse_json, stringify_json};
use ycoding_protocol::v5;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn packaged_runtime_serves_the_existing_meeting_clients_without_adjacent_assets() {
    tokio::time::timeout(Duration::from_secs(90), async {
        let directory = Directory::new();
        let project = directory.0.join("project");
        let package = directory.0.join("package");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&package).unwrap();
        let executable = package.join("ycoding-runtime");
        std::fs::copy(env!("CARGO_BIN_EXE_ycoding-runtime"), &executable).unwrap();
        let model_catalog = directory.0.join("models.json");
        std::fs::write(&model_catalog, "{}").unwrap();
        let python = directory.0.join("python-offline");
        std::fs::write(
            &python,
            "#!/bin/sh\nPYTHONPATH=\"${0%/*}\" exec python3 -S -u \"$@\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(
            directory.0.join("huggingface_hub.py"),
            "def try_to_load_from_cache(repo_id, filename, *, cache_dir):\n    return None\n",
        )
        .unwrap();
        let meeting = discovery::directory(
            &project,
            Some(&directory.0.join("data")),
            &directory.0.join("home"),
        )
        .unwrap();
        std::fs::create_dir_all(&meeting).unwrap();
        std::fs::write(
            meeting.join("settings.json"),
            format!(
                r#"{{"transcription":{{"pythonExecutable":{},"requestTimeoutMs":3000}}}}"#,
                stringify_json(&JsonValue::String(python.to_str().unwrap().into()))
            ),
        )
        .unwrap();
        let template = directory.command("meeting-test", "local");
        let mut command = Command::new(&executable);
        command
            .env_clear()
            .envs(
                template
                    .get_envs()
                    .filter_map(|(key, value)| value.map(|value| (key, value))),
            )
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("YCODING_MODELS_PATH", &model_catalog)
            .current_dir(&package);
        let mut runtime = Runtime::spawn(command, &["--service", "--port", "0", "--meeting"]);
        let ready = runtime.ready();
        let registration = read(&directory.registration("local"));
        let url = string(&registration, "url");
        assert_eq!(ready, format!("server listening on {url}"));
        let address = url.strip_prefix("http://").unwrap().parse().unwrap();
        let mut wire = support::Client::open(
            address,
            &[(
                "authorization",
                support::basic(&string(&registration, "password")),
            )],
        )
        .await
        .unwrap();
        let _: v5::AgentListResult = support::success(
            wire.call(
                "agent.list",
                support::wire::location_scope(project.to_str().unwrap()),
                v5::AgentListRequest {
                    query: support::wire::query(project.to_str().unwrap(), None),
                }
                .encode_to_vec(),
            )
            .await,
        );
        drop(wire);

        let bridge = discovery::Control::connect(&meeting).unwrap();
        assert_eq!(bridge.descriptor().pid, u64::from(runtime.child.id()));
        let view = bridge
            .send(&r#"{"action":"view"}"#.parse().unwrap())
            .await
            .unwrap();
        let view = url::Url::parse(view["url"].as_str().unwrap()).unwrap();
        assert_eq!(view.path(), "/view");
        let bridge_url = url::Url::parse(&bridge.descriptor().url).unwrap();
        assert_eq!(view.origin(), bridge_url.origin());
        let view_key = view.fragment().unwrap().strip_prefix("key=").unwrap();
        let address = SocketAddr::from(([127, 0, 0, 1], view.port().unwrap()));

        for (path, mime, marker) in [
            ("/view", "text/html", "<title>YCoding Meeting</title>"),
            ("/view/style.css", "text/css", ":root"),
            ("/view/app.js", "text/javascript", "/view/state"),
            (
                "/view/model.js",
                "text/javascript",
                "function readCredentials",
            ),
            (
                "/view/capture.js",
                "text/javascript",
                "function createCapture",
            ),
            (
                "/view/delivery.js",
                "text/javascript",
                "function createDelivery",
            ),
            ("/view/worklet.js", "text/javascript", "registerProcessor"),
            ("/view/mark.svg", "image/svg+xml", "<svg"),
        ] {
            let body = meeting_request(address, path, None, None, mime).await;
            assert!(body.contains(marker), "unexpected asset at {path}");
        }
        let state = meeting_request(address, "/view/state", Some(view_key), None, "application/json").await;
        let JsonValue::Object(state) = parse_json(&state).unwrap() else {
            panic!("expected Meeting view state object");
        };
        assert_eq!(
            state.get(&"meetings".into()),
            Some(&JsonValue::Array(vec![]))
        );

        let inventory = tokio::time::timeout(Duration::from_secs(25), meeting_request(
            address,
            "/control",
            Some(&bridge.descriptor().token),
            Some(r#"{"action":"models"}"#),
            "application/json",
        )).await.expect("packaged Meeting inventory did not settle");
        let JsonValue::Object(inventory) = parse_json(&inventory).unwrap() else {
            panic!("expected Meeting inventory object");
        };
        let Some(JsonValue::Array(models)) = inventory.get(&"models".into()) else {
            panic!("packaged Meeting returned no inventory");
        };
        assert!(models.iter().any(|model| matches!(model, JsonValue::Object(model)
            if model.get(&"id".into()) == Some(&JsonValue::String("openai/whisper-large-v3".into()))
                && model.get(&"installed".into()) == Some(&JsonValue::Bool(false))
                && model.get(&"reason".into()) == Some(&JsonValue::String("Model configuration is not cached".into()))
        )), "Meeting inventory omitted the worker's empty-cache result");

        runtime.signal("-TERM");
        assert!(runtime.wait().success());
        assert!(!meeting.join("bridge.json").exists());
        assert!(!meeting.join("runtime.lock").exists());
    })
    .await
    .expect("real-runtime Meeting integration exceeded 90 seconds");
}

async fn meeting_request(
    address: SocketAddr,
    path: &str,
    key: Option<&str>,
    body: Option<&str>,
    mime: &str,
) -> String {
    let authorization = key.map_or_else(String::new, |key| {
        format!("Authorization: Bearer {key}\r\n")
    });
    let (method, content) = body.map_or(("GET", "\r\n".to_owned()), |body| {
        (
            "POST",
            format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    });
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n{authorization}{content}"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert_eq!(head.lines().next().unwrap(), "HTTP/1.1 200 OK", "{path}");
    assert!(
        head.lines().any(|line| {
            line.strip_prefix("content-type: ")
                .is_some_and(|value| value.split(';').next() == Some(mime))
        }),
        "unexpected content type at {path}"
    );
    body.to_owned()
}
