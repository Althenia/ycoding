use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use ycoding_core::resources::recall::{
    candidate::{Method, Query, Reason},
    document::{Activation, Document, Fields, Kind, Lifecycle, Scope, Source, Status},
    hybrid::{Calibration, Retriever},
    index::Entry,
    provision::DIMENSIONS,
    semantic::{Config, Embedder, QUERY_INSTRUCTION, Semantic},
};

fn doc(kind: Kind, id: &str, title: &str, description: &str, body: &str) -> Document {
    Document {
        id: id.into(),
        kind,
        scope: Scope::Workspace,
        source: Source {
            path: format!("{id}.md"),
            revision: "1".into(),
            content_hash: format!("hash-{id}-{}-{}", description.len(), body.len()),
        },
        fields: Fields {
            title: title.into(),
            description: description.into(),
            body: body.into(),
            ..Fields::default()
        },
        lifecycle: Lifecycle {
            activation: (kind == Kind::Skill).then_some(Activation::Auto),
            ..Lifecycle::default()
        },
    }
}

fn manifest(docs: &[Document]) -> Vec<Entry> {
    docs.iter()
        .map(|d| Entry {
            scope: d.scope,
            kind: d.kind,
            id: d.id.clone(),
            hash: d.source.content_hash.clone(),
        })
        .collect()
}

fn sync(retriever: &Retriever, docs: &[Document]) {
    retriever
        .sync(
            &manifest(docs),
            |entry| {
                docs.iter()
                    .find(|d| d.id == entry.id && d.kind == entry.kind && d.scope == entry.scope)
                    .cloned()
            },
            Instant::now() + Duration::from_secs(30),
        )
        .unwrap();
}

fn basis_vec(angles: &[(usize, f32)]) -> Vec<f32> {
    let mut v = vec![0.0f32; DIMENSIONS];
    for &(idx, weight) in angles {
        v[idx % DIMENSIONS] += weight;
    }
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}

struct MappingEmbedder {
    seen: Arc<Mutex<Vec<String>>>,
    rules: Vec<(String, Vec<f32>)>,
    fallback: Vec<f32>,
}

