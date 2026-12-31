use serde_json::json;
use std::{fs, path::PathBuf};
use ycoding_core::meeting::{
    runtime::review::Query,
    store::{MeetingDatabase, now, to_store, uuid},
};
use ycoding_store::meeting as records;
#[path = "meeting_passive_support/mod.rs"]
mod fixture;
#[path = "meeting_passive_support/media.rs"]
mod meeting_media;
use fixture::World;
use std::time::Duration;
use ycoding_core::exec;
use ycoding_core::meeting::{
    bridge::CaptureMessage,
    capture::SystemAudioTap,
    participant::{Control, Overrides, Start},
    sources::Recording,
};
use ycoding_schema::session;

fn file() -> Recording {
    Recording::File {
        path: "sample.wav".into(),
        provider: "replay".into(),
        replay: Some("replay.jsonl".into()),
        model: None,
    }
}

struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("meeting-passive-{}", uuid().unwrap()));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn query(meeting: Option<&str>) -> Query {
    Query {
        meeting: meeting.map(str::to_owned),
        search: String::new(),
        cursor: None,
        limit: 40,
        segment: None,
        finding: None,
    }
}

#[compio::test]
async fn reconnect_keeps_unfinished_yminutes_source_and_session_distinct_from_participants() {
    let root = Root::new();
    let path = root.0.join("meetings.redb");
    let database = MeetingDatabase::open(&path).unwrap();
    let input = to_store(&json!({
        "id":"meet_pending", "title":"Pending import", "engineeringSessionID":"ses_one",
        "importKey":"input-identity"
    }))
    .unwrap();
    database
        .write(move |tx| records::create_meeting(tx, &input, &now()))
        .await
        .unwrap();
    database.close().await.unwrap();
    let database = MeetingDatabase::open(&path).unwrap();
    database.recover().await.unwrap();
    let page = database.review(query(Some("meet_pending"))).await.unwrap();
    database.close().await.unwrap();
    assert_eq!(page.cards.len(), 1);
    assert_eq!(page.cards[0].summary.session_id.as_deref(), Some("ses_one"));
    assert_eq!(page.cards[0].summary.status, "interrupted");
    assert_eq!(page.cards[0].source, "YMinutes");
    assert!(page.moments.is_empty());
}

#[compio::test]
async fn an_explicit_gap_is_not_a_quote_and_a_missing_frame_needs_no_mcp_call() {
    let world = World::new(None).await;
    world.sample();
    let runtime = world.meeting.runtime();
    let id = world
        .meeting
        .import_recording(&world.minutes(), "gap", "Sample", file())
        .await
        .unwrap();
    let page = runtime.database().review(query(Some(&id))).await.unwrap();
    assert!(!id.starts_with("meet_passive_"));
    assert!(
        world
            .meeting
            .start_passive(&world.minutes(), "gap", "Sample", selected())
            .await
            .is_err_and(|e| e.contains("another import"))
    );
    assert!(world.calls("start").is_empty());
    assert_eq!(page.moments.len(), 2);
    assert!(page.cards[0].coverage.contains("Partial"));
    assert!(page.cards[0].coverage.contains("gap"));
    let first = &page.moments[0];
    assert_eq!(first["text"], "ไม่บังคับ data_date");
    assert_eq!(first["translatedText"], "data_date is not required");
    assert_eq!(first["targetLanguage"], "en");
    assert_eq!(page.moments[1]["state"], "temporary");
    let row = runtime.database().retained(&id).await.unwrap();
    let handle = row["package"].as_str().unwrap();
    let before = world.calls("status").len();
    assert!(
        world
            .minutes()
            .artifact(handle, first, "frame")
            .await
            .is_err_and(|e| e.contains("No frame"))
    );
    assert_eq!(world.calls("status").len(), before);
    assert!(world.calls("get_screenshot").is_empty());
    let clip = world
        .minutes()
        .artifact(handle, first, "clip")
        .await
        .unwrap();
    assert!(clip.handle.ends_with(".wav"));
    assert!(clip.handle.starts_with(&format!(
        "{}/clips/",
        handle.strip_suffix("/package").unwrap()
    )));
    assert_eq!(clip.descriptor["chunk_bytes"], 524288);
    assert_eq!(clip.descriptor["sha256"].as_str().unwrap().len(), 64);
    world.minutes().recheck_artifact(&clip).await.unwrap();
    let mut stale = world.minutes();
    stale.project.current = &|| false;
    assert!(stale.recheck_artifact(&clip).await.is_err());
    let wrong = format!(
        "yminutes://{}/{}",
        "0".repeat(32),
        handle.split('/').nth(3).unwrap().to_owned() + "/package"
    );
    let before = world.calls("status").len();
    assert!(
        world
            .minutes()
            .artifact(&wrong, first, "clip")
            .await
            .is_err()
    );
    assert_eq!(world.calls("status").len(), before);
    assert_eq!(world.calls("get_clip").len(), 1);
    assert_eq!(world.calls("ingest").len(), 1);
    world.finish().await;
}

