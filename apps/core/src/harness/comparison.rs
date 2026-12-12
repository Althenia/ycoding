//! Minimal durable measurements from one matched dry-run batch.
use super::{EvaluationBasis, Execution, Outcome, VersionId};
use crate::resources::memory::format::sha256;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    time::{Duration, SystemTime},
};
use ycoding_schema::{JsonObject, JsonValue, parse_json};

const MAX_RECEIPTS: usize = 256;
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const MAX_BYTES: u64 = 1024 * 1024;

fn epoch_millis(now: SystemTime) -> u64 {
    now.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            elapsed.as_millis().try_into().unwrap_or(u64::MAX)
        })
}

fn native_measurement(object: &JsonObject) -> bool {
    matches!(
        (text(object, "source"), text(object, "measurement")),
        (Some("recorded"), Some("native-dry-run")) | (Some("synthetic"), Some("fixture-execution"))
    )
}

fn linkable(object: &JsonObject) -> bool {
    ["sessionID", "runID", "runRef"]
        .into_iter()
        .any(|key| object.get(&key.into()).is_some())
}

fn text<'a>(object: &'a JsonObject, name: &str) -> Option<&'a str> {
    match object.get(&name.into())? {
        JsonValue::String(value) => value.as_str(),
        _ => None,
    }
}

fn integer(object: &JsonObject, name: &str) -> Option<u64> {
    match object.get(&name.into())? {
        JsonValue::Number(value)
            if (0.0..=9_007_199_254_740_991.0).contains(value) && value.fract() == 0.0 =>
        {
            Some(*value as u64)
        }
        _ => None,
    }
}

fn expired(now: u64, recorded: u64) -> bool {
    now.saturating_sub(recorded) >= MAX_AGE.as_secs() * 1000
}

pub fn validate_comparison_report(input: &JsonValue, now: SystemTime) -> Result<(), &'static str> {
    let JsonValue::Object(object) = input else {
        return Ok(());
    };
    if !native_measurement(object) {
        return Ok(());
    }
    if linkable(object) {
        return Err("native comparison receipt contains a legacy identifier");
    }
    let now = epoch_millis(now);
    let recorded = integer(object, "recordedAtMs")
        .filter(|recorded| *recorded > 0 && *recorded <= now)
        .ok_or("native comparison receipt has no trusted retention timestamp")?;
    if expired(now, recorded) {
        return Err("native comparison receipt has expired");
    }
    Ok(())
}

pub(super) struct Receipt {
    pub id: String,
    pub execution: Option<Execution>,
    pub eligibility: &'static str,
}

pub(super) struct Batch {
    pub task: String,
    pub round: u8,
    pub phase: &'static str,
    pub base: VersionId,
    pub basis: EvaluationBasis,
    pub finding: &'static str,
    pub evidence: Vec<String>,
    pub baseline: Option<Execution>,
    pub probes: Vec<Receipt>,
    pub parents: Vec<String>,
    pub result: &'static str,
}

pub(super) fn candidate_id(
    task: &str,
    round: u8,
    base: &VersionId,
    revision: &VersionId,
) -> String {
    sha256(format!("{task}:{round}:{}:{}", base.0, revision.0))
}

fn metrics(execution: &Execution, basis: EvaluationBasis) -> Value {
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
        "tokenBasis": match basis {
            EvaluationBasis::DryRun => "estimated",
            EvaluationBasis::Fixture => "synthetic",
        },
        "costMicrousd": null,
    })
}

