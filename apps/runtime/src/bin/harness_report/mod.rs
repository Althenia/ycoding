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

fn candidate_id(value: &JsonValue) -> Result<&str, &'static str> {
    let id = text(value)?;
    if id.len() == 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        Ok(id)
    } else {
        Err("invalid opaque candidate ID")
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
    let mut missing = Vec::new();
    if let Ok(records) = get(input, "unpaired") {
        let JsonValue::Array(records) = records else {
            return Err("unpaired must be an array");
        };
        for entry in records {
            let reason = text(get(entry, "reason")?)?;
            if !matches!(
                reason,
                "no-candidate"
                    | "baseline-sufficient"
                    | "proposal-unavailable"
                    | "proposal-invalid"
                    | "mismatched-execution"
                    | "probe-failed"
                    | "not-probed-budget"
            ) {
                return Err("unknown unpaired reason");
            }
            let mut row = JsonObject::new();
            row.insert("reason".into(), JsonValue::String(reason.into()));
            if let Ok(id) = get(entry, "candidateID") {
                row.insert(
                    "candidateID".into(),
                    JsonValue::String(candidate_id(id)?.into()),
                );
            }
            missing.push(JsonValue::Object(row));
        }
    }
    if pairs.is_empty() && missing.is_empty() {
        return Err("report requires at least one pair or missing-pair record");
    }
    let native = get(input, "measurement")
        .ok()
        .and_then(|value| text(value).ok())
        == Some("native-dry-run");
    let native_baseline = if native {
        Some((
            text(get(input, "task")?)?,
            Metrics::read(get(input, "baseline")?)?.project(),
        ))
    } else {
        None
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut rows = Vec::new();
    for pair in pairs {
        let task = text(get(pair, "task")?)?;
        let id = get(pair, "candidateID")
            .ok()
            .map(candidate_id)
            .transpose()?;
        if task.is_empty() || task.len() > 128 || !seen.insert((task, id)) {
            return Err("report task labels must be unique, nonempty and at most 128 bytes");
        }
        let baseline = Metrics::read(get(pair, "baseline")?)?;
        let candidate = Metrics::read(get(pair, "candidate")?)?;
        if let Some((expected_task, expected_baseline)) = &native_baseline
            && (task != *expected_task || &baseline.project() != expected_baseline || id.is_none())
        {
            return Err("native measurement pair does not match its task and baseline");
        }

        let mut row = JsonObject::new();
        row.insert("task".into(), JsonValue::String(task.into()));
        if let Some(id) = id {
            row.insert("candidateID".into(), JsonValue::String(id.into()));
        }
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
    output.insert("unpaired".into(), JsonValue::Array(missing));
    if native {
        output.insert(
            "measurement".into(),
            JsonValue::String("native-dry-run".into()),
        );
        for name in ["task", "round", "phase", "baseline"] {
            let field = get(input, name)?;
            let safe = match name {
                "baseline" => Metrics::read(field)?.project(),
                "task" if text(field)?.starts_with("harness-task-") && text(field)?.len() <= 80 => {
                    field.clone()
                }
                "phase" if matches!(text(field)?, "candidate" | "verification") => field.clone(),
                "round" if matches!(field, JsonValue::Number(n) if (1.0..=255.0).contains(n) && n.fract() == 0.0) => {
                    field.clone()
                }
                _ => return Err("invalid native measurement metadata"),
            };
            output.insert(name.into(), safe);
        }
    }
    Ok(JsonValue::Object(output))
}
