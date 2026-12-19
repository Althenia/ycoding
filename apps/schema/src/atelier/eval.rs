use super::spec::{Control, Expr, Fault, IssueCode, Op, Spec, Value, ViewBody, order, references};
use std::collections::{BTreeMap, BTreeSet};

pub type State = BTreeMap<String, Value>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Domain,
    Upstream,
}

pub type Evaluation = BTreeMap<String, Result<Value, Failure>>;

#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub x: Vec<f64>,
    pub series: Vec<Vec<Option<f64>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Blur {
    pub level: Option<f64>,
    pub alt: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Difference {
    pub absolute: f64,
    pub relative: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckResult {
    pub id: String,
    pub input: String,
    pub passed: bool,
    pub message: String,
}

pub fn snap(min: f64, max: f64, step: f64, value: f64) -> f64 {
    let clamped = value.clamp(min, max);
    (min + ((clamped - min) / step).round() * step).min(max)
}

pub fn defaults(spec: &Spec) -> State {
    let mut state = State::new();
    for input in &spec.inputs {
        let value = match &input.control {
            Control::Slider {
                min,
                max,
                step,
                default,
                ..
            } => Value::Number(snap(*min, *max, *step, *default)),
            Control::Toggle { default } => Value::Bool(*default),
            Control::Segmented { default, .. } | Control::Scenario { default, .. } => {
                Value::Number(*default)
            }
        };
        state.insert(input.id.clone(), value);
    }
    for input in &spec.inputs {
        if let Control::Scenario { scenarios, default } = &input.control {
            blend(spec, &mut state, scenarios, *default);
        }
    }
    state
}

pub fn set(spec: &Spec, state: &State, id: &str, value: Value) -> Result<State, Fault> {
    let input = spec
        .inputs
        .iter()
        .find(|input| input.id == id)
        .ok_or_else(|| Fault {
            code: IssueCode::Reference,
            path: id.into(),
        })?;
    let invalid = || Fault {
        code: IssueCode::Type,
        path: id.into(),
    };
    let mut next = state.clone();
    match (&input.control, value) {
        (Control::Slider { min, max, step, .. }, Value::Number(number)) if number.is_finite() => {
            next.insert(id.into(), Value::Number(snap(*min, *max, *step, number)));
        }
        (Control::Toggle { .. }, Value::Bool(flag)) => {
            next.insert(id.into(), Value::Bool(flag));
        }
        (Control::Segmented { options, .. }, Value::Number(number))
            if options.iter().any(|option| option.value == number) =>
        {
            next.insert(id.into(), Value::Number(number));
        }
        (Control::Scenario { scenarios, .. }, Value::Number(number)) if number.is_finite() => {
            let position = number.clamp(0.0, (scenarios.len() - 1) as f64);
            next.insert(id.into(), Value::Number(position));
            blend(spec, &mut next, scenarios, position);
        }
        _ => return Err(invalid()),
    }
    Ok(next)
}

fn blend(spec: &Spec, state: &mut State, scenarios: &[String], position: f64) {
    let lower = (position.floor() as usize).min(scenarios.len() - 2);
    let fraction = position - lower as f64;
    let find = |id: &String| spec.scenarios.iter().find(|scenario| &scenario.id == id);
    let (Some(from), Some(to)) = (find(&scenarios[lower]), find(&scenarios[lower + 1])) else {
        return;
    };
    let initial = |id: &str| -> Option<Value> {
        spec.inputs
            .iter()
            .find(|input| input.id == id)
            .map(|input| match &input.control {
                Control::Slider {
                    min,
                    max,
                    step,
                    default,
                    ..
                } => Value::Number(snap(*min, *max, *step, *default)),
                Control::Toggle { default } => Value::Bool(*default),
                Control::Segmented { default, .. } | Control::Scenario { default, .. } => {
                    Value::Number(*default)
                }
            })
    };
    let value_in = |scenario: &super::spec::Scenario, id: &str| {
        scenario
            .values
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, value)| *value)
            .or_else(|| initial(id))
    };
    for input in &spec.inputs {
        let mentioned = [from, to]
            .iter()
            .any(|scenario| scenario.values.iter().any(|(key, _)| *key == input.id));
        if !mentioned {
            continue;
        }
        let (Some(a), Some(b)) = (value_in(from, &input.id), value_in(to, &input.id)) else {
            continue;
        };
        let value = match (&input.control, a, b) {
            (Control::Slider { min, max, step, .. }, Value::Number(a), Value::Number(b)) => {
                Value::Number(snap(*min, *max, *step, a + (b - a) * fraction))
            }
            _ if fraction < 0.5 => a,
            _ => b,
        };
        state.insert(input.id.clone(), value);
    }
}

