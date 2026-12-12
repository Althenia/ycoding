#[path = "session_flow_support/mod.rs"]
#[allow(dead_code)]
mod flow;
mod harness_loop_support;

use flow::{TEXT, mutating_registry, registry, session_tools_registry, tool_reply};
use harness_loop_support::{
    Fake, Rig, Verdict, listing, number, system_text, text, tools_with_counter,
};
use std::{
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    harness::{Component, rules},
    resources::memory::{
        format::sha256,
        okf::{self, Parsed},
    },
    session::autonomy,
};
use ycoding_schema::{JsonValue, session};

const ECHO: &str = r#"{"value":"observed"}"#;
const BETTER: &str = "the probe reply verifies before editing";
const OBSERVATION: &str = "the probe reply runs the focused test first while the baseline did not";

async fn bounded<T>(future: impl Future<Output = T>) -> T {
    ycoding_core::exec::timeout(Duration::from_secs(20), future)
        .await
        .expect("the scenario exceeded 20 seconds")
}

fn kept_pair() -> Verdict {
    Verdict {
        keep: vec![true, false],
        better: BETTER,
        observation: OBSERVATION,
    }
}

fn two_candidates(fake: &Fake) {
    fake.propose(&[
        ("system-prompt", "verify", "Run the focused test first."),
        ("tool-guidance", "read", "Read before editing."),
    ]);
    fake.verdict(kept_pair());
    fake.verdict(kept_pair());
}

fn position(events: &[(String, JsonValue)], kind: &str) -> usize {
    events
        .iter()
        .position(|(name, _)| name == kind)
        .unwrap_or_else(|| {
            panic!(
                "no {kind} event; recorded {:?}",
                events.iter().map(|(name, _)| name).collect::<Vec<_>>()
            )
        })
}

fn assert_advisory_stages(events: &[(String, JsonValue)]) {
    let order = [
        "session.harness.evaluated.1",
        "session.harness.proposed.1",
        "session.harness.probed.1",
        "session.harness.composed.1",
    ]
    .map(|kind| position(events, kind));
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
    assert!(
        !events
            .iter()
            .any(|(kind, _)| kind == "session.harness.adopted.1")
    );
    let payload = |kind: &str| &events[position(events, kind)].1;
    assert_eq!(
        number(payload("session.harness.proposed.1"), "candidates"),
        Some(2.0)
    );
    let composed = payload("session.harness.composed.1");
    assert_eq!(
        (number(composed, "kept"), number(composed, "dropped")),
        (Some(0.0), Some(2.0))
    );
    assert_eq!(
        events
            .iter()
            .filter(|(kind, _)| kind == "session.harness.probed.1")
            .count(),
        3
    );
}

