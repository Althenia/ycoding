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
    ycoding_core::harness::validate_comparison_report(&input, std::time::SystemTime::now())?;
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
    tokens: Option<f64>,
    latency: f64,
    token_basis: &'a str,
    cost: Option<f64>,
}

impl<'a> Metrics<'a> {
    fn read(value: &'a JsonValue, token_basis: &'a str) -> Result<Self, &'static str> {
        let count = |field: &JsonValue| match field {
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
        let token_basis = match get(value, "tokenBasis") {
            Ok(field) if text(field)? == token_basis => token_basis,
            Ok(field) if token_basis == "unspecified" && text(field)? == "measured" => "measured",
            Ok(_) => return Err("invalid report token basis"),
            Err(_) => token_basis,
        };
        let cost = match get(value, "costMicrousd") {
            Ok(JsonValue::Null) | Err(_) => None,
            Ok(field) if token_basis == "measured" => Some(count(field)?),
            Ok(_) => return Err("actual cost requires measured accounting"),
        };
        Ok(Self {
            outcome,
            tokens: match get(value, "tokens") {
                Err(_) | Ok(JsonValue::Null) => None,
                Ok(field) => Some(count(field)?),
            },
            latency: count(get(value, "latencyMs")?)?,
            token_basis,
            cost,
        })
    }

