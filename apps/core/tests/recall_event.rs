pub mod filesystem_fixture;

use ycoding_core::resources::{
    memory::{Limits, Options, Repository, Scope, Search, SearchResult, Service},
    recall::event::{Event, Failure, Kind, Lesson, NormalizedError, Reason},
};
use ycoding_schema::session;

fn failed(path: &str, text: &str) -> Event {
    Event {
        session: session::Id::new("ses_event").unwrap(),
        agent: "build".into(),
        call: "call_event".into(),
        tool: "shell".into(),
        kind: Kind::ToolFailure,
        paths: vec![path.into()],
        failure: Some(Failure {
            text: text.into(),
            error: NormalizedError::of(text).unwrap(),
        }),
    }
}

#[test]
fn the_same_error_in_another_file_brings_the_lesson() {
    let lesson = Lesson {
        id: "lesson".into(),
        revision: "1".into(),
        title: "Writer lock".into(),
        text: "Use the single writer.".into(),
        tool: Some("shell".into()),
        error: NormalizedError::of("error: database is locked at /tmp/a/first.db:12"),
        path: Some("apps/first.rs".into()),
        withheld: false,
    };
    let hit = lesson
        .matches(&failed(
            "apps/second.rs",
            "error: database is locked at /tmp/b/second.db:40",
        ))
        .unwrap();
    assert_eq!((hit.reason, hit.same_path), (Reason::ToolError, false));
    assert!(
        lesson
            .matches(&failed("apps/first.rs", "error: permission denied"))
            .is_none()
    );
}

fn repository(root: &std::path::Path) -> Service {
    let git = root.join(".git");
    std::fs::create_dir(&git).unwrap();
    Service::new(Options {
        home: root.to_owned(),
        data: root.join("data"),
        directory: root.to_owned(),
        repository: Some(Repository {
            directory: root.to_owned(),
            common_directory: git,
            worktrees: vec![root.to_owned()],
        }),
        limits: Limits::default(),
    })
    .unwrap()
}

#[compio::test]
async fn a_touched_path_brings_its_memory_and_later_use_is_remembered_only_when_named() {
    let root = filesystem_fixture::Fixture::new();
    let memory = repository(&root.0);
    memory
        .write(
            Scope::Repository,
            "facts/writer",
            "---\ntype: Fact\nidentifiers: [apps/store/writer.rs]\n---\nOne writer thread.\n",
            None,
            false,
        )
        .await
        .unwrap();
    let state = memory.status(Scope::Repository).unwrap();
    let read = |path: &str| Event {
        kind: Kind::FileRead,
        tool: "read".into(),
        failure: None,
        ..failed(path, "error: unused")
    };
    let hits = memory
        .event_at(&state, &read("/work/apps/store/writer.rs"))
        .unwrap();
    assert_eq!(
        hits.iter()
            .map(|hit| (hit.summary.id.as_str(), hit.tool_error))
            .collect::<Vec<_>>(),
        [("facts/writer", false)]
    );
    assert!(
        memory
            .event_at(&state, &read("apps/store/reader.rs"))
            .unwrap()
            .is_empty()
    );
    let ids = ["facts/writer".to_owned()];
    memory
        .mark_used(&state, &ids, "an unrelated reply")
        .unwrap();
    assert!(memory.recently_used(&state).is_empty());
    memory
        .mark_used(&state, &ids, "I followed facts/writer here.")
        .unwrap();
    assert!(memory.recently_used(&state).contains("facts/writer"));
}

#[compio::test]
async fn a_prompt_up_to_1024_units_is_searched_whole() {
    let root = filesystem_fixture::Fixture::new();
    let memory = repository(&root.0);
    for (id, text) in [
        ("facts/writer", "One writer thread holds the store lock."),
        ("facts/reader", "Readers use a snapshot of the store."),
    ] {
        memory
            .write(
                Scope::Repository,
                id,
                &format!("---\ntype: Fact\ndescription: {text}\n---\n{text}\n"),
                None,
                false,
            )
            .await
            .unwrap();
    }
    let state = memory.status(Scope::Repository).unwrap();
    let line = "the writer thread keeps the store lock while it commits.\n";
    let mut prompt = line.repeat(1024 / line.len());
    prompt.push_str(&"x".repeat(1024 - prompt.len()));
    assert_eq!(prompt.encode_utf16().count(), 1024);
    let ranked = |result: SearchResult| {
        result
            .hits
            .into_iter()
            .map(|hit| (hit.summary.id, hit.score.to_bits()))
            .collect::<Vec<_>>()
    };
    let whole = ranked(
        memory
            .search_at(
                &state,
                Search {
                    query: &prompt,
                    limit: Some(5),
                    type_: None,
                    tag: None,
                },
            )
            .unwrap(),
    );
    assert!(!whole.is_empty());
    assert_eq!(ranked(memory.recall_at(&state, &prompt).unwrap()), whole);
}

