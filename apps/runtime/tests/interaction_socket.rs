mod support;
#[cfg(unix)]
#[cfg(unix)]
use compio::net::TcpListener;
#[cfg(unix)]
use compio_ws::tungstenite::Message;
use compio_ws::{
    connect_async,
    tungstenite::{self, client::IntoClientRequest},
};
use futures_util::StreamExt;
use std::sync::Arc;
#[cfg(unix)]
use std::{net::Ipv4Addr, os::unix::fs::PermissionsExt, path::Path};
#[cfg(unix)]
use ycoding_core::platform::interaction::macos;
use ycoding_core::platform::interaction::{Authority, Options, chrome};
use ycoding_runtime::{LocalAuth, standard};

#[compio::test]
async fn chrome_socket_is_unavailable_without_native_helper() {
    let authority = Authority::new(Options::default());
    let profiles = std::env::temp_dir().join(format!(
        "interaction-socket-{}.json",
        ycoding_core::meeting::store::uuid().unwrap()
    ));
    authority.mount_platforms(None, profiles).await.unwrap();
    let mut services = support::services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().interaction = Some(authority.clone());
    let server = support::start(services, standard().unwrap()).await;
    let mut request = format!("ws://{}{}", server.address(), chrome::CONNECT_PATH)
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "origin",
        format!("chrome-extension://{}", chrome::EXTENSION_ID)
            .parse()
            .unwrap(),
    );
    let status = match connect_async(request).await {
        Ok((_, response)) => response.status().as_u16(),
        Err(tungstenite::Error::Http(response)) => response.status().as_u16(),
        Err(error) => panic!("expected an HTTP response: {error}"),
    };
    server.shutdown().await.unwrap();
    authority.shutdown().await.unwrap();
    assert_eq!(status, 503);
}

#[cfg(unix)]
fn synthetic_helper(directory: &Path, ready: bool) -> Arc<macos::Adapter> {
    std::fs::create_dir(directory).unwrap();
    let executable = directory.join("helper");
    std::fs::write(
        &executable,
        r#"#!/bin/sh
while IFS= read -r line; do
    case "$line" in *'"operation":"hello"'*) ;; *) exit 1;; esac
    case "$line" in *'"version":3'*) ;; *) exit 1;; esac
    id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":\([0-9]*\).*/\1/p')
    generation=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"generation":"\([^"]*\)".*/\1/p')
    : > "${0%/*}/hello-received" || exit 1
    printf '{"id":%s,"generation":"%s",HELLO_REPLY}\n' "$id" "$generation"
done
"#
        .replace(
            "HELLO_REPLY",
            if ready {
                r#""state":"ok""#
            } else {
                r#""state":"refused","code":"unavailable""#
            },
        ),
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    macos::Adapter::new(macos::Options {
        application: directory.join(macos::APPLICATION),
        executable,
        verify: Arc::new(|_, _| Box::pin(async { true })),
    })
}

