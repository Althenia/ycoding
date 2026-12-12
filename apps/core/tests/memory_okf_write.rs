use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
};
use ycoding_core::resources::memory::{
    Error, Limits, Options, Repository, Scope, Service,
    experience::{Evidence, Experience, Outcome},
    format, okf, templates,
};

const START: i64 = 1_795_000_000;

struct Fixture {
    path: PathBuf,
    clock: Arc<AtomicI64>,
    store: Service,
}
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "ycoding-okf-write-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let path = fs::canonicalize(path).unwrap();
        fs::create_dir_all(path.join("workspace/.git")).unwrap();
        let clock = Arc::new(AtomicI64::new(START));
        let reading = clock.clone();
        let store = Service::with_clock(
            Options {
                directory: path.join("workspace"),
                home: path.clone(),
                data: path.join("data"),
                repository: Some(Repository {
                    directory: path.join("workspace"),
                    common_directory: path.join("workspace/.git"),
                    worktrees: vec![path.join("workspace")],
                }),
                limits: Limits::default(),
            },
            Box::new(move || {
                chrono::DateTime::from_timestamp(reading.load(Ordering::Relaxed), 0).unwrap()
            }),
        )
        .unwrap();
        Self { path, clock, store }
    }
    fn advance(&self, seconds: i64) {
        self.clock.fetch_add(seconds, Ordering::Relaxed);
    }
    async fn write(&self, id: &str, content: &str, digest: Option<&str>) -> Result<String, Error> {
        self.store
            .write_managed(Scope::Repository, id, content, digest, false)
            .await
            .map(|result| result.digest)
    }
    async fn write_reviewed(&self, id: &str, content: &str) -> String {
        self.store
            .write_managed(Scope::Repository, id, content, None, true)
            .await
            .unwrap()
            .digest
    }
    fn read(&self, id: &str) -> (String, String) {
        let read = self.store.read(Scope::Repository, id).unwrap();
        (read.content, read.digest)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.path).unwrap();
    }
}

fn complete(body: &str) -> String {
    format!(
        "---\ntype: Decision\ntitle: Pin the build image\ndescription: The build image is pinned to a digest.\ntags: [build, ci]\nsources:\n  - id: s1\n    resource: repo:///docs/build.md\n    title: Build guide\nverified: []\n---\n# Decision\n\n{body}[^s1]\n\n[^s1]: Build guide\n"
    )
}
fn with_body(body: &str) -> String {
    format!(
        "---\ntype: Decision\ntitle: Pin the build image\ndescription: The build image is pinned to a digest.\ntags: [build, ci]\nsources:\n  - id: s1\n    resource: repo:///docs/build.md\n    title: Build guide\nverified: []\n---\n{body}"
    )
}
fn line(content: &str, key: &str) -> String {
    content
        .lines()
        .find(|line| line.starts_with(&format!("{key}:")))
        .unwrap_or_default()
        .to_owned()
}
fn reason(error: Error) -> String {
    match error {
        Error::Incomplete(_) => error.to_string(),
        other => panic!("expected an explicit rejection, got {other:?}"),
    }
}

#[compio::test]
async fn template_generated_concept_carries_empty_verified_and_lifecycle_stamp() {
    let f = Fixture::new();
    let template = templates::by_kind("fact").unwrap();
    f.write("facts/template", &templates::skeleton(template), None)
        .await
        .unwrap();
    let (content, _) = f.read("facts/template");
    assert_eq!(line(&content, "verified"), "verified: []");
    let concept = format::parse(
        "facts/template",
        &content,
        chrono::DateTime::from_timestamp(START, 0).unwrap(),
    )
    .unwrap();
    let generated = concept.summary.meta.generated.clone().unwrap();
    assert!(generated.by.starts_with("ycoding/"));
    assert_eq!(generated.at.unwrap().timestamp(), START);
    assert!(concept.summary.meta.verified.is_empty());
    assert!(!concept.summary.meta.tags.is_empty());
    assert!(!concept.summary.meta.sources.is_empty());
}

#[compio::test]
async fn new_write_is_refused_without_a_body() {
    let f = Fixture::new();
    let content = complete("Pin the image.").replace(
        "# Decision\n\nPin the image.[^s1]\n\n[^s1]: Build guide\n",
        "",
    );
    let message = reason(f.write("build/body", &content, None).await.unwrap_err());
    assert!(message.contains("body"), "{message}");
    assert!(f.store.read(Scope::Repository, "build/body").is_err());
}

#[compio::test]
async fn new_write_is_refused_without_provenance() {
    let f = Fixture::new();
    let content = complete("Pin the image.").replace(
        "sources:\n  - id: s1\n    resource: repo:///docs/build.md\n    title: Build guide\n",
        "",
    );
    let message = reason(
        f.write("build/provenance", &content, None)
            .await
            .unwrap_err(),
    );
    assert!(message.contains("source"), "{message}");
}

