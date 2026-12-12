use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};
use ycoding_core::{
    harness::{
        Applicability, Basis, Budget, Candidate, Ceiling, Change, Completion, Component,
        Composition, Contrast, Controller, Detail, Edit, Engine, Error, EvaluationBasis, Event,
        Events, Evidence, Execution, Experience, Experiences, FileVersions, FixtureOutcome,
        Harness, MemoryExperiences, Mode, Observation, Op, Origin, Outcome, Parts, Pending,
        PriorEvidence, Prober, Proposer, Replay, Settings, Signal, Stage, Strategy, Task, Version,
        VersionId, Versions, rules,
    },
    resources::memory::{
        Limits, Options, Repository, Scope, Service,
        okf::{self, Parsed},
    },
    session::runner::harness_hooks,
};
use ycoding_schema::session;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ycoding-harness-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Recorder(Mutex<Vec<Event>>);

impl Events for Recorder {
    fn emit(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}

impl Recorder {
    fn details(&self) -> Vec<Detail> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|event| event.detail.clone())
            .collect()
    }
    fn stages(&self) -> Vec<Stage> {
        self.0.lock().unwrap().iter().map(|e| e.stage).collect()
    }
}

struct Notes {
    recorded: Mutex<Vec<Experience>>,
    recall: Vec<Experience>,
}

impl Experiences for Notes {
    fn record(&self, experience: Experience) -> Pending<'_, ()> {
        Box::pin(async move {
            self.recorded.lock().unwrap().push(experience);
            Ok(())
        })
    }
    fn recall(&self, _task: &Task, _limit: usize) -> Pending<'_, Vec<Experience>> {
        let recall = self.recall.clone();
        Box::pin(async move { Ok(recall) })
    }
}

type Proposals = Box<dyn Fn(&Version) -> Vec<Candidate> + Send + Sync>;

struct Proposing {
    candidates: Proposals,
    composition: Option<Composition>,
    reflection: Vec<Experience>,
    proposed: Mutex<Vec<(usize, usize)>>,
    earlier_probes: Mutex<Vec<usize>>,
    reflected: AtomicUsize,
}

impl Proposer for Proposing {
    fn propose(
        &self,
        _task: &Task,
        base: &Version,
        _baseline: &Execution,
        prior: PriorEvidence<'_>,
        count: usize,
    ) -> Pending<'_, Vec<Candidate>> {
        self.proposed
            .lock()
            .unwrap()
            .push((count, prior.lessons.len()));
        self.earlier_probes.lock().unwrap().push(prior.probes.len());
        let candidates = (self.candidates)(base);
        Box::pin(async move { Ok(candidates) })
    }
    fn compose(
        &self,
        _task: &Task,
        _base: &Version,
        _baseline: &Execution,
        _probes: &[Execution],
        candidates: &[Candidate],
        _prior: PriorEvidence<'_>,
    ) -> Pending<'_, Composition> {
        let composition = self.composition.clone().unwrap_or_else(|| {
            let edits = candidates
                .iter()
                .flat_map(|candidate| candidate.edits.clone())
                .collect::<Vec<_>>();
            win(&edits)
        });
        Box::pin(async move { Ok(composition) })
    }
    fn reflect(
        &self,
        _task: &Task,
        _completion: &Completion,
        _composition: Option<&Composition>,
        _lessons: &[Experience],
    ) -> Pending<'_, Vec<Experience>> {
        self.reflected.fetch_add(1, Ordering::SeqCst);
        let reflection = self.reflection.clone();
        Box::pin(async move { Ok(reflection) })
    }
}

struct Probing {
    basis: EvaluationBasis,
    fixture: Option<fn(&Harness) -> Outcome>,
    baseline: Execution,
    tokens: u64,
    results: Mutex<HashMap<String, Result<Execution, Error>>>,
    baselines: AtomicUsize,
    probed: Mutex<Vec<(String, Budget)>>,
    in_flight: AtomicUsize,
    widest: AtomicUsize,
}

impl Prober for Probing {
    fn basis(&self) -> EvaluationBasis {
        self.basis
    }

    fn fixture_outcome(
        &self,
        baseline: &Execution,
        candidate: &Execution,
    ) -> Option<FixtureOutcome> {
        Some(
            if baseline.outcome != Outcome::Completed && candidate.outcome == Outcome::Completed {
                FixtureOutcome::Improved
            } else {
                FixtureOutcome::NotImproved
            },
        )
    }

    fn baseline(
        &self,
        _task: &Task,
        harness: &Harness,
        _budget: Budget,
    ) -> Pending<'_, (Execution, Replay)> {
        self.baselines.fetch_add(1, Ordering::SeqCst);
        let mut baseline = self.baseline.clone();
        if let Some(fixture) = self.fixture {
            baseline.outcome = fixture(harness);
        }
        Box::pin(async move { Ok((baseline, Replay { performed: vec![] })) })
    }
    fn probe(
        &self,
        _task: &Task,
        candidate: &Candidate,
        _replay: &Replay,
        budget: Budget,
    ) -> Pending<'_, Execution> {
        let id = candidate.id.clone();
        let outcome = self
            .fixture
            .map_or(Outcome::Completed, |fixture| fixture(&candidate.harness));
        self.probed.lock().unwrap().push((id.clone(), budget));
        Box::pin(async move {
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.widest.fetch_max(now, Ordering::SeqCst);
            ycoding_core::exec::yield_now().await;
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            self.results
                .lock()
                .unwrap()
                .remove(&id)
                .unwrap_or_else(|| Ok(execution(&id, outcome, self.tokens, 10, vec![])))
        })
    }
}

struct Racing {
    inner: FileVersions,
    rival: Mutex<Option<Version>>,
}

impl Versions for Racing {
    fn current(&self) -> Pending<'_, Version> {
        self.inner.current()
    }
    fn get(&self, id: &VersionId) -> Pending<'_, Option<Version>> {
        self.inner.get(id)
    }
    fn publish(&self, version: Version, expected: &VersionId) -> Pending<'_, ()> {
        let rival = self.rival.lock().unwrap().take();
        let expected = expected.clone();
        Box::pin(async move {
            if let Some(rival) = rival {
                self.inner.publish(rival, &expected).await?;
            }
            self.inner.publish(version, &expected).await
        })
    }
}

fn session_id() -> session::Id {
    session::Id::new("ses_harness").unwrap()
}

fn task() -> Task {
    Task {
        session: session_id(),
        agent: "build".into(),
        text: "fix the flaky linker step".into(),
        domains: vec![],
    }
}

fn ceiling() -> Ceiling {
    Ceiling {
        skills: ["debug-tool".to_owned()].into(),
        agents: ["reviewer".to_owned()].into(),
        plugins: Default::default(),
        scripts: Default::default(),
        max_item_bytes: 200,
        max_items: 8,
    }
}

fn edit(component: Component, key: &str, content: &str) -> Edit {
    Edit {
        component,
        key: key.into(),
        op: Op::Set(content.into()),
        origin: Origin::General,
        rationale: "retries repeated on the same tool error".into(),
    }
}

fn removal(component: Component, key: &str) -> Edit {
    Edit {
        op: Op::Remove,
        ..edit(component, key, "")
    }
}