    fn project(&self) -> JsonValue {
        let mut row = JsonObject::new();
        row.insert("outcome".into(), JsonValue::String(self.outcome.into()));
        row.insert(
            "tokens".into(),
            self.tokens.map_or(JsonValue::Null, JsonValue::Number),
        );
        row.insert("latencyMs".into(), JsonValue::Number(self.latency));
        row.insert(
            "tokenBasis".into(),
            JsonValue::String(self.token_basis.into()),
        );
        row.insert(
            "costMicrousd".into(),
            self.cost.map_or(JsonValue::Null, JsonValue::Number),
        );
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
    let measurement = get(input, "measurement").ok().map(text).transpose()?;
    let (basis, token_basis) = match (source, measurement) {
        ("synthetic", Some("fixture-execution")) => ("fixture-execution", "synthetic"),
        ("synthetic", None) => ("pipeline-fixture", "synthetic"),
        ("recorded", Some("native-dry-run")) => ("dry-run-pairs", "estimated"),
        ("recorded", None) => ("observational-pairs", "unspecified"),
        _ => return Err("unknown report source or incompatible measurement"),
    };
    let finding = get(input, "finding").ok().map(read_finding).transpose()?;
    let batch = measurement.is_some();
    if (finding.is_some() && !batch)
        || (measurement == Some("fixture-execution") && finding.is_none())
    {
        return Err("finding is incompatible with measurement");
    }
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
                    | "baseline-unavailable"
                    | "budget-exhausted"
                    | "no-admitted-candidate"
                    | "no-contrast"
                    | "composition-unavailable"
                    | "mismatched-execution"
                    | "missing-measurement"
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
            insert_finding(&mut row, entry, finding.as_ref().map(|(id, _)| *id))?;
            missing.push(JsonValue::Object(row));
        }
    }
    if pairs.is_empty() && missing.is_empty() {
        return Err("report requires at least one pair or missing-pair record");
    }
    let context = if batch {
        let baseline = get(input, "baseline")?;
        Some((
            text(get(input, "task")?)?,
            match baseline {
                JsonValue::Null if pairs.is_empty() && finding.is_some() => JsonValue::Null,
                _ => Metrics::read(baseline, token_basis)?.project(),
            },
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
        let baseline = Metrics::read(get(pair, "baseline")?, token_basis)?;
        let candidate = Metrics::read(get(pair, "candidate")?, token_basis)?;
        if let Some((expected_task, expected_baseline)) = &context
            && (task != *expected_task || &baseline.project() != expected_baseline || id.is_none())
        {
            return Err("native measurement pair does not match its task and baseline");
        }

        let mut row = JsonObject::new();
        row.insert("task".into(), JsonValue::String(task.into()));
        if let Some(id) = id {
            row.insert("candidateID".into(), JsonValue::String(id.into()));
        }
        insert_finding(&mut row, pair, finding.as_ref().map(|(id, _)| *id))?;
        if finding.is_some() {
            let eligibility = text(get(pair, "eligibility")?)?;
            let valid = match eligibility {
                "eligible" => {
                    candidate.outcome == "completed"
                        && (measurement != Some("native-dry-run")
                            || baseline.outcome == "completed")
                }
                "not-completed" => candidate.outcome != "completed",
                "over-budget" => true,
                _ => false,
            };
            if !valid {
                return Err("inconsistent pair eligibility");
            }
            row.insert("eligibility".into(), JsonValue::String(eligibility.into()));
        }
        row.insert("baseline".into(), baseline.project());
        row.insert("candidate".into(), candidate.project());
        if candidate.token_basis == baseline.token_basis
            && let (Some(after), Some(before)) = (candidate.tokens, baseline.tokens)
        {
            row.insert("tokenDelta".into(), JsonValue::Number(after - before));
        }
        if let (Some(before), Some(after)) = (baseline.cost, candidate.cost) {
            row.insert(
                "costMicrousdDelta".into(),
                JsonValue::Number(after - before),
            );
        }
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
    if let Some((task, baseline)) = context {
        output.insert(
            "measurement".into(),
            JsonValue::String(measurement.expect("paired batch has measurement").into()),
        );
        if !task.strip_prefix("harness-task-").is_some_and(|id| {
            !id.is_empty()
                && id.len() <= 67
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        }) {
            return Err("invalid opaque task ID");
        }
        output.insert("task".into(), JsonValue::String(task.into()));
        output.insert("baseline".into(), baseline);
        for name in ["round", "phase"] {
            let field = get(input, name)?;
            let safe = match name {
                "phase" if matches!(text(field)?, "candidate" | "verification") => field.clone(),
                "round" if matches!(field, JsonValue::Number(n) if (1.0..=255.0).contains(n) && n.fract() == 0.0) => {
                    field.clone()
                }
                _ => return Err("invalid native measurement metadata"),
            };
            output.insert(name.into(), safe);
        }
    }
    if let Some((_, finding)) = finding {
        let result = text(get(input, "result")?)?;
        let phase = text(get(input, "phase")?)?;
        let parents = digests(get(input, "parentCandidateIDs")?)?;
        let eligible = pairs
            .iter()
            .any(|pair| get(pair, "eligibility").and_then(text) == Ok("eligible"));
        let fixture_verified = match (phase, result) {
            ("candidate", "eligible-pairs") if eligible && parents.is_empty() => false,
            (
                "candidate",
                "no-eligible-pair"
                | "no-candidate"
                | "no-admitted-candidate"
                | "baseline-sufficient"
                | "baseline-unavailable"
                | "budget-exhausted"
                | "proposal-unavailable"
                | "proposal-invalid",
            ) if !eligible && parents.is_empty() => false,
            ("verification", "fixture-verified")
                if measurement == Some("fixture-execution") && eligible && !parents.is_empty() =>
            {
                true
            }
            ("verification", "fixture-not-improved")
                if measurement == Some("fixture-execution") && eligible && !parents.is_empty() =>
            {
                false
            }
            ("verification", "advisory-only")
                if measurement == Some("native-dry-run") && eligible && !parents.is_empty() =>
            {
                false
            }
            ("verification", "verification-failed" | "verification-unavailable")
                if !parents.is_empty() =>
            {
                false
            }
            ("verification", "no-contrast" | "composition-unavailable")
                if parents.is_empty() && pairs.is_empty() =>
            {
                false
            }
            _ => return Err("inconsistent evaluation result"),
        };
        output.insert("finding".into(), finding);
        output.insert("parentCandidateIDs".into(), JsonValue::Array(parents));
        output.insert("result".into(), JsonValue::String(result.into()));
        output.insert(
            "reportedFixtureVerification".into(),
            JsonValue::Bool(fixture_verified),
        );
    }
    Ok(JsonValue::Object(output))
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn digests(value: &JsonValue) -> Result<Vec<JsonValue>, &'static str> {
    let JsonValue::Array(values) = value else {
        return Err("digest array required");
    };
    values
        .iter()
        .map(|value| candidate_id(value).map(|id| JsonValue::String(id.into())))
        .collect()
}

fn read_finding(value: &JsonValue) -> Result<(&str, JsonValue), &'static str> {
    let id = candidate_id(get(value, "id")?)?;
    let kind = text(get(value, "kind")?)?;
    let base = text(get(value, "baseVersion")?)?;
    let evidence = digests(get(value, "evidenceIDs")?)?;
    if !matches!(
        kind,
        "missing-baseline" | "settled-observation" | "baseline-insufficient" | "baseline-screening"
    ) || !base.strip_prefix("hv_").is_some_and(|id| is_hex(id, 32))
        || (kind == "settled-observation") == evidence.is_empty()
    {
        return Err("invalid finding metadata");
    }
    let mut finding = JsonObject::new();
    finding.insert("id".into(), JsonValue::String(id.into()));
    finding.insert("kind".into(), JsonValue::String(kind.into()));
    finding.insert("baseVersion".into(), JsonValue::String(base.into()));
    finding.insert("evidenceIDs".into(), JsonValue::Array(evidence));
    Ok((id, JsonValue::Object(finding)))
}

fn insert_finding(
    row: &mut JsonObject,
    input: &JsonValue,
    expected: Option<&str>,
) -> Result<(), &'static str> {
    let actual = get(input, "findingID").ok().map(candidate_id).transpose()?;
    let required = get(input, "candidateID")
        .is_ok()
        .then_some(expected)
        .flatten();
    if actual != required {
        return Err("candidate does not match the batch finding");
    }
    if let Some(id) = actual {
        row.insert("findingID".into(), JsonValue::String(id.into()));
    }
    Ok(())
}
