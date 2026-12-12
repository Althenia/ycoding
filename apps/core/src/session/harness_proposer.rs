use super::{
    harness_probe::{
        Call, REPLAYED, Reply, array, complete, items, lockdown, member, quoted, string, text,
    },
    helper_generation::Dependencies,
};
use crate::{
    harness::{
        Applicability, Basis, Candidate, Change, Completion, Component, Composition, Contrast,
        Edit, Error, Execution, Experience, Observation, Op, Origin, Outcome, Pending,
        PriorEvidence, Proposer, Strategy, Task, Version, rules,
    },
    resources::memory::format::sha256,
    tools::policy::helper::Role,
};
use std::collections::BTreeSet;
use ycoding_schema::{JsonValue, ObjectEncoder, parse_json};

const MAX_EDITS: usize = 4;
const KEY_CHARS: usize = 120;
const CONTENT_CHARS: usize = 4_000;
const SENTENCE_CHARS: usize = 1_000;
const EVIDENCE_CHARS: usize = 500;
const MAX_EVIDENCE: usize = 8;
const MAX_CITATIONS: usize = 64;
const EXCERPT_CHARS: usize = 200;
const DEFAULT_CONFIDENCE: f64 = 0.5;

const PROPOSE: &str = include_str!("harness_prompts/propose.md");

const COMPOSE: &str = include_str!("harness_prompts/compose.md");

const REFLECT: &str = include_str!("harness_prompts/reflect.md");

pub struct Service {
    dependencies: Dependencies,
}

impl Service {
    pub fn new(dependencies: Dependencies) -> Self {
        Self { dependencies }
    }

    async fn ask(
        &self,
        task: &Task,
        source: &'static str,
        system: &str,
        user: String,
    ) -> Option<String> {
        let mut agent = lockdown(&self.dependencies, task);
        agent.system = Some(system.into());
        match complete(
            &self.dependencies,
            task,
            Call {
                role: Role::Decision,
                source,
                agent,
                user,
                timeout: None,
            },
        )
        .await
        {
            Reply::Text(text) => Some(text),
            Reply::Silent | Reply::Failed(_) | Reply::TimedOut => None,
        }
    }
}

impl Proposer for Service {
    fn propose(
        &self,
        task: &Task,
        base: &Version,
        baseline: &Execution,
        prior: PriorEvidence<'_>,
        count: usize,
    ) -> Pending<'_, Vec<Candidate>> {
        let (task, base, baseline, prior) = (
            task.clone(),
            base.clone(),
            baseline.clone(),
            prior_json(prior),
        );
        Box::pin(async move {
            if count == 0 {
                return Ok(Vec::new());
            }
            let user = quoted(&[
                ("task", subject(&task)),
                ("count", JsonValue::Number(count as f64)),
                ("items", items(&base.harness)),
                ("baseline", execution(&baseline)),
                ("prior", prior),
            ]);
            let output = self
                .ask(&task, "harness-propose", PROPOSE, user)
                .await
                .ok_or_else(|| {
                    Error::Unavailable("proposal helper returned no usable reply".into())
                })?;
            candidates(&output, &task, &base, count)
        })
    }

    fn compose(
        &self,
        task: &Task,
        base: &Version,
        baseline: &Execution,
        probes: &[Execution],
        candidates: &[Candidate],
        prior: PriorEvidence<'_>,
    ) -> Pending<'_, Composition> {
        let (task, base, baseline, probes, candidates, prior) = (
            task.clone(),
            base.clone(),
            baseline.clone(),
            probes.to_vec(),
            candidates.to_vec(),
            prior_json(prior),
        );
        Box::pin(async move {
            if candidates.is_empty() {
                return Ok(empty());
            }
            let user = quoted(&[
                ("task", subject(&task)),
                ("items", items(&base.harness)),
                ("baseline", execution(&baseline)),
                ("prior", prior),
                (
                    "candidates",
                    JsonValue::Array(
                        candidates
                            .iter()
                            .map(|candidate| candidate_json(candidate, &probes))
                            .collect(),
                    ),
                ),
            ]);
            let output = self.ask(&task, "harness-compose", COMPOSE, user).await;
            Ok(output
                .map(|output| judge(&output, &candidates, &probes))
                .unwrap_or_else(empty))
        })
    }

    fn reflect(
        &self,
        task: &Task,
        completion: &Completion,
        composition: Option<&Composition>,
        lessons: &[Experience],
    ) -> Pending<'_, Vec<Experience>> {
        let (task, completion, composition, lessons) = (
            task.clone(),
            completion.clone(),
            composition.cloned(),
            lessons.to_vec(),
        );
        Box::pin(async move {
            let user = quoted(&[
                ("task", subject(&task)),
                ("version", string(&completion.version.0)),
                ("reached", string(&format!("{:?}", completion.reached))),
                ("execution", execution(&completion.execution)),
                (
                    "composition",
                    composition
                        .as_ref()
                        .map_or(JsonValue::Null, composition_json),
                ),
                ("lessons", lessons_json(&lessons)),
                ("evidence", evidence_json(&completion.observation)),
            ]);
            let output = self.ask(&task, "harness-reflect", REFLECT, user).await;
            Ok(output
                .map(|output| experiences(&output, &task, &completion, composition.as_ref()))
                .unwrap_or_default())
        })
    }
}