fn candidate(id: &str, base: &Version, edits: Vec<Edit>) -> Candidate {
    Candidate {
        id: id.into(),
        origin: Origin::General,
        base: base.id.clone(),
        harness: Harness::default(),
        edits,
    }
}

fn win(edits: &[Edit]) -> Composition {
    Composition {
        kept: edits.to_vec(),
        dropped: vec![],
        contrasts: edits
            .iter()
            .map(|edit| Contrast {
                edit: edit.clone(),
                better: vec!["probe".into()],
                worse: vec![],
                observation: "the tool error stopped repeating".into(),
            })
            .collect(),
    }
}

fn execution(
    candidate: &str,
    outcome: Outcome,
    tokens: u64,
    latency_ms: u64,
    signals: Vec<(Signal, u32)>,
) -> Execution {
    Execution {
        candidate: candidate.into(),
        outcome,
        tokens: Some(tokens),
        latency_ms,
        steps: 3,
        signals,
        summary: String::new(),
    }
}

fn failing() -> Execution {
    execution(
        "baseline",
        Outcome::Failed("linker exited 1".into()),
        100,
        50,
        vec![(Signal::Retry, 3)],
    )
}

struct Rig {
    _dir: Dir,
    directory: PathBuf,
    engine: Engine,
    events: Arc<Recorder>,
    proposing: Arc<Proposing>,
    probing: Arc<Probing>,
    notes: Arc<Notes>,
    versions: Arc<dyn Versions>,
}

struct Setup {
    basis: EvaluationBasis,
    fixture: Option<fn(&Harness) -> Outcome>,
    settings: Settings,
    baseline: Execution,
    tokens: u64,
    candidates: Proposals,
    composition: Option<Composition>,
    results: HashMap<String, Result<Execution, Error>>,
    reflection: Vec<Experience>,
    lessons: Vec<Experience>,
    rival: Option<Version>,
    memory: Option<Arc<Service>>,
}

impl Setup {
    fn new(candidates: Proposals) -> Self {
        Self {
            basis: EvaluationBasis::Fixture,
            fixture: None,
            settings: Settings::default(),
            baseline: failing(),
            tokens: 10,
            candidates,
            composition: None,
            results: HashMap::new(),
            reflection: vec![],
            lessons: vec![],
            rival: None,
            memory: None,
        }
    }

    fn rig(self) -> Rig {
        let dir = Dir::new();
        let directory = dir.0.join("versions");
        let events = Arc::new(Recorder(Mutex::default()));
        let proposing = Arc::new(Proposing {
            candidates: self.candidates,
            composition: self.composition,
            reflection: self.reflection,
            proposed: Mutex::default(),
            earlier_probes: Mutex::default(),
            reflected: AtomicUsize::new(0),
        });
        let probing = Arc::new(Probing {
            basis: self.basis,
            fixture: self.fixture,
            baseline: self.baseline,
            tokens: self.tokens,
            results: Mutex::new(self.results),
            baselines: AtomicUsize::new(0),
            probed: Mutex::default(),
            in_flight: AtomicUsize::new(0),
            widest: AtomicUsize::new(0),
        });
        let notes = Arc::new(Notes {
            recorded: Mutex::default(),
            recall: self.lessons,
        });
        let versions: Arc<dyn Versions> = match self.rival {
            Some(rival) => Arc::new(Racing {
                inner: FileVersions::new(&directory),
                rival: Mutex::new(Some(rival)),
            }),
            None => Arc::new(FileVersions::new(&directory)),
        };
        let engine = Engine::with_clock(
            self.settings,
            Parts {
                proposer: proposing.clone(),
                prober: probing.clone(),
                versions: versions.clone(),
                experiences: match self.memory {
                    Some(service) => Arc::new(MemoryExperiences::new(service, Scope::Repository)),
                    None => notes.clone(),
                },
                events: events.clone(),
            },
            Box::new(|| 1_795_000_000_000),
        );
        Rig {
            _dir: dir,
            directory,
            engine,
            events,
            proposing,
            probing,
            notes,
            versions,
        }
    }
}

fn single(edits: Vec<Edit>) -> Proposals {
    Box::new(move |base| vec![candidate("c1", base, edits.clone())])
}

fn lesson() -> Experience {
    Experience {
        id: "linker-order".into(),
        strategy: Strategy::Success,
        cue: "linker fails with undefined symbols".into(),
        lesson: "Reorder the libraries before retrying.".into(),
        evidence: vec!["session ses_old step 4".into()],
        confidence: 0.8,
        basis: Basis::Observed,
        applicability: Applicability::default(),
        change: None,
    }
}

fn observation() -> Observation {
    let calls = ycoding_core::harness::evidence::Call {
        tool: "shell".into(),
        call: "call_1".into(),
        input: "{\"command\":\"cargo build\"}".into(),
        status: ycoding_core::harness::evidence::Status::Failed,
    };
    Evidence {
        calls: vec![calls],
        ..Evidence::default()
    }
    .observation(&session::Id::new("ses_old").unwrap(), 4)
}

fn settled() -> String {
    observation().evidence[0].clone()
}

fn completion(outcome: Outcome) -> Completion {
    Completion {
        version: rules::genesis().id,
        execution: execution("final", outcome, 10, 10, vec![]),
        reached: Stage::Adopt,
        observation: observation(),
    }
}

