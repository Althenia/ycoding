#[allow(dead_code)]
#[path = "../benches/cue_recall.rs"]
mod benchmark;
pub mod filesystem_fixture;

#[test]
fn real_corpus_flags_never_dispatch_fixture_scaling_or_inference() {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/okf")
        .canonicalize()
        .unwrap();
    let root = corpus.to_str().unwrap();
    let route = |args: &[&str]| {
        benchmark::real_route(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    };
    assert_eq!(route(&["--variant", "scale"]).unwrap(), None);
    assert_eq!(
        route(&[
            "--variant",
            "real",
            "--algorithm",
            "inventory",
            "--corpus",
            root
        ])
        .unwrap()
        .as_deref(),
        Some("inventory")
    );
    assert!(
        route(&[
            "--variant",
            "scale",
            "--corpus",
            root,
            "--documents",
            "1000"
        ])
        .is_err()
    );
    assert!(route(&["--variant", "bm25", "--corpus", root]).is_err());
    assert!(route(&["--variant", "hybrid", "--profile", "multilingual-e5-small"]).is_err());
    assert!(
        route(&[
            "--variant",
            "real",
            "--algorithm",
            "inventory",
            "--corpus",
            root,
            "--corpus",
            root
        ])
        .is_err()
    );
    assert!(benchmark::real::LocalModel::select(&corpus, Some("unverified")).is_err());
    let scratch = filesystem_fixture::Fixture::new();
    for algorithm in [
        "bge",
        "dense",
        "hybrid",
        "precision",
        "exact",
        "hnsw",
        "quantized",
        "scale",
    ] {
        assert!(
            benchmark::real::run(
                &scratch.0,
                &corpus,
                algorithm,
                None,
                Some(&corpus.join("index.md"))
            )
            .is_err()
        );
    }
    assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 0);
}

#[test]
fn real_router_and_reranker_reject_missing_pins_and_observations_before_scoring() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/okf")
        .canonicalize()
        .unwrap();
    let scratch = filesystem_fixture::Fixture::new();
    for algorithm in ["hybrid", "hybrid-routed", "hybrid-rerank"] {
        assert_eq!(
            benchmark::real::run(&scratch.0, &source, algorithm, None, None).unwrap_err(),
            "model and observation arguments do not match algorithm",
            "{algorithm} must be a native pinned hybrid measurement"
        );
    }
    assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 0);
}

#[test]
fn real_benchmark_rejects_a_reused_measurement_root_before_indexing() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/okf")
        .canonicalize()
        .unwrap();
    let scratch = filesystem_fixture::Fixture::new();
    let original = std::fs::read(source.join("index.md")).unwrap();
    let prior = scratch.write("index.md", &original);
    let result = benchmark::real::run(&scratch.0, &source, "inventory", None, None);
    assert!(
        result.is_err(),
        "a contaminated scratch directory was accepted"
    );
    assert_eq!(std::fs::read(prior).unwrap(), original);
    assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 1);
    assert!(!scratch.0.join("index").exists());
}

#[test]
fn real_inventory_uses_the_checked_in_okf_collection_without_a_model_or_query() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/okf")
        .canonicalize()
        .unwrap();
    let directory = std::env::temp_dir().join(format!("okf-inventory-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let report = benchmark::real::run(&directory, &root, "inventory", None, None).unwrap();
    let expected = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            (path.extension()?.to_str()? == "md"
                && path.file_name()? != "index.md"
                && path.file_name()? != "log.md")
                .then_some(())
        })
        .count();
    assert!(expected > 0);
    assert_eq!(report["documents"], expected);
    assert_eq!(report["indexed_documents"], expected);
    assert_eq!(report["eligible_documents"], report["indexed_documents"]);
    assert!(report["unique_chunks"].as_u64().unwrap() > 0);
    let snapshot = ycoding_core::resources::memory::document_snapshot(
        &root,
        Default::default(),
        chrono::Utc::now(),
    )
    .unwrap();
    let chunks = snapshot
        .iter()
        .flat_map(ycoding_core::resources::recall::semantic::embedding_chunks)
        .map(|(hash, _)| hash)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(report["unique_chunks"], chunks.len());
    assert_eq!(
        report["passage_membership_sha256"],
        ycoding_core::resources::memory::format::sha256(chunks.into_iter().collect::<String>())
    );
    assert_eq!(
        report["chunk_revision"],
        ycoding_core::resources::recall::markdown::CHUNK_REVISION
    );
    assert!(report["reopen_sync_us"].is_u64());
    assert!(report.get("readiness").is_none());
    assert_eq!(report["evidence"], "local_okf_snapshot");
    assert_eq!(report["observations"], 0);
    assert!(report["quality"].is_null());
    assert!(report["inference"].is_null());
    assert!(!report.to_string().contains("repo:///"));
    assert!(!report.to_string().contains(root.to_str().unwrap()));
    assert!(!directory.join("vectors.bin").exists());
    assert!(benchmark::real::run(&directory, &root, "dense", None, None).is_err());
    assert!(benchmark::real::run(&directory, &root, "bm25", None, None).is_err());
    std::fs::remove_dir_all(directory).unwrap();
}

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
