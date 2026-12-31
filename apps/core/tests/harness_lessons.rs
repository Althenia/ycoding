#[path = "session_flow_support/mod.rs"]
#[allow(dead_code)]
mod flow;
#[path = "support/legacy_lessons.rs"]
mod legacy_lessons;

#[allow(dead_code)]
mod tool_fixture {
    include!("tool_fixture.rs");
}
use flow::{Root, TEXT, admit, file_store, registry, server, tool_reply};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    event_feed::Feed,
    harness::{Arm, Draft, Engine, Kind as Contrast, Ledger, State, Trigger, signal},
    resources::{
        agent,
        domain_state::DomainState,
        memory,
        recall::event::{
            Delivery, Event, Failure, Kind, LessonScope, Lessons, NormalizedError, Reason,
            Transport,
        },
    },
    session::{
        harness_events::Emitter,
        harness_reflector,
        helper_generation::{Dependencies, Generate, Generation, Request},
        run_coordinator::Coordinator,
        runner::{WallClock, harness_hooks::Hooks},
        store::Service as Sessions,
    },
    tools::{
        policy::{Authority, Publisher, helper::Role, permissions::Permissions},
        registry::{DynamicTool, Failure as ToolFailure, Options, Registry},
    },
};
use ycoding_schema::{
    DomainDecode, JsonValue, parse_json, project_id::ProjectId, session, session_message::Info,
    stringify_json,
};
use ycoding_store::Store;

const DAY: i64 = 24 * 60 * 60 * 1000;
const COMPILE_ERROR: &str = "error: no such command: `tset`";

mod telemetry_ledger {
    use super::{
        Arm, Delivery, Draft, Event, Failure, Kind, Ledger, NormalizedError, Root, State, session,
    };
    use ring::rand::{SecureRandom, SystemRandom};
    use std::path::Path;
    use ycoding_core::{
        platform::{git, worktree},
        resources::recall::event::{Exclusion, Lesson, LessonScope, Lessons, Transport},
        tools::builtin::read_filesystem::{Page, ReadError, read},
    };

    fn owner() -> session::Id {
        let mut entropy = [0; 14];
        SystemRandom::new().fill(&mut entropy).unwrap();
        session::Id::create(
            &mut ycoding_schema::identifier::Generator::default(),
            chrono::Utc::now().timestamp_millis() as f64,
            entropy,
        )
        .unwrap()
    }

    fn manifest_read(session: &session::Id) -> (Event, Draft) {
        manifest_page(session, "apps/core/Cargo.toml", "[package]")
    }