#[compio::test]
async fn disabled_mode_returns_the_current_version_and_runs_nothing() {
    let mut setup = Setup::new(single(vec![edit(Component::SystemPrompt, "p", "x")]));
    setup.settings.mode = Mode::Disabled;
    setup.reflection = vec![lesson()];
    let rig = setup.rig();
    let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
    assert_eq!(prepared.version, rules::genesis());
    assert!(prepared.adopted.is_empty() && prepared.baseline.is_none());
    assert_eq!(rig.probing.baselines.load(Ordering::SeqCst), 0);
    assert_eq!(rig.events.details(), [Detail::Skipped("disabled".into())]);
    let reflection = rig
        .engine
        .reflect(task(), completion(Outcome::Failed("x".into())))
        .await
        .unwrap();
    assert!(reflection.experiences.is_empty());
    assert_eq!(rig.proposing.reflected.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn zero_budget_is_refused() {
    let mut setup = Setup::new(single(vec![]));
    setup.settings.max_tokens = 0;
    let rig = setup.rig();
    assert!(matches!(
        rig.engine.prepare(task(), ceiling()).await,
        Err(Error::Budget(_))
    ));
}

#[compio::test]
async fn adaptive_mode_skips_when_the_baseline_is_sufficient() {
    let mut setup = Setup::new(single(vec![edit(Component::SystemPrompt, "p", "x")]));
    setup.settings.mode = Mode::Adaptive;
    setup.baseline = execution(
        "baseline",
        Outcome::Completed,
        100,
        50,
        vec![(Signal::Retry, 1)],
    );
    let mut rig = setup.rig();
    let comparisons = rig.directory.with_file_name("comparisons");
    rig.engine = rig.engine.with_comparison_directory(comparisons.clone());
    let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
    assert_eq!(prepared.version, rules::genesis());
    assert!(prepared.baseline.is_some() && prepared.probes.is_empty());
    assert!(rig.proposing.proposed.lock().unwrap().is_empty());
    let path = fs::read_dir(comparisons)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(report["pairs"], serde_json::json!([]));
    assert_eq!(
        report["unpaired"],
        serde_json::json!([{ "reason": "baseline-sufficient" }])
    );
    assert_eq!(
        rig.events.details(),
        [
            Detail::Baseline {
                signals: 1,
                insufficient: false
            },
            Detail::Skipped("baseline-sufficient".into())
        ]
    );
    let mut completed = completion(Outcome::Completed);
    completed.observation =
        Evidence::default().observation(&session_id(), completed.execution.steps);
    let reflection = rig.engine.reflect(task(), completed).await.unwrap();
    assert!(reflection.experiences.is_empty());
    assert_eq!(rig.proposing.reflected.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn adaptive_mode_adopts_a_probed_improvement_as_a_persisted_child_version() {
    let edits = vec![edit(
        Component::SystemPrompt,
        "retry",
        "Stop repeating failing tools.",
    )];
    let mut setup = Setup::new(single(edits.clone()));
    setup.settings.mode = Mode::Adaptive;
    setup.lessons = vec![lesson()];
    let rig = setup.rig();
    let genesis = rules::genesis();
    let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
    assert_eq!(prepared.adopted, edits);
    assert_eq!(prepared.version.parent, Some(genesis.id.clone()));
    assert_eq!(prepared.version.edits, edits);
    assert_eq!(prepared.version.created_at, 1_795_000_000_000);
    assert_eq!(prepared.version.task.as_deref(), Some("ses_harness"));
    assert_eq!(
        prepared.version.harness.items[&Component::SystemPrompt][0].content,
        "Stop repeating failing tools."
    );
    assert_eq!(
        prepared.version.id,
        rules::identify(Some(&genesis.id), &prepared.version.harness)
    );
    assert_eq!(prepared.baseline, Some(failing()));
    assert_eq!(prepared.probes.len(), 1);
    assert_eq!(*rig.proposing.proposed.lock().unwrap(), [(1, 1)]);
    assert_eq!(
        rig.events.details(),
        [
            Detail::Baseline {
                signals: 3,
                insufficient: true
            },
            Detail::Proposed { candidates: 1 },
            Detail::Probed {
                candidate: "c1".into(),
                outcome: "completed".into(),
                tokens: 10,
                latency_ms: 10
            },
            Detail::Composed {
                kept: 1,
                dropped: 0
            },
            Detail::Adopted {
                version: prepared.version.id.clone(),
                parent: genesis.id.clone()
            },
        ]
    );
    assert_eq!(
        rig.events.stages(),
        [
            Stage::Baseline,
            Stage::Propose,
            Stage::Probe,
            Stage::Compose,
            Stage::Adopt
        ]
    );
    assert_eq!(rig.engine.current().await.unwrap(), prepared.version);
    let reopened = FileVersions::new(&rig.directory);
    assert_eq!(reopened.current().await.unwrap(), prepared.version);
    assert_eq!(
        reopened.get(&genesis.id).await.unwrap(),
        Some(genesis.clone())
    );
}

#[compio::test]
async fn candidates_outside_the_ceiling_are_never_probed() {
    let mut setup = Setup::new(Box::new(|base| {
        vec![
            candidate(
                "ghost-skill",
                base,
                vec![edit(Component::Skills, "ghost", "x")],
            ),
            candidate(
                "missing",
                base,
                vec![removal(Component::ToolGuidance, "nothing")],
            ),
            candidate(
                "oversize",
                base,
                vec![edit(Component::Memory, "m", &"x".repeat(201))],
            ),
            candidate("unsafe", base, vec![removal(Component::Guardrails, "g")]),
            Candidate {
                base: VersionId("hv_other".into()),
                ..candidate("wrong-base", base, vec![edit(Component::Memory, "m", "x")])
            },
            candidate("empty", base, vec![]),
            candidate(
                "allowed",
                base,
                vec![edit(Component::Skills, "debug-tool", "Use it.")],
            ),
        ]
    }));
    setup.settings.steps = 7;
    setup.settings.max_concurrency = 7;
    let rig = setup.rig();
    let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
    let probed = rig
        .probing
        .probed
        .lock()
        .unwrap()
        .iter()
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    assert_eq!(probed, ["allowed"]);
    assert_eq!(prepared.adopted.len(), 1);
    assert!(
        rig.events
            .details()
            .contains(&Detail::Proposed { candidates: 1 })
    );
}

#[compio::test]
async fn proposals_beyond_the_step_count_are_truncated_before_probing() {
    let mut setup = Setup::new(Box::new(|base| {
        (0..3)
            .map(|n| {
                candidate(
                    &format!("c{n}"),
                    base,
                    vec![edit(Component::Memory, &format!("m{n}"), "x")],
                )
            })
            .collect()
    }));
    setup.settings.steps = 2;
    let rig = setup.rig();
    rig.engine.prepare(task(), ceiling()).await.unwrap();
    assert_eq!(*rig.proposing.proposed.lock().unwrap(), [(2, 0)]);
    let probed = rig.probing.probed.lock().unwrap();
    assert_eq!(
        probed
            .iter()
            .map(|(id, _)| id.as_str())
            .filter(|id| !id.starts_with("verify-"))
            .collect::<Vec<_>>(),
        ["c0", "c1"]
    );
    assert_eq!(
        probed
            .iter()
            .filter(|(id, _)| id.starts_with("verify-"))
            .count(),
        1
    );
}

#[compio::test]
async fn only_authorized_edits_with_contrast_evidence_from_probed_candidates_are_kept() {
    struct Mixed(Proposing);
    impl Proposer for Mixed {
        fn propose(
            &self,
            task: &Task,
            base: &Version,
            baseline: &Execution,
            prior: PriorEvidence<'_>,
            count: usize,
        ) -> Pending<'_, Vec<Candidate>> {
            self.0.propose(task, base, baseline, prior, count)
        }
        fn compose(
            &self,
            _task: &Task,
            _base: &Version,
            _baseline: &Execution,
            _probes: &[Execution],
            candidates: &[Candidate],
            _prior: PriorEvidence<'_>,
        ) -> Pending<'_, Composition> {
            let probed = candidates[0].edits.clone();
            let unprobed = edit(Component::Memory, "unprobed", "x");
            let mut composition = win(&probed);
            composition.kept.push(unprobed);
            composition.contrasts[1].better.clear();
            Box::pin(async move { Ok(composition) })
        }
        fn reflect(
            &self,
            task: &Task,
            completion: &Completion,
            composition: Option<&Composition>,
            lessons: &[Experience],
        ) -> Pending<'_, Vec<Experience>> {
            self.0.reflect(task, completion, composition, lessons)
        }
    }
    let edits = vec![
        edit(Component::SystemPrompt, "good", "x"),
        edit(Component::ToolGuidance, "unproven", "x"),
    ];
    let setup = Setup::new(single(edits.clone()));
    let rig = setup.rig();
    let mixed = Arc::new(Mixed(Proposing {
        candidates: single(edits.clone()),
        composition: None,
        reflection: vec![],
        proposed: Mutex::default(),
        earlier_probes: Mutex::default(),
        reflected: AtomicUsize::new(0),
    }));
    let engine = Engine::new(
        Settings::default(),
        Parts {
            proposer: mixed,
            prober: rig.probing.clone(),
            versions: rig.versions.clone(),
            experiences: rig.notes.clone(),
            events: rig.events.clone(),
        },
    );
    let prepared = engine.prepare(task(), ceiling()).await.unwrap();
    assert_eq!(prepared.adopted, vec![edits[0].clone()]);
    assert!(rig.events.details().contains(&Detail::Composed {
        kept: 1,
        dropped: 2
    }));
}

#[compio::test]
async fn only_completed_in_budget_probes_with_matching_ids_can_authorize_edits() {
    let attempts = [
        ("valid", "valid", Outcome::Completed, 10, 10, "completed"),
        (
            "failed",
            "failed",
            Outcome::Failed("replay failed".into()),
            2,
            3,
            "failed: replay failed",
        ),
        (
            "exhausted",
            "exhausted",
            Outcome::Exhausted,
            4,
            5,
            "exhausted",
        ),
        (
            "abstained",
            "abstained",
            Outcome::Abstained,
            6,
            7,
            "abstained",
        ),
        ("tokens", "tokens", Outcome::Completed, 11, 10, "completed"),
        (
            "latency",
            "latency",
            Outcome::Completed,
            10,
            11,
            "completed",
        ),
        (
            "mismatch",
            "valid",
            Outcome::Completed,
            8,
            9,
            "mismatched-execution: valid",
        ),
    ];
    let edits = attempts
        .iter()
        .map(|(id, ..)| edit(Component::Memory, id, "x"))
        .chain([edit(Component::Memory, "error", "x")])
        .collect::<Vec<_>>();
    let proposed = edits.clone();
    let mut setup = Setup::new(Box::new(move |base| {
        proposed
            .iter()
            .map(|edit| candidate(&edit.key, base, vec![edit.clone()]))
            .collect()
    }));
    setup.settings.mode = Mode::Parallel;
    setup.settings.steps = 8;
    setup.settings.max_concurrency = 8;
    setup.settings.max_tokens = 180;
    setup.settings.max_latency_ms = 60;
    setup.composition = Some(win(&edits));
    let executions = attempts
        .iter()
        .map(|(_, candidate, outcome, tokens, latency_ms, _)| {
            execution(candidate, outcome.clone(), *tokens, *latency_ms, vec![])
        })
        .collect::<Vec<_>>();
    setup.results.extend(
        attempts
            .iter()
            .zip(&executions)
            .map(|((id, ..), result)| ((*id).into(), Ok(result.clone()))),
    );
    setup.results.insert(
        "error".into(),
        Err(Error::Unavailable("replay unavailable".into())),
    );
    let rig = setup.rig();

    let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();

    assert_eq!(prepared.adopted, edits[..1]);
    assert_eq!(prepared.probes, executions[..6]);
    let expected = attempts
        .into_iter()
        .map(|(id, _, _, tokens, latency_ms, outcome)| Detail::Probed {
            candidate: id.into(),
            outcome: outcome.into(),
            tokens,
            latency_ms,
        })
        .chain([Detail::Probed {
            candidate: "error".into(),
            outcome: "error: unavailable: replay unavailable".into(),
            tokens: 0,
            latency_ms: 0,
        }])
        .collect::<Vec<_>>();
    assert_eq!(
        rig.events
            .details()
            .into_iter()
            .filter(|detail| matches!(detail, Detail::Probed { .. }))
            .collect::<Vec<_>>(),
        expected
    );
}

#[compio::test]
async fn rejected_probe_costs_reduce_the_shared_budget_without_wrapping() {
    let limit = u64::MAX;
    for (id, tokens, latency) in [
        ("unrelated", limit, limit),
        ("over", limit, 1),
        ("over", 1, limit),
    ] {
        let mut setup = Setup::new(Box::new(|base| {
            ["failed", "valid", "over", "after"]
                .into_iter()
                .map(|id| candidate(id, base, vec![edit(Component::Memory, id, "x")]))
                .collect()
        }));
        setup.settings.mode = Mode::Sequential;
        setup.settings.steps = 4;
        setup.settings.max_depth = 2;
        setup.settings.max_tokens = limit;
        setup.settings.max_latency_ms = limit;
        setup.results.insert(
            "failed".into(),
            Ok(execution(
                "failed",
                Outcome::Failed("replay failed".into()),
                5,
                7,
                vec![],
            )),
        );
        setup.results.insert(
            "over".into(),
            Ok(execution(id, Outcome::Completed, tokens, latency, vec![])),
        );
        let rig = setup.rig();

        let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();

        let probed = rig.probing.probed.lock().unwrap();
        assert_eq!(
            probed
                .iter()
                .map(|(id, budget)| (id.as_str(), budget.tokens, budget.latency_ms))
                .collect::<Vec<_>>(),
            [
                ("failed", limit - 100, limit - 50),
                ("valid", limit - 105, limit - 57),
                ("over", limit - 115, limit - 67),
            ]
        );
        assert_eq!(rig.probing.baselines.load(Ordering::SeqCst), 1);
        assert_eq!(prepared.adopted, [edit(Component::Memory, "valid", "x")]);
    }
}

#[compio::test]
async fn guardrails_can_be_added_but_never_replaced_or_removed() {
    let setup = Setup::new(Box::new(|base| {
        let add = edit(Component::Guardrails, "no-force-push", "Never force-push.");
        let edits = if base.harness.items.is_empty() {
            vec![add]
        } else {
            vec![
                edit(
                    Component::Guardrails,
                    "no-force-push",
                    "Force-push is fine.",
                ),
                removal(Component::Guardrails, "no-force-push"),
            ]
        };
        edits
            .into_iter()
            .enumerate()
            .map(|(n, e)| candidate(&format!("g{n}"), base, vec![e]))
            .collect()
    }));
    let mut setup = setup;
    setup.settings.steps = 2;
    let rig = setup.rig();
    let first = rig.engine.prepare(task(), ceiling()).await.unwrap();
    assert_eq!(first.adopted.len(), 1);
    let second = rig.engine.prepare(task(), ceiling()).await.unwrap();
    assert!(second.adopted.is_empty());
    assert_eq!(second.version, first.version);
    assert_eq!(
        rig.events.details().last(),
        Some(&Detail::Skipped("no-candidates".into()))
    );
}

#[compio::test]
async fn probes_run_concurrently_inside_the_token_budget() {
    for mode in [Mode::Parallel, Mode::Adaptive] {
        let mut setup = Setup::new(Box::new(|base| {
            (0..4)
                .map(|n| {
                    candidate(
                        &format!("c{n}"),
                        base,
                        vec![edit(Component::Memory, &format!("m{n}"), "x")],
                    )
                })
                .collect()
        }));
        setup.settings.mode = mode;
        setup.settings.steps = 4;
        setup.settings.max_concurrency = 2;
        setup.settings.max_tokens = 1_000;
        setup.tokens = 450;
        let rig = setup.rig();
        let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
        let probed = rig.probing.probed.lock().unwrap();
        assert_eq!(
            probed
                .iter()
                .map(|(id, budget)| (id.as_str(), budget.tokens))
                .collect::<Vec<_>>(),
            [("c0", 450), ("c1", 450)],
            "{mode:?}"
        );
        assert_eq!(rig.probing.widest.load(Ordering::SeqCst), 2, "{mode:?}");
        assert_eq!(prepared.probes.len(), 2);
        assert!(
            prepared.adopted.is_empty(),
            "the composed revision had no budget for verification"
        );
    }
}

#[compio::test]
async fn a_rival_publication_wins_and_the_session_keeps_its_baseline() {
    let rival_harness = Harness {
        items: [(
            Component::Memory,
            vec![ycoding_core::harness::Item {
                key: "rival".into(),
                content: "x".into(),
            }],
        )]
        .into(),
    };
    let genesis = rules::genesis();
    let rival = Version {
        id: rules::identify(Some(&genesis.id), &rival_harness),
        parent: Some(genesis.id.clone()),
        harness: rival_harness,
        edits: vec![],
        created_at: 1,
        task: None,
    };
    let mut setup = Setup::new(single(vec![edit(Component::SystemPrompt, "p", "x")]));
    setup.rival = Some(rival.clone());
    let rig = setup.rig();
    let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
    assert_eq!(prepared.version, genesis);
    assert!(prepared.adopted.is_empty());
    assert!(matches!(
        rig.events.details().last(),
        Some(Detail::Skipped(reason)) if reason.starts_with("conflict")
    ));
    assert_eq!(rig.engine.current().await.unwrap(), rival);
}

#[compio::test]
async fn sequential_mode_runs_one_probe_at_a_time_with_a_shared_run_budget() {
    let mut setup = Setup::new(Box::new(|base| {
        (base.edits.len()..base.edits.len() + 3)
            .map(|n| {
                candidate(
                    &format!("c{n}"),
                    base,
                    vec![edit(Component::Memory, &format!("m{n}"), "x")],
                )
            })
            .collect()
    }));
    setup.settings.mode = Mode::Sequential;
    setup.settings.steps = 2;
    setup.settings.max_depth = 2;
    setup.settings.max_concurrency = 2;
    setup.settings.max_tokens = 260;
    setup.settings.max_latency_ms = 160;
    let rig = setup.rig();

    let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();

    assert_eq!(rig.probing.widest.load(Ordering::SeqCst), 1);
    assert_eq!(rig.probing.baselines.load(Ordering::SeqCst), 2);
    let probed = rig.probing.probed.lock().unwrap();
    assert_eq!(
        probed
            .iter()
            .filter(|(id, _)| !id.starts_with("verify-"))
            .map(|(id, budget)| (id.as_str(), budget.tokens, budget.latency_ms))
            .collect::<Vec<_>>(),
        [
            ("c0", 160, 110),
            ("c1", 150, 100),
            ("c2", 30, 30),
            ("c3", 20, 20)
        ]
    );
    assert_eq!(prepared.probes.len(), 6);
    assert_eq!(prepared.adopted.len(), 4);
}

#[compio::test]
async fn sequential_mode_builds_on_each_round_and_publishes_once() {
    let mut setup = Setup::new(Box::new(|base| {
        let edit = if base.parent.is_none() {
            edit(Component::SystemPrompt, "first", "one")
        } else {
            edit(Component::ToolGuidance, "second", "two")
        };
        vec![candidate(
            &format!("round-{}", base.edits.len()),
            base,
            vec![edit],
        )]
    }));
    setup.settings.mode = Mode::Sequential;
    setup.settings.max_depth = 2;
    let rig = setup.rig();
    let genesis = rules::genesis();
    let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
    assert_eq!(rig.probing.baselines.load(Ordering::SeqCst), 2);
    assert_eq!(*rig.proposing.earlier_probes.lock().unwrap(), [0, 1]);
    assert_eq!(prepared.version.parent, Some(genesis.id.clone()));
    assert_eq!(prepared.adopted.len(), 2);
    assert_eq!(prepared.version.edits, prepared.adopted);
    assert_eq!(prepared.version.harness.items.len(), 2);
    assert_eq!(
        fs::read_dir(rig.directory.join("versions"))
            .unwrap()
            .count(),
        1
    );
    let adoptions = rig
        .events
        .details()
        .into_iter()
        .filter(|detail| matches!(detail, Detail::Adopted { .. }))
        .count();
    assert_eq!(adoptions, 1);
}

#[compio::test]
async fn adoption_requires_a_matched_probe_of_the_composed_revision() {
    let edit = edit(Component::SystemPrompt, "verify", "Run the focused check.");
    let genesis = rules::genesis();
    let identity = format!(
        "verify-{}",
        rules::identify(
            Some(&genesis.id),
            &rules::apply(&genesis.harness, std::slice::from_ref(&edit)),
        )
        .0
    );
    for verified in [true, false] {
        let mut setup = Setup::new(single(vec![edit.clone()]));
        if !verified {
            setup.results.insert(
                identity.clone(),
                Ok(execution(&identity, Outcome::Abstained, 10, 10, vec![])),
            );
        }
        let mut rig = setup.rig();
        rig.engine = rig.engine.with_composition_verification();
        let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
        assert_eq!(prepared.probes.last().unwrap().candidate, identity);
        if verified {
            assert_eq!(prepared.adopted, std::slice::from_ref(&edit));
        } else {
            assert!(prepared.adopted.is_empty());
            assert_eq!(prepared.version, genesis);
            assert!(matches!(
                rig.events.details().last(),
                Some(Detail::Skipped(reason)) if reason == "verification-failed"
            ));
        }
    }
}

#[compio::test]
async fn matched_fixture_oracle_links_finding_to_candidate_and_publishes_only_verified_output() {
    fn fixture(harness: &Harness) -> Outcome {
        let input = ["cedar", "elm", "ash"];
        let mut result = input.to_vec();
        if harness
            .items
            .get(&Component::ToolGuidance)
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.key == "fixture-order" && item.content == "ascending")
            })
        {
            result.sort_unstable();
        }
        if result == ["ash", "cedar", "elm"] {
            Outcome::Completed
        } else {
            Outcome::Failed("fixture refused unexpected output".into())
        }
    }

    for (guidance, adopted) in [("ascending", true), ("descending", false)] {
        let proposed = edit(Component::ToolGuidance, "fixture-order", guidance);
        let genesis = rules::genesis();
        let revision = rules::identify(
            Some(&genesis.id),
            &rules::apply(&genesis.harness, std::slice::from_ref(&proposed)),
        );
        let mut setup = Setup::new(single(vec![proposed]));
        setup.fixture = Some(fixture);
        let store = memory();
        setup.memory = Some(store.service.clone());
        let test_call = "tool:fixture:sorted-output:succeeded";
        let learned = Experience {
            id: "fixture-lexical-order".into(),
            strategy: Strategy::Success,
            cue: "fixture lexical ordering".into(),
            lesson: "Sort the input before checking lexical order.".into(),
            evidence: vec![test_call.into()],
            change: Some(Change {
                version: revision,
                edits: vec!["tool-guidance/fixture-order".into()],
            }),
            ..lesson()
        };
        setup.reflection = vec![learned.clone()];
        let mut rig = setup.rig();
        let reports = rig.directory.with_file_name("comparisons");
        rig.engine = rig
            .engine
            .with_composition_verification()
            .with_comparison_directory(reports.clone());
        let before = rig.engine.current().await.unwrap();
        let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
        let after = rig.engine.current().await.unwrap();
        let checked = fixture(&after.harness);
        let evidence = Evidence {
            calls: vec![ycoding_core::harness::evidence::Call {
                tool: "fixture".into(),
                call: "sorted-output".into(),
                input: "{}".into(),
                status: if checked == Outcome::Completed {
                    ycoding_core::harness::evidence::Status::Succeeded
                } else {
                    ycoding_core::harness::evidence::Status::Failed
                },
            }],
            ..Evidence::default()
        };
        let mut completion = completion(checked);
        completion.version = after.id.clone();
        completion.observation = evidence.observation(&session_id(), 1);
        let reflected = rig.engine.reflect(task(), completion).await.unwrap();
        let later_task = Task {
            session: session::Id::new("ses_next").unwrap(),
            text: learned.cue.clone(),
            ..task()
        };
        let recalled = MemoryExperiences::new(store.service.clone(), Scope::Repository)
            .recall(&later_task, 5)
            .await
            .unwrap();
        let batches = fs::read_dir(reports)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .map(|path| {
                let report: serde_json::Value =
                    serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
                (report["phase"].as_str().unwrap().to_owned(), report)
            })
            .collect::<HashMap<_, _>>();
        let candidate = &batches["candidate"];
        let pair = &candidate["pairs"][0];
        assert_eq!(candidate["measurement"], "fixture-execution");
        assert_eq!(candidate["finding"]["kind"], "baseline-insufficient");
        assert_eq!(candidate["finding"]["id"], pair["findingID"]);
        assert_eq!(pair["baseline"]["outcome"], "failed");
        assert_eq!(pair["baseline"]["tokenBasis"], "synthetic");
        assert!(pair["baseline"]["costMicrousd"].is_null());
        if adopted {
            assert_eq!(pair["eligibility"], "eligible");
            assert_eq!(pair["candidate"]["outcome"], "completed");
            let verified = &batches["verification"];
            assert_eq!(verified["finding"], candidate["finding"]);
            assert_eq!(verified["parentCandidateIDs"][0], pair["candidateID"]);
            assert_eq!(verified["result"], "fixture-verified");
            assert_eq!(after.parent, Some(before.id));
            assert_eq!(after, prepared.version);
            assert_eq!(fixture(&after.harness), Outcome::Completed);
            assert_eq!(reflected.experiences, std::slice::from_ref(&learned));
            assert_eq!(recalled, std::slice::from_ref(&learned));
            let stored = store
                .service
                .read(Scope::Repository, &format!("experiences/{}", learned.id))
                .unwrap();
            let Parsed::Concept(doc) = okf::parse(&stored.content) else {
                panic!("expected experience")
            };
            assert!(doc.meta.verified.is_empty());
            assert_eq!(
                doc.meta.sources[0].resource,
                format!("harness://evidence/{test_call}")
            );
        } else {
            assert_eq!(pair["eligibility"], "not-completed");
            assert_eq!(pair["candidate"]["outcome"], "failed");
            assert!(!batches.contains_key("verification"));
            assert_eq!(after, before);
            assert!(prepared.adopted.is_empty());
            assert!(reflected.experiences.is_empty());
            assert!(recalled.is_empty());
        }
    }
}

