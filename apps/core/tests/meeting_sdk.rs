use yecho_sdk::{CONTRACT_MAJOR, Engine, SDK_VERSION, State, discord};

#[test]
fn voice_engine_has_both_transports_and_shuts_down_without_a_device() {
    assert_eq!((CONTRACT_MAJOR, SDK_VERSION), (2, "2.0.0"));
    let engine = Engine::new();
    let features = engine.capabilities();
    assert!(features.meet && features.tab && features.discord);
    assert!(!features.private_playback);
    assert_eq!(engine.snapshot().state, State::Idle);
    engine.shutdown().unwrap();
    engine.shutdown().unwrap();
    assert_eq!(engine.snapshot().state, State::Shutdown);
}

#[test]
#[ignore = "run the compiled test beside the verified discord-voice installation"]
fn installed_discord_helper_probes_without_an_account() {
    let config = discord::Config::default();
    assert!(config.helper_dir.is_none());
    discord::probe(&config).unwrap();
    discord::probe(&config).unwrap();
}