impl Embedder for MappingEmbedder {
    fn embed(
        &mut self,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, ycoding_core::resources::recall::error::Error> {
        self.seen.lock().unwrap().extend(texts.iter().cloned());
        Ok(texts
            .iter()
            .map(|text| {
                self.rules
                    .iter()
                    .find(|(needle, _)| text.contains(needle))
                    .map(|(_, vec)| vec.clone())
                    .unwrap_or_else(|| self.fallback.clone())
            })
            .collect())
    }
}

fn skill_catalog() -> Vec<Document> {
    let mut java = doc(
        Kind::Skill,
        "java-developer",
        "java-developer",
        "Implement, fix, test or review Java and Spring Boot services: bean wiring and component scanning, @Transactional rollback and proxy pitfalls, @ConfigurationProperties and profile binding, JPA entities and records, javax to jakarta migration, ProblemDetail errors, JUnit 5 and Spring slice tests. Use when a task touches Java source, pom.xml or Gradle builds, application.yml, or a Spring app that saves partial data, ignores a profile value or fails at startup. Not for Kotlin code (kotlin-developer), service-boundary design (system-architecture-design), SQL tuning (sql-best-practices) or reviewing a diff (code-reviewer).",
        "",
    );
    java.fields.keywords = [
        "java",
        "spring boot",
        "springframework",
        "jpa",
        "hibernate",
        "junit 5",
        "maven",
        "bean",
        "jakarta",
        "configurationproperties",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    let mut rust = doc(
        Kind::Skill,
        "rust-developer",
        "rust-developer",
        "Implement, fix, test or review Rust crates and Cargo workspaces: ownership and lifetime errors, Tokio tasks and cancellation. Use when a task touches Cargo.toml or a failing cargo test. Not for Ratatui UI (ratatui-tui-developer).",
        "",
    );
    rust.fields.keywords = ["rust", "cargo", "tokio", "clippy"]
        .into_iter()
        .map(str::to_owned)
        .collect();

    let mut sql = doc(
        Kind::Skill,
        "sql-best-practices",
        "sql-best-practices",
        "Write, review and diagnose PostgreSQL and MySQL SQL: query plans, EXPLAIN output, indexes, deadlocks and migrations. Use when a task shows SQL text or a slow query plan. Not for non-SQL stores.",
        "",
    );
    sql.fields.keywords = ["sql", "postgresql", "mysql", "explain", "deadlock"]
        .into_iter()
        .map(str::to_owned)
        .collect();

    let mut release = doc(
        Kind::Skill,
        "release-engineering",
        "release-engineering",
        "Build, repair and speed up CI and release pipelines on GitHub Actions or GitLab CI. Use when a pipeline is slow, flaky or a tag-based release must be set up. Not for Dockerfiles (docker-containerization).",
        "",
    );
    release.fields.keywords = ["github actions", "gitlab ci", "release tag", "merge queue"]
        .into_iter()
        .map(str::to_owned)
        .collect();

    let mut docs = vec![java, rust, sql, release];
    for i in 0..71 {
        let mut filler = doc(
            Kind::Skill,
            &format!("domain-skill-{i:02}"),
            &format!("domain-skill-{i:02}"),
            &format!(
                "Specialized workflow {i} for niche topic alpha{i} beta{i}. Use when working on alpha{i}."
            ),
            "",
        );
        filler.fields.keywords = vec![format!("alpha{i}"), format!("beta{i}")];
        docs.push(filler);
    }
    docs
}

#[test]
fn unrelated_version_prompt_does_not_recall_java_developer() {
    let retriever = Retriever::open(None, None, Calibration::default());
    let docs = skill_catalog();
    sync(&retriever, &docs);

    let result = retriever.search(&Query {
        text: "delegate to subagents use 5.6 sol fast from openai to handle member sessions".into(),
        kinds: vec![Kind::Skill],
        implicit: true,
        limit: 10,
        ..Query::default()
    });
    assert!(
        result.candidates.is_empty(),
        "expected empty recall for unrelated subagent prompt, got: {:?}",
        result
            .candidates
            .iter()
            .map(|c| (&c.id, c.method, c.reason, &c.scores))
            .collect::<Vec<_>>()
    );
}

#[test]
fn negative_routing_clause_does_not_trigger_wrong_skill() {
    let retriever = Retriever::open(None, None, Calibration::default());
    let docs = skill_catalog();
    sync(&retriever, &docs);

    let result = retriever.search(&Query {
        text: "kotlin code service-boundary design reviewing a diff".into(),
        kinds: vec![Kind::Skill],
        implicit: true,
        limit: 10,
        ..Query::default()
    });
    assert!(
        !result.candidates.iter().any(|c| c.id == "java-developer"),
        "java-developer matched its own 'Not for' exclusion clause: {:?}",
        result.candidates
    );
}

#[test]
fn multi_word_keyword_requires_full_phrase_not_stray_unigram() {
    let retriever = Retriever::open(None, None, Calibration::default());
    let docs = skill_catalog();
    sync(&retriever, &docs);

    for stray in [
        "boot up the test host",
        "check the queue depth",
        "bump to version 5",
    ] {
        let result = retriever.search(&Query {
            text: stray.into(),
            kinds: vec![Kind::Skill],
            implicit: true,
            limit: 10,
            ..Query::default()
        });
        assert!(
            result.candidates.is_empty(),
            "stray unigram query '{stray}' falsely recalled: {:?}",
            result.candidates
        );
    }

    let genuine = retriever.search(&Query {
        text: "fix Spring Boot @Transactional rollback in JPA service with junit 5".into(),
        kinds: vec![Kind::Skill],
        implicit: true,
        limit: 10,
        ..Query::default()
    });
    assert_eq!(
        genuine.candidates.first().map(|c| c.id.as_str()),
        Some("java-developer")
    );
}

#[test]
fn semantic_vetoes_implicit_bm25_false_positive_and_rejects_borderline_cosine() {
    let query_vec = basis_vec(&[(0, 1.0)]);
    let low_vec = basis_vec(&[(0, 0.25), (1, 0.9682)]);
    let borderline_vec = basis_vec(&[(0, 0.65), (2, 0.7599)]);
    let confirmed_vec = basis_vec(&[(0, 0.68), (3, 0.7332)]);
    let strong_vec = basis_vec(&[(0, 0.85), (4, 0.5268)]);

    let seen = Arc::new(Mutex::new(Vec::new()));
    let embedder = MappingEmbedder {
        seen: seen.clone(),
        rules: vec![
            ("lexical trap".into(), low_vec.clone()),
            ("borderline semantic".into(), borderline_vec.clone()),
            ("confirmed hybrid".into(), confirmed_vec.clone()),
            ("true paraphrase".into(), strong_vec.clone()),
            (QUERY_INSTRUCTION.into(), query_vec.clone()),
        ],
        fallback: basis_vec(&[(5, 1.0)]),
    };
    let semantic = Semantic::with_embedder(
        Config::new(std::path::PathBuf::new(), None),
        Box::new(embedder),
    );
    let docs = vec![
        doc(
            Kind::Concept,
            "lexical-trap",
            "Cobalt canary deployment",
            "lexical trap",
            "Cobalt canary deployment checklist for unrelated hardware.",
        ),
        doc(
            Kind::Concept,
            "borderline-sem",
            "Unrelated topic",
            "borderline semantic",
            "General engineering advice with weak cosine.",
        ),
        doc(
            Kind::Concept,
            "confirmed-hybrid",
            "Canary rollout guide",
            "confirmed hybrid",
            "Cobalt canary staged rollout verification procedure.",
        ),
        doc(
            Kind::Concept,
            "true-paraphrase",
            "Staged release verification",
            "true paraphrase",
            "Gradual traffic shifting validates a fresh build before full exposure.",
        ),
    ];

    let retriever = Retriever::open(None, Some(semantic.clone()), Calibration::default());
    sync(&retriever, &docs);
    let deadline = Instant::now() + Duration::from_secs(5);
    while semantic.pending() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }

    let result = retriever.search(&Query {
        text: "cobalt canary rollout".into(),
        kinds: vec![Kind::Concept],
        implicit: true,
        limit: 10,
        ..Query::default()
    });
    let ids: Vec<&str> = result.candidates.iter().map(|c| c.id.as_str()).collect();
    assert!(
        !ids.contains(&"lexical-trap"),
        "semantic should veto low-cosine lexical false positive, got: {ids:?}"
    );
    assert!(
        !ids.contains(&"borderline-sem"),
        "borderline 0.65 cosine should be rejected by calibrated floor, got: {ids:?}"
    );
    assert!(
        ids.contains(&"confirmed-hybrid"),
        "confirmed lexical+semantic hit should be kept, got: {ids:?}"
    );
    assert!(
        ids.contains(&"true-paraphrase"),
        "strong 0.85 semantic paraphrase should be preserved, got: {ids:?}"
    );
    let confirmed = result
        .candidates
        .iter()
        .find(|c| c.id == "confirmed-hybrid")
        .unwrap();
    assert_eq!(confirmed.method, Method::Rrf);
    assert_eq!(confirmed.reason, Reason::Fused);

    {
        let seen_texts = seen.lock().unwrap();
        assert!(seen_texts.iter().any(|t| t.starts_with(QUERY_INSTRUCTION)));
        assert!(
            seen_texts
                .iter()
                .filter(|t| t.contains("Cobalt canary rollout"))
                .all(|t| !t.starts_with(QUERY_INSTRUCTION)),
            "indexed passages must never receive the query instruction"
        );
    }
    let _ = semantic.query_vector(&format!("{QUERY_INSTRUCTION}already prefixed"));
    let seen_after = seen.lock().unwrap();
    let double = seen_after
        .iter()
        .filter(|t| t.contains("already prefixed"))
        .any(|t| t.matches(QUERY_INSTRUCTION).count() != 1);
    assert!(!double, "query instruction must be applied exactly once");
}

#[test]
fn long_markdown_tail_section_past_2000_chars_is_chunked_and_semantically_retrievable() {
    let query_vec = basis_vec(&[(0, 1.0)]);
    let filler_vec = basis_vec(&[(1, 1.0)]);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let embedder = MappingEmbedder {
        seen: seen.clone(),
        rules: vec![
            ("YCODING_TAIL_TOKEN".into(), query_vec.clone()),
            (QUERY_INSTRUCTION.into(), query_vec.clone()),
        ],
        fallback: filler_vec,
    };
    let semantic = Semantic::with_embedder(
        Config::new(std::path::PathBuf::new(), None),
        Box::new(embedder),
    );

    let mut body = String::from("# Runtime Architecture\n\n## Intro\n\n");
    for i in 0..40 {
        body.push_str(&format!(
            "Paragraph {i} explains general background details about local runtime coordination and state management without mentioning the tail configuration.\n\n"
        ));
    }
    body.push_str("## Secret Tail Config\n\n```toml\n# Not a heading comment\nYCODING_TAIL_TOKEN = 42\n```\n\nSet `YCODING_TAIL_TOKEN` when configuring strict retry caps.\n");
    assert!(
        body.len() > 3000,
        "test document must exceed old 2000-char truncation cap"
    );

    let docs = vec![doc(
        Kind::Concept,
        "runtime/long-guide",
        "Runtime Guide",
        "Complete architecture reference",
        &body,
    )];
    let retriever = Retriever::open(None, Some(semantic.clone()), Calibration::default());
    sync(&retriever, &docs);
    let deadline = Instant::now() + Duration::from_secs(5);
    while semantic.pending() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }

