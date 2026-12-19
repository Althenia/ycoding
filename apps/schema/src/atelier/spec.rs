use crate::{JsonObject, JsonValue, LosslessString};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_RECORD_BYTES: usize = 48 * 1024;
pub const MAX_RECORDS: usize = 64;
pub const MAX_TOTAL_BYTES: usize = 192 * 1024;
pub const MAX_BLOCKS: usize = 16;
pub const MAX_NESTING: usize = 32;
pub const MAX_INPUTS: usize = 24;
pub const MAX_NODES: usize = 128;
pub const MAX_CHECKS: usize = 24;
pub const MAX_VIEWS: usize = 12;
pub const MAX_SCENARIOS: usize = 8;
pub const MAX_BINDINGS: usize = 64;
pub const MAX_PARTS: usize = 128;
pub const MAX_EXPRESSION_DEPTH: usize = 12;
pub const MAX_NODE_TERMS: usize = 256;
pub const MAX_TOTAL_TERMS: usize = 2048;
pub const MAX_CHART_POINTS: usize = 241;
pub const MAX_SERIES: usize = 6;
pub const MAX_EVALUATION_WORK: usize = 1_000_000;
pub const MAX_TRIANGLES: usize = 200_000;
pub const MAX_INSTANCES: usize = 64;
pub const MAX_PATH_POINTS: usize = 64;
pub const MAX_MESH_REFERENCES: usize = 8;
pub const MAX_SLIDER_STEPS: f64 = 100_000.0;
pub const MAX_COORDINATE: f64 = 100_000.0;
pub const BLUR_LABEL: &str = "Background blur · illustration";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IssueCode {
    Partial,
    Malformed,
    Unsupported,
    Limit,
    Duplicate,
    Revision,
    Transition,
    Reference,
    Cycle,
    Type,
    Unit,
}

impl IssueCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Partial => "partial",
            Self::Malformed => "malformed",
            Self::Unsupported => "unsupported",
            Self::Limit => "limit",
            Self::Duplicate => "duplicate",
            Self::Revision => "revision",
            Self::Transition => "transition",
            Self::Reference => "reference",
            Self::Cycle => "cycle",
            Self::Type => "type",
            Self::Unit => "unit",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Partial => "Partial UI composition",
            Self::Malformed => "Malformed UI component",
            Self::Unsupported => "Unsupported UI component",
            Self::Limit => "UI composition limit exceeded",
            Self::Duplicate => "Duplicate UI block",
            Self::Revision => "Stale UI block revision",
            Self::Transition => "UI block can no longer change",
            Self::Reference => "UI block references something missing",
            Self::Cycle => "UI block has a circular dependency",
            Self::Type => "UI block mixes incompatible values",
            Self::Unit => "UI block mixes incompatible units",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub code: IssueCode,
    pub path: String,
}

