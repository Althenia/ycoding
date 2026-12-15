use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
    },
    time::Duration,
};
use ycoding_core::platform::interaction::{
    Authority, Options,
    chrome::{CONNECT_PATH, EXTENSION_ID, Peer, Transport},
};
async fn next(receiver: &async_channel::Receiver<String>, kind: &str) -> Value {
    ycoding_core::exec::timeout(Duration::from_secs(2), async {
        loop {
            let frame: Value = serde_json::from_str(&receiver.recv().await.unwrap()).unwrap();
            if frame["type"] == kind {
                return frame;
            }
        }
    })
    .await
    .unwrap()
}
#[compio::test]
async fn enrolled_extension_is_confined_to_the_consented_lease_and_pauses_on_focus_loss() {
    let directory = std::env::temp_dir().join(format!(
        "ycoding-interaction-{}",
        ycoding_core::platform::interaction::uuid().unwrap()
    ));
    let profiles = directory.join("profiles.json");
    let authority = Authority::new(Options::default());
    let origin = "http://127.0.0.1:32123";
    let transport = Transport::new(&authority, origin, profiles.clone()).unwrap();
    assert!(!transport.admit(
        CONNECT_PATH,
        &format!("chrome-extension://{EXTENSION_ID}"),
        "192.0.2.1"
    ));
    assert!(!transport.admit(CONNECT_PATH, "https://example.test", "127.0.0.1"));
    let connect = || {
        let (send, receive) = async_channel::unbounded();
        let closed = Arc::new(AtomicU16::new(0));
        let marker = closed.clone();
        let channel = Arc::new(
            transport
                .connect(Peer {
                    url: CONNECT_PATH.into(),
                    origin: format!("chrome-extension://{EXTENSION_ID}"),
                    address: "127.0.0.1".into(),
                    send: Arc::new(move |frame| send.try_send(frame).is_ok()),
                    close: Arc::new(move |code| {
                        marker.store(code, Ordering::SeqCst);
                    }),
                })
                .unwrap(),
        );
        (channel, receive, closed)
    };
    let (old, _old_receive, rejected) = connect();
    old.receive(&json!({"type":"enroll","version":1,"profileID":"P".repeat(43),"profileLabel":"Chrome 152"}).to_string()).await;
    assert_eq!(rejected.load(Ordering::SeqCst), 1008);
    old.shutdown().await.unwrap();
    let (unpaired, _, refused) = connect();
    unpaired.receive(&json!({"type":"enroll","version":2,"profileID":"X".repeat(43),"profileLabel":"Chrome 152"}).to_string()).await;
    assert_eq!(refused.load(Ordering::SeqCst), 4401);
    unpaired.shutdown().await.unwrap();
    std::fs::create_dir_all(&directory).unwrap();
    let id = ycoding_core::platform::interaction::chrome::issue_pairing(
        &directory,
        origin,
        std::process::id(),
    )
    .unwrap();
    let frame =
        json!({"type":"enroll","version":2,"profileID":id,"profileLabel":"Chrome 152"}).to_string();
    let (channel, receive, closed) = connect();
    channel.receive(&frame).await;
    let authenticated = next(&receive, "authenticated").await;
    assert_eq!(authenticated["version"], 2);
    let (replay, _, refused) = connect();
    replay.receive(&frame).await;
    assert_eq!(refused.load(Ordering::SeqCst), 4401);
    replay.shutdown().await.unwrap();
    let stored = ycoding_core::exec::fs::read_to_string(&profiles)
        .await
        .unwrap();
    assert!(!stored.contains(authenticated["credential"].as_str().unwrap()));
    let status = authority
        .request("ses_chrome", json!({"platform":"chrome"}))
        .unwrap();
    let generation = status["generation"].as_str().unwrap();
    let candidate = next(&receive, "pending").await["input"].clone();
    let inventory = next(&receive, "request").await;
    assert_eq!(inventory["op"], "inventory");
    assert_eq!(candidate["routineAllowed"], Value::Null);
    let target = "10000000-0000-4000-8000-000000000001";
    let lease = "10000000-0000-4000-8000-000000000002";
    let approved = json!({"type":"approved","proof":{"candidateID":candidate["candidateID"],"sessionID":"ses_chrome","targetID":target,"authorization":"native-fixture-proof"}}).to_string();
    let consent = channel.receive(&approved);
    let mut consent = std::pin::pin!(consent);
    assert!(futures_util::poll!(&mut consent).is_pending());
    assert!(receive.try_recv().is_err());
    channel.receive(&json!({"type":"result","id":inventory["id"],"result":[{"kind":"chrome-tab","id":target,"label":"Fixture","origin":"https://example.test","pathname":"/safe"}]}).to_string()).await;
    futures_util::future::join(consent, async {
        let attach = next(&receive, "request").await;
        assert_eq!(attach["op"], "attach");
        channel.receive(&json!({"type":"result","id":attach["id"],"result":{"leaseID":lease,"sessionID":"ses_chrome","targetID":target,"pathname":"/safe","epoch":1,"revision":1}}).to_string()).await;
    }).await;
    assert_eq!(authority.status("ses_chrome")["state"], "active");
    let observing = ycoding_core::exec::spawn({
        let authority = authority.clone();
        let generation = generation.to_owned();
        async move { authority.observe("ses_chrome", &generation).await }
    });
    let observation = next(&receive, "request").await;
    assert_eq!(observation["input"]["leaseID"], lease);
    assert_eq!(observation["input"]["sessionID"], "ses_chrome");
    assert_eq!(observation["input"]["pathname"], "/safe");
    channel.receive(&json!({"type":"result","id":observation["id"],"result":{"revision":2,"pathname":"/safe","elements":[]}}).to_string()).await;
    assert_eq!(observing.await.unwrap().unwrap()["revision"], 2);
    for (revision, expected) in [
        (2, json!({"outcome":"applied"})),
        (3, json!({"outcome":"refused","reason":"unsupported"})),
        (4, json!({"outcome":"paused","reason":"user_takeover"})),
    ] {
        let action = json!({"platform":"chrome","type":"scroll","deltaY":100});
        let performing = ycoding_core::exec::spawn({
            let authority = authority.clone();
            let generation = generation.to_owned();
            let action = action.clone();
            async move {
                authority
                    .perform(
                        "ses_chrome",
                        &generation,
                        revision,
                        &ycoding_core::platform::interaction::uuid().unwrap(),
                        action,
                    )
                    .await
            }
        });
        let command = next(&receive, "request").await;
        assert_eq!(command["op"], "perform");
        assert_eq!(command["input"]["leaseID"], lease);
        assert_eq!(command["input"]["revision"], revision);
        assert_eq!(command["input"]["action"], action);
        if expected["outcome"] == "paused" {
            channel
                .receive(
                    &json!({"type":"paused","leaseID":lease,"epoch":1,"reason":"user_takeover"})
                        .to_string(),
                )
                .await;
        }
        channel
            .receive(&json!({"type":"result","id":command["id"],"result":expected}).to_string())
            .await;
        assert_eq!(performing.await.unwrap(), expected);
        if expected["outcome"] == "paused" {
            assert_eq!(authority.status("ses_chrome")["state"], "paused");
            break;
        }
        assert_eq!(authority.status("ses_chrome")["state"], "active");
        let observing = ycoding_core::exec::spawn({
            let authority = authority.clone();
            let generation = generation.to_owned();
            async move { authority.observe("ses_chrome", &generation).await }
        });
        let observation = next(&receive, "request").await;
        assert_eq!(observation["op"], "observe");
        channel.receive(&json!({"type":"result","id":observation["id"],"result":{"revision":revision+1,"pathname":"/safe","elements":[]}}).to_string()).await;
        assert_eq!(observing.await.unwrap().unwrap()["revision"], revision + 1);
    }
    assert_eq!(authority.status("ses_chrome")["state"], "paused");
    assert_eq!(authority.status("ses_chrome")["reason"], "user_takeover");
    channel
        .receive(&json!({"type":"resumed","leaseID":lease,"epoch":1}).to_string())
        .await;
    assert_eq!(authority.status("ses_chrome")["state"], "active");
    let stopped = authority
        .request("ses_cancel", json!({"platform":"chrome"}))
        .unwrap();
    let candidate = next(&receive, "pending").await["input"].clone();
    let inventory = next(&receive, "request").await;
    assert_eq!(inventory["op"], "inventory");
    let approved = json!({"type":"approved","proof":{"candidateID":candidate["candidateID"],"sessionID":"ses_cancel","targetID":target,"authorization":"native-fixture-proof"}}).to_string();
    let mut consent = std::pin::pin!(channel.receive(&approved));
    assert!(futures_util::poll!(&mut consent).is_pending());
    assert!(authority.stop("ses_cancel", stopped["generation"].as_str().unwrap()));
    channel.receive(&json!({"type":"result","id":inventory["id"],"result":[{"kind":"chrome-tab","id":target,"label":"Fixture","origin":"https://example.test","pathname":"/safe"}]}).to_string()).await;
    ycoding_core::exec::timeout(Duration::from_secs(2), consent)
        .await
        .unwrap();
    assert_eq!(authority.status("ses_cancel")["state"], "stopped");
    while let Ok(raw) = receive.try_recv() {
        let frame: Value = serde_json::from_str(&raw).unwrap();
        assert_ne!(frame["op"], "attach");
    }
    channel.disconnect();
    assert_eq!(authority.status("ses_chrome")["state"], "stopped");
    assert_eq!(closed.load(Ordering::SeqCst), 1008);
    channel.shutdown().await.unwrap();
    transport.close();
    authority.shutdown().await.unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}