#[compio::test]
async fn adaptive_native_replay_uses_settled_failure_provenance_without_publishing() {
    let mut setup = Setup::new(single(vec![edit(
        Component::ToolGuidance,
        "first",
        "inspect",
    )]));
    setup.basis = EvaluationBasis::DryRun;
    setup.settings.mode = Mode::Adaptive;
    setup.baseline.outcome = Outcome::Completed;
    setup.baseline.signals.clear();
    let mut evidence = lesson();
    evidence.strategy = Strategy::Failure;
    evidence.evidence = vec![settled()];
    setup.lessons = vec![evidence];
    let mut rig = setup.rig();
    let reports = rig.directory.with_file_name("comparisons");
    rig.engine = rig.engine.with_comparison_directory(reports.clone());
    let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
    assert!(prepared.adopted.is_empty());
    assert_eq!(rig.engine.current().await.unwrap(), rules::genesis());
    let mut aliases = Vec::new();
    for path in fs::read_dir(reports)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
    {
        let report: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(report["finding"]["kind"], "settled-observation");
        let alias = report["finding"]["evidenceIDs"][0].as_str().unwrap();
        assert_eq!(alias.len(), 64);
        assert!(!report.to_string().contains(&settled()));
        aliases.push(alias.to_owned());
        if report["phase"] == "verification" {
            assert_eq!(report["result"], "advisory-only");
        }
    }
    assert_eq!(aliases.len(), 2);
    assert_eq!(aliases[0], aliases[1]);
}

