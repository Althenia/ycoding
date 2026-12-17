#[path = "live_control_support/mod.rs"]
mod support;

use serde_json::json;
use std::sync::Arc;
use support::*;
use ycoding_ai::route::{Endpoint, Executor, Route, Transport};
use ycoding_core::platform::interaction::{
    boundary::decode_input,
    planner::{
        Capabilities, Channel, Destination, Error, Frame, Input, Observation, Plan, Planner, Point,
        Settings, Step, Visual, destinations, superseded,
    },
};
use ycoding_schema::{JsonValue, stringify_json};

fn visual() -> Settings {
    Settings {
        visual: Visual::Planner,
        ..Settings::default()
    }
}

async fn plan(planner: &Planner, observation: &Observation, read_only: bool) -> Plan {
    planner
        .plan(
            Input {
                task: TASK,
                revision: 7,
                observation,
                recent: &[],
                frame: Some(&frame()),
                read_only,
            },
            std::future::pending(),
        )
        .await
        .unwrap()
}

fn expected_drag() -> serde_json::Value {
    json!({"platform": "macos", "type": "drag", "elementID": SLIDER, "positionPercent": 75})
}

fn acted(plan: &Plan) -> Option<&serde_json::Value> {
    match &plan.step {
        Step::Act { action, .. } => Some(action),
        _ => None,
    }
}

fn has_image(body: &JsonValue) -> bool {
    stringify_json(body).contains("image_url")
}

fn last_user_text(body: &JsonValue) -> String {
    let JsonValue::Object(body) = body else {
        panic!("body is an object")
    };
    let Some(JsonValue::Array(messages)) = body.get(&"messages".into()) else {
        panic!("messages")
    };
    stringify_json(messages.last().unwrap())
}

fn field<'a>(body: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    let JsonValue::Object(body) = body else {
        return None;
    };
    body.get(&key.into())
}

#[compio::test]
async fn the_same_task_reaches_the_same_validated_operation_through_tool_text_and_vision_routes() {
    let observation = observation();

    let tool_provider = Provider::with(vec![Reply::Frames(tool(proposal("drag", Some(2), None)))]);
    let tool_plan = plan(
        &planner(&tool_provider, TOOLS, Settings::default()),
        &observation,
        false,
    )
    .await;
    assert_eq!(tool_plan.channel, Channel::Tool);

    let text_provider = Provider::with(vec![Reply::Frames(text(
        &proposal("drag", Some(2), None).to_string(),
    ))]);
    let text_plan = plan(
        &planner(&text_provider, TEXT, visual()),
        &observation,
        false,
    )
    .await;
    assert_eq!(text_plan.channel, Channel::Proposal);

    let vision_provider = Provider::with(vec![Reply::Frames(text(
        &proposal(
            "drag",
            None,
            Some(json!({"x": 175, "y": 156, "frame": "frame-7"})),
        )
        .to_string(),
    ))]);
    let vision_plan = plan(
        &planner(&vision_provider, VISION, visual()),
        &observation,
        false,
    )
    .await;
    assert_eq!(vision_plan.channel, Channel::Proposal);

    for plan in [&tool_plan, &text_plan, &vision_plan] {
        assert_eq!(acted(plan), Some(&expected_drag()));
        assert_eq!(plan.revision, 7);
        assert!(plan.rejections.is_empty());
    }

    let tool_body = &tool_provider.bodies()[0];
    let text_body = &text_provider.bodies()[0];
    let vision_body = &vision_provider.bodies()[0];
    assert_eq!(tool_provider.bodies().len(), 1);
    assert_eq!(text_provider.bodies().len(), 1);
    assert_eq!(vision_provider.bodies().len(), 1);
    assert!(
        stringify_json(field(tool_body, "tools").unwrap())
            .contains("\"name\":\"live_control_step\"")
    );
    assert_eq!(
        field(tool_body, "tool_choice"),
        Some(&JsonValue::String("required".into()))
    );
    assert!(field(tool_body, "response_format").is_none());
    assert!(field(text_body, "tools").is_none());
    assert!(stringify_json(field(text_body, "response_format").unwrap()).contains("json_schema"));
    assert!(!has_image(tool_body), "visual sharing is off by default");
    assert!(
        !has_image(text_body),
        "a text-only model never receives an image"
    );
    assert!(has_image(vision_body));
    assert!(
        !stringify_json(tool_body).contains("\"point\""),
        "points need a shared frame"
    );
    assert!(!stringify_json(text_body).contains("\"point\""));
    assert!(stringify_json(vision_body).contains("\"point\""));
    for body in [tool_body, text_body, vision_body] {
        let wire = stringify_json(body);
        assert!(wire.contains("Parallel jobs"));
        assert!(
            !wire.contains(SLIDER),
            "the planner never receives control handles"
        );
    }
}

