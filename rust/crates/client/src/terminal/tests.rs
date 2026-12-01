use super::*;
use crate::tests::InspectHandshake;
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_hdr_async, tungstenite::handshake::server::Request};

fn control(value: Value) -> Message {
    let mut bytes = vec![0];
    bytes.extend(value.to_string().as_bytes());
    Message::Binary(bytes.into())
}

#[tokio::test]
async fn ticketed_attachment_replays_then_accepts_only_the_current_writer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let location = Location {
        directory: "/synthetic location".into(),
        workspace_id: Some("ws_test".into()),
    };
    let target = Target {
        location: &location,
        session: "ses_test",
        id: "pty_test",
    };
    let inspect = Binding {
        generation: 2,
        fence: 3,
        owner: Owner::Agent,
    };
    let writer = Binding {
        generation: 2,
        fence: 4,
        owner: Owner::User,
    };
    assert_eq!(
        target.ticket_request(inspect),
        json!({"params":{"ptyID":"pty_test"},"query":{"location":{"directory":"/synthetic location","workspace":"ws_test"}},"headers":{"x_ycoding_ticket":"1"},"payload":{"sessionID":"ses_test","generation":2,"access":"inspect"}})
    );
    assert_eq!(target.ticket_request(writer)["payload"]["expectedFence"], 4);
    assert_eq!(
        target.control_request(writer, Control::Pause)["payload"],
        json!({"sessionID":"ses_test","generation":2,"expectedFence":4,"action":"pause"})
    );
    assert_eq!(
        target.size_request(writer, 22, 81)["payload"],
        json!({"sessionID":"ses_test","generation":2,"expectedFence":4,"actor":"user","size":{"rows":22,"cols":81}})
    );
    let server = async {
        for (mode, offset, fence, ticket) in [
            ("inspect", "0", None, "first"),
            ("control", "3", Some("4"), "second"),
        ] {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut socket = accept_hdr_async(
                tcp,
                InspectHandshake(|request: &Request| {
                    assert_eq!(request.uri().path(), "/api/pty/pty_test/connect");
                    assert!(!request.headers().contains_key("authorization"));
                    let query =
                        url::form_urlencoded::parse(request.uri().query().unwrap().as_bytes())
                            .collect::<std::collections::HashMap<_, _>>();
                    for (key, value) in [
                        ("sessionID", "ses_test"),
                        ("generation", "2"),
                        ("access", mode),
                        ("offset", offset),
                        ("ticket", ticket),
                        ("location[directory]", "/synthetic location"),
                        ("location[workspace]", "ws_test"),
                    ] {
                        assert_eq!(query.get(key).map(|s| s.as_ref()), Some(value));
                    }
                    assert_eq!(query.get("fence").map(|s| s.as_ref()), fence);
                }),
            )
            .await
            .unwrap();
            let start: u64 = offset.parse().unwrap();
            socket.send(control(json!({"type":"replay","generation":2,"startOffset":start,"endOffset":3,"gap":false}))).await.unwrap();
            if mode == "inspect" {
                socket
                    .send(control(
                        json!({"type":"chunk","generation":2,"startOffset":0,"endOffset":3}),
                    ))
                    .await
                    .unwrap();
                socket
                    .send(Message::Binary(b"\x01abc".as_slice().into()))
                    .await
                    .unwrap();
                assert!(!matches!(
                    socket.next().await,
                    Some(Ok(Message::Binary(_) | Message::Text(_)))
                ));
            } else {
                assert_eq!(
                    socket.next().await.unwrap().unwrap().into_data().as_ref(),
                    b"accepted"
                );
                socket
                    .send(control(
                        json!({"type":"end","generation":2,"reason":"exited"}),
                    ))
                    .await
                    .unwrap();
            }
        }
    };
    let client = async {
        let token = |mode, ticket, fence: Option<u64>| {
            let mut data = json!({"ticket":ticket,"generation":2,"access":mode});
            if let Some(fence) = fence {
                data["fence"] = json!(fence);
            }
            json!({"location":{"directory":"/synthetic location","workspaceID":"ws_test"},"data":data})
        };
        assert!(
            target
                .connect(&origin, &token("control", "wrong", Some(3)), writer, 0)
                .await
                .is_err()
        );
        let mut replay = Replay::new(2);
        let mut socket = target
            .connect(
                &origin,
                &token("inspect", "first", None),
                inspect,
                replay.offset(),
            )
            .await
            .unwrap();
        for _ in 0..2 {
            assert!(
                replay
                    .frame(&socket.next().await.unwrap())
                    .unwrap()
                    .is_none()
            );
            assert!(!replay.synchronized());
        }
        assert_eq!(
            replay.frame(&socket.next().await.unwrap()).unwrap(),
            Some(b"abc".as_slice())
        );
        assert!(replay.synchronized());
        assert!(
            socket
                .write(inspect, &replay, b"no".to_vec())
                .await
                .is_err()
        );
        drop(socket);
        replay.reconnect();
        let mut socket = target
            .connect(
                &origin,
                &token("control", "second", Some(4)),
                writer,
                replay.offset(),
            )
            .await
            .unwrap();
        assert!(
            socket
                .write(writer, &replay, b"early".to_vec())
                .await
                .is_err()
        );
        replay.frame(&socket.next().await.unwrap()).unwrap();
        assert!(
            socket
                .write(Binding { fence: 3, ..writer }, &replay, b"stale".to_vec())
                .await
                .is_err()
        );
        socket
            .write(writer, &replay, b"accepted".to_vec())
            .await
            .unwrap();
        replay.frame(&socket.next().await.unwrap()).unwrap();
        assert!(replay.ended());
        assert!(
            socket
                .write(writer, &replay, b"late".to_vec())
                .await
                .is_err()
        );
    };
    tokio::time::timeout(TIMEOUT, async {
        tokio::join!(server, client);
    })
    .await
    .unwrap();
}