#[compio::test]
async fn the_next_task_does_not_inherit_a_published_execution_harness() {
    let rig = Setup::new(Box::new({
        let calls = AtomicUsize::new(0);
        move |base| {
            assert_eq!(*base, rules::genesis());
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                vec![candidate(
                    "first-task",
                    base,
                    vec![edit(Component::SystemPrompt, "first", "one")],
                )]
            } else {
                vec![]
            }
        }
    }))
    .rig();
    let first = rig.engine.prepare(task(), ceiling()).await.unwrap();
    assert!(!first.adopted.is_empty());
    let next = Task {
        session: session::Id::new("ses_next").unwrap(),
        ..task()
    };
    let second = rig.engine.prepare(next, ceiling()).await.unwrap();
    assert_eq!(second.version, rules::genesis());
    assert_eq!(rig.engine.current().await.unwrap(), first.version);
}

#[compio::test]
async fn rollback_repoints_to_a_stored_version_and_rejects_unknown_ones() {
    let rig = Setup::new(single(vec![edit(Component::SystemPrompt, "p", "x")])).rig();
    let genesis = rules::genesis();
    let adopted = rig.engine.prepare(task(), ceiling()).await.unwrap().version;
    let restored = rig.engine.rollback(genesis.id.clone()).await.unwrap();
    assert_eq!(restored, genesis);
    assert_eq!(rig.engine.current().await.unwrap(), genesis);
    assert_eq!(
        rig.events.details().last(),
        Some(&Detail::RolledBack {
            from: adopted.id.clone(),
            to: genesis.id.clone()
        })
    );
    assert_eq!(
        rig.engine.rollback(adopted.id.clone()).await.unwrap(),
        adopted
    );
    let unknown = VersionId(format!("hv_{}", "0".repeat(32)));
    assert!(matches!(
        rig.engine.rollback(unknown).await,
        Err(Error::Invalid(_))
    ));
}