    fn manifest_page(session: &session::Id, name: &str, section: &str) -> (Event, Draft) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(name);
        let offset = std::fs::read_to_string(&path).unwrap().lines().count() + 1;
        let page = |offset| Page {
            offset: Some(offset),
            limit: Some(1),
        };
        let error = read(&path, name, page(offset)).unwrap_err();
        assert!(matches!(error, ReadError::Offset(at) if at == offset));
        let text = error.to_string();
        let error = NormalizedError::of(&text).unwrap();
        let first = read(&path, name, page(1)).unwrap();
        assert!(ycoding_schema::stringify_json(&first).contains(section));
        let event = Event {
            session: session.clone(),
            agent: "build".into(),
            call: owner().as_lossless().to_utf8().unwrap(),
            tool: "read".into(),
            kind: Kind::ToolFailure,
            paths: vec![name.into()],
            failure: Some(Failure {
                text,
                error: error.clone(),
            }),
        };
        let draft = Draft {
            cue: "Read offset exceeds manifest length".into(),
            lesson: "Read the package header at offset 1.".into(),
            tool: Some(event.tool.clone()),
            error: Some(error),
            path: Some(name.into()),
        };
        (event, draft)
    }

    #[test]
    fn repeated_record_in_the_same_session_is_not_independent_evidence() {
        let root = Root::new();
        let ledger = Ledger::new(root.0.join("harness"));
        let session = owner();
        let (_, draft) = manifest_read(&session);
        let source = session.as_lossless().as_str().unwrap();
        let id = ledger.record(source, &draft).unwrap();
        assert_eq!(id, ledger.record(source, &draft).unwrap());
        let entries = ledger.lessons().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!((entries[0].state, entries[0].seen), (State::Candidate, 1));
    }

    #[test]
    fn reopening_the_source_cannot_activate_its_own_lesson() {
        let root = Root::new();
        let directory = root.0.join("harness");
        let session = owner();
        let (event, draft) = manifest_read(&session);
        Ledger::new(&directory)
            .record(session.as_lossless().as_str().unwrap(), &draft)
            .unwrap();
        let reopened = Ledger::new(&directory);
        assert!(reopened.offer(&event).unwrap().is_empty());
        let status = reopened.status().unwrap();
        assert_eq!((status.candidate, status.active), (1, 0));
        assert_eq!(
            (status.delivered, status.withheld),
            (Arm::default(), Arm::default())
        );
    }

    #[test]
    fn no_observations_cannot_establish_improvement_by_count() {
        let root = Root::new();
        let ledger = Ledger::new(root.0.join("harness"));
        let status = ledger.status().unwrap();
        assert!(status.claim().contains("insufficient evidence"));
        assert!(!root.0.join("harness").exists());
    }

    pub(super) fn repository() -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repository = git::Service::new(1024 * 1024)
            .discover(path)
            .unwrap()
            .unwrap();
        worktree::repository_key(&repository, "harness", path).unwrap()
    }

    fn fitting(lesson: &Lesson, event: &Event) -> Delivery {
        Delivery {
            id: lesson.id.clone(),
            revision: lesson.revision.clone(),
            reason: lesson.matches(event).unwrap().reason,
            withheld: false,
        }
    }

    fn read_header(session: &session::Id, relative: &str) -> Event {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let data = read(
            &root.join(relative),
            relative,
            Page {
                offset: Some(1),
                limit: Some(1),
            },
        )
        .unwrap();
        let section = if relative == "Cargo.toml" {
            "[workspace]"
        } else {
            "[package]"
        };
        assert!(ycoding_schema::stringify_json(&data).contains(section));
        Event {
            session: session.clone(),
            agent: "build".into(),
            call: owner().as_lossless().to_utf8().unwrap(),
            tool: "read".into(),
            kind: Kind::FileRead,
            paths: vec![relative.into()],
            failure: None,
        }
    }

    #[compio::test]
    async fn one_family_assignment_survives_reread_and_replay_without_a_send() {
        let root = Root::new();
        let repository = repository();
        let directory = root
            .0
            .join("repositories")
            .join(&repository)
            .join("harness");
        let ledger = Ledger::new(&directory);
        let source = owner();
        let (_, draft) = manifest_read(&source);
        ledger
            .record(source.as_lossless().as_str().unwrap(), &draft)
            .unwrap();
        super::legacy_lessons::previously_active(&directory);
        let family = owner();
        let child = owner();
        let (first, _) = manifest_read(&family);
        let (second, _) = manifest_read(&child);
        let scope = LessonScope {
            repository: &repository,
            family: &family,
            session: &family,
        };
        let child_scope = LessonScope {
            session: &child,
            ..scope
        };
        let lessons = ledger.eligible(scope, &first).await;
        assert_eq!(lessons.len(), 1);
        assert!(!lessons[0].withheld);
        assert_eq!(ledger.comparison().unwrap().eligible, 0);
        let selection = [fitting(&lessons[0], &first)];
        let (a, b) = futures_util::join!(
            ledger.assign(scope, &first, &selection),
            ledger.assign(child_scope, &second, &selection)
        );
        assert_eq!(a.len(), 1);
        assert_eq!(a, b);
        let ledger = Ledger::new(&directory);
        assert_eq!(ledger.assign(scope, &first, &selection).await, a);
        let item = &a[0];
        let (_, replayed) = Lessons::restore(&ledger, scope, &item.id, &item.revision)
            .await
            .unwrap();
        assert_eq!(replayed, *item);
        let comparison = ledger.comparison().unwrap();
        assert_eq!(comparison.eligible, 1);
        assert_eq!(
            comparison.offered.families + comparison.withheld.families,
            1
        );
        let arm = if item.withheld {
            comparison.withheld
        } else {
            comparison.offered
        };
        assert_eq!(
            (
                arm.assignments,
                arm.pending,
                arm.attempted,
                arm.confirmed,
                arm.delivered
            ),
            (1, 1, 0, 0, 0)
        );
        let stored = std::fs::read_to_string(directory.join("lessons.json")).unwrap();
        let facts = std::fs::read_to_string(directory.join("trials-v2.json")).unwrap();
        for session in [&source, &family, &child] {
            let id = session.as_lossless().as_str().unwrap();
            assert!(!stored.contains(id));
            assert!(!facts.contains(id));
        }
        for text in [
            &first.call,
            &second.call,
            &draft.cue,
            &draft.lesson,
            &repository,
            &first.paths[0],
            &first.failure.as_ref().unwrap().text,
        ] {
            assert!(!facts.contains(text));
        }
        assert!(
            ledger
                .record(family.as_lossless().as_str().unwrap(), &draft)
                .is_err()
        );
        assert_eq!(ledger.lessons().unwrap().len(), 1);
        let other = owner();
        let foreign = LessonScope {
            family: &other,
            session: &other,
            ..scope
        };
        assert!(
            Lessons::restore(&ledger, foreign, &item.id, &item.revision)
                .await
                .is_none()
        );
        assert!(
            Lessons::restore(&ledger, scope, &item.id, "")
                .await
                .is_none()
        );
        assert!(
            !ledger
                .transition(&a, &first.call, Transport::Confirmed)
                .await
        );
        assert_eq!(ledger.comparison().unwrap(), comparison);
        assert!(ledger.transition(&a, &first.call, Transport::Aborted).await);
        assert!(ledger.transition(&a, &first.call, Transport::Aborted).await);
        let reopened = Ledger::new(directory);
        assert!(
            !reopened
                .transition(&a, &first.call, Transport::Confirmed)
                .await
        );
        let after = reopened.comparison().unwrap();
        let arm = if item.withheld {
            after.withheld
        } else {
            after.offered
        };
        assert_eq!(
            (
                arm.families,
                arm.aborted,
                arm.pending,
                arm.attempted,
                arm.confirmed,
                arm.delivered
            ),
            (1, 1, 0, 0, 0, 0)
        );
        assert!(after.incomplete);
    }

    #[compio::test]
    async fn wrong_owner_nonmatch_stale_revision_and_empty_fit_never_assign() {
        let root = Root::new();
        let repository = repository();
        let directory = root
            .0
            .join("repositories")
            .join(&repository)
            .join("harness");
        let ledger = Ledger::new(&directory);
        let source = owner();
        let family = owner();
        let (first, draft) = manifest_read(&source);
        let (later, _) = manifest_read(&family);
        ledger
            .record(source.as_lossless().as_str().unwrap(), &draft)
            .unwrap();
        super::legacy_lessons::previously_active(&directory);
        let scope = LessonScope {
            repository: &repository,
            family: &family,
            session: &family,
        };
        assert!(ledger.eligible(scope, &first).await.is_empty());
        let foreign = LessonScope {
            repository: "",
            ..scope
        };
        assert!(ledger.eligible(foreign, &later).await.is_empty());
        let candidates = ledger.eligible(scope, &later).await;
        let candidate = fitting(&candidates[0], &later);
        let fitted = std::slice::from_ref(&candidate);
        let normal = read_header(&family, "apps/core/Cargo.toml");
        assert!(ledger.assign(scope, &normal, fitted).await.is_empty());
        assert!(ledger.assign(foreign, &later, fitted).await.is_empty());
        assert!(ledger.assign(scope, &first, fitted).await.is_empty());
        assert!(ledger.assign(scope, &later, &[]).await.is_empty());
        let mut stale = candidate.clone();
        stale.revision.clear();
        assert!(ledger.assign(scope, &later, &[stale]).await.is_empty());
        assert!(
            ledger
                .assign(scope, &later, &[candidate.clone(), candidate.clone()])
                .await
                .is_empty()
        );
        assert!(
            Lessons::restore(&ledger, scope, &candidate.id, &candidate.revision)
                .await
                .is_none()
        );
        assert_eq!(ledger.comparison().unwrap().eligible, 0);
    }

    #[compio::test]
    async fn overlapping_path_and_error_lessons_share_one_arm_and_exclusions_are_idempotent() {
        let root = Root::new();
        let repository = repository();
        let directory = root
            .0
            .join("repositories")
            .join(&repository)
            .join("harness");
        let ledger = Ledger::new(&directory);
        let family = owner();
        let scope = LessonScope {
            repository: &repository,
            family: &family,
            session: &family,
        };
        let first = owner();
        let second = owner();
        let (_, error) = manifest_read(&first);
        let path = Draft {
            cue: "Find the workspace manifest".into(),
            lesson: "Read the workspace table at the start of Cargo.toml.".into(),
            path: Some("Cargo.toml".into()),
            ..Draft::default()
        };
        for source in [&first, &second] {
            read_header(source, "Cargo.toml");
            ledger
                .record(source.as_lossless().as_str().unwrap(), &path)
                .unwrap();
        }
        ledger
            .record(first.as_lossless().as_str().unwrap(), &error)
            .unwrap();
        super::legacy_lessons::previously_active(&directory);
        let other = read_header(&family, "apps/core/Cargo.toml");
        assert!(ledger.eligible(scope, &other).await.is_empty());
        let header = read_header(&family, "Cargo.toml");
        let hit = ledger.eligible(scope, &header).await;
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].matches(&header).unwrap().reason, super::Reason::Path);
        let (event, _) = manifest_read(&family);
        let matching = ledger.eligible(scope, &event).await;
        assert_eq!(matching.len(), 1);
        assert_eq!(
            matching[0].matches(&event).unwrap().reason,
            super::Reason::ToolError
        );
        let by_path = ledger
            .assign(scope, &header, &[fitting(&hit[0], &header)])
            .await;
        let by_error = ledger
            .assign(scope, &event, &[fitting(&matching[0], &event)])
            .await;
        assert_eq!(by_path[0].withheld, by_error[0].withheld);
        assert_ne!(by_path[0].trial, by_error[0].trial);
        assert!(
            ledger
                .transition(&by_path, &header.call, Transport::Superseded)
                .await
        );
        assert!(
            ledger
                .transition(&by_error, &event.call, Transport::Aborted)
                .await
        );
        let (failure, _) = manifest_read(&family);
        assert_eq!(ledger.eligible(scope, &failure).await[0].id, by_error[0].id);
        let repeat = read_header(&family, "Cargo.toml");
        assert_eq!(ledger.eligible(scope, &repeat).await[0].id, hit[0].id);
        for _ in 0..2 {
            ledger.exclude(scope, &repeat, Exclusion::Duplicate).await;
        }
        let reopened = Ledger::new(directory);
        let totals = reopened.comparison().unwrap();
        assert_eq!(
            (totals.eligible, totals.overlap, totals.excluded),
            (2, 1, 1)
        );
        let arm = if by_path[0].withheld {
            totals.withheld
        } else {
            totals.offered
        };
        assert_eq!(
            (
                arm.families,
                arm.assignments,
                arm.aborted,
                arm.superseded,
                arm.delivered,
                arm.recurring,
                arm.path_failures
            ),
            (1, 2, 1, 1, 0, 1, 0)
        );
        for item in [&by_path[0], &by_error[0]] {
            let detail = reopened
                .lesson_comparison(&item.id, &item.revision)
                .unwrap()
                .unwrap();
            let counts = if item.withheld {
                detail.withheld
            } else {
                detail.offered
            };
            assert_eq!(
                (counts.families, counts.assignments, detail.overlap),
                (1, 1, 1)
            );
            assert_eq!(counts.delivered, 0);
            assert_eq!(counts.recurring, u64::from(item == &by_error[0]));
            assert_eq!(counts.path_failures, 0);
            assert!(detail.incomplete);
        }
        assert!(
            reopened
                .lesson_comparison(&by_path[0].id, &by_error[0].revision)
                .unwrap()
                .is_none()
        );
        let (on_path, _) = manifest_page(&family, "Cargo.toml", "[workspace]");
        assert_eq!(reopened.eligible(scope, &on_path).await.len(), 2);
        let detail = reopened
            .lesson_comparison(&by_path[0].id, &by_path[0].revision)
            .unwrap()
            .unwrap();
        let counts = if by_path[0].withheld {
            detail.withheld
        } else {
            detail.offered
        };
        assert_eq!(
            (counts.path_failures, counts.recurring, counts.delivered),
            (1, 0, 0)
        );
    }

    #[compio::test]
    async fn damaged_trial_evidence_blocks_reassignment_until_the_original_is_restored() {
        let root = Root::new();
        let repository = repository();
        let directory = root
            .0
            .join("repositories")
            .join(&repository)
            .join("harness");
        let ledger = Ledger::new(&directory);
        let family = owner();
        let scope = LessonScope {
            repository: &repository,
            family: &family,
            session: &family,
        };
        let source = owner();
        let (_, draft) = manifest_read(&source);
        ledger
            .record(source.as_lossless().as_str().unwrap(), &draft)
            .unwrap();
        super::legacy_lessons::previously_active(&directory);
        let (event, _) = manifest_read(&family);
        let choices = ledger.eligible(scope, &event).await;
        let fit = [fitting(&choices[0], &event)];
        let assigned = ledger.assign(scope, &event, &fit).await;
        assert_eq!(assigned.len(), 1);
        let before = ledger.comparison().unwrap();
        let facts = directory.join("trials-v2.json");
        let backup = directory.join("saved-trials");
        std::fs::rename(&facts, &backup).unwrap();
        assert!(ledger.comparison().is_err());
        assert!(ledger.assign(scope, &event, &fit).await.is_empty());
        assert!(!facts.exists());
        let original = std::fs::read(&backup).unwrap();
        let partial = &original[..original.len() / 2];
        std::fs::write(&facts, partial).unwrap();
        assert!(ledger.comparison().is_err());
        assert!(ledger.assign(scope, &event, &fit).await.is_empty());
        assert!(
            Lessons::restore(&ledger, scope, &fit[0].id, &fit[0].revision)
                .await
                .is_none()
        );
        assert_eq!(std::fs::read(&facts).unwrap(), partial);
        std::fs::rename(&backup, &facts).unwrap();
        assert_eq!(ledger.assign(scope, &event, &fit).await, assigned);
        assert_eq!(ledger.comparison().unwrap(), before);
        let restored = Lessons::restore(&ledger, scope, &fit[0].id, &fit[0].revision)
            .await
            .unwrap();
        assert_eq!(restored.1, assigned[0]);
    }
}