fn number(value: Result<Value, Failure>) -> Result<f64, Failure> {
    match value? {
        Value::Number(number) => Ok(number),
        Value::Bool(_) => Err(Failure::Domain),
    }
}

fn boolean(value: Result<Value, Failure>) -> Result<bool, Failure> {
    match value? {
        Value::Bool(flag) => Ok(flag),
        Value::Number(_) => Err(Failure::Domain),
    }
}

fn finite(value: f64) -> Result<Value, Failure> {
    if value.is_finite() {
        Ok(Value::Number(value))
    } else {
        Err(Failure::Domain)
    }
}

pub fn expression(
    expr: &Expr,
    read: &dyn Fn(&str) -> Result<Value, Failure>,
) -> Result<Value, Failure> {
    let numbers = |args: &[Expr]| -> Result<Vec<f64>, Failure> {
        args.iter()
            .map(|arg| number(expression(arg, read)))
            .collect()
    };
    match expr {
        Expr::Number(value) => Ok(Value::Number(*value)),
        Expr::Bool(flag) => Ok(Value::Bool(*flag)),
        Expr::Ref(name) => read(name),
        Expr::Interp(x, points) => {
            let x = number(expression(x, read))?;
            let first = points[0];
            let last = points[points.len() - 1];
            if x <= first.0 {
                return finite(first.1);
            }
            if x >= last.0 {
                return finite(last.1);
            }
            let upper = points
                .iter()
                .position(|point| point.0 >= x)
                .unwrap_or(points.len() - 1);
            let (x0, y0) = points[upper - 1];
            let (x1, y1) = points[upper];
            finite(y0 + (y1 - y0) * (x - x0) / (x1 - x0))
        }
        Expr::Lookup(key, table, default) => {
            let key = number(expression(key, read))?;
            match table.iter().find(|entry| entry.0 == key) {
                Some(entry) => finite(entry.1),
                None => default.map(Value::Number).ok_or(Failure::Domain),
            }
        }
        Expr::Apply(Op::If, args) => {
            if boolean(expression(&args[0], read))? {
                expression(&args[1], read)
            } else {
                expression(&args[2], read)
            }
        }
        Expr::Apply(Op::And, args) => {
            for arg in args {
                if !boolean(expression(arg, read))? {
                    return Ok(Value::Bool(false));
                }
            }
            Ok(Value::Bool(true))
        }
        Expr::Apply(Op::Or, args) => {
            for arg in args {
                if boolean(expression(arg, read))? {
                    return Ok(Value::Bool(true));
                }
            }
            Ok(Value::Bool(false))
        }
        Expr::Apply(Op::Not, args) => Ok(Value::Bool(!boolean(expression(&args[0], read))?)),
        Expr::Apply(op @ (Op::Eq | Op::Ne), args) => {
            let left = expression(&args[0], read)?;
            let right = expression(&args[1], read)?;
            Ok(Value::Bool((left == right) == (*op == Op::Eq)))
        }
        Expr::Apply(op, args) => {
            let values = numbers(args)?;
            let a = values[0];
            let b = values.get(1).copied().unwrap_or(0.0);
            let result = match op {
                Op::Add | Op::Sum => values.iter().skip(1).fold(a, |total, value| total + value),
                Op::Mul => values.iter().skip(1).fold(a, |total, value| total * value),
                Op::Sub => a - b,
                Op::Div if b == 0.0 => return Err(Failure::Domain),
                Op::Div => a / b,
                Op::Neg => -a,
                Op::Pow => a.powf(b),
                Op::Min => values
                    .iter()
                    .skip(1)
                    .fold(a, |low, value| if *value < low { *value } else { low }),
                Op::Max => values
                    .iter()
                    .skip(1)
                    .fold(a, |high, value| if *value > high { *value } else { high }),
                Op::Mean => {
                    values.iter().skip(1).fold(a, |total, value| total + value)
                        / values.len() as f64
                }
                Op::Abs => a.abs(),
                Op::Floor => a.floor(),
                Op::Ceil => a.ceil(),
                Op::Round => a.round(),
                Op::Sqrt if a < 0.0 => return Err(Failure::Domain),
                Op::Sqrt => a.sqrt(),
                Op::Exp => a.exp(),
                Op::Ln | Op::Log10 if a <= 0.0 => return Err(Failure::Domain),
                Op::Ln => a.ln(),
                Op::Log10 => a.log10(),
                Op::Sin => a.sin(),
                Op::Cos => a.cos(),
                Op::Clamp if b > values[2] => return Err(Failure::Domain),
                Op::Clamp => a.max(b).min(values[2]),
                Op::Lt => return Ok(Value::Bool(a < b)),
                Op::Le => return Ok(Value::Bool(a <= b)),
                Op::Gt => return Ok(Value::Bool(a > b)),
                Op::Ge => return Ok(Value::Bool(a >= b)),
                Op::If | Op::And | Op::Or | Op::Not | Op::Eq | Op::Ne => unreachable!(),
            };
            finite(result)
        }
    }
}