pub(super) fn write(directory: &Path, batch: Batch) -> io::Result<()> {
    let Batch {
        task,
        round,
        phase,
        base,
        basis,
        finding,
        evidence,
        baseline,
        probes,
        parents,
        result,
    } = batch;
    let baseline = baseline.as_ref().map(|execution| metrics(execution, basis));
    let finding_id = sha256(format!(
        "{task}:{round}:{}:{finding}:{}",
        base.0,
        evidence.join(":")
    ));
    let mut pairs = Vec::new();
    let mut unpaired = Vec::new();
    for Receipt {
        id,
        execution,
        eligibility,
    } in probes
    {
        match execution {
            Some(execution) => pairs.push(json!({
                "task": task, "candidateID": id, "findingID": finding_id,
                "baseline": baseline, "candidate": metrics(&execution, basis), "eligibility": eligibility,
            })),
            None => unpaired.push(json!({
                "candidateID": id, "findingID": finding_id, "reason": eligibility,
            })),
        }
    }
    if pairs.is_empty() && unpaired.is_empty() {
        unpaired.push(json!({"reason": result}));
    }
    let now = SystemTime::now();
    let report = json!({
        "source": if basis == EvaluationBasis::DryRun { "recorded" } else { "synthetic" },
        "measurement": if basis == EvaluationBasis::DryRun { "native-dry-run" } else { "fixture-execution" },
        "recordedAtMs": epoch_millis(now),
        "task": task,
        "round": round,
        "phase": phase,
        "finding": {"id": finding_id, "kind": finding, "baseVersion": base.0, "evidenceIDs": evidence},
        "parentCandidateIDs": parents,
        "result": result,
        "baseline": baseline,
        "pairs": pairs,
        "unpaired": unpaired,
    });
    fs::create_dir_all(directory)?;
    if !managed_dir(directory)? {
        return Err(io::Error::other(
            "comparison directory is not a real operator-owned directory",
        ));
    }
    let _lock = lock(directory)?;
    prune(directory, now, MAX_RECEIPTS - 1)?;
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

fn lock(directory: &Path) -> io::Result<fs::File> {
    let file = file_options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("comparison.lock"))?;
    if !private_file(&file.metadata()?) {
        return Err(io::Error::other(
            "comparison lock is not a private regular file",
        ));
    }
    file.lock()?;
    Ok(file)
}

fn file_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .mode(0o600);
    }
    options
}

fn private_file(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !super::approvals::operator_owned(metadata) || metadata.nlink() != 1 {
            return false;
        }
    }
    metadata.is_file()
}

