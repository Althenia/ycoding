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
            kind: "pointer".into(),
            points: vec![Point {
                x: 10.0 / 400.0,
                y: 280.0 / 300.0
            }],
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
            kind: "spotlight".into(),
            points: Vec::new(),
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
            kind: "spotlight".into(),
            points: Vec::new(),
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

    let pointed = Plan {
        step: Step::Highlight {
            element: None,
            kind: "pointer".into(),
            points: vec![Point { x: 0.25, y: 0.5 }],
            label: "Here".into(),
        },
        ..act.clone()
    };
    assert_eq!(
        pointed.tool_input(GENERATION, 3).unwrap()["overlay"],
        json!({"kind": "pointer", "label": "Here", "points": [{"x": 0.25, "y": 0.5}]})
    );
    let guided = Plan {
        step: Step::Guidance {
            text: "Drag the slider".into(),
        },
        ..act.clone()
    };
    assert_eq!(guided.tool_input(GENERATION, 3), None);
}

#[compio::test]
async fn show_me_draws_the_requested_overlay_around_a_named_control() {
    let observation = observation();
    let mut ring = proposal("highlight", Some(2), None);
    ring["overlay"] = json!("circle");
    let provider = Provider::with(vec![Reply::Frames(tool(ring))]);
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
            kind: "circle".into(),
            points: Vec::new(),
            label: "Parallel jobs shows 75%".into(),
        }
    );
    let shown = plan
        .tool_input("3d4e5f60-7182-4c9d-be0f-2a3b4c5d6e7f", 1)
        .unwrap();
    assert_eq!(shown["overlay"]["kind"], "circle");
    assert_eq!(decode_input(&shown), Ok(()));
}

#[compio::test]
async fn a_stroke_on_the_current_frame_becomes_normalized_points_and_a_stale_stroke_never_draws() {
    let observation = observation();
    let stroke = |frame: &str| {
        let mut value = proposal("highlight", None, None);
        value["overlay"] = json!("arrow");
        value["points"] =
            json!({"frame": frame, "path": [{"x": 40, "y": 30}, {"x": 200, "y": 150}]});
        value
    };
    let provider = Provider::with(vec![Reply::Frames(text(&stroke("frame-7").to_string()))]);
    let drawn = plan(&planner(&provider, VISION, visual()), &observation, true).await;
    assert_eq!(
        drawn.step,
        Step::Highlight {
            element: None,
            kind: "arrow".into(),
            points: vec![Point { x: 0.1, y: 0.1 }, Point { x: 0.5, y: 0.5 }],
            label: "Parallel jobs shows 75%".into(),
        }
    );
    let stale = Provider::with(vec![
        Reply::Frames(text(&stroke("frame-6").to_string())),
        Reply::Frames(text(&stroke("frame-6").to_string())),
    ]);
    let refused = plan(&planner(&stale, VISION, visual()), &observation, true).await;
    assert!(matches!(refused.step, Step::Guidance { .. }));
    assert_eq!(
        refused.rejections,
        ["stale frame; the current frame is frame-7"; 2]
    );
}

#[compio::test]
async fn overlays_belong_to_highlights_and_points_need_a_shared_frame() {
    let observation = observation();
    let mut drag = proposal("drag", Some(2), None);
    drag["overlay"] = json!("circle");
    let provider = Provider::with(vec![
        Reply::Frames(text(&drag.to_string())),
        Reply::Frames(text(&proposal("drag", Some(2), None).to_string())),
    ]);
    let corrected = plan(
        &planner(&provider, TEXT, Settings::default()),
        &observation,
        false,
    )
    .await;
    assert_eq!(corrected.rejections, ["only highlight takes an overlay"]);
    assert_eq!(acted(&corrected), Some(&expected_drag()));
    let schema = stringify_json(&provider.bodies()[0]);
    assert!(schema.contains("\"overlay\""));
    assert!(!schema.contains("\"points\""));
}

fn proposal_schema(body: &JsonValue) -> serde_json::Value {
    fn find(value: &serde_json::Value) -> Option<serde_json::Value> {
        if value["properties"]["expected"].is_object() {
            return Some(value.clone());
        }
        match value {
            serde_json::Value::Object(map) => map.values().find_map(find),
            serde_json::Value::Array(items) => items.iter().find_map(find),
            _ => None,
        }
    }
    find(&serde_json::from_str(&stringify_json(body)).unwrap())
        .expect("the request offers the proposal schema")
}

const WRITE_FIELDS: [&str; 4] = ["text", "key", "positionPercent", "deltaY"];

fn offers(schema: &serde_json::Value, key: &str) -> bool {
    schema["properties"].get(key).is_some()
}