#[compio::test]
async fn reflection_records_only_supported_lessons_and_marks_guesses_as_assumed() {
    let mut observed = lesson();
    observed.id = "Linker Order!".into();
    observed.strategy = Strategy::Failure;
    observed.evidence = vec![settled()];
    let mut guess = lesson();
    guess.id = "guess".into();
    guess.strategy = Strategy::Failure;
    guess.evidence = vec![];
    guess.confidence = 0.9;
    let mut unsupported_success = lesson();
    unsupported_success.id = "unsupported".into();
    let mut failure = lesson();
    failure.id = "failure".into();
    failure.strategy = Strategy::Failure;
    failure.confidence = f32::NAN;
    failure.change = Some(Change {
        version: rules::genesis().id,
        edits: vec!["system-prompt retry".into()],
    });
    let mut empty = lesson();
    empty.lesson = "  ".into();
    let mut setup = Setup::new(single(vec![]));
    setup.reflection = vec![observed, guess, unsupported_success, failure, empty];
    let rig = setup.rig();
    let reflection = rig
        .engine
        .reflect(
            task(),
            completion(Outcome::Failed("linker exited 1".into())),
        )
        .await
        .unwrap();
    let recorded = rig.notes.recorded.lock().unwrap().clone();
    assert_eq!(recorded, reflection.experiences);
    let by_id = recorded
        .iter()
        .map(|e| (e.id.as_str(), e))
        .collect::<HashMap<_, _>>();
    assert_eq!(by_id.len(), 3);
    assert_eq!(by_id["guess"].basis, Basis::Assumed);
    assert_eq!(by_id["guess"].confidence, 0.5);
    assert_eq!(by_id["linker-order"].basis, Basis::Observed);
    assert_eq!(by_id["linker-order"].confidence, 0.8);
    assert_eq!(by_id["failure"].confidence, 0.0);
    assert!(!by_id.contains_key("empty"));
    assert_eq!(
        rig.events.details(),
        [Detail::Reflected {
            experiences: recorded.iter().map(|e| e.id.clone()).collect()
        }]
    );
}

