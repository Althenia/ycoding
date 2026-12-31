mod start;

use super::{EXIT_FAILURE, EXIT_OK, LaunchError};
use std::{env, path::Path};
use ycoding_core::{
    feature_value,
    platform::{git, worktree},
    resources::config::{Configuration, LoadOptions, Roots},
    session::{
        harness_config::{self, Trial},
        refinement::{self, Stop, Summary, Task},
    },
    ycoding_schema::{
        DomainEncode, JsonValue, ObjectEncoder, feature_value::Row, parse_json, stringify_json,
    },
};

#[derive(Debug)]
pub enum Action {
    Discover(String, [String; 3]),
    Learning,
    RevertLearning { current: String, previous: String },
    Preview(String),
    Start(String),
    Results(Option<String>),
    Cancel(String),
    Revert { current: String, previous: String },
}

fn trial_id(id: &str) -> bool {
    id.len() == 30
        && id.starts_with("htr_")
        && id[4..].bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn manifest(path: &str) -> bool {
    path.len() <= 512
        && path.rsplit('/').next() == Some("Cargo.toml")
        && path.split('/').all(|part| {
            !part.is_empty()
                && part.len() <= 128
                && !part.starts_with(['.', '-'])
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        })
}

fn revision(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

pub(super) fn parse(args: &[String]) -> Result<Option<Action>, LaunchError> {
    let [group, action, rest @ ..] = args else {
        return Ok(None);
    };
    if group != "harness" {
        return Ok(None);
    }
    Ok(Some(match (action.as_str(), rest) {
        ("learning", []) => Action::Learning,
        ("discover", [path, study, transfer, evaluation]) if manifest(path) => Action::Discover(
            path.clone(),
            [study.clone(), transfer.clone(), evaluation.clone()],
        ),
        ("revert-learning", [current, previous])
            if revision(current) && revision(previous) && current != previous =>
        {
            Action::RevertLearning {
                current: current.clone(),
                previous: previous.clone(),
            }
        }
        ("preview", [path]) if manifest(path) => Action::Preview(path.clone()),
        ("start", [path]) if manifest(path) => Action::Start(path.clone()),
        ("results", []) => Action::Results(None),
        ("results", [id]) if trial_id(id) => Action::Results(Some(id.clone())),
        ("cancel", [id]) if trial_id(id) => Action::Cancel(id.clone()),
        ("revert", [current, previous])
            if revision(current) && revision(previous) && current != previous =>
        {
            Action::Revert {
                current: current.clone(),
                previous: previous.clone(),
            }
        }
        (
            "preview" | "start" | "results" | "cancel" | "revert" | "learning" | "discover"
            | "revert-learning",
            _,
        ) => {
            return Err(LaunchError::Usage(
                "invalid local refinement arguments".to_owned(),
            ));
        }
        _ => return Ok(None),
    }))
}

fn options(roots: &Roots) -> Result<LoadOptions, Stop> {
    let directory = env::current_dir().map_err(|_| Stop::NotRepository)?;
    let environment = super::runtime_environment(env::vars());
    let project = !super::truthy(
        environment
            .get("YCODING_CONFIG_PROJECT_DISABLE")
            .or_else(|| environment.get("YCODING_DISABLE_PROJECT_CONFIG")),
    );
    Ok(LoadOptions {
        directory,
        roots: roots.clone(),
        project,
        file: environment
            .get("YCODING_CONFIG")
            .filter(|value| !value.is_empty())
            .map(Into::into),
        content: environment.get("YCODING_CONFIG_CONTENT").cloned(),
        env: environment,
    })
}

pub fn repository() -> Result<String, Stop> {
    let directory = env::current_dir().map_err(|_| Stop::NotRepository)?;
    let repo = git::Service::new(64 * 1024)
        .discover(&directory)
        .map_err(|_| Stop::NotRepository)?
        .ok_or(Stop::NotRepository)?;
    worktree::repository_key(&repo, "refinement", &directory).map_err(|_| Stop::NotRepository)
}

fn settings(options: &LoadOptions) -> Result<(Trial, Configuration), Stop> {
    let config = Configuration::load(options.clone()).map_err(|_| Stop::InvalidLimits)?;
    Ok((harness_config::trial(&config)?, config))
}

fn prepare(options: &LoadOptions, path: &str) -> Result<(Task, Trial, Configuration), Stop> {
    let (mut trial, config) = settings(options)?;
    let task = Task::prepare(&options.directory, Path::new(path))?;
    trial.limits = task.limits(trial.limits)?;
    Ok((task, trial, config))
}

fn preview(options: &LoadOptions, path: &str) -> String {
    let plan = prepare(options, path);
    let preview = ObjectEncoder::new()
        .field("kind", "preview")
        .field("basis", "local-task-and-policy-only")
        .field("eligible", &plan.is_ok());
    let value = match plan {
        Ok((_, trial, _)) => preview
            .field("stop", &JsonValue::Null)
            .field("limits", &trial.limits_value())
            .field(
                "reviewOnly",
                &trial
                    .review_only
                    .iter()
                    .map(|key| JsonValue::String((*key).into()))
                    .collect::<Vec<_>>(),
            ),
        Err(reason) => preview.field("stop", reason.to_string().as_str()),
    };
    stringify_json(&value.finish())
}

fn settled_usage(row: &Summary) -> bool {
    (row.attempts > 0 || row.source_checks.is_some()) && row.in_flight == 0
}

fn public_summary(row: &Summary) -> Result<JsonValue, Stop> {
    let JsonValue::Object(mut object) = parse_json(&row.json()).map_err(|_| Stop::Storage)? else {
        return Err(Stop::Storage);
    };
    for key in ["ownerKey", "repository"] {
        object.remove(&key.into());
    }
    if !settled_usage(row) {
        for key in ["tokens", "costMicrousd"] {
            object.insert(key.into(), JsonValue::Null);
        }
    }
    object.insert(
        "basis".into(),
        JsonValue::String("native-refinement".into()),
    );
    object.insert("improvementEstablished".into(), JsonValue::Bool(false));
    if let Some(comparison) = feature_value::trial_comparison(row) {
        object.insert("comparison".into(), comparison.encode());
    }
    Ok(JsonValue::Object(object))
}

fn results(data: &Path, id: Option<&str>) -> Result<String, Stop> {
    let rows = refinement::results(data, &repository()?)?;
    let value = if let Some(id) = id {
        public_summary(rows.iter().find(|row| row.id == id).ok_or(Stop::Stale)?)?
    } else {
        JsonValue::Array(rows.iter().map(public_summary).collect::<Result<_, _>>()?)
    };
    Ok(stringify_json(&value))
}

pub fn execute(roots: &Roots, action: Action) -> Result<(String, u8), Stop> {
    let data = &roots.data;
    let output = match action {
        Action::Learning => refinement::learning(data, &repository()?)?.json(),
        Action::RevertLearning { current, previous } => {
            refinement::revert_learning(data, &repository()?, &current, &previous)?.json()
        }
        Action::Discover(path, sources) => {
            let options = options(roots)?;
            let (task, trial, _) = prepare(&options, &path)?;
            start::discover(
                &options,
                &task,
                trial,
                sources.each_ref().map(String::as_str),
            )?
        }
        Action::Preview(path) => preview(&options(roots)?, &path),
        Action::Start(path) => {
            let options = options(roots)?;
            let (task, trial, config) = prepare(&options, &path)?;
            let report = start::run(options, task, trial, config)?;
            let row = report.summary();
            let code = if row.stop.is_some() {
                EXIT_FAILURE
            } else {
                EXIT_OK
            };
            return Ok((stringify_json(&public_summary(row)?), code));
        }
        Action::Results(id) => results(data, id.as_deref())?,
        Action::Cancel(id) => {
            let rows = refinement::results(data, &repository()?)?;
            if !rows
                .iter()
                .any(|row| row.id == id && row.finished_ms.is_none())
                || !refinement::cancel(data, &id)?
            {
                return Err(Stop::Stale);
            }
            format!("cancellation requested for {id}")
        }
        Action::Revert { current, previous } => {
            let repository = repository()?;
            let state = refinement::lineage(data, &repository)?;
            if state.current.as_ref() != Some(&current)
                || state.previous.as_ref() != Some(&previous)
            {
                return Err(Stop::Stale);
            }
            refinement::rollback(data, &repository, &current)?.json()
        }
    };
    Ok((output, EXIT_OK))
}

pub fn comparison(row: &Row) -> String {
    let mut fields = vec![format!(
        "{} · {} · {}",
        row.label.as_str().unwrap_or("comparison"),
        row.basis.as_str().unwrap_or("unavailable"),
        row.status.as_str().unwrap_or("unavailable")
    )];
    if let Some(reason) = row.reason.as_ref().and_then(|value| value.as_str()) {
        fields.push(reason.into());
    }
    if let Some(effect) = row.effect {
        fields.push(format!("paired difference {}", effect.get()));
    }
    for arm in row.arms.iter().flatten() {
        let name = arm.name.as_str().unwrap_or("arm");
        let outcome = match (arm.verified, arm.failed) {
            (Some(ok), Some(failed)) => format!(
                "; {}/{} verified checks passed",
                ok.get(),
                ok.get() + failed.get()
            ),
            _ => String::new(),
        };
        fields.push(format!(
            "{name}: {} observations, {} attempted, {} exposed, {} unknown{outcome}",
            arm.observations.get(),
            arm.attempted.get(),
            arm.exposed.get(),
            arm.unknown.get()
        ));
    }
    if let Some(uncertainty) = row.uncertainty.as_ref().and_then(|value| value.as_str()) {
        fields.push(uncertainty.into());
    }
    fields.join(" · ")
}

fn status_line(row: &Summary) -> String {
    let state = match row.stop {
        Some(reason) => reason.to_string(),
        None if row.cancellation_requested => "cancellation requested".into(),
        None if row.finished_ms.is_none() => "running".into(),
        None => "finished".into(),
    };
    if row.discovery.is_some() {
        let count = row
            .source_checks
            .map_or_else(|| "unreported".to_owned(), |n| n.to_string());
        return format!(
            "{}: {state}; {count} local source checks; {} recorded model attempts; {} ms",
            row.id, row.attempts, row.elapsed_ms
        );
    }
    let mut checked = 0;
    let mut verified = 0;
    let arms = row
        .probes
        .iter()
        .map(|probe| {
            let outcome = match (
                probe.receipt.is_some(),
                probe.attempts,
                probe.stop,
                probe.verified,
            ) {
                (true, 1, None, Some(success)) => {
                    checked += 1;
                    verified += usize::from(success);
                    if success {
                        "pass".into()
                    } else {
                        "fail".into()
                    }
                }
                (_, _, Some(reason), _) => reason.to_string(),
                _ => "unverified".into(),
            };
            format!("{:?}: {outcome}", probe.arm)
        })
        .collect::<Vec<_>>();
    let executed = row
        .probes
        .iter()
        .filter(|probe| probe.receipt.is_some())
        .count();
    let tokens = row
        .tokens
        .filter(|_| settled_usage(row))
        .map_or_else(|| "unreported".to_owned(), |v| v.to_string());
    let cost = row
        .cost_microusd
        .filter(|_| settled_usage(row))
        .map_or_else(|| "unreported".to_owned(), |v| v.to_string());
    let checks = if checked == 0 {
        "no verified checks".to_owned()
    } else {
        format!("{verified}/{checked} verified checks passed")
    };
    let mut lines = vec![format!(
        "{}: {state}; {executed} probes with receipts, {checks}; {} recorded model attempts, {} unsettled; {} ms, {tokens} tokens, estimated µUSD {cost}",
        row.id, row.attempts, row.in_flight, row.elapsed_ms
    )];
    if row.recovered {
        lines.push("recovered without replay".into());
    }
    if let Some(decision) = row.decision {
        lines.push(format!("evidence decision: {decision:?}"));
    }
    if !arms.is_empty() {
        lines.push(arms.join(", "));
    }
    if let Some(value) = feature_value::trial_comparison(row) {
        lines.push(comparison(&value));
    }
    lines.join("\n  ")
}

pub fn status(roots: &Roots, repository: Option<&str>) -> String {
    let mut lines =
        vec!["refinement trials · insufficient evidence for general improvement".to_owned()];
    let Some(repository) = repository else {
        lines.push("trial results and rollback require a Git repository".into());
        return lines.join("\n");
    };
    match options(roots).and_then(|options| settings(&options)) {
        Ok((trial, _)) => {
            lines.push(format!(
                "local trial policy before task limits: {}",
                stringify_json(&trial.limits_value())
            ));
            if !trial.review_only.is_empty() {
                lines.push(format!(
                    "review only, never executed: {}",
                    trial.review_only.join(", ")
                ));
            }
        }
        Err(reason) => lines.push(format!("local trial policy: {reason}")),
    }
    match refinement::results(&roots.data, repository) {
        Ok(rows) => {
            lines.push(format!(
                "{} eligible trial reservations in retained history",
                rows.len()
            ));
            lines.extend(rows.iter().map(status_line));
        }
        Err(reason) => lines.push(format!("trial results unavailable: {reason}")),
    }
    match refinement::lineage(&roots.data, repository) {
        Ok(state) => lines.push(format!("adoption and rollback: {}", state.json())),
        Err(reason) => lines.push(format!("adoption and rollback unavailable: {reason}")),
    }
    match refinement::learning(&roots.data, repository) {
        Ok(report) => {
            lines.push(format!(
                "Learning · {} isolated cycles · insufficient evidence for general improvement",
                report.cycles.len()
            ));
            if let Some(cycle) = report.active() {
                lines.push(format!(
                    "{}: {}; retained {:?}; next {:?}",
                    cycle.revision, cycle.reason, cycle.retained_policy, cycle.next
                ));
                if let Some(row) = feature_value::discovery_comparison(cycle) {
                    lines.push(comparison(&row));
                }
            }
        }
        Err(stop) => lines.push(format!("Learning unavailable: {stop}")),
    }
    lines.join("\n")
}
