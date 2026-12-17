use super::{Channel, Element, Expected, Frame, Observation, Point, Step};
use serde_json::{Map, Value, json};
use ycoding_ai::llm;
use ycoding_schema::{JsonValue, parse_json, stringify_json};

pub(super) const TOOL: &str = "live_control_step";
const KEYS: [&str; 11] = [
    "revision",
    "step",
    "control",
    "point",
    "points",
    "overlay",
    "text",
    "key",
    "positionPercent",
    "deltaY",
    "expected",
];
const FRAME_KEYS: [&str; 2] = ["point", "points"];
const WRITE_KEYS: [&str; 4] = ["text", "key", "positionPercent", "deltaY"];
const TOOL_REQUIRED: [&str; 3] = ["revision", "step", "expected"];
const OVERLAYS: [&str; 8] = [
    "pointer",
    "spotlight",
    "label",
    "arrow",
    "rectangle",
    "circle",
    "underline",
    "freehand",
];
const STROKES: [&str; 5] = ["arrow", "rectangle", "circle", "underline", "freehand"];
const MAX_POINTS: usize = 256;
const STEPS: [&str; 9] = [
    "press",
    "click",
    "setValue",
    "fill",
    "key",
    "drag",
    "scroll",
    "highlight",
    "guidance",
];
const SHOW_STEPS: [&str; 2] = ["highlight", "guidance"];

pub(super) struct Context<'a> {
    pub observation: &'a Observation,
    pub revision: u64,
    pub read_only: bool,
    pub frame: Option<&'a Frame>,
}

enum Target<'a> {
    None,
    Control(usize, &'a Element),
    Point(Point),
}

pub(super) fn schema(read_only: bool, points: bool) -> JsonValue {
    parse_json(&proposal(read_only, points).to_string()).unwrap_or(JsonValue::Null)
}

fn proposal(read_only: bool, points: bool) -> Value {
    let steps = if read_only {
        &SHOW_STEPS[..]
    } else {
        &STEPS[..]
    };
    let mut schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": KEYS,
        "properties": {
            "revision": {"type": "integer", "description": "Echo exactly the revision you were given."},
            "step": {"type": "string", "enum": steps},
            "control": {"type": ["integer", "null"], "description": "Number of the one listed control the step acts on or shows. When no listed control matches the task, use step guidance instead."},
            "point": {"anyOf": [
                {"type": "object", "additionalProperties": false, "required": ["x", "y", "frame"],
                 "properties": {"x": {"type": "number"}, "y": {"type": "number"}, "frame": {"type": "string"}}},
                {"type": "null"}
            ]},
            "points": {"anyOf": [
                {"type": "object", "additionalProperties": false, "required": ["frame", "path"],
                 "description": "A stroke drawn over the frame, in frame pixels from the top-left corner.",
                 "properties": {"frame": {"type": "string"}, "path": {"type": "array", "minItems": 2, "maxItems": MAX_POINTS,
                   "items": {"type": "object", "additionalProperties": false, "required": ["x", "y"],
                             "properties": {"x": {"type": "number"}, "y": {"type": "number"}}}}}},
                {"type": "null"}
            ]},
            "overlay": {"anyOf": [{"type": "string", "enum": OVERLAYS}, {"type": "null"}], "description": "How a highlight is drawn; null for every other step."},
            "text": {"type": ["string", "null"]},
            "key": {"anyOf": [{"type": "string", "enum": ["left", "right"]}, {"type": "null"}]},
            "positionPercent": {"type": ["integer", "null"]},
            "deltaY": {"type": ["integer", "null"]},
            "expected": {"anyOf":[{"type":"string"},{"type":"object","additionalProperties":false,"required":["value"],"properties":{"value":{"type":"string"}}}],"description":"Exact displayed value after a write, or text for a highlight or guidance."}
        }
    });
    if read_only {
        schema["properties"]["expected"] = json!({"type": "string", "description": "Plain text naming what the highlight shows or what the guidance tells the user."});
    }
    let omitted = [
        (!points).then_some(&FRAME_KEYS[..]),
        read_only.then_some(&WRITE_KEYS[..]),
    ]
    .into_iter()
    .flatten()
    .flatten()
    .collect::<Vec<_>>();
    schema["required"] = json!(
        KEYS.iter()
            .filter(|key| !omitted.contains(key))
            .collect::<Vec<_>>()
    );
    if let Some(properties) = schema["properties"].as_object_mut() {
        for key in omitted {
            properties.remove(*key);
        }
    }
    schema
}

pub(super) fn tool(read_only: bool, points: bool) -> llm::ToolDefinition {
    llm::ToolDefinition {
        name: TOOL.into(),
        description: "Propose exactly one next live-control step for the approved target. Echo the current revision, name a listed control or use guidance, and leave overlay out unless the step is highlight.".into(),
        input_schema: {
            let mut schema = proposal(read_only, points);
            schema["required"] = json!(TOOL_REQUIRED);
            parse_json(&schema.to_string()).unwrap_or(JsonValue::Null)
        },
        output_schema: None,
        cache: None,
        metadata: None,
        native: None,
    }
}