fn compute(spec: &Spec, state: &State, evaluation: &mut Evaluation, indices: &[usize]) {
    for &index in indices {
        let node = &spec.nodes[index];
        let read = |name: &str| -> Result<Value, Failure> {
            if let Some(result) = evaluation.get(name) {
                return result.map_err(|_| Failure::Upstream);
            }
            state.get(name).copied().ok_or(Failure::Domain)
        };
        let result = expression(&node.expr, &read);
        evaluation.insert(node.id.clone(), result);
    }
}

pub fn evaluate(spec: &Spec, state: &State) -> Evaluation {
    let mut evaluation = Evaluation::new();
    let ordered = order(spec).unwrap_or_default();
    compute(spec, state, &mut evaluation, &ordered);
    evaluation
}

pub fn affected(spec: &Spec, changed: &[&str]) -> Vec<String> {
    let mut dirty: BTreeSet<&str> = changed.iter().copied().collect();
    let mut result = Vec::new();
    for index in order(spec).unwrap_or_default() {
        let node = &spec.nodes[index];
        let mut refs = Vec::new();
        references(&node.expr, &mut refs);
        if refs.iter().any(|name| dirty.contains(name)) {
            dirty.insert(&node.id);
            result.push(node.id.clone());
        }
    }
    result
}

pub fn update(
    spec: &Spec,
    state: &State,
    previous: &Evaluation,
    changed: &[&str],
) -> (Evaluation, Vec<String>) {
    let missing: Vec<&str> = spec
        .nodes
        .iter()
        .map(|node| node.id.as_str())
        .filter(|id| !previous.contains_key(*id))
        .collect();
    let dirty = affected(spec, &[changed, &missing].concat());
    let indices: Vec<usize> = order(spec)
        .unwrap_or_default()
        .into_iter()
        .filter(|index| {
            let id = spec.nodes[*index].id.as_str();
            missing.contains(&id) || dirty.iter().any(|item| item == id)
        })
        .collect();
    let ids: Vec<String> = indices
        .iter()
        .map(|index| spec.nodes[*index].id.clone())
        .collect();
    let mut evaluation = previous.clone();
    for id in &ids {
        evaluation.remove(id);
    }
    compute(spec, state, &mut evaluation, &indices);
    (evaluation, ids)
}

pub fn chart(spec: &Spec, view: &str, state: &State) -> Option<Chart> {
    let ViewBody::Chart { x, points, series } =
        &spec.views.iter().find(|item| item.id == view)?.body
    else {
        return None;
    };
    let Control::Slider { min, max, .. } = spec.inputs.iter().find(|input| &input.id == x)?.control
    else {
        return None;
    };
    let ordered = order(spec).ok()?;
    let mut samples = State::clone(state);
    let mut result = Chart {
        x: Vec::with_capacity(*points),
        series: vec![Vec::with_capacity(*points); series.len()],
    };
    for index in 0..*points {
        let at = min + (max - min) * index as f64 / (*points - 1) as f64;
        samples.insert(x.clone(), Value::Number(at));
        let mut evaluation = Evaluation::new();
        compute(spec, &samples, &mut evaluation, &ordered);
        result.x.push(at);
        for (line, item) in result.series.iter_mut().zip(series) {
            line.push(match evaluation.get(&item.node) {
                Some(Ok(Value::Number(value))) => Some(*value),
                _ => None,
            });
        }
    }
    Some(result)
}