#[compio::test]
async fn uncertain_ingest_is_not_resent_by_changing_the_nonce_or_title() {
    let mut world = World::new(None).await;
    world.sample();
    fs::write(world.home.join("lose-ingest"), "").unwrap();
    let import = world
        .meeting
        .import_recording(&world.minutes(), "one", "Sample", file())
        .await;
    assert!(import.is_err());
    assert_eq!(world.calls("ingest").len(), 1);
    world.restart().await;
    let runtime = world.meeting.runtime();
    assert!(
        world
            .meeting
            .import_recording(&world.minutes(), "two", "Rename", file())
            .await
            .is_err()
    );
    assert_eq!(world.calls("ingest").len(), 1);
    assert_eq!(
        runtime
            .database()
            .review(query(None))
            .await
            .unwrap()
            .cards
            .len(),
        1
    );
    world.finish().await;
}

fn selected() -> Recording {
    Recording::Passive {
        provider: "openai".into(),
        track: "mic".into(),
        device: "mic-1".into(),
        model: Some("gpt-live-transcribe".into()),
    }
}

fn participant() -> Start {
    Start {
        request_id: "room".into(),
        session_id: session::Id::new("ses_room").unwrap(),
        title: "Live".into(),
        engineering_model: None,
        live: Overrides::default(),
        capture: None,
    }
}

#[compio::test]
async fn one_authorized_source_reopens_without_starting_or_retranscribing() {
    let world = World::new(None).await;
    let owner = &world.meeting;
    let minutes = world.minutes();
    let id = owner
        .start_passive(&minutes, "capture", "Review", selected())
        .await
        .unwrap();
    assert_eq!(
        id,
        owner
            .start_passive(&minutes, "capture", "Review", selected())
            .await
            .unwrap()
    );
    assert!(
        owner
            .start_passive(&minutes, "another", "Review", selected())
            .await
            .is_err()
    );
    assert!(
        owner
            .start_passive(&minutes, "capture", "Changed", selected())
            .await
            .is_err()
    );
    let page = owner.database().review(query(Some(&id))).await.unwrap();
    let card = &page.cards[0];
    assert!(
        id.starts_with("meet_passive_"),
        "passive-start must return a stoppable meeting ID"
    );
    assert_eq!(card.summary.meeting_id, id);
    assert!(card.summary.meeting_id.starts_with("meet_passive_"));
    assert_eq!(card.source, "YMinutes");
    assert_eq!(card.summary.status, "recording");
    assert_eq!(card.summary.session_id.as_deref(), Some("ses_meeting"));
    assert!(
        owner
            .start(participant(), async {
                panic!("participant must not be created")
            })
            .await
            .is_err()
    );
    assert!(
        owner
            .runtime()
            .control(json!({"action":"start"}))
            .await
            .is_err()
    );
    assert!(
        owner
            .runtime()
            .capture(CaptureMessage::Start {
                capture_id: "tab".into(),
                microphone: true
            })
            .await
            .is_err()
    );
    assert!(owner.runtime().stop_capture(&id).await.is_err());
    assert!(
        owner
            .runtime()
            .start_native_capture_with::<SystemAudioTap>("native", || {
                panic!("the host tap must not open during a passive capture")
            })
            .await
            .is_err_and(|error| error.0.contains("YMinutes"))
    );
    assert!(owner.database().delete_meeting(&id).await.is_err());
    assert!(
        owner
            .import_recording(&minutes, "file", "No overlap", file())
            .await
            .is_err()
    );
    let mut other = world.session.clone();
    other.id = session::Id::new("ses_two").unwrap();
    let mut wrong = world.minutes();
    wrong.project.session = &other;
    assert!(owner.stop_passive(&wrong, &id).await.is_err());
    assert!(owner.stop_passive(&minutes, "other").await.is_err());
    assert!(world.calls("stop").is_empty());
    assert_eq!(
        world.calls("start"),
        vec![
            json!({"record":false,"provider":"openai","model":"gpt-live-transcribe","sources":{"mic":"mic-1"}})
        ]
    );
    assert_eq!(world.calls("open"), vec![json!({"mic":"mic-1"})]);
    assert_eq!(owner.stop_passive(&minutes, &id).await.unwrap(), id);
    assert_eq!(owner.stop_passive(&minutes, &id).await.unwrap(), id);
    let row = owner.database().retained(&id).await.unwrap();
    assert_eq!(row["status"], "stopped");
    assert!(row.get("captureID").is_none());
    let handle = row["package"].as_str().unwrap();
    assert!(
        owner
            .import_recording(
                &minutes,
                "capture",
                "Review",
                Recording::Package(handle.into())
            )
            .await
            .is_err_and(|e| e.contains("another import"))
    );
    assert_eq!(
        owner
            .import_recording(
                &minutes,
                "package",
                "Replay",
                Recording::Package(handle.into())
            )
            .await
            .unwrap(),
        id
    );
    assert_eq!(world.calls("provider").len(), 1);
    assert_eq!(world.calls("stop").len(), 1);
    assert_eq!(world.calls("closed").len(), 1);
    assert!(world.calls("ingest").is_empty());
    assert_eq!(
        owner
            .database()
            .review(query(None))
            .await
            .unwrap()
            .cards
            .len(),
        1
    );
    let detail = owner.database().review(query(Some(&id))).await.unwrap();
    assert_eq!(detail.moments.len(), 1);
    assert_eq!(detail.moments[0]["text"], "ไม่บังคับ data_date");
    assert_eq!(detail.moments[0]["track"], "mic");
    assert_eq!(detail.moments[0]["source"], "microphone");
    assert_eq!(detail.moments[0]["evidenceRevision"], 2);
    assert!(
        minutes
            .artifact(handle, &detail.moments[0], "clip")
            .await
            .is_err()
    );
    assert!(
        owner
            .start_passive(&minutes, "capture", "Review", selected())
            .await
            .is_err()
    );
    world.finish().await;
}

