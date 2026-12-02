use std::{fs::File, io::Read, path::Path};
use ycoding_core::ycoding_schema::{JsonObject, JsonValue, parse_json, stringify_json};

const LIMIT: u64 = 1024 * 1024;

pub fn run(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err("report input must be a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err("report input exceeds the size limit".into());
    }
    let input = parse_json(std::str::from_utf8(&bytes)?).map_err(|_| "invalid report JSON")?;
    println!("{}", stringify_json(&compare(&input)?));
    Ok(())
}

fn get<'a>(value: &'a JsonValue, field: &str) -> Result<&'a JsonValue, &'static str> {
    match value {
        JsonValue::Object(object) => object.get(&field.into()).ok_or("missing report field"),
        _ => Err("report object required"),
    }
}

fn text(value: &JsonValue) -> Result<&str, &'static str> {
    match value {
        JsonValue::String(value) => value.as_str().ok_or("invalid report text"),
        _ => Err("report text required"),
    }
}

struct Metrics<'a> {
    outcome: &'a str,
    tokens: f64,
    latency: f64,
}

impl<'a> Metrics<'a> {
    fn read(value: &'a JsonValue) -> Result<Self, &'static str> {
        let count = |name| match get(value, name)? {
            JsonValue::Number(value)
                if (0.0..=9_007_199_254_740_991.0).contains(value) && value.fract() == 0.0 =>
            {
                Ok(*value)
            }
            _ => Err("metrics require nonnegative integer counts"),
        };
        let outcome = text(get(value, "outcome")?)?;
        if !matches!(outcome, "completed" | "failed" | "abstained" | "exhausted") {
            return Err("unknown report outcome");
        }
        Ok(Self {
            outcome,
            tokens: count("tokens")?,
            latency: count("latencyMs")?,
        })
    }

    fn project(&self) -> JsonValue {
        let mut row = JsonObject::new();
        row.insert("outcome".into(), JsonValue::String(self.outcome.into()));
        row.insert("tokens".into(), JsonValue::Number(self.tokens));
        row.insert("latencyMs".into(), JsonValue::Number(self.latency));
        JsonValue::Object(row)
    }
}

fn compare(input: &JsonValue) -> Result<JsonValue, &'static str> {
    let source = text(get(input, "source")?)?;
    let basis = match source {
        "synthetic" => "pipeline-fixture",
        "recorded" => "observational-pairs",
        _ => return Err("report source must be synthetic or recorded"),
    };
    let JsonValue::Array(pairs) = get(input, "pairs")? else {
        return Err("report pairs must be an array");
    };
    if pairs.is_empty() {
        return Err("report requires at least one pair");
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut rows = Vec::new();
    for pair in pairs {
        let task = text(get(pair, "task")?)?;
        if task.is_empty() || task.len() > 128 || !seen.insert(task) {
            return Err("report task labels must be unique, nonempty and at most 128 bytes");
        }
        let baseline = Metrics::read(get(pair, "baseline")?)?;
        let candidate = Metrics::read(get(pair, "candidate")?)?;
        let mut row = JsonObject::new();
        row.insert("task".into(), JsonValue::String(task.into()));
        row.insert("baseline".into(), baseline.project());
        row.insert("candidate".into(), candidate.project());
        row.insert(
            "tokenDelta".into(),
            JsonValue::Number(candidate.tokens - baseline.tokens),
        );
        row.insert(
            "latencyMsDelta".into(),
            JsonValue::Number(candidate.latency - baseline.latency),
        );
        rows.push(JsonValue::Object(row));
    }
    let mut output = JsonObject::new();
    output.insert("source".into(), JsonValue::String(source.into()));
    output.insert("basis".into(), JsonValue::String(basis.into()));
    output.insert("improvementEstablished".into(), JsonValue::Bool(false));
    output.insert("pairs".into(), JsonValue::Array(rows));
    Ok(JsonValue::Object(output))
}