#[compio::test]
async fn prose_that_names_a_command_never_becomes_an_action() {
    let observation = observation();
    let prose = "Drag control 2 to 75 percent. {\"step\":\"drag\",\"control\":2}";

    let guidance_provider = Provider::with(vec![Reply::Frames(text(prose))]);
    let guided = plan(
        &planner(&guidance_provider, PROSE, Settings::default()),
        &observation,
        false,
    )
    .await;
    assert_eq!(guided.channel, Channel::Guidance);
    assert_eq!(acted(&guided), None);
    assert!(matches!(&guided.step, Step::Guidance { text } if text == prose));
    let body = &guidance_provider.bodies()[0];
    assert!(field(body, "tools").is_none());
    assert!(field(body, "response_format").is_none());

    let proposal_provider =
        Provider::with(vec![Reply::Frames(text(prose)), Reply::Frames(text(prose))]);
    let rejected = plan(
        &planner(&proposal_provider, TEXT, Settings::default()),
        &observation,
        false,
    )
    .await;
    assert_eq!(acted(&rejected), None);
    assert!(matches!(rejected.step, Step::Guidance { .. }));
    assert_eq!(proposal_provider.bodies().len(), 2);
    assert!(proposal_provider.exhausted());
}

#[compio::test]
async fn an_invalid_proposal_gets_one_correction_and_then_acts_once() {
    let observation = observation();
    let provider = Provider::with(vec![
        Reply::Frames(text(&proposal("drag", Some(9), None).to_string())),
        Reply::Frames(text(&proposal("drag", Some(2), None).to_string())),
    ]);
    let plan = plan(
        &planner(&provider, TEXT, Settings::default()),
        &observation,
        false,
    )
    .await;
    assert_eq!(acted(&plan), Some(&expected_drag()));
    assert_eq!(plan.rejections.len(), 1);
    let bodies = provider.bodies();
    assert_eq!(bodies.len(), 2);
    assert!(last_user_text(&bodies[1]).contains("unknown control"));
}

#[compio::test]
async fn two_invalid_proposals_leave_the_planner_in_guidance_mode() {
    let observation = observation();
    let valid = proposal("drag", Some(2), None).to_string();
    let mut stale = proposal("drag", Some(2), None);
    stale["revision"] = json!(6);
    let provider = Provider::with(vec![
        Reply::Frames(text(&format!("Sure! {valid}"))),
        Reply::Frames(text(&stale.to_string())),
    ]);
    let plan = plan(
        &planner(&provider, TEXT, Settings::default()),
        &observation,
        false,
    )
    .await;
    assert_eq!(acted(&plan), None);
    assert!(matches!(plan.step, Step::Guidance { .. }));
    assert_eq!(plan.rejections.len(), 2);
    assert_eq!(provider.bodies().len(), 2);
}

