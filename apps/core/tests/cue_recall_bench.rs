#[allow(dead_code)]
#[path = "../benches/cue_recall.rs"]
mod benchmark;

#[test]
fn synthetic_message_exchange_comparison() {
    let parent = std::env::temp_dir().join(format!(
        "ycoding-recall-exchange-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&parent).unwrap();
    let report = benchmark::exchange::run(&parent);
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    assert_eq!(
        report["message"]["source_messages"],
        report["exchange"]["source_messages"]
    );
    assert_eq!(
        report["message"]["total_evidence"],
        report["exchange"]["total_evidence"]
    );
    assert_eq!(report["message"]["queries"], report["exchange"]["queries"]);
    assert!(report["message"]["total_evidence"].as_u64().unwrap() > 0);
    std::fs::remove_dir_all(parent).unwrap();
}

#[compio::test]
async fn paired_calibration_reports_heldout_gains_and_regressions_without_adopting() {
    let parent = std::env::temp_dir().join(format!(
        "ycoding-calibration-evaluation-{}",
        std::process::id()
    ));
    std::fs::create_dir(&parent).unwrap();
    let report = benchmark::variant_precision(&parent);
    let paired = &report["calibration_evaluation"];
    println!("{paired}");
    assert_eq!(paired["paired_holdout_queries"], 8);
    assert!(paired["production_effect"].is_null());
    assert!(
        paired["fixed_case_ids"]
            .as_array()
            .unwrap()
            .iter()
            .all(|id| !paired["regressed_case_ids"]
                .as_array()
                .unwrap()
                .contains(id))
    );
    std::fs::remove_dir_all(parent).unwrap();
}