#[compio::test]
async fn remote_then_silent_screen_never_adds_an_audio_source_or_invents_speech() {
    let world = World::new(None).await;
    let owner = &world.meeting;
    let minutes = world.minutes();
    let remote = Recording::Passive {
        provider: "openai".into(),
        track: "remote".into(),
        device: "loopback-2".into(),
        model: None,
    };
    let id = owner
        .start_passive(&minutes, "remote", "Review", remote)
        .await
        .unwrap();
    assert_eq!(owner.stop_passive(&minutes, &id).await.unwrap(), id);
    let detail = owner.database().review(query(Some(&id))).await.unwrap();
    assert_eq!(detail.cards[0].summary.status, "stopped");
    assert_eq!(detail.moments.len(), 1);
    assert_eq!(detail.moments[0]["track"], "remote");
    assert_eq!(detail.moments[0]["source"], "remote");
    let screen = Recording::Passive {
        provider: "google".into(),
        track: "screen".into(),
        device: "window-3".into(),
        model: None,
    };
    assert!(
        owner
            .start_passive(&minutes, "screen", "Review", screen)
            .await
            .is_err_and(|e| e.contains("screen"))
    );
    let page = owner.database().review(query(None)).await.unwrap();
    assert_eq!(page.cards.len(), 1);
    assert_eq!(page.cards[0].summary.meeting_id, id);
    assert_eq!(
        world.calls("start"),
        vec![json!({"record":false,"provider":"openai","sources":{"remote":"loopback-2"}})]
    );
    assert_eq!(world.calls("open"), vec![json!({"remote":"loopback-2"})]);
    assert_eq!(world.calls("provider"), vec![json!(1)]);
    assert_eq!(world.calls("stop").len(), 1);
    assert_eq!(world.calls("closed").len(), 1);
    assert!(world.calls("ingest").is_empty());
    world.finish().await;
}

