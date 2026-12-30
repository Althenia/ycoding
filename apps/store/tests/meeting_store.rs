use redb::{ReadableDatabase, TableHandle};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use ycoding_schema::{JsonValue, parse_json};
use ycoding_store::{Catalog, Metadata, Options, Store, TableSpec, meeting};

#[path = "meeting_fixture.rs"]
mod fixture;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-meeting-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        Self(directory)
    }
    fn file(&self) -> PathBuf {
        self.0.join("meetings.redb")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn meeting_catalog_contains_all_nine_tables_and_no_core_tables() {
    let fixture = Fixture::new();
    let store = meeting::initialize(fixture.file(), Metadata::new([9; 16], 1)).unwrap();
    store.shutdown().unwrap();
    let db = redb::Database::open(fixture.file()).unwrap();
    let names = db
        .begin_read()
        .unwrap()
        .list_tables()
        .unwrap()
        .map(|table| table.name().to_owned())
        .collect::<Vec<_>>();
    for name in [
        "meetings",
        "segments",
        "knowledge_references",
        "findings",
        "checkpoints",
        "proposals",
        "plans",
        "approvals",
        "jobs",
    ] {
        assert!(
            names.iter().any(|actual| actual == name),
            "missing Meeting table: {name}"
        );
    }
    assert!(
        !names
            .iter()
            .any(|name| name == "session" || name == "project")
    );
}

fn json(value: &str) -> JsonValue {
    parse_json(value).unwrap()
}
fn field<'a>(value: &'a JsonValue, name: &str) -> &'a JsonValue {
    let JsonValue::Object(object) = value else {
        panic!("expected object")
    };
    object.get(&name.into()).unwrap()
}
fn changed(mut value: JsonValue, name: &str, replacement: JsonValue) -> JsonValue {
    let JsonValue::Object(object) = &mut value else {
        panic!("expected object")
    };
    object.insert(name.into(), replacement);
    value
}