fn managed_dir(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => {
            #[cfg(unix)]
            let owned = super::approvals::operator_owned(&metadata);
            #[cfg(not(unix))]
            let owned = true;
            Ok(owned)
        }
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn prune_comparisons(data: &Path, now: SystemTime) -> io::Result<usize> {
    let repositories = data.join("repositories");
    if !managed_dir(&repositories)? {
        return Ok(0);
    }
    let mut removed = 0;
    let mut failure = None;
    for entry in fs::read_dir(repositories)? {
        let result = (|| {
            let entry = entry?;
            let name = entry.file_name();
            if !name
                .to_str()
                .and_then(|name| name.strip_prefix("repo_"))
                .is_some_and(|id| {
                    id.len() == 64
                        && id
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
                })
                || !managed_dir(&entry.path())?
            {
                return Ok(0);
            }
            let harness = entry.path().join("harness");
            let directory = harness.join("comparisons");
            if !managed_dir(&harness)? || !managed_dir(&directory)? {
                return Ok(0);
            }
            let _lock = lock(&directory)?;
            prune(&directory, now, MAX_RECEIPTS)
        })();
        match result {
            Ok(count) => removed += count,
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    failure.map_or(Ok(removed), Err)
}

fn prune(directory: &Path, now: SystemTime, capacity: usize) -> io::Result<usize> {
    let mut removed = 0;
    let mut retained = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !owned_name(name) || !entry.file_type()?.is_file() {
            continue;
        }
        let file = file_options().read(true).open(entry.path())?;
        let metadata = file.metadata()?;
        if !private_file(&metadata) || metadata.len() > MAX_BYTES {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.mode() & 0o077 != 0 {
                continue;
            }
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            continue;
        }
        let Some(object) = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| parse_json(text).ok())
            .and_then(|value| match value {
                JsonValue::Object(object) => Some(object),
                _ => None,
            })
        else {
            continue;
        };
        if !owned_payload(name, &object) {
            continue;
        }
        let modified = metadata.modified()?;
        let now = epoch_millis(now);
        let recorded = integer(&object, "recordedAtMs").unwrap_or_else(|| epoch_millis(modified));
        if linkable(&object) || expired(now, recorded) {
            fs::remove_file(entry.path())?;
            removed += 1;
        } else if name.ends_with(".json") {
            retained.push((recorded, entry.path()));
        }
    }
    retained.sort_unstable();
    let excess = retained.len().saturating_sub(capacity);
    for (_, path) in retained.into_iter().take(excess) {
        fs::remove_file(path)?;
    }
    Ok(removed + excess)
}

fn owned_payload(name: &str, object: &JsonObject) -> bool {
    let Some(((task, round), phase)) = text(object, "task")
        .zip(integer(object, "round"))
        .zip(text(object, "phase"))
    else {
        return false;
    };
    name.rsplit_once('.')
        .is_some_and(|(stem, _)| stem == format!("{task}-{round}-{phase}"))
        && native_measurement(object)
        && matches!(
            object.get(&"baseline".into()),
            Some(JsonValue::Object(_) | JsonValue::Null)
        )
        && ["pairs", "unpaired"]
            .into_iter()
            .all(|key| matches!(object.get(&key.into()), Some(JsonValue::Array(_))))
}

fn owned_name(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let Some((stem, phase)) = stem.rsplit_once('-') else {
        return false;
    };
    let Some((task, round)) = stem.rsplit_once('-') else {
        return false;
    };
    matches!(ext, "json" | "tmp")
        && matches!(phase, "candidate" | "verification")
        && round.parse::<u8>().is_ok_and(|round| round > 0)
        && task
            .strip_prefix("harness-task-")
            .is_some_and(|id| id.len() == 26 && id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(
        directory: &Path,
        id: usize,
        recorded: Option<SystemTime>,
        join: Option<&str>,
    ) -> std::path::PathBuf {
        let task = format!("harness-task-{id:026x}");
        let path = directory.join(format!("{task}-1-candidate.json"));
        let mut report = json!({
            "source": "recorded", "measurement": "native-dry-run", "task": task,
            "round": 1, "phase": "candidate", "baseline": null,
            "pairs": [], "unpaired": [{"reason": "baseline-unavailable"}],
        });
        if let Some(recorded) = recorded {
            report["recordedAtMs"] = epoch_millis(recorded).into();
        }
        if let Some(key) = join {
            report[key] = "opaque-fixture".into();
        }
        file_options()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap()
            .write_all(report.to_string().as_bytes())
            .unwrap();
        path
    }

    #[test]
    fn comparison_retention_bounds_completed_receipts_by_age_and_count() {
        let directory =
            std::env::temp_dir().join(crate::platform::identifier("harness-retention-").unwrap());
        fs::create_dir(&directory).unwrap();
        let keep = directory.join("notes.json");
        fs::write(&keep, "local notes").unwrap();
        let unowned = directory.join("harness-task-unrelated-1-candidate.json");
        fs::write(&unowned, "local notes").unwrap();
        let base = SystemTime::now();
        for index in 0..=MAX_RECEIPTS {
            receipt(
                &directory,
                index,
                Some(base + Duration::from_secs(index as u64)),
                None,
            );
        }
        prune(
            &directory,
            base + Duration::from_secs(MAX_RECEIPTS as u64),
            MAX_RECEIPTS - 1,
        )
        .unwrap();
        assert_eq!(fs::read_dir(&directory).unwrap().count(), MAX_RECEIPTS + 1);
        prune(
            &directory,
            base + MAX_AGE + Duration::from_secs(MAX_RECEIPTS as u64),
            MAX_RECEIPTS,
        )
        .unwrap();
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
        assert!(keep.is_file() && unowned.is_file());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn comparison_retention_sweeps_linkable_batches_without_session_state() {
        let data =
            std::env::temp_dir().join(crate::platform::identifier("harness-sweep-").unwrap());
        let harness = data
            .join("repositories")
            .join(format!("repo_{}", "1".repeat(64)))
            .join("harness");
        let directory = harness.join("comparisons");
        fs::create_dir_all(&directory).unwrap();
        let now = SystemTime::now();
        let linked = receipt(&directory, 1, None, Some("runID"));
        let link_ref = receipt(&directory, 2, None, Some("runRef"));
        let expired = receipt(&directory, 3, Some(now - MAX_AGE), None);
        let current = receipt(&directory, 4, Some(now), None);
        let independent = receipt(&directory, 5, None, None);
        let staged = receipt(&directory, 6, None, Some("runID"));
        let temporary = staged.with_extension("tmp");
        fs::rename(&staged, &temporary).unwrap();
        let unrelated = receipt(&directory, 7, None, Some("runID"));
        let mismatched = directory.join(format!("harness-task-{:026x}-1-candidate.json", 8));
        fs::rename(&unrelated, &mismatched).unwrap();
        let operator_copy = receipt(&harness, 9, None, Some("runID"));
        #[cfg(unix)]
        {
            let outside = data.join("outside");
            fs::create_dir(&outside).unwrap();
            let copied = receipt(&outside, 10, None, Some("runID"));
            let false_repository = data
                .join("repositories")
                .join(format!("repo_{}", "2".repeat(64)));
            std::os::unix::fs::symlink(&outside, false_repository).unwrap();
            std::os::unix::fs::symlink(&copied, directory.join(copied.file_name().unwrap()))
                .unwrap();
        }
        assert_eq!(prune_comparisons(&data, now).unwrap(), 4);
        for path in [linked, link_ref, expired, temporary] {
            assert!(!path.exists());
        }
        for path in [current, independent, mismatched, operator_copy] {
            assert!(path.is_file());
        }
        fs::remove_dir_all(data).unwrap();
    }
}