#[compio::test]
async fn participant_denies_passive_and_import_before_any_external_call() {
    let world = World::new(None).await;
    let owner = &world.meeting;
    let ready = owner
        .start(participant(), async {
            Ok(session::Id::new("ses_room").unwrap())
        })
        .await
        .unwrap();
    assert!(
        owner
            .start_passive(&world.minutes(), "capture", "Review", selected())
            .await
            .is_err()
    );
    assert!(
        owner
            .import_recording(&world.minutes(), "file", "Review", file())
            .await
            .is_err()
    );
    assert!(world.calls("start").is_empty());
    assert!(world.calls("ingest").is_empty());
    owner
        .control(&ready.meeting_id, "leave", Control::Leave)
        .await
        .unwrap();
    world.finish().await;
}

#[compio::test]
async fn invalid_selection_denied_stop_and_stale_ownership_cannot_start_a_capture() {
    for deny in [None, Some("yminutes_stop"), Some("yminutes_start")] {
        let world = World::new(deny).await;
        let owner = &world.meeting;
        let mut minutes = world.minutes();
        if deny.is_none() {
            for (provider, track, device, model) in [
                ("openai", "mic", "", None),
                ("auto", "remote", "loopback-2", None),
                ("openai", "mic,remote", "mic-1", None),
                ("openai", "screen", "window-3", None),
                ("google", "screen", "window-3", None),
                ("google", "screen", "window-3", Some("gemini-4-live")),
                ("openai", "mic", "mic-1", Some("gpt-live-1.2")),
                ("google", "remote", "loopback-2", Some("gemini-4-live")),
                (
                    "google",
                    "screen",
                    "window-3",
                    Some("gemini-transcribe-live-1"),
                ),
                ("openai", "mic", "mic-1", Some("gemini-4-live")),
            ] {
                let source = Recording::Passive {
                    provider: provider.into(),
                    track: track.into(),
                    device: device.into(),
                    model: model.map(str::to_owned),
                };
                assert!(
                    owner
                        .start_passive(&minutes, "capture", "Test", source)
                        .await
                        .is_err()
                );
            }
            assert!(
                owner
                    .database()
                    .review(query(None))
                    .await
                    .unwrap()
                    .cards
                    .is_empty()
            );
            minutes.project.current = &|| false;
        }
        assert!(
            owner
                .start_passive(&minutes, "capture", "Test", selected())
                .await
                .is_err()
        );
        assert!(world.calls("start").is_empty());
        assert!(world.calls("open").is_empty());
        assert!(world.calls("provider").is_empty());
        assert_eq!(world.service.tools().await.unwrap().len(), 12);
        world.finish().await;
    }
}

#[compio::test]
async fn teardown_stops_before_mcp_and_recovers_the_same_package_after_restart() {
    let mut world = World::new(None).await;
    let id = world
        .meeting
        .start_passive(&world.minutes(), "capture", "Review", selected())
        .await
        .unwrap();
    world.restart().await;
    assert_eq!(world.calls("closed").len(), 1);
    assert_eq!(world.calls("stop").len(), 1);
    let row = world.meeting.database().retained(&id).await.unwrap();
    let page = world
        .meeting
        .database()
        .review(query(Some(&id)))
        .await
        .unwrap();
    assert_eq!(page.cards[0].summary.meeting_id, id);
    assert!(
        page.cards[0]
            .summary
            .meeting_id
            .starts_with("meet_passive_")
    );
    assert_eq!(
        page.cards[0].summary.session_id.as_deref(),
        Some("ses_meeting")
    );
    assert_eq!(page.cards[0].source, "YMinutes");
    assert_eq!(row["status"], "interrupted");
    assert!(row["package"].is_string());
    assert_eq!(
        world
            .meeting
            .stop_passive(&world.minutes(), &id)
            .await
            .unwrap(),
        id
    );
    assert_eq!(world.calls("stop").len(), 1);
    assert_eq!(world.calls("start").len(), 1);
    assert!(world.calls("ingest").is_empty());
    assert_eq!(
        world
            .meeting
            .database()
            .review(query(Some(&id)))
            .await
            .unwrap()
            .moments
            .len(),
        1
    );
    world.finish().await;
}