#[test]
fn participant_reserves_the_start_before_creating_either_session() {
    let fixture = Fixture::new();
    let store = meeting::initialize(fixture.file(), Metadata::new([9; 16], 1)).unwrap();
    let reserve = |tx: &mut ycoding_store::Write<'_>| {
        meeting::create_meeting(
            tx,
            &json(r#"{"id":"m","title":"Design","engineeringSessionID":"ses_a"}"#),
            fixture::NOW,
        )
    };
    let claim = store
        .submit(reserve)
        .unwrap()
        .wait()
        .expect("reserve before Session writes");
    assert_eq!(field(&claim, "status"), &json(r#""starting""#));
    assert!(store.submit(reserve).unwrap().wait().is_err());
    store.shutdown().unwrap();
    let store = meeting::open(fixture.file()).unwrap();
    store
        .submit(|tx| meeting::recover(tx, fixture::NOW))
        .unwrap()
        .wait()
        .unwrap();
    assert!(store.submit(reserve).unwrap().wait().is_err());
    let saved = meeting::get_meeting(&store.snapshot().unwrap(), &"m".into())
        .unwrap()
        .unwrap();
    assert_eq!(field(&saved, "status"), &json(r#""interrupted""#));
    assert_eq!(field(&saved, "engineeringSessionID"), &json(r#""ses_a""#));
    assert!(store.submit(|tx| meeting::create_meeting(tx, &json(r#"{"id":"m","title":"Design","engineeringSessionID":"ses_a","sessionID":"ses_analysis"}"#), fixture::NOW)).unwrap().wait().is_err());
}

#[test]
fn participant_ready_survives_delete_and_retention_only_until_leave_or_restart() {
    let fixture = Fixture::new();
    let store = meeting::initialize(fixture.file(), Metadata::new([9; 16], 1)).unwrap();
    let delete = |tx: &mut ycoding_store::Write<'_>| meeting::delete_meeting(tx, &"m".into());
    for recover in [false, true] {
        store.submit(|tx| meeting::create_meeting(tx, &json(r#"{"id":"m","title":"Design","engineeringSessionID":"ses_a","sessionID":"ses_analysis"}"#), fixture::NOW)).unwrap().wait().unwrap();
        assert!(
            store.submit(delete).unwrap().wait().is_err(),
            "legacy delete removed a ready participant"
        );
        store
            .submit(|tx| meeting::retain(tx, 0.0, 1_900_000_000_000))
            .unwrap()
            .wait()
            .unwrap();
        assert!(
            meeting::get_meeting(&store.snapshot().unwrap(), &"m".into())
                .unwrap()
                .is_some()
        );
        store
            .submit(move |tx| {
                if recover {
                    return meeting::recover(tx, fixture::NOW);
                }
                meeting::update_meeting(
                    tx,
                    &"m".into(),
                    &json(r#"{"status":"stopped"}"#),
                    fixture::NOW,
                )?;
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(store.submit(delete).unwrap().wait().unwrap());
    }
}

#[test]
fn participant_unconfirmed_bot_blocks_replacement_even_after_recovery() {
    let fixture = Fixture::new();
    let store = meeting::initialize(fixture.file(), Metadata::new([9; 16], 1)).unwrap();
    store.submit(|tx| {
        meeting::create_meeting(tx, &json(r#"{"id":"m","title":"Design","engineeringSessionID":"ses_a","sessionID":"ses_analysis"}"#), fixture::NOW)?;
        meeting::update_meeting(tx, &"m".into(), &json(r#"{"status":"recording","participantAttempt":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}"#), fixture::NOW)
    }).unwrap().wait().expect("persist outstanding attempt before connector dispatch");
    store.shutdown().unwrap();
    let store = meeting::open(fixture.file()).unwrap();
    store
        .submit(|tx| {
            meeting::recover(tx, fixture::NOW)?;
            meeting::retain(tx, 0.0, 1_900_000_000_000)
        })
        .unwrap()
        .wait()
        .unwrap();
    assert!(
        store
            .submit(|tx| meeting::delete_meeting(tx, &"m".into()))
            .unwrap()
            .wait()
            .is_err()
    );
    let replacement = |tx: &mut ycoding_store::Write<'_>| {
        meeting::create_meeting(
            tx,
            &json(r#"{"id":"next","title":"Design","engineeringSessionID":"ses_b"}"#),
            fixture::NOW,
        )
    };
    assert!(store.submit(replacement).unwrap().wait().is_err());
    let (owner, attempt) = store
        .submit(meeting::pending_participant)
        .unwrap()
        .wait()
        .unwrap()
        .unwrap();
    assert_eq!(owner, "m");
    assert!(
        store
            .submit(|tx| meeting::release_participant(tx, &"m".into(), "different", fixture::NOW))
            .unwrap()
            .wait()
            .is_err()
    );
    assert!(store.submit(replacement).unwrap().wait().is_err());
    store
        .submit(move |tx| meeting::release_participant(tx, &owner.into(), &attempt, fixture::NOW))
        .unwrap()
        .wait()
        .unwrap();
    store.submit(replacement).unwrap().wait().unwrap();
    let completed = store.submit(|tx| meeting::create_meeting(tx, &json(r#"{"id":"next","title":"Design","engineeringSessionID":"ses_b","sessionID":"ses_insights"}"#), fixture::NOW)).unwrap().wait().unwrap();
    assert_eq!(field(&completed, "status"), &json(r#""ready""#));
}

#[test]
fn participant_session_is_separate_and_cannot_be_rebound_by_replay() {
    let fixture = Fixture::new();
    let store = meeting::initialize(fixture.file(), Metadata::new([9; 16], 1)).unwrap();
    let create = |id: &'static str| {
        store.submit(move |tx| {
        let value = json(&format!(r#"{{"id":"participant","title":"Design","sessionID":"ses_analysis","engineeringSessionID":"{id}"}}"#));
        meeting::create_meeting(tx,&value,fixture::NOW)
    }).unwrap().wait()
    };
    assert!(create("ses_private").is_ok());
    assert!(create("ses_other").is_err());
    let saved = meeting::get_meeting(&store.snapshot().unwrap(), &"participant".into())
        .unwrap()
        .unwrap();
    assert_eq!(
        field(&saved, "engineeringSessionID"),
        &JsonValue::String("ses_private".into())
    );
    assert_eq!(
        field(&saved, "sessionID"),
        &JsonValue::String("ses_analysis".into())
    );
}

#[test]
fn translated_segment_reopens_with_immutable_channels_beside_legacy_speech() {
    const TRANSLATED: &str = r#"{"id":"translated","meetingID":"m","sequence":2,"source":"remote","speakerID":"remote","startMs":400,"endMs":600,"rawText":"Hello","text":"Hello","state":"final","model":"gemini-4-live-translate","createdAt":"2026-01-01T00:00:00.000Z","originalText":"สวัสดี","translatedText":"Hello","targetLanguage":"en","provider":"google"}"#;
    let fixture = Fixture::new();
    let store = meeting::initialize(fixture.file(), Metadata::new([9; 16], 1)).unwrap();
    store
        .submit(|tx| {
            meeting::create_meeting(
                tx,
                &json(r#"{"id":"m","title":"Design","sessionID":"session"}"#),
                fixture::NOW,
            )?;
            meeting::put_segment(tx, &json(fixture::SEGMENT))?;
            meeting::put_segment(tx, &json(TRANSLATED))?;
            meeting::correct_segment(tx, &"translated".into(), &"Edited".into())?;
            meeting::put_segment(tx, &json(TRANSLATED))
        })
        .unwrap()
        .wait()
        .unwrap();
    for name in [
        "originalText",
        "translatedText",
        "targetLanguage",
        "provider",
    ] {
        let altered = changed(json(TRANSLATED), name, JsonValue::String("other".into()));
        assert!(
            store
                .submit(move |tx| meeting::put_segment(tx, &altered))
                .unwrap()
                .wait()
                .is_err()
        );
    }
    store.shutdown().unwrap();
    let reopened = meeting::open(fixture.file()).unwrap();
    let segments = meeting::segments(&reopened.snapshot().unwrap(), &"m".into(), -1, 10).unwrap();
    assert_eq!(
        segments,
        [
            json(fixture::SEGMENT),
            changed(json(TRANSLATED), "text", JsonValue::String("Edited".into()))
        ]
    );
    reopened.shutdown().unwrap();
}

#[test]
fn segment_replay_correction_promotion_sequence_and_restart_match_sqlite() {
    let fixture = Fixture::new();
    let store = meeting::initialize(fixture.file(), Metadata::new([9; 16], 1)).unwrap();
    store
        .submit(|tx| {
            meeting::create_meeting(
                tx,
                &json(r#"{"id":"m","title":"Design meeting","sessionID":"session"}"#),
                fixture::NOW,
            )?;
            meeting::put_segment(tx, &json(fixture::SEGMENT))?;
            meeting::put_segment(tx, &json(fixture::SEGMENT))?;
            meeting::correct_segment(tx, &"s".into(), &"Corrected".into())?;
            meeting::put_segment(tx, &json(fixture::SEGMENT))
        })
        .unwrap()
        .wait()
        .unwrap();
    for (name, replacement) in [
        ("rawText", JsonValue::String("changed".into())),
        ("meetingID", JsonValue::String("missing".into())),
    ] {
        let value = changed(json(fixture::SEGMENT), name, replacement);
        assert!(
            store
                .submit(move |tx| meeting::put_segment(tx, &value))
                .unwrap()
                .wait()
                .is_err()
        );
    }
    let duplicate = changed(
        json(fixture::SEGMENT),
        "id",
        JsonValue::String("duplicate".into()),
    );
    assert!(
        store
            .submit(move |tx| meeting::put_segment(tx, &duplicate))
            .unwrap()
            .wait()
            .is_err()
    );
    store
        .submit(|tx| {
            let later = changed(
                changed(
                    json(fixture::SEGMENT),
                    "id",
                    JsonValue::String("later".into()),
                ),
                "sequence",
                JsonValue::Number(3.0),
            );
            meeting::put_segment(tx, &later)
        })
        .unwrap()
        .wait()
        .unwrap();
    let earlier = changed(
        changed(
            json(fixture::SEGMENT),
            "id",
            JsonValue::String("earlier".into()),
        ),
        "sequence",
        JsonValue::Number(2.0),
    );
    assert!(
        store
            .submit(move |tx| meeting::put_segment(tx, &earlier))
            .unwrap()
            .wait()
            .is_err()
    );
    store
        .submit(|tx| {
            let temporary = changed(
                changed(
                    changed(
                        json(fixture::SEGMENT),
                        "id",
                        JsonValue::String("temporary".into()),
                    ),
                    "sequence",
                    JsonValue::Number(4.0),
                ),
                "state",
                JsonValue::String("temporary".into()),
            );
            meeting::put_segment(tx, &temporary)?;
            meeting::put_segment(
                tx,
                &changed(temporary, "state", JsonValue::String("final".into())),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    store.shutdown().unwrap();
    let reopened = meeting::open(fixture.file()).unwrap();
    let snapshot = reopened.snapshot().unwrap();
    assert_eq!(
        field(
            &meeting::segments(&snapshot, &"m".into(), -1, 10).unwrap()[0],
            "text"
        ),
        &JsonValue::String("Corrected".into())
    );
    assert_eq!(
        field(
            &meeting::segments(&snapshot, &"m".into(), 1, 1).unwrap()[0],
            "id"
        ),
        &JsonValue::String("later".into())
    );
    assert_eq!(meeting::next_sequence(&snapshot, &"m".into()).unwrap(), 5);
    assert!(meeting::segments(&snapshot, &"m".into(), -2, 1).is_err());
    assert!(meeting::segments(&snapshot, &"m".into(), -1, 9_007_199_254_740_992).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(fixture.file())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(&fixture.0).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

#[test]
fn documents_identity_ownership_approval_history_and_atomic_failure_are_enforced() {
    let fixture = Fixture::new();
    let store = meeting::initialize(fixture.file(), Metadata::new([8; 16], 3)).unwrap();
    store
        .submit(|tx| {
            meeting::create_meeting(
                tx,
                &json(r#"{"id":"m","title":"Design meeting","sessionID":"session"}"#),
                fixture::NOW,
            )?;
            meeting::put_approval(tx, &json(fixture::APPROVAL))?;
            meeting::put_approval(tx, &json(fixture::APPROVAL))?;
            meeting::put_finding(tx, &json(fixture::FINDING))?;
            let next = changed(json(fixture::FINDING), "id", JsonValue::String("a".into()));
            meeting::put_finding(tx, &next)?;
            meeting::put_finding(
                tx,
                &changed(
                    json(fixture::FINDING),
                    "summary",
                    JsonValue::String("Updated".into()),
                ),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let changed_approval = changed(
        json(fixture::APPROVAL),
        "decision",
        JsonValue::String("reject".into()),
    );
    assert!(
        store
            .submit(move |tx| meeting::put_approval(tx, &changed_approval))
            .unwrap()
            .wait()
            .is_err()
    );
    let reassigned = changed(
        json(fixture::FINDING),
        "meetingID",
        JsonValue::String("other".into()),
    );
    assert!(
        store
            .submit(move |tx| {
                meeting::create_meeting(
                    tx,
                    &json(r#"{"id":"other","title":"Other","sessionID":"session"}"#),
                    fixture::NOW,
                )?;
                meeting::put_finding(tx, &reassigned)
            })
            .unwrap()
            .wait()
            .is_err()
    );
    let invalid = meeting::Meeting {
        id: "bad".into(),
        data: "not json".into(),
    };
    assert!(meeting::MeetingTable::encode(&invalid).is_err());
    let incomplete = meeting::Segment {
        id: "s".into(),
        meeting_id: "m".into(),
        sequence: 1,
        state: "final".into(),
        original_text: "".into(),
        data: r#"{"id":"s","meetingID":"m"}"#.into(),
    };
    assert!(meeting::SegmentTable::encode(&incomplete).is_err());
    let invalid = changed(json(fixture::SEGMENT), "endMs", JsonValue::Number(0.0));
    assert!(
        store
            .submit(move |tx| meeting::put_segment(tx, &invalid))
            .unwrap()
            .wait()
            .is_err()
    );
    let orphan = changed(
        json(fixture::SEGMENT),
        "meetingID",
        JsonValue::String("missing".into()),
    );
    assert!(
        store
            .submit(move |tx| meeting::put_segment(tx, &orphan))
            .unwrap()
            .wait()
            .is_err()
    );
    let snapshot = store.snapshot().unwrap();
    assert!(
        meeting::get_meeting(&snapshot, &"other".into())
            .unwrap()
            .is_none()
    );
    let findings = meeting::findings(&snapshot, &"m".into()).unwrap();
    assert_eq!(field(&findings[0], "id"), &JsonValue::String("z".into()));
    assert_eq!(field(&findings[1], "id"), &JsonValue::String("a".into()));
    assert_eq!(
        field(&findings[0], "summary"),
        &JsonValue::String("Updated".into())
    );
    assert_eq!(
        meeting::approvals(&snapshot, &"m".into()).unwrap(),
        vec![json(fixture::APPROVAL)]
    );
}

#[test]
fn recovery_retention_and_every_child_cascade_survive_reopen_without_touching_files() {
    let fixture = Fixture::new();
    let files = fixture.0.join("models");
    std::fs::create_dir(&files).unwrap();
    std::fs::write(files.join("synthetic.audio"), b"filesystem-owned").unwrap();
    let store = meeting::initialize(fixture.file(), Metadata::new([5; 16], 7)).unwrap();
    store
        .submit(|tx| {
            meeting::create_meeting(
                tx,
                &json(r#"{"id":"m","title":"Design meeting","sessionID":"core-does-not-exist"}"#),
                fixture::NOW,
            )?;
            meeting::update_meeting(
                tx,
                &"m".into(),
                &json(r#"{"status":"stopping","captureID":"lost","error":"Failed audio details"}"#),
                fixture::NOW,
            )?;
            meeting::put_segment(tx, &json(fixture::SEGMENT))?;
            meeting::put_reference(tx, &"m".into(), &json(fixture::REFERENCE))?;
            meeting::put_finding(tx, &json(fixture::FINDING))?;
            meeting::put_checkpoint(tx, &json(fixture::CHECKPOINT))?;
            meeting::put_proposal(tx, &json(fixture::PROPOSAL))?;
            meeting::put_plan(tx, &json(fixture::PLAN))?;
            meeting::put_approval(tx, &json(fixture::APPROVAL))?;
            meeting::put_job(tx, &json(fixture::JOB))?;
            let failed = changed(
                changed(
                    changed(json(fixture::JOB), "id", JsonValue::String("failed".into())),
                    "status",
                    JsonValue::String("failed".into()),
                ),
                "error",
                JsonValue::String("Failed audio details".into()),
            );
            meeting::put_job(tx, &failed)?;
            meeting::create_meeting(
                tx,
                &json(r#"{"id":"expired","title":"Expired","sessionID":"session"}"#),
                "2000-01-01T00:00:00.000Z",
            )?;
            meeting::create_meeting(
                tx,
                &json(r#"{"id":"active","title":"Active","sessionID":"session"}"#),
                "2000-01-01T00:00:00.000Z",
            )?;
            meeting::update_meeting(
                tx,
                &"active".into(),
                &json(r#"{"status":"recording"}"#),
                "2000-01-01T00:00:00.000Z",
            )?;
            meeting::retain(tx, 30.0, 1_767_225_600_000)
        })
        .unwrap()
        .wait()
        .unwrap();
    {
        let snapshot = store.snapshot().unwrap();
        assert!(
            meeting::get_meeting(&snapshot, &"expired".into())
                .unwrap()
                .is_none()
        );
        assert!(
            meeting::get_meeting(&snapshot, &"active".into())
                .unwrap()
                .is_some()
        );
        assert_eq!(
            meeting::list_meetings(&snapshot, "active", 1)
                .unwrap()
                .len(),
            1
        );
    }
    store.shutdown().unwrap();
    let store = meeting::open(fixture.file()).unwrap();
    store
        .submit(|tx| meeting::recover(tx, fixture::NOW))
        .unwrap()
        .wait()
        .unwrap();
    store
        .submit(|tx| meeting::recover(tx, fixture::NOW))
        .unwrap()
        .wait()
        .unwrap();
    {
        let snapshot = store.snapshot().unwrap();
        let meeting = meeting::get_meeting(&snapshot, &"m".into())
            .unwrap()
            .unwrap();
        assert_eq!(
            field(&meeting, "status"),
            &JsonValue::String("interrupted".into())
        );
        assert_eq!(field(&meeting, "error"), &JsonValue::String("Failed audio details; Capture interrupted; volatile raw audio is unavailable after restart".into()));
        assert_eq!(
            field(&meeting::jobs(&snapshot, &"m".into()).unwrap()[0], "status"),
            &JsonValue::String("interrupted".into())
        );
        assert_eq!(
            field(&meeting::jobs(&snapshot, &"m".into()).unwrap()[1], "error"),
            &JsonValue::String("Failed audio details".into())
        );
        assert_eq!(
            field(
                &meeting::proposals(&snapshot, &"m".into()).unwrap()[0],
                "status"
            ),
            &JsonValue::String("uncertain".into())
        );
        assert!(meeting::plan(&snapshot, &"m".into()).unwrap().is_some());
        assert_eq!(
            meeting::references(&snapshot, &"m".into()).unwrap(),
            vec![json(fixture::REFERENCE)]
        );
        assert_eq!(store.metadata().generation, 7);
    }
    store
        .submit(|tx| meeting::delete_meeting(tx, &"m".into()))
        .unwrap()
        .wait()
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    assert!(
        meeting::segments(&snapshot, &"m".into(), -1, 100)
            .unwrap()
            .is_empty()
    );
    assert!(
        meeting::references(&snapshot, &"m".into())
            .unwrap()
            .is_empty()
    );
    assert!(
        meeting::findings(&snapshot, &"m".into())
            .unwrap()
            .is_empty()
    );
    assert!(
        meeting::checkpoints(&snapshot, &"m".into())
            .unwrap()
            .is_empty()
    );
    assert!(
        meeting::proposals(&snapshot, &"m".into())
            .unwrap()
            .is_empty()
    );
    assert!(meeting::plan(&snapshot, &"m".into()).unwrap().is_none());
    assert!(
        meeting::approvals(&snapshot, &"m".into())
            .unwrap()
            .is_empty()
    );
    assert!(meeting::jobs(&snapshot, &"m".into()).unwrap().is_empty());
    assert!(
        meeting::get_meeting(&snapshot, &"active".into())
            .unwrap()
            .is_some()
    );
    assert_eq!(
        std::fs::read(files.join("synthetic.audio")).unwrap(),
        b"filesystem-owned"
    );
}

#[test]
fn core_and_meeting_transactions_catalogs_generations_and_recovery_are_isolated() {
    let fixture = Fixture::new();
    let core_file = fixture.0.join("core.redb");
    let core_catalog = ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core);
    let core = Store::initialize(
        &core_file,
        Options::core(),
        core_catalog,
        Metadata::new([1; 16], 8),
    )
    .unwrap();
    core.submit(|tx| {
        tx.put::<ycoding_store::resources::KvTable>(&ycoding_store::resources::Kv {
            key: "synthetic-sentinel".into(),
            value: ycoding_store::session::Document::new(json(r#"{"sentinel":"untouched"}"#))?,
            time_created: 0,
            time_updated: 0,
        })
    })
    .unwrap()
    .wait()
    .unwrap();
    let meeting = meeting::initialize(fixture.file(), Metadata::new([2; 16], 3)).unwrap();
    assert!(
        core.submit(|tx| tx.put::<meeting::MeetingTable>(&meeting::Meeting {
            id: "m".into(),
            data: fixture::MEETING.into()
        }))
        .unwrap()
        .wait()
        .is_err()
    );
    assert!(
        meeting
            .snapshot()
            .unwrap()
            .scan::<ycoding_store::session::SessionTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                1
            )
            .is_err()
    );
    meeting
        .submit(|tx| meeting::recover(tx, fixture::NOW))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(core.metadata(), &Metadata::new([1; 16], 8));
    assert_eq!(meeting.metadata(), &Metadata::new([2; 16], 3));
    core.shutdown().unwrap();
    meeting.shutdown().unwrap();
    {
        let db = redb::Database::open(fixture.file()).unwrap();
        let tx = db.begin_write().unwrap();
        {
            let mut table = tx
                .open_table(redb::TableDefinition::<&[u8], &[u8]>::new(
                    "storage_metadata",
                ))
                .unwrap();
            table
                .insert(b"generation".as_slice(), 17_u64.to_be_bytes().as_slice())
                .unwrap();
        }
        tx.commit().unwrap();
    }
    let restored = meeting::open(fixture.file()).unwrap();
    assert_eq!(restored.metadata(), &Metadata::new([2; 16], 17));
    restored
        .submit(|tx| meeting::recover(tx, fixture::NOW))
        .unwrap()
        .wait()
        .unwrap();
    restored.shutdown().unwrap();
    let core = Store::open(&core_file, Options::core(), core_catalog).unwrap();
    assert_eq!(core.metadata(), &Metadata::new([1; 16], 8));
    assert_eq!(
        core.snapshot()
            .unwrap()
            .get::<ycoding_store::resources::KvTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&"synthetic-sentinel".into())
            ]))
            .unwrap()
            .unwrap()
            .value
            .value(),
        &json(r#"{"sentinel":"untouched"}"#)
    );
    core.shutdown().unwrap();
    assert!(Store::open(fixture.file(), Options::core(), Catalog::EMPTY).is_err());
    assert!(meeting::open(&core_file).is_err());
    assert!(meeting::initialize(":memory:", Metadata::new([3; 16], 1)).is_err());
    assert!(meeting::initialize("", Metadata::new([3; 16], 1)).is_err());
    assert!(meeting::open(fixture.0.join("missing.redb")).is_err());
}

#[test]
fn meeting_location_realpath_hash_and_data_home_match_ts_without_creating_resources() {
    let fixture = Fixture::new();
    let location = fixture.0.join("project");
    std::fs::create_dir(&location).unwrap();
    let xdg = fixture.0.join("data");
    let home = fixture.0.join("home");
    let directory = meeting::directory(&location, Some(&xdg), &home).unwrap();
    assert_eq!(directory.parent().unwrap(), xdg.join("ycoding/meeting"));
    assert_eq!(directory.file_name().unwrap().len(), 32);
    assert!(!directory.exists());
    assert_eq!(
        meeting::directory(&location, None, &home)
            .unwrap()
            .parent()
            .unwrap(),
        home.join(".ycoding/data/meeting")
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&location, fixture.0.join("alias")).unwrap();
        assert_eq!(
            meeting::directory(&fixture.0.join("alias"), Some(&xdg), &home).unwrap(),
            directory
        );
        assert_eq!(
            meeting::directory(
                std::path::Path::new("/"),
                Some(std::path::Path::new("/synthetic/data")),
                &home
            )
            .unwrap(),
            PathBuf::from("/synthetic/data/ycoding/meeting/8a5edab282632443219e051e4ade2d1d")
        );
    }
    assert!(meeting::directory(&fixture.0.join("missing"), Some(&xdg), &home).is_err());
}

#[test]
fn sqlite_ascii_search_binary_order_optional_clearing_and_replay_match_ts() {
    let fixture = Fixture::new();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    let store = meeting::initialize(fixture.file(), Metadata::new([8; 16], 1)).unwrap();
    for (id, title) in [
        ("\u{e000}", "ÄBC\u{0000}DEF"),
        ("\u{10000}", "ÄBC\u{0000}DEF"),
    ] {
        let mut input = ycoding_schema::JsonObject::new();
        input.insert("id".into(), JsonValue::String(id.into()));
        input.insert("title".into(), JsonValue::String(title.into()));
        input.insert("sessionID".into(), JsonValue::String("session".into()));
        store
            .submit(move |tx| meeting::create_meeting(tx, &JsonValue::Object(input), fixture::NOW))
            .unwrap()
            .wait()
            .unwrap();
    }
    let snapshot = store.snapshot().unwrap();
    let results = meeting::list_meetings(&snapshot, "", 10).unwrap();
    assert_eq!(
        field(&results[0], "id"),
        &JsonValue::String("\u{e000}".into())
    );
    assert_eq!(
        field(&results[1], "id"),
        &JsonValue::String("\u{10000}".into())
    );
    for query in ["bc", "ä", "Ä", "DEF", "\u{0000}def", "not present"] {
        let oracle = db
            .query_row(
                "SELECT instr(lower(json_extract(?1,'$.title')),lower(?2))>0",
                rusqlite::params![ycoding_schema::stringify_json(&results[0]), query],
                |row| row.get::<_, bool>(0),
            )
            .unwrap();
        assert_eq!(
            meeting::list_meetings(&snapshot, query, 10).unwrap().len(),
            if oracle { 2 } else { 0 },
            "query: {query:?}"
        );
    }
    drop(snapshot);
    store
        .submit(|tx| {
            meeting::update_meeting(
                tx,
                &"\u{e000}".into(),
                &json(r#"{"error":"old","captureID":"capture","status":"error"}"#),
                fixture::NOW,
            )?;
            meeting::clear_optional_fields(
                tx,
                &"\u{e000}".into(),
                &["error", "captureID"],
                fixture::NOW,
            )?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let snapshot = store.snapshot().unwrap();
    let value = meeting::get_meeting(&snapshot, &"\u{e000}".into())
        .unwrap()
        .unwrap();
    let JsonValue::Object(value) = value else {
        panic!()
    };
    assert!(value.get(&"error".into()).is_none());
    assert!(value.get(&"captureID".into()).is_none());
    drop(snapshot);
    let mismatch = changed(
        json(r#"{"id":"\ue000","title":"ÄBC\u0000DEF","sessionID":"session"}"#),
        "title",
        JsonValue::String("Changed".into()),
    );
    assert!(
        store
            .submit(move |tx| meeting::create_meeting(tx, &mismatch, fixture::NOW))
            .unwrap()
            .wait()
            .is_err()
    );
    for days in [-1.0, f64::INFINITY, f64::NAN] {
        assert!(
            store
                .submit(move |tx| meeting::retain(tx, days, 1_767_225_600_000))
                .unwrap()
                .wait()
                .is_err()
        );
    }
}

#[test]
fn schema_time_number_whitespace_and_strict_field_boundaries_match_ts() {
    for now in [
        "2024-02-29T23:59Z",
        "0000-02-29T00:00:00.000Z",
        "2026-01-01T00:00:00+23:59",
    ] {
        let record = meeting::Meeting {
            id: "m".into(),
            data: fixture::MEETING.replace(fixture::NOW, now).into(),
        };
        assert!(
            meeting::MeetingTable::encode(&record).is_ok(),
            "valid timestamp: {now}"
        );
    }
    for now in [
        "2026-02-29T00:00Z",
        "1900-02-29T00:00Z",
        "2026-01-01T24:00Z",
        "2026-01-01T00:00.1Z",
        "2026-01-01T00:00:00+24:00",
        "2026-01-01T00:00:00+00:60",
        "2026-01-01T00:00:00++1:00",
        "2026-01-01T00:00:00+00:+1",
        "2026-01-01T00:00:00",
    ] {
        let record = meeting::Meeting {
            id: "m".into(),
            data: fixture::MEETING.replace(fixture::NOW, now).into(),
        };
        assert!(
            meeting::MeetingTable::encode(&record).is_err(),
            "invalid timestamp: {now}"
        );
    }
    for data in [
        fixture::SEGMENT.replace("\"sequence\":1", "\"sequence\":1.5"),
        fixture::SEGMENT.replace("\"sequence\":1", "\"sequence\":9007199254740992"),
        fixture::SEGMENT.replace("  สวัสดี  ", "\\ufeff\\u00a0"),
        fixture::SEGMENT.replace("\"source\":\"remote\"", "\"source\":\"unknown\""),
    ] {
        let row = meeting::Segment {
            id: "s".into(),
            meeting_id: "m".into(),
            sequence: 1,
            state: "final".into(),
            original_text: "สวัสดี".into(),
            data: data.into(),
        };
        assert!(meeting::SegmentTable::encode(&row).is_err());
    }
}

#[test]
fn passive_reservation_keeps_its_stop_identity_until_the_package_is_saved() {
    let fixture = Fixture::new();
    let store = meeting::initialize(fixture.file(), Metadata::new([9; 16], 1)).unwrap();
    store.submit(|tx| {
        meeting::create_meeting(tx,&json(r#"{"id":"passive","title":"Design","importKey":"source-id","engineeringSessionID":"ses_a","sessionID":"ses_analysis"}"#), fixture::NOW)?;
        meeting::update_meeting(tx,&"passive".into(),&json(r#"{"status":"recording","captureID":"s_source"}"#),fixture::NOW)
    }).unwrap().wait().unwrap();
    store.shutdown().unwrap();
    let store = meeting::open(fixture.file()).unwrap();
    store
        .submit(|tx| {
            meeting::recover(tx, fixture::NOW)?;
            meeting::retain(tx, 0., 1_900_000_000_000)
        })
        .unwrap()
        .wait()
        .unwrap();
    let saved = meeting::get_meeting(&store.snapshot().unwrap(), &"passive".into())
        .unwrap()
        .expect("keep the handle until Stop has settled");
    assert_eq!(field(&saved, "captureID"), &json(r#""s_source""#));
    let delete = |tx: &mut ycoding_store::Write<'_>| meeting::delete_meeting(tx, &"passive".into());
    assert!(store.submit(delete).unwrap().wait().is_err());
    store.submit(|tx| {
        meeting::clear_optional_fields(tx,&"passive".into(), &["captureID"],fixture::NOW)?;
        meeting::update_meeting(tx,&"passive".into(),&json(r#"{"status":"stopped","package":"yminutes://project/demo","coverage":"Partial"}"#),fixture::NOW)
    }).unwrap().wait().expect("complete in place");
    let saved = meeting::get_meeting(&store.snapshot().unwrap(), &"passive".into())
        .unwrap()
        .unwrap();
    assert_eq!(
        field(&saved, "package"),
        &json(r#""yminutes://project/demo""#)
    );
    assert_eq!(field(&saved, "engineeringSessionID"), &json(r#""ses_a""#));
    assert_eq!(field(&saved, "coverage"), &json(r#""Partial""#));
    assert!(store.submit(delete).unwrap().wait().unwrap());
}

#[test]
fn recording_can_finish_on_the_same_row_but_cannot_replace_another_package() {
    let fixture = Fixture::new();
    let store = meeting::initialize(fixture.file(), Metadata::new([9; 16], 1)).unwrap();
    store.submit(|tx| {
        meeting::create_meeting(tx,&json(r#"{"id":"m","title":"Review","sessionID":"ses_analysis","engineeringSessionID":"ses_a","importKey":"recording-file"}"#),fixture::NOW)?;
        meeting::update_meeting(tx,&"m".into(),&json(r#"{"status":"stopped","package":"yminutes://project/demo","coverage":"Complete"}"#),fixture::NOW)
    }).unwrap().wait().expect("attach the resolved package without replacing history");
    assert!(
        store
            .submit(|tx| meeting::update_meeting(
                tx,
                &"m".into(),
                &json(r#"{"package":"yminutes://project/other"}"#),
                fixture::NOW
            ))
            .unwrap()
            .wait()
            .is_err()
    );
}