#[compio::test]
async fn warm_search_revision_and_event_batches_follow_disk_without_reparsing_the_collection() {
    use std::fs;
    let root = filesystem_fixture::Fixture::new();
    let memory = repository(&root.0);
    let state = memory.status(Scope::Repository).unwrap();
    fs::create_dir_all(state.root.join("facts")).unwrap();
    let concept = |name: &str| {
        format!(
            "---\ntype: Fact\ntitle: {name}\nidentifiers: [src/{name}.rs]\n---\n{name} contract.\n"
        )
    };
    let target = state.root.join("facts/one.md");
    fs::write(&target, concept("amber")).unwrap();
    fs::write(state.root.join("facts/two.md"), concept("birch")).unwrap();
    let event = |name: &str| Event {
        kind: Kind::FileRead,
        failure: None,
        tool: "read".into(),
        ..failed(&format!("src/{name}.rs"), "unused")
    };
    let events = [event("birch"), event("amber"), event("birch")];
    let revision = memory.revision_at(&state).unwrap();
    assert_eq!(
        memory.recall_at(&state, "amber").unwrap().hits[0]
            .summary
            .id,
        "facts/one"
    );
    let cold = memory.retrieval_work(Scope::Repository);
    assert_eq!(cold.parsed, 2);
    for _ in 0..3 {
        assert_eq!(memory.revision_at(&state).unwrap(), revision);
        assert_eq!(
            memory.recall_at(&state, "birch").unwrap().hits[0]
                .summary
                .id,
            "facts/two"
        );
        let hits = memory.events_at(&state, &events).unwrap();
        assert_eq!(
            hits.iter()
                .map(|group| group[0].summary.id.as_str())
                .collect::<Vec<_>>(),
            ["facts/two", "facts/one", "facts/two"]
        );
    }
    let warm = memory.retrieval_work(Scope::Repository);
    assert_eq!(
        (warm.scans, warm.parsed, warm.syncs, warm.projected),
        (cold.scans, cold.parsed, cold.syncs, cold.projected)
    );
    assert!(warm.hits > cold.hits);
    fs::write(&target, concept("cedar")).unwrap();
    assert!(memory.event_at(&state, &event("amber")).unwrap().is_empty());
    assert_ne!(memory.revision_at(&state).unwrap(), revision);
    assert_eq!(
        memory.recall_at(&state, "cedar").unwrap().hits[0]
            .summary
            .id,
        "facts/one"
    );
    let edited = memory.retrieval_work(Scope::Repository);
    assert_eq!(edited.parsed - warm.parsed, 1);
    assert_eq!(edited.projected - warm.projected, 1);
    let replacement = state.root.join(".replacement");
    fs::write(&replacement, concept("delta")).unwrap();
    fs::rename(replacement, &target).unwrap();
    assert_eq!(memory.event_at(&state, &event("delta")).unwrap().len(), 1);
    fs::rename(&target, state.root.join("facts/final.md")).unwrap();
    assert_eq!(
        memory.recall_at(&state, "delta").unwrap().hits[0]
            .summary
            .id,
        "facts/final"
    );
    fs::remove_file(state.root.join("facts/final.md")).unwrap();
    assert!(memory.event_at(&state, &event("delta")).unwrap().is_empty());
    assert!(memory.recall_at(&state, "delta").unwrap().hits.is_empty());
}

#[compio::test]
async fn time_alone_expires_event_matches_and_changes_the_continuation_key() {
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };
    let root = filesystem_fixture::Fixture::new();
    let git = root.0.join(".git");
    std::fs::create_dir(&git).unwrap();
    let time = Arc::new(AtomicI64::new(1_893_455_999));
    let clock = time.clone();
    let memory = Service::with_clock(
        Options {
            directory: root.0.clone(),
            home: root.0.clone(),
            data: root.0.join("data"),
            repository: Some(Repository {
                directory: root.0.clone(),
                common_directory: git,
                worktrees: vec![root.0.clone()],
            }),
            limits: Limits::default(),
        },
        Box::new(move || {
            chrono::DateTime::from_timestamp(clock.load(Ordering::SeqCst), 0).unwrap()
        }),
    )
    .unwrap();
    let state = memory.status(Scope::Repository).unwrap();
    std::fs::create_dir_all(&state.root).unwrap();
    std::fs::write(state.root.join("diagnostic.md"),"---\ntype: Fact\nstale_after: '2030-01-01T00:00:00Z'\nx-ycoding-symptom: 'error: lease revoked'\n---\nShort lease.").unwrap();
    let event = failed("src/store.rs", "error: lease revoked");
    let before = memory.revision_at(&state).unwrap();
    assert_eq!(memory.event_at(&state, &event).unwrap().len(), 1);
    assert!(
        memory
            .event_at(&state, &failed("src/store.rs", "error: lease revokedness"))
            .unwrap()
            .is_empty()
    );
    time.fetch_add(1, Ordering::SeqCst);
    assert!(memory.event_at(&state, &event).unwrap().is_empty());
    assert_ne!(memory.revision_at(&state).unwrap(), before);
}