#[compio::test]
async fn lost_stop_receipt_is_resolved_by_status_not_a_second_stop() {
    let world = World::new(None).await;
    let id = world
        .meeting
        .start_passive(&world.minutes(), "capture", "Review", selected())
        .await
        .unwrap();
    fs::write(world.home.join("lose-stop"), "").unwrap();
    assert_eq!(
        world
            .meeting
            .stop_passive(&world.minutes(), &id)
            .await
            .unwrap(),
        id
    );
    assert_eq!(world.calls("stop").len(), 1);
    assert_eq!(world.calls("closed").len(), 1);
    assert_eq!(world.calls("provider").len(), 1);
    assert!(!world.calls("status").is_empty());
    assert_eq!(
        world.meeting.database().retained(&id).await.unwrap()["status"],
        "stopped"
    );
    world.finish().await;
}

#[compio::test]
async fn cancelled_stop_keeps_the_capture_for_status_recovery_without_resending_stop() {
    let world = World::new(None).await;
    let minutes = world.minutes();
    let owner = &world.meeting;
    let id = owner
        .start_passive(&minutes, "stop", "Review", selected())
        .await
        .unwrap();
    let original = owner.database().retained(&id).await.unwrap();
    fs::write(world.home.join("hold-stop"), "").unwrap();
    {
        let stopped = async {
            while world.calls("stopped").is_empty() {
                exec::yield_now().await;
            }
        };
        let pending = owner.stop_passive(&minutes, &id);
        let first = exec::timeout(
            Duration::from_secs(8),
            futures_util::future::select(Box::pin(pending), Box::pin(stopped)),
        )
        .await
        .unwrap();
        assert!(matches!(first, futures_util::future::Either::Right(_)));
    }
    owner.runtime().settled().await;
    let pending = owner.database().retained(&id).await.unwrap();
    assert_eq!(pending["status"], "interrupted");
    assert_eq!(pending["captureID"], original["captureID"]);
    assert_eq!(world.calls("stopped"), vec![original["captureID"].clone()]);
    assert!(world.calls("get_timeline").is_empty());
    assert_eq!(owner.stop_passive(&minutes, &id).await.unwrap(), id);
    assert_eq!(world.calls("stop").len(), 1);
    assert_eq!(world.calls("closed").len(), 1);
    assert_eq!(world.calls("start").len(), 1);
    assert!(world.calls("ingest").is_empty());
    let finished = owner.database().retained(&id).await.unwrap();
    assert_eq!(finished["status"], "stopped");
    assert!(finished["package"].is_string());
    assert!(finished.get("captureID").is_none());
    world.finish().await;
}

#[compio::test]
async fn retained_package_recovers_a_lost_page_without_another_ingest_or_meeting() {
    let mut world = World::new(None).await;
    world.sample();
    fs::write(world.home.join("lose-timeline"), "").unwrap();
    assert!(
        world
            .meeting
            .import_recording(&world.minutes(), "upload", "Sample", file())
            .await
            .is_err()
    );
    let history = world.meeting.database().review(query(None)).await.unwrap();
    assert_eq!(history.cards.len(), 1);
    let id = &history.cards[0].summary.meeting_id;
    let before = world.meeting.database().retained(id).await.unwrap();
    assert_eq!(before["status"], "interrupted");
    let handle = before["package"].as_str().unwrap();
    assert!(
        world
            .meeting
            .database()
            .review(query(Some(id)))
            .await
            .unwrap()
            .moments
            .is_empty()
    );
    world.restart().await;
    fs::remove_file(world.home.join("lose-timeline")).unwrap();
    let minutes = world.minutes();
    let open = || Recording::Package(handle.to_owned());
    assert!(
        world
            .meeting
            .import_recording(&minutes, "upload", "Sample", open())
            .await
            .is_err()
    );
    assert_eq!(
        world
            .meeting
            .import_recording(&minutes, "reopen", "Retained", open())
            .await
            .unwrap(),
        *id
    );
    let after = world.meeting.database().retained(id).await.unwrap();
    assert_eq!(after["status"], "stopped");
    assert_eq!(before["sessionID"], after["sessionID"]);
    assert_eq!(
        world
            .meeting
            .import_recording(&minutes, "upload", "Sample", file())
            .await
            .unwrap(),
        *id
    );
    assert_eq!(
        world
            .meeting
            .database()
            .review(query(Some(id)))
            .await
            .unwrap()
            .moments
            .len(),
        2
    );
    assert_eq!(
        world
            .meeting
            .database()
            .review(query(None))
            .await
            .unwrap()
            .cards
            .len(),
        1
    );
    assert_eq!(world.calls("ingest").len(), 1);
    assert_eq!(world.calls("get_timeline").len(), 2);
    world.finish().await;
}

