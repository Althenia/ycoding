use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};
use ycoding_core::resources::decision::feedback::{
    Arm, Cohort, Contest, Decision, Feedback, Policy, Settlement,
};

pub mod filesystem_fixture;

const RECALL: &str = "recall.assess_candidates";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn cohort(model: &str) -> Cohort {
    Cohort {
        workflow: RECALL.into(),
        version: "v1".into(),
        model: model.into(),
    }
}

fn decision(identity: &str, model: &str) -> Decision {
    Decision {
        identity: identity.into(),
        session: "ses_one".into(),
        cohort: cohort(model),
        settlement: Settlement::Answered,
        cached: false,
        latency_ms: 100,
        validation_failures: 0,
        escalated: false,
        tokens: Some(50),
        tokens_complete: true,
    }
}

fn contest(session: &str, model: &str) -> Contest {
    Contest {
        identity: "contest".into(),
        session: session.into(),
        cohort: cohort(model),
        ranked_out: vec!["ops/ranked-out".into()],
        usual_out: vec!["ops/usual-out".into()],
    }
}

fn halves(clock: &Arc<AtomicI64>) -> Feedback {
    let clock = clock.clone();
    Feedback::default()
        .with_clock(move || clock.load(Ordering::SeqCst))
        .with_draw(|session| session.ends_with("ranked"))
}

fn compare(feedback: &Feedback, clock: &AtomicI64, model: &str, needed: (usize, usize), of: usize) {
    for index in 0..of {
        for (arm, needed) in [("ranked", needed.0), ("usual", needed.1)] {
            let session = format!("ses_{model}_{}_{index}_{arm}", clock.load(Ordering::SeqCst));
            assert_eq!(feedback.ranks(contest(&session, model)), arm == "ranked");
            if index < needed {
                feedback.needed(&session, RECALL, &format!("ops/{arm}-out"));
            }
        }
    }
    feedback.record(decision(model, model));
}

fn policy(feedback: &Feedback, model: &str) -> Policy {
    feedback
        .rows()
        .into_iter()
        .find(|row| row.cohort == cohort(model))
        .unwrap()
        .policy
}

#[test]
fn a_ranking_is_promoted_only_by_a_clear_difference_between_enough_sessions() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    compare(&feedback, &clock, "few", (0, 20), 29);
    assert_eq!(policy(&feedback, "few"), Policy::Trial);
    compare(&feedback, &clock, "close", (8, 11), 40);
    assert_eq!(policy(&feedback, "close"), Policy::Trial);
    compare(&feedback, &clock, "better", (2, 20), 40);
    assert_eq!(policy(&feedback, "better"), Policy::On);
    compare(&feedback, &clock, "worse", (20, 2), 40);
    assert_eq!(policy(&feedback, "worse"), Policy::Off);
    assert!(feedback.off(RECALL, "v1"));
    assert!(!feedback.off(RECALL, "v2"));
    assert!(!feedback.off("tools.rank_search", "v1"));
}

#[test]
fn a_promoted_ranking_that_gets_worse_is_switched_off_and_tried_again_after_thirty_days() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    compare(&feedback, &clock, "judge", (2, 20), 40);
    assert_eq!(policy(&feedback, "judge"), Policy::On);
    clock.store(2 * DAY_MS, Ordering::SeqCst);
    compare(&feedback, &clock, "judge", (20, 2), 40);
    assert_eq!(policy(&feedback, "judge"), Policy::Off);
    assert!(feedback.off(RECALL, "v1"));
    clock.store(33 * DAY_MS, Ordering::SeqCst);
    assert!(!feedback.off(RECALL, "v1"));
    compare(&feedback, &clock, "judge", (0, 0), 1);
    assert_eq!(policy(&feedback, "judge"), Policy::Trial);
}

#[test]
fn repeated_and_late_events_count_once_and_silence_is_not_a_success() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    for _ in 0..3 {
        feedback.record(Decision {
            cached: true,
            ..decision("one", "judge")
        });
        assert!(feedback.ranks(contest("ses_a_ranked", "judge")));
        assert!(!feedback.ranks(contest("ses_b_usual", "judge")));
    }
    assert!(!feedback.needed("ses_a_ranked", RECALL, "ops/usual-out"));
    assert!(!feedback.needed("ses_other", RECALL, "ops/ranked-out"));
    clock.store(2 * DAY_MS, Ordering::SeqCst);
    assert!(feedback.needed("ses_a_ranked", RECALL, "ops/ranked-out"));
    assert!(!feedback.needed("ses_a_ranked", RECALL, "ops/ranked-out"));
    let rows = feedback.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].decisions, rows[0].reused), (1, 3));
    assert_eq!(
        (rows[0].ranked, rows[0].usual),
        (
            Arm {
                sessions: 1,
                needed: 1
            },
            Arm {
                sessions: 1,
                needed: 0
            }
        )
    );
    assert!(
        feedback
            .report()
            .contains("no later need seen is not counted as a success")
    );
    assert!(feedback.report().contains("no claim before 30 Sessions"));
}

