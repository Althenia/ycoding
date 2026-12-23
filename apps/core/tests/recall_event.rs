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