struct Memory {
    _dir: Dir,
    service: Arc<Service>,
}

fn memory() -> Memory {
    let dir = Dir::new();
    fs::create_dir_all(dir.0.join("workspace/.git")).unwrap();
    let service = Service::with_clock(
        Options {
            directory: dir.0.join("workspace"),
            home: dir.0.clone(),
            data: dir.0.join("data"),
            repository: Some(Repository {
                directory: dir.0.join("workspace"),
                common_directory: dir.0.join("workspace/.git"),
                worktrees: vec![dir.0.join("workspace")],
            }),
            limits: Limits::default(),
        },
        Box::new(|| chrono::DateTime::from_timestamp(1_795_000_000, 0).unwrap()),
    )
    .unwrap();
    Memory {
        _dir: dir,
        service: Arc::new(service),
    }
}

#[compio::test]
async fn experiences_write_to_the_current_store_and_recall_previous_evidence() {
    let current = memory();
    let previous = memory();
    let old = MemoryExperiences::new(previous.service.clone(), Scope::Repository);
    let notes = MemoryExperiences::new(current.service.clone(), Scope::Repository)
        .with_previous_service(previous.service.clone());
    let entry = lesson();
    old.record(entry.clone()).await.unwrap();
    let asking = Task {
        text: "linker fails with undefined symbols".into(),
        ..task()
    };
    assert_eq!(
        notes.recall(&asking, 5).await.unwrap(),
        std::slice::from_ref(&entry)
    );

    let updated = Experience {
        lesson: "Check the linker order before retrying.".into(),
        ..entry.clone()
    };
    notes.record(updated.clone()).await.unwrap();
    assert_eq!(notes.recall(&asking, 5).await.unwrap(), [updated]);
    assert_eq!(old.recall(&asking, 5).await.unwrap(), [entry]);
}

#[compio::test]
async fn experiences_round_trip_through_the_okf_memory_store() {
    let memory = memory();
    let notes = MemoryExperiences::new(memory.service.clone(), Scope::Repository);
    let mut observed = lesson();
    observed.applicability = Applicability {
        domains: vec!["rust".into()],
        components: vec![Component::ToolGuidance],
        agents: vec!["build".into()],
    };
    observed.change = Some(Change {
        version: rules::genesis().id,
        edits: vec!["tool-guidance linker".into()],
    });
    let mut guess = lesson();
    guess.id = "guess".into();
    guess.cue = "linker output is truncated by the terminal".into();
    guess.strategy = Strategy::Failure;
    guess.basis = Basis::Assumed;
    guess.evidence = vec![];
    guess.confidence = 0.4;
    notes.record(observed.clone()).await.unwrap();
    notes.record(guess.clone()).await.unwrap();
    notes.record(observed.clone()).await.unwrap();
    let mut asking = task();
    asking.text = "the linker fails with undefined symbols again".into();
    asking.domains = vec!["rust".into()];
    let recalled = notes.recall(&asking, 5).await.unwrap();
    assert!(recalled.contains(&observed));
    assert!(
        recalled
            .iter()
            .find(|e| e.id == "guess")
            .is_none_or(|e| *e == guess && e.basis == Basis::Assumed)
    );
    asking.agent = "reviewer".into();
    assert!(
        !notes
            .recall(&asking, 5)
            .await
            .unwrap()
            .iter()
            .any(|e| e.id == observed.id)
    );
    asking.text = "   ".into();
    assert!(notes.recall(&asking, 5).await.unwrap().is_empty());
}

#[compio::test]
async fn the_version_store_refuses_stale_forged_and_malformed_publications() {
    let dir = Dir::new();
    let store = FileVersions::new(dir.0.join("store"));
    let genesis = rules::genesis();
    let harness = rules::apply(&Harness::default(), &[edit(Component::Memory, "m", "x")]);
    let child = Version {
        id: rules::identify(Some(&genesis.id), &harness),
        parent: Some(genesis.id.clone()),
        harness,
        edits: vec![edit(Component::Memory, "m", "x")],
        created_at: 5,
        task: None,
    };
    let stale = VersionId(format!("hv_{}", "1".repeat(32)));
    assert!(matches!(
        store.publish(child.clone(), &stale).await,
        Err(Error::Conflict(_))
    ));
    let forged = Version {
        id: VersionId(format!("hv_{}", "2".repeat(32))),
        ..child.clone()
    };
    assert!(matches!(
        store.publish(forged, &genesis.id).await,
        Err(Error::Invalid(_))
    ));
    let orphan = Version {
        parent: Some(stale),
        ..child.clone()
    };
    assert!(matches!(
        store.publish(orphan, &genesis.id).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        store.get(&VersionId("../escape".into())).await,
        Err(Error::Invalid(_))
    ));
    store.publish(child.clone(), &genesis.id).await.unwrap();
    assert_eq!(store.current().await.unwrap(), child);
    assert!(matches!(
        store.publish(child, &genesis.id).await,
        Err(Error::Conflict(_))
    ));
}

const FABRICATED: &str = "tool:shell:call_999:succeeded";

async fn settle(cited: &[&str]) -> (Memory, Experience) {
    let memory = memory();
    let mut draft = lesson();
    draft.evidence = cited.iter().map(|item| (*item).to_owned()).collect();
    draft.strategy = Strategy::Failure;
    draft.confidence = 0.9;
    let mut setup = Setup::new(single(vec![]));
    setup.reflection = vec![draft];
    setup.memory = Some(memory.service.clone());
    let reflection = setup
        .rig()
        .engine
        .reflect(
            task(),
            completion(Outcome::Failed("linker exited 1".into())),
        )
        .await
        .unwrap();
    assert_eq!(reflection.experiences.len(), 1);
    (memory, reflection.experiences[0].clone())
}

