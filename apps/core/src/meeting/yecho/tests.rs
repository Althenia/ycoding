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
    assert!(!host.has_system_voice());
    assert!(!host.has_active_call());
    assert!(!host.has_active_private_call());
    let diag = host.diagnostics();
    assert!(!diag.private_playback);
    assert!(!diag.system_voice);
    assert_eq!(diag.media_owner, None);
    assert_eq!(diag.private_meet_tab.status, "no_private_output");
    assert!(!diag.visible_meet_bot.available);
    assert_eq!(diag.visible_meet_bot.status, "not_configured");
    assert_eq!(diag.discord_voice.status, "missing_helper");
    assert_eq!(diag.active_call_id, None);
    assert!(host.cached_partials().is_empty());
    assert!(host.last_outcome().is_none());
    assert_eq!(
        host.register_private_media("", None, None)
            .err()
            .map(|err| err.code),
        Some("media_owner")
    );
    assert_eq!(
        host.register_private_media("client-a", None, None)
            .err()
            .map(|err| err.code),
        Some("media_empty")
    );
    let mut tab_profile = Profile::system();
    tab_profile.id = "google_default".into();
    tab_profile.provider = "google".into();
    tab_profile.model = "gemini-4-live".into();
    tab_profile.voice = "Charon".into();
    tab_profile.account = "default".into();
    tab_profile.kind = "builtin".into();
    tab_profile.preferences.language = "en".into();
    let tab_request = RouteRequest {
        surface: SurfaceMode::PrivateMeetTab,
        participation: ParticipationMode::Copilot,
        audience: Audience::Private,
        target: Target::Tab,
        profile: tab_profile,
        consent: ConsentGrant {
            processing: ScopeGrant::granted(now_ms() + 600_000),
            ..ConsentGrant::default()
        },
        reviewed: true,
        reviewed_context: String::new(),
        owner_allowed_all_speech: false,
        meeting_id: None,
    };
    assert_eq!(
        host.prepare_route(tab_request.clone())
            .err()
            .map(|e| e.code),
        Some("host_unavailable")
    );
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
    let stopped = host.diagnostics();
    assert_eq!(stopped.private_meet_tab.status, "shutdown");
    assert_eq!(stopped.visible_meet_bot.status, "shutdown");
    assert_eq!(stopped.discord_voice.status, "shutdown");
    assert!(!stopped.private_playback);
    assert!(!stopped.system_voice);
    assert_eq!(stopped.media_owner, None);
    assert_eq!(
        host.register_private_media("client-a", None, None)
            .err()
            .map(|err| err.code),
        Some("shutdown")
    );
    assert_eq!(
        host.prepare_route(tab_request).err().map(|e| e.code),
        Some("shutdown")
    );
    drop(host);
    assert_eq!(weak.strong_count(), 0);
    store.shutdown().unwrap();
}