#[compio::test]
async fn new_write_is_refused_without_an_explicit_verified_state() {
    let f = Fixture::new();
    let content = complete("Pin the image.").replace("verified: []\n", "");
    let message = reason(f.write("build/verified", &content, None).await.unwrap_err());
    assert!(message.contains("verified"), "{message}");
}

#[compio::test]
async fn new_write_is_refused_without_tags() {
    let f = Fixture::new();
    for tags in ["", "tags: []\n"] {
        let content = complete("Pin the image.").replace("tags: [build, ci]\n", tags);
        let message = reason(f.write("build/tags", &content, None).await.unwrap_err());
        assert!(message.contains("tags"), "{message}");
    }
}

#[compio::test]
async fn rendered_experience_carries_verified_and_derived_trust() {
    let f = Fixture::new();
    let experience = Experience {
        cue: "Build fails after a base image bump".into(),
        lesson: "Pin the base image to a digest".into(),
        applicability: "Container builds".into(),
        outcome: Outcome::Success,
        confidence: 0.5,
        evidence: vec![Evidence {
            resource: "repo:///docs/build.md".into(),
            title: "Build guide".into(),
        }],
        harness_change: None,
        tags: vec![],
    };
    f.store
        .record_experience(Scope::Repository, "experiences/pin", &experience, None)
        .await
        .unwrap();
    let (content, _) = f.read("experiences/pin");
    assert_eq!(line(&content, "verified"), "verified: []");
    let concept = format::parse(
        "experiences/pin",
        &content,
        chrono::DateTime::from_timestamp(START, 0).unwrap(),
    )
    .unwrap();
    let generated = concept.summary.meta.generated.clone().unwrap();
    assert!(generated.by.starts_with("ycoding/"));
    assert_eq!(generated.at.unwrap().timestamp(), START);
    assert!(concept.summary.meta.verified.is_empty());
    assert_eq!(concept.summary.meta.trust(), okf::Trust::Unverified);
}

async fn reviewed(f: &Fixture, id: &str, body: &str) -> (String, String) {
    let content = complete(body).replace(
        "verified: []",
        "verified: [{by: 'human:reviewer', at: '2026-11-01T00:00:00Z'}]",
    );
    f.write_reviewed(id, &content).await;
    f.read(id)
}

#[compio::test]
async fn formatting_only_repair_keeps_generated_byte_for_byte() {
    let f = Fixture::new();
    let (before, digest) = reviewed(&f, "build/format", "Pin the image.").await;
    f.advance(3600);
    let repaired = before
        .replace("tags: [build, ci]", "tags:\n  - build\n  - ci")
        .replace("# Decision\n\n", "# Decision   \n\n\n")
        .replace("\n\n[^s1]", "\n\n\n[^s1]");
    assert_ne!(repaired, before);
    f.write("build/format", &repaired, Some(&digest))
        .await
        .unwrap();
    let (after, _) = f.read("build/format");
    assert_eq!(line(&after, "generated"), line(&before, "generated"));
    assert_eq!(line(&after, "verified"), line(&before, "verified"));
}

#[compio::test]
async fn link_only_repair_keeps_generated_byte_for_byte() {
    let f = Fixture::new();
    let (before, digest) = reviewed(
        &f,
        "build/links",
        "Pin the image per [the guide](old/guide.md).",
    )
    .await;
    f.advance(3600);
    let repaired = before.replace("old/guide.md", "guides/build.md");
    assert_ne!(repaired, before);
    f.write("build/links", &repaired, Some(&digest))
        .await
        .unwrap();
    let (after, _) = f.read("build/links");
    assert!(after.contains("guides/build.md"));
    assert_eq!(line(&after, "generated"), line(&before, "generated"));
    assert_eq!(line(&after, "verified"), line(&before, "verified"));
}

#[compio::test]
async fn content_edit_refreshes_generated_and_keeps_earlier_verified_entries() {
    let f = Fixture::new();
    let (before, digest) = reviewed(&f, "build/content", "Pin the image.").await;
    f.advance(3600);
    let edited = before.replace("Pin the image.", "Pin the image and the toolchain.");
    f.write("build/content", &edited, Some(&digest))
        .await
        .unwrap();
    let (after, _) = f.read("build/content");
    assert!(after.contains("and the toolchain"));
    assert_ne!(line(&after, "generated"), line(&before, "generated"));
    let concept = format::parse(
        "build/content",
        &after,
        chrono::DateTime::from_timestamp(START + 3600, 0).unwrap(),
    )
    .unwrap();
    assert_eq!(
        concept
            .summary
            .meta
            .generated
            .clone()
            .unwrap()
            .at
            .unwrap()
            .timestamp(),
        START + 3600
    );
    assert_eq!(line(&after, "verified"), line(&before, "verified"));
}

#[compio::test]
async fn external_type_only_concept_still_loads_and_is_flagged() {
    let f = Fixture::new();
    let root = f.store.status(Scope::Repository).unwrap().root;
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("external.md"), "---\ntype: Note\n---\n").unwrap();
    let list = f.store.list(Scope::Repository, None, None).unwrap();
    assert!(list.concepts.iter().any(|item| item.id == "external"));
    let review = f.store.review(Scope::Repository).unwrap();
    assert!(
        review
            .flagged
            .iter()
            .any(|(summary, reasons)| summary.id == "external" && !reasons.is_empty())
    );
}