#[compio::test]
async fn wrong_status_cannot_stop_another_capture_and_a_corrected_status_can_recover() {
    let world = World::new(None).await;
    let minutes = world.minutes();
    let id = world
        .meeting
        .start_passive(&minutes, "start", "Sample", selected())
        .await
        .unwrap();
    fs::write(world.home.join("wrong-session"), "").unwrap();
    assert!(world.meeting.stop_passive(&minutes, &id).await.is_err());
    assert!(world.calls("stop").is_empty());
    let pending = world.meeting.database().retained(&id).await.unwrap();
    assert_eq!(pending["status"], "interrupted");
    assert!(pending["captureID"].is_string());
    assert!(world.meeting.database().delete_meeting(&id).await.is_err());
    fs::remove_file(world.home.join("wrong-session")).unwrap();
    assert_eq!(world.meeting.stop_passive(&minutes, &id).await.unwrap(), id);
    assert_eq!(
        world.calls("stop"),
        vec![json!({"session_id":pending["captureID"]})]
    );
    assert_eq!(world.calls("open").len(), 1);
    world.finish().await;
}

#[compio::test]
async fn disconnect_preserves_the_capture_identity_and_reconnect_only_reads_status() {
    let world = World::new(None).await;
    let id = world
        .meeting
        .start_passive(&world.minutes(), "source", "Sample", selected())
        .await
        .unwrap();
    let db = world.meeting.database();
    let captured = db.retained(&id).await.unwrap();
    world.service.disconnect("yminutes").await.unwrap();
    let pending = exec::timeout(Duration::from_secs(5), async {
        loop {
            let row = db.retained(&id).await.unwrap();
            if row["status"] == "interrupted" {
                break row;
            }
            exec::yield_now().await;
        }
    })
    .await
    .expect("a disconnected capture must not appear to be recording");
    assert_eq!(pending["captureID"], captured["captureID"]);
    assert!(db.delete_meeting(&id).await.is_err());
    assert!(
        world
            .meeting
            .stop_passive(&world.minutes(), &id)
            .await
            .is_err()
    );
    world.reconnect().await;
    assert_eq!(
        world
            .meeting
            .stop_passive(&world.minutes(), &id)
            .await
            .unwrap(),
        id
    );
    assert_eq!(
        world.calls("status"),
        vec![json!({"session_id":captured["captureID"]})]
    );
    assert!(world.calls("stop").is_empty());
    assert_eq!(world.calls("start").len(), 1);
    assert_eq!(world.calls("provider").len(), 1);
    assert!(world.calls("ingest").is_empty());
    assert_eq!(db.retained(&id).await.unwrap()["status"], "stopped");
    world.finish().await;
}

#[compio::test]
async fn cancelling_an_unacknowledged_start_fences_the_device_and_consumes_the_nonce() {
    let world = World::new(None).await;
    fs::write(world.home.join("hold-start"), "").unwrap();
    let minutes = world.minutes();
    let mut pending = Box::pin(
        world
            .meeting
            .start_passive(&minutes, "held", "Sample", selected()),
    );
    {
        let started = async {
            while world.calls("started").is_empty() {
                exec::yield_now().await;
            }
        };
        let first = exec::timeout(
            Duration::from_secs(15),
            futures_util::future::select(&mut pending, Box::pin(started)),
        )
        .await
        .unwrap();
        assert!(matches!(first, futures_util::future::Either::Right(_)));
    }
    assert!(
        world
            .meeting
            .start_passive(&minutes, "other", "Sample", selected())
            .await
            .is_err()
    );
    assert!(
        world
            .meeting
            .start(participant(), async { panic!("no competing participant") })
            .await
            .is_err()
    );
    drop(pending);
    exec::timeout(Duration::from_secs(10), world.meeting.runtime().settled())
        .await
        .unwrap();
    let page = world.meeting.database().review(query(None)).await.unwrap();
    assert_eq!(page.cards.len(), 1);
    assert_eq!(page.cards[0].summary.status, "interrupted");
    assert!(
        world
            .meeting
            .start_passive(&minutes, "held", "Sample", selected())
            .await
            .is_err()
    );
    assert_eq!(world.calls("open").len(), 1);
    assert_eq!(world.calls("start").len(), 1);
    assert!(world.calls("stop").is_empty());
    world.finish().await;
}
