include!("tool_fixture.rs");
use see::sync as watch;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use ycoding_core::{
    platform::{
        computer::Future,
        interaction::{Authority, Driver, Error, Operation, Options},
    },
    tools::{builtin::interaction::Interaction, registry::Tool},
};
use ycoding_schema::{parse_json, stringify_json};
struct Chrome(AtomicU64);
const TARGET: &str = "10000000-0000-4000-8000-000000000001";
const LEASE: &str = "10000000-0000-4000-8000-000000000002";
impl Driver for Chrome {
    fn platform(&self) -> &'static str {
        "chrome"
    }
    fn call(
        &self,
        op: Operation,
        _: Value,
        _: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            Ok(match op {
                Operation::Inventory => {
                    json!([{"kind":"chrome-tab","id":TARGET,"label":"Fixture","origin":"https://example.test","pathname":"/"}])
                }
                Operation::Attach => json!({"id":LEASE}),
                Operation::Observe => {
                    json!({"revision":self.0.fetch_add(1,Ordering::SeqCst)+1,"pathname":"/","elements":[]})
                }
                Operation::Perform => json!({"outcome":"applied"}),
                Operation::Run => json!({"outcome":"completed","value":42,"logs":[]}),
                Operation::Resume => json!(true),
                _ => Value::Null,
            })
        })
    }
}
#[test]
fn interaction_advertises_only_background_macos_and_extension_chrome_control() {
    let fixture = ToolFixture::new();
    let interaction = Interaction {
        authority: Authority::new(Options::default()),
        paths: fixture.paths(),
        policy: fixture.policy.clone(),
    };
    let definition = interaction.definition("interaction");
    let description = definition.description.as_str().unwrap();
    fixture.cleanup();

    assert!(!description.contains("`computer`"));
    assert!(description.contains("background"));
    assert!(description.contains("Chrome extension"));
    assert!(description.contains("Request confirmation for an exact irreversible action"));
    assert!(description.contains("bundleID"));
    assert!(description.contains("targetID"));
    assert!(description.contains("switch away from the app"));
    assert!(!description.contains("bringing it forward"));
    assert!(!description.contains("native approval"));
    assert!(!description.contains("the user approves"));
    let schema = stringify_json(&definition.input_schema);
    assert!(schema.contains("Interaction.Request"));
    assert!(schema.contains("macos"));
    assert!(!schema.contains("\"isolated\""));
}

const APP: &str = "local.synthetic.Example";
const SECOND: &str = "10000000-0000-4000-8000-000000000008";

struct Mac(std::sync::Mutex<Vec<Value>>, std::sync::Mutex<Vec<Value>>);

impl Driver for Mac {
    fn platform(&self) -> &'static str {
        "macos"
    }
    fn call(
        &self,
        op: Operation,
        input: Value,
        _: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        Box::pin(async move {
            Ok(match op {
                Operation::Inventory => json!(self.0.lock().unwrap().clone()),
                Operation::Attach => {
                    assert_eq!(input["target"]["id"], TARGET);
                    json!({"id":LEASE})
                }
                Operation::Observe => {
                    json!({"revision":1,"elements":[{"id":BUTTON,"role":"AXButton","label":"Increment","editable":false,"actions":["click"]}]})
                }
                Operation::Perform => {
                    self.1.lock().unwrap().push(input);
                    json!({"outcome":"applied"})
                }
                Operation::Detach => Value::Null,
                _ => panic!("unexpected Mac operation: {}", op.as_str()),
            })
        })
    }
}