    let result = retriever.search(&Query {
        text: "strict retry cap setting".into(),
        kinds: vec![Kind::Concept],
        implicit: true,
        limit: 5,
        ..Query::default()
    });
    assert_eq!(
        result.candidates.first().map(|c| c.id.as_str()),
        Some("runtime/long-guide"),
        "tail section beyond 2000 chars must be embedded in its own chunk and retrieved semantically"
    );

    let seen_texts = seen.lock().unwrap();
    assert!(
        seen_texts
            .iter()
            .any(|t| t.contains("Secret Tail Config") && t.contains("YCODING_TAIL_TOKEN")),
        "tail chunk must include its heading hierarchy and code block"
    );
    assert!(
        !seen_texts
            .iter()
            .any(|t| t.contains("Not a heading comment >")),
        "comment inside fenced code block must not be parsed as a Markdown heading"
    );
}

#[test]
fn deprecated_or_superseded_document_never_outranks_active_authoritative_document() {
    let retriever = Retriever::open(
        None,
        None,
        Calibration {
            bm25_floor: 0.0,
            ..Calibration::default()
        },
    );
    let mut old = doc(
        Kind::Concept,
        "policy/old-auth",
        "OAuth token refresh policy",
        "OAuth token refresh policy",
        "OAuth token refresh policy OAuth token refresh policy OAuth token refresh policy.",
    );
    old.lifecycle.status = Status::Deprecated;
    old.lifecycle.superseded_by = Some("policy/current-auth".into());

    let current = doc(
        Kind::Concept,
        "policy/current-auth",
        "OAuth token refresh",
        "Current OAuth refresh rules",
        "OAuth token refresh uses rotating refresh tokens.",
    );

    sync(&retriever, &[old, current]);
    let result = retriever.search(&Query {
        text: "OAuth token refresh policy".into(),
        kinds: vec![Kind::Concept],
        limit: 5,
        ..Query::default()
    });
    assert_eq!(
        result.candidates.first().map(|c| c.id.as_str()),
        Some("policy/current-auth"),
        "active authoritative document must outrank deprecated/superseded document"
    );
}