#[compio::test]
async fn a_vision_point_off_the_window_or_on_a_stale_frame_never_acts() {
    let observation = observation();
    let stale = proposal(
        "drag",
        None,
        Some(json!({"x": 175, "y": 156, "frame": "frame-6"})),
    );
    let outside = proposal(
        "drag",
        None,
        Some(json!({"x": 450, "y": 10, "frame": "frame-7"})),
    );
    let provider = Provider::with(vec![
        Reply::Frames(text(&stale.to_string())),
        Reply::Frames(text(&outside.to_string())),
    ]);
    let refused = plan(&planner(&provider, VISION, visual()), &observation, false).await;
    assert_eq!(acted(&refused), None);
    assert!(matches!(refused.step, Step::Guidance { .. }));

    let unmatched = proposal(
        "drag",
        None,
        Some(json!({"x": 10, "y": 280, "frame": "frame-7"})),
    );
    let provider = Provider::with(vec![Reply::Frames(text(&unmatched.to_string()))]);
    let highlighted = plan(&planner(&provider, VISION, visual()), &observation, false).await;
    assert_eq!(
        highlighted.step,
        Step::Highlight {
            element: None,
            point: Some(Point { x: 20.0, y: 560.0 }),
            label: "Parallel jobs shows 75%".into(),
        }
    );

    let without_scope = Provider::with(vec![
        Reply::Frames(text(
            &proposal(
                "drag",
                None,
                Some(json!({"x": 175, "y": 156, "frame": "frame-7"})),
            )
            .to_string(),
        )),
        Reply::Frames(text(
            &proposal(
                "drag",
                None,
                Some(json!({"x": 175, "y": 156, "frame": "frame-7"})),
            )
            .to_string(),
        )),
    ]);
    let unscoped = plan(
        &planner(&without_scope, VISION, Settings::default()),
        &observation,
        false,
    )
    .await;
    assert_eq!(acted(&unscoped), None);
    assert!(!has_image(&without_scope.bodies()[0]));
}

#[compio::test]
async fn show_me_offers_only_highlights() {
    let observation = observation();
    let provider = Provider::with(vec![
        Reply::Frames(tool(proposal("drag", Some(2), None))),
        Reply::Frames(tool(proposal("highlight", Some(2), None))),
    ]);
    let plan = plan(
        &planner(&provider, TOOLS, Settings::default()),
        &observation,
        true,
    )
    .await;
    assert_eq!(
        plan.step,
        Step::Highlight {
            element: Some(SLIDER.into()),
            point: None,
            label: "Parallel jobs shows 75%".into(),
        }
    );
    assert_eq!(plan.rejections.len(), 1);
    assert!(last_user_text(&provider.bodies()[1]).contains("read-only"));
}

#[compio::test]
async fn a_new_intent_cancels_the_pending_planner_request_and_its_late_answer_is_discarded() {
    let observation = observation();
    let (started_send, started) = async_channel::bounded(1);
    let (release, held) = async_channel::bounded(1);
    let provider = Provider::with(vec![Reply::Held(started_send, held, text("{}"))]);
    let planner = planner(&provider, TEXT, Settings::default());
    let (intent, watching) = see::sync::channel(1_u64);
    let (result, _) = futures_util::join!(
        planner.plan(
            Input {
                task: TASK,
                revision: 7,
                observation: &observation,
                recent: &[],
                frame: None,
                read_only: false,
            },
            superseded(watching),
        ),
        async {
            started.recv().await.unwrap();
            intent.send(2).unwrap();
        }
    );
    assert_eq!(result, Err(Error::Cancelled));
    let _ = release.try_send(());
    assert_eq!(provider.bodies().len(), 1);
}