fn may_leave_out(schema: &serde_json::Value, key: &str) -> bool {
    schema["properties"][key].to_string().contains("\"null\"")
        || !schema["required"].as_array().unwrap().contains(&json!(key))
}

#[compio::test]
async fn show_me_offers_plain_text_expected_and_no_write_fields_while_keeping_point_highlights() {
    let observation = observation();
    for (capabilities, settings, points) in [
        (TOOLS, Settings::default(), false),
        (TEXT, Settings::default(), false),
        (VISION, visual(), true),
    ] {
        let highlight = proposal("highlight", Some(2), None);
        let provider = Provider::with(vec![Reply::Frames(if capabilities.tools {
            tool(highlight)
        } else {
            text(&highlight.to_string())
        })]);
        let shown = plan(
            &planner(&provider, capabilities, settings),
            &observation,
            true,
        )
        .await;
        assert!(
            matches!(shown.step, Step::Highlight { .. }),
            "{:?}",
            shown.step
        );
        assert!(shown.rejections.is_empty());
        let schema = proposal_schema(&provider.bodies()[0]);
        let expected = schema["properties"]["expected"].to_string();
        assert!(expected.contains("\"string\""), "{expected}");
        assert!(
            !expected.contains("\"value\""),
            "Show me offers an exact value: {expected}"
        );
        assert_eq!(
            schema["properties"]["step"]["enum"],
            json!(["highlight", "guidance"])
        );
        for write in WRITE_FIELDS {
            assert!(
                schema["properties"].get(write).is_none(),
                "Show me offers {write}"
            );
            assert!(
                !schema["required"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(write))
            );
        }
        for kept in ["revision", "step", "control", "overlay", "expected"] {
            assert!(offers(&schema, kept), "Show me drops {kept}");
        }
        for optional in ["control", "overlay", "point", "points"] {
            assert!(
                may_leave_out(&schema, optional),
                "Show me forces {optional}"
            );
        }
        assert_eq!(offers(&schema, "point"), points);
        assert_eq!(offers(&schema, "points"), points);
    }
}

#[compio::test]
async fn action_routes_keep_exact_values_and_write_fields_and_never_force_an_overlay() {
    let observation = observation();
    let provider = Provider::with(vec![Reply::Frames(tool(proposal("drag", Some(2), None)))]);
    let acted_plan = plan(
        &planner(&provider, TOOLS, Settings::default()),
        &observation,
        false,
    )
    .await;
    assert_eq!(acted(&acted_plan), Some(&expected_drag()));
    let schema = proposal_schema(&provider.bodies()[0]);
    let expected = schema["properties"]["expected"].to_string();
    assert!(expected.contains("\"required\":[\"value\"]"), "{expected}");
    assert!(expected.contains("\"string\""), "{expected}");
    for write in WRITE_FIELDS {
        assert!(offers(&schema, write), "an action drops {write}");
    }
    for optional in [
        "control",
        "overlay",
        "text",
        "key",
        "positionPercent",
        "deltaY",
    ] {
        assert!(
            may_leave_out(&schema, optional),
            "an action forces {optional}: {schema}"
        );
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
        epoch: 0,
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

#[compio::test]
async fn a_slider_proposal_keeps_the_expected_display_value_distinct_from_its_position() {
    let mut drag = proposal("drag", Some(2), None);
    drag["expected"] = json!({"value":"8"});
    let provider = Provider::with(vec![Reply::Frames(tool(drag))]);
    let plan = plan(
        &planner(&provider, TOOLS, Settings::default()),
        &observation(),
        false,
    )
    .await;
    let input = plan
        .tool_input("3d4e5f60-7182-4c9d-be0f-2a3b4c5d6e7f", 2)
        .unwrap();
    assert_eq!(input["expect"], json!({"elementID": SLIDER, "value":"8"}));
    assert_eq!(input["action"]["positionPercent"], 75);
    assert!(decode_input(&input).is_ok());
}

#[compio::test]
async fn planner_requests_of_one_session_share_a_cache_key_that_no_other_session_has() {
    let observation = observation();
    let mut keys = Vec::new();
    for session in ["ses_first", "ses_first", "ses_second"] {
        let provider = Provider::with(vec![Reply::Frames(tool(proposal("drag", Some(2), None)))]);
        let planner = planner(&provider, TOOLS, Settings::default())
            .for_session(&ycoding_schema::session::Id::new(session).unwrap());
        plan(&planner, &observation, false).await;
        keys.push(
            field(&provider.bodies()[0], "prompt_cache_key")
                .cloned()
                .expect("a planner request names its cache key"),
        );
    }
    assert_eq!(keys[0], keys[1]);
    assert_ne!(keys[0], keys[2]);
}