#[test]
fn stale_embeddings_are_evicted_on_modify_and_delete_without_affecting_other_retrievers() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let embedder = MappingEmbedder {
        seen,
        rules: vec![],
        fallback: basis_vec(&[(0, 1.0)]),
    };
    let semantic = Semantic::with_embedder(
        Config::new(std::path::PathBuf::new(), None),
        Box::new(embedder),
    );
    let first = Retriever::open(None, Some(semantic.clone()), Calibration::default());
    let second = Retriever::open(None, Some(semantic.clone()), Calibration::default());

    let doc_a = doc(Kind::Concept, "a", "Alpha", "", "Alpha unique content v1.");
    let doc_b = doc(Kind::Concept, "b", "Beta", "", "Beta unique content v1.");
    sync(&first, std::slice::from_ref(&doc_a));
    sync(&second, std::slice::from_ref(&doc_b));
    let deadline = Instant::now() + Duration::from_secs(5);
    while semantic.pending() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let before_count = semantic.cache().len();
    assert!(before_count >= 2);

    let doc_a_v2 = doc(
        Kind::Concept,
        "a",
        "Alpha",
        "",
        "Alpha completely rewritten v2.",
    );
    sync(&first, std::slice::from_ref(&doc_a_v2));
    while semantic.pending() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        semantic.cache().len(),
        before_count,
        "stale v1 embedding should be evicted when replaced by v2"
    );

    sync(&first, &[]);
    assert!(
        semantic.cache().len() < before_count && !semantic.cache().is_empty(),
        "deleted document embeddings must be evicted while keeping other retriever's vectors, len={}",
        semantic.cache().len()
    );
    let _ = HashMap::<String, usize>::new();
}

