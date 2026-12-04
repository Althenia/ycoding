//! Minimal durable measurements from one matched dry-run batch.
use super::{Execution, Outcome};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

pub(super) fn metrics(execution: &Execution) -> Value {
    let outcome = match execution.outcome {
        Outcome::Completed => "completed",
        Outcome::Failed(_) => "failed",
        Outcome::Abstained => "abstained",
        Outcome::Exhausted => "exhausted",
    };
    json!({
        "outcome": outcome,
        "tokens": execution.tokens,
        "latencyMs": execution.latency_ms,
    })
}

pub(super) fn write(
    directory: &Path,
    task: &str,
    round: u8,
    phase: &str,
    baseline: &Execution,
    probes: Vec<(String, Result<Execution, &'static str>)>,
    empty_reason: &'static str,
) -> io::Result<()> {
    let baseline = metrics(baseline);
    let mut pairs = Vec::new();
    let mut unpaired = Vec::new();
    for (candidate, probe) in probes {
        // Model-provided candidate labels can contain text. Keep only a digest.
        let id =
            crate::resources::memory::format::sha256(format!("{task}:{round}:{phase}:{candidate}"));
        match probe {
            Ok(execution) => pairs.push(json!({
                "task": task, "candidateID": id, "baseline": baseline, "candidate": metrics(&execution),
            })),
            Err(reason) => unpaired.push(json!({
                "candidateID": id, "reason": reason,
            })),
        }
    }
    if pairs.is_empty() && unpaired.is_empty() {
        unpaired.push(json!({"reason": empty_reason}));
    }
    let report = json!({
        "source": "recorded",
        "measurement": "native-dry-run",
        "task": task,
        "round": round,
        "phase": phase,
        "baseline": baseline,
        "pairs": pairs,
        "unpaired": unpaired,
    });
    fs::create_dir_all(directory)?;
    let stem = format!("{task}-{round}-{phase}");
    let staging = directory.join(format!("{stem}.tmp"));
    let destination = directory.join(format!("{stem}.json"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&staging)?;
    let result = (|| {
        file.write_all(report.to_string().as_bytes())?;
        file.sync_all()?;
        fs::rename(&staging, destination)?;
        #[cfg(unix)]
        fs::File::open(directory)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(staging);
    }
    result
}
