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
    let before = feedback.off(&cohort(model));
    for index in 0..of {
        let name = format!(
            "ses_{model}_{}_{index}_ranked",
            clock.load(Ordering::SeqCst)
        );
        let applied = feedback.ranks(contest(&name, model));
        if before {
            assert!(!applied);
        }
        if index < needed.0 {
            feedback.needed(&name, RECALL, "ops/ranked-out");
        } else if index < needed.0 + needed.1 {
            feedback.needed(&name, RECALL, "ops/usual-out");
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
fn a_reused_identity_keeps_independent_workflows_versions_and_models_separate() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    for cohort in [
        cohort("first"),
        cohort("second"),
        Cohort {
            version: "v2".into(),
            ..cohort("second")
        },
        Cohort {
            workflow: "tools.rank_search".into(),
            ..cohort("second")
        },
    ] {
        for _ in 0..2 {
            feedback.record(Decision {
                cohort: cohort.clone(),
                ..decision("same", "first")
            });
            feedback.ranks(Contest {
                cohort: cohort.clone(),
                ..contest("ses_same_ranked", "first")
            });
        }
    }
    let rows = feedback.rows();
    assert_eq!(rows.len(), 4);
    assert!(
        rows.iter()
            .all(|row| row.decisions == 1 && row.ranked.sessions == 0 && row.usual.sessions == 0)
    );
}

#[test]
fn an_expired_comparison_cannot_label_a_fresh_decision_or_suppress_its_receipt() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    feedback.record(decision("same", "judge"));
    feedback.ranks(contest("ses_first_ranked", "judge"));
    clock.store(32 * DAY_MS, Ordering::SeqCst);
    assert!(!feedback.needed("ses_first_ranked", RECALL, "ops/ranked-out"));
    feedback.record(decision("same", "judge"));
    let rows = feedback.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].from_ms, 32 * DAY_MS);
    assert_eq!(rows[0].ranked, Arm::default());
}

#[test]
fn a_ranking_is_promoted_only_by_a_clear_difference_between_enough_sessions() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    compare(&feedback, &clock, "few", (0, 20), 29);
    assert_eq!(policy(&feedback, "few"), Policy::Trial);
    compare(&feedback, &clock, "close", (19, 21), 40);
    assert_eq!(policy(&feedback, "close"), Policy::Trial);
    compare(&feedback, &clock, "better", (2, 34), 40);
    assert_eq!(policy(&feedback, "better"), Policy::On);
    compare(&feedback, &clock, "worse", (34, 2), 40);
    assert_eq!(policy(&feedback, "worse"), Policy::Off);
    assert!(feedback.off(&cohort("worse")));
    for model in ["few", "better", "new"] {
        assert!(!feedback.off(&cohort(model)), "{model}");
    }
    assert!(!feedback.off(&Cohort {
        version: "v2".into(),
        ..cohort("worse")
    }));
    assert!(!feedback.off(&Cohort {
        workflow: "tools.rank_search".into(),
        ..cohort("worse")
    }));
}