#[test]
fn plans_become_interaction_tool_inputs_that_pass_the_tool_contract() {
    const GENERATION: &str = "3d4e5f60-7182-4c9d-be0f-2a3b4c5d6e7f";
    let act = Plan {
        revision: 7,
        channel: Channel::Proposal,
        step: Step::Act {
            action: expected_drag(),
            element: Some(SLIDER.into()),
            expected: "Parallel jobs shows 75%".into(),
        },
        rejections: Vec::new(),
    };
    let perform = act.tool_input(GENERATION, 3).unwrap();
    assert_eq!(
        perform,
        json!({
            "operation": "perform",
            "generation": GENERATION,
            "revision": 7,
            "intent": 3,
            "action": expected_drag(),
            "expect": {"elementID": SLIDER}
        })
    );
    assert_eq!(decode_input(&perform), Ok(()));

    let highlight = Plan {
        step: Step::Highlight {
            element: Some(SLIDER.into()),
            point: None,
            label: "Parallel jobs".into(),
        },
        ..act.clone()
    };
    let shown = highlight.tool_input(GENERATION, 3).unwrap();
    assert_eq!(
        shown,
        json!({
            "operation": "highlight",
            "generation": GENERATION,
            "revision": 7,
            "overlay": {"kind": "spotlight", "elementID": SLIDER, "label": "Parallel jobs"}
        })
    );
    assert_eq!(decode_input(&shown), Ok(()));

    for step in [
        Step::Highlight {
            element: None,
            point: Some(Point { x: 20.0, y: 560.0 }),
            label: "Here".into(),
        },
        Step::Guidance {
            text: "Drag the slider".into(),
        },
    ] {
        let plan = Plan {
            step,
            ..act.clone()
        };
        assert_eq!(plan.tool_input(GENERATION, 3), None);
    }
}

#[test]
fn destinations_name_where_planner_and_visual_data_go() {
    assert_eq!(
        destinations(
            Some((Destination::Local, "llama/qwen3-8b")),
            Visual::Planner
        ),
        json!({
            "planner": {"kind": "local", "name": "llama/qwen3-8b"},
            "visual": {"kind": "local", "name": "llama/qwen3-8b"}
        })
    );
    assert_eq!(
        destinations(Some((Destination::Remote, "cloud/big")), Visual::Local),
        json!({
            "planner": {"kind": "remote", "name": "cloud/big"},
            "visual": {"kind": "local"}
        })
    );
    assert_eq!(
        destinations(None, Visual::Off),
        json!({"planner": {"kind": "unknown"}, "visual": {"kind": "off"}})
    );
}

#[test]
fn routes_are_classified_by_verified_capabilities_and_endpoint() {
    let catalog = ycoding_schema::model::Capabilities {
        tools: false,
        input: vec!["text".into(), "image".into()],
        output: vec!["text".into()],
    };
    let mut local = Route::openai_chat();
    local.endpoint = Endpoint::new("http://127.0.0.1:8080/v1", "/chat/completions");
    let local = local.model("gpt-local-name-does-not-matter");
    assert_eq!(
        Capabilities::verified(&local, &catalog),
        Capabilities {
            tools: false,
            structured: true,
            images: true
        }
    );
    assert_eq!(
        Capabilities::verified(&local, &catalog).channel(),
        Channel::Proposal
    );
    assert_eq!(TOOLS.channel(), Channel::Tool);
    assert_eq!(PROSE.channel(), Channel::Guidance);
    assert_eq!(Destination::of(&local), Destination::Local);
    assert_eq!(
        Destination::of(&Route::openai_chat().model("qwen-local")),
        Destination::Remote
    );
}

#[test]
fn local_only_refuses_a_remote_planner_without_switching_and_names_gaps() {
    let provider = Provider::default();
    let mut route = Route::openai_chat();
    route.transport = Transport::Process(Arc::new(provider));
    let refused = Planner::new(
        Executor::new(Executor::http_client().unwrap()),
        route.model("remote-planner"),
        TOOLS,
        Settings {
            local_only: true,
            ..Settings::default()
        },
    )
    .err()
    .expect("a remote planner is refused under local_only");
    assert_eq!(refused.capability, "local planner");

    let mut local = Route::openai_chat();
    local.endpoint = Endpoint::new("http://localhost:8080/v1", "/chat/completions");
    let accepted = Planner::new(
        Executor::new(Executor::http_client().unwrap()),
        local.model("local-planner"),
        PROSE,
        Settings {
            local_only: true,
            visual: Visual::Planner,
            ..Settings::default()
        },
    )
    .unwrap();
    let gaps = accepted
        .gaps()
        .iter()
        .map(|gap| gap.capability)
        .collect::<Vec<_>>();
    assert_eq!(gaps, ["structured action output", "image input"]);
    assert_eq!(accepted.destination(), Destination::Local);
}