#[compio::test]
async fn plain_write_still_accepts_a_type_only_concept() {
    let f = Fixture::new();
    f.store
        .write(
            Scope::Repository,
            "plain",
            "---\ntype: Note\n---\n",
            None,
            false,
        )
        .await
        .unwrap();
    assert!(f.store.read(Scope::Repository, "plain").is_ok());
}

#[compio::test]
async fn meaningful_managed_edit_of_a_type_only_concept_is_refused() {
    let f = Fixture::new();
    f.store
        .write(
            Scope::Repository,
            "plain",
            "---\ntype: Note\n---\nBody.\n",
            None,
            false,
        )
        .await
        .unwrap();
    let (before, digest) = f.read("plain");
    let message = reason(
        f.write(
            "plain",
            &before.replace("Body.", "Longer body."),
            Some(&digest),
        )
        .await
        .unwrap_err(),
    );
    assert!(message.contains("sources"), "{message}");
}

async fn refused_citation(body: &str, expected: &str) {
    let f = Fixture::new();
    let message = reason(
        f.write("build/cite", &with_body(body), None)
            .await
            .unwrap_err(),
    );
    assert!(message.contains(expected), "{message}");
    assert!(f.store.read(Scope::Repository, "build/cite").is_err());
}

#[compio::test]
async fn declared_source_that_no_claim_cites_is_refused_by_id() {
    refused_citation("Pin the image.\n", "source s1 is never cited").await;
}

#[compio::test]
async fn footnote_without_a_declared_source_is_refused_by_id() {
    refused_citation(
        "Pin the image.[^s1] Use digests.[^ghost]\n\n[^s1]: Build guide\n",
        "[^ghost] has no matching source",
    )
    .await;
}

#[compio::test]
async fn footnote_definition_line_alone_does_not_cite_a_source() {
    refused_citation(
        "Pin the image.\n\n[^s1]: Build guide\n",
        "source s1 is never cited",
    )
    .await;
}

#[compio::test]
async fn escaped_footnote_token_does_not_cite_a_source() {
    refused_citation(
        "Pin the image.\\[^s1]\n\n[^s1]: Build guide\n",
        "source s1 is never cited",
    )
    .await;
}

#[compio::test]
async fn inline_code_footnote_token_does_not_cite_a_source() {
    refused_citation(
        "Pin the image with the `[^s1]` syntax.\n\n[^s1]: Build guide\n",
        "source s1 is never cited",
    )
    .await;
}

#[compio::test]
async fn fenced_block_footnote_token_does_not_cite_a_source() {
    refused_citation(
        "Pin the image.\n\n```\nclaim[^s1]\n```\n\n[^s1]: Build guide\n",
        "source s1 is never cited",
    )
    .await;
}

#[compio::test]
async fn bare_footnote_token_without_a_prose_claim_does_not_cite_a_source() {
    refused_citation(
        "Pin the image.\n\n[^s1]\n\n[^s1]: Build guide\n",
        "source s1 is never cited",
    )
    .await;
}

#[compio::test]
async fn every_source_cited_by_a_prose_claim_is_accepted() {
    let f = Fixture::new();
    f.write(
        "build/cite",
        &with_body(
            "Pin the image.[^s1] Pin it again.[^s1]\n\n```\n[^other]\n```\n\n[^s1]: Build guide\n",
        ),
        None,
    )
    .await
    .unwrap();
}

#[compio::test]
async fn unchanged_rewrite_omitting_reviewed_verification_keeps_the_digest() {
    let f = Fixture::new();
    let (before, digest) = reviewed(&f, "build/unchanged", "Pin the image.").await;
    f.advance(3600);
    let omitted = before
        .lines()
        .filter(|line| !line.starts_with("verified:") && !line.starts_with("generated:"))
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    let result = f
        .store
        .write_managed(
            Scope::Repository,
            "build/unchanged",
            &omitted,
            Some(&digest),
            false,
        )
        .await
        .unwrap();
    assert_eq!(result.digest, digest);
    assert_eq!(f.read("build/unchanged").0, before);
}

#[compio::test]
async fn unchanged_rewrite_omitting_an_empty_verified_list_keeps_the_digest() {
    let f = Fixture::new();
    let digest = f
        .write("build/empty", &complete("Pin the image."), None)
        .await
        .unwrap();
    let (before, _) = f.read("build/empty");
    f.advance(3600);
    let omitted = before
        .lines()
        .filter(|line| !line.starts_with("verified:") && !line.starts_with("generated:"))
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    let result = f
        .store
        .write_managed(
            Scope::Repository,
            "build/empty",
            &omitted,
            Some(&digest),
            false,
        )
        .await
        .unwrap();
    assert_eq!(result.digest, digest);
    assert_eq!(f.read("build/empty").0, before);
}