#[test]
fn a_promoted_ranking_that_gets_worse_is_switched_off_and_tried_again_after_thirty_days() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    compare(&feedback, &clock, "judge", (2, 34), 40);
    assert_eq!(policy(&feedback, "judge"), Policy::On);
    clock.store(2 * DAY_MS, Ordering::SeqCst);
    compare(&feedback, &clock, "judge", (34, 2), 40);
    assert_eq!(policy(&feedback, "judge"), Policy::Off);
    assert!(feedback.off(&cohort("judge")));
    clock.store(33 * DAY_MS, Ordering::SeqCst);
    assert!(!feedback.off(&cohort("judge")));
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
        assert!(!feedback.ranks(contest("ses_a_ranked", "judge")));
        assert!(!feedback.ranks(contest("ses_b_usual", "judge")));
    }
    assert!(!feedback.needed("ses_a_ranked", RECALL, "unknown-item"));
    assert!(!feedback.needed("ses_other", RECALL, "ops/ranked-out"));
    clock.store(2 * DAY_MS, Ordering::SeqCst);
    assert!(feedback.needed("ses_a_ranked", RECALL, "ops/ranked-out"));
    assert!(!feedback.needed("ses_a_ranked", RECALL, "ops/ranked-out"));
    let rows = feedback.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].decisions, rows[0].reused), (1, 1));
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
    assert!(feedback.report().contains("30 labelled Sessions"));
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
    assert_eq!((row.first_try, row.repaired, row.failures), (3, 1, 1));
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
    assert!(!feedback.ranks(contest("ses_a_ranked", "judge")));
    feedback.save().unwrap();
    let stored = std::fs::read_to_string(root.0.join("decision/feedback.json")).unwrap();
    for hidden in ["ses_", "ops/", "contest"] {
        assert!(!stored.contains(hidden), "{stored}");
    }
    let feedback = open();
    assert!(feedback.needed("ses_a_ranked", RECALL, "ops/ranked-out"));
    assert_eq!(feedback.rows()[0].ranked.needed, 1);
    feedback.save().unwrap();
    let reopened = open();
    assert_eq!(reopened.rows(), feedback.rows());
    assert!(!reopened.needed("ses_a_ranked", RECALL, "ops/ranked-out"));
}

#[test]
fn a_shadow_never_changes_execution_and_silence_cannot_promote_or_disable_it() {
    let feedback = Feedback::default();
    feedback.record(decision("judge", "judge"));
    for index in 0..650 {
        let name = format!("ses_{index}");
        assert!(!feedback.ranks(contest(&name, "judge")));
        if index < 29 {
            assert!(feedback.needed(&name, RECALL, "ops/usual-out"));
        }
    }
    assert_eq!(policy(&feedback, "judge"), Policy::Trial);
    let row = feedback.rows().pop().unwrap();
    assert_eq!((row.ranked.sessions, row.usual.sessions), (29, 29));
    assert!(feedback.report().contains("621 unknown"));
    assert!(feedback.report().contains("shadow"));
    assert!(feedback.needed("ses_29", RECALL, "ops/usual-out"));
    assert_eq!(policy(&feedback, "judge"), Policy::On);
    let draw = || {
        (650..1050)
            .map(|index| feedback.ranks(contest(&format!("ses_{index}"), "judge")))
            .collect::<Vec<_>>()
    };
    let first = draw();
    let used = first.iter().filter(|v| **v).count();
    assert!((270..=370).contains(&used), "{used}");
    assert_eq!(first, draw());
}

#[test]
fn replay_never_recounts_failed_or_cached_observations_even_after_reopening() {
    let root = filesystem_fixture::Fixture::new();
    let record = |feedback: &Feedback| {
        feedback.record(Decision {
            settlement: Settlement::Failed,
            tokens: None,
            tokens_complete: false,
            ..decision("failure", "judge")
        });
        feedback.record(Decision {
            cached: true,
            tokens: None,
            tokens_complete: false,
            ..decision("hit", "judge")
        });
    };
    let feedback = Feedback::open(&root.0).unwrap();
    record(&feedback);
    let once = feedback.rows();
    assert_eq!(
        (once[0].decisions, once[0].failures, once[0].reused),
        (2, 1, 1)
    );
    feedback.save().unwrap();
    let feedback = Feedback::open(&root.0).unwrap();
    record(&feedback);
    assert_eq!(once, feedback.rows());
}

#[test]
fn only_observed_labels_count_and_rollback_also_applies_to_a_repeated_choice() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    compare(&feedback, &clock, "current", (0, 29), 400);
    assert_eq!(policy(&feedback, "current"), Policy::Trial);
    assert!(feedback.needed(
        &format!("ses_current_{DAY_MS}_29_ranked"),
        RECALL,
        "ops/usual-out"
    ));
    assert_eq!(policy(&feedback, "current"), Policy::On);
    clock.store(2 * DAY_MS, Ordering::SeqCst);
    assert!(feedback.ranks(contest("ses_active_ranked", "current")));
    assert!(!feedback.ranks(contest("ses_active_ranked", "other")));
    compare(&feedback, &clock, "current", (33, 0), 36);
    assert_eq!(policy(&feedback, "current"), Policy::Off);
    assert!(!feedback.ranks(contest("ses_active_ranked", "current")));
    assert!(!feedback.off(&cohort("other")));
}