fn failed(session: &str, call: &str, text: &str) -> Event {
    Event {
        session: session::Id::new(session).unwrap(),
        agent: "build".into(),
        call: call.into(),
        tool: "shell".into(),
        kind: Kind::ToolFailure,
        paths: Vec::new(),
        failure: Some(Failure {
            text: text.into(),
            error: NormalizedError::of(text).unwrap(),
        }),
    }
}

fn draft(cue: &str, lesson: &str, error: &str) -> Draft {
    Draft {
        cue: cue.into(),
        lesson: lesson.into(),
        tool: Some("shell".into()),
        error: NormalizedError::of(error),
        path: None,
    }
}

fn lesson_directory(root: &Path) -> PathBuf {
    root.join("repositories")
        .join(telemetry_ledger::repository())
        .join("harness")
}

fn ledger(root: &Path, withheld: bool) -> (Ledger, Arc<AtomicI64>) {
    let now = Arc::new(AtomicI64::new(1_000 * DAY));
    let clock = now.clone();
    (
        Ledger::new(lesson_directory(root))
            .with_clock(move || clock.load(Ordering::SeqCst))
            .with_draw(move |_, _| withheld),
        now,
    )
}

async fn match_once(ledger: &Ledger, session: &str, event: &Event) -> Vec<bool> {
    let repository = telemetry_ledger::repository();
    let scope = LessonScope {
        repository: &repository,
        family: &event.session,
        session: &event.session,
    };
    let offered = ledger.eligible(scope, event).await;
    let deliveries: Vec<_> = offered
        .iter()
        .map(|lesson| Delivery {
            id: lesson.id.clone(),
            revision: lesson.revision.clone(),
            reason: Reason::ToolError,
            withheld: false,
        })
        .collect();
    assert_eq!(event.session.as_lossless().as_str(), Some(session));
    assert_eq!(deliveries.len(), 1);
    assert!(ledger.delivered(event, &deliveries).is_err());
    let assigned = ledger.assign(scope, event, &deliveries).await;
    assert_eq!(assigned.len(), 1);
    assert!(
        ledger
            .transition(&assigned, "a", Transport::Dispatched)
            .await
    );
    assert!(
        ledger
            .transition(&assigned, "a", Transport::Confirmed)
            .await
    );
    assert!(
        ledger
            .transition(&assigned, "a", Transport::Confirmed)
            .await
    );
    assigned.iter().map(|a| a.withheld).collect()
}