#[compio::test]
async fn named_mac_windows_and_exact_actions_need_no_user_decision_in_any_mode() {
    for mode in ["manual", "approve_for_me", "auto"] {
        let fixture = ToolFixture::new();
        fixture
            .authority
            .session_with("ses_tool", None, [mode; 3], false, None);
        let authority = Authority::new(Options::default());
        let driver = Arc::new(Mac(Default::default(), Default::default()));
        let native = authority.register("macos", driver.clone()).unwrap();
        let tool = Interaction {
            authority: authority.clone(),
            paths: fixture.paths(),
            policy: fixture.policy.clone(),
        };
        let invoke = |input: Value| {
            let context = fixture.context();
            let tool = &tool;
            async move {
                let output = tool
                    .settle(parse_json(&input.to_string()).unwrap(), context)
                    .await?;
                Ok::<Value, ycoding_core::tools::registry::Failure>(
                    serde_json::from_str(&stringify_json(&output.structured)).unwrap(),
                )
            }
        };
        let request =
            json!({"operation":"request","selection":{"platform":"macos","bundleID":APP}});
        let empty = invoke(request.clone()).await;
        assert!(
            empty.is_ok(),
            "{mode}: bundle-scoped Interaction request rejected"
        );
        assert_eq!(empty.unwrap(), json!({"type":"windows","windows":[]}));
        let window = |id: &str, number: u32| json!({"id":id,"kind":"macos-window","bundleID":APP,"label":format!("Example · Window {number}")});
        *driver.0.lock().unwrap() = vec![
            window(SECOND, 47),
            window(TARGET, 72),
            json!({"id":BUTTON,"kind":"macos-window","bundleID":"local.unrelated.App","label":"Unrelated"}),
        ];
        let many = invoke(request.clone()).await.unwrap();
        assert_eq!(many["type"], "windows");
        assert_eq!(many["windows"].as_array().unwrap().len(), 2);
        assert!(!many.to_string().contains("Unrelated"));
        assert!(
            many["windows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["targetID"] == TARGET && w["label"] == "Example · Window 72")
        );
        assert!(native.pending().is_empty());
        let mut exact = request.clone();
        exact["selection"]["targetID"] = json!(BUTTON);
        assert!(invoke(exact.clone()).await.is_err());
        assert!(native.pending().is_empty());
        exact["selection"]["targetID"] = json!(TARGET);
        let pending = invoke(exact.clone()).await.unwrap();
        let generation = &pending["status"]["generation"];
        assert_eq!(pending["status"]["state"], "pending");
        let candidate = native.pending()[0].clone();
        assert_eq!(candidate["targetID"], TARGET);
        assert_eq!(candidate["routineAllowed"], true);
        let targets = native
            .inventory(candidate["candidateID"].as_str().unwrap())
            .await;
        assert_eq!(targets, vec![window(TARGET, 72)]);
        assert!(!native.approve(json!({"candidateID":candidate["candidateID"],"sessionID":"ses_tool","targetID":SECOND,"authorization":"fixture"})).await);
        assert!(native.approve(json!({"candidateID":candidate["candidateID"],"sessionID":"ses_tool","targetID":TARGET,"authorization":"fixture"})).await);
        assert_eq!(
            invoke(exact.clone()).await.unwrap()["status"]["generation"],
            *generation
        );
        exact["selection"]["targetID"] = json!(SECOND);
        assert!(invoke(exact).await.is_err());
        invoke(json!({"operation":"observe","generation":generation}))
            .await
            .unwrap();
        let action =
            json!({"platform":"macos","type":"click","elementID":BUTTON,"destructive":true});
        let mut perform =
            json!({"operation":"perform","generation":generation,"revision":1,"action":action});
        assert_eq!(
            invoke(perform.clone()).await.unwrap()["result"]["reason"],
            "confirmation_required"
        );
        let confirmed = invoke(
            json!({"operation":"confirm","generation":generation,"revision":1,"action":action}),
        )
        .await
        .unwrap();
        assert_eq!(confirmed, json!({"type":"confirmed"}));
        assert!(native.pending().is_empty());
        perform["action"]["type"] = json!("press");
        assert_eq!(
            invoke(perform.clone()).await.unwrap()["result"]["reason"],
            "confirmation_required"
        );
        perform["action"] = action;
        assert_eq!(
            invoke(perform.clone()).await.unwrap()["result"]["outcome"],
            "applied"
        );
        assert_eq!(invoke(perform).await.unwrap()["result"]["reason"], "stale");
        assert_eq!(driver.1.lock().unwrap().len(), 1);
        assert_eq!(driver.1.lock().unwrap()[0]["permission"], "session");
        assert!(fixture.policy.permissions.list().is_empty());
        assert!(authority.stop("ses_tool", generation.as_str().unwrap()));
        authority.shutdown().await.unwrap();
        fixture.cleanup();
    }
}

#[compio::test]
async fn mac_requests_reject_unscoped_inputs_and_denies_before_inventory() {
    use ycoding_core::platform::interaction::boundary::decode_input;
    for selection in [
        json!({"platform":"macos"}),
        json!({"platform":"macos","bundleID":"*"}),
        json!({"platform":"macos","bundleID":APP,"targetID":"not-an-id"}),
        json!({"platform":"macos","bundleID":APP,"routineAllowed":true}),
        json!({"platform":"chrome","bundleID":APP}),
    ] {
        assert!(
            decode_input(&json!({"operation":"request","selection":selection})).is_err(),
            "{selection}"
        );
    }
    for (action, resource) in [
        ("interaction", "macos"),
        ("interaction", APP),
        ("computer", APP),
    ] {
        let fixture = ToolFixture::new();
        fixture.deny(action, resource);
        let authority = Authority::new(Options::default());
        let native = authority
            .register(
                "macos",
                Arc::new(Mac(Default::default(), Default::default())),
            )
            .unwrap();
        let tool = Interaction {
            authority: authority.clone(),
            paths: fixture.paths(),
            policy: fixture.policy.clone(),
        };
        let request =
            json!({"operation":"request","selection":{"platform":"macos","bundleID":APP}});
        assert!(
            tool.settle(parse_json(&request.to_string()).unwrap(), fixture.context())
                .await
                .is_err()
        );
        assert!(native.pending().is_empty());
        authority.shutdown().await.unwrap();
        fixture.cleanup();
    }
}

#[test]
fn interaction_rejects_unpaired_browser_selection_before_dispatch() {
    use ycoding_core::platform::interaction::boundary::decode_input;
    let request = |mode: &str| json!({"operation":"request","selection":{"platform":"chrome","mode":mode,"url":"https://example.test/"}});
    assert!(decode_input(&request("owned")).is_ok());
    assert!(decode_input(&request("isolated")).is_err());
}

#[compio::test]
async fn tool_consent_permissions_pauses_and_fences_match_the_public_contract() {
    let fixture = ToolFixture::new();
    let authority = Authority::new(Options::default());
    let native = authority
        .register("chrome", Arc::new(Chrome(AtomicU64::new(0))))
        .unwrap();
    let registry = fixture.registry();
    let _registration = registry
        .register(
            vec![(
                "interaction".into(),
                Arc::new(Interaction {
                    authority: authority.clone(),
                    paths: fixture.paths(),
                    policy: fixture.policy.clone(),
                }) as Arc<dyn Tool>,
            )],
            ycoding_core::tools::registry::Options::direct(),
        )
        .unwrap();
    let tools = registry.materialize(&[]);
    let requested = tools
        .invoke(
            "interaction",
            parse_json(r#"{"operation":"request","selection":{"platform":"chrome"}}"#).unwrap(),
            fixture.context(),
        )
        .await
        .unwrap();
    let value = stringify_json(&requested.output.unwrap().structured);
    assert!(value.contains("pending"));
    let status = authority.status("ses_tool");
    let generation = status["generation"].as_str().unwrap();
    let candidate = native.pending()[0].clone();
    assert_eq!(candidate["routineAllowed"], true);
    native
        .inventory(candidate["candidateID"].as_str().unwrap())
        .await;
    assert!(native.approve(json!({"candidateID":candidate["candidateID"],"sessionID":"ses_tool","targetID":TARGET,"authorization":"fixture-native-consent"})).await);
    let observe = json!({"operation":"observe","generation":generation});
    let observed = tools
        .invoke(
            "interaction",
            parse_json(&observe.to_string()).unwrap(),
            fixture.context(),
        )
        .await
        .unwrap();
    assert!(stringify_json(&observed.output.unwrap().structured).contains("\"revision\":1"));
    assert!(native.pause(LEASE, "foreground_required"));
    let paused = tools
        .invoke(
            "interaction",
            parse_json(&observe.to_string()).unwrap(),
            fixture.context(),
        )
        .await
        .unwrap();
    assert!(stringify_json(&paused.output.unwrap().structured).contains("foreground_required"));
    assert!(native.resume(LEASE));
    fixture.deny("browser_script", "*");
    let script = json!({"operation":"run","generation":generation,"revision":1,"script":{"mode":"script","source":"return 42"}});
    let denied = tools
        .invoke(
            "interaction",
            parse_json(&script.to_string()).unwrap(),
            fixture.context(),
        )
        .await
        .unwrap();
    assert!(denied.output.is_none());
    authority.stop("ses_tool", generation);
    let stopped = tools
        .invoke(
            "interaction",
            parse_json(&observe.to_string()).unwrap(),
            fixture.context(),
        )
        .await
        .unwrap();
    assert!(stopped.output.is_none());
    authority.shutdown().await.unwrap();
    fixture.cleanup();
}
#[compio::test]
async fn chrome_routine_requests_do_not_create_an_offer_when_permission_or_policy_denies() {
    use ycoding_schema::guardrail::RuleDecision;
    let configured = ToolFixture::new();
    configured.deny("interaction", "*");
    let inherited = ToolFixture::new();
    inherited.authority.session(
        "ses_tool",
        None,
        2,
        false,
        Some(vec![ycoding_schema::permission::Rule {
            action: "interaction".into(),
            resource: "*".into(),
            effect: ycoding_schema::permission::Effect("deny".into()),
        }]),
    );
    for fixture in [
        configured,
        inherited,
        ToolFixture::new().with_guardrail_rule(RuleDecision::Deny, "browser_owned_open"),
    ] {
        let authority = Authority::new(Options::default());
        let native = authority
            .register("chrome", Arc::new(Chrome(AtomicU64::new(0))))
            .unwrap();
        let tool = Interaction {
            authority: authority.clone(),
            paths: fixture.paths(),
            policy: fixture.policy.clone(),
        };
        let input = parse_json(r#"{"operation":"request","selection":{"platform":"chrome","mode":"owned","url":"https://example.test/"}}"#).unwrap();
        assert!(tool.settle(input, fixture.context()).await.is_err());
        assert!(native.pending().is_empty());
        authority.shutdown().await.unwrap();
        fixture.cleanup();
    }
}
#[compio::test]
async fn tool_rejects_unknown_operations_and_never_exposes_preview_pixels() {
    let fixture = ToolFixture::new();
    let authority = Authority::new(Options::default());
    let tool = Interaction {
        authority: authority.clone(),
        paths: fixture.paths(),
        policy: fixture.policy.clone(),
    };
    let definition = tool.definition("interaction");
    assert!(stringify_json(&definition.input_schema).contains("\"run\""));
    assert!(!stringify_json(&definition.input_schema).contains("\"preview\""));
    assert!(
        tool.settle(
            parse_json(r#"{"operation":"preview"}"#).unwrap(),
            fixture.context()
        )
        .await
        .is_err()
    );
    authority.shutdown().await.unwrap();
    fixture.cleanup();
}

#[test]
fn live_control_inputs_are_typed_and_the_agent_cannot_choose_a_control_mode() {
    use ycoding_core::platform::interaction::boundary::decode_input;
    let generation = "10000000-0000-4000-8000-000000000009";
    let action = json!({"platform":"macos","type":"press","elementID":TARGET});
    assert!(decode_input(&json!({"operation":"perform","generation":generation,"revision":1,"intent":2,"expect":{"elementID":TARGET,"value":"8"},"action":action})).is_ok());
    assert!(decode_input(&json!({"operation":"perform","generation":generation,"revision":1,"expect":{},"action":action})).is_err());
    assert!(decode_input(&json!({"operation":"perform","generation":generation,"revision":1,"expect":{"text":"x"},"action":action})).is_err());
    assert!(decode_input(&json!({"operation":"highlight","generation":generation,"revision":1,"overlay":{"kind":"spotlight","elementID":TARGET,"label":"Parallel jobs"}})).is_ok());
    assert!(decode_input(&json!({"operation":"highlight","generation":generation,"revision":1,"overlay":{"kind":"click","elementID":TARGET}})).is_err());
    let overlay = |overlay: serde_json::Value| {
        decode_input(
            &json!({"operation":"highlight","generation":generation,"revision":1,"overlay":overlay}),
        )
    };
    assert!(overlay(json!({"kind":"freehand","points":[{"x":0.1,"y":0.2},{"x":0.9,"y":0.8}],"id":"ring-1","expiresMs":4000})).is_ok());
    assert!(overlay(json!({"kind":"circle","elementID":TARGET})).is_ok());
    assert!(
        overlay(json!({"kind":"underline","elementID":TARGET,"label":"Set the limit"})).is_ok()
    );
    assert!(overlay(json!({"kind":"clear","id":"ring-1"})).is_ok());
    assert!(
        overlay(json!({"kind":"freehand","points":[{"x":0.1,"y":0.2},{"x":0.9,"y":0.8,"z":0}]}))
            .is_err()
    );
    assert!(
        overlay(json!({"kind":"freehand","points":[{"x":0.1,"y":0.2},{"x":1.1,"y":0.8}]})).is_err()
    );
    assert!(
        overlay(json!({"kind":"freehand","points":vec![json!({"x":0.5,"y":0.5}); 257]})).is_err()
    );
    assert!(overlay(json!({"kind":"freehand","points":[{"x":0.1,"y":0.2},{"x":0.9,"y":0.8}],"expiresMs":30001})).is_err());
    assert!(
        overlay(
            json!({"kind":"freehand","points":[{"x":0.1,"y":0.2},{"x":0.9,"y":0.8}],"id":"a b"})
        )
        .is_err()
    );
    for control in ["attended", "show_me", "background"] {
        assert!(
            decode_input(
                &json!({"operation":"request","selection":{"platform":"macos","control":control}})
            )
            .is_err()
        );
    }
}

#[compio::test]
async fn a_tool_proposal_with_an_obsolete_intent_is_refused_before_dispatch() {
    let fixture = ToolFixture::new();
    let authority = Authority::new(Options::default());
    let native = authority
        .register("chrome", Arc::new(Chrome(AtomicU64::new(0))))
        .unwrap();
    let registry = fixture.registry();
    let _registration = registry
        .register(
            vec![(
                "interaction".into(),
                Arc::new(Interaction {
                    authority: authority.clone(),
                    paths: fixture.paths(),
                    policy: fixture.policy.clone(),
                }) as Arc<dyn Tool>,
            )],
            ycoding_core::tools::registry::Options::direct(),
        )
        .unwrap();
    let tools = registry.materialize(&[]);
    let invoke = |input: Value| {
        let tools = &tools;
        let context = fixture.context();
        async move {
            let result = tools
                .invoke(
                    "interaction",
                    parse_json(&input.to_string()).unwrap(),
                    context,
                )
                .await
                .unwrap();
            stringify_json(&result.output.unwrap().structured)
        }
    };
    invoke(json!({"operation":"request","selection":{"platform":"chrome"}})).await;
    let generation = authority.status("ses_tool")["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    let candidate = native.pending()[0].clone();
    native
        .inventory(candidate["candidateID"].as_str().unwrap())
        .await;
    assert!(native.approve(json!({"candidateID":candidate["candidateID"],"sessionID":"ses_tool","targetID":TARGET,"authorization":"fixture-native-consent"})).await);
    let observed = invoke(json!({"operation":"observe","generation":generation})).await;
    assert!(observed.contains("\"intent\":1"), "{observed}");
    let action = json!({"platform":"chrome","type":"scroll","deltaY":100});
    let stale = invoke(json!({"operation":"perform","generation":generation,"revision":1,"intent":2,"action":action})).await;
    assert!(stale.contains("\"reason\":\"stale\""), "{stale}");
    let applied = invoke(json!({"operation":"perform","generation":generation,"revision":1,"intent":1,"action":action})).await;
    assert!(applied.contains("\"outcome\":\"applied\""), "{applied}");
    authority.shutdown().await.unwrap();
    fixture.cleanup();
}

const BUTTON: &str = "10000000-0000-4000-8000-000000000007";
struct Recorder(AtomicU64, std::sync::Mutex<Vec<Value>>);
impl Driver for Recorder {
    fn platform(&self) -> &'static str {
        "chrome"
    }
    fn call(
        &self,
        op: Operation,
        input: Value,
        _: watch::Receiver<bool>,
    ) -> Future<'_, Result<Value, Error>> {
        if op == Operation::Perform {
            self.1.lock().unwrap().push(input);
        }
        Box::pin(async move {
            Ok(match op {
                Operation::Inventory => {
                    json!([{"kind":"chrome-tab","id":TARGET,"label":"Fixture","origin":"https://example.test","pathname":"/"}])
                }
                Operation::Attach => json!({"id":LEASE}),
                Operation::Observe => {
                    json!({"revision":self.0.fetch_add(1,Ordering::SeqCst)+1,"pathname":"/","elements":[{"id":BUTTON,"role":"button","label":"Delete","editable":false}]})
                }
                Operation::Perform => json!({"outcome":"applied"}),
                _ => Value::Null,
            })
        })
    }
}

#[compio::test]
async fn chrome_irreversible_actions_follow_the_session_permission_and_denies_win() {
    for denied in [false, true] {
        let fixture = ToolFixture::new();
        if denied {
            fixture.deny("browser_irreversible", "*");
        }
        let authority = Authority::new(Options::default());
        let driver = Arc::new(Recorder(AtomicU64::new(0), std::sync::Mutex::new(vec![])));
        let native = authority.register("chrome", driver.clone()).unwrap();
        let registry = fixture.registry();
        let _registration = registry
            .register(
                vec![(
                    "interaction".into(),
                    Arc::new(Interaction {
                        authority: authority.clone(),
                        paths: fixture.paths(),
                        policy: fixture.policy.clone(),
                    }) as Arc<dyn Tool>,
                )],
                ycoding_core::tools::registry::Options::direct(),
            )
            .unwrap();
        let tools = registry.materialize(&[]);
        let invoke = |input: Value| {
            let tools = &tools;
            let context = fixture.context();
            async move {
                tools
                    .invoke(
                        "interaction",
                        parse_json(&input.to_string()).unwrap(),
                        context,
                    )
                    .await
                    .unwrap()
                    .output
                    .map(|output| stringify_json(&output.structured))
            }
        };
        invoke(json!({"operation":"request","selection":{"platform":"chrome"}})).await;
        let generation = authority.status("ses_tool")["generation"]
            .as_str()
            .unwrap()
            .to_owned();
        let candidate = native.pending()[0].clone();
        native
            .inventory(candidate["candidateID"].as_str().unwrap())
            .await;
        assert!(native.approve(json!({"candidateID":candidate["candidateID"],"sessionID":"ses_tool","targetID":TARGET,"authorization":"fixture-native-consent"})).await);
        invoke(json!({"operation":"observe","generation":generation})).await;
        let action =
            json!({"platform":"chrome","type":"click","elementID":BUTTON,"destructive":true});
        let perform =
            json!({"operation":"perform","generation":generation,"revision":1,"action":action});
        let first = invoke(perform.clone()).await.unwrap();
        assert!(first.contains("confirmation_required"), "{first}");
        let confirmed = invoke(
            json!({"operation":"confirm","generation":generation,"revision":1,"action":action}),
        )
        .await;
        assert!(native.pending().is_empty());
        let second = invoke(perform).await.unwrap();
        let performed = driver.1.lock().unwrap().clone();
        if denied {
            assert!(confirmed.is_none());
            assert!(second.contains("confirmation_required"), "{second}");
            assert!(performed.is_empty());
        } else {
            assert!(confirmed.unwrap().contains("\"type\":\"confirmed\""));
            assert!(second.contains("\"outcome\":\"applied\""), "{second}");
            assert_eq!(performed.len(), 1);
            assert_eq!(performed[0]["permission"], "session");
            assert!(performed[0].get("consent").is_none());
        }
        authority.shutdown().await.unwrap();
        fixture.cleanup();
    }
}

mod mac_background {
    use super::*;
    use std::sync::Mutex;
    use ycoding_core::{
        platform::interaction::{Capabilities, Control, Fence, Native, boundary::decode_input},
        tools::registry::Failure,
    };
    use ycoding_schema::guardrail::RuleDecision;

    const SESSION: &str = "ses_tool";

    fn request(bundle: &str) -> Value {
        json!({"operation":"request","selection":{"platform":"macos","bundleID":bundle,"launch":true}})
    }

    fn window(id: &str) -> Value {
        json!({"kind":"macos-window","bundleID":APP,"id":id,"label":"Example"})
    }

    fn stop(generation: &str) -> Value {
        json!({"operation":"stop","generation":generation})
    }

    struct Helper {
        windows: Value,
        launched: Result<Value, Error>,
        detached: Result<Value, Error>,
        pause_on_observe: Mutex<Option<Native>>,
        calls: Mutex<Vec<String>>,
    }

    impl Helper {
        fn new(windows: Value) -> Self {
            Self {
                windows,
                launched: Ok(json!([window(TARGET)])),
                detached: Ok(Value::Null),
                pause_on_observe: Mutex::default(),
                calls: Mutex::default(),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Driver for Helper {
        fn platform(&self) -> &'static str {
            "macos"
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities {
                attended: true,
                show_me: true,
                ..Capabilities::default()
            }
        }

        fn fence(&self, lease: &str, fence: Fence) {
            assert_eq!(lease, LEASE);
            if fence == Fence::Block {
                self.calls.lock().unwrap().push("block".into());
            }
        }

        fn call(
            &self,
            op: Operation,
            input: Value,
            _: watch::Receiver<bool>,
        ) -> Future<'_, Result<Value, Error>> {
            let purpose = if op == Operation::Inventory {
                input["purpose"].as_str().unwrap()
            } else {
                op.as_str()
            };
            self.calls.lock().unwrap().push(purpose.to_owned());
            let result = match op {
                Operation::Inventory => match purpose {
                    "windows" => {
                        assert_eq!(input["selection"]["platform"], "macos");
                        assert!(input["selection"]["bundleID"].is_string());
                        Ok(self.windows.clone())
                    }
                    "launch" => {
                        assert_eq!(input["selection"]["bundleID"], APP);
                        assert!(input["selection"].get("targetID").is_none());
                        self.launched.clone()
                    }
                    "attach" => Ok(self.windows.clone()),
                    _ => panic!("unexpected inventory: {input}"),
                },
                Operation::Attach => {
                    assert_eq!(input["target"], window(TARGET));
                    Ok(json!({"id":LEASE}))
                }
                Operation::Observe => {
                    assert_eq!(input, json!({"id":LEASE}));
                    let native = self
                        .pause_on_observe
                        .lock()
                        .unwrap()
                        .take()
                        .expect("unexpected observe");
                    assert!(native.pause(LEASE, "dialog"));
                    Err(Error("paused"))
                }
                Operation::Detach => {
                    assert_eq!(input["id"], LEASE);
                    self.detached.clone()
                }
                _ => panic!("unexpected native effect: {op:?}"),
            };
            Box::pin(async move { result })
        }
    }

    struct Case {
        fixture: ToolFixture,
        tool: Interaction,
        helper: Arc<Helper>,
        native: Native,
    }

    impl Case {
        fn new(fixture: ToolFixture, helper: Helper) -> Self {
            let authority = Authority::new(Options::default());
            let helper = Arc::new(helper);
            let native = authority.register("macos", helper.clone()).unwrap();
            let tool = Interaction {
                authority,
                paths: fixture.paths(),
                policy: fixture.policy.clone(),
            };
            Self {
                fixture,
                tool,
                helper,
                native,
            }
        }

        async fn invoke(&self, input: Value) -> Result<Value, Failure> {
            let output = self
                .tool
                .settle(
                    parse_json(&input.to_string()).unwrap(),
                    self.fixture.context(),
                )
                .await?;
            Ok(serde_json::from_str(&stringify_json(&output.structured)).unwrap())
        }

        async fn attach(&self, control: Control) -> String {
            let status = if control == Control::Background {
                self.invoke(
                    json!({"operation":"request","selection":{"platform":"macos","bundleID":APP}}),
                )
                .await
                .unwrap()["status"]
                    .clone()
            } else {
                self.tool
                    .authority
                    .request_control(SESSION, json!({"platform":"macos"}), control)
                    .unwrap()
            };
            assert_eq!(status["state"], "pending");
            let offer = self.native.pending().pop().unwrap();
            let id = offer["candidateID"].as_str().unwrap();
            assert_eq!(self.native.inventory(id).await, [window(TARGET)]);
            assert!(self.native.approve(json!({"candidateID":id,"sessionID":SESSION,"targetID":TARGET,"authorization":"fixture"})).await);
            assert_eq!(self.tool.authority.status(SESSION)["state"], "active");
            self.helper.calls.lock().unwrap().clear();
            status["generation"].as_str().unwrap().to_owned()
        }

        async fn finish(self) {
            self.tool.authority.shutdown().await.unwrap();
            self.fixture.cleanup();
        }
    }

    #[test]
    fn launch_and_stop_have_narrow_disjoint_inputs() {
        for input in [
            request("*"),
            request("local..Example"),
            json!({"operation":"request","selection":{"platform":"macos","launch":true}}),
            json!({"operation":"request","selection":{"platform":"macos","bundleID":APP,"targetID":TARGET,"launch":true}}),
            json!({"operation":"request","selection":{"platform":"macos","bundleID":APP,"launch":false}}),
            json!({"operation":"request","selection":{"platform":"macos","bundleID":APP,"launch":"true"}}),
            json!({"operation":"request","selection":{"platform":"chrome","mode":"tab","launch":true}}),
            json!({"operation":"request","selection":{"platform":"chrome","mode":"owned","url":"https://example.test/","launch":true}}),
            json!({"operation":"stop"}),
            stop("invalid"),
            json!({"operation":"stop","generation":TARGET,"revision":1}),
            json!({"operation":"stop","generation":TARGET,"sessionID":"ses_other"}),
        ] {
            assert!(decode_input(&input).is_err(), "{input}");
        }
        assert!(decode_input(&request(APP)).is_ok());
        assert!(decode_input(&stop(TARGET)).is_ok());
    }

    #[compio::test]
    async fn empty_discovery_launches_only_once_on_explicit_request_and_pins_the_offer() {
        let case = Case::new(ToolFixture::new(), Helper::new(json!([])));
        let mut discovery = request(APP);
        discovery["selection"]
            .as_object_mut()
            .unwrap()
            .remove("launch");
        assert_eq!(
            case.invoke(discovery.clone()).await.unwrap(),
            json!({"type":"windows","windows":[]})
        );
        discovery["selection"]["targetID"] = json!(TARGET);
        assert!(case.invoke(discovery).await.is_err());
        assert_eq!(case.helper.calls(), ["windows", "windows"]);
        assert!(case.native.pending().is_empty());
        let result = case.invoke(request(APP)).await.unwrap();
        assert_eq!(
            case.helper.calls(),
            ["windows", "windows", "windows", "launch"]
        );
        assert_eq!(result["type"], "status");
        assert_eq!(result["status"]["state"], "pending");
        assert_eq!(case.tool.authority.status(SESSION), result["status"]);
        let offers = case.native.pending();
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0]["bundleID"], APP);
        assert_eq!(offers[0]["targetID"], TARGET);
        assert_eq!(offers[0]["routineAllowed"], true);
        let _ = case.invoke(request(APP)).await;
        assert_eq!(case.native.pending(), offers);
        assert_eq!(
            case.helper
                .calls()
                .iter()
                .filter(|p| *p == "launch")
                .count(),
            1
        );
        case.finish().await;
    }

    #[compio::test]
    async fn existing_windows_are_reused_without_launching() {
        for many in [false, true] {
            let mut windows = vec![window(TARGET)];
            if many {
                windows.push(window(SECOND));
            }
            let case = Case::new(ToolFixture::new(), Helper::new(json!(windows)));
            let result = case.invoke(request(APP)).await.unwrap();
            assert_eq!(case.helper.calls(), ["windows"]);
            if many {
                assert_eq!(
                    result,
                    json!({"type":"windows","windows":[{"targetID":TARGET,"label":"Example"},{"targetID":SECOND,"label":"Example"}]})
                );
                assert!(case.native.pending().is_empty());
            } else {
                assert_eq!(result["status"]["state"], "pending");
                assert_eq!(case.native.pending()[0]["targetID"], TARGET);
            }
            case.finish().await;
        }
    }

    #[compio::test]
    async fn launch_returns_only_eligible_windows_and_never_replays_uncertain_dispatch() {
        let mut unrelated = window(BUTTON);
        unrelated["bundleID"] = json!("local.unrelated.App");
        for (launched, expected) in [
            (Ok(json!([])), Some(json!([]))),
            (
                Ok(json!([window(SECOND), unrelated, window(TARGET)])),
                Some(
                    json!([{"targetID":TARGET,"label":"Example"},{"targetID":SECOND,"label":"Example"}]),
                ),
            ),
            (Ok(json!([window(TARGET), window(TARGET)])), None),
            (Err(Error("uncertain")), None),
        ] {
            let uncertain = launched == Err(Error("uncertain"));
            let case = Case::new(
                ToolFixture::new(),
                Helper {
                    launched,
                    ..Helper::new(json!([]))
                },
            );
            let result = case.invoke(request(APP)).await;
            assert_eq!(case.helper.calls(), ["windows", "launch"]);
            if let Some(windows) = expected {
                assert_eq!(result.unwrap(), json!({"type":"windows","windows":windows}));
            } else if uncertain {
                assert_eq!(
                    result.unwrap_err(),
                    Failure::message("Mac app launch outcome unknown; do not retry")
                );
            } else {
                assert!(result.is_err(), "{result:?}");
            }
            assert!(case.native.pending().is_empty());
            case.finish().await;
        }
    }

    #[compio::test]
    async fn protected_bundles_never_launch_or_acquire_a_window() {
        let case = Case::new(ToolFixture::new(), Helper::new(json!([])));
        for bundle in [
            "com.apple.SystemPreferences",
            "COM.GOOGLE.CHROME.beta",
            "com.apple.Terminal",
            "app.ycoding.interaction",
            "com.1password.1password",
        ] {
            let result = case.invoke(request(bundle)).await;
            if let Ok(value) = result {
                assert_eq!(value, json!({"type":"windows","windows":[]}), "{bundle}");
            }
            assert!(case.native.pending().is_empty(), "{bundle}");
            assert!(case.helper.calls().iter().all(|p| p == "windows"));
        }
        case.finish().await;
    }

    #[compio::test]
    async fn bundle_and_launch_permissions_and_computer_guardrails_precede_launch() {
        let launch = format!("macos.bundle_id/{APP}/launch");
        for (action, resource) in [
            ("interaction", "macos"),
            ("interaction", APP),
            ("computer", APP),
            ("computer", launch.as_str()),
        ] {
            let fixture = ToolFixture::new();
            fixture.deny(action, resource);
            let case = Case::new(fixture, Helper::new(json!([])));
            let result = case.invoke(request(APP)).await;
            assert_eq!(
                result.unwrap_err(),
                Failure::message(format!("Permission denied: {action}")),
                "{resource}"
            );
            let calls = case.helper.calls();
            assert!(
                calls.is_empty() || (resource == launch && calls == ["windows"]),
                "{resource}: {calls:?}"
            );
            assert!(case.native.pending().is_empty());
            case.finish().await;
        }
        let fixture = ToolFixture::new().with_guardrail_rule(RuleDecision::Deny, "computer");
        let case = Case::new(fixture, Helper::new(json!([])));
        let error = case.invoke(request(APP)).await.unwrap_err();
        assert!(
            matches!(&error, Failure::Tool { message, .. } if message.starts_with("Session guardrail rejected: Blocked")),
            "{error:?}"
        );
        assert!(case.helper.calls().iter().all(|p| p == "windows"));
        assert!(case.native.pending().is_empty());
        case.finish().await;
    }

    #[compio::test]
    async fn observe_returns_the_dialog_pause_that_interrupted_it_without_redispatch() {
        let case = Case::new(ToolFixture::new(), Helper::new(json!([window(TARGET)])));
        let generation = case.attach(Control::Background).await;
        let observe = json!({"operation":"observe","generation":generation});
        let paused = json!({
            "state":"paused", "platform":"macos", "generation":generation,
            "label":"Selected macOS window", "reason":"dialog"
        });
        let expected = json!({"type":"status","status":paused});
        *case.helper.pause_on_observe.lock().unwrap() = Some(case.native.clone());
        let initiating = case.invoke(observe.clone()).await;
        assert_eq!(case.helper.calls(), ["observe"]);
        assert_eq!(case.tool.authority.status(SESSION), paused);
        let repeated = case.invoke(observe).await;
        let stale = case
            .invoke(json!({"operation":"observe","generation":SECOND}))
            .await;
        assert_eq!(case.helper.calls(), ["observe"]);
        assert_eq!(case.tool.authority.status(SESSION), paused);
        assert!(case.native.pending().is_empty());
        case.finish().await;
        assert!(stale.is_err());
        assert_eq!(repeated, Ok(expected.clone()));
        assert_eq!(initiating, Ok(expected));
    }

    #[compio::test]
    async fn stop_fences_the_exact_active_or_paused_grant_and_detaches_only_once() {
        for paused in [false, true] {
            let case = Case::new(ToolFixture::new(), Helper::new(json!([window(TARGET)])));
            let generation = case.attach(Control::Background).await;
            if paused {
                assert!(case.native.pause(LEASE, "sensitive"));
            }
            let before = case.tool.authority.status(SESSION);
            assert_eq!(before["state"], if paused { "paused" } else { "active" });
            assert!(case.invoke(stop(SECOND)).await.is_err());
            assert_eq!(case.tool.authority.status(SESSION), before);
            assert!(case.helper.calls().is_empty());
            let result = case.invoke(stop(&generation)).await.unwrap();
            assert_eq!(result["type"], "status");
            assert_eq!(result["status"]["state"], "stopped");
            assert_eq!(result["status"]["generation"], generation);
            assert_eq!(result["status"]["reason"], "stopped");
            assert!(!case.native.resume(LEASE));
            case.tool.authority.drain().await.unwrap();
            let stopped = case.tool.authority.status(SESSION);
            assert_eq!(stopped["cleanup"], "complete");
            let _ = case.invoke(stop(&generation)).await;
            case.tool.authority.drain().await.unwrap();
            assert_eq!(case.helper.calls(), ["block", "detach"]);
            assert_eq!(case.tool.authority.status(SESSION), stopped);
            case.finish().await;
        }
    }

    #[compio::test]
    async fn tool_stop_cannot_revoke_chrome_or_user_control_modes() {
        for control in [Control::Attended, Control::ShowMe] {
            let case = Case::new(ToolFixture::new(), Helper::new(json!([window(TARGET)])));
            let generation = case.attach(control).await;
            let before = case.tool.authority.status(SESSION);
            assert!(case.invoke(stop(&generation)).await.is_err());
            assert_eq!(case.tool.authority.status(SESSION), before);
            assert!(case.helper.calls().is_empty());
            case.finish().await;
        }
        let case = Case::new(ToolFixture::new(), Helper::new(json!([])));
        let chrome = case
            .tool
            .authority
            .register("chrome", Arc::new(Chrome(AtomicU64::new(0))))
            .unwrap();
        let pending = case
            .invoke(json!({"operation":"request","selection":{"platform":"chrome"}}))
            .await
            .unwrap();
        let offer = chrome.pending().pop().unwrap();
        let id = offer["candidateID"].as_str().unwrap();
        assert_eq!(chrome.inventory(id).await.len(), 1);
        assert!(chrome.approve(json!({"candidateID":id,"sessionID":SESSION,"targetID":TARGET,"authorization":"fixture"})).await);
        let before = case.tool.authority.status(SESSION);
        assert_eq!(before["state"], "active");
        assert!(
            case.invoke(stop(pending["status"]["generation"].as_str().unwrap()))
                .await
                .is_err()
        );
        assert_eq!(case.tool.authority.status(SESSION), before);
        case.finish().await;
    }

    #[compio::test]
    async fn lost_and_disconnected_grants_preserve_detach_failure_or_success() {
        for reason in ["target_lost", "disconnected"] {
            for (detached, cleanup) in [
                (Ok(Value::Null), "complete"),
                (Err(Error("cleanup")), "failed"),
            ] {
                let case = Case::new(
                    ToolFixture::new(),
                    Helper {
                        detached,
                        ..Helper::new(json!([window(TARGET)]))
                    },
                );
                let generation = case.attach(Control::Background).await;
                if reason == "target_lost" {
                    assert!(case.native.stop(LEASE, "target_lost"));
                } else {
                    case.native.disconnect();
                }
                case.tool.authority.drain().await.unwrap();
                let result = case.invoke(json!({"operation":"status"})).await.unwrap();
                assert_eq!(result["status"]["state"], "stopped");
                assert_eq!(result["status"]["generation"], generation);
                assert_eq!(result["status"]["reason"], reason);
                assert_eq!(result["status"]["cleanup"], cleanup);
                assert_eq!(case.helper.calls(), ["detach"]);
                case.finish().await;
            }
        }
    }
}