#[test]
fn reports_keep_empty_windows_and_unobserved_usage_distinct_from_zero() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    feedback.record(Decision {
        tokens: None,
        tokens_complete: false,
        ..decision("unknown", "judge")
    });
    assert!(feedback.report().contains("tokens: unknown"));
    clock.store(32 * DAY_MS, Ordering::SeqCst);
    assert!(feedback.rows().is_empty());
    assert_eq!(feedback.report(), "no helper decisions in the last 30 days");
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
    assert_eq!((row.ranked.sessions, row.ranked.needed), (45, 0));
    assert_eq!((row.usual.sessions, row.usual.needed), (45, 45));
    assert_eq!(row.policy, Policy::Trial);
    assert!(
        feedback.report().contains("shadow only"),
        "{}",
        feedback.report()
    );
}

#[test]
fn the_saved_report_needs_only_prepared_rows_and_replayed_history_cannot_promote_an_order() {
    let root = filesystem_fixture::Fixture::new();
    let path = root.0.join("decision/feedback.json");
    assert_eq!(
        Feedback::saved_report(&root.0).unwrap(),
        "no helper decisions in the last 30 days"
    );
    let feedback = Feedback::open(&root.0).unwrap();
    feedback.record(decision("one", "judge"));
    assert!(!feedback.ranks(contest("ses_before", "judge")));
    feedback.save().unwrap();
    let report = feedback.report();
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    doc["settled"] = serde_json::json!([{"invalid":"not a receipt"}]);
    root.write("decision/feedback.json", serde_json::to_vec(&doc).unwrap());
    assert_eq!(Feedback::saved_report(&root.0).unwrap(), report);
    assert!(Feedback::open(&root.0).is_err());
    let legacy = serde_json::json!({"salt":"old","settled":[],"compared":[],"verdicts":[{"cohort":cohort("judge"),"policy":"on","at_ms":chrono::Utc::now().timestamp_millis()}]});
    root.write(
        "decision/feedback.json",
        serde_json::to_vec(&legacy).unwrap(),
    );
    let upgraded = Feedback::open(&root.0).unwrap().with_draw(|_| true);
    assert!(!upgraded.ranks(contest("ses_after", "judge")));
}

#[test]
fn two_omissions_in_one_session_count_once_and_common_misses_never_promote() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    feedback.record(decision("one", "judge"));
    for index in 0..300 {
        let name = format!("ses_paired_{index}_ranked");
        for choice in ["one", "two"] {
            let mut comparison = contest(&name, "judge");
            comparison.identity = choice.into();
            comparison.ranked_out.push(format!("both-{choice}"));
            comparison.usual_out.push(format!("both-{choice}"));
            assert!(!feedback.ranks(comparison));
            assert!(feedback.needed(&name, RECALL, &format!("both-{choice}")));
        }
        if index == 298 {
            let row = feedback.rows().pop().unwrap();
            assert_eq!(
                row.ranked,
                Arm {
                    sessions: 299,
                    needed: 299
                }
            );
            assert_eq!(row.usual, row.ranked);
            assert_eq!(row.policy, Policy::Trial);
        }
    }
    assert!(feedback.off(&cohort("judge")));
    assert!(!feedback.needed("ses_paired_299_ranked", RECALL, "both-two"));
    assert!(!feedback.ranks(contest("ses_after_ranked", "judge")));
    assert!(!feedback.needed("ses_after_ranked", RECALL, "ops/usual-out"));
    let row = feedback.rows().pop().unwrap();
    assert_eq!(
        (row.ranked, row.usual, row.unknown),
        (Arm::default(), Arm::default(), 0)
    );
    assert!(
        feedback
            .report()
            .contains("300 labelled Sessions, 300 ranking misses, 300 usual misses, 0 unknown")
    );
}