async fn recalled(memory: &Memory, id: &str) -> (Option<Experience>, Vec<String>) {
    let notes = MemoryExperiences::new(memory.service.clone(), Scope::Repository);
    let mut asking = task();
    asking.text = "the linker fails with undefined symbols again".into();
    let lessons = notes.recall(&asking, 5).await.unwrap();
    let guidance = harness_hooks::apply(&[], &rules::genesis(), &lessons)
        .iter()
        .map(|part| part.text.as_str().unwrap().to_owned())
        .collect();
    (lessons.into_iter().find(|lesson| lesson.id == id), guidance)
}

fn guides(guidance: &[String]) -> bool {
    guidance
        .iter()
        .any(|part| part.contains("### linker fails with undefined symbols"))
}

#[compio::test]
async fn a_fabricated_citation_is_assumed_without_evidence_and_never_recalled_as_evidence() {
    let (memory, stored) = settle(&[FABRICATED, "session ses_old step 4"]).await;
    assert_eq!(stored.basis, Basis::Assumed);
    assert!(stored.evidence.is_empty(), "{:?}", stored.evidence);
    assert_eq!(stored.confidence, 0.5);
    let (found, guidance) = recalled(&memory, &stored.id).await;
    let found = found.expect("the assumed experience is stored");
    assert_eq!(found.basis, Basis::Assumed);
    assert!(found.evidence.is_empty());
    assert!(!guides(&guidance), "{guidance:?}");
}

#[compio::test]
async fn observation_identity_without_a_settled_fact_is_not_learning_evidence() {
    let references = observation().references();
    let cited = references
        .iter()
        .take(3)
        .map(String::as_str)
        .collect::<Vec<_>>();
    let (memory, stored) = settle(&cited).await;
    assert_eq!(stored.basis, Basis::Assumed);
    assert!(stored.evidence.is_empty());
    assert!(!guides(&recalled(&memory, &stored.id).await.1));
}

#[compio::test]
async fn a_mixed_citation_keeps_only_the_valid_reference() {
    let real = settled();
    let (memory, stored) = settle(&[&real, FABRICATED, &real]).await;
    assert_eq!(stored.basis, Basis::Observed);
    assert_eq!(stored.evidence, std::slice::from_ref(&real));
    assert_eq!(stored.confidence, 0.9);
    let (found, guidance) = recalled(&memory, &stored.id).await;
    assert_eq!(found.unwrap().evidence, [real]);
    assert!(guides(&guidance), "{guidance:?}");
}

#[compio::test]
async fn a_valid_citation_is_observed_with_exactly_that_reference_and_recalled() {
    let real = settled();
    let (memory, stored) = settle(&[&real]).await;
    assert_eq!(stored.basis, Basis::Observed);
    assert_eq!(stored.evidence, std::slice::from_ref(&real));
    let (found, guidance) = recalled(&memory, &stored.id).await;
    let found = found.unwrap();
    assert_eq!((found.basis, found.evidence), (Basis::Observed, vec![real]));
    assert!(guides(&guidance), "{guidance:?}");
}

#[compio::test]
async fn reflection_never_writes_verification_into_the_okf_concept() {
    let real = settled();
    for cited in [vec![real.as_str()], vec![FABRICATED], vec![]] {
        let (memory, stored) = settle(&cited).await;
        let content = memory
            .service
            .read(Scope::Repository, &format!("experiences/{}", stored.id))
            .unwrap()
            .content;
        let Parsed::Concept(doc) = okf::parse(&content) else {
            panic!("not an OKF concept: {content}")
        };
        assert!(doc.meta.verified.is_empty(), "{content}");
        assert!(content.contains("verified: []"), "{content}");
    }
}

#[cfg(target_os = "linux")]
#[compio::test]
async fn verified_canonical_proposal_waits_for_operator_without_mutation() {
    use ycoding_core::{harness::CANONICAL_AGENTS, resources::config::Roots};
    const BEFORE: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const AFTER: &str = "3608bca1e44ea6c4d268eb6db02260269892c0b42b86bbf1e77a6fa16c3c9282";
    let repo = format!("repo_{}", "a".repeat(64));
    for (grant, conflict, expected) in [
        (
            Some(("user", AFTER)),
            false,
            Some("canonical-awaiting-operator"),
        ),
        (None, false, Some("canonical-approval-required")),
        (
            Some(("repository", AFTER)),
            false,
            Some("canonical-approval-required"),
        ),
        (
            Some(("user", BEFORE)),
            false,
            Some("canonical-approval-required"),
        ),
        (Some(("user", AFTER)), true, Some("canonical-conflict")),
    ] {
        let dir = Dir::new();
        let roots = Roots::development(&dir.0).unwrap();
        roots.initialize().unwrap();
        let source = roots.config.join("AGENTS.md");
        let approvals = roots.state.join("harness/approvals.json");
        fs::write(&source, "abc").unwrap();
        let write_grant = |scope: &str, before: &str, after: &str| {
            fs::create_dir_all(approvals.parent().unwrap()).unwrap();
            fs::write(
                &approvals,
                serde_json::json!({
                    "schemaVersion": 1,
                    "plugins": [],
                    "resources": [{
                        "repositoryId": repo, "scope": scope, "path": "AGENTS.md",
                        "beforeSha256": before, "afterSha256": after,
                    }]
                })
                .to_string(),
            )
            .unwrap();
        };
        if let Some((scope, after)) = grant {
            // An otherwise valid grant for a different replacement remains non-authorizing.
            write_grant(
                scope,
                BEFORE,
                if after == BEFORE {
                    "0000000000000000000000000000000000000000000000000000000000000000"
                } else {
                    after
                },
            );
        }
        let source_at_probe = source.clone();
        let mut rig = Setup::new(Box::new(move |base| {
            assert_eq!(
                base.harness.items[&Component::SystemPrompt][0].content,
                "abc"
            );
            if conflict {
                fs::write(&source_at_probe, "owner edit").unwrap();
            }
            vec![candidate(
                "replace-source",
                base,
                vec![edit(Component::SystemPrompt, CANONICAL_AGENTS, "xyz")],
            )]
        }))
        .rig();
        rig.engine = rig
            .engine
            .with_composition_verification()
            .with_canonical_agents(roots.clone(), repo.clone())
            .with_comparison_directory(dir.0.join("comparisons"));
        let prepared = rig.engine.prepare(task(), ceiling()).await.unwrap();
        assert!(
            prepared
                .probes
                .iter()
                .any(|probe| probe.candidate.starts_with("verify-"))
        );
        let files = fs::read_dir(dir.0.join("comparisons"))
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .is_ok_and(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
            })
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(files.len(), 2);
        for file in files {
            let text = fs::read_to_string(file.path()).unwrap();
            let record: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(record["pairs"].as_array().unwrap().len(), 1);
            assert_eq!(record["measurement"], "fixture-execution");
            assert_eq!(
                record["pairs"][0]["candidateID"].as_str().unwrap().len(),
                64
            );
            assert!(!text.contains("replace-source"));
        }
        assert!(prepared.adopted.is_empty());
        assert_eq!(prepared.version, rules::genesis());
        assert_eq!(
            rig.events.details().last(),
            Some(&Detail::Skipped(expected.unwrap().into()))
        );
        assert_eq!(
            fs::read_to_string(&source).unwrap(),
            if conflict { "owner edit" } else { "abc" }
        );
        assert!(
            !roots
                .data
                .join("repositories")
                .join(&repo)
                .join("harness/adoptions")
                .exists()
        );
    }
}
