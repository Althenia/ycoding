#![allow(dead_code)]

use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use ycoding_ai::route::{AttemptFuture, Executor, ProcessAttempt, ProcessInput, Route, Transport};
use ycoding_core::platform::interaction::planner::{
    Capabilities, Frame, Observation, Planner, Settings,
};
use ycoding_schema::{JsonValue, parse_json};

pub const GENERAL: &str = "1b2c3d4e-5f60-4a7b-9c8d-0e1f2a3b4c5d";
pub const SLIDER: &str = "6f1d2c3b-4a5e-4f60-8a7b-9c0d1e2f3a4b";
pub const SAVE: &str = "2c3d4e5f-6071-4b8c-ad9e-1f2a3b4c5d6e";
pub const TASK: &str = "Set parallel jobs to 75 percent";
pub const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

pub enum Reply {
    Frames(Vec<JsonValue>),
    Offline,
    Held(
        async_channel::Sender<()>,
        async_channel::Receiver<()>,
        Vec<JsonValue>,
    ),
    HeldRevised(
        async_channel::Sender<()>,
        async_channel::Receiver<()>,
        serde_json::Value,
    ),
    Revised(serde_json::Value),
}

pub fn requested_revision(body: &JsonValue) -> u64 {
    let body = ycoding_schema::stringify_json(body);
    let marker = "revision\\\":";
    let at = body.rfind(marker).expect("the request names a revision") + marker.len();
    body[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap()
}

#[derive(Default)]
pub struct Provider {
    replies: Mutex<VecDeque<Reply>>,
    bodies: Mutex<Vec<JsonValue>>,
}

impl ProcessAttempt for Provider {
    fn attempt(&self, input: ProcessInput) -> AttemptFuture<'_> {
        Box::pin(async move {
            let revision = requested_revision(&input.body);
            self.bodies.lock().unwrap().push(input.body);
            let reply = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected provider call");
            match reply {
                Reply::Frames(frames) => Ok(frames),
                Reply::Offline => Err(ycoding_ai::Error::output("planner offline")),
                Reply::Held(started, release, frames) => {
                    started.send(()).await.unwrap();
                    let _ = release.recv().await;
                    Ok(frames)
                }
                Reply::HeldRevised(started, release, mut proposal) => {
                    started.send(()).await.unwrap();
                    let _ = release.recv().await;
                    proposal["revision"] = json!(revision);
                    Ok(text(&proposal.to_string()))
                }
                Reply::Revised(mut proposal) => {
                    proposal["revision"] = json!(revision);
                    Ok(text(&proposal.to_string()))
                }
            }
        })
    }
}

impl Provider {
    pub fn with(replies: Vec<Reply>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            bodies: Mutex::default(),
        })
    }
    pub fn bodies(&self) -> Vec<JsonValue> {
        self.bodies.lock().unwrap().clone()
    }
    pub fn exhausted(&self) -> bool {
        self.replies.lock().unwrap().is_empty()
    }
}

pub fn chunk(value: serde_json::Value) -> JsonValue {
    parse_json(&value.to_string()).unwrap()
}

pub fn text(content: &str) -> Vec<JsonValue> {
    vec![
        chunk(json!({"choices":[{"index":0,"delta":{"content":content},"finish_reason":null}]})),
        chunk(json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})),
    ]
}

pub fn tool(arguments: serde_json::Value) -> Vec<JsonValue> {
    vec![
        chunk(
            json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"live_control_step","arguments":arguments.to_string()}}]},"finish_reason":null}]}),
        ),
        chunk(json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})),
    ]
}

pub fn proposal(
    step: &str,
    control: Option<u64>,
    point: Option<serde_json::Value>,
) -> serde_json::Value {
    json!({
        "revision": 7,
        "step": step,
        "control": control,
        "point": point,
        "text": null,
        "key": null,
        "positionPercent": if step == "drag" { json!(75) } else { json!(null) },
        "deltaY": null,
        "expected": "Parallel jobs shows 75%"
    })
}

pub fn observation() -> Observation {
    Observation::from_value(
        "macos",
        &json!({
            "revision": 7,
            "frame": "frame-7",
            "window": {"width": 800, "height": 600},
            "elements": [
                {"id": GENERAL, "role": "AXButton", "label": "General", "actions": ["press"], "editable": false,
                 "bounds": {"x": 20, "y": 20, "width": 100, "height": 30}},
                {"id": SLIDER, "role": "AXSlider", "label": "Parallel jobs", "actions": ["drag", "key"], "editable": false,
                 "bounds": {"x": 200, "y": 300, "width": 300, "height": 24}},
                {"id": SAVE, "role": "AXButton", "label": "Save", "actions": ["press"], "editable": false,
                 "bounds": {"x": 680, "y": 540, "width": 90, "height": 30}}
            ]
        }),
    )
    .unwrap()
}

pub fn frame() -> Frame {
    Frame {
        id: "frame-7".into(),
        mime_type: "image/png".into(),
        base64: PNG.into(),
        width: 400,
        height: 300,
        captured_ms: 1_234,
        epoch: 0,
    }
}

pub fn planner(
    provider: &Arc<Provider>,
    capabilities: Capabilities,
    settings: Settings,
) -> Planner {
    let mut route = Route::openai_chat();
    route.transport = Transport::Process(provider.clone());
    Planner::new(
        Executor::new(Executor::http_client().unwrap()),
        route.model("local-planner"),
        capabilities,
        settings,
    )
    .unwrap()
}

pub const TOOLS: Capabilities = Capabilities {
    tools: true,
    structured: true,
    images: true,
};
pub const TEXT: Capabilities = Capabilities {
    tools: false,
    structured: true,
    images: false,
};
pub const VISION: Capabilities = Capabilities {
    tools: false,
    structured: true,
    images: true,
};
pub const PROSE: Capabilities = Capabilities {
    tools: false,
    structured: false,
    images: false,
};
