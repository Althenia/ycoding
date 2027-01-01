use super::*;
use crate::meeting::config::MeetingConfig;
use crate::meeting::participant::Coordinator;
use crate::meeting::service::{MeetingService, ServiceOptions};
use crate::resources::credential;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicU64, Ordering};
use ycoding_store::{Catalog, Metadata, Options as StoreOptions, Store, resources};
use yecho_sdk::{
    Cancellation, Credentials, Ending, Grant, Host, Outcome, PrivateAudio, Profile, RoomClaim,
    Segment, State, Target, now_ms,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ycoding-yecho-host-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn open_meeting_db(dir: &Path) -> MeetingDatabase {
    MeetingDatabase::open(&dir.join("meetings.redb")).unwrap()
}

fn open_empty_cred_store() -> (Store, credential::Service) {
    let store = Store::disposable(
        StoreOptions::core(),
        Catalog::new(1, resources::TABLES),
        Metadata::new([7; 16], 1),
    )
    .unwrap();
    let creds = credential::Service::new(store.client());
    (store, creds)
}

fn expect_route_err(result: Result<ValidatedRoute>) -> Error {
    match result {
        Err(err) => err,
        Ok(_) => panic!("expected validate_route to fail"),
    }
}

#[compio::test]
async fn empty_host_reports_disabled_media_fails_closed_and_releases_without_cycle() {
    let dir = TempDir::new("empty");
    let db = open_meeting_db(dir.path());
    let (store, creds) = open_empty_cred_store();
    let host = YechoHost::open(dir.path().to_path_buf(), db.clone(), Some(creds)).unwrap();
    let weak = host.inner_weak();

    assert!(!host.capabilities().private_playback);
    assert_eq!(host.pending_room(), None);
    assert!(!host.has_pending_room().unwrap());
    assert_eq!(host.event_cursor(), 0);
    assert!(host.call_record("missing").is_none());

    for (provider, account) in [
        ("openai", "default"),
        ("google", "default"),
        ("discord", "default"),
        ("attendee", "default"),
    ] {
        assert_eq!(
            host.resolve(provider, account).unwrap_err().code,
            "credential_unavailable"
        );
    }

    let empty_audio = PrivateAudio::complete(Vec::new());
    assert_eq!(
        host.play_private(&empty_audio, &Cancellation::default(), &mut |_| {})
            .unwrap_err()
            .code,
        "host_unavailable"
    );
    let cancelled = Cancellation::default();
    cancelled.cancel();
    assert_eq!(
        host.play_private(&empty_audio, &cancelled, &mut |_| {})
            .unwrap_err()
            .code,
        "cancelled"
    );
    let stats = host.playback_stats();
    assert_eq!(stats.samples, 0);
    assert_eq!(stats.chunks, 0);
    assert!(!stats.completed);
    assert!(!stats.cancelled);

    assert_eq!(
        host.system_voice("default", " ", &Cancellation::default())
            .unwrap_err()
            .code,
        "invalid_text"
    );
    assert_eq!(
        host.system_voice("default", "check", &Cancellation::default())
            .unwrap_err()
            .code,
        "host_unavailable"
    );

    let now = now_ms();
    assert_eq!(
        host.begin_call("missing", "tab", now).unwrap_err().code,
        "retention_consent"
    );
    assert_eq!(
        host.append(
            "missing",
            &Segment {
                id: 1,
                speaker: None,
                text: String::new(),
                finalised: false,
                at_ms: now,
            },
        )
        .unwrap_err()
        .code,
        "yecho_storage"
    );
    assert_eq!(
        host.finish(
            "missing",
            now,
            &Outcome {
                ending: Ending::Stopped,
                reason: "stopped",
                complete: false,
            },
        )
        .unwrap_err()
        .code,
        "yecho_storage"
    );
    assert_eq!(
        host.recap_consent("missing", &[]).unwrap_err().code,
        "yecho_storage"
    );
    assert_eq!(
        host.authorize_recap("missing", "openai", "default")
            .unwrap_err()
            .code,
        "recap_permission"
    );
    assert_eq!(
        host.inner
            .check_binding_current("missing")
            .unwrap_err()
            .code,
        "recap_route"
    );

    // Closed MeetingDatabase must fail closed rather than silently returning no pending room.
    db.close().await.unwrap();
    assert_eq!(host.has_pending_room().unwrap_err().code, "yecho_storage");
    assert_eq!(
        host.claim_room(&RoomClaim {
            id: "attempt_closed".into(),
            destination: "meet".into(),
        })
        .unwrap_err()
        .code,
        "yecho_storage"
    );

    host.shutdown().unwrap();
    drop(host);
    assert_eq!(weak.strong_count(), 0);
    store.shutdown().unwrap();
}

#[compio::test]
#[ignore = "requires YCODING_TEST_YECHO_PCM with offline 24 kHz mono signed little-endian PCM"]
async fn private_stream_reaches_only_the_file_and_stops_on_cancellation() {
    use std::io::Write;

    struct PcmFile(fs::File);
    impl PrivateAudioSink for PcmFile {
        fn write(&self, pcm: &[i16], cancel: &Cancellation) -> Result<()> {
            cancel.check()?;
            assert!(!pcm.is_empty() && pcm.len() <= 960);
            let bytes: Vec<_> = pcm.iter().flat_map(|sample| sample.to_le_bytes()).collect();
            (&self.0)
                .write_all(&bytes)
                .map_err(|_| Error::new("io", "Cannot write private PCM file"))
        }
    }

    let path = PathBuf::from(std::env::var_os("YCODING_TEST_YECHO_PCM").unwrap());
    let meta = fs::symlink_metadata(&path).unwrap();
    assert!(meta.is_file() && (1921..=480_000).contains(&meta.len()));
    let bytes = fs::read(path).unwrap();
    assert_eq!(bytes.len() % 2, 0);
    let samples: Vec<_> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(i16::from_le_bytes)
        .collect();
    let dir = TempDir::new("playback");
    let output = dir.path().join("output.pcm");
    let db = open_meeting_db(dir.path());
    let host = YechoHost::open_with(
        dir.path().to_path_buf(),
        db.clone(),
        None,
        Some(Arc::new(PcmFile(fs::File::create_new(&output).unwrap()))),
        None,
        Options::default(),
    )
    .unwrap();
    let audio = PrivateAudio::stream(samples.len());
    assert_eq!(audio.write(&samples), samples.len());
    assert_eq!(audio.write(&samples), 0);
    audio.finish();
    let mut blocks = 0;
    host.play_private(&audio, &Cancellation::default(), &mut |_| blocks += 1)
        .unwrap();
    assert_eq!(blocks, samples.len().div_ceil(960));
    assert_eq!(fs::read(&output).unwrap(), bytes);
    assert!(host.playback_stats().peak_level > 0.0);
    let cancel = Cancellation::default();
    let interrupted = PrivateAudio::complete(samples);
    assert!(
        host.play_private(&interrupted, &cancel, &mut |_| cancel.cancel())
            .is_err()
    );
    assert_eq!(fs::read(output).unwrap(), bytes);
    assert!(host.playback_stats().cancelled);
    host.shutdown().unwrap();
    db.close().await.unwrap();
}

#[compio::test]
async fn empty_host_room_claim_survives_restart_and_blocks_second_attempt() {
    let dir = TempDir::new("claim");
    let db = open_meeting_db(dir.path());
    let host = YechoHost::open(dir.path().to_path_buf(), db.clone(), None).unwrap();
    host.engine().select(Profile::system()).unwrap();
    let generation = host
        .engine()
        .prepare(Target::Rehearsal, Grant::private())
        .unwrap();
    host.engine().leave(generation).unwrap();
    assert!(host.poll_events().unwrap().events_processed > 0);
    assert_eq!(host.poll_events().unwrap().events_processed, 0);

    let first = RoomClaim {
        id: "attempt_one".into(),
        destination: "meet".into(),
    };
    let second = RoomClaim {
        id: "attempt_two".into(),
        destination: "discord".into(),
    };

    host.claim_room(&first).unwrap();
    host.claim_room(&first).unwrap();
    assert_eq!(host.claim_room(&second).unwrap_err().code, "pending_room");
    assert_eq!(
        host.release_room("wrong_id").unwrap_err().code,
        "pending_room"
    );

    #[cfg(unix)]
    {
        let meta = fs::symlink_metadata(YechoHost::state_path(dir.path())).unwrap();
        assert_eq!(meta.permissions().mode() & 0o077, 0);
    }

    host.shutdown().unwrap();

    let reopened = YechoHost::open(dir.path().to_path_buf(), db.clone(), None).unwrap();
    assert_eq!(reopened.event_cursor(), 0);
    assert_eq!(reopened.pending_room(), Some(first.clone()));
    assert_eq!(reopened.snapshot().pending_room, Some(first));
    assert_eq!(
        reopened.claim_room(&second).unwrap_err().code,
        "pending_room"
    );

    reopened.release_room("attempt_one").unwrap();
    assert_eq!(reopened.pending_room(), None);
    reopened.shutdown().unwrap();
    db.close().await.unwrap();
}

#[compio::test]
async fn empty_host_rejects_invalid_attendee_files_and_ignores_discord_token_file() {
    let dir = TempDir::new("files");
    let db = open_meeting_db(dir.path());
    let (store, creds) = open_empty_cred_store();
    let host = YechoHost::open(dir.path().to_path_buf(), db.clone(), Some(creds)).unwrap();

    let attendee_path = dir.path().join("attendee.token");
    assert_eq!(
        host.resolve("attendee", "default").unwrap_err().code,
        "credential_unavailable"
    );

    // Empty file rejected.
    fs::write(&attendee_path, "").unwrap();
    #[cfg(unix)]
    fs::set_permissions(&attendee_path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        host.resolve("attendee", "default").unwrap_err().code,
        "credential_unavailable"
    );

    // Oversized file (>514 bytes) rejected.
    fs::write(&attendee_path, "a".repeat(600)).unwrap();
    #[cfg(unix)]
    fs::set_permissions(&attendee_path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        host.resolve("attendee", "default").unwrap_err().code,
        "credential_unavailable"
    );

    // Group/world-readable file rejected.
    #[cfg(unix)]
    {
        fs::write(&attendee_path, "x\n").unwrap();
        fs::set_permissions(&attendee_path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            host.resolve("attendee", "default").unwrap_err().code,
            "credential_unavailable"
        );

        // Symlink rejected.
        let target = dir.path().join("other");
        fs::write(&target, "x\n").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let _ = fs::remove_file(&attendee_path);
        std::os::unix::fs::symlink(&target, &attendee_path).unwrap();
        assert_eq!(
            host.resolve("attendee", "default").unwrap_err().code,
            "credential_unavailable"
        );
    }

    // Discord bot token must come only from credential::Service, never discord.token.
    let discord_path = dir.path().join("discord.token");
    fs::write(&discord_path, "x\n").unwrap();
    #[cfg(unix)]
    fs::set_permissions(&discord_path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        host.resolve("discord", "default").unwrap_err().code,
        "credential_unavailable"
    );

    host.shutdown().unwrap();
    db.close().await.unwrap();
    store.shutdown().unwrap();
}

#[test]
fn route_validation_rejects_system_voice_public_tab_and_missing_consent() {
    let now = now_ms();
    let expired = now.saturating_sub(1);

    let system_tab = RouteRequest {
        surface: SurfaceMode::PrivateMeetTab,
        participation: ParticipationMode::Copilot,
        audience: Audience::Private,
        target: Target::Tab,
        profile: Profile::system(),
        consent: ConsentGrant::default(),
        reviewed: false,
        reviewed_context: String::new(),
        owner_allowed_all_speech: false,
        meeting_id: None,
    };
    assert_eq!(
        expect_route_err(validate_route(system_tab.clone())).code,
        "local_voice"
    );

    let mut public_tab = system_tab.clone();
    public_tab.participation = ParticipationMode::AddressedParticipant;
    public_tab.audience = Audience::PublicRoom;
    assert_eq!(
        expect_route_err(validate_route(public_tab)).code,
        "mode_mismatch"
    );

    let mut missing_processing = system_tab.clone();
    missing_processing.profile.id = "google_default".into();
    missing_processing.profile.provider = "google".into();
    missing_processing.profile.model = "gemini-4-live".into();
    missing_processing.profile.voice = "Charon".into();
    missing_processing.profile.account = "default".into();
    missing_processing.profile.kind = "builtin".into();
    missing_processing.profile.preferences.language = "en".into();
    assert_eq!(
        expect_route_err(validate_route(missing_processing.clone())).code,
        "processing_consent"
    );

    let mut expired_retention = missing_processing;
    expired_retention.consent.processing = ScopeGrant::granted(now + 600_000);
    expired_retention.consent.retention = ScopeGrant::granted(expired);
    assert_eq!(
        expect_route_err(validate_route(expired_retention)).code,
        "retention_expired"
    );
}

#[compio::test]
async fn meeting_service_and_coordinator_share_one_empty_host_and_release_cleanly() {
    let dir = TempDir::new("service");
    let (store, creds) = open_empty_cred_store();
    let mut options = ServiceOptions::new(
        dir.path().to_path_buf(),
        MeetingConfig::parse(&serde_json::json!({
            "transcription": { "chunkSeconds": 1, "overlapSeconds": 0 }
        }))
        .unwrap(),
        Arc::new(|_, _| panic!("opening an idle meeting service must not create a Session")),
    );
    options.yecho_credentials = Some(creds.clone());

    let service = MeetingService::start(options).await.unwrap();
    let host = service.yecho().expect("service wires YechoHost").clone();
    let weak = host.inner_weak();
    let coordinator = Coordinator::new_with_meeting(
        service.runtime().clone(),
        dir.path().to_path_buf(),
        creds,
        None,
    )
    .await;
    assert!(Arc::ptr_eq(&host, coordinator.yecho().unwrap()));
    assert!(!host.capabilities().private_playback);

    let runtime = service.runtime();
    let uuid = crate::meeting::store::uuid;
    let id = uuid().unwrap();
    let input = to_store(&json!({
        "id": id,
        "title": env!("CARGO_PKG_NAME"),
        "engineeringSessionID": uuid().unwrap(),
        "sessionID": uuid().unwrap(),
    }))
    .unwrap();
    runtime
        .database()
        .write(move |tx| records::create_meeting(tx, &input, &now_rfc3339()))
        .await
        .unwrap();
    let claim = RoomClaim {
        id: uuid().unwrap(),
        destination: "discord".into(),
    };
    let attempt = [uuid().unwrap(), uuid().unwrap()].concat().replace('-', "");
    host.claim_room(&claim).unwrap();
    assert!(
        runtime
            .claim_participant(id.clone(), &attempt)
            .await
            .is_err()
    );
    assert_eq!(
        runtime.database().get_meeting(&id).unwrap().unwrap()["status"],
        "ready"
    );
    host.release_room(&claim.id).unwrap();
    runtime
        .claim_participant(id.clone(), &attempt)
        .await
        .unwrap();
    assert_eq!(host.claim_room(&claim).unwrap_err().code, "pending_room");
    runtime
        .database()
        .write(move |tx| records::release_participant(tx, &id.into(), &attempt, &now_rfc3339()))
        .await
        .unwrap();
    host.claim_room(&claim).unwrap();
    host.release_room(&claim.id).unwrap();

    host.engine().select(Profile::system()).unwrap();
    let generation = host
        .engine()
        .prepare(Target::Rehearsal, Grant::private())
        .unwrap();
    host.engine().leave(generation).unwrap();

    let polled = host.poll_events().unwrap();
    assert!(polled.events_processed > 0);
    assert!(polled.cursor > 0);
    assert_eq!(host.event_cursor(), polled.cursor);

    service.shutdown().await.unwrap();
    assert_eq!(host.snapshot().state, State::Shutdown);
    drop(coordinator);
    drop(host);
    assert_eq!(weak.strong_count(), 0);
    store.shutdown().unwrap();
}