fn empty() -> Composition {
    Composition {
        kept: Vec::new(),
        dropped: Vec::new(),
        contrasts: Vec::new(),
    }
}

fn subject(task: &Task) -> JsonValue {
    ObjectEncoder::new()
        .field("text", task.text.as_str())
        .field("agent", task.agent.as_str())
        .field(
            "domains",
            &JsonValue::Array(task.domains.iter().map(|domain| string(domain)).collect()),
        )
        .finish()
}

fn evidence_json(observation: &Observation) -> JsonValue {
    JsonValue::Array(
        observation
            .references()
            .iter()
            .take(MAX_CITATIONS)
            .map(|id| {
                let (kind, excerpt) = id.split_once(':').unwrap_or((id.as_str(), ""));
                ObjectEncoder::new()
                    .field("id", id.as_str())
                    .field("kind", kind)
                    .field("excerpt", bounded(excerpt, EXCERPT_CHARS).as_str())
                    .finish()
            })
            .collect(),
    )
}

fn label(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Completed => "completed".into(),
        Outcome::Failed(reason) => format!("failed: {reason}"),
        Outcome::Abstained => "abstained".into(),
        Outcome::Exhausted => "exhausted".into(),
    }
}

fn execution(execution: &Execution) -> JsonValue {
    ObjectEncoder::new()
        .field("candidate", execution.candidate.as_str())
        .field("outcome", label(&execution.outcome).as_str())
        .field(
            "tokens",
            &execution
                .tokens
                .map_or(JsonValue::Null, |tokens| JsonValue::Number(tokens as f64)),
        )
        .field("latencyMs", &JsonValue::Number(execution.latency_ms as f64))
        .field("reply", execution.summary.as_str())
        .finish()
}

fn edit_json(edit: &Edit, index: usize) -> JsonValue {
    let (op, content) = match &edit.op {
        Op::Set(content) => ("set", string(content)),
        Op::Remove => ("remove", JsonValue::Null),
    };
    ObjectEncoder::new()
        .field("edit", &JsonValue::Number(index as f64))
        .field("component", edit.component.as_str())
        .field("key", edit.key.as_str())
        .field("op", op)
        .field("content", &content)
        .field("rationale", edit.rationale.as_str())
        .finish()
}

fn candidate_json(candidate: &Candidate, probes: &[Execution]) -> JsonValue {
    ObjectEncoder::new()
        .field("id", candidate.id.as_str())
        .field(
            "scope",
            match candidate.origin {
                Origin::General => "invariant",
                Origin::Domain => "domain",
            },
        )
        .field(
            "edits",
            &JsonValue::Array(
                candidate
                    .edits
                    .iter()
                    .enumerate()
                    .map(|(index, edit)| edit_json(edit, index))
                    .collect(),
            ),
        )
        .field(
            "probe",
            &probes
                .iter()
                .find(|probe| probe.candidate == candidate.id)
                .map_or(JsonValue::Null, execution),
        )
        .finish()
}

fn lessons_json(lessons: &[Experience]) -> JsonValue {
    JsonValue::Array(
        lessons
            .iter()
            .filter(|lesson| lesson.basis == Basis::Observed && !lesson.evidence.is_empty())
            .map(|lesson| {
                ObjectEncoder::new()
                    .field("cue", lesson.cue.as_str())
                    .field("lesson", lesson.lesson.as_str())
                    .finish()
            })
            .collect(),
    )
}

fn prior_json(prior: PriorEvidence<'_>) -> JsonValue {
    ObjectEncoder::new()
        .field(
            "probes",
            &JsonValue::Array(
                prior
                    .probes
                    .iter()
                    .rev()
                    .take(MAX_EVIDENCE)
                    .rev()
                    .map(execution)
                    .collect(),
            ),
        )
        .field(
            "composition",
            &prior.composition.map_or(JsonValue::Null, composition_json),
        )
        .field("lessons", &lessons_json(prior.lessons))
        .finish()
}