#[test]
fn the_report_names_repairs_failures_unknown_tokens_and_times() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    feedback.record(decision("first", "judge"));
    feedback.record(Decision {
        validation_failures: 1,
        latency_ms: 900,
        tokens: None,
        ..decision("repaired", "judge")
    });
    feedback.record(Decision {
        settlement: Settlement::Unresolved,
        tokens_complete: false,
        ..decision("unclear", "judge")
    });
    let failed = Decision {
        settlement: Settlement::Failed,
        ..decision("retried", "judge")
    };
    feedback.record(failed.clone());
    feedback.record(failed);
    feedback.record(Decision {
        settlement: Settlement::Abstained,
        ..decision("retried", "judge")
    });
    let rows = feedback.rows();
    let row = &rows[0];
    assert_eq!((row.decisions, row.answered), (4, 2));
    assert_eq!((row.unresolved, row.abstained), (1, 1));
    assert_eq!((row.first_try, row.repaired, row.failures), (3, 1, 2));
    assert_eq!(
        (row.tokens, row.tokens_reported, row.tokens_incomplete),
        (150, 3, 1)
    );
    assert_eq!(row.latency_ms, Some([100, 900, 900]));
}

#[test]
fn feedback_survives_a_restart_without_storing_names_or_session_ids() {
    let root = filesystem_fixture::Fixture::new();
    let open = || {
        Feedback::open(&root.0)
            .unwrap()
            .with_draw(|session| session.ends_with("ranked"))
    };
    let feedback = open();
    feedback.record(decision("one", "judge"));
    assert!(feedback.ranks(contest("ses_a_ranked", "judge")));
    feedback.save().unwrap();
    let stored = std::fs::read_to_string(root.0.join("decision/feedback.json")).unwrap();
    for hidden in ["ses_", "ops/", "contest"] {
        assert!(!stored.contains(hidden), "{stored}");
    }
    let feedback = open();
    assert!(feedback.needed("ses_a_ranked", RECALL, "ops/ranked-out"));
    assert_eq!(feedback.rows()[0].ranked.needed, 1);
}

#[test]
fn sessions_split_evenly_during_a_trial_and_keep_their_group() {
    let feedback = Feedback::default();
    let sessions = (0..400)
        .map(|index| format!("ses_{index}"))
        .collect::<Vec<_>>();
    let draw = || {
        sessions
            .iter()
            .map(|session| feedback.ranks(contest(session, "judge")))
            .collect::<Vec<_>>()
    };
    let first = draw();
    let ranked = first.iter().filter(|ranked| **ranked).count();
    assert!((140..=260).contains(&ranked), "{ranked}");
    assert_eq!(first, draw());
}

#[test]
fn a_comparison_that_is_only_watched_counts_both_orders_and_never_switches_anything() {
    const CHILD: &str = "subagent.rank_models";
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    let child = Cohort {
        workflow: CHILD.into(),
        ..cohort("judge")
    };
    for index in 0..60 {
        let session = format!("ses_child_{index}");
        feedback.watches(Contest {
            identity: "models".into(),
            session: session.clone(),
            cohort: child.clone(),
            ranked_out: vec!["openai/large".into()],
            usual_out: vec!["openai/small".into()],
        });
        if index < 45 {
            assert!(feedback.needed(&session, CHILD, "openai/small"));
            assert!(!feedback.needed(&session, CHILD, "openai/small"));
        }
    }
    feedback.record(Decision {
        cohort: child.clone(),
        ..decision("child", "judge")
    });
    let row = feedback
        .rows()
        .into_iter()
        .find(|row| row.cohort == child)
        .unwrap();
    assert_eq!((row.ranked.sessions, row.ranked.needed), (60, 0));
    assert_eq!((row.usual.sessions, row.usual.needed), (60, 45));
    assert_eq!(row.policy, Policy::Trial);
    assert!(
        feedback.report().contains("shadow only"),
        "{}",
        feedback.report()
    );
}