#[test]
fn repeated_evidence_and_lookup_never_promote_a_candidate_or_revive_a_retired_lesson() {
    let root = Root::new();
    let (ledger, now) = ledger(&root.0, false);
    let lesson = draft("tset", "use cargo test", COMPILE_ERROR);
    let id = ledger.record("ses_a", &lesson).unwrap();
    let same = failed("ses_b", "call_2", COMPILE_ERROR);
    assert!(ledger.offer(&same).unwrap().is_empty());
    assert_eq!(ledger.record("ses_b", &lesson).unwrap(), id);
    let entry = &ledger.lessons().unwrap()[0];
    assert_eq!((entry.state, entry.seen), (State::Candidate, 2));
    now.fetch_add(31 * DAY, Ordering::SeqCst);
    assert_eq!(ledger.lessons().unwrap()[0].state, State::Retired);
    assert_eq!(ledger.record("ses_c", &lesson).unwrap(), id);
    assert!(
        ledger
            .offer(&failed("ses_d", "call_3", COMPILE_ERROR))
            .unwrap()
            .is_empty()
    );
    assert_eq!(ledger.lessons().unwrap()[0].state, State::Retired);
    assert_eq!(ledger.comparison().unwrap().eligible, 0);
}

#[test]
fn two_independent_records_are_not_authorization_to_deliver() {
    let root = Root::new();
    let (ledger, _) = ledger(&root.0, false);
    let lesson = draft("tset", "use cargo test", COMPILE_ERROR);
    let id = ledger.record("ses_a", &lesson).unwrap();
    assert_eq!(ledger.record("ses_b", &lesson).unwrap(), id);
    let entry = &ledger.lessons().unwrap()[0];
    assert_eq!((entry.state, entry.seen), (State::Candidate, 2));
    assert!(
        ledger
            .offer(&failed("ses_c", "call_3", COMPILE_ERROR))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_candidate_is_offered_only_after_the_same_failure_is_seen_again() {
    let root = Root::new();
    let (ledger, _) = ledger(&root.0, false);
    ledger
        .record("ses_a", &draft("tset", "use cargo test", COMPILE_ERROR))
        .unwrap();
    assert_eq!(ledger.status().unwrap().candidate, 1);
    let other = failed("ses_b", "call_1", "error: linker failed");
    assert!(ledger.offer(&other).unwrap().is_empty());
    let same = failed("ses_b", "call_2", COMPILE_ERROR);
    assert!(ledger.offer(&same).unwrap().is_empty());
    ledger
        .record(
            "ses_earlier",
            &draft("tset", "use cargo test", COMPILE_ERROR),
        )
        .unwrap();
    assert_eq!(ledger.status().unwrap().candidate, 1);
    legacy_lessons::previously_active(&lesson_directory(&root.0));
    assert!(ledger.offer(&other).unwrap().is_empty());
    let offered = ledger.offer(&same).unwrap();
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].text, "use cargo test");
    assert!(!offered[0].withheld);
    assert_eq!(ledger.status().unwrap().active, 1);
    assert_eq!(ledger.lessons().unwrap()[0].seen, 2);
}

