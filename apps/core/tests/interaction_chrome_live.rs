use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
    },
    time::Duration,
};
use ycoding_core::platform::interaction::{
    Authority, Control, Options, Source,
    chrome::{CONNECT_PATH, Channel, EXTENSION_ID, Peer, Transport, issue_pairing},
};

const ORIGIN: &str = "http://127.0.0.1:32124";
const SESSION: &str = "ses_chrome_live";
const TARGET: &str = "10000000-0000-4000-8000-0000000000a1";
const LEASE: &str = "10000000-0000-4000-8000-0000000000a2";
const ELEMENT: &str = "10000000-0000-4000-8000-0000000000a3";

struct Extension {
    channel: Channel,
    frames: async_channel::Receiver<String>,
    closed: Arc<AtomicU16>,
}

impl Extension {
    async fn next(&self, kind: &str) -> Value {
        ycoding_core::exec::timeout(Duration::from_secs(2), async {
            loop {
                let frame: Value =
                    serde_json::from_str(&self.frames.recv().await.unwrap()).unwrap();
                if frame["type"] == kind {
                    return frame;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {kind} frame"))
    }
    async fn silent(&self) -> Vec<Value> {
        crate_sleep(200).await;
        std::iter::from_fn(|| self.frames.try_recv().ok())
            .map(|raw| serde_json::from_str(&raw).unwrap())
            .collect()
    }
    async fn reply(&self, request: &Value, result: Value) {
        self.channel
            .receive(&json!({"type":"result","id":request["id"],"result":result}).to_string())
            .await;
    }
}

async fn crate_sleep(ms: u64) {
    ycoding_core::exec::sleep(Duration::from_millis(ms)).await;
}

fn directory() -> PathBuf {
    std::env::temp_dir().join(format!(
        "ycoding-interaction-live-{}",
        ycoding_core::platform::interaction::uuid().unwrap()
    ))
}

async fn enrolled(version: u8) -> (Arc<Authority>, Arc<Transport>, Extension, Value) {
    let directory = directory();
    std::fs::create_dir_all(&directory).unwrap();
    let authority = Authority::new(Options::default());
    let transport = Transport::new(&authority, ORIGIN, directory.join("profiles.json")).unwrap();
    let (send, frames) = async_channel::unbounded();
    let closed = Arc::new(AtomicU16::new(0));
    let marker = closed.clone();
    let channel = transport
        .connect(Peer {
            url: CONNECT_PATH.into(),
            origin: format!("chrome-extension://{EXTENSION_ID}"),
            address: "127.0.0.1".into(),
            send: Arc::new(move |frame| send.try_send(frame).is_ok()),
            close: Arc::new(move |code| marker.store(code, Ordering::SeqCst)),
        })
        .unwrap();
    let id = issue_pairing(&directory, ORIGIN, std::process::id()).unwrap();
    channel
        .receive(
            &json!({"type":"enroll","version":version,"profileID":id,"profileLabel":"Chrome 153"})
                .to_string(),
        )
        .await;
    let extension = Extension {
        channel,
        frames,
        closed,
    };
    let authenticated = extension.next("authenticated").await;
    (authority, transport, extension, authenticated)
}

async fn attach(
    authority: &Arc<Authority>,
    extension: &Extension,
    control: Control,
) -> (String, Value) {
    let status = authority
        .request_control(SESSION, json!({"platform":"chrome","mode":"tab"}), control)
        .unwrap();
    let generation = status["generation"].as_str().unwrap().to_owned();
    let pending = extension.next("pending").await["input"].clone();
    let inventory = extension.next("request").await;
    let approved = json!({"type":"approved","proof":{"candidateID":pending["candidateID"],"sessionID":SESSION,"targetID":TARGET,"authorization":"native-fixture-proof"}}).to_string();
    let consent = extension.channel.receive(&approved);
    let mut consent = std::pin::pin!(consent);
    assert!(futures_util::poll!(&mut consent).is_pending());
    extension
        .reply(
            &inventory,
            json!([{"kind":"chrome-tab","id":TARGET,"label":"Selected Chrome tab","origin":"https://example.test","pathname":"/settings"}]),
        )
        .await;
    futures_util::future::join(consent, async {
        let attach = extension.next("request").await;
        assert_eq!(attach["op"], "attach");
        extension
            .reply(
                &attach,
                json!({"leaseID":LEASE,"sessionID":SESSION,"targetID":TARGET,"pathname":"/settings","epoch":1,"revision":1}),
            )
            .await;
    })
    .await;
    assert_eq!(authority.status(SESSION)["state"], "active");
    (generation, pending)
}

#[compio::test]
async fn chrome_extension_v2_stays_background_only_and_never_receives_a_control_offer() {
    let (authority, transport, extension, authenticated) = enrolled(2).await;
    assert_eq!(authenticated["version"], 2);
    assert_eq!(authenticated["capabilities"], Value::Null);
    assert_eq!(
        authority.capabilities()["chrome"]["modes"],
        json!(["background"])
    );
    for control in [Control::Attended, Control::ShowMe] {
        assert_eq!(
            authority
                .request_control(SESSION, json!({"platform":"chrome","mode":"tab"}), control)
                .unwrap(),
            json!({"state":"unavailable","reason":"unsupported"})
        );
    }
    assert!(
        extension
            .silent()
            .await
            .iter()
            .all(|frame| frame["type"] != "pending" && frame["type"] != "request")
    );
    let (generation, pending) = attach(&authority, &extension, Control::Background).await;
    assert_eq!(
        pending["selection"],
        json!({"platform":"chrome","mode":"tab"})
    );
    authority
        .steer(
            SESSION,
            &generation,
            "only show me where it is",
            Source::Typed,
        )
        .unwrap();
    assert!(authority.stop(SESSION, &generation));
    let frames = extension.silent().await;
    assert!(
        frames
            .iter()
            .all(|frame| frame["type"] != "fence" && frame["type"] != "block"),
        "{frames:?}"
    );
    assert_eq!(extension.closed.load(Ordering::SeqCst), 0);
    extension.channel.shutdown().await.unwrap();
    transport.close();
}

#[compio::test]
async fn chrome_extension_v3_receives_the_attended_offer_fences_overlay_and_a_block_before_cleanup()
{
    let (authority, transport, extension, authenticated) = enrolled(3).await;
    assert_eq!(authenticated["version"], 3);
    assert_eq!(
        authenticated["capabilities"],
        json!({"modes":["background","attended","show_me"],"overlay":true})
    );
    assert_eq!(
        authority.capabilities()["chrome"]["modes"],
        json!(["background", "attended", "show_me"])
    );
    let (generation, pending) = attach(&authority, &extension, Control::Attended).await;
    assert_eq!(
        pending["selection"],
        json!({"platform":"chrome","mode":"tab","control":"attended"})
    );
    assert_eq!(pending["routineAllowed"], json!(true));
    let observing = ycoding_core::exec::spawn({
        let authority = authority.clone();
        let generation = generation.clone();
        async move { authority.observe(SESSION, &generation).await }
    });
    let observation = extension.next("request").await;
    assert_eq!(observation["op"], "observe");
    extension
        .reply(
            &observation,
            json!({"revision":2,"pathname":"/settings","elements":[{"id":ELEMENT,"role":"button","label":"Parallel jobs","editable":false}]}),
        )
        .await;
    assert_eq!(observing.await.unwrap().unwrap()["revision"], 2);
    let presenting = ycoding_core::exec::spawn({
        let authority = authority.clone();
        let generation = generation.clone();
        async move {
            authority
                .highlight(
                    SESSION,
                    &generation,
                    2,
                    json!({"kind":"spotlight","elementID":ELEMENT,"label":"Parallel jobs"}),
                )
                .await
        }
    });
    let present = extension.next("request").await;
    assert_eq!(present["op"], "present");
    assert_eq!(present["input"]["leaseID"], LEASE);
    assert_eq!(present["input"]["revision"], 2);
    assert_eq!(
        present["input"]["overlay"],
        json!({"kind":"spotlight","elementID":ELEMENT,"label":"Parallel jobs"})
    );
    extension.reply(&present, json!({"shown":true})).await;
    assert_eq!(presenting.await.unwrap(), json!({"outcome":"shown"}));
    let steered = authority
        .steer(
            SESSION,
            &generation,
            "actually just show me where it is",
            Source::Spoken,
        )
        .unwrap();
    let fence = extension.next("fence").await;
    assert_eq!(
        fence["input"],
        json!({"leaseID":LEASE,"sessionID":SESSION,"epoch":1,"intent":steered["task"]["intent"]})
    );
    assert!(authority.stop(SESSION, &generation));
    let mut order = vec![];
    while order.len() < 2 {
        let frame: Value = serde_json::from_str(&extension.frames.recv().await.unwrap()).unwrap();
        if frame["type"] == "block" || frame["op"] == "detach" {
            order.push(frame);
        }
    }
    assert_eq!(order[0]["type"], "block");
    assert_eq!(order[0]["input"]["leaseID"], LEASE);
    assert_eq!(order[1]["op"], "detach");
    extension.reply(&order[1], Value::Null).await;
    extension.channel.shutdown().await.unwrap();
    transport.close();
}

async fn observe(
    authority: &Arc<Authority>,
    extension: &Extension,
    generation: &str,
    revision: u64,
) {
    let observing = ycoding_core::exec::spawn({
        let authority = authority.clone();
        let generation = generation.to_owned();
        async move { authority.observe(SESSION, &generation).await }
    });
    let request = extension.next("request").await;
    assert_eq!(request["op"], "observe");
    extension
        .reply(
            &request,
            json!({"revision":revision,"pathname":"/settings","elements":[{"id":ELEMENT,"role":"button","label":"Parallel jobs","editable":false}]}),
        )
        .await;
    assert_eq!(observing.await.unwrap().unwrap()["revision"], revision);
}

#[compio::test]
async fn speech_inhibits_chrome_input_for_its_lease_until_the_quiet_window_ends() {
    let (authority, transport, extension, _) = enrolled(3).await;
    let (generation, _) = attach(&authority, &extension, Control::Attended).await;
    let click = json!({"platform":"chrome","type":"click","elementID":ELEMENT});
    observe(&authority, &extension, &generation, 2).await;
    assert!(authority.inhibit(SESSION, &generation).await);
    observe(&authority, &extension, &generation, 3).await;
    assert_eq!(
        authority
            .propose(
                SESSION,
                &generation,
                3,
                "10000000-0000-4000-8000-0000000000b1",
                click.clone(),
                None,
                None
            )
            .await,
        json!({"outcome":"refused","reason":"busy"})
    );
    assert!(
        extension
            .silent()
            .await
            .iter()
            .all(|frame| frame["op"] != "perform")
    );
    crate_sleep(2_100).await;
    observe(&authority, &extension, &generation, 4).await;
    let proposing = ycoding_core::exec::spawn({
        let authority = authority.clone();
        let generation = generation.clone();
        async move {
            authority
                .propose(
                    SESSION,
                    &generation,
                    4,
                    "10000000-0000-4000-8000-0000000000b2",
                    click,
                    None,
                    None,
                )
                .await
        }
    });
    let perform = extension.next("request").await;
    assert_eq!(perform["op"], "perform");
    extension
        .reply(&perform, json!({"outcome":"applied"}))
        .await;
    assert_ne!(proposing.await.unwrap()["outcome"], "refused");
    transport.close();
}

async fn settle(
    authority: &Arc<Authority>,
    extension: &Extension,
    generation: &str,
    call: &str,
    action: Value,
    expect: Value,
    observation: Value,
) -> (Value, Value) {
    let revision = observation["revision"].as_u64().unwrap() - 1;
    let proposing = ycoding_core::exec::spawn({
        let authority = authority.clone();
        let generation = generation.to_owned();
        let call = call.to_owned();
        async move {
            authority
                .propose(
                    SESSION,
                    &generation,
                    revision,
                    &call,
                    action,
                    None,
                    Some(expect),
                )
                .await
        }
    });
    let perform = extension.next("request").await;
    assert_eq!(perform["op"], "perform");
    extension
        .reply(&perform, json!({"outcome":"applied"}))
        .await;
    assert_eq!(proposing.await.unwrap(), json!({"outcome":"applied"}));
    let observing = ycoding_core::exec::spawn({
        let authority = authority.clone();
        let generation = generation.to_owned();
        async move { authority.observe(SESSION, &generation).await }
    });
    let request = extension.next("request").await;
    assert_eq!(request["op"], "observe");
    extension.reply(&request, observation).await;
    (perform, observing.await.unwrap().unwrap())
}

#[compio::test]
async fn chrome_postconditions_come_from_the_extension_for_the_dispatched_call_only() {
    let (authority, transport, extension, _) = enrolled(3).await;
    let (generation, _) = attach(&authority, &extension, Control::Background).await;
    observe(&authority, &extension, &generation, 2).await;
    let rotated = "10000000-0000-4000-8000-0000000000c1";
    let row = json!({"id":rotated,"role":"textbox","label":"Parallel jobs","editable":true});
    let fill = json!({"platform":"chrome","type":"fill","elementID":ELEMENT,"text":"8"});
    let (perform, observed) = settle(
        &authority,
        &extension,
        &generation,
        "10000000-0000-4000-8000-0000000000c2",
        fill,
        json!({"elementID":ELEMENT,"value":"8"}),
        json!({"revision":3,"pathname":"/settings","elements":[row],"postcondition":"verified"}),
    )
    .await;
    assert_eq!(
        perform["input"]["expect"],
        json!({"elementID":ELEMENT,"value":"8"}),
        "{perform}"
    );
    assert_eq!(observed["postcondition"], "verified");
    assert!(observed["elements"][0].get("value").is_none());

    let click = json!({"platform":"chrome","type":"click","elementID":rotated});
    let (_, observed) = settle(
        &authority,
        &extension,
        &generation,
        "10000000-0000-4000-8000-0000000000c3",
        click.clone(),
        json!({"elementID":rotated,"absent":true}),
        json!({"revision":4,"pathname":"/settings","elements":[]}),
    )
    .await;
    assert_eq!(observed["postcondition"], "unverified");

    let survivor = json!({"id":"10000000-0000-4000-8000-0000000000c4","role":"button","label":"Dismiss","editable":false});
    observe(&authority, &extension, &generation, 5).await;
    let (_, observed) = settle(
        &authority,
        &extension,
        &generation,
        "10000000-0000-4000-8000-0000000000c5",
        json!({"platform":"chrome","type":"click","elementID":ELEMENT}),
        json!({"elementID":ELEMENT,"absent":true}),
        json!({"revision":6,"pathname":"/settings","elements":[survivor],"postcondition":"unverified"}),
    )
    .await;
    assert_eq!(observed["postcondition"], "unverified");
    let performs = extension
        .silent()
        .await
        .iter()
        .filter(|frame| frame["op"] == "perform")
        .count();
    assert_eq!(performs, 0);
    transport.close();
}
