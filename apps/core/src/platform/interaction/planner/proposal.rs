use super::{Channel, Element, Frame, Observation, Point, Step};
use serde_json::{Map, Value, json};
use ycoding_ai::llm;
use ycoding_schema::{JsonValue, parse_json, stringify_json};

pub(super) const TOOL: &str = "live_control_step";
const KEYS: [&str; 9] = [
    "revision",
    "step",
    "control",
    "point",
    "text",
    "key",
    "positionPercent",
    "deltaY",
    "expected",
];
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
            "revision": {"type": "integer", "description": "The revision you were given."},
            "step": {"type": "string", "enum": steps},
            "control": {"type": ["integer", "null"], "description": "Number of one listed control."},
            "point": {"anyOf": [
                {"type": "object", "additionalProperties": false, "required": ["x", "y", "frame"],
                 "properties": {"x": {"type": "number"}, "y": {"type": "number"}, "frame": {"type": "string"}}},
                {"type": "null"}
            ]},
            "text": {"type": ["string", "null"]},
            "key": {"anyOf": [{"type": "string", "enum": ["left", "right"]}, {"type": "null"}]},
            "positionPercent": {"type": ["integer", "null"]},
            "deltaY": {"type": ["integer", "null"]},
            "expected": {"type": "string", "description": "The observable result this step should produce."}
        }
    });
    if !points {
        schema["required"] = json!(
            KEYS.iter()
                .filter(|key| **key != "point")
                .collect::<Vec<_>>()
        );
        if let Some(properties) = schema["properties"].as_object_mut() {
            properties.remove("point");
        }
    }
    parse_json(&schema.to_string()).unwrap_or(JsonValue::Null)
}

pub(super) fn tool(read_only: bool, points: bool) -> llm::ToolDefinition {
    llm::ToolDefinition {
        name: TOOL.into(),
        description: "Propose exactly one next live-control step for the approved target.".into(),
        input_schema: schema(read_only, points),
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
    let expected = field("expected")
        .and_then(Value::as_str)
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
                expected,
            )
        }
        ("scroll", _) => Err("scroll takes no control".into()),
        (_, Target::None) => Err("name one listed control".into()),
        (_, Target::Point(point)) => Ok(Step::Highlight {
            element: None,
            point: Some(point),
            label: expected,
        }),
        ("highlight", Target::Control(_, element)) => Ok(Step::Highlight {
            element: Some(element.id.clone()),
            point: None,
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
            action(Value::Object(operation), Some(element.id.clone()), expected)
        }
    }
}

fn action(operation: Value, element: Option<String>, expected: String) -> Result<Step, String> {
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

fn point_target<'a>(point: &Value, context: &Context<'a>) -> Result<Target<'a>, String> {
    let frame = context
        .frame
        .ok_or("points need shared visual context; name a control number")?;
    if point["frame"].as_str() != Some(frame.id.as_str())
        || context.observation.frame.as_deref() != Some(frame.id.as_str())
    {
        return Err(format!("stale frame; the current frame is {}", frame.id));
    }
    let (Some(x), Some(y)) = (point["x"].as_f64(), point["y"].as_f64()) else {
        return Err("point needs numeric x and y".into());
    };
    let (width, height) = (f64::from(frame.width), f64::from(frame.height));
    if !(0.0..width).contains(&x) || !(0.0..height).contains(&y) {
        return Err("point is outside the window".into());
    }
    let window = context
        .observation
        .window
        .ok_or("the observation has no window geometry")?;
    let point = Point {
        x: x * window.width / width,
        y: y * window.height / height,
    };
    let mut hits = context
        .observation
        .elements
        .iter()
        .enumerate()
        .filter_map(|(index, element)| {
            let bounds = element.bounds?;
            bounds
                .contains(point)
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
