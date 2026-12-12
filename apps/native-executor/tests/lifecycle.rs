use native_executor::{Fault, Runtime, lifecycle::handle};
use serde_json::{Value, json};
use std::{collections::VecDeque, path::Path, sync::Mutex};
use ycoding_client::{Location, Scope};

const CWD: &str = "/fixture/workspace";
const ID: &str = "ses_example";

type Call = (&'static str, Scope, Value, Result<Value, Fault>);

struct Script(Mutex<VecDeque<Call>>);

impl Script {
    fn new(calls: Vec<Call>) -> Self {
        Self(Mutex::new(calls.into()))
    }

    async fn run(&self, method: &str, params: Value) -> Result<Value, Fault> {
        let result = handle(self, Path::new(CWD), method, &params).await;
        assert!(self.0.lock().unwrap().is_empty(), "missing native calls");
        result
    }
}

impl Runtime for Script {
    async fn call(
        &self,
        operation: &'static str,
        scope: Scope,
        body: Value,
    ) -> Result<Value, Fault> {
        let (expected_operation, expected_scope, expected_body, response) = self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected native call: {operation}"));
        assert_eq!(
            (operation, scope, body),
            (expected_operation, expected_scope, expected_body)
        );
        response
    }
}

fn session(operation: &'static str, response: Value) -> Call {
    read_session(ID, operation, response)
}

fn read_session(id: &str, operation: &'static str, response: Value) -> Call {
    (
        operation,
        Scope::Session(id.into()),
        json!({"params":{"sessionID":id}}),
        Ok(response),
    )
}

fn child_tasks(parent: &str, tasks: Value) -> Call {
    (
        "session.subagent.list",
        Scope::Session(parent.into()),
        json!({"params":{"parentID":parent},"query":{"limit":10}}),
        Ok(json!({"data":tasks,"cursor":{}})),
    )
}

fn child_sessions(parent: &str, sessions: Value) -> Call {
    (
        "session.list",
        Scope::Machine,
        json!({"query":{"directory":CWD,"parentID":parent,"background":"exclude","order":"desc","limit":50}}),
        Ok(json!({"data":sessions,"cursor":{}})),
    )
}

fn catalog(operation: &'static str, response: Value) -> Call {
    (
        operation,
        Scope::Location(Location {
            directory: CWD.into(),
            workspace_id: None,
        }),
        json!({"query":{}}),
        Ok(response),
    )
}

fn info() -> Value {
    json!({
        "id":ID,"title":"Existing session","projectID":"project_test","scope":"bound",
        "location":{"directory":CWD},"time":{"created":1700000000199.0,"updated":1700000035852.0},
        "model":{"id":"friendly-model","providerID":"example","variant":"high"}
    })
}

#[compio::test]
async fn start_persists_discovered_model_and_reports_native_settings() {
    let mut info = info();
    info["model"]["profile"] = json!("fixture-profile");
    let runtime = Script::new(vec![
        catalog("model.default", json!({"selection":info["model"]})),
        (
            "session.create",
            Scope::Location(Location {
                directory: CWD.into(),
                workspace_id: None,
            }),
            json!({"payload":{"location":{"directory":CWD},"model":info["model"]}}),
            Ok(info),
        ),
        session(
            "session.autonomy.get",
            json!({"effective":{"permissions":"manual","guardrails":"manual","answers":"manual","guardrailsEnabled":true,"deferred":false}}),
        ),
    ]);
    let value = runtime.run("thread/start", json!({})).await.unwrap();
    assert_eq!(value["model"], "friendly-model");
    assert_eq!(value["modelProvider"], "example");
    assert_eq!(value["reasoningEffort"], "high");
    assert_eq!(value["approvalPolicy"], "on-request");
    assert_eq!(value["sandbox"], json!({"type":"dangerFullAccess"}));
    assert_eq!(value["thread"]["id"], ID);
    assert_eq!(value["thread"]["source"], "appServer");
    assert_eq!(value["thread"]["cliVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["thread"]["createdAt"], 1700000000);
    assert_eq!(value["thread"]["turns"], json!([]));
}

#[compio::test]
async fn list_is_workspace_scoped_and_filters_archived_threads() {
    let mut archived = info();
    archived["id"] = json!("ses_archived");
    archived["time"]["archived"] = json!(1700000035852.0);
    let runtime = Script::new(vec![
        (
            "session.list",
            Scope::Machine,
            json!({"query":{"directory":CWD,"parentID":null,"background":"exclude","order":"desc","limit":50}}),
            Ok(json!({"data":[archived,info()],"cursor":{"next":"native-token"}})),
        ),
        (
            "session.active",
            Scope::Machine,
            json!({}),
            Ok(json!({ID:{"type":"running"}})),
        ),
    ]);
    let value = runtime.run("thread/list", json!({})).await.unwrap();
    assert_eq!(value["data"].as_array().unwrap().len(), 1);
    assert_eq!(value["data"][0]["id"], ID);
    assert_eq!(
        value["data"][0]["status"],
        json!({"type":"active","activeFlags":[]})
    );
    assert_eq!(value["nextCursor"], Value::Null);
}

#[compio::test]
async fn list_ends_on_a_full_page_without_a_next_cursor() {
    let roots = (0..50)
        .map(|index| {
            let mut root = info();
            root["id"] = json!(format!("ses_full_page_{index:02}"));
            root
        })
        .collect::<Vec<_>>();
    let runtime = Script::new(vec![
        (
            "session.list",
            Scope::Machine,
            json!({"query":{"directory":CWD,"parentID":null,"background":"exclude","order":"desc","limit":50}}),
            Ok(json!({"data":roots,"cursor":{}})),
        ),
        ("session.active", Scope::Machine, json!({}), Ok(json!({}))),
    ]);
    let value = runtime
        .run("thread/list", json!({"limit":100}))
        .await
        .unwrap();
    assert_eq!(value["data"].as_array().unwrap().len(), 50);
    assert_eq!(value["data"][49]["id"], "ses_full_page_49");
    assert_eq!(value["nextCursor"], Value::Null);
    assert!(runtime.0.lock().unwrap().is_empty());
}

#[compio::test]
async fn read_and_resume_reconcile_the_same_persisted_thread_without_waking() {
    let mut snapshot = session(
        "session.snapshot",
        json!({"session":info(),"messages":[],"sourceEpoch":"offline","watermark":{"type":"log.synced","aggregateID":ID}}),
    );
    snapshot.2["query"] = json!({});
    let runtime = Script::new(vec![
        snapshot,
        ("session.active", Scope::Machine, json!({}), Ok(json!({}))),
    ]);
    let value = runtime
        .run("thread/read", json!({"threadId":ID,"includeTurns":true}))
        .await
        .unwrap();
    assert_eq!(value["thread"]["sessionId"], ID);
    assert_eq!(value["thread"]["status"], json!({"type":"idle"}));
    assert_eq!(value["thread"]["turns"], json!([]));

    let runtime = Script::new(vec![
        session("session.get", info()),
        ("session.active", Scope::Machine, json!({}), Ok(json!({}))),
        session(
            "session.autonomy.get",
            json!({"effective":{"permissions":"manual","guardrails":"manual","answers":"manual","guardrailsEnabled":true,"deferred":false}}),
        ),
    ]);
    let value = runtime
        .run("thread/resume", json!({"threadId":ID,"excludeTurns":true}))
        .await
        .unwrap();
    assert_eq!(value["thread"]["sessionId"], ID);
    assert_eq!(value["model"], "friendly-model");
    assert_eq!(value["thread"]["turns"], json!([]));
}

#[compio::test]
async fn unpinned_threads_report_and_filter_by_the_native_workspace_default() {
    let mut unpinned = info();
    unpinned.as_object_mut().unwrap().remove("model");
    let selected = json!({"id":"workspace-default","providerID":"configured"});
    let runtime = Script::new(vec![
        session("session.get", unpinned.clone()),
        catalog("model.default", json!({"selection":selected})),
        ("session.active", Scope::Machine, json!({}), Ok(json!({}))),
    ]);
    let value = runtime
        .run("thread/read", json!({"threadId":ID}))
        .await
        .unwrap();
    assert_eq!(value["thread"]["model"], "workspace-default");
    assert_eq!(value["thread"]["modelProvider"], "configured");

    let runtime = Script::new(vec![
        (
            "session.list",
            Scope::Machine,
            json!({"query":{"directory":CWD,"parentID":null,"background":"exclude","order":"desc","limit":50}}),
            Ok(json!({"data":[unpinned.clone()]})),
        ),
        catalog("model.default", json!({"selection":selected})),
        ("session.active", Scope::Machine, json!({}), Ok(json!({}))),
    ]);
    let value = runtime
        .run(
            "thread/list",
            json!({"modelProviders":["configured"],"sourceKinds":["appServer"]}),
        )
        .await
        .unwrap();
    assert_eq!(value["data"][0]["modelProvider"], "configured");
    assert_eq!(value["data"][0]["source"], "appServer");
    assert_eq!(
        Script::new(vec![])
            .run("thread/list", json!({"sourceKinds":["unknown"]}))
            .await
            .unwrap()["data"],
        json!([])
    );

    let runtime = Script::new(vec![
        session("session.get", unpinned),
        catalog("model.default", Value::Null),
    ]);
    let fault = runtime
        .run("thread/read", json!({"threadId":ID}))
        .await
        .unwrap_err();
    assert!(fault.message.contains("no configured model"));
}

#[compio::test]
async fn rename_archive_and_unarchive_keep_native_lifecycle_and_errors() {
    let runtime = Script::new(vec![(
        "session.rename",
        Scope::Session(ID.into()),
        json!({"params":{"sessionID":ID},"payload":{"title":"Renamed"}}),
        Ok(json!({})),
    )]);
    assert_eq!(
        runtime
            .run("thread/name/set", json!({"threadId":ID,"name":"Renamed"}))
            .await
            .unwrap(),
        json!({})
    );

    let mut denied = session("session.archive", json!({}));
    denied.3 = Err(Fault::invalid("runtime refused archive"));
    let runtime = Script::new(vec![denied]);
    assert_eq!(
        runtime.run("thread/archive", json!({"threadId":ID})).await,
        Err(Fault::invalid("runtime refused archive"))
    );

    let runtime = Script::new(vec![
        session("session.get", info()),
        session("session.unarchive", json!({})),
        session("session.get", info()),
        ("session.active", Scope::Machine, json!({}), Ok(json!({}))),
    ]);
    assert_eq!(
        runtime
            .run("thread/unarchive", json!({"threadId":ID}))
            .await
            .unwrap()["thread"]["id"],
        ID
    );
}

#[compio::test]
async fn rejects_client_workspaces_and_unrepresentable_settings_before_native_calls() {
    for (method, params, code) in [
        ("thread/start", json!({"cwd":"/outside"}), -32602),
        (
            "thread/start",
            json!({"sandbox":"danger-full-access"}),
            -32601,
        ),
        ("thread/start", json!({"approvalPolicy":"never"}), -32601),
        (
            "thread/resume",
            json!({"threadId":ID,"config":{"anything":true}}),
            -32601,
        ),
        (
            "thread/read",
            json!({"threadId":ID,"includeTurns":"yes"}),
            -32602,
        ),
        ("thread/list", json!({"limit":0}), -32602),
    ] {
        let runtime = Script::new(vec![]);
        assert_eq!(runtime.run(method, params).await.unwrap_err().code, code);
    }
}

#[compio::test]
async fn turn_controls_forward_authoritative_ids_and_never_use_session_wide_interrupt() {
    let runtime = Script::new(vec![(
        "session.turn.start",
        Scope::Session(ID.into()),
        json!({"params":{"sessionID":ID},"payload":{"directory":CWD,"text":"Hello\nworld","id":"msg_client-1"}}),
        Ok(json!({"turnID":"msg_client-1","status":"inProgress"})),
    )]);
    let value = runtime.run("turn/start", json!({"threadId":ID,"clientUserMessageId":"client-1","input":[{"type":"text","text":"Hello"},{"type":"text","text":"world"}]})).await.unwrap();
    assert_eq!(
        value["turn"],
        json!({"id":"msg_client-1","status":"inProgress","items":[],"itemsView":"notLoaded"})
    );

    let runtime = Script::new(vec![(
        "session.turn.steer",
        Scope::Session(ID.into()),
        json!({"params":{"sessionID":ID},"payload":{"directory":CWD,"turnID":"msg_client-1","text":"Keep going"}}),
        Ok(json!({"turnID":"msg_client-1"})),
    )]);
    let value = runtime.run("turn/steer", json!({"threadId":ID,"expectedTurnId":"msg_client-1","input":[{"type":"text","text":"Keep going"}]})).await.unwrap();
    assert_eq!(value, json!({"turnId":"msg_client-1"}));

    let stale = Fault::invalid("Turn is not active");
    let runtime = Script::new(vec![(
        "session.turn.interrupt",
        Scope::Session(ID.into()),
        json!({"params":{"sessionID":ID},"payload":{"directory":CWD,"turnID":"msg_stale"}}),
        Err(stale.clone()),
    )]);
    assert_eq!(
        runtime
            .run(
                "turn/interrupt",
                json!({"threadId":ID,"turnId":"msg_stale"})
            )
            .await,
        Err(stale)
    );
}

#[compio::test]
async fn model_discovery_reports_only_native_supported_reasoning_effort() {
    let runtime = Script::new(vec![
        catalog(
            "model.list",
            json!([
                {"id":"friendly-model","providerID":"example","name":"Example Model","enabled":true,"capabilities":{"input":["text","image"]},"variants":[{"id":"high","settings":{"reasoningEffort":"high"}}]},
                {"id":"no-effort-metadata","providerID":"example","name":"No Effort Metadata","enabled":true,"capabilities":{"input":["text"]},"variants":[]}
            ]),
        ),
        catalog("model.default", json!({"selection":info()["model"]})),
    ]);
    let value = runtime
        .run("model/list", json!({"modelProvider":"example"}))
        .await
        .unwrap();
    assert_eq!(value["data"].as_array().unwrap().len(), 1);
    assert_eq!(value["data"][0]["model"], "friendly-model");
    assert_eq!(value["data"][0]["defaultReasoningEffort"], "high");
    assert_eq!(
        value["data"][0]["inputModalities"],
        json!(["text", "image"])
    );
    assert_eq!(value["data"][0]["isDefault"], true);
}

#[compio::test]
async fn read_same_workspace_child_preserves_tree_identity() {
    let mut child = info();
    child["parentID"] = json!("ses_parent");
    child["title"] = json!("Inspect local files");
    child["agent"] = json!("reviewer");
    let mut root = info();
    root["id"] = json!("ses_parent");
    let runtime = Script::new(vec![
        session("session.get", child),
        read_session("ses_parent", "session.get", root),
        ("session.active", Scope::Machine, json!({}), Ok(json!({}))),
        child_tasks(
            "ses_parent",
            json!([{"parentID":"ses_parent","sessionID":ID,"agent":"explore"}]),
        ),
    ]);
    let result = handle(
        &runtime,
        Path::new(CWD),
        "thread/read",
        &json!({"threadId":ID}),
    )
    .await
    .unwrap();
    assert_eq!(result["thread"]["id"], ID);
    assert_eq!(result["thread"]["parentThreadId"], "ses_parent");
    assert_eq!(result["thread"]["sessionId"], "ses_parent");
    assert_eq!(result["thread"]["agentNickname"], "Inspect local files");
    assert_eq!(result["thread"]["agentRole"], "explore");
    assert_eq!(result["thread"]["threadSource"], "subagent");
    assert_eq!(
        result["thread"]["source"],
        json!({"subAgent":{"thread_spawn":{
            "parent_thread_id":"ses_parent","depth":1,"agent_path":"/root/ses_example",
            "agent_nickname":"Inspect local files","agent_role":"explore"
        }}})
    );
    assert!(runtime.0.lock().unwrap().is_empty());
}

#[compio::test]
async fn lists_only_managed_children_and_descendants_in_created_order() {
    const NESTED: &str = "ses_Nested";
    let mut child = info();
    child["id"] = json!("ses_child");
    child["parentID"] = json!(ID);
    child["title"] = json!("First task");
    let mut nested = child.clone();
    nested["id"] = json!(NESTED);
    nested["parentID"] = json!("ses_child");
    nested["title"] = json!("Nested task");
    nested["time"]["created"] = json!(1700000001200.0);
    nested["time"]["updated"] = json!(1700000035000.0);
    let mut unmanaged = child.clone();
    unmanaged["id"] = json!("ses_unmanaged");
    let root_tasks = json!([{"parentID":ID,"sessionID":"ses_child","agent":"explore"},
        {"parentID":ID,"sessionID":"ses_outside","agent":"explore"}]);
    let root_sessions = json!([child, unmanaged]);
    let active = || ("session.active", Scope::Machine, json!({}), Ok(json!({})));
    for relation in ["parentThreadId", "ancestorThreadId"] {
        let tree = relation == "ancestorThreadId";
        let mut calls = vec![
            session("session.get", info()),
            child_sessions(ID, root_sessions.clone()),
            child_tasks(ID, root_tasks.clone()),
        ];
        if tree {
            calls.extend([
                child_sessions("ses_child", json!([nested])),
                child_tasks(
                    "ses_child",
                    json!([{"parentID":"ses_child","sessionID":NESTED,"agent":"build"}]),
                ),
                child_sessions("ses_unmanaged", json!([])),
                child_sessions(NESTED, json!([])),
            ]);
        }
        calls.push(active());
        let runtime = Script::new(calls.clone());
        let params = json!({
            (relation):ID,"sourceKinds":["subAgentThreadSpawn"],"sortKey":"created_at","useStateDbOnly":true
        });
        let outcome = handle(&runtime, Path::new(CWD), "thread/list", &params).await;
        assert!(outcome.is_ok(), "expected scoped lineage, got {outcome:?}");
        let value = outcome.unwrap();
        assert!(runtime.0.lock().unwrap().is_empty());
        let entries = value["data"].as_array().unwrap();
        assert_eq!(entries.len(), if tree { 2 } else { 1 });
        if tree {
            assert_eq!(entries[0]["id"], NESTED);
            assert_eq!(entries[0]["parentThreadId"], "ses_child");
            assert_eq!(entries[0]["source"]["subAgent"]["thread_spawn"]["depth"], 2);
            assert_eq!(
                entries[0]["source"]["subAgent"]["thread_spawn"]["agent_path"],
                "/root/ses_child/id_7365735f4e6573746564"
            );
        }
        let direct = entries.last().unwrap();
        assert_eq!(direct["id"], "ses_child");
        assert_eq!(direct["agentNickname"], "First task");
        assert_eq!(direct["agentRole"], "explore");
        assert_eq!(direct["sessionId"], ID);
        if tree {
            let mut first = params;
            first["limit"] = json!(1);
            let page = Script::new(calls.clone())
                .run("thread/list", first.clone())
                .await
                .unwrap();
            assert_eq!(page["data"][0]["id"], NESTED);
            assert!(page["nextCursor"].is_string());
            first["cursor"] = page["nextCursor"].clone();
            let next = Script::new(calls).run("thread/list", first).await.unwrap();
            assert_eq!(next["data"][0]["id"], "ses_child");
            assert_eq!(next["nextCursor"], Value::Null);
        }
    }
}

#[compio::test]
async fn ancestor_inventory_finds_managed_descendants_through_ordinary_sessions() {
    const ORDINARY: &str = "ses_ordinary";
    const LEAF: &str = "ses_leaf";
    let root = info();
    let mut ordinary = root.clone();
    ordinary["id"] = json!(ORDINARY);
    ordinary["parentID"] = json!(ID);
    let mut foreign = ordinary.clone();
    foreign["id"] = json!("ses_foreign");
    foreign["location"]["directory"] = json!("/outside");
    let mut leaf = ordinary.clone();
    leaf["id"] = json!(LEAF);
    leaf["parentID"] = json!(ORDINARY);
    let tasks = || {
        child_tasks(
            ORDINARY,
            json!([{"parentID":ORDINARY,"sessionID":LEAF,"agent":"explore"}]),
        )
    };
    let active = || ("session.active", Scope::Machine, json!({}), Ok(json!({})));
    let list = Script::new(vec![
        session("session.get", root.clone()),
        child_sessions(ID, json!([ordinary, foreign])),
        child_tasks(ID, json!([])),
        child_sessions(ORDINARY, json!([leaf])),
        tasks(),
        child_sessions(LEAF, json!([])),
        active(),
    ]);
    let result = handle(
        &list,
        Path::new(CWD),
        "thread/list",
        &json!({"ancestorThreadId":ID}),
    )
    .await
    .unwrap();
    assert_eq!(result["data"].as_array().unwrap().len(), 1);
    assert!(list.0.lock().unwrap().is_empty());

    let direct = Script::new(vec![
        read_session(LEAF, "session.get", leaf),
        read_session(ORDINARY, "session.get", ordinary),
        session("session.get", root),
        active(),
        tasks(),
    ])
    .run("thread/read", json!({"threadId":LEAF}))
    .await
    .unwrap();
    assert_eq!(direct["thread"], result["data"][0]);
    assert_eq!(direct["thread"]["parentThreadId"], ORDINARY);
    assert_eq!(
        direct["thread"]["source"]["subAgent"]["thread_spawn"]["agent_path"],
        "/root/ses_ordinary/ses_leaf"
    );
}

#[compio::test]
async fn ordinary_child_thread_is_not_classified_as_a_subagent() {
    let root = info();
    let mut child = root.clone();
    child["id"] = json!("ses_ordinary");
    child["parentID"] = json!(ID);
    let result = Script::new(vec![
        read_session("ses_ordinary", "session.get", child),
        session("session.get", root),
        ("session.active", Scope::Machine, json!({}), Ok(json!({}))),
        child_tasks(ID, json!([])),
    ])
    .run("thread/read", json!({"threadId":"ses_ordinary"}))
    .await
    .unwrap();
    assert_eq!(result["thread"]["source"], "appServer");
    assert_eq!(result["thread"]["threadSource"], Value::Null);
    assert_eq!(result["thread"]["parentThreadId"], Value::Null);
}

#[compio::test]
async fn descendant_queries_reject_conflicting_filters_and_an_outside_root() {
    let conflict = Script::new(Vec::new())
        .run(
            "thread/list",
            json!({"parentThreadId":ID,"ancestorThreadId":ID}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        conflict,
        Fault::invalid("parentThreadId and ancestorThreadId are mutually exclusive")
    );
    let mut outside = info();
    outside["location"]["directory"] = json!("/outside");
    let result = Script::new(vec![session("session.get", outside)])
        .run("thread/list", json!({"ancestorThreadId":ID}))
        .await;
    assert_eq!(
        result,
        Err(Fault::invalid("Thread does not belong to this workspace"))
    );

    let mut child = info();
    child["parentID"] = json!("ses_parent");
    let mut parent = info();
    parent["id"] = json!("ses_parent");
    parent["location"]["directory"] = json!("/outside");
    let result = Script::new(vec![
        session("session.get", child),
        read_session("ses_parent", "session.get", parent),
    ])
    .run("thread/read", json!({"threadId":ID}))
    .await;
    assert_eq!(
        result,
        Err(Fault::invalid("Thread does not belong to this workspace"))
    );
}

#[compio::test]
async fn history_recovery_loads_older_native_pages_before_projecting_turns() {
    let runtime = Script::new(vec![
        (
            "session.snapshot",
            Scope::Session(ID.into()),
            json!({"params":{"sessionID":ID},"query":{}}),
            Ok(
                json!({"session":info(),"messages":[{"type":"user","id":"msg_new","text":"Newest","time":{"created":2050}}],"sourceEpoch":"offline","watermark":{"type":"log.synced","aggregateID":ID,"seq":12},"before":"older-page"}),
            ),
        ),
        (
            "session.snapshot",
            Scope::Session(ID.into()),
            json!({"params":{"sessionID":ID},"query":{"before":"older-page","limit":100}}),
            Ok(
                json!({"session":info(),"messages":[{"type":"user","id":"msg_old","text":"Oldest","time":{"created":1000}}],"sourceEpoch":"offline","watermark":{"type":"log.synced","aggregateID":ID,"seq":13}}),
            ),
        ),
        ("session.active", Scope::Machine, json!({}), Ok(json!({}))),
    ]);
    let value = runtime
        .run("thread/read", json!({"threadId":ID,"includeTurns":true}))
        .await
        .unwrap();
    assert_eq!(value["thread"]["preview"], "Oldest");
    assert_eq!(value["thread"]["turns"][0]["id"], "msg_old");
    assert_eq!(value["thread"]["turns"][1]["id"], "msg_new");
}