#[compio::test]
async fn a_withheld_lesson_is_recorded_as_withheld_and_marked_not_to_be_shown() {
    let root = Root::new();
    let (ledger, _) = ledger(&root.0, true);
    ledger
        .record("ses_a", &draft("tset", "use cargo test", COMPILE_ERROR))
        .unwrap();
    legacy_lessons::previously_active(&lesson_directory(&root.0));
    let event = failed("ses_b", "call_1", COMPILE_ERROR);
    assert_eq!(match_once(&ledger, "ses_b", &event).await, [true]);
    let status = ledger.status().unwrap();
    assert_eq!(
        (status.delivered, status.withheld),
        (Arm::default(), Arm::default())
    );
    let before = ledger.comparison().unwrap();
    assert_eq!(before.offered, Default::default());
    let held = before.withheld;
    assert_eq!(
        (
            held.assignments,
            held.confirmed,
            held.delivered,
            held.recurring
        ),
        (1, 1, 0, 0)
    );
    for call in ["call_1", "call_2", "call_3"] {
        ledger.offer(&failed("ses_b", call, COMPILE_ERROR)).unwrap();
        assert_eq!(
            ledger.comparison().unwrap().withheld.recurring,
            u64::from(call != "call_1")
        );
    }
    assert!(ledger.status().unwrap().claim().starts_with("no claim"));
}