#[compio::test]
#[ignore = "needs local llama-server routes named in YCODING_LIVE_CONTROL_REAL"]
async fn real_local_models_plan_the_build_settings_task() {
    let config: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(std::env::var("YCODING_LIVE_CONTROL_REAL").unwrap()).unwrap(),
    )
    .unwrap();
    let frame = Frame {
        id: "frame-1".into(),
        mime_type: "image/png".into(),
        base64: std::fs::read_to_string(config["imageBase64"].as_str().unwrap())
            .unwrap()
            .trim()
            .to_owned(),
        width: 640,
        height: 400,
        captured_ms: 1,
    };
    let observation = Observation::from_value(
        "macos",
        &json!({
            "revision": 1,
            "frame": "frame-1",
            "window": {"width": 640, "height": 400},
            "elements": [
                {"id": SLIDER, "role": "AXSlider", "label": "Parallel jobs", "actions": ["drag", "key"], "editable": false,
                 "bounds": {"x": 200, "y": 150, "width": 360, "height": 20}},
                {"id": GENERAL, "role": "AXPopUpButton", "label": "Optimization level", "actions": ["press"], "editable": false,
                 "bounds": {"x": 200, "y": 226, "width": 160, "height": 28}},
                {"id": SAVE, "role": "AXButton", "label": "Save", "actions": ["press"], "editable": false,
                 "bounds": {"x": 500, "y": 330, "width": 100, "height": 36}}
            ]
        }),
    )
    .unwrap();
    let mut lines = Vec::new();
    for route in config["routes"].as_array().unwrap() {
        let role = route["role"].as_str().unwrap();
        let capabilities = match role {
            "tool" => Capabilities {
                tools: true,
                structured: true,
                images: false,
            },
            "text" => TEXT,
            _ => VISION,
        };
        let mut wire = Route::openai_chat();
        wire.provider = ycoding_schema::provider::Id("llama".into());
        wire.endpoint = Endpoint::new(route["url"].as_str().unwrap(), "/chat/completions");
        let planner = Planner::new(
            Executor::new(Executor::http_client().unwrap()),
            wire.model(route["model"].as_str().unwrap()),
            capabilities,
            Settings {
                local_only: true,
                visual: if role == "vision" {
                    Visual::Planner
                } else {
                    Visual::Off
                },
                ..Settings::default()
            },
        )
        .expect("a loopback planner is local");
        for (task, read_only) in [
            ("Set parallel jobs to 75 percent", false),
            (
                "Find the build settings and show me where to change the parallel jobs",
                true,
            ),
        ] {
            let started = std::time::Instant::now();
            let result = planner
                .plan(
                    Input {
                        task,
                        revision: 1,
                        observation: &observation,
                        recent: &[],
                        frame: Some(&frame),
                        read_only,
                    },
                    std::future::pending(),
                )
                .await;
            let line = json!({
                "role": role,
                "model": route["model"],
                "task": task,
                "readOnly": read_only,
                "destination": format!("{:?}", planner.destination()),
                "milliseconds": started.elapsed().as_millis() as u64,
                "result": match &result {
                    Ok(plan) => json!({"channel": format!("{:?}", plan.channel), "rejections": plan.rejections, "step": format!("{:?}", plan.step), "toolInput": plan.tool_input("3d4e5f60-7182-4c9d-be0f-2a3b4c5d6e7f", 1)}),
                    Err(error) => json!({"error": format!("{error:?}")}),
                },
            });
            println!("{line}");
            lines.push(line.to_string());
        }
    }
    std::fs::write(config["out"].as_str().unwrap(), lines.join("\n") + "\n").unwrap();
}