pub fn format(value: f64, decimals: u8) -> String {
    let scaled = (value.abs() * 10f64.powi(i32::from(decimals))).round();
    let digits = format!("{scaled:.0}");
    let decimals = usize::from(decimals);
    let padded = format!("{digits:0>width$}", width = decimals + 1);
    let (whole, fraction) = padded.split_at(padded.len() - decimals);
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    let sign = if value < 0.0 && scaled != 0.0 {
        "-"
    } else {
        ""
    };
    if fraction.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{fraction}")
    }
}

pub fn step_decimals(step: f64) -> u8 {
    (0..=6u8)
        .find(|decimals| {
            let scaled = step * 10f64.powi(i32::from(*decimals));
            (scaled - scaled.round()).abs() < 1e-9
        })
        .unwrap_or(6)
}

pub fn display(spec: &Spec, state: &State, evaluation: &Evaluation, id: &str) -> Option<String> {
    let unit = |text: String, unit: &Option<String>| match unit {
        Some(unit) => format!("{text} {unit}"),
        None => text,
    };
    if let Some(node) = spec.nodes.iter().find(|node| node.id == id) {
        return Some(match evaluation.get(id)? {
            Ok(Value::Number(value)) => unit(format(*value, node.round), &node.unit),
            Ok(Value::Bool(flag)) => (if *flag { "yes" } else { "no" }).into(),
            Err(_) => "unavailable".into(),
        });
    }
    let input = spec.inputs.iter().find(|input| input.id == id)?;
    let value = state.get(id)?;
    Some(match (&input.control, value) {
        (
            Control::Slider {
                step, unit: name, ..
            },
            Value::Number(number),
        ) => unit(format(*number, step_decimals(*step)), name),
        (Control::Toggle { .. }, Value::Bool(flag)) => (if *flag { "on" } else { "off" }).into(),
        (Control::Segmented { options, .. }, Value::Number(number)) => options
            .iter()
            .find(|option| option.value == *number)?
            .label
            .clone(),
        (Control::Scenario { scenarios, .. }, Value::Number(position)) => {
            let nearest = scenarios.get(position.round() as usize)?;
            spec.scenarios
                .iter()
                .find(|scenario| &scenario.id == nearest)?
                .label
                .clone()
        }
        _ => return None,
    })
}

pub fn text(spec: &Spec, template: &str, state: &State, evaluation: &Evaluation) -> String {
    let mut result = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        result.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            rest = &rest[start..];
            break;
        };
        let name = &rest[start + 1..start + end];
        result.push_str(
            &display(spec, state, evaluation, name).unwrap_or_else(|| "unavailable".into()),
        );
        rest = &rest[start + end + 1..];
    }
    result.push_str(rest);
    result
}

pub fn blur(spec: &Spec, evaluation: &Evaluation, view: &str) -> Option<Blur> {
    let ViewBody::Blur { node, label } = &spec.views.iter().find(|item| item.id == view)?.body
    else {
        return None;
    };
    let level = match evaluation.get(node)? {
        Ok(Value::Number(value)) if value.is_finite() => Some(value.clamp(0.0, 1.0)),
        _ => None,
    };
    let alt = match level {
        Some(level) => format!(
            "{label}: {}% of maximum blur strength. Illustration, not a photograph.",
            format(level * 100.0, 0)
        ),
        None => format!("{label}: unavailable."),
    };
    Some(Blur { level, alt })
}

pub fn checks(spec: &Spec, state: &State, evaluation: &Evaluation) -> Vec<CheckResult> {
    spec.checks
        .iter()
        .map(|check| {
            let read = |name: &str| -> Result<Value, Failure> {
                if let Some(result) = evaluation.get(name) {
                    return result.map_err(|_| Failure::Upstream);
                }
                state.get(name).copied().ok_or(Failure::Domain)
            };
            CheckResult {
                id: check.id.clone(),
                input: check.input.clone(),
                passed: expression(&check.expr, &read) == Ok(Value::Bool(true)),
                message: check.message.clone(),
            }
        })
        .collect()
}

pub fn difference(current: f64, baseline: f64) -> Difference {
    let absolute = current - baseline;
    Difference {
        absolute,
        relative: (baseline != 0.0).then(|| absolute / baseline.abs()),
    }
}
