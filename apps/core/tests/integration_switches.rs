use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use ycoding_core::resources::{
    config::Entry,
    mcp::{Service, client::Hooks},
    switches::{State, Switches},
};
use ycoding_schema::{mcp::Status, parse_json};

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("ycoding-switches-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

const SERVERS: &str = r#"{"mcp":{"servers":{
    "kept":{"type":"local","command":["/nonexistent-mcp-server"]},
    "off":{"type":"local","command":["/nonexistent-mcp-server"],"disabled":true}
}}}"#;

fn service(directory: PathBuf, config: &str, switches: Arc<Switches>) -> Service {
    Service::with_switches(
        &[Entry::Document {
            path: None,
            info: parse_json(config).unwrap(),
        }],
        directory,
        "test".into(),
        BTreeMap::new(),
        Hooks::default(),
        switches,
    )
    .unwrap()
}

async fn statuses(service: &Service) -> Vec<(String, Status)> {
    service.tools().await.unwrap();
    service
        .servers()
        .unwrap()
        .into_iter()
        .map(|server| (server.name, server.status))
        .collect()
}

fn disabled(statuses: &[(String, Status)], name: &str) -> bool {
    statuses
        .iter()
        .any(|(server, status)| server == name && *status == Status::Disabled)
}

#[test]
fn stored_switches_survive_a_reopen_and_a_damaged_file_keeps_both_off() {
    let root = scratch("store");
    let path = root.join("integration-switches.json");
    let switches = Switches::open(path.clone());
    assert_eq!(
        switches.state(),
        State {
            plugins: true,
            mcp_servers: true
        }
    );

    let (before, after) = switches.change(Some(false), None).unwrap();
    assert_eq!(
        before,
        State {
            plugins: true,
            mcp_servers: true
        }
    );
    assert_eq!(
        after,
        State {
            plugins: false,
            mcp_servers: true
        }
    );
    assert_eq!(Switches::open(path.clone()).state(), after);

    std::fs::write(&path, b"not json").unwrap();
    assert_eq!(
        Switches::open(path.clone()).state(),
        State {
            plugins: false,
            mcp_servers: false
        }
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_save_that_fails_changes_nothing() {
    let root = scratch("refused");
    let blocker = root.join("file");
    std::fs::write(&blocker, b"").unwrap();
    let switches = Switches::open(blocker.join("integration-switches.json"));
    let before = switches.state();

    assert!(
        switches
            .change(Some(!before.plugins), Some(!before.mcp_servers))
            .is_err()
    );
    assert_eq!(switches.state(), before);
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn switching_mcp_off_stops_every_server_and_on_restores_only_the_enabled_ones() {
    let root = scratch("mcp");
    let switches = Arc::new(Switches::open(root.join("integration-switches.json")));
    switches.change(None, Some(false)).unwrap();
    let mcp = service(root.clone(), SERVERS, switches.clone());

    let off = statuses(&mcp).await;
    assert_eq!(off.len(), 2, "switched-off servers stay listed");
    assert!(disabled(&off, "kept") && disabled(&off, "off"));

    switches.change(None, Some(true)).unwrap();
    mcp.apply_switches().await.unwrap();
    let on = statuses(&mcp).await;
    assert!(!disabled(&on, "kept"), "{on:?}");
    assert!(disabled(&on, "off"), "a configured disable still wins");

    switches.change(None, Some(false)).unwrap();
    mcp.apply_switches().await.unwrap();
    mcp.connect("kept").await.unwrap();
    let again = statuses(&mcp).await;
    assert!(
        disabled(&again, "kept"),
        "connect must not override the switch"
    );
    mcp.shutdown().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn switching_mcp_on_does_not_lift_a_configured_capability_denial() {
    let root = scratch("denied");
    let switches = Arc::new(Switches::default());
    let mcp = service(
        root.clone(),
        r#"{"capabilities":{"mcp":{"deny":["kept"]}},"mcp":{"servers":{"kept":{"type":"local","command":["/nonexistent-mcp-server"]}}}}"#,
        switches,
    );

    mcp.apply_switches().await.unwrap();
    assert!(disabled(&statuses(&mcp).await, "kept"));
    mcp.shutdown().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[compio::test]
async fn a_server_disconnected_by_hand_stays_disconnected_when_the_switch_returns() {
    let root = scratch("held");
    let switches = Arc::new(Switches::default());
    let mcp = service(root.clone(), SERVERS, switches.clone());
    mcp.tools().await.unwrap();
    mcp.disconnect("kept").await.unwrap();

    switches.change(None, Some(false)).unwrap();
    mcp.apply_switches().await.unwrap();
    switches.change(None, Some(true)).unwrap();
    mcp.apply_switches().await.unwrap();
    assert!(disabled(&statuses(&mcp).await, "kept"));

    mcp.connect("kept").await.unwrap();
    assert!(
        !disabled(&statuses(&mcp).await, "kept"),
        "a hand connect lifts the hold"
    );
    mcp.shutdown().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
