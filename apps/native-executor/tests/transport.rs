use native_executor::wire::{Inbound, Peer};
use serde_json::{Value, json};

fn reply(peer: &mut Peer, frame: Value) -> Value {
    let Inbound::Send(response) = peer.receive(frame) else {
        panic!("expected wire reply")
    };
    response
}

#[test]
fn handshake_identifies_ycoding_and_gates_native_side_effects() {
    let mut peer = Peer::new("/fixture/ycoding".into());
    let start = json!({"id":1,"method":"thread/start","params":{"cwd":"/fixture/project"}});
    assert!(reply(&mut peer, start.clone())["error"].is_object());
    let initialize = json!({"id":"init","method":"initialize","params":{"clientInfo":{"name":"fixture","version":"1"},"capabilities":{"optOutNotificationMethods":["turn/diff/updated"]}}});
    let first = reply(&mut peer, initialize.clone());
    assert_eq!(first["result"]["codexHome"], "/fixture/ycoding");
    assert!(
        first["result"]["userAgent"]
            .as_str()
            .unwrap()
            .starts_with("ycoding-native-executor/")
    );
    assert_eq!(first["id"], "init");
    assert!(reply(&mut peer, start.clone())["error"].is_object());
    assert!(matches!(
        peer.receive(json!({"method":"initialized"})),
        Inbound::Ignore
    ));
    assert!(matches!(peer.receive(start),Inbound::Call { method, .. } if method == "thread/start"));
    assert!(reply(&mut peer, initialize)["error"].is_object());
    assert!(!peer.publish(&json!({"method":"turn/diff/updated","params":{}})));
    assert!(peer.publish(&json!({"id":4,"method":"item/tool/requestUserInput","params":{}})));
}

#[test]
fn malformed_responses_do_not_settle_decisions_or_dispatch_calls() {
    let mut peer = Peer::new("/fixture/ycoding".into());
    assert!(reply(&mut peer, json!({"id":2,"result":{},"error":{}}))["error"].is_object());
    assert!(reply(&mut peer, json!({"id":false,"method":"initialize"}))["error"].is_object());
    assert!(
        reply(&mut peer, json!({"id":3,"method":"initialize","params":{}}))["error"].is_object()
    );
}