pub(super) fn read(response: &llm::Response, channel: Channel) -> Result<Value, String> {
    let value = match channel {
        Channel::Tool => {
            let calls = response
                .events
                .iter()
                .filter_map(|event| match event {
                    llm::Event::ToolCall(call) => Some(call),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let [call] = calls[..] else {
                return Err(format!("call {TOOL} exactly once"));
            };
            if call.name.as_str() != Some(TOOL) {
                return Err(format!("call {TOOL} exactly once"));
            }
            serde_json::from_str(&stringify_json(&call.input)).ok()
        }
        _ => serde_json::from_str(
            response
                .text()
                .to_utf8()
                .unwrap_or_default()
                .trim_matches(char::is_whitespace),
        )
        .ok(),
    };
    value
        .filter(Value::is_object)
        .ok_or_else(|| "reply with exactly one JSON proposal and no other text".to_owned())
}

pub(super) fn validate(value: &Value, context: &Context<'_>) -> Result<Step, String> {
    let object = value
        .as_object()
        .ok_or("the proposal must be a JSON object")?;
    if let Some(extra) = object.keys().find(|key| !KEYS.contains(&key.as_str())) {
        return Err(format!("unexpected field {extra}"));
    }
    let field = |key: &str| object.get(key).filter(|value| !value.is_null());
    if field("revision").and_then(Value::as_u64) != Some(context.revision) {
        return Err(format!(
            "stale revision; the current revision is {}",
            context.revision
        ));
    }
    let step = field("step")
        .and_then(Value::as_str)
        .filter(|step| STEPS.contains(step))
        .ok_or("step must be one of the listed steps")?;
    let raw = field("expected").ok_or("expected must state the observable result")?;
    let exact = raw.is_object();
    if exact
        && (!matches!(
            step,
            "drag" | "key" | "fill" | "setValue" | "press" | "click"
        ) || raw.as_object().is_none_or(|o| o.len() != 1))
    {
        return Err("expected.value needs a target action".into());
    }
    let expected = (if exact {
        raw["value"].as_str()
    } else {
        raw.as_str()
    })
    .map(str::trim)
    .filter(|text| {
        !text.is_empty() && text.chars().count() <= 256 && !text.chars().any(char::is_control)
    })
    .ok_or("expected must state the observable result")?
    .to_owned();
    if step == "guidance" {
        return Ok(Step::Guidance { text: expected });
    }
    if context.read_only && step != "highlight" {
        return Err("read-only Show me allows only highlight or guidance".into());
    }
    let overlay = match field("overlay") {
        None => None,
        Some(kind) => Some(
            kind.as_str()
                .filter(|kind| OVERLAYS.contains(kind))
                .ok_or("overlay must be one of the listed overlays")?,
        ),
    };
    if overlay.is_some() && step != "highlight" {
        return Err("only highlight takes an overlay".into());
    }
    let path = match field("points") {
        None => Vec::new(),
        Some(points) => stroke(points, context)?,
    };
    if !path.is_empty() {
        if step != "highlight" {
            return Err("only highlight takes points".into());
        }
        let kind = overlay.unwrap_or("freehand");
        if !STROKES.contains(&kind) {
            return Err(format!("{kind} does not draw a stroke"));
        }
        let element = match field("control") {
            Some(control) => match control_target(control, context.observation)? {
                Target::Control(_, element) => Some(element.id.clone()),
                _ => None,
            },
            None => None,
        };
        return Ok(Step::Highlight {
            element,
            kind: kind.into(),
            points: path,
            label: expected,
        });
    }
    let target = match (field("control"), field("point")) {
        (Some(control), Some(point)) => {
            let named = control_target(control, context.observation)?;
            match (named, point_target(point, context)?) {
                (Target::Control(number, element), Target::Control(_, pointed))
                    if pointed.id == element.id =>
                {
                    Target::Control(number, element)
                }
                (Target::Control(number, _), _) => {
                    return Err(format!("the point and control {number} disagree"));
                }
                _ => return Err("name one listed control".into()),
            }
        }
        (Some(control), None) => control_target(control, context.observation)?,
        (None, Some(point)) => point_target(point, context)?,
        (None, None) => Target::None,
    };
    match (step, target) {
        ("scroll", Target::None) => {
            let delta = field("deltaY")
                .and_then(Value::as_i64)
                .filter(|delta| delta.abs() <= 10_000)
                .ok_or("scroll needs deltaY between -10000 and 10000")?;
            action(
                json!({"platform": context.observation.platform, "type": "scroll", "deltaY": delta}),
                None,
                Expected::Description(expected),
            )
        }
        ("scroll", _) => Err("scroll takes no control".into()),
        (_, Target::None) => Err("name one listed control".into()),
        (_, Target::Point(point)) => Ok(Step::Highlight {
            element: None,
            kind: overlay.unwrap_or("pointer").into(),
            points: vec![point],
            label: expected,
        }),
        ("highlight", Target::Control(_, element)) => Ok(Step::Highlight {
            element: Some(element.id.clone()),
            kind: overlay.unwrap_or("spotlight").into(),
            points: Vec::new(),
            label: expected,
        }),
        (step, Target::Control(number, element)) => {
            let platform = context.observation.platform.as_str();
            let allowed = match platform {
                "chrome" => step == "click" || (step == "fill" && element.editable),
                _ => element.actions.iter().any(|action| action == step),
            };
            if !allowed {
                return Err(format!("control {number} does not allow {step}"));
            }
            let mut operation = Map::new();
            operation.insert("platform".into(), json!(platform));
            operation.insert("type".into(), json!(step));
            operation.insert("elementID".into(), json!(element.id));
            match step {
                "setValue" | "fill" => {
                    let text = field("text")
                        .and_then(Value::as_str)
                        .ok_or(format!("{step} needs text"))?;
                    operation.insert("text".into(), json!(text));
                }
                "key" => {
                    let key = field("key")
                        .and_then(Value::as_str)
                        .ok_or("key needs left or right")?;
                    operation.insert("key".into(), json!(key));
                }
                "drag" => {
                    let position = field("positionPercent")
                        .and_then(Value::as_u64)
                        .filter(|position| *position <= 100)
                        .ok_or("drag needs positionPercent from 0 to 100")?;
                    operation.insert("positionPercent".into(), json!(position));
                }
                _ => {}
            }
            if exact
                && operation
                    .get("text")
                    .is_some_and(|text| text.as_str() != Some(expected.as_str()))
            {
                return Err("expected.value must match the value being written".into());
            }
            let expected = if exact {
                Expected::Value(expected)
            } else {
                Expected::Description(expected)
            };
            action(Value::Object(operation), Some(element.id.clone()), expected)
        }
    }
}

fn action(operation: Value, element: Option<String>, expected: Expected) -> Result<Step, String> {
    if !super::super::valid("Action", &operation) {
        return Err("the step does not form a valid interaction action".into());
    }
    Ok(Step::Act {
        action: operation,
        element,
        expected,
    })
}

fn control_target<'a>(control: &Value, observation: &'a Observation) -> Result<Target<'a>, String> {
    let count = observation.elements.len();
    let number = control
        .as_u64()
        .ok_or(format!("control must be a number from 1 to {count}"))?;
    usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| observation.elements.get(index))
        .map(|element| Target::Control(number as usize, element))
        .ok_or(format!("unknown control {number}; choose 1 to {count}"))
}