#[compio::test]
async fn goal_run_records_advisory_evaluation_without_adoption() {
    bounded(async {
        let fake = Fake::new();
        two_candidates(&fake);
        let rig = Rig::new(
            fake,
            vec![tool_reply("goal", r#"{"action":"complete"}"#), TEXT, TEXT],
            |_, client| session_tools_registry(client),
        )
        .await;
        autonomy::Service::new(rig.store.client())
            .set_goal(
                &session::Id::new("ses_one").unwrap(),
                autonomy::Goal::new("Ship the change", None, None),
            )
            .await
            .unwrap();
        rig.run("ses_one", "start", "Ship it").await;
        assert_advisory_stages(&rig.settled_events("ses_one").await);
        assert_eq!(rig.current_version().await, rules::genesis());
    })
    .await;
}

#[compio::test]
async fn supervisor_run_records_advisory_evaluation_without_adoption() {
    bounded(async {
        let fake = Fake::new();
        two_candidates(&fake);
        let rig = Rig::new(fake, vec![TEXT, TEXT], |_, _| registry()).await;
        rig.supervise().await;
        rig.run("ses_one", "start", "Coordinate the members").await;
        assert_advisory_stages(&rig.settled_events("ses_one").await);
        assert_eq!(rig.current_version().await, rules::genesis());
    })
    .await;
}

#[compio::test]
async fn probes_are_dry_no_tool_runs_and_nothing_is_written_outside_the_store() {
    bounded(async {
        let executions = Arc::new(AtomicUsize::new(0));
        let expected = Arc::new(AtomicUsize::new(0));
        let fake = Fake::new();
        let marker = Arc::new(Mutex::new(None));
        let rig = Rig::new(
            fake.clone(),
            vec![
                tool_reply("count", "{}"),
                TEXT,
                tool_reply("echo", ECHO),
                TEXT,
            ],
            {
                let (executions, marker) = (executions.clone(), marker.clone());
                move |scratch, _| {
                    let path = scratch.join("marker.log");
                    *marker.lock().unwrap() = Some(path.clone());
                    tools_with_counter(path, executions)
                }
            },
        )
        .await;
        let marker = marker.lock().unwrap().clone().unwrap();
        let reference = Arc::new(Mutex::new(listing(&rig.workspace)));
        {
            let (executions, expected, reference, workspace, marker) = (
                executions.clone(),
                expected.clone(),
                reference.clone(),
                rig.workspace.clone(),
                marker.clone(),
            );
            fake.on_call(move |source| {
                if source == "harness-reflect" {
                    return None;
                }
                let mut problems = Vec::new();
                let count = executions.load(Ordering::SeqCst);
                let wanted = expected.load(Ordering::SeqCst);
                if count != wanted {
                    problems.push(format!(
                        "{source}: {count} tool executions, expected {wanted}"
                    ));
                }
                if marker.exists() {
                    problems.push(format!("{source}: the marker file exists"));
                }
                if listing(&workspace) != *reference.lock().unwrap() {
                    problems.push(format!("{source}: the workspace listing changed"));
                }
                (!problems.is_empty()).then(|| problems.join("; "))
            });
        }
        rig.run("ses_one", "first", "Count once").await;
        assert_eq!(executions.load(Ordering::SeqCst), 1);
        expected.store(1, Ordering::SeqCst);
        *reference.lock().unwrap() = listing(&rig.workspace);
        two_candidates(&fake);
        rig.run("ses_one", "second", "Write the marker once").await;
        let sources = fake.sources();
        for source in [
            "harness-probe",
            "harness-propose",
            "harness-compose",
            "harness-reflect",
        ] {
            assert!(sources.contains(&source), "{source} never ran: {sources:?}");
        }
        assert_eq!(fake.violations(), Vec::<String>::new());
        assert_eq!(
            sources
                .iter()
                .filter(|source| **source == "harness-probe")
                .count(),
            1 + 4
        );
        assert_eq!(executions.load(Ordering::SeqCst), 1);
        assert_eq!(
            std::fs::read_to_string(&marker)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            ["call_echo"]
        );
    })
    .await;
}

#[compio::test]
async fn proposal_receipts_distinguish_empty_unavailable_and_invalid_replies() {
    bounded(async {
        for (reply, reason, outcome) in [
            (r#"{"candidates":[]}"#, "no-candidate", "succeeded"),
            (" ", "proposal-unavailable", "preparation-failed"),
            (
                r#"{"candidates":false}"#,
                "proposal-invalid",
                "preparation-failed",
            ),
        ] {
            let fake = Fake::new();
            fake.proposal_reply(reply);
            let rig = Rig::new(fake, vec![TEXT], |_, _| registry()).await;
            rig.run("ses_one", "proposal", "Read the fixture").await;

            let mut reports = std::fs::read_dir(rig.scratch.0.join("comparisons"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json"));
            let path = reports.next().unwrap();
            assert!(reports.next().is_none());
            let report: serde_json::Value =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(report["pairs"], serde_json::json!([]));
            assert_eq!(
                report["unpaired"],
                serde_json::json!([{ "reason": reason }])
            );
            let events = rig.events("ses_one");
            let before = &events[position(&events, "session.harness.before.1")].1;
            let after = &events[position(&events, "session.harness.after.1")].1;
            assert!(!report.to_string().contains(&text(before, "runID").unwrap()));
            assert_eq!(text(after, "outcome").as_deref(), Some(outcome));
            assert_eq!(text(before, "runID"), text(after, "runID"));
            assert_eq!(rig.current_version().await, rules::genesis());
        }
    })
    .await;
}

struct Observed {
    rig: Rig,
    sources: Vec<String>,
    steps: usize,
}

const CUE: &str = "flaky shell test needs retry";
const LESSON: &str = "Rerun the failing shell test once before editing code.";

async fn first_session(cue: &str, lesson: &str, edit: (&str, &str, &str)) -> Observed {
    let fake = Fake::new();
    fake.propose(&[edit, ("tool-guidance", "read", "Read before editing.")]);
    fake.verdict(kept_pair());
    fake.reflect(cue, lesson);
    let mut rig = Rig::new(
        fake,
        vec![tool_reply("echo", ECHO), TEXT, TEXT],
        |scratch, _| mutating_registry(scratch.join("marker.log")),
    )
    .await;
    rig.run("ses_one", "start", "Fix the failing shell test")
        .await;
    let steps = rig.provider_requests().len();
    let mut found = rig.experiences();
    assert_eq!(found.len(), 1, "{found:?}");
    let (_, content) = found.remove(0);
    let Parsed::Concept(doc) = okf::parse(&content) else {
        panic!("the stored experience is not an OKF concept: {content}")
    };
    assert!(
        doc.meta.tags.iter().any(|tag| tag == "observed"),
        "{:?}",
        doc.meta.tags
    );
    Observed {
        sources: doc
            .meta
            .sources
            .iter()
            .map(|s| s.resource.clone())
            .collect(),
        rig,
        steps,
    }
}

#[compio::test]
async fn a_settled_observation_is_stored_as_okf_with_a_durable_id_and_recalled_in_a_second_session()
{
    bounded(async {
        let edit = ("system-prompt", "verify", "Run the focused test first.");
        let mut first = first_session(CUE, LESSON, edit).await;
        let again = first_session(CUE, LESSON, edit).await;
        let tail = ["tool:echo:call_echo:succeeded"];
        let identity = sha256(format!("ses_one\n{}\n{}", first.steps, tail.join("\n")));
        let expected = [
            format!("harness://evidence/observation:obs-{}", &identity[..16]),
            "harness://evidence/session:ses_one".to_owned(),
            format!("harness://evidence/step:{}", first.steps),
            "harness://evidence/tool:echo:call_echo:succeeded".to_owned(),
        ];
        assert_eq!(first.steps, 2);
        assert_eq!(first.sources, expected);
        assert_eq!(
            again.sources, first.sources,
            "the observation id is not deterministic"
        );

        first
            .rig
            .run("ses_two", "again", "The shell test is flaky again, fix it")
            .await;
        let requests = first.rig.provider_requests();
        let system = system_text(
            requests
                .last()
                .expect("no provider request for the second session"),
        );
        let part = format!("## Harness system-prompt experience\n### {CUE}\n{LESSON}");
        assert!(
            system.contains(&part),
            "the recalled lesson is missing from:\n{system}"
        );
    })
    .await;
}

#[compio::test]
async fn advisory_component_edits_never_scope_settled_lessons_or_enter_guidance() {
    bounded(async {
        let mut failures = Vec::new();
        for component in Component::ALL {
            let name = component.as_str();
            let (cue, lesson) = (
                format!("flaky shell test needs retry for {name}"),
                format!("Rerun the failing shell test once for {name}."),
            );
            let content = format!("Body for {name}.");
            let mut first = first_session(&cue, &lesson, (name, "item", &content)).await;
            first
                .rig
                .run(
                    "ses_two",
                    "again",
                    &format!("The shell test is flaky again for {name}, fix it"),
                )
                .await;
            let requests = first.rig.provider_requests();
            let system = requests.last().map(system_text).unwrap_or_default();
            let item = format!("## Harness {name}\n### item\n{content}");
            let experience = format!("## Harness system-prompt experience\n### {cue}\n{lesson}");
            if system.contains(&item) {
                failures.push(format!("{component:?}: unexpected carryover for {item:?}"));
            }
            if !system.contains(&experience) {
                failures.push(format!(
                    "{component:?}: the later session lacks {experience:?}"
                ));
            }
            if component != Component::SystemPrompt
                && system.contains(&format!("## Harness {name} experience\n### {cue}"))
            {
                failures.push(format!(
                    "{component:?}: an advisory edit scoped the experience"
                ));
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    })
    .await;
}

async fn refused(verdict: Verdict, probes: &[Option<&str>]) {
    let fake = Fake::new();
    fake.propose(&[
        ("system-prompt", "verify", "Run the focused test first."),
        ("tool-guidance", "read", "Read before editing."),
    ]);
    fake.verdict(verdict);
    fake.probe_replies(probes);
    fake.reflect(CUE, LESSON);
    let rig = Rig::new(fake, vec![TEXT, TEXT], |_, _| registry()).await;
    rig.run("ses_one", "start", "Fix the failing shell test")
        .await;
    let events = rig.settled_events("ses_one").await;
    let kinds = events
        .iter()
        .map(|(kind, _)| kind.as_str())
        .collect::<Vec<_>>();
    assert!(!kinds.contains(&"session.harness.adopted.1"), "{kinds:?}");
    assert_eq!(rig.current_version().await.id, rules::genesis().id);
    let skipped = events
        .iter()
        .filter(|(kind, _)| kind == "session.harness.evaluated.1")
        .filter_map(|(_, data)| text(data, "skipReason"))
        .collect::<Vec<_>>();
    let expected = if probes.is_empty() {
        "no-improvement"
    } else {
        "no-probe-results"
    };
    assert_eq!(skipped, [expected], "{kinds:?}");
    for (id, content) in rig.experiences() {
        let Parsed::Concept(doc) = okf::parse(&content) else {
            panic!("{id} is not an OKF concept")
        };
        assert!(
            !doc.meta.tags.iter().any(|tag| tag == "observed"),
            "{id} is recorded as observed without a settled observation: {:?}",
            doc.meta.sources
        );
    }
}

#[compio::test]
async fn adoption_is_refused_without_contrast_evidence() {
    bounded(async {
        refused(
            Verdict {
                keep: vec![true, true],
                better: "",
                observation: "",
            },
            &[],
        )
        .await;
        refused(
            Verdict {
                keep: vec![true, true],
                better: BETTER,
                observation: OBSERVATION,
            },
            &[Some("plan"), None, None],
        )
        .await;
    })
    .await;
}

#[compio::test]
async fn a_fabricated_citation_is_stored_as_assumed_and_never_recalled_as_evidence() {
    bounded(async {
        let fake = Fake::new();
        fake.propose(&[
            ("system-prompt", "verify", "Run the focused test first."),
            ("tool-guidance", "read", "Read before editing."),
        ]);
        fake.verdict(kept_pair());
        fake.reflect_citing(CUE, LESSON, r#"["tool:echo:call_forged:succeeded"]"#);
        let mut rig = Rig::new(
            fake,
            vec![tool_reply("echo", ECHO), TEXT, TEXT],
            |scratch, _| mutating_registry(scratch.join("marker.log")),
        )
        .await;
        rig.run("ses_one", "start", "Fix the failing shell test")
            .await;
        let mut found = rig.experiences();
        assert_eq!(found.len(), 1, "{found:?}");
        let (_, content) = found.remove(0);
        let Parsed::Concept(doc) = okf::parse(&content) else {
            panic!("the stored experience is not an OKF concept: {content}")
        };
        assert!(doc.meta.tags.iter().any(|tag| tag == "assumed"));
        assert!(!doc.meta.tags.iter().any(|tag| tag == "observed"));
        assert!(
            doc.meta
                .sources
                .iter()
                .all(|source| !source.resource.starts_with("harness://evidence/")),
            "{:?}",
            doc.meta.sources
        );
        rig.run("ses_two", "again", "The shell test is flaky again, fix it")
            .await;
        let requests = rig.provider_requests();
        let system = system_text(requests.last().expect("no second provider request"));
        assert!(
            !system.contains("## Harness system-prompt experience"),
            "{system}"
        );
    })
    .await;
}