fn composition_json(composition: &Composition) -> JsonValue {
    ObjectEncoder::new()
        .field(
            "kept",
            &JsonValue::Array(
                composition
                    .kept
                    .iter()
                    .enumerate()
                    .map(|(index, edit)| edit_json(edit, index))
                    .collect(),
            ),
        )
        .field(
            "dropped",
            &JsonValue::Array(
                composition
                    .dropped
                    .iter()
                    .map(|(edit, reason)| {
                        ObjectEncoder::new()
                            .field("key", edit.key.as_str())
                            .field("reason", reason.as_str())
                            .finish()
                    })
                    .collect(),
            ),
        )
        .field(
            "observations",
            &JsonValue::Array(
                composition
                    .contrasts
                    .iter()
                    .map(|contrast| string(&contrast.observation))
                    .collect(),
            ),
        )
        .finish()
}

fn parse(output: &str) -> Option<JsonValue> {
    parse_json(output.trim()).ok()
}

fn bounded(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

fn strings(value: &JsonValue, key: &str, limit: usize, count: usize) -> Vec<String> {
    array(value, key)
        .iter()
        .filter_map(|item| match item {
            JsonValue::String(text) => text.as_str().map(str::trim),
            _ => None,
        })
        .filter(|item| !item.is_empty())
        .take(count)
        .map(|item| bounded(item, limit))
        .collect()
}

fn component(name: &str) -> Option<Component> {
    REPLAYED
        .into_iter()
        .find(|component| component.as_str() == name)
}

fn exists(harness: &crate::harness::Harness, component: Component, key: &str) -> bool {
    harness
        .items
        .get(&component)
        .is_some_and(|items| items.iter().any(|item| item.key == key))
}

fn edit(value: &JsonValue, harness: &crate::harness::Harness, origin: Origin) -> Option<Edit> {
    let component = component(text(value, "component")?)?;
    let key = text(value, "key")?;
    let rationale = text(value, "rationale")?;
    if key.is_empty()
        || key.chars().count() > KEY_CHARS
        || key.chars().any(char::is_control)
        || rationale.is_empty()
    {
        return None;
    }
    let op = match text(value, "op")? {
        "set" => {
            let content = text(value, "content")?;
            if content.is_empty() || content.chars().count() > CONTENT_CHARS {
                return None;
            }
            Op::Set(content.to_owned())
        }
        "remove" if exists(harness, component, key) => Op::Remove,
        _ => return None,
    };
    Some(Edit {
        component,
        key: key.to_owned(),
        op,
        origin,
        rationale: bounded(rationale, SENTENCE_CHARS),
    })
}

fn identify(base: &Version, edits: &[Edit]) -> String {
    let body = edits
        .iter()
        .map(|edit| {
            let (op, content) = match &edit.op {
                Op::Set(content) => ("set", content.as_str()),
                Op::Remove => ("remove", ""),
            };
            format!(
                "{}\u{1f}{}\u{1f}{op}\u{1f}{content}",
                edit.component.as_str(),
                edit.key
            )
        })
        .collect::<Vec<_>>()
        .join("\u{1e}");
    format!(
        "cand-{}",
        &sha256(format!("{}\u{1e}{body}", base.id.0))[..12]
    )
}

fn candidate(value: &JsonValue, base: &Version, origin: Origin) -> Option<Candidate> {
    let proposed = array(value, "edits");
    if proposed.is_empty() || proposed.len() > MAX_EDITS {
        return None;
    }
    let edits = proposed
        .iter()
        .map(|item| edit(item, &base.harness, origin))
        .collect::<Option<Vec<_>>>()?;
    Some(Candidate {
        id: identify(base, &edits),
        origin,
        base: base.id.clone(),
        harness: rules::apply(&base.harness, &edits),
        edits,
    })
}

fn candidates(
    output: &str,
    task: &Task,
    base: &Version,
    count: usize,
) -> Result<Vec<Candidate>, Error> {
    let invalid = || Error::Invalid("proposal reply requires a candidates array".into());
    let parsed = parse(output).ok_or_else(invalid)?;
    let Some(JsonValue::Array(proposed)) = member(&parsed, "candidates") else {
        return Err(invalid());
    };
    let origin = if task.domains.is_empty() {
        Origin::General
    } else {
        Origin::Domain
    };
    let mut seen = BTreeSet::new();
    Ok(proposed
        .iter()
        .filter_map(|item| {
            let scope = match text(item, "scope") {
                Some("invariant") => Origin::General,
                Some("domain") => Origin::Domain,
                Some(_) => return None,
                None => origin,
            };
            candidate(item, base, scope)
        })
        .filter(|candidate| seen.insert(candidate.id.clone()))
        .take(count)
        .collect())
}

fn completed(probes: &[Execution], id: &str) -> bool {
    probes
        .iter()
        .any(|probe| probe.candidate == id && probe.outcome == Outcome::Completed)
}

fn judge(output: &str, candidates: &[Candidate], probes: &[Execution]) -> Composition {
    let Some(parsed) = parse(output) else {
        return empty();
    };
    let mut composition = empty();
    let mut decided = BTreeSet::new();
    for verdict in array(&parsed, "verdicts") {
        let Some(found) = text(verdict, "candidate")
            .and_then(|id| candidates.iter().find(|candidate| candidate.id == id))
        else {
            continue;
        };
        let Some(JsonValue::Number(index)) = member(verdict, "edit") else {
            continue;
        };
        if *index < 0.0 || index.fract() != 0.0 {
            continue;
        }
        let index = *index as usize;
        let Some(edit) = found.edits.get(index) else {
            continue;
        };
        if !decided.insert((found.id.clone(), index)) {
            continue;
        }
        let better = strings(verdict, "better", EVIDENCE_CHARS, MAX_EVIDENCE);
        let worse = strings(verdict, "worse", EVIDENCE_CHARS, MAX_EVIDENCE);
        let observation = bounded(
            text(verdict, "observation").unwrap_or_default(),
            SENTENCE_CHARS,
        );
        let keep = matches!(member(verdict, "keep"), Some(JsonValue::Bool(true)));
        let refusal = if !keep {
            Some(
                text(verdict, "reason")
                    .filter(|reason| !reason.is_empty())
                    .map_or_else(
                        || "judged not better".to_owned(),
                        |reason| bounded(reason, SENTENCE_CHARS),
                    ),
            )
        } else if !completed(probes, &found.id) {
            Some("probe did not complete".to_owned())
        } else if better.is_empty() || observation.is_empty() {
            Some("no-contrast-evidence".to_owned())
        } else {
            None
        };
        if !observation.is_empty() || refusal.is_none() {
            composition.contrasts.push(Contrast {
                edit: edit.clone(),
                better,
                worse,
                observation,
            });
        }
        match refusal {
            None if !composition.kept.contains(edit) => composition.kept.push(edit.clone()),
            None => {}
            Some(reason) => composition.dropped.push((edit.clone(), reason)),
        }
    }
    for candidate in candidates {
        for (index, edit) in candidate.edits.iter().enumerate() {
            if !decided.contains(&(candidate.id.clone(), index)) {
                composition
                    .dropped
                    .push((edit.clone(), "not judged".to_owned()));
            }
        }
    }
    composition
}

fn experiences(
    output: &str,
    task: &Task,
    completion: &Completion,
    composition: Option<&Composition>,
) -> Vec<Experience> {
    let Some(parsed) = parse(output) else {
        return Vec::new();
    };
    array(&parsed, "experiences")
        .iter()
        .filter_map(|item| experience(item, task, completion, composition))
        .collect()
}

fn experience(
    value: &JsonValue,
    task: &Task,
    completion: &Completion,
    composition: Option<&Composition>,
) -> Option<Experience> {
    let strategy = match text(value, "strategy")? {
        "success" => Strategy::Success,
        "failure" => Strategy::Failure,
        _ => return None,
    };
    let cue = bounded(text(value, "cue")?, SENTENCE_CHARS);
    let lesson = bounded(text(value, "lesson")?, SENTENCE_CHARS);
    if cue.is_empty() || lesson.is_empty() {
        return None;
    }
    let evidence = strings(value, "evidence", EVIDENCE_CHARS, MAX_CITATIONS);
    let confidence = match member(value, "confidence") {
        Some(JsonValue::Number(number)) if number.is_finite() => number.clamp(0.0, 1.0),
        _ => DEFAULT_CONFIDENCE,
    };
    let kept = composition
        .map(|composition| composition.kept.as_slice())
        .unwrap_or_default();
    Some(Experience {
        id: cue.clone(),
        strategy,
        cue,
        lesson,
        basis: if evidence.is_empty() {
            Basis::Assumed
        } else {
            Basis::Observed
        },
        evidence,
        confidence: confidence as f32,
        applicability: Applicability {
            domains: task.domains.clone(),
            components: kept
                .iter()
                .map(|edit| edit.component)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
            agents: vec![task.agent.clone()],
        },
        change: (!kept.is_empty()).then(|| Change {
            version: completion.version.clone(),
            edits: kept
                .iter()
                .map(|edit| format!("{}/{}", edit.component.as_str(), edit.key))
                .collect(),
        }),
    })
}

pub use crate::resources::decision::workflows::{
    HarnessCandidate, HarnessSelectionInput, HarnessSelectionOutcome, select_harness_resources,
};