#[compio::test]
async fn ten_deliveries_with_recurring_failures_do_not_establish_harm_without_controls() {
    let root = Root::new();
    let (ledger, _) = ledger(&root.0, false);
    ledger
        .record("ses_a", &draft("tset", "use cargo test", COMPILE_ERROR))
        .unwrap();
    legacy_lessons::previously_active(&lesson_directory(&root.0));
    for number in 0..10 {
        let session = format!("ses_{number}x");
        assert_eq!(
            match_once(&ledger, &session, &failed(&session, "one", COMPILE_ERROR)).await,
            [false]
        );
        ledger
            .offer(&failed(&session, "two", COMPILE_ERROR))
            .unwrap();
    }
    let status = ledger.status().unwrap();
    let offered = ledger.comparison().unwrap().offered;
    assert_eq!(
        (offered.families, offered.delivered, offered.recurring),
        (10, 10, 10)
    );
    assert_eq!((status.active, status.retired), (1, 0));
    assert!(status.claim().starts_with("no claim"));
    assert_eq!(
        ledger
            .offer(&failed("ses_later", "one", COMPILE_ERROR))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_lesson_unused_for_thirty_days_is_retired() {
    let root = Root::new();
    let (ledger, now) = ledger(&root.0, false);
    ledger
        .record("ses_a", &draft("tset", "use cargo test", COMPILE_ERROR))
        .unwrap();
    now.fetch_add(29 * DAY, Ordering::SeqCst);
    assert_eq!(ledger.lessons().unwrap()[0].state, State::Candidate);
    now.fetch_add(2 * DAY, Ordering::SeqCst);
    assert_eq!(ledger.lessons().unwrap()[0].state, State::Retired);
}

#[test]
fn parallel_saves_all_persist() {
    let root = Root::new();
    let directory = root.0.join("harness");
    std::thread::scope(|scope| {
        for number in 0..6 {
            let directory = directory.clone();
            scope.spawn(move || {
                Ledger::new(directory)
                    .record(
                        "ses_a",
                        &Draft {
                            cue: format!("cue {number}"),
                            lesson: "text".into(),
                            ..Draft::default()
                        },
                    )
                    .unwrap();
            });
        }
    });
    assert_eq!(Ledger::new(directory).status().unwrap().stored(), 6);
}

fn earlier(directory: &Path, number: usize) -> (PathBuf, String) {
    let file = directory.join(format!(
        "experience/repository/repo_fixture/experiences/exp-{number:04}.md"
    ));
    let content = format!(
        "---\ntype: Experience\nx-ycoding-cue: \"cue {number}\"\nx-ycoding-lesson: \"lesson {number}\"\n---\nbody {number}\n"
    );
    (file, content)
}

#[test]
fn every_earlier_lesson_is_archived_unchanged_starts_as_a_candidate_and_restores() {
    let root = Root::new();
    let directory = root.0.join("harness");
    for number in 0..1_329 {
        let (file, content) = earlier(&directory, number);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    std::fs::write(
        directory.join("experience/repository/repo_fixture/experiences/index.md"),
        "index",
    )
    .unwrap();
    let ledger = Ledger::new(&directory);
    assert_eq!(ledger.status().unwrap().waiting, 1_329);
    assert_eq!(ledger.import().unwrap(), 1_329);
    assert_eq!(ledger.import().unwrap(), 0);
    let status = ledger.status().unwrap();
    assert_eq!(
        (
            status.candidate,
            status.active,
            status.retired,
            status.waiting
        ),
        (1_329, 0, 0, 0)
    );
    assert!(status.report(0).contains("over the 900 limit"));
    assert!(!directory.join("experience").exists());
    for number in [0, 700, 1_328] {
        let (file, content) = earlier(&directory, number);
        let archived = PathBuf::from(
            file.to_str()
                .unwrap()
                .replace("/experience/", "/experience-archive/"),
        );
        assert_eq!(std::fs::read_to_string(archived).unwrap(), content);
    }
    let (changed, _) = earlier(&directory, 7);
    std::fs::create_dir_all(changed.parent().unwrap()).unwrap();
    std::fs::write(&changed, "edited since").unwrap();
    let restored = ledger.restore().unwrap();
    assert_eq!(restored.restored, 1_328);
    assert_eq!(restored.kept, vec![changed.clone()]);
    assert_eq!(std::fs::read_to_string(&changed).unwrap(), "edited since");
    for number in (0..1_329).filter(|number| *number != 7) {
        let (file, content) = earlier(&directory, number);
        assert_eq!(std::fs::read_to_string(file).unwrap(), content);
    }
    assert_eq!(ledger.status().unwrap().stored(), 1_329);
}

#[test]
fn a_full_store_still_saves_and_archives_one_lesson_to_make_room() {
    let root = Root::new();
    let directory = root.0.join("harness");
    for number in 0..900 {
        let (file, content) = earlier(&directory, number);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    let ledger = Ledger::new(&directory);
    assert_eq!(ledger.import().unwrap(), 900);
    let saved = ledger
        .record("ses_b", &draft("new", "kept", COMPILE_ERROR))
        .unwrap();
    let status = ledger.status().unwrap();
    assert_eq!((status.stored(), status.archived), (900, 1));
    assert!(
        ledger
            .lessons()
            .unwrap()
            .iter()
            .any(|lesson| lesson.id == saved)
    );
    let archived = std::fs::read_to_string(directory.join("archived.jsonl")).unwrap();
    assert_eq!(archived.lines().count(), 1, "{archived}");
}

struct Fake {
    reply: Option<&'static str>,
    requests: Mutex<Vec<String>>,
}

impl Generate for Fake {
    fn resolves(&self, _: &session::Info, _: Role, _: &ycoding_schema::agent::Info) -> bool {
        true
    }

    fn generate<'a>(&'a self, request: Request<'a>) -> Generation<'a> {
        assert_eq!(request.source, "harness-reflect");
        assert!(
            stringify_json(&ycoding_schema::DomainEncode::encode(
                &request.agent.permissions[0]
            ))
            .contains("deny")
        );
        self.requests.lock().unwrap().push(request.user.clone());
        match self.reply {
            Some(reply) => Box::pin(async move { Some(reply.to_owned()) }),
            None => Box::pin(std::future::pending()),
        }
    }
}

const LESSON: &str =
    r#"{"lesson":{"cue":"running tests","lesson":"the subcommand is cargo test"}}"#;

fn flaky() -> Arc<Registry> {
    let registry = registry();
    let tool = DynamicTool::new(
        "Run a command",
        parse_json(r#"{"type":"object","properties":{"command":{"type":"string"}}}"#).unwrap(),
        None,
        None,
        |input, _| {
            Box::pin(async move {
                if stringify_json(&input).contains("tset") {
                    return Err(ToolFailure::message(format!(
                        "{COMPILE_ERROR}\npassword=hunter2hunter2 {}",
                        "x".repeat(2_000)
                    )));
                }
                Ok(ycoding_ai::llm::ToolOutput {
                    structured: input,
                    content: Vec::new(),
                })
            })
        },
    );
    std::mem::forget(
        registry
            .register(vec![("flaky".into(), Arc::new(tool))], Options::direct())
            .unwrap(),
    );
    registry
}

struct Rig {
    sessions: Sessions,
    coordinator: Coordinator,
    ledger: PathBuf,
    fake: Arc<Fake>,
    requests: async_channel::Receiver<JsonValue>,
    server: ycoding_core::exec::TaskHandle<()>,
    _store: Store,
    fixture: Option<tool_fixture::ToolFixture>,
    _memory: ycoding_core::tools::registry::Registration,
    _root: Root,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.server.abort();
        if let Some(fixture) = self.fixture.take() {
            fixture.cleanup();
        }
    }
}

impl Rig {
    async fn new(reply: Option<&'static str>, replies: Vec<&'static str>) -> Self {
        let mut root = Root::new();
        root.0 = root.0.canonicalize().unwrap();
        let store = file_store(&root);
        let client = store.client();
        use ycoding_core::resources::config::{Configuration, LoadOptions, Roots};
        use ycoding_store::session::SessionTable;
        let workspace = root.0.join("workspace");
        std::fs::create_dir_all(workspace.join(".git")).unwrap();
        let workspace = workspace.canonicalize().unwrap();
        let directory = workspace.to_str().unwrap().to_owned();
        let cwd = directory.clone();
        store
            .submit(move |tx| {
                for id in ["ses_one", "ses_two"] {
                    let mut row = flow::record(id);
                    row.directory = cwd.as_str().into();
                    SessionTable::put(tx, &row)?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let sessions = Sessions::new(client.clone());
        let configuration = Arc::new(
            Configuration::load(LoadOptions {
                roots: Roots::development(&root.0.canonicalize().unwrap()).unwrap(),
                directory: workspace.clone(),
                project: false,
                file: None,
                content: Some(r#"{"harness":{"enabled":true}}"#.into()),
                env: Default::default(),
            })
            .unwrap(),
        );
        assert!(configuration.diagnostics.is_empty());
        let memory = Arc::new(
            memory::Service::new(memory::Options {
                directory: workspace.clone(),
                home: root.0.clone(),
                data: root.0.join("data"),
                repository: Some(memory::Repository {
                    directory: workspace.clone(),
                    common_directory: workspace.join(".git"),
                    worktrees: vec![workspace.clone()],
                }),
                limits: memory::Limits::default(),
            })
            .unwrap(),
        );
        let mut agent = agent::empty("build".into());
        agent.permissions = ycoding_schema::permission::Ruleset::decode(&parse_json(r#"[{"action":"memory","resource":"*","effect":"allow"},{"action":"memory_read","resource":"*","effect":"allow"}]"#).unwrap()).unwrap();
        let rules = agent.permissions.clone();
        let publisher: Publisher = Arc::new(|_| Ok(()));
        let permissions = Permissions::new(
            Authority {
                store: client.clone(),
                agents: Arc::new(move |agent| {
                    Some((
                        agent.cloned().unwrap_or_else(|| "build".into()),
                        rules.clone(),
                    ))
                }),
            },
            ProjectId::new("prj_one").unwrap(),
            publisher,
        );
        let recall = ycoding_core::session::recall::Context {
            memory: memory.clone(),
            ranking: None,
            permissions: permissions.clone(),
        };
        let fixture = tool_fixture::ToolFixture::new();
        let tools = flaky();
        let registration = tools
            .register(
                vec![(
                    "memory".into(),
                    Arc::new(ycoding_core::tools::builtin::memory::Memory {
                        service: memory.clone(),
                        sessions: None,
                        policy: fixture.policy.clone(),
                    }),
                )],
                Options::direct(),
            )
            .unwrap();
        let repository = memory
            .status(memory::Scope::Repository)
            .unwrap()
            .repository
            .unwrap()
            .id;
        let (endpoint, requests, server) = server(replies).await;
        let mut services = flow::services(
            &client,
            flow::make_catalog(&endpoint),
            vec![agent.clone()],
            tools,
            Arc::new(WallClock),
            &directory,
            None,
        );
        services.configuration = Some(configuration.clone());
        let fake = Arc::new(Fake {
            reply,
            requests: Mutex::default(),
        });
        let dependencies = Dependencies {
            store: sessions.clone(),
            agents: DomainState::new(agent::Service::new(vec![agent])),
            generate: fake.clone(),
            memory,
            permissions,
            feed: Feed::attach(&client),
            location: services.location.clone(),
        };
        let ledger = root
            .0
            .join("data/repositories")
            .join(repository)
            .join("harness");
        let engine = Engine::new(
            Arc::new(Ledger::new(&ledger)),
            Arc::new(
                harness_reflector::Service::new(dependencies).with_configuration(configuration),
            ),
            Arc::new(Emitter::spawn(sessions.clone(), Arc::new(WallClock))),
        );
        let runner = ycoding_core::session::runner::Local::new(services).with_recall(recall);
        assert!(runner.install_harness(Hooks::new(engine)));
        Self {
            sessions,
            coordinator: Coordinator::new(Arc::new(runner)),
            ledger,
            fake,
            requests,
            server,
            _store: store,
            fixture: Some(fixture),
            _memory: registration,
            _root: root,
        }
    }

    async fn run(&self, name: &str, text: &str) {
        self.run_in("ses_one", name, text).await;
    }

    async fn run_in(&self, session: &str, name: &str, text: &str) {
        admit(&self.sessions, session, name, text, "steer").await;
        ycoding_core::exec::timeout(
            Duration::from_secs(10),
            self.coordinator.run(&session::Id::new(session).unwrap()),
        )
        .await
        .expect("the run did not settle")
        .unwrap();
    }

    async fn lessons(&self, count: usize) -> usize {
        for _ in 0..100 {
            let stored = Ledger::new(&self.ledger).status().unwrap().stored();
            if stored >= count {
                return stored;
            }
            ycoding_core::exec::sleep(Duration::from_millis(50)).await;
        }
        Ledger::new(&self.ledger).status().unwrap().stored()
    }

    fn system_prompts(&self) -> Vec<String> {
        std::iter::from_fn(|| self.requests.try_recv().ok())
            .map(|body| {
                let JsonValue::Object(body) = body else {
                    panic!("request body is not an object")
                };
                let Some(JsonValue::Array(messages)) = body.get(&"messages".into()) else {
                    panic!("request has no messages")
                };
                stringify_json(&messages[0])
            })
            .collect()
    }
}

fn broken_then_fixed() -> Vec<&'static str> {
    vec![
        tool_reply("flaky", r#"{"command":"cargo tset"}"#),
        tool_reply("flaky", r#"{"command":"cargo test"}"#),
        TEXT,
    ]
}

#[compio::test]
async fn a_run_without_a_contrast_makes_no_reflection_request() {
    let rig = Rig::new(
        Some(LESSON),
        vec![tool_reply("flaky", r#"{"command":"cargo test"}"#), TEXT],
    )
    .await;
    rig.run("start", "Run the tests").await;
    ycoding_core::exec::sleep(Duration::from_millis(500)).await;
    assert!(rig.fake.requests.lock().unwrap().is_empty());
    assert_eq!(Ledger::new(&rig.ledger).status().unwrap().stored(), 0);
}

#[compio::test]
async fn a_failure_later_fixed_asks_once_with_bounded_redacted_inputs_and_keeps_the_prompt() {
    let mut replies = broken_then_fixed();
    replies.push(TEXT);
    let rig = Rig::new(Some(LESSON), replies).await;
    rig.run("start", "Run the tests").await;
    assert_eq!(rig.lessons(1).await, 1);
    let requests = rig.fake.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    let request = parse_json(&requests[0]).unwrap();
    let JsonValue::Object(request) = request else {
        panic!("reflection request is not an object")
    };
    let field = |key: &str| match request.get(&key.into()) {
        Some(JsonValue::String(text)) => text.to_utf8().unwrap(),
        other => panic!("missing {key}: {other:?}"),
    };
    assert_eq!(field("kind"), "tool-failure-later-fixed");
    assert!(field("error").starts_with(COMPILE_ERROR));
    assert!(field("error").chars().count() <= 500);
    assert!(!requests[0].contains("hunter2"));
    assert!(field("failedInput").contains("cargo tset"));
    assert!(field("laterInput").contains("cargo test"));
    rig.run("again", "Thanks").await;
    let prompts = rig.system_prompts();
    assert_eq!(prompts.len(), 4);
    assert!(prompts.iter().all(|prompt| *prompt == prompts[0]));
}

#[compio::test]
async fn a_hung_reflector_never_delays_the_next_message() {
    let mut replies = broken_then_fixed();
    replies.push(TEXT);
    let rig = Rig::new(None, replies).await;
    rig.run("start", "Run the tests").await;
    rig.run("again", "Thanks").await;
    ycoding_core::exec::sleep(Duration::from_millis(500)).await;
    assert_eq!(rig.fake.requests.lock().unwrap().len(), 1);
}

#[compio::test]
async fn the_same_failure_in_a_later_session_reaches_the_request_unless_withheld() {
    let mut replies = broken_then_fixed();
    replies.push(tool_reply("flaky", r#"{"command":"cargo tset"}"#));
    replies.push(TEXT);
    let rig = Rig::new(Some(LESSON), replies).await;
    rig.run("start", "Run the tests").await;
    assert_eq!(rig.lessons(1).await, 1);
    assert_eq!(Ledger::new(&rig.ledger).status().unwrap().candidate, 1);
    legacy_lessons::previously_active(&rig.ledger);
    rig.run_in("ses_two", "repeat", "Run the tests").await;
    let bodies = std::iter::from_fn(|| rig.requests.try_recv().ok())
        .map(|body| stringify_json(&body))
        .collect::<Vec<_>>();
    assert_eq!(bodies.len(), 5);
    let status = Ledger::new(&rig.ledger).status().unwrap();
    assert_eq!(status.comparison.eligible, 1);
    assert_eq!(
        (
            status.comparison.offered.delivered,
            status.comparison.withheld.confirmed
        ),
        {
            let shown = u64::from(bodies[4].contains("the subcommand is cargo test"));
            (shown, 1 - shown)
        }
    );
    assert!(
        bodies[..4]
            .iter()
            .all(|body| !body.contains("the subcommand is cargo test"))
    );
}

fn shell_contrast(failed: &str, output: &str, later: &str) -> Option<Trigger> {
    let call = |id: &str, command: &str, exit: u8, output: &str| {
        serde_json::json!({
            "type": "tool",
            "id": id,
            "name": "shell",
            "time": {"created": 1},
            "state": {
                "status": "completed",
                "input": {"command": command},
                "content": [{"type": "text", "text": output}],
                "structured": {"exit": exit},
            },
        })
    };
    let message = serde_json::json!({
        "type": "assistant",
        "id": "msg_one",
        "agent": "build",
        "model": {"providerID": "test", "id": "model"},
        "time": {"created": 1},
        "content": [call("call_one", failed, 1, output), call("call_two", later, 0, "done")],
    });
    let message = Info::decode(&parse_json(&message.to_string()).unwrap()).unwrap();
    signal::detect(&session::Id::new("ses_one").unwrap(), &[message])
}

#[test]
fn a_command_fixed_by_leading_assignments_is_one_contrast() {
    for (failed, later) in [
        ("python3 t.py", "PYTHONPATH=src python3 t.py"),
        (
            "python3 t.py",
            "MODE=\"release build\" LEVEL='a b' python3 t.py",
        ),
        ("python3 t.py", "REV=$(git rev-parse HEAD) python3 t.py"),
        ("python3 t.py", "env PYTHONPATH=src python3 t.py"),
        ("python3 t.py", "env -u HOME PYTHONPATH=src python3 t.py"),
        ("python3 t.py", "export PYTHONPATH=src && python3 t.py"),
        ("python3 t.py", "PYTHONPATH=src\npython3 t.py"),
        ("cd app && make all", "cd app && MODE=release make all"),
        ("MODE=debug python3 t.py", "MODE=release python3 t.py"),
    ] {
        let trigger = shell_contrast(failed, "error: build failed", later);
        assert_eq!(
            trigger.map(|trigger| trigger.kind),
            Some(Contrast::FixedFailure),
            "{failed} then {later}"
        );
    }
}

#[test]
fn a_different_program_or_a_command_of_only_assignments_is_no_contrast() {
    for (failed, later) in [
        ("python3 t.py", "PYTHONPATH=src node t.js"),
        ("python3 t.py", "RUNNER=python3 node t.js"),
        ("python3 t.py", "PYTHONPATH=src"),
        ("FIRST=1", "SECOND=2"),
        ("export FIRST=1", "export SECOND=2"),
    ] {
        assert_eq!(
            shell_contrast(failed, "error: build failed", later),
            None,
            "{failed} then {later}"
        );
    }
}

#[test]
fn a_lesson_request_names_environment_variables_and_never_their_values() {
    let trigger = shell_contrast(
        "DEPLOY_STAGE=amber-field python3 t.py",
        "error: unknown stage amber-field",
        "env BUILD_DIR=\"/srv/inner dir\" DEPLOY_STAGE=blue-horizon python3 t.py && REGION_PIN=far-north python3 u.py",
    )
    .unwrap();
    let request = format!(
        "{}\n{}\n{}\n{}",
        trigger.error_text, trigger.failed_input, trigger.later_input, trigger.note
    );
    for value in ["amber-field", "blue-horizon", "inner dir", "far-north"] {
        assert!(!request.contains(value), "{value}: {request}");
    }
    for name in [
        "DEPLOY_STAGE=<hidden> python3 t.py",
        "BUILD_DIR=<hidden> DEPLOY_STAGE=<hidden>",
        "REGION_PIN=<hidden> python3 u.py",
    ] {
        assert!(request.contains(name), "{name}: {request}");
    }
    assert!(
        trigger.error_text.contains("unknown stage <hidden>"),
        "{}",
        trigger.error_text
    );
}