#[compio::test]
async fn diagnostics_distinguish_unconfigured_relative_and_incomplete_routes() {
    struct UnavailableSink {
        cancelled: Arc<AtomicBool>,
    }
    impl PrivateAudioSink for UnavailableSink {
        fn write(&self, _pcm: &[i16], _cancel: &Cancellation) -> Result<()> {
            Err(Error::new("host_unavailable", "No local audio device."))
        }
        fn cancel(&self) {
            self.cancelled.store(true, Ordering::Release);
        }
    }

    let dir = TempDir::new("diagnostics");
    let db = open_meeting_db(dir.path());
    let (store, creds) = open_empty_cred_store();

    let options = Options {
        meet: Some(yecho_sdk::meet::Config::default()),
        discord: Some(yecho_sdk::discord::Config {
            helper_dir: Some(PathBuf::from("relative/discord-voice")),
            ..yecho_sdk::discord::Config::default()
        }),
    };

    let host = YechoHost::open_with(
        dir.path().to_path_buf(),
        db.clone(),
        Some(creds),
        None,
        None,
        options,
    )
    .unwrap();

    let diag = host.diagnostics();
    assert!(!diag.visible_meet_bot.available);
    assert_eq!(diag.visible_meet_bot.status, "missing_credential");
    assert!(!diag.discord_voice.available);
    assert_eq!(diag.discord_voice.status, "invalid_helper_path");

    let empty_helper = dir.path().join("discord-empty");
    fs::create_dir(&empty_helper).unwrap();
    host.configure(Options {
        meet: Some(yecho_sdk::meet::Config::default()),
        discord: Some(yecho_sdk::discord::Config {
            helper_dir: Some(empty_helper),
            ..yecho_sdk::discord::Config::default()
        }),
    })
    .unwrap();
    let diag = host.diagnostics();
    assert!(!diag.discord_voice.available);
    assert_eq!(diag.discord_voice.status, "missing_helper");

    let unverified_helper = dir.path().join("discord-unverified");
    fs::create_dir_all(unverified_helper.join("src")).unwrap();
    for rel in [
        DISCORD_NODE,
        "SHA256SUMS.json",
        "src/cli.ts",
        "package.json",
    ] {
        fs::write(unverified_helper.join(rel), b"").unwrap();
    }
    let unverified_cfg = yecho_sdk::discord::Config {
        helper_dir: Some(unverified_helper),
        ..yecho_sdk::discord::Config::default()
    };
    host.configure(Options {
        meet: Some(yecho_sdk::meet::Config::default()),
        discord: Some(unverified_cfg.clone()),
    })
    .unwrap();
    let diag = host.diagnostics();
    assert!(!diag.discord_voice.available);
    assert_eq!(diag.discord_voice.status, "present_unprobed");
    assert!(host.probe_discord(&unverified_cfg).is_err());
    let diag = host.diagnostics();
    assert!(!diag.discord_voice.available);
    assert_eq!(diag.discord_voice.status, "probe_failed");

    host.configure(Options::default()).unwrap();
    let diag = host.diagnostics();
    assert_eq!(diag.visible_meet_bot.status, "not_configured");
    assert_eq!(diag.discord_voice.status, "missing_helper");

    let cancelled = Arc::new(AtomicBool::new(false));
    let sink = Arc::new(UnavailableSink {
        cancelled: cancelled.clone(),
    });
    let lease = host
        .register_private_media("client-a", Some(sink.clone()), None)
        .unwrap();
    assert!(host.capabilities().private_playback);
    assert_eq!(host.diagnostics().private_meet_tab.status, "ready");
    assert_eq!(host.diagnostics().media_owner.as_deref(), Some("client-a"));
    assert_eq!(
        host.register_private_media("client-b", Some(sink), None)
            .err()
            .map(|e| e.code),
        Some("media_busy")
    );
    lease.release();
    assert!(cancelled.load(Ordering::Acquire));
    assert!(!host.capabilities().private_playback);
    assert_eq!(
        host.diagnostics().private_meet_tab.status,
        "no_private_output"
    );
    assert_eq!(host.diagnostics().media_owner, None);

    host.shutdown().unwrap();
    db.close().await.unwrap();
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

    let mut bad_meet = system_tab.clone();
    bad_meet.surface = SurfaceMode::VisibleMeetBot;
    bad_meet.target = Target::Meet {
        url: "https://meet.google.com/not-a-valid-code".into(),
    };
    assert_eq!(expect_route_err(validate_route(bad_meet)).code, "meet_url");

    let mut bad_discord = system_tab.clone();
    bad_discord.surface = SurfaceMode::DiscordVoice;
    bad_discord.target = Target::Discord {
        guild_id: "12345678901234567".into(),
        channel_id: "12345678901234567".into(),
    };
    assert_eq!(
        expect_route_err(validate_route(bad_discord)).code,
        "discord_target"
    );

    let mut unreviewed_meet = system_tab.clone();
    unreviewed_meet.surface = SurfaceMode::VisibleMeetBot;
    unreviewed_meet.target = Target::Meet {
        url: "https://meet.google.com/abc-defg-hij".into(),
    };
    assert_eq!(
        expect_route_err(validate_route(unreviewed_meet)).code,
        "review_required"
    );

    let mut private_audience_discord = system_tab.clone();
    private_audience_discord.surface = SurfaceMode::DiscordVoice;
    private_audience_discord.participation = ParticipationMode::AddressedParticipant;
    private_audience_discord.audience = Audience::Private;
    private_audience_discord.reviewed = true;
    private_audience_discord.target = Target::Discord {
        guild_id: "12345678901234567".into(),
        channel_id: "12345678901234568".into(),
    };
    assert_eq!(
        expect_route_err(validate_route(private_audience_discord)).code,
        "audience_mismatch"
    );

    let mut all_speech = system_tab.clone();
    all_speech.surface = SurfaceMode::VisibleMeetBot;
    all_speech.participation = ParticipationMode::AllEligibleParticipant;
    all_speech.audience = Audience::PublicRoom;
    all_speech.reviewed = true;
    all_speech.target = Target::Meet {
        url: "https://meet.google.com/abc-defg-hij".into(),
    };
    assert_eq!(
        expect_route_err(validate_route(all_speech)).code,
        "addressed_only_required"
    );

    assert!(looks_like_discord_target("discord:12345678901234567"));
    assert!(looks_like_discord_target(
        "https://discord.com/channels/12345678901234567/12345678901234568"
    ));
    assert!(looks_like_discord_target("12345678901234567"));
    assert!(!looks_like_discord_target(
        "https://meet.google.com/abc-defg-hij"
    ));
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

#[compio::test]
async fn private_media_slot_activates_checks_current_and_disconnects_owner() {
    let dir = TempDir::new("slot");
    let db = open_meeting_db(dir.path());
    let host = YechoHost::open(dir.path().to_path_buf(), db.clone(), None).unwrap();
    let slot = PrivateMediaSlot::new();

    #[cfg(target_os = "macos")]
    super::playback::verify_null_output_ffi_safety();

    let sink = default_private_audio_sink();
    assert_eq!(sink.is_some(), cfg!(target_os = "macos"));
    if let Some(sink) = sink {
        assert_eq!(
            slot.activate_if_current(&host, "local:conn-a", Some(sink.clone()), None, || false)
                .err()
                .map(|e| e.code),
            Some("shutdown")
        );
        assert_eq!(host.diagnostics().media_owner, None);
        assert!(!host.capabilities().private_playback);

        let token = slot
            .activate_if_current(&host, "local:conn-a", Some(sink.clone()), None, || true)
            .unwrap();
        assert!(token > 0);
        assert!(host.capabilities().private_playback);
        assert_eq!(
            host.diagnostics().media_owner.as_deref(),
            Some("local:conn-a")
        );
        assert_eq!(
            host.register_private_media("local:conn-b", Some(sink), None)
                .err()
                .map(|e| e.code),
            Some("media_busy")
        );
        assert!(!slot.disconnect_owner("local:conn-b"));
        assert!(host.capabilities().private_playback);
        assert!(slot.disconnect_owner("local:conn-a"));
        assert!(!host.capabilities().private_playback);
        assert_eq!(host.diagnostics().media_owner, None);
    }

    host.shutdown().unwrap();
    db.close().await.unwrap();
}