#[compio::test]
async fn a_vision_point_that_agrees_with_the_named_control_acts_and_a_conflicting_one_does_not() {
    let observation = observation();
    let on_slider = json!({"x": 175, "y": 156, "frame": "frame-7"});
    let agreeing = Provider::with(vec![Reply::Frames(text(
        &proposal("drag", Some(2), Some(on_slider.clone())).to_string(),
    ))]);
    let agreed = plan(&planner(&agreeing, VISION, visual()), &observation, false).await;
    assert_eq!(acted(&agreed), Some(&expected_drag()));

    let conflicting = Provider::with(vec![
        Reply::Frames(text(
            &proposal("drag", Some(3), Some(on_slider.clone())).to_string(),
        )),
        Reply::Frames(text(
            &proposal("drag", Some(3), Some(on_slider)).to_string(),
        )),
    ]);
    let refused = plan(
        &planner(&conflicting, VISION, visual()),
        &observation,
        false,
    )
    .await;
    assert_eq!(acted(&refused), None);
    assert_eq!(refused.rejections, ["the point and control 3 disagree"; 2]);
}

const PLANNER_CATALOG: ycoding_store::Catalog = ycoding_store::Catalog::new(
    1,
    &[ycoding_store::TableDeclaration::of::<
        ycoding_store::resources::CredentialTable,
    >()],
);

fn location_models() -> (
    ycoding_store::Store,
    ycoding_core::tools::policy::helper::Models,
) {
    use ycoding_core::resources::{
        catalog::{Catalog, models_dev},
        credential, model,
    };
    let store = ycoding_store::Store::disposable(
        ycoding_store::Options::core(),
        PLANNER_CATALOG,
        ycoding_store::Metadata::new([7; 16], 1),
    )
    .unwrap();
    let provider = |base_url: &str| json!({"package":"@ai-sdk/openai-compatible","settings":{"baseURL":base_url,"api":"chat"},"models":{"planner":{"name":"Planner","capabilities":{"tools":true,"input":["text"],"output":["text"]},"limit":{"context":32000,"output":2048}}}});
    let mut catalog =
        Catalog::new(models_dev::normalize(&ycoding_schema::parse_json("{}").unwrap()).unwrap());
    catalog
        .configure(&[ycoding_schema::parse_json(
            &json!({"providers":{"local":provider("http://127.0.0.1:18180/v1"),"cloud":provider("https://planner.example.test/v1")}})
                .to_string(),
        )
        .unwrap()])
        .unwrap();
    let models = ycoding_core::tools::policy::helper::Models {
        standalone: None,
        models: Arc::new(model::Resolver::new(catalog)),
        credentials: credential::Service::new(store.client()),
        auth: Default::default(),
        claude: None,
        store: ycoding_core::session::store::Service::new(store.client()),
        settings: Default::default(),
    };
    (store, models)
}

fn reference(provider: &str) -> ycoding_schema::model::Ref {
    use ycoding_schema::DomainDecode;
    ycoding_schema::model::Ref::decode(
        &ycoding_schema::parse_json(&json!({"providerID":provider,"id":"planner"}).to_string())
            .unwrap(),
    )
    .unwrap()
}

#[compio::test]
async fn the_live_control_planner_resolves_from_the_location_models_and_honours_local_only() {
    use ycoding_core::{
        platform::interaction::planner::resolve, tools::policy::helper::ModelSelection,
    };
    let (_store, models) = location_models();
    let local = reference("local");
    let inherited = resolve(&models, None, Some(&local), &Settings::default())
        .await
        .expect("the Session model becomes the planner");
    assert_eq!(
        (inherited.destination(), inherited.channel()),
        (Destination::Local, Channel::Tool)
    );
    assert!(
        resolve(&models, None, None, &Settings::default())
            .await
            .is_none()
    );
    let configured = Settings {
        planner: ModelSelection::Model(reference("cloud")),
        ..Settings::default()
    };
    let remote = resolve(&models, None, Some(&local), &configured)
        .await
        .expect("the configured planner overrides the Session model");
    assert_eq!(remote.destination(), Destination::Remote);
    let local_only = Settings {
        local_only: true,
        ..configured
    };
    assert!(
        resolve(&models, None, Some(&local), &local_only)
            .await
            .is_none()
    );
}
