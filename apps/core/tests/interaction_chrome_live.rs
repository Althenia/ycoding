use see::sync as watch;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::Duration,
};
use ycoding_core::platform::{
    computer,
    interaction::{
        Authority, Control, Driver, Error, Operation, Options, Source,
        chrome::{CONNECT_PATH, Channel, EXTENSION_ID, Peer, Transport, issue_pairing},
    },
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

const NEIGHBOUR: &str = "10000000-0000-4000-8000-0000000000a5";
const ROTATED: &str = "10000000-0000-4000-8000-0000000000a4";
const ANCHOR: &str = "10000000-0000-4000-8000-0000000000a5";
static CALLS: AtomicU16 = AtomicU16::new(0);

fn field(id: &str, value: Option<&str>) -> Value {
    let mut row = json!({"id":id,"role":"textbox","label":"Parallel jobs","editable":true});
    if let Some(value) = value {
        row["value"] = json!(value);
    }
    row
}

async fn snapshot(
    authority: &Arc<Authority>,
    extension: &Extension,
    generation: &str,
    revision: u64,
    elements: Vec<Value>,
    postcondition: Option<&str>,
) -> (Value, Value) {
    let observing = ycoding_core::exec::spawn({
        let authority = authority.clone();
        let generation = generation.to_owned();
        async move { authority.observe(SESSION, &generation).await }
    });
    let request = extension.next("request").await;
    assert_eq!(request["op"], "observe");
    let mut reply = json!({"revision":revision,"pathname":"/settings","elements":elements});
    if let Some(postcondition) = postcondition {
        reply["postcondition"] = json!(postcondition);
    }
    extension.reply(&request, reply).await;
    (request["input"].clone(), observing.await.unwrap().unwrap())
}

async fn dispatch(
    authority: &Arc<Authority>,
    extension: &Extension,
    generation: &str,
    revision: u64,
    action: Value,
    expect: Value,
) -> Value {
    let call = format!(
        "10000000-0000-4000-8000-{:012x}",
        0xd000 + u64::from(CALLS.fetch_add(1, Ordering::SeqCst))
    );
    let proposing = ycoding_core::exec::spawn({
        let authority = authority.clone();
        let generation = generation.to_owned();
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
    assert_eq!(proposing.await.unwrap()["outcome"], "applied");
    perform["input"].clone()
}

fn fill_eight() -> Value {
    json!({"platform":"chrome","type":"fill","elementID":ELEMENT,"text":"8"})
}

async fn attended(rows: Vec<Value>) -> (Arc<Authority>, Extension, String, impl FnOnce()) {
    let (authority, transport, extension, _) = enrolled(3).await;
    let (generation, _) = attach(&authority, &extension, Control::Attended).await;
    snapshot(&authority, &extension, &generation, 2, rows, None).await;
    (authority, extension, generation, move || transport.close())
}

#[compio::test]
async fn a_chrome_fill_from_four_to_eight_verifies_only_on_the_call_bound_postcondition() {
    let (authority, extension, generation, close) = attended(vec![field(ELEMENT, Some("4"))]).await;
    let armed = dispatch(
        &authority,
        &extension,
        &generation,
        2,
        fill_eight(),
        json!({"elementID":ELEMENT,"value":"8"}),
    )
    .await;
    assert_eq!(armed["expect"], json!({"elementID":ELEMENT,"value":"8"}));
    let (asked, result) = snapshot(
        &authority,
        &extension,
        &generation,
        3,
        vec![field(ROTATED, Some("8"))],
        Some("verified"),
    )
    .await;
    assert!(asked.get("check").is_none(), "{asked}");
    assert_eq!(result["postcondition"], "verified");
    assert!(result.get("check").is_none());
    assert!(
        extension
            .silent()
            .await
            .iter()
            .all(|frame| frame["op"] != "perform"),
        "verification never repeats the mutation"
    );
    close();
}

#[compio::test]
async fn a_chrome_value_without_the_extension_verdict_is_unverified_even_when_the_rows_agree() {
    for postcondition in [Some("unverified"), None] {
        let (authority, extension, generation, close) =
            attended(vec![field(ELEMENT, Some("4"))]).await;
        dispatch(
            &authority,
            &extension,
            &generation,
            2,
            fill_eight(),
            json!({"elementID":ELEMENT,"value":"8"}),
        )
        .await;
        let (_, result) = snapshot(
            &authority,
            &extension,
            &generation,
            3,
            vec![field(ELEMENT, Some("8"))],
            postcondition,
        )
        .await;
        assert_eq!(result["postcondition"], "unverified", "{postcondition:?}");
        close();
    }
}

#[compio::test]
async fn a_chrome_removal_needs_the_extension_to_report_the_removed_node() {
    let (authority, extension, generation, close) = attended(vec![field(ELEMENT, None)]).await;
    let click = json!({"platform":"chrome","type":"click","elementID":ELEMENT});
    let absent = json!({"elementID":ELEMENT,"absent":true});
    let armed = dispatch(
        &authority,
        &extension,
        &generation,
        2,
        click.clone(),
        absent.clone(),
    )
    .await;
    assert_eq!(armed["expect"], absent);
    let (_, result) = snapshot(
        &authority,
        &extension,
        &generation,
        3,
        vec![],
        Some("verified"),
    )
    .await;
    assert_eq!(result["postcondition"], "verified");

    for (revision, postcondition) in [(5, None), (7, Some("unverified"))] {
        snapshot(
            &authority,
            &extension,
            &generation,
            revision - 1,
            vec![field(ELEMENT, None)],
            None,
        )
        .await;
        dispatch(
            &authority,
            &extension,
            &generation,
            revision - 1,
            click.clone(),
            absent.clone(),
        )
        .await;
        let (_, result) = snapshot(
            &authority,
            &extension,
            &generation,
            revision,
            vec![],
            postcondition,
        )
        .await;
        assert_eq!(
            result["postcondition"], "unverified",
            "a missing row is not evidence of removal"
        );
    }
    close();
}

const GOLDEN: &str = include_str!("fixtures/chrome-verification-frames.json");

fn golden_shape(shape: &Value) -> (Value, Value) {
    let mut action = shape["action"].clone();
    action["platform"] = json!("chrome");
    action["elementID"] = json!(ELEMENT);
    let mut expect = shape["expect"].clone();
    expect["elementID"] = json!(ELEMENT);
    (action, expect)
}

#[compio::test]
async fn every_shared_golden_case_gets_the_extension_frames_the_authority_consumes() {
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    let element_keys: Vec<&str> = golden["element_keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|key| key.as_str().unwrap())
        .collect();
    for case in golden["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let (authority, extension, generation, close) =
            attended(vec![field(ELEMENT, Some("4"))]).await;
        let (action, expect) = golden_shape(case);
        let sent = dispatch(
            &authority,
            &extension,
            &generation,
            2,
            action.clone(),
            expect.clone(),
        )
        .await;
        assert_eq!(sent["action"], action, "{name}");
        assert_eq!(sent["expect"], expect, "{name}");
        let mut row = field(ROTATED, None);
        row["anchor"] = json!(ANCHOR);
        assert_eq!(
            row.as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            element_keys.iter().map(|key| key.to_string()).collect(),
            "{name}: the stub row has the real extension's keys"
        );
        let postcondition = case["postcondition"].as_str().unwrap();
        let rows = match (case["expect"].get("absent"), postcondition) {
            (Some(_), "verified") => vec![],
            (Some(_), _) => vec![anchored(ROTATED, None, OTHER_ANCHOR)],
            (None, _) => vec![row],
        };
        let (asked, result) = snapshot(
            &authority,
            &extension,
            &generation,
            3,
            rows,
            Some(postcondition),
        )
        .await;
        assert!(asked.get("check").is_none(), "{name}: {asked}");
        assert_eq!(result["postcondition"], postcondition, "{name}");
        assert!(
            result["elements"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row.get("anchor").is_none()),
            "{name}: anchors stay inside"
        );
        assert!(result.get("check").is_none(), "{name}");
        assert!(
            extension
                .silent()
                .await
                .iter()
                .all(|frame| frame["op"] != "perform"),
            "{name}: verification never repeats the mutation"
        );
        close();
    }
}

#[compio::test]
async fn a_same_path_new_document_answers_ownership_and_never_verifies_the_removal() {
    let golden: Value = serde_json::from_str(GOLDEN).unwrap();
    let replaced = &golden["same_path_new_document"];
    let (authority, extension, generation, close) = attended(vec![field(ELEMENT, None)]).await;
    let (action, expect) = golden_shape(replaced);
    dispatch(&authority, &extension, &generation, 2, action, expect).await;
    let observing = ycoding_core::exec::spawn({
        let authority = authority.clone();
        let generation = generation.clone();
        async move { authority.observe(SESSION, &generation).await }
    });
    let request = extension.next("request").await;
    assert_eq!(request["op"], "observe");
    let mut frame = replaced["error"].clone();
    frame["id"] = request["id"].clone();
    extension.channel.receive(&frame.to_string()).await;
    let settled = observing.await.unwrap();
    assert!(settled.map_or(true, |value| value["postcondition"] != "verified"));
    close();
}

#[compio::test]
async fn a_chrome_value_check_never_follows_another_field_or_another_value() {
    for (expect, action) in [
        (json!({"elementID":NEIGHBOUR,"value":"8"}), fill_eight()),
        (json!({"elementID":ELEMENT,"value":"9"}), fill_eight()),
        (
            json!({"elementID":ELEMENT,"value":"8"}),
            json!({"platform":"chrome","type":"click","elementID":ELEMENT}),
        ),
    ] {
        let (authority, extension, generation, close) =
            attended(vec![field(ELEMENT, Some("4")), field(NEIGHBOUR, Some("8"))]).await;
        let armed = dispatch(&authority, &extension, &generation, 2, action, expect).await;
        assert!(armed.get("expect").is_none(), "{armed}");
        let (asked, result) = snapshot(
            &authority,
            &extension,
            &generation,
            3,
            vec![field(ELEMENT, Some("8")), field(NEIGHBOUR, Some("8"))],
            Some("verified"),
        )
        .await;
        assert!(asked.get("check").is_none(), "{asked}");
        assert_eq!(result["postcondition"], "unverified");
        close();
    }
}

#[compio::test]
async fn a_chrome_label_check_reads_only_the_fresh_observation() {
    let (authority, extension, generation, close) = attended(vec![field(ELEMENT, None)]).await;
    let armed = dispatch(
        &authority,
        &extension,
        &generation,
        2,
        fill_eight(),
        json!({"label":"Parallel jobs"}),
    )
    .await;
    assert!(armed.get("expect").is_none(), "{armed}");
    let (asked, result) = snapshot(
        &authority,
        &extension,
        &generation,
        3,
        vec![field(ROTATED, None)],
        None,
    )
    .await;
    assert!(asked.get("check").is_none(), "{asked}");
    assert_eq!(result["postcondition"], "verified");
    close();
}

#[compio::test]
async fn a_chrome_fill_that_leaves_four_is_unverified_on_rotated_rows_with_or_without_a_verdict() {
    for postcondition in [Some("unverified"), Some("verified-elsewhere"), None] {
        let (authority, extension, generation, close) =
            attended(vec![field(ELEMENT, Some("4"))]).await;
        dispatch(
            &authority,
            &extension,
            &generation,
            2,
            fill_eight(),
            json!({"elementID":ELEMENT,"value":"8"}),
        )
        .await;
        let (_, result) = snapshot(
            &authority,
            &extension,
            &generation,
            3,
            vec![field(ROTATED, Some("4"))],
            postcondition,
        )
        .await;
        assert_eq!(result["postcondition"], "unverified", "{postcondition:?}");
        close();
    }
}

#[compio::test]
async fn an_anchorless_role_or_label_removal_never_arms_the_call_and_is_never_verified() {
    for expect in [
        json!({"role":"textbox","label":"Parallel jobs","absent":true}),
        json!({"label":"Parallel jobs","absent":true}),
        json!({"role":"textbox","absent":true}),
    ] {
        for rows in [vec![], vec![field(ROTATED, None)]] {
            let (authority, extension, generation, close) =
                attended(vec![field(ELEMENT, None)]).await;
            let armed = dispatch(
                &authority,
                &extension,
                &generation,
                2,
                json!({"platform":"chrome","type":"click","elementID":ELEMENT}),
                expect.clone(),
            )
            .await;
            assert!(armed.get("expect").is_none(), "{armed}");
            let (asked, result) = snapshot(
                &authority,
                &extension,
                &generation,
                3,
                rows,
                Some("verified"),
            )
            .await;
            assert!(asked.get("check").is_none(), "{asked}");
            assert_eq!(result["postcondition"], "unverified", "{expect}");
            close();
        }
    }
}

#[compio::test]
async fn a_second_dispatch_on_a_stale_revision_never_replaces_the_pending_check_and_a_settled_verdict_is_never_reused()
 {
    let (authority, extension, generation, close) = attended(vec![field(ELEMENT, Some("4"))]).await;
    dispatch(
        &authority,
        &extension,
        &generation,
        2,
        fill_eight(),
        json!({"elementID":ELEMENT,"value":"8"}),
    )
    .await;
    let replay = authority
        .propose(
            SESSION,
            &generation,
            2,
            "10000000-0000-4000-8000-00000000e001",
            json!({"platform":"chrome","type":"click","elementID":ELEMENT}),
            None,
            Some(json!({"elementID":NEIGHBOUR,"value":"8"})),
        )
        .await;
    assert_eq!(replay["outcome"], "refused");
    assert!(
        extension
            .silent()
            .await
            .iter()
            .all(|frame| frame["op"] != "perform"),
        "a refused call reaches no page"
    );
    let (_, settled) = snapshot(
        &authority,
        &extension,
        &generation,
        3,
        vec![field(ROTATED, Some("8"))],
        Some("verified"),
    )
    .await;
    assert_eq!(settled["postcondition"], "verified");
    let (_, stale) = snapshot(
        &authority,
        &extension,
        &generation,
        4,
        vec![field(ROTATED, Some("8"))],
        Some("verified"),
    )
    .await;
    assert!(
        stale.get("postcondition").is_none(),
        "a verdict with no pending call is dropped: {stale}"
    );
    close();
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

const PAGE: &str = "https://example.test/settings";
const OTHER: &str = "10000000-0000-4000-8000-0000000000a6";
const OTHER_ANCHOR: &str = "10000000-0000-4000-8000-0000000000a7";
const BACKGROUND_KINDS: [&str; 2] = ["chrome-owned", "chrome-isolated"];

struct Page {
    kind: &'static str,
    replies: Mutex<VecDeque<Result<Value, Error>>>,
    observed: Mutex<Vec<Value>>,
    performed: Mutex<Vec<Value>>,
}

impl Driver for Page {
    fn platform(&self) -> &'static str {
        "chrome"
    }
    fn call(
        &self,
        operation: Operation,
        input: Value,
        _: watch::Receiver<bool>,
    ) -> computer::Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            match operation {
                Operation::Inventory => Ok(json!([{
                    "kind":self.kind,"id":TARGET,"label":"Synthetic","url":PAGE,
                    "origin":"https://example.test","pathname":"/settings"
                }])),
                Operation::Attach => Ok(json!({"id":LEASE})),
                Operation::Observe => {
                    self.observed.lock().unwrap().push(input);
                    self.replies
                        .lock()
                        .unwrap()
                        .pop_front()
                        .expect("a scripted observation")
                }
                Operation::Perform => {
                    self.performed.lock().unwrap().push(input);
                    Ok(json!({"outcome":"applied"}))
                }
                Operation::Resume => Ok(json!(true)),
                Operation::Preview | Operation::Detach => Ok(Value::Null),
                Operation::Run => Ok(json!({"outcome":"refused","reason":"unsupported"})),
            }
        })
    }
}

struct Background {
    authority: Arc<Authority>,
    page: Arc<Page>,
    generation: String,
    facts: Arc<Mutex<Vec<Value>>>,
}

async fn background(kind: &'static str, first: Vec<Value>) -> Background {
    let (key, mode) = match kind {
        "chrome-owned" => ("chrome", "owned"),
        _ => ("chrome-isolated", "isolated"),
    };
    let facts = Arc::new(Mutex::new(Vec::new()));
    let recorded = facts.clone();
    let authority = Authority::new(Options {
        record: Arc::new(move |_, fact| recorded.lock().unwrap().push(fact)),
        ..Options::default()
    });
    let page = Arc::new(Page {
        kind,
        replies: Mutex::new(VecDeque::new()),
        observed: Mutex::default(),
        performed: Mutex::default(),
    });
    let native = authority.register(key, page.clone()).unwrap();
    let status = authority
        .request_control(
            SESSION,
            json!({"platform":"chrome","mode":mode,"url":PAGE}),
            Control::Background,
        )
        .unwrap();
    let generation = status["generation"].as_str().unwrap().to_owned();
    let request = native.pending()[0].clone();
    native
        .inventory(request["candidateID"].as_str().unwrap())
        .await;
    assert!(
        native
            .approve(json!({"candidateID":request["candidateID"],"sessionID":SESSION,"targetID":TARGET,"authorization":"synthetic-consent"}))
            .await,
        "{kind}: consent"
    );
    assert_eq!(authority.status(SESSION)["state"], "active", "{kind}");
    let background = Background {
        authority,
        page,
        generation,
        facts,
    };
    look(&background, 2, first, None).await.unwrap();
    background
}

fn anchored(id: &str, value: Option<&str>, anchor: &str) -> Value {
    let mut row = field(id, value);
    row["anchor"] = json!(anchor);
    row
}

async fn look(
    background: &Background,
    revision: u64,
    rows: Vec<Value>,
    check: Option<Value>,
) -> Result<Value, Error> {
    let mut reply = json!({"revision":revision,"pathname":"/settings","elements":rows});
    if let Some(check) = check {
        reply["check"] = check;
    }
    background.page.replies.lock().unwrap().push_back(Ok(reply));
    background
        .authority
        .observe(SESSION, &background.generation)
        .await
}

async fn act(background: &Background, revision: u64, action: Value, expect: Value) {
    let call = format!(
        "10000000-0000-4000-8000-{:012x}",
        0xd000 + u64::from(CALLS.fetch_add(1, Ordering::SeqCst))
    );
    let result = background
        .authority
        .propose(
            SESSION,
            &background.generation,
            revision,
            &call,
            action,
            None,
            Some(expect),
        )
        .await;
    assert_eq!(result["outcome"], "applied", "{result}");
}

fn click(id: &str) -> Value {
    json!({"platform":"chrome","type":"click","elementID":id})
}

fn verified_facts(background: &Background) -> usize {
    background
        .facts
        .lock()
        .unwrap()
        .iter()
        .filter(|fact| fact["kind"] == "outcome" && fact["outcome"] == "verified")
        .count()
}

fn leaves_no_anchor_or_check(result: &Value) {
    assert!(result.get("check").is_none(), "{result}");
    assert!(
        result["elements"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("anchor").is_none()),
        "{result}"
    );
}

#[compio::test]
async fn an_owned_or_isolated_removal_of_the_dispatched_node_verifies_only_by_its_anchor() {
    for kind in BACKGROUND_KINDS {
        let page = background(kind, vec![anchored(ELEMENT, None, ANCHOR)]).await;
        act(
            &page,
            2,
            click(ELEMENT),
            json!({"elementID":ELEMENT,"absent":true}),
        )
        .await;
        let result = look(&page, 3, vec![], Some(json!({"verified":true})))
            .await
            .unwrap();
        assert_eq!(
            page.page.observed.lock().unwrap().last().unwrap()["check"],
            json!({"anchor":ANCHOR,"absent":true}),
            "{kind}"
        );
        assert_eq!(result["postcondition"], "verified", "{kind}");
        leaves_no_anchor_or_check(&result);
        assert_eq!(page.page.performed.lock().unwrap().len(), 1, "{kind}");
        assert_eq!(
            verified_facts(&page),
            0,
            "{kind}: a background grant with no instruction records no durable fact; the verdict is the observation postcondition"
        );
    }
}

#[compio::test]
async fn an_owned_or_isolated_removal_of_another_node_never_verifies_even_on_a_verified_reply() {
    for kind in BACKGROUND_KINDS {
        for (acted, expected) in [(OTHER, ELEMENT), (ELEMENT, OTHER)] {
            let page = background(
                kind,
                vec![
                    anchored(ELEMENT, None, ANCHOR),
                    anchored(OTHER, None, OTHER_ANCHOR),
                ],
            )
            .await;
            act(
                &page,
                2,
                click(acted),
                json!({"elementID":expected,"absent":true}),
            )
            .await;
            let result = look(&page, 3, vec![], Some(json!({"verified":true})))
                .await
                .unwrap();
            assert!(
                page.page
                    .observed
                    .lock()
                    .unwrap()
                    .last()
                    .unwrap()
                    .get("check")
                    .is_none(),
                "{kind}: no check is armed for a removal the call did not make"
            );
            assert_eq!(result["postcondition"], "unverified", "{kind}");
            assert_eq!(verified_facts(&page), 0, "{kind}");
        }
    }
}

#[compio::test]
async fn an_owned_or_isolated_fill_verifies_through_a_rotated_id_only_on_the_anchor_verdict() {
    for kind in BACKGROUND_KINDS {
        for (verdict, expected) in [
            (Some(json!({"verified":true})), "verified"),
            (Some(json!({"verified":false})), "unverified"),
            (None, "unverified"),
        ] {
            let page = background(kind, vec![anchored(ELEMENT, Some("4"), ANCHOR)]).await;
            act(
                &page,
                2,
                fill_eight(),
                json!({"elementID":ELEMENT,"value":"8"}),
            )
            .await;
            let result = look(
                &page,
                3,
                vec![anchored(ROTATED, Some("8"), ANCHOR)],
                verdict.clone(),
            )
            .await
            .unwrap();
            assert_eq!(
                page.page.observed.lock().unwrap().last().unwrap()["check"],
                json!({"anchor":ANCHOR,"value":"8"}),
                "{kind}"
            );
            assert_eq!(result["postcondition"], expected, "{kind} {verdict:?}");
            leaves_no_anchor_or_check(&result);
            assert_eq!(page.page.performed.lock().unwrap().len(), 1, "{kind}");
        }
        let page = background(kind, vec![anchored(ELEMENT, Some("4"), ANCHOR)]).await;
        act(
            &page,
            2,
            fill_eight(),
            json!({"elementID":ELEMENT,"value":"9"}),
        )
        .await;
        let result = look(
            &page,
            3,
            vec![anchored(ROTATED, Some("9"), ANCHOR)],
            Some(json!({"verified":true})),
        )
        .await
        .unwrap();
        assert_eq!(
            result["postcondition"], "unverified",
            "{kind}: the expected value is not the written value"
        );
    }
}

#[compio::test]
async fn an_owned_or_isolated_new_document_or_other_path_never_verifies_a_removal() {
    for kind in BACKGROUND_KINDS {
        let page = background(kind, vec![anchored(ELEMENT, None, ANCHOR)]).await;
        act(
            &page,
            2,
            click(ELEMENT),
            json!({"elementID":ELEMENT,"absent":true}),
        )
        .await;
        page.page
            .replies
            .lock()
            .unwrap()
            .push_back(Err(Error("unavailable")));
        let settled = page.authority.observe(SESSION, &page.generation).await;
        assert!(settled.is_err(), "{kind}: a new document answers an error");
        assert_eq!(verified_facts(&page), 0, "{kind}");

        let page = background(kind, vec![anchored(ELEMENT, None, ANCHOR)]).await;
        act(
            &page,
            2,
            click(ELEMENT),
            json!({"elementID":ELEMENT,"absent":true}),
        )
        .await;
        let other =
            json!({"revision":3,"pathname":"/elsewhere","elements":[],"check":{"verified":true}});
        page.page.replies.lock().unwrap().push_back(Ok(other));
        let settled = page.authority.observe(SESSION, &page.generation).await;
        assert!(
            settled.is_err(),
            "{kind}: another pathname is not the target"
        );
        assert_eq!(verified_facts(&page), 0, "{kind}");
    }
}

#[compio::test]
async fn a_chrome_tab_removal_arms_only_the_dispatched_node_and_leaks_no_value() {
    let absent = json!({"elementID":ELEMENT,"absent":true});
    let (authority, extension, generation, close) = attended(vec![
        field(ELEMENT, Some("secret")),
        field(OTHER, Some("7")),
    ])
    .await;
    let armed = dispatch(
        &authority,
        &extension,
        &generation,
        2,
        json!({"platform":"chrome","type":"click","elementID":ELEMENT}),
        absent.clone(),
    )
    .await;
    assert_eq!(armed["expect"], absent, "{armed}");
    let (asked, result) = snapshot(
        &authority,
        &extension,
        &generation,
        3,
        vec![field(OTHER, Some("7"))],
        Some("verified"),
    )
    .await;
    assert_eq!(result["postcondition"], "verified");
    assert!(asked.get("check").is_none(), "{asked}");
    assert!(result.get("check").is_none());
    let sent = [armed.to_string(), asked.to_string()].concat();
    assert!(!sent.contains("secret"), "no field value leaves core");
    close();

    for (acted, expected) in [(OTHER, ELEMENT), (ELEMENT, OTHER)] {
        let (authority, extension, generation, close) =
            attended(vec![field(ELEMENT, Some("4")), field(OTHER, Some("7"))]).await;
        let armed = dispatch(
            &authority,
            &extension,
            &generation,
            2,
            json!({"platform":"chrome","type":"click","elementID":acted}),
            json!({"elementID":expected,"absent":true}),
        )
        .await;
        assert!(
            armed.get("expect").is_none(),
            "removing another node is not the dispatched operation: {armed}"
        );
        let (asked, result) = snapshot(
            &authority,
            &extension,
            &generation,
            3,
            vec![field(ELEMENT, Some("4"))],
            Some("verified"),
        )
        .await;
        assert!(asked.get("check").is_none(), "{asked}");
        assert_eq!(
            result["postcondition"], "unverified",
            "a spurious verified for an unarmed call is ignored"
        );
        close();
    }
}