fn current_frame<'a>(value: &Value, context: &Context<'a>) -> Result<&'a Frame, String> {
    let frame = context
        .frame
        .ok_or("points need shared visual context; name a control number")?;
    if value["frame"].as_str() != Some(frame.id.as_str())
        || context.observation.frame.as_deref() != Some(frame.id.as_str())
    {
        return Err(format!("stale frame; the current frame is {}", frame.id));
    }
    Ok(frame)
}

fn normalized(point: &Value, frame: &Frame) -> Result<Point, String> {
    let (Some(x), Some(y)) = (point["x"].as_f64(), point["y"].as_f64()) else {
        return Err("point needs numeric x and y".into());
    };
    let (width, height) = (f64::from(frame.width), f64::from(frame.height));
    if !(0.0..width).contains(&x) || !(0.0..height).contains(&y) {
        return Err("point is outside the window".into());
    }
    Ok(Point {
        x: x / width,
        y: y / height,
    })
}

fn stroke(points: &Value, context: &Context<'_>) -> Result<Vec<Point>, String> {
    let frame = current_frame(points, context)?;
    let path = points["path"]
        .as_array()
        .filter(|path| (2..=MAX_POINTS).contains(&path.len()))
        .ok_or(format!("points need a path of 2 to {MAX_POINTS} points"))?;
    path.iter().map(|point| normalized(point, frame)).collect()
}

fn point_target<'a>(point: &Value, context: &Context<'a>) -> Result<Target<'a>, String> {
    let frame = current_frame(point, context)?;
    let point = normalized(point, frame)?;
    let Some(window) = context.observation.window else {
        return Ok(Target::Point(point));
    };
    let at = Point {
        x: point.x * window.width,
        y: point.y * window.height,
    };
    let mut hits = context
        .observation
        .elements
        .iter()
        .enumerate()
        .filter_map(|(index, element)| {
            let bounds = element.bounds?;
            bounds
                .contains(at)
                .then_some((bounds.width * bounds.height, index, element))
        })
        .collect::<Vec<_>>();
    hits.sort_by(|left, right| left.0.total_cmp(&right.0));
    Ok(match hits[..] {
        [(area, index, element), ref rest @ ..]
            if rest.first().is_none_or(|next| next.0 > area) =>
        {
            Target::Control(index + 1, element)
        }
        _ => Target::Point(point),
    })
}