#[test]
fn late_embeddings_do_not_outlive_their_last_document_or_retriever() {
    use std::sync::mpsc;
    struct Paused {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }
    impl Embedder for Paused {
        fn embed(
            &mut self,
            texts: &[String],
        ) -> Result<Vec<Vec<f32>>, ycoding_core::resources::recall::error::Error> {
            self.entered.send(()).unwrap();
            self.release.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(vec![basis_vec(&[(0, 1.0)]); texts.len()])
        }
    }
    let (entered, started) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    let semantic = Semantic::with_embedder(
        Config::new(std::path::PathBuf::new(), None),
        Box::new(Paused { entered, release }),
    );
    let open = || Retriever::open(None, Some(semantic.clone()), Calibration::default());
    let document = doc(Kind::Concept, "lease", "Lease", "", "One active writer.");
    let begin = |retriever: &Retriever| {
        sync(retriever, std::slice::from_ref(&document));
        started.recv_timeout(Duration::from_secs(10)).unwrap();
    };
    let settle = || {
        resume.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while semantic.pending() != 0 {
            assert!(Instant::now() < deadline, "the embedding did not settle");
            std::thread::park_timeout(Duration::from_millis(10));
        }
    };
    let first = open();
    begin(&first);
    sync(&first, &[]);
    settle();
    assert!(
        semantic.cache().is_empty(),
        "deleted chunk was restored by late inference"
    );
    begin(&first);
    let other = open();
    sync(&other, std::slice::from_ref(&document));
    drop(first);
    settle();
    assert_eq!(semantic.cache().len(), 1);
    drop(other);
    assert!(semantic.cache().is_empty());
    let last = open();
    begin(&last);
    drop(last);
    settle();
    assert!(
        semantic.cache().is_empty(),
        "closed retriever repopulated its cache"
    );
}
