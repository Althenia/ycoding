use crate::harness::{
    Basis, Ceiling, Completion, Component, Controller, Evidence, Execution, Experience, Stage,
    Task, Version,
};
use std::{sync::Arc, time::Instant};
use ycoding_ai::llm;
use ycoding_schema::session;
use ycoding_store::analytics::operations::{Metric, Outcome, record};

#[derive(Clone)]
pub struct Hooks {
    pub controller: Arc<dyn Controller>,
    pub ceiling: Ceiling,
}

pub struct Run {
    pub version: Version,
    pub lessons: Vec<Experience>,
    started: Instant,
    steps: u32,
    tokens: Option<u64>,
}

impl Run {
    pub fn observe(&mut self, tokens: Option<f64>) {
        self.steps += 1;
        self.tokens = self
            .tokens
            .zip(tokens.filter(|tokens| tokens.is_finite() && *tokens >= 0.0))
            .map(|(total, tokens)| total.saturating_add(tokens as u64));
    }
}

pub fn task(session: &session::Id, agent: &str, text: &str) -> Task {
    Task {
        session: session.clone(),
        agent: agent.to_owned(),
        text: text.to_owned(),
        domains: Vec::new(),
    }
}

pub async fn prepare(hooks: &Hooks, task: Task) -> Option<Run> {
    let started = Instant::now();
    let prepared = hooks.controller.prepare(task, hooks.ceiling.clone()).await;
    record(
        Metric::HarnessPrepareMicros,
        started.elapsed().as_micros().min(u64::MAX as u128) as u64,
        if prepared.is_ok() {
            Outcome::Ok
        } else {
            Outcome::Failed
        },
    );
    match prepared {
        Ok(prepared) => Some(Run {
            version: prepared.version,
            lessons: prepared.lessons,
            started: Instant::now(),
            steps: 0,
            tokens: Some(0),
        }),
        Err(error) => {
            tracing::warn!(%error, "harness preparation failed; running without harness guidance");
            None
        }
    }
}

fn guidance(heading: String, title: &str, body: &str) -> llm::TextPart {
    llm::TextPart::from(format!("## {heading}\n### {title}\n{body}").as_str())
}

fn evidenced(lesson: &Experience) -> bool {
    lesson.basis == Basis::Observed && !lesson.evidence.is_empty()
}

pub fn apply(
    system: &[llm::TextPart],
    version: &Version,
    lessons: &[Experience],
) -> Vec<llm::TextPart> {
    let parts: Vec<_> = system
        .iter()
        .cloned()
        .chain(Component::ALL.into_iter().flat_map(|component| {
            let items = version
                .harness
                .items
                .get(&component)
                .into_iter()
                .flatten()
                .filter(|item| !item.key.starts_with("canonical:"))
                .map(move |item| {
                    guidance(
                        format!("Harness {}", component.as_str()),
                        &item.key,
                        &item.content,
                    )
                });
            let learned = lessons
                .iter()
                .filter(|lesson| evidenced(lesson))
                .filter(move |lesson| {
                    let components = &lesson.applicability.components;
                    components.contains(&component)
                        || (components.is_empty() && component == Component::SystemPrompt)
                })
                .map(move |lesson| {
                    guidance(
                        format!("Harness {} experience", component.as_str()),
                        &lesson.cue,
                        &lesson.lesson,
                    )
                });
            items.chain(learned)
        }))
        .collect();
    let bytes = parts[system.len()..]
        .iter()
        .filter_map(|part| part.text.as_str())
        .fold(0u64, |bytes, text| bytes.saturating_add(text.len() as u64));
    record(Metric::HarnessGuidanceBytes, bytes, Outcome::Ok);
    parts
}

pub async fn reflect(
    hooks: &Hooks,
    task: Task,
    run: Run,
    evidence: Evidence,
    ran: Result<(), String>,
) -> Result<(), crate::harness::Error> {
    let observation = evidence.observation(&task.session, run.steps);
    let completion = Completion {
        version: run.version.id.clone(),
        execution: Execution {
            candidate: run.version.id.0.clone(),
            outcome: evidence.outcome(ran),
            tokens: run.tokens.filter(|_| run.steps != 0),
            latency_ms: run.started.elapsed().as_millis() as u64,
            steps: run.steps,
            signals: evidence.signals(),
            summary: evidence.summary(),
        },
        reached: Stage::Adopt,
        observation,
    };
    hooks.controller.reflect(task, completion).await.map(|_| ())
}