#[cfg(unix)]
#[compio::test]
async fn chrome_socket_is_unavailable_when_native_helper_refuses_hello() {
    let authority = Authority::new(Options::default());
    let directory = std::env::temp_dir().join(format!(
        "interaction-socket-{}",
        ycoding_core::meeting::store::uuid().unwrap()
    ));
    let profiles = directory.join("profiles.json");
    let helper = synthetic_helper(&directory, false);
    authority
        .mount_platforms(Some(helper), profiles.clone())
        .await
        .unwrap();
    let mut services = support::services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().interaction = Some(authority.clone());
    let server = support::start(services, standard().unwrap()).await;
    let origin = format!("http://{}", server.address());
    assert!(
        !directory.join("hello-received").exists(),
        "startup must not launch the helper"
    );
    let connect = || {
        let mut request = format!("ws://{}{}", server.address(), chrome::CONNECT_PATH)
            .into_client_request()
            .unwrap();
        request.headers_mut().insert(
            "origin",
            format!("chrome-extension://{}", chrome::EXTENSION_ID)
                .parse()
                .unwrap(),
        );
        request
    };
    let (mut unauth, response) = connect_async(connect()).await.unwrap();
    assert_eq!(response.status().as_u16(), 101);
    assert!(
        !directory.join("hello-received").exists(),
        "upgrade before authentication must not launch the helper"
    );
    let unpaired = "P".repeat(43);
    unauth
        .send(Message::Text(format!(r#"{{"type":"enroll","version":2,"profileID":"{unpaired}","profileLabel":"Synthetic Chrome"}}"#).into()))
        .await
        .unwrap();
    let Message::Close(Some(frame)) = ycoding_core::exec::timeout(support::WAIT, unauth.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
    else {
        panic!("unpaired enroll must close the socket");
    };
    assert_eq!(u16::from(frame.code), 4401);
    assert!(
        !directory.join("hello-received").exists(),
        "unauthenticated enroll must not launch the helper"
    );
    drop(unauth);
    let paired = chrome::issue_pairing(&directory, &origin, std::process::id()).unwrap();
    let (mut socket, response) = connect_async(connect()).await.unwrap();
    assert_eq!(response.status().as_u16(), 101);
    socket
        .send(Message::Text(format!(r#"{{"type":"enroll","version":2,"profileID":"{paired}","profileLabel":"Synthetic Chrome"}}"#).into()))
        .await
        .unwrap();
    let Message::Close(Some(frame)) = ycoding_core::exec::timeout(support::WAIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
    else {
        panic!("helper refusal must close the socket without authenticating");
    };
    drop(socket);
    server.shutdown().await.unwrap();
    authority.shutdown().await.unwrap();
    let hello_received = directory.join("hello-received").is_file();
    assert!(!profiles.exists());
    std::fs::remove_dir_all(&directory).unwrap();
    assert!(hello_received, "the unready helper must receive hello");
    assert_eq!(u16::from(frame.code), 1011);
}

#[cfg(unix)]
#[compio::test]
async fn chrome_socket_uses_the_bound_origin_and_exact_extension_admission() {
    let authority = Authority::new(Options::default());
    let directory = std::env::temp_dir().join(format!(
        "interaction-socket-{}",
        ycoding_core::meeting::store::uuid().unwrap()
    ));
    let profiles = directory.join("profiles.json");
    let helper = synthetic_helper(&directory, true);
    authority
        .mount_platforms(Some(helper), profiles.clone())
        .await
        .unwrap();
    let mut services =
        support::services(LocalAuth::with_password("synthetic-local-password"), true);
    services.core.as_mut().unwrap().interaction = Some(authority.clone());
    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let non_loopback = ycoding_runtime::serve(listener, services.clone())
        .await
        .unwrap();
    let mut request = format!("ws://127.0.0.1:{port}{}", chrome::CONNECT_PATH)
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "origin",
        format!("chrome-extension://{}", chrome::EXTENSION_ID)
            .parse()
            .unwrap(),
    );
    let Err(tungstenite::Error::Http(response)) = connect_async(request).await else {
        panic!("the extension route must not mount on a non-loopback listener");
    };
    assert_eq!(response.status().as_u16(), 503);
    non_loopback.shutdown().await.unwrap();
    let server = support::start(services, standard().unwrap()).await;
    let origin = format!("http://{}", server.address());
    let transport = authority.bind_chrome_async(&origin).await.unwrap().unwrap();
    assert!(transport.admit(
        &format!("{origin}{}", chrome::CONNECT_PATH),
        &format!("chrome-extension://{}", chrome::EXTENSION_ID),
        "127.0.0.1"
    ));
    assert!(authority.bind_chrome("http://127.0.0.1:1").is_err());
    for origin in [
        None,
        Some("https://example.test"),
        Some("chrome-extension://abcdefghijklmnopabcdefghijklmnop"),
    ] {
        let mut request = format!("ws://{}{}", server.address(), chrome::CONNECT_PATH)
            .into_client_request()
            .unwrap();
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert("origin", origin.parse().unwrap());
        }
        let Err(tungstenite::Error::Http(response)) = connect_async(request).await else {
            panic!("forbidden socket expected");
        };
        assert_eq!(response.status().as_u16(), 403);
    }
    let mut request = format!("ws://{}{}", server.address(), chrome::CONNECT_PATH)
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "origin",
        format!("chrome-extension://{}", chrome::EXTENSION_ID)
            .parse()
            .unwrap(),
    );
    request
        .headers_mut()
        .insert("x-forwarded-for", "203.0.113.1".parse().unwrap());
    let (mut socket, response) = connect_async(request).await.unwrap();
    assert_eq!(response.status().as_u16(), 101);
    socket.send(Message::Text("{}".into())).await.unwrap();
    let message = ycoding_core::exec::timeout(support::WAIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Close(Some(frame)) = message else {
        panic!("invalid message must close the channel");
    };
    assert_eq!(u16::from(frame.code), 1008);
    drop(socket);
    server.shutdown().await.unwrap();
    authority.shutdown().await.unwrap();
    assert!(
        !directory.join("hello-received").exists(),
        "invalid frames must not launch the helper"
    );
    assert!(!transport.admit(
        chrome::CONNECT_PATH,
        &format!("chrome-extension://{}", chrome::EXTENSION_ID),
        "127.0.0.1"
    ));
    assert!(!profiles.exists());
    std::fs::remove_dir_all(directory).unwrap();
}

#[compio::test]
async fn absent_native_helper_never_grants_isolated_consent() {
    let (changes, changed) = async_channel::unbounded();
    let authority = Authority::new(Options {
        changed: Arc::new(move |_, _| {
            let _ = changes.try_send(());
        }),
        ..Options::default()
    });
    authority
        .mount_platforms(
            None,
            std::env::temp_dir().join("interaction-no-helper-profiles.json"),
        )
        .await
        .unwrap();
    let status = authority
        .request(
            "ses_native_absent",
            ycoding_core::platform::interaction::from_domain(
                &ycoding_core::ycoding_schema::parse_json(
                    r#"{"platform":"chrome","mode":"isolated","url":"https://example.test"}"#,
                )
                .unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
    assert_eq!(status["state"], "unavailable");
    assert!(status.get("generation").is_none());
    assert!(changed.is_empty());
    authority.shutdown().await.unwrap();
}
#[cfg(unix)]
#[compio::test]
async fn chrome_socket_pairs_once_through_the_native_host_without_a_second_prompt() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    use ycoding_core::{platform::interaction::from_domain, ycoding_schema::parse_json};
    let directory = std::env::temp_dir().join(format!(
        "interaction-pair-{}",
        ycoding_core::meeting::store::uuid().unwrap()
    ));
    let helper = synthetic_helper(&directory, true);
    let state = directory.join("ycoding");
    std::fs::create_dir(&state).unwrap();
    let authority = Authority::new(Options::default());
    authority
        .mount_platforms(Some(helper), state.join("interaction-chrome-profiles.json"))
        .await
        .unwrap();
    let mut services = support::services(LocalAuth::disabled(), true);
    services.core.as_mut().unwrap().interaction = Some(authority.clone());
    let server = support::start(services, standard().unwrap()).await;
    let address = server.address();
    let temp = directory.clone();
    let profile = ycoding_core::exec::spawn_blocking(move || {
        std::fs::write(
            state.join(ycoding_runtime::launch::CHROME_DISCOVERY_FILENAME),
            format!(
                r#"{{"address":"http://{address}","channel":"latest","pid":{}}}"#,
                std::process::id()
            ),
        )
        .unwrap();
        let mut host = Command::new(env!("CARGO_BIN_EXE_ycoding-chrome-host"))
            .arg(format!("chrome-extension://{}/", chrome::EXTENSION_ID))
            .env("XDG_STATE_HOME", temp)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let request = br#"{"method":"profile.connect"}"#;
        let mut input = host.stdin.take().unwrap();
        input
            .write_all(&(request.len() as u32).to_le_bytes())
            .unwrap();
        input.write_all(request).unwrap();
        drop(input);
        let output = host.wait_with_output().unwrap();
        assert!(output.status.success());
        let bytes = output.stdout;
        assert_eq!(
            u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize,
            bytes.len() - 4
        );
        let reply =
            from_domain(&parse_json(std::str::from_utf8(&bytes[4..]).unwrap()).unwrap()).unwrap();
        assert_eq!(reply["address"], format!("http://{address}"));
        reply["profileID"].as_str().unwrap().to_owned()
    })
    .await
    .unwrap();
    let mut request = format!("ws://{address}{}", chrome::CONNECT_PATH)
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "origin",
        format!("chrome-extension://{}", chrome::EXTENSION_ID)
            .parse()
            .unwrap(),
    );
    let (mut socket, _) = connect_async(request).await.unwrap();
    assert!(
        !directory.join("hello-received").exists(),
        "upgrade before enroll must not launch the helper"
    );
    socket.send(Message::Text(format!(r#"{{"type":"enroll","version":2,"profileID":"{profile}","profileLabel":"Synthetic Chrome"}}"#).into())).await.unwrap();
    let message = ycoding_core::exec::timeout(support::WAIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let reply = from_domain(&parse_json(message.to_text().unwrap()).unwrap()).unwrap();
    assert_eq!(reply["type"], "authenticated");
    assert_eq!(reply["credential"].as_str().unwrap().len(), 43);
    assert!(directory.join("hello-received").is_file());
    drop(socket);
    server.shutdown().await.unwrap();
    authority.shutdown().await.unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}