#[test]
fn a_policy_change_keeps_its_evidence_and_does_not_reuse_the_previous_interval() {
    let clock = Arc::new(AtomicI64::new(DAY_MS));
    let feedback = halves(&clock);
    feedback.record(decision("one", "judge"));
    for (phase, missed) in [("win", "ops/usual-out"), ("loss", "ops/ranked-out")] {
        for i in 0..30 {
            let session = format!("ses_{phase}_{i}_ranked");
            assert_eq!(feedback.ranks(contest(&session, "judge")), phase == "loss");
            assert!(feedback.needed(&session, RECALL, missed));
        }
        let row = feedback.rows().pop().unwrap();
        assert_eq!(
            row.policy,
            if phase == "win" {
                Policy::On
            } else {
                Policy::Off
            }
        );
        assert_eq!(
            (row.ranked.sessions, row.usual.sessions, row.unknown),
            (0, 0, 0)
        );
        let text = feedback.report();
        let evidence = if phase == "win" {
            "30 labelled Sessions, 0 ranking misses, 30 usual misses"
        } else {
            "30 labelled Sessions, 30 ranking misses, 0 usual misses"
        };
        assert!(text.contains(evidence), "{text}");
    }
    assert!(!feedback.ranks(contest("ses_ignored_ranked", "judge")));
    assert!(!feedback.needed("ses_ignored_ranked", RECALL, "ops/ranked-out"));
    assert_eq!(feedback.rows()[0].ranked.sessions, 0);
}

#[test]
fn the_report_distinguishes_recovery_from_an_outstanding_failure_and_counts_each_once() {
    let root = filesystem_fixture::Fixture::new();
    let feedback = Feedback::open(&root.0).unwrap();
    for _ in 0..2 {
        for name in ["one", "two"] {
            feedback.record(Decision {
                settlement: Settlement::Failed,
                tokens: None,
                tokens_complete: false,
                ..decision(name, "judge")
            });
        }
        feedback.record(decision("one", "judge"));
        feedback.record(Decision {
            settlement: Settlement::Cancelled,
            tokens: None,
            tokens_complete: false,
            ..decision("three", "judge")
        });
    }
    feedback.save().unwrap();
    let report = Feedback::saved_report(&root.0).unwrap();
    assert!(report.contains("1 recovered, 1 still failed"), "{report}");
    assert!(report.contains("1 cancelled"), "{report}");
    assert!(report.contains("3 decisions"), "{report}");
    assert_eq!(Feedback::open(&root.0).unwrap().report(), report);
}

#[test]
fn a_newer_recall_comparison_cannot_lend_its_reads_to_an_old_task_or_model() {
    let root = filesystem_fixture::Fixture::new();
    let first = Feedback::open(&root.0).unwrap();
    first.record(decision("older", "earlier"));
    first.record(decision("current", "later"));
    for index in 0..30 {
        let session = format!("ses_switch_{index}");
        assert!(!first.ranks(contest(&session, "earlier")));
        assert!(!first.ranks(Contest {
            identity: "next".into(),
            ranked_out: vec!["current/one".into()],
            usual_out: vec!["current/two".into()],
            ..contest(&session, "later")
        }));
    }
    first.save().unwrap();
    let restored = Feedback::open(&root.0).unwrap();
    for index in 0..30 {
        let session = format!("ses_switch_{index}");
        assert!(
            !restored.needed(&session, RECALL, "ops/usual-out"),
            "an obsolete comparison must not be labelled"
        );
        assert!(restored.needed(&session, RECALL, "current/two"));
        assert!(!restored.needed(&session, RECALL, "current/two"));
    }
    assert_eq!(policy(&restored, "earlier"), Policy::Trial);
    assert_eq!(policy(&restored, "later"), Policy::On);
}