fn fault(code: IssueCode, path: impl Into<String>) -> Fault {
    Fault {
        code,
        path: path.into(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Assembly,
    Simulator,
    Diagram,
    Comparison,
    Process,
    Tool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Inline,
    Wide,
    Split,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Number(f64),
    Bool(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub kind: Kind,
    pub title: String,
    pub fallback: String,
    pub layout: Layout,
    pub inputs: Vec<Input>,
    pub nodes: Vec<Node>,
    pub checks: Vec<Check>,
    pub views: Vec<View>,
    pub scenarios: Vec<Scenario>,
    pub scene: Option<Scene>,
    pub bindings: Vec<Binding>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub id: String,
    pub label: String,
    pub control: Control,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Slider {
        min: f64,
        max: f64,
        step: f64,
        default: f64,
        unit: Option<String>,
    },
    Toggle {
        default: bool,
    },
    Segmented {
        options: Vec<Choice>,
        default: f64,
    },
    Scenario {
        scenarios: Vec<String>,
        default: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: f64,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scenario {
    pub id: String,
    pub label: String,
    pub values: Vec<(String, Value)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub label: String,
    pub unit: Option<String>,
    pub round: u8,
    pub expr: Expr,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Number(f64),
    Bool(bool),
    Ref(String),
    Apply(Op, Vec<Expr>),
    Interp(Box<Expr>, Vec<(f64, f64)>),
    Lookup(Box<Expr>, Vec<(f64, f64)>, Option<f64>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Neg,
    Pow,
    Min,
    Max,
    Sum,
    Mean,
    Abs,
    Floor,
    Ceil,
    Round,
    Sqrt,
    Exp,
    Ln,
    Log10,
    Sin,
    Cos,
    Clamp,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
    Not,
    If,
}

const OPS: [(&str, Op, usize, usize); 31] = [
    ("add", Op::Add, 2, 16),
    ("sub", Op::Sub, 2, 2),
    ("mul", Op::Mul, 2, 16),
    ("div", Op::Div, 2, 2),
    ("neg", Op::Neg, 1, 1),
    ("pow", Op::Pow, 2, 2),
    ("min", Op::Min, 1, 16),
    ("max", Op::Max, 1, 16),
    ("sum", Op::Sum, 1, 64),
    ("mean", Op::Mean, 1, 64),
    ("abs", Op::Abs, 1, 1),
    ("floor", Op::Floor, 1, 1),
    ("ceil", Op::Ceil, 1, 1),
    ("round", Op::Round, 1, 1),
    ("sqrt", Op::Sqrt, 1, 1),
    ("exp", Op::Exp, 1, 1),
    ("ln", Op::Ln, 1, 1),
    ("log10", Op::Log10, 1, 1),
    ("sin", Op::Sin, 1, 1),
    ("cos", Op::Cos, 1, 1),
    ("clamp", Op::Clamp, 3, 3),
    ("lt", Op::Lt, 2, 2),
    ("le", Op::Le, 2, 2),
    ("gt", Op::Gt, 2, 2),
    ("ge", Op::Ge, 2, 2),
    ("eq", Op::Eq, 2, 2),
    ("ne", Op::Ne, 2, 2),
    ("and", Op::And, 2, 16),
    ("or", Op::Or, 2, 16),
    ("not", Op::Not, 1, 1),
    ("if", Op::If, 3, 3),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub id: String,
    pub input: String,
    pub expr: Expr,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub id: String,
    pub title: Option<String>,
    pub body: ViewBody,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ViewBody {
    Scene {
        yaw: f64,
        pitch: f64,
        selected: Option<String>,
    },
    Chart {
        x: String,
        points: usize,
        series: Vec<Series>,
    },
    Values {
        items: Vec<String>,
    },
    Text {
        template: String,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Diagram {
        nodes: Vec<DiagramNode>,
        edges: Vec<Edge>,
    },
    Steps {
        steps: Vec<Step>,
    },
    Blur {
        node: String,
        label: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub node: String,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiagramNode {
    pub id: String,
    pub label: String,
    pub part: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub id: String,
    pub title: String,
    pub text: String,
    pub parts: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Units {
    Millimetre,
    Centimetre,
    Metre,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub units: Units,
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: String,
    pub label: String,
    pub group: Option<String>,
    pub parent: Option<String>,
    pub shape: Shape,
    pub tone: Tone,
    pub position: [f64; 3],
    pub rotation: [f64; 3],
    pub scale: [f64; 3],
    pub pivot: [f64; 3],
    pub axis: [f64; 3],
    pub explode: [f64; 3],
    pub anchor: [f64; 3],
    pub text: Option<String>,
    pub connects: Vec<String>,
    pub instances: Instances,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Box {
        size: [f64; 3],
    },
    Cylinder {
        radius: f64,
        height: f64,
    },
    Cone {
        radius: f64,
        height: f64,
    },
    Sphere {
        radius: f64,
    },
    Torus {
        radius: f64,
        tube: f64,
    },
    Tube {
        points: Vec<[f64; 3]>,
        radius: f64,
        closed: bool,
    },
    Extrude {
        outline: Vec<[f64; 2]>,
        depth: f64,
    },
    Mesh {
        artifact: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
    Z,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Instances {
    Single,
    Radial {
        count: usize,
        radius: f64,
        axis: Axis,
    },
    Offsets(Vec<[f64; 3]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Frame,
    Metal,
    Rubber,
    Accent,
    Muted,
    Glass,
    Warm,
    Cool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub part: String,
    pub property: Property,
    pub node: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Property {
    Highlight,
    Visible,
    Rotation,
    Spin,
    Label,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Record {
    Create {
        id: String,
        spec: Box<Spec>,
    },
    Patch {
        id: String,
        base: u32,
        patch: Box<Patch>,
    },
    Finalize {
        id: String,
        base: u32,
    },
    Invalidate {
        id: String,
        base: u32,
        reason: String,
    },
}

impl Record {
    pub fn id(&self) -> &str {
        match self {
            Self::Create { id, .. }
            | Self::Patch { id, .. }
            | Self::Finalize { id, .. }
            | Self::Invalidate { id, .. } => id,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Patch {
    pub title: Option<String>,
    pub fallback: Option<String>,
    pub layout: Option<Layout>,
    pub inputs: Vec<Input>,
    pub nodes: Vec<Node>,
    pub checks: Vec<Check>,
    pub views: Vec<View>,
    pub scenarios: Vec<Scenario>,
    pub units: Option<Units>,
    pub parts: Vec<Part>,
    pub bindings: Option<Vec<Binding>>,
    pub remove: Vec<String>,
}

struct Obj<'a> {
    map: &'a JsonObject,
    path: String,
}

fn obj<'a>(value: &'a JsonValue, path: &str, allowed: &[&str]) -> Result<Obj<'a>, Fault> {
    let JsonValue::Object(map) = value else {
        return Err(fault(IssueCode::Malformed, path));
    };
    for (key, _) in map.iter() {
        if !key.as_str().is_some_and(|key| allowed.contains(&key)) {
            return Err(fault(IssueCode::Malformed, path));
        }
    }
    Ok(Obj {
        map,
        path: path.into(),
    })
}

fn safe(text: &str, multiline: bool) -> bool {
    !text.chars().any(|c| {
        (c.is_control() && !(multiline && matches!(c, '\n' | '\t')))
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn identifier(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn finite(value: &JsonValue, path: &str) -> Result<f64, Fault> {
    match value {
        JsonValue::Number(number) if number.is_finite() => Ok(*number),
        _ => Err(fault(IssueCode::Malformed, path)),
    }
}

fn text_value(value: &JsonValue, path: &str, max: usize, multiline: bool) -> Result<String, Fault> {
    let JsonValue::String(text) = value else {
        return Err(fault(IssueCode::Malformed, path));
    };
    let text = String::try_from(LosslessString::clone(text))
        .map_err(|_| fault(IssueCode::Malformed, path))?;
    if text.trim().is_empty() || text.len() > max || !safe(&text, multiline) {
        return Err(fault(IssueCode::Malformed, path));
    }
    Ok(text)
}

fn id_value(value: &JsonValue, path: &str) -> Result<String, Fault> {
    let text = text_value(value, path, 64, false)?;
    if !identifier(&text) {
        return Err(fault(IssueCode::Malformed, path));
    }
    Ok(text)
}

impl Obj<'_> {
    fn at(&self, key: &str) -> String {
        format!("{}.{key}", self.path)
    }

    fn get(&self, key: &str) -> Option<&JsonValue> {
        self.map.get(&LosslessString::from(key))
    }

    fn required(&self, key: &str) -> Result<&JsonValue, Fault> {
        self.get(key)
            .ok_or_else(|| fault(IssueCode::Malformed, self.at(key)))
    }

    fn text(&self, key: &str, max: usize) -> Result<String, Fault> {
        text_value(self.required(key)?, &self.at(key), max, false)
    }

    fn prose(&self, key: &str, max: usize) -> Result<String, Fault> {
        text_value(self.required(key)?, &self.at(key), max, true)
    }

    fn optional_text(&self, key: &str, max: usize) -> Result<Option<String>, Fault> {
        self.get(key)
            .map(|value| text_value(value, &self.at(key), max, false))
            .transpose()
    }

    fn optional_prose(&self, key: &str, max: usize) -> Result<Option<String>, Fault> {
        self.get(key)
            .map(|value| text_value(value, &self.at(key), max, true))
            .transpose()
    }

    fn id(&self, key: &str) -> Result<String, Fault> {
        id_value(self.required(key)?, &self.at(key))
    }

    fn optional_id(&self, key: &str) -> Result<Option<String>, Fault> {
        self.get(key)
            .map(|value| id_value(value, &self.at(key)))
            .transpose()
    }

    fn number(&self, key: &str) -> Result<f64, Fault> {
        finite(self.required(key)?, &self.at(key))
    }

    fn optional_number(&self, key: &str) -> Result<Option<f64>, Fault> {
        self.get(key)
            .map(|value| finite(value, &self.at(key)))
            .transpose()
    }

    fn positive(&self, key: &str) -> Result<f64, Fault> {
        let value = self.number(key)?;
        if value <= 0.0 || value > MAX_COORDINATE {
            return Err(fault(IssueCode::Malformed, self.at(key)));
        }
        Ok(value)
    }

    fn integer(&self, key: &str, min: f64, max: f64) -> Result<u32, Fault> {
        let value = self.number(key)?;
        if value.fract() != 0.0 || value < min || value > max {
            return Err(fault(IssueCode::Malformed, self.at(key)));
        }
        Ok(value as u32)
    }

    fn boolean(&self, key: &str) -> Result<Option<bool>, Fault> {
        match self.get(key) {
            None => Ok(None),
            Some(JsonValue::Bool(value)) => Ok(Some(*value)),
            Some(_) => Err(fault(IssueCode::Malformed, self.at(key))),
        }
    }

    fn list(&self, key: &str, min: usize, max: usize) -> Result<&[JsonValue], Fault> {
        list(self.required(key)?, &self.at(key), min, max)
    }

    fn optional_list(&self, key: &str, max: usize) -> Result<&[JsonValue], Fault> {
        match self.get(key) {
            None => Ok(&[]),
            Some(value) => list(value, &self.at(key), 0, max),
        }
    }

    fn tag<T: Copy>(&self, key: &str, table: &[(&str, T)]) -> Result<T, Fault> {
        let value = self.required(key)?;
        tag(value, &self.at(key), table)
    }

    fn optional_tag<T: Copy>(&self, key: &str, table: &[(&str, T)]) -> Result<Option<T>, Fault> {
        self.get(key)
            .map(|value| tag(value, &self.at(key), table))
            .transpose()
    }

    fn vector(&self, key: &str, default: [f64; 3]) -> Result<[f64; 3], Fault> {
        match self.get(key) {
            None => Ok(default),
            Some(value) => vector(value, &self.at(key)),
        }
    }

    fn ids(&self, key: &str, max: usize) -> Result<Vec<String>, Fault> {
        let path = self.at(key);
        self.optional_list(key, max)?
            .iter()
            .enumerate()
            .map(|(index, value)| id_value(value, &format!("{path}[{index}]")))
            .collect()
    }
}

fn list<'a>(
    value: &'a JsonValue,
    path: &str,
    min: usize,
    max: usize,
) -> Result<&'a [JsonValue], Fault> {
    match value {
        JsonValue::Array(values) if values.len() < min => Err(fault(IssueCode::Malformed, path)),
        JsonValue::Array(values) if values.len() > max => Err(fault(IssueCode::Limit, path)),
        JsonValue::Array(values) => Ok(values),
        _ => Err(fault(IssueCode::Malformed, path)),
    }
}

fn tag<T: Copy>(value: &JsonValue, path: &str, table: &[(&str, T)]) -> Result<T, Fault> {
    let JsonValue::String(text) = value else {
        return Err(fault(IssueCode::Malformed, path));
    };
    table
        .iter()
        .find(|(name, _)| text.as_str() == Some(name))
        .map(|(_, value)| *value)
        .ok_or_else(|| fault(IssueCode::Unsupported, path))
}

fn vector(value: &JsonValue, path: &str) -> Result<[f64; 3], Fault> {
    let values = list(value, path, 3, 3)?;
    let mut result = [0.0; 3];
    for (slot, value) in result.iter_mut().zip(values) {
        *slot = finite(value, path)?;
        if slot.abs() > MAX_COORDINATE {
            return Err(fault(IssueCode::Limit, path));
        }
    }
    Ok(result)
}

fn plane(value: &JsonValue, path: &str) -> Result<[f64; 2], Fault> {
    let values = list(value, path, 2, 2)?;
    let x = finite(&values[0], path)?;
    let y = finite(&values[1], path)?;
    if x.abs() > MAX_COORDINATE || y.abs() > MAX_COORDINATE {
        return Err(fault(IssueCode::Limit, path));
    }
    Ok([x, y])
}

fn each<T>(
    values: &[JsonValue],
    path: &str,
    decode: impl Fn(&JsonValue, &str) -> Result<T, Fault>,
) -> Result<Vec<T>, Fault> {
    values
        .iter()
        .enumerate()
        .map(|(index, value)| decode(value, &format!("{path}[{index}]")))
        .collect()
}

const KINDS: [(&str, Kind); 6] = [
    ("assembly", Kind::Assembly),
    ("simulator", Kind::Simulator),
    ("diagram", Kind::Diagram),
    ("comparison", Kind::Comparison),
    ("process", Kind::Process),
    ("tool", Kind::Tool),
];
const LAYOUTS: [(&str, Layout); 3] = [
    ("inline", Layout::Inline),
    ("wide", Layout::Wide),
    ("split", Layout::Split),
];
const UNITS: [(&str, Units); 3] = [
    ("mm", Units::Millimetre),
    ("cm", Units::Centimetre),
    ("m", Units::Metre),
];
const TONES: [(&str, Tone); 8] = [
    ("frame", Tone::Frame),
    ("metal", Tone::Metal),
    ("rubber", Tone::Rubber),
    ("accent", Tone::Accent),
    ("muted", Tone::Muted),
    ("glass", Tone::Glass),
    ("warm", Tone::Warm),
    ("cool", Tone::Cool),
];
const AXES: [(&str, Axis); 3] = [("x", Axis::X), ("y", Axis::Y), ("z", Axis::Z)];
const PROPERTIES: [(&str, Property); 5] = [
    ("highlight", Property::Highlight),
    ("visible", Property::Visible),
    ("rotation", Property::Rotation),
    ("spin", Property::Spin),
    ("label", Property::Label),
];

const SECTIONS: [&str; 8] = [
    "inputs",
    "nodes",
    "checks",
    "views",
    "scenarios",
    "scene",
    "bindings",
    "layout",
];

pub fn record(value: &JsonValue) -> Result<Record, Fault> {
    let head = match value {
        JsonValue::Object(map) => map,
        _ => return Err(fault(IssueCode::Malformed, "$")),
    };
    let op = head.get(&LosslessString::from("op"));
    let allowed: Vec<&str> = match op.and_then(|op| match op {
        JsonValue::String(text) => text.as_str(),
        _ => None,
    }) {
        Some("create") => [
            &["v", "op", "id", "kind", "title", "fallback"][..],
            &SECTIONS,
        ]
        .concat(),
        Some("patch") => [
            &["v", "op", "id", "base", "title", "fallback", "remove"][..],
            &SECTIONS,
        ]
        .concat(),
        Some("finalize") => vec!["v", "op", "id", "base"],
        Some("invalidate") => vec!["v", "op", "id", "base", "reason"],
        Some(_) => return Err(fault(IssueCode::Unsupported, "$.op")),
        None => return Err(fault(IssueCode::Malformed, "$.op")),
    };
    let fields = obj(value, "$", &allowed)?;
    if fields.number("v")? != 2.0 {
        return Err(fault(IssueCode::Unsupported, "$.v"));
    }
    let id = fields.id("id")?;
    let base = || fields.integer("base", 1.0, u32::MAX as f64);
    match fields.text("op", 16)?.as_str() {
        "create" => Ok(Record::Create {
            id,
            spec: Box::new(create(&fields)?),
        }),
        "patch" => Ok(Record::Patch {
            id,
            base: base()?,
            patch: Box::new(patch(&fields)?),
        }),
        "finalize" => Ok(Record::Finalize { id, base: base()? }),
        _ => Ok(Record::Invalidate {
            id,
            base: base()?,
            reason: fields.prose("reason", 512)?,
        }),
    }
}

fn create(fields: &Obj) -> Result<Spec, Fault> {
    let scene = fields
        .get("scene")
        .map(|value| scene(value, &fields.at("scene"), true))
        .transpose()?
        .map(|(units, parts)| Scene {
            units: units.unwrap_or(Units::Metre),
            parts,
        });
    Ok(Spec {
        kind: fields.tag("kind", &KINDS)?,
        title: fields.text("title", 160)?,
        fallback: fields.prose("fallback", 2048)?,
        layout: fields
            .optional_tag("layout", &LAYOUTS)?
            .unwrap_or(Layout::Inline),
        inputs: each(
            fields.optional_list("inputs", MAX_INPUTS)?,
            &fields.at("inputs"),
            input,
        )?,
        nodes: each(
            fields.optional_list("nodes", MAX_NODES)?,
            &fields.at("nodes"),
            node,
        )?,
        checks: each(
            fields.optional_list("checks", MAX_CHECKS)?,
            &fields.at("checks"),
            check,
        )?,
        views: each(
            fields.optional_list("views", MAX_VIEWS)?,
            &fields.at("views"),
            view,
        )?,
        scenarios: each(
            fields.optional_list("scenarios", MAX_SCENARIOS)?,
            &fields.at("scenarios"),
            scenario,
        )?,
        scene,
        bindings: each(
            fields.optional_list("bindings", MAX_BINDINGS)?,
            &fields.at("bindings"),
            binding,
        )?,
    })
}

fn patch(fields: &Obj) -> Result<Patch, Fault> {
    let (units, parts) = match fields.get("scene") {
        Some(value) => scene(value, &fields.at("scene"), false)?,
        None => (None, Vec::new()),
    };
    Ok(Patch {
        title: fields.optional_text("title", 160)?,
        fallback: fields.optional_prose("fallback", 2048)?,
        layout: fields.optional_tag("layout", &LAYOUTS)?,
        inputs: each(
            fields.optional_list("inputs", MAX_INPUTS)?,
            &fields.at("inputs"),
            input,
        )?,
        nodes: each(
            fields.optional_list("nodes", MAX_NODES)?,
            &fields.at("nodes"),
            node,
        )?,
        checks: each(
            fields.optional_list("checks", MAX_CHECKS)?,
            &fields.at("checks"),
            check,
        )?,
        views: each(
            fields.optional_list("views", MAX_VIEWS)?,
            &fields.at("views"),
            view,
        )?,
        scenarios: each(
            fields.optional_list("scenarios", MAX_SCENARIOS)?,
            &fields.at("scenarios"),
            scenario,
        )?,
        units,
        parts,
        bindings: fields
            .get("bindings")
            .map(|value| {
                each(
                    list(value, &fields.at("bindings"), 0, MAX_BINDINGS)?,
                    &fields.at("bindings"),
                    binding,
                )
            })
            .transpose()?,
        remove: fields.ids("remove", 64)?,
    })
}

fn input(value: &JsonValue, path: &str) -> Result<Input, Fault> {
    let kind = match value {
        JsonValue::Object(map) => map.get(&LosslessString::from("type")),
        _ => None,
    };
    let kind = kind
        .map(|kind| {
            tag(
                kind,
                &format!("{path}.type"),
                &[
                    ("slider", 0),
                    ("toggle", 1),
                    ("segmented", 2),
                    ("scenario", 3),
                ],
            )
        })
        .transpose()?
        .ok_or_else(|| fault(IssueCode::Malformed, path))?;
    let allowed: &[&str] = match kind {
        0 => &[
            "id", "type", "label", "min", "max", "step", "default", "unit",
        ],
        1 => &["id", "type", "label", "default"],
        2 => &["id", "type", "label", "options", "default"],
        _ => &["id", "type", "label", "scenarios", "default"],
    };
    let fields = obj(value, path, allowed)?;
    let control = match kind {
        0 => Control::Slider {
            min: fields.number("min")?,
            max: fields.number("max")?,
            step: fields.number("step")?,
            default: fields.number("default")?,
            unit: fields.optional_text("unit", 16)?,
        },
        1 => Control::Toggle {
            default: fields
                .boolean("default")?
                .ok_or_else(|| fault(IssueCode::Malformed, fields.at("default")))?,
        },
        2 => Control::Segmented {
            options: each(
                fields.list("options", 2, 12)?,
                &fields.at("options"),
                |value, path| {
                    let option = obj(value, path, &["value", "label"])?;
                    Ok(Choice {
                        value: option.number("value")?,
                        label: option.text("label", 80)?,
                    })
                },
            )?,
            default: fields.number("default")?,
        },
        _ => Control::Scenario {
            scenarios: each(
                fields.list("scenarios", 2, MAX_SCENARIOS)?,
                &fields.at("scenarios"),
                id_value,
            )?,
            default: fields.number("default")?,
        },
    };
    Ok(Input {
        id: fields.id("id")?,
        label: fields.text("label", 80)?,
        control,
    })
}

fn scenario(value: &JsonValue, path: &str) -> Result<Scenario, Fault> {
    let fields = obj(value, path, &["id", "label", "values"])?;
    let JsonValue::Object(map) = fields.required("values")? else {
        return Err(fault(IssueCode::Malformed, fields.at("values")));
    };
    if map.len() > MAX_INPUTS {
        return Err(fault(IssueCode::Limit, fields.at("values")));
    }
    let mut values = Vec::with_capacity(map.len());
    for (key, value) in map.iter() {
        let at = fields.at("values");
        let key = key
            .as_str()
            .filter(|key| identifier(key))
            .ok_or_else(|| fault(IssueCode::Malformed, at.clone()))?;
        let value = match value {
            JsonValue::Bool(flag) => Value::Bool(*flag),
            other => Value::Number(finite(other, &at)?),
        };
        values.push((key.to_owned(), value));
    }
    Ok(Scenario {
        id: fields.id("id")?,
        label: fields.text("label", 80)?,
        values,
    })
}

fn node(value: &JsonValue, path: &str) -> Result<Node, Fault> {
    let fields = obj(value, path, &["id", "label", "unit", "round", "expr"])?;
    Ok(Node {
        id: fields.id("id")?,
        label: fields.text("label", 80)?,
        unit: fields.optional_text("unit", 16)?,
        round: match fields.get("round") {
            None => 2,
            Some(_) => fields.integer("round", 0.0, 6.0)? as u8,
        },
        expr: expression(fields.required("expr")?, &fields.at("expr"), 1)?,
    })
}

fn check(value: &JsonValue, path: &str) -> Result<Check, Fault> {
    let fields = obj(value, path, &["id", "input", "expr", "message"])?;
    Ok(Check {
        id: fields.id("id")?,
        input: fields.id("input")?,
        expr: expression(fields.required("expr")?, &fields.at("expr"), 1)?,
        message: fields.text("message", 160)?,
    })
}

fn expression(value: &JsonValue, path: &str, depth: usize) -> Result<Expr, Fault> {
    if depth > MAX_EXPRESSION_DEPTH {
        return Err(fault(IssueCode::Limit, path));
    }
    let map = match value {
        JsonValue::Number(_) => return finite(value, path).map(Expr::Number),
        JsonValue::Bool(flag) => return Ok(Expr::Bool(*flag)),
        JsonValue::Object(map) => map,
        _ => return Err(fault(IssueCode::Malformed, path)),
    };
    if map.get(&LosslessString::from("ref")).is_some() {
        let fields = obj(value, path, &["ref"])?;
        return Ok(Expr::Ref(fields.id("ref")?));
    }
    let name = match map.get(&LosslessString::from("op")) {
        Some(JsonValue::String(name)) => name.as_str().unwrap_or_default().to_owned(),
        _ => return Err(fault(IssueCode::Malformed, path)),
    };
    let table = |key: &str, fields: &Obj| -> Result<Vec<(f64, f64)>, Fault> {
        each(fields.list(key, 1, 64)?, &fields.at(key), |value, path| {
            let pair = plane(value, path)?;
            Ok((pair[0], pair[1]))
        })
    };
    match name.as_str() {
        "interp" => {
            let fields = obj(value, path, &["op", "x", "points"])?;
            let points = table("points", &fields)?;
            if points.len() < 2 || points.windows(2).any(|pair| pair[1].0 <= pair[0].0) {
                return Err(fault(IssueCode::Malformed, fields.at("points")));
            }
            Ok(Expr::Interp(
                Box::new(expression(
                    fields.required("x")?,
                    &fields.at("x"),
                    depth + 1,
                )?),
                points,
            ))
        }
        "lookup" => {
            let fields = obj(value, path, &["op", "key", "table", "default"])?;
            let entries = table("table", &fields)?;
            let mut keys = BTreeSet::new();
            if entries.iter().any(|(key, _)| !keys.insert(key.to_bits())) {
                return Err(fault(IssueCode::Duplicate, fields.at("table")));
            }
            Ok(Expr::Lookup(
                Box::new(expression(
                    fields.required("key")?,
                    &fields.at("key"),
                    depth + 1,
                )?),
                entries,
                fields.optional_number("default")?,
            ))
        }
        _ => {
            let fields = obj(value, path, &["op", "args"])?;
            let &(_, op, min, max) = OPS
                .iter()
                .find(|(known, ..)| *known == name)
                .ok_or_else(|| fault(IssueCode::Unsupported, fields.at("op")))?;
            let args = list(fields.required("args")?, &fields.at("args"), 0, 64)?;
            if !(min..=max).contains(&args.len()) {
                return Err(fault(IssueCode::Malformed, fields.at("args")));
            }
            Ok(Expr::Apply(
                op,
                each(args, &fields.at("args"), |value, path| {
                    expression(value, path, depth + 1)
                })?,
            ))
        }
    }
}

fn view(value: &JsonValue, path: &str) -> Result<View, Fault> {
    let kind = match value {
        JsonValue::Object(map) => map.get(&LosslessString::from("type")),
        _ => None,
    }
    .ok_or_else(|| fault(IssueCode::Malformed, path))?;
    let kind = tag(
        kind,
        &format!("{path}.type"),
        &[
            ("scene", 0),
            ("chart", 1),
            ("values", 2),
            ("text", 3),
            ("table", 4),
            ("diagram", 5),
            ("steps", 6),
            ("blur", 7),
        ],
    )?;
    let extra: &[&str] = match kind {
        0 => &["yaw", "pitch", "selected"],
        1 => &["x", "points", "series"],
        2 => &["items"],
        3 => &["template"],
        4 => &["columns", "rows"],
        5 => &["nodes", "edges"],
        6 => &["steps"],
        _ => &["node", "label"],
    };
    let fields = obj(value, path, &[&["id", "type", "title"][..], extra].concat())?;
    let body = match kind {
        0 => ViewBody::Scene {
            yaw: fields.optional_number("yaw")?.unwrap_or(30.0),
            pitch: fields.optional_number("pitch")?.unwrap_or(20.0),
            selected: fields.optional_id("selected")?,
        },
        1 => ViewBody::Chart {
            x: fields.id("x")?,
            points: fields.integer("points", 2.0, MAX_CHART_POINTS as f64)? as usize,
            series: each(
                fields.list("series", 1, MAX_SERIES)?,
                &fields.at("series"),
                |value, path| {
                    let series = obj(value, path, &["node", "label"])?;
                    Ok(Series {
                        node: series.id("node")?,
                        label: series.optional_text("label", 80)?,
                    })
                },
            )?,
        },
        2 => ViewBody::Values {
            items: each(fields.list("items", 1, 16)?, &fields.at("items"), id_value)?,
        },
        3 => ViewBody::Text {
            template: fields.prose("template", 1024)?,
        },
        4 => {
            let columns = each(
                fields.list("columns", 1, 8)?,
                &fields.at("columns"),
                |value, path| text_value(value, path, 80, false),
            )?;
            let rows = each(
                fields.list("rows", 1, 64)?,
                &fields.at("rows"),
                |value, path| {
                    let cells = list(value, path, columns.len(), columns.len())?;
                    each(cells, path, |cell, path| {
                        if matches!(cell, JsonValue::String(text) if text.is_empty()) {
                            return Ok(String::new());
                        }
                        text_value(cell, path, 256, false)
                    })
                },
            )?;
            ViewBody::Table { columns, rows }
        }
        5 => ViewBody::Diagram {
            nodes: each(
                fields.list("nodes", 1, 64)?,
                &fields.at("nodes"),
                |value, path| {
                    let node = obj(value, path, &["id", "label", "part"])?;
                    Ok(DiagramNode {
                        id: node.id("id")?,
                        label: node.text("label", 80)?,
                        part: node.optional_id("part")?,
                    })
                },
            )?,
            edges: each(
                fields.optional_list("edges", 128)?,
                &fields.at("edges"),
                |value, path| {
                    let edge = obj(value, path, &["from", "to", "label"])?;
                    Ok(Edge {
                        from: edge.id("from")?,
                        to: edge.id("to")?,
                        label: edge.optional_text("label", 80)?,
                    })
                },
            )?,
        },
        6 => ViewBody::Steps {
            steps: each(
                fields.list("steps", 1, 32)?,
                &fields.at("steps"),
                |value, path| {
                    let step = obj(value, path, &["id", "title", "text", "parts"])?;
                    Ok(Step {
                        id: step.id("id")?,
                        title: step.text("title", 160)?,
                        text: step.prose("text", 1024)?,
                        parts: step.ids("parts", 16)?,
                    })
                },
            )?,
        },
        _ => ViewBody::Blur {
            node: fields.id("node")?,
            label: fields
                .optional_text("label", 80)?
                .unwrap_or_else(|| BLUR_LABEL.to_owned()),
        },
    };
    Ok(View {
        id: fields.id("id")?,
        title: fields.optional_text("title", 160)?,
        body,
    })
}

fn scene(value: &JsonValue, path: &str, create: bool) -> Result<(Option<Units>, Vec<Part>), Fault> {
    let fields = obj(value, path, &["units", "parts"])?;
    let parts = if create {
        fields.list("parts", 1, MAX_PARTS)?
    } else {
        fields.optional_list("parts", MAX_PARTS)?
    };
    Ok((
        fields.optional_tag("units", &UNITS)?,
        each(parts, &fields.at("parts"), part)?,
    ))
}

fn part(value: &JsonValue, path: &str) -> Result<Part, Fault> {
    let fields = obj(
        value,
        path,
        &[
            "id",
            "label",
            "group",
            "parent",
            "shape",
            "tone",
            "position",
            "rotation",
            "scale",
            "pivot",
            "axis",
            "explode",
            "anchor",
            "text",
            "connects",
            "instances",
        ],
    )?;
    let scale = fields.vector("scale", [1.0; 3])?;
    if scale.iter().any(|value| *value <= 0.0) {
        return Err(fault(IssueCode::Malformed, fields.at("scale")));
    }
    let axis = fields.vector("axis", [0.0, 1.0, 0.0])?;
    if axis.iter().all(|value| *value == 0.0) {
        return Err(fault(IssueCode::Malformed, fields.at("axis")));
    }
    Ok(Part {
        id: fields.id("id")?,
        label: fields.text("label", 80)?,
        group: fields.optional_id("group")?,
        parent: fields.optional_id("parent")?,
        shape: shape(fields.required("shape")?, &fields.at("shape"))?,
        tone: fields.optional_tag("tone", &TONES)?.unwrap_or(Tone::Metal),
        position: fields.vector("position", [0.0; 3])?,
        rotation: fields.vector("rotation", [0.0; 3])?,
        scale,
        pivot: fields.vector("pivot", [0.0; 3])?,
        axis,
        explode: fields.vector("explode", [0.0; 3])?,
        anchor: fields.vector("anchor", [0.0; 3])?,
        text: fields.optional_prose("text", 1024)?,
        connects: fields.ids("connects", 16)?,
        instances: match fields.get("instances") {
            None => Instances::Single,
            Some(value) => instances(value, &fields.at("instances"))?,
        },
    })
}

fn instances(value: &JsonValue, path: &str) -> Result<Instances, Fault> {
    let fields = obj(value, path, &["count", "radius", "axis", "offsets"])?;
    if fields.get("offsets").is_some() {
        if fields.get("count").is_some()
            || fields.get("radius").is_some()
            || fields.get("axis").is_some()
        {
            return Err(fault(IssueCode::Malformed, path));
        }
        return Ok(Instances::Offsets(each(
            fields.list("offsets", 1, MAX_INSTANCES)?,
            &fields.at("offsets"),
            vector,
        )?));
    }
    Ok(Instances::Radial {
        count: fields.integer("count", 1.0, MAX_INSTANCES as f64)? as usize,
        radius: fields.positive("radius")?,
        axis: fields.optional_tag("axis", &AXES)?.unwrap_or(Axis::Z),
    })
}

fn shape(value: &JsonValue, path: &str) -> Result<Shape, Fault> {
    let kind = match value {
        JsonValue::Object(map) => map.get(&LosslessString::from("type")),
        _ => None,
    }
    .ok_or_else(|| fault(IssueCode::Malformed, path))?;
    let kind = tag(
        kind,
        &format!("{path}.type"),
        &[
            ("box", 0),
            ("cylinder", 1),
            ("cone", 2),
            ("sphere", 3),
            ("torus", 4),
            ("tube", 5),
            ("extrude", 6),
            ("mesh", 7),
        ],
    )?;
    let extra: &[&str] = match kind {
        0 => &["size"],
        1 | 2 => &["radius", "height"],
        3 => &["radius"],
        4 => &["radius", "tube"],
        5 => &["points", "radius", "closed"],
        6 => &["outline", "depth"],
        _ => &["artifact"],
    };
    let fields = obj(value, path, &[&["type"][..], extra].concat())?;
    Ok(match kind {
        0 => {
            let size = vector(fields.required("size")?, &fields.at("size"))?;
            if size.iter().any(|value| *value <= 0.0) {
                return Err(fault(IssueCode::Malformed, fields.at("size")));
            }
            Shape::Box { size }
        }
        1 => Shape::Cylinder {
            radius: fields.positive("radius")?,
            height: fields.positive("height")?,
        },
        2 => Shape::Cone {
            radius: fields.positive("radius")?,
            height: fields.positive("height")?,
        },
        3 => Shape::Sphere {
            radius: fields.positive("radius")?,
        },
        4 => Shape::Torus {
            radius: fields.positive("radius")?,
            tube: fields.positive("tube")?,
        },
        5 => Shape::Tube {
            points: each(
                fields.list("points", 2, MAX_PATH_POINTS)?,
                &fields.at("points"),
                vector,
            )?,
            radius: fields.positive("radius")?,
            closed: fields.boolean("closed")?.unwrap_or(false),
        },
        6 => Shape::Extrude {
            outline: each(
                fields.list("outline", 3, MAX_PATH_POINTS)?,
                &fields.at("outline"),
                plane,
            )?,
            depth: fields.positive("depth")?,
        },
        _ => {
            let artifact = fields.text("artifact", 128)?;
            if !artifact
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                return Err(fault(IssueCode::Malformed, fields.at("artifact")));
            }
            Shape::Mesh { artifact }
        }
    })
}

fn binding(value: &JsonValue, path: &str) -> Result<Binding, Fault> {
    let fields = obj(value, path, &["part", "property", "node"])?;
    Ok(Binding {
        part: fields.id("part")?,
        property: fields.tag("property", &PROPERTIES)?,
        node: fields.id("node")?,
    })
}

pub fn apply(spec: &Spec, patch: &Patch) -> Spec {
    fn upsert<T: Clone>(items: &mut Vec<T>, updates: &[T], key: impl Fn(&T) -> &str) {
        for update in updates {
            match items.iter_mut().find(|item| key(item) == key(update)) {
                Some(item) => *item = update.clone(),
                None => items.push(update.clone()),
            }
        }
    }
    let mut next = spec.clone();
    if let Some(title) = &patch.title {
        next.title = title.clone();
    }
    if let Some(fallback) = &patch.fallback {
        next.fallback = fallback.clone();
    }
    if let Some(layout) = patch.layout {
        next.layout = layout;
    }
    upsert(&mut next.inputs, &patch.inputs, |item| &item.id);
    upsert(&mut next.nodes, &patch.nodes, |item| &item.id);
    upsert(&mut next.checks, &patch.checks, |item| &item.id);
    upsert(&mut next.views, &patch.views, |item| &item.id);
    upsert(&mut next.scenarios, &patch.scenarios, |item| &item.id);
    if patch.units.is_some() || !patch.parts.is_empty() {
        let scene = next.scene.get_or_insert(Scene {
            units: Units::Metre,
            parts: Vec::new(),
        });
        if let Some(units) = patch.units {
            scene.units = units;
        }
        upsert(&mut scene.parts, &patch.parts, |item| &item.id);
    }
    if let Some(bindings) = &patch.bindings {
        next.bindings = bindings.clone();
    }
    let removed = |id: &str| patch.remove.iter().any(|item| item == id);
    next.inputs.retain(|item| !removed(&item.id));
    next.nodes.retain(|item| !removed(&item.id));
    next.checks.retain(|item| !removed(&item.id));
    next.views.retain(|item| !removed(&item.id));
    next.scenarios.retain(|item| !removed(&item.id));
    if let Some(scene) = &mut next.scene {
        scene.parts.retain(|item| !removed(&item.id));
    }
    next
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    Number,
    Bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Dimension {
    Any,
    Known(String),
    Derived,
}

pub fn validate(spec: &Spec) -> Result<(), Fault> {
    let limit = |count: usize, max: usize, path: &str| {
        if count > max {
            Err(fault(IssueCode::Limit, path))
        } else {
            Ok(())
        }
    };
    limit(spec.inputs.len(), MAX_INPUTS, "inputs")?;
    limit(spec.nodes.len(), MAX_NODES, "nodes")?;
    limit(spec.checks.len(), MAX_CHECKS, "checks")?;
    limit(spec.views.len(), MAX_VIEWS, "views")?;
    limit(spec.scenarios.len(), MAX_SCENARIOS, "scenarios")?;
    limit(spec.bindings.len(), MAX_BINDINGS, "bindings")?;
    let parts = spec.scene.as_ref().map_or(&[][..], |scene| &scene.parts);
    limit(parts.len(), MAX_PARTS, "scene.parts")?;
    let values = spec
        .inputs
        .iter()
        .map(|item| &item.id)
        .chain(spec.nodes.iter().map(|item| &item.id));
    unique(values)?;
    unique(spec.checks.iter().map(|item| &item.id))?;
    unique(spec.views.iter().map(|item| &item.id))?;
    unique(spec.scenarios.iter().map(|item| &item.id))?;
    unique(parts.iter().map(|item| &item.id))?;
    inputs(spec)?;
    let types = graph(spec)?;
    for check in &spec.checks {
        let input = spec.inputs.iter().find(|input| input.id == check.input);
        if input.is_none_or(|input| matches!(input.control, Control::Scenario { .. })) {
            return Err(fault(IssueCode::Reference, check.id.clone()));
        }
        let mut terms = 0;
        if infer(&types, &check.expr, &mut terms, &check.id)?.0 != Type::Bool {
            return Err(fault(IssueCode::Type, check.id.clone()));
        }
    }
    assembly(spec)?;
    views(spec, &types)?;
    for binding in &spec.bindings {
        if !parts.iter().any(|part| part.id == binding.part) {
            return Err(fault(IssueCode::Reference, binding.part.clone()));
        }
        let wanted = match binding.property {
            Property::Highlight | Property::Visible => Type::Bool,
            Property::Rotation | Property::Spin | Property::Label => Type::Number,
        };
        match types.get(binding.node.as_str()) {
            None => return Err(fault(IssueCode::Reference, binding.node.clone())),
            Some((kind, _)) if *kind != wanted => {
                return Err(fault(IssueCode::Type, binding.node.clone()));
            }
            Some(_) => (),
        }
    }
    Ok(())
}

fn unique<'a>(ids: impl Iterator<Item = &'a String>) -> Result<(), Fault> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if !seen.insert(id.as_str()) {
            return Err(fault(IssueCode::Duplicate, id.clone()));
        }
    }
    Ok(())
}

fn inputs(spec: &Spec) -> Result<(), Fault> {
    for input in &spec.inputs {
        let bad = |code| Err(fault(code, input.id.clone()));
        match &input.control {
            Control::Slider {
                min,
                max,
                step,
                default,
                ..
            } => {
                if min >= max || *step <= 0.0 || default < min || default > max {
                    return bad(IssueCode::Malformed);
                }
                if (max - min) / step > MAX_SLIDER_STEPS {
                    return bad(IssueCode::Limit);
                }
            }
            Control::Toggle { .. } => (),
            Control::Segmented { options, default } => {
                let mut seen = BTreeSet::new();
                if options
                    .iter()
                    .any(|option| !seen.insert(option.value.to_bits()))
                {
                    return bad(IssueCode::Duplicate);
                }
                if !options.iter().any(|option| option.value == *default) {
                    return bad(IssueCode::Malformed);
                }
            }
            Control::Scenario { scenarios, default } => {
                let mut seen = BTreeSet::new();
                if scenarios.iter().any(|id| !seen.insert(id)) {
                    return bad(IssueCode::Duplicate);
                }
                if scenarios
                    .iter()
                    .any(|id| !spec.scenarios.iter().any(|scenario| &scenario.id == id))
                {
                    return bad(IssueCode::Reference);
                }
                if *default < 0.0 || *default > (scenarios.len() - 1) as f64 {
                    return bad(IssueCode::Malformed);
                }
            }
        }
    }
    for scenario in &spec.scenarios {
        let mut seen = BTreeSet::new();
        for (id, value) in &scenario.values {
            if !seen.insert(id) {
                return Err(fault(IssueCode::Duplicate, scenario.id.clone()));
            }
            let input = spec
                .inputs
                .iter()
                .find(|input| &input.id == id)
                .ok_or_else(|| fault(IssueCode::Reference, scenario.id.clone()))?;
            let fits = match (&input.control, value) {
                (Control::Slider { min, max, .. }, Value::Number(number)) => {
                    number >= min && number <= max
                }
                (Control::Segmented { options, .. }, Value::Number(number)) => {
                    options.iter().any(|option| option.value == *number)
                }
                (Control::Toggle { .. }, Value::Bool(_)) => true,
                _ => false,
            };
            if !fits {
                return Err(fault(IssueCode::Type, scenario.id.clone()));
            }
        }
    }
    Ok(())
}

type Types<'a> = BTreeMap<&'a str, (Type, Dimension)>;

fn graph(spec: &Spec) -> Result<Types<'_>, Fault> {
    let mut types: Types = BTreeMap::new();
    for input in &spec.inputs {
        let entry = match &input.control {
            Control::Slider { unit, .. } => (
                Type::Number,
                unit.clone().map_or(Dimension::Any, Dimension::Known),
            ),
            Control::Segmented { .. } => (Type::Number, Dimension::Any),
            Control::Toggle { .. } => (Type::Bool, Dimension::Any),
            Control::Scenario { .. } => continue,
        };
        types.insert(&input.id, entry);
    }
    let order = order(spec)?;
    let mut total = 0;
    for index in order {
        let node = &spec.nodes[index];
        let mut terms = 0;
        let (kind, dimension) = infer(&types, &node.expr, &mut terms, &node.id)?;
        if terms > MAX_NODE_TERMS {
            return Err(fault(IssueCode::Limit, node.id.clone()));
        }
        total += terms;
        let dimension = match (&node.unit, dimension) {
            (Some(unit), Dimension::Known(found)) if *unit != found => {
                return Err(fault(IssueCode::Unit, node.id.clone()));
            }
            (Some(unit), _) => Dimension::Known(unit.clone()),
            (None, dimension) => dimension,
        };
        types.insert(&node.id, (kind, dimension));
    }
    if total > MAX_TOTAL_TERMS {
        return Err(fault(IssueCode::Limit, "nodes"));
    }
    Ok(types)
}

pub fn order(spec: &Spec) -> Result<Vec<usize>, Fault> {
    let index: BTreeMap<&str, usize> = spec
        .nodes
        .iter()
        .enumerate()
        .map(|(position, node)| (node.id.as_str(), position))
        .collect();
    let mut state = vec![0u8; spec.nodes.len()];
    let mut result = Vec::with_capacity(spec.nodes.len());
    fn visit(
        spec: &Spec,
        index: &BTreeMap<&str, usize>,
        state: &mut [u8],
        result: &mut Vec<usize>,
        at: usize,
    ) -> Result<(), Fault> {
        match state[at] {
            2 => return Ok(()),
            1 => return Err(fault(IssueCode::Cycle, spec.nodes[at].id.clone())),
            _ => state[at] = 1,
        }
        let mut refs = Vec::new();
        references(&spec.nodes[at].expr, &mut refs);
        for name in refs {
            match index.get(name) {
                Some(&next) => visit(spec, index, state, result, next)?,
                None if spec.inputs.iter().any(|input| {
                    input.id == name && !matches!(input.control, Control::Scenario { .. })
                }) => {}
                None => return Err(fault(IssueCode::Reference, name.to_owned())),
            }
        }
        state[at] = 2;
        result.push(at);
        Ok(())
    }
    for at in 0..spec.nodes.len() {
        visit(spec, &index, &mut state, &mut result, at)?;
    }
    Ok(result)
}

pub fn references<'a>(expr: &'a Expr, into: &mut Vec<&'a str>) {
    match expr {
        Expr::Number(_) | Expr::Bool(_) => (),
        Expr::Ref(name) => into.push(name),
        Expr::Apply(_, args) => args.iter().for_each(|arg| references(arg, into)),
        Expr::Interp(x, _) | Expr::Lookup(x, ..) => references(x, into),
    }
}

fn infer(
    types: &Types,
    expr: &Expr,
    terms: &mut usize,
    owner: &str,
) -> Result<(Type, Dimension), Fault> {
    *terms += 1;
    let bad = |code| Err(fault(code, owner.to_owned()));
    let operands = |args: &[Expr], terms: &mut usize| -> Result<Vec<(Type, Dimension)>, Fault> {
        args.iter()
            .map(|arg| infer(types, arg, terms, owner))
            .collect()
    };
    match expr {
        Expr::Number(_) => Ok((Type::Number, Dimension::Any)),
        Expr::Bool(_) => Ok((Type::Bool, Dimension::Any)),
        Expr::Ref(name) => match types.get(name.as_str()) {
            Some(found) => Ok(found.clone()),
            None => bad(IssueCode::Reference),
        },
        Expr::Interp(x, _) | Expr::Lookup(x, ..) => {
            if infer(types, x, terms, owner)?.0 != Type::Number {
                return bad(IssueCode::Type);
            }
            Ok((Type::Number, Dimension::Derived))
        }
        Expr::Apply(op, args) => {
            let found = operands(args, terms)?;
            let numbers =
                |items: &[(Type, Dimension)]| items.iter().all(|item| item.0 == Type::Number);
            let same = |items: &[(Type, Dimension)]| -> Result<Dimension, Fault> {
                let mut result = Dimension::Any;
                for (_, dimension) in items {
                    result = match (result, dimension) {
                        (Dimension::Known(a), Dimension::Known(b)) if a != *b => {
                            return Err(fault(IssueCode::Unit, owner.to_owned()));
                        }
                        (Dimension::Known(a), _) => Dimension::Known(a),
                        (_, Dimension::Known(b)) => Dimension::Known(b.clone()),
                        (Dimension::Derived, _) | (_, Dimension::Derived) => Dimension::Derived,
                        _ => Dimension::Any,
                    };
                }
                Ok(result)
            };
            match op {
                Op::Add | Op::Sub | Op::Min | Op::Max | Op::Sum | Op::Mean | Op::Clamp => {
                    if !numbers(&found) {
                        return bad(IssueCode::Type);
                    }
                    Ok((Type::Number, same(&found)?))
                }
                Op::Neg | Op::Abs | Op::Floor | Op::Ceil | Op::Round => {
                    if !numbers(&found) {
                        return bad(IssueCode::Type);
                    }
                    Ok((Type::Number, found[0].1.clone()))
                }
                Op::Mul
                | Op::Div
                | Op::Pow
                | Op::Sqrt
                | Op::Exp
                | Op::Ln
                | Op::Log10
                | Op::Sin
                | Op::Cos => {
                    if !numbers(&found) {
                        return bad(IssueCode::Type);
                    }
                    let plain = found.iter().all(|item| item.1 == Dimension::Any);
                    Ok((
                        Type::Number,
                        if plain {
                            Dimension::Any
                        } else {
                            Dimension::Derived
                        },
                    ))
                }
                Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                    if !numbers(&found) {
                        return bad(IssueCode::Type);
                    }
                    same(&found)?;
                    Ok((Type::Bool, Dimension::Any))
                }
                Op::Eq | Op::Ne => {
                    if found[0].0 != found[1].0 {
                        return bad(IssueCode::Type);
                    }
                    same(&found)?;
                    Ok((Type::Bool, Dimension::Any))
                }
                Op::And | Op::Or | Op::Not => {
                    if found.iter().any(|item| item.0 != Type::Bool) {
                        return bad(IssueCode::Type);
                    }
                    Ok((Type::Bool, Dimension::Any))
                }
                Op::If => {
                    if found[0].0 != Type::Bool || found[1].0 != found[2].0 {
                        return bad(IssueCode::Type);
                    }
                    Ok((found[1].0, same(&found[1..])?))
                }
            }
        }
    }
}

fn assembly(spec: &Spec) -> Result<(), Fault> {
    let Some(scene) = &spec.scene else {
        return Ok(());
    };
    let find = |id: &str| scene.parts.iter().position(|part| part.id == id);
    let mut triangles = 0usize;
    let mut meshes = 0;
    for part in &scene.parts {
        if let Some(parent) = &part.parent {
            let mut seen = BTreeSet::from([part.id.as_str()]);
            let mut next = Some(parent.as_str());
            while let Some(id) = next {
                let at = find(id).ok_or_else(|| fault(IssueCode::Reference, part.id.clone()))?;
                if !seen.insert(id) {
                    return Err(fault(IssueCode::Cycle, part.id.clone()));
                }
                next = scene.parts[at].parent.as_deref();
            }
        }
        if part.connects.iter().any(|id| find(id).is_none()) {
            return Err(fault(IssueCode::Reference, part.id.clone()));
        }
        let count = match &part.instances {
            Instances::Single => 1,
            Instances::Radial { count, .. } => *count,
            Instances::Offsets(offsets) => offsets.len(),
        };
        meshes += usize::from(matches!(part.shape, Shape::Mesh { .. }));
        triangles += count * triangle_estimate(&part.shape);
    }
    if triangles > MAX_TRIANGLES || meshes > MAX_MESH_REFERENCES {
        return Err(fault(IssueCode::Limit, "scene"));
    }
    Ok(())
}

pub fn triangle_estimate(shape: &Shape) -> usize {
    match shape {
        Shape::Box { .. } => 12,
        Shape::Cylinder { .. } => 96,
        Shape::Cone { .. } => 48,
        Shape::Sphere { .. } => 768,
        Shape::Torus { .. } => 1152,
        Shape::Tube { points, .. } => 32 * (points.len() - 1) + 32,
        Shape::Extrude { outline, .. } => 4 * outline.len(),
        Shape::Mesh { .. } => 0,
    }
}

fn views(spec: &Spec, types: &Types) -> Result<(), Fault> {
    let parts = spec.scene.as_ref().map_or(&[][..], |scene| &scene.parts);
    let part = |id: &str, view: &View| {
        if parts.iter().any(|part| part.id == id) {
            Ok(())
        } else {
            Err(fault(IssueCode::Reference, view.id.clone()))
        }
    };
    let total_terms = {
        let mut terms = 0;
        for node in &spec.nodes {
            terms += count_terms(&node.expr);
        }
        terms
    };
    let mut work = 0;
    for view in &spec.views {
        let missing = || fault(IssueCode::Reference, view.id.clone());
        match &view.body {
            ViewBody::Scene { .. } if spec.scene.is_none() => return Err(missing()),
            ViewBody::Scene { selected, .. } => {
                if let Some(selected) = selected {
                    part(selected, view)?;
                }
            }
            ViewBody::Table { .. } => (),
            ViewBody::Chart { x, points, series } => {
                let slider = spec
                    .inputs
                    .iter()
                    .any(|input| &input.id == x && matches!(input.control, Control::Slider { .. }));
                if !slider {
                    return Err(missing());
                }
                for item in series {
                    match types.get(item.node.as_str()) {
                        Some((Type::Number, _)) => (),
                        Some(_) => return Err(fault(IssueCode::Type, view.id.clone())),
                        None => return Err(missing()),
                    }
                }
                work += points * total_terms.max(1);
            }
            ViewBody::Values { items } => {
                if items.iter().any(|id| !types.contains_key(id.as_str())) {
                    return Err(missing());
                }
            }
            ViewBody::Text { template } => {
                for name in placeholders(template)
                    .ok_or_else(|| fault(IssueCode::Malformed, view.id.clone()))?
                {
                    let input = spec.inputs.iter().any(|input| input.id == name);
                    if !input && !types.contains_key(name) {
                        return Err(missing());
                    }
                }
            }
            ViewBody::Diagram { nodes, edges } => {
                let mut seen = BTreeSet::new();
                for node in nodes {
                    if !seen.insert(node.id.as_str()) {
                        return Err(fault(IssueCode::Duplicate, view.id.clone()));
                    }
                    if let Some(id) = &node.part {
                        part(id, view)?;
                    }
                }
                if edges.iter().any(|edge| {
                    !seen.contains(edge.from.as_str()) || !seen.contains(edge.to.as_str())
                }) {
                    return Err(missing());
                }
            }
            ViewBody::Steps { steps } => {
                let mut seen = BTreeSet::new();
                for step in steps {
                    if !seen.insert(step.id.as_str()) {
                        return Err(fault(IssueCode::Duplicate, view.id.clone()));
                    }
                    for id in &step.parts {
                        part(id, view)?;
                    }
                }
            }
            ViewBody::Blur { node, .. } => {
                if !spec.nodes.iter().any(|item| &item.id == node) {
                    return Err(missing());
                }
                if !matches!(types.get(node.as_str()), Some((Type::Number, _))) {
                    return Err(fault(IssueCode::Type, view.id.clone()));
                }
            }
        }
    }
    if work > MAX_EVALUATION_WORK {
        return Err(fault(IssueCode::Limit, "views"));
    }
    Ok(())
}

pub fn count_terms(expr: &Expr) -> usize {
    1 + match expr {
        Expr::Number(_) | Expr::Bool(_) | Expr::Ref(_) => 0,
        Expr::Apply(_, args) => args.iter().map(count_terms).sum(),
        Expr::Interp(x, _) | Expr::Lookup(x, ..) => count_terms(x),
    }
}

pub fn placeholders(template: &str) -> Option<Vec<&str>> {
    let mut names = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find(['{', '}']) {
        if rest[start..].starts_with('}') {
            return None;
        }
        let tail = &rest[start + 1..];
        let end = tail.find('}')?;
        let name = &tail[..end];
        if !identifier(name) {
            return None;
        }
        names.push(name);
        rest = &tail[end + 1..];
    }
    Some(names)
}
