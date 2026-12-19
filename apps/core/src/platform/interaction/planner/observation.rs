use super::super::{Error, validation};
use serde_json::{Value, json};

const MAX_ELEMENTS: usize = 200;
const MAX_TEXT: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn contains(&self, point: Point) -> bool {
        point.x >= self.x
            && point.y >= self.y
            && point.x < self.x + self.width
            && point.y < self.y + self.height
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub id: String,
    pub role: String,
    pub label: String,
    pub actions: Vec<String>,
    pub editable: bool,
    pub bounds: Option<Rect>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub platform: String,
    pub revision: u64,
    pub frame: Option<String>,
    pub window: Option<Size>,
    pub elements: Vec<Element>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub id: String,
    pub mime_type: String,
    pub base64: String,
    pub width: u32,
    pub height: u32,
    pub captured_ms: u64,
    pub epoch: u64,
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|text| text.chars().count() <= MAX_TEXT && !text.chars().any(char::is_control))
        .map(str::to_owned)
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value[key].as_f64().filter(|number| number.is_finite())
}

fn size(value: &Value) -> Option<Size> {
    let size = Size {
        width: number(value, "width")?,
        height: number(value, "height")?,
    };
    (size.width > 0.0 && size.height > 0.0).then_some(size)
}

fn rect(value: &Value) -> Option<Rect> {
    let size = size(value)?;
    Some(Rect {
        x: number(value, "x")?,
        y: number(value, "y")?,
        width: size.width,
        height: size.height,
    })
}

fn element(value: &Value) -> Option<Element> {
    let id = value["id"].as_str().filter(|id| validation::id(id))?;
    Some(Element {
        id: id.to_owned(),
        role: text(&value["role"])?,
        label: text(&value["label"])?,
        actions: match &value["actions"] {
            Value::Null => Vec::new(),
            Value::Array(actions) => actions.iter().map(text).collect::<Option<_>>()?,
            _ => return None,
        },
        editable: value["editable"].as_bool()?,
        bounds: match &value["bounds"] {
            Value::Null => None,
            bounds => Some(rect(bounds)?),
        },
    })
}

impl Observation {
    pub fn from_value(platform: &str, value: &Value) -> Result<Self, Error> {
        let invalid = || Error("invalid");
        if !matches!(platform, "macos" | "chrome") {
            return Err(Error("unsupported"));
        }
        let elements = value["elements"].as_array().ok_or_else(invalid)?;
        if elements.len() > MAX_ELEMENTS {
            return Err(invalid());
        }
        Ok(Self {
            platform: platform.to_owned(),
            revision: value["revision"]
                .as_u64()
                .filter(|revision| *revision > 0)
                .ok_or_else(invalid)?,
            frame: match &value["frame"] {
                Value::Null => None,
                frame => Some(text(frame).ok_or_else(invalid)?),
            },
            window: match &value["window"] {
                Value::Null => None,
                window => Some(size(window).ok_or_else(invalid)?),
            },
            elements: elements
                .iter()
                .map(element)
                .collect::<Option<_>>()
                .ok_or_else(invalid)?,
        })
    }

    pub(super) fn controls(&self) -> Value {
        Value::Array(
            self.elements
                .iter()
                .enumerate()
                .map(|(index, element)| {
                    json!({
                        "control": index + 1,
                        "role": element.role,
                        "label": element.label,
                        "actions": element.actions,
                        "editable": element.editable,
                    })
                })
                .collect(),
        )
    }
}
