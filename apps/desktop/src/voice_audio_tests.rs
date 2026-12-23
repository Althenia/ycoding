use super::*;
use ring::rand::{SecureRandom, SystemRandom};
use std::fs;
use std::time::{Duration, Instant};

struct Fixture(std::path::PathBuf);

impl Fixture {
    fn new() -> Self {
        let mut nonce = [0u8; 16];
        SystemRandom::new().fill(&mut nonce).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "ycoding-voice-audio-test-{:032x}",
            u128::from_ne_bytes(nonce)
        ));
        fs::create_dir(&directory).unwrap();
        Self(directory)
    }

    fn file(&self) -> std::path::PathBuf {
        self.0.join("voice.json")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn missing_voice_settings_start_with_gemini_kore_direct_glass_at_normal_speed() {
    let fixture = Fixture::new();
    let prefs = Prefs::load(&fixture.file()).unwrap();
    assert_eq!(prefs.source, Source::GeminiLive);
    assert_eq!(prefs.chat_voice(), "Kore");
    assert_eq!(prefs.openai_voice, "vesper");
    assert_eq!(prefs.persona, Persona::Direct);
    assert_eq!(prefs.cue, Cue::Glass);
    assert_eq!(prefs.speed.label(), "1.00×");
}

#[test]
fn a_saved_v1_provider_choice_migrates_to_the_same_provider_with_its_default_voice() {
    let fixture = Fixture::new();
    fs::write(fixture.file(), b"{\"provider\":\"openaiRealtime\"}\n").unwrap();
    let prefs = Prefs::load(&fixture.file()).unwrap();
    assert_eq!(prefs.source, Source::OpenaiRealtime);
    assert_eq!(prefs.chat, Cloud::OpenaiRealtime);
    assert_eq!(prefs.chat_voice(), "vesper");
    fs::write(fixture.file(), b"{\"provider\":\"geminiLive\"}").unwrap();
    assert_eq!(Prefs::load(&fixture.file()).unwrap().chat_voice(), "Kore");
}

#[test]
fn saved_settings_round_trip_and_unknown_or_out_of_range_values_fall_back_with_a_notice() {
    let fixture = Fixture::new();
    let mut prefs = Prefs::default();
    prefs.set_source(Source::OpenaiRealtime);
    prefs.set_voice("cedar");
    prefs.persona = Persona::Coach;
    prefs.speed = Speed::DEFAULT.step(3);
    prefs.cue = Cue::Felt;
    prefs.device_voice = Some("com.apple.voice.compact.th-TH.Kanya".into());
    prefs.save(&fixture.file()).unwrap();
    assert_eq!(Prefs::load(&fixture.file()).unwrap(), prefs);
    let text = fs::read_to_string(fixture.file()).unwrap();
    assert!(text.contains("\"version\":2") && text.contains("\"speed\":115"));
    for broken in [
        text.replace("\"speed\":115", "\"speed\":140"),
        text.replace("\"speed\":115", "\"speed\":112"),
        text.replace("cedar", "nova"),
        text.replace("\"provider\"", "\"x\"")
            .replace("\"version\":2", "\"version\":3"),
        "{\"provider\":\"elevenLabs\"}".into(),
    ] {
        fs::write(fixture.file(), broken).unwrap();
        assert_eq!(Prefs::load(&fixture.file()), Err(DEFAULTS_NOTICE));
    }
    assert_eq!(prefs.save(&fixture.0), Err(()));
}

#[test]
fn each_provider_keeps_its_last_valid_voice_when_switching_sources() {
    let mut prefs = Prefs::default();
    prefs.set_voice("Puck");
    prefs.set_source(Source::OpenaiRealtime);
    prefs.set_voice("verse");
    prefs.set_voice("Puck");
    assert_eq!(prefs.voice(), Some("verse"));
    prefs.set_source(Source::Device);
    assert_eq!(prefs.chat, Cloud::OpenaiRealtime);
    prefs.set_source(Source::GeminiLive);
    assert_eq!(prefs.voice(), Some("Puck"));
    assert_eq!(prefs.openai_voice, "verse");
}

#[test]
fn speaking_speed_moves_in_five_hundredth_steps_between_075_and_130() {
    assert_eq!(Speed::DEFAULT.step(-10), Speed::MIN);
    assert_eq!(Speed::MIN.label(), "0.75×");
    assert_eq!(Speed::DEFAULT.step(20).label(), "1.30×");
    assert_eq!(Speed::DEFAULT.step(1).hundredths(), 105);
    assert!(Speed::try_from(80).is_ok());
    assert!(Speed::try_from(81).is_err() && Speed::try_from(70).is_err());
}

#[test]
fn personas_share_one_sample_per_style_in_english_and_thai() {
    let english = Persona::ALL.map(|persona| persona.sample(Locale::En));
    let thai = Persona::ALL.map(|persona| persona.sample(Locale::Th));
    assert_eq!(
        english[0],
        "Open Build Settings and set Parallel jobs to eight."
    );
    assert!(thai.iter().all(|line| {
        line.chars()
            .any(|ch| ('\u{0E00}'..='\u{0E7F}').contains(&ch))
    }));
    let mut prefs = Prefs::default();
    prefs.set_source(Source::Device);
    prefs.locale = Locale::Th;
    prefs.persona = Persona::Guide;
    assert_eq!(prefs.sample(), thai[1]);
    prefs.set_source(Source::OpenaiRealtime);
    assert_eq!(prefs.sample(), thai[1]);
    prefs.locale = Locale::En;
    assert_eq!(prefs.sample(), english[1]);
}

#[test]
fn the_saved_session_selection_carries_voice_persona_locale_and_only_honored_speed() {
    let mut prefs = Prefs::default();
    prefs.set_voice("Puck");
    prefs.persona = Persona::Guide;
    prefs.locale = Locale::Th;
    prefs.speed = Speed::DEFAULT.step(2);
    let gemini = prefs.selection().options();
    assert_eq!(gemini.voice.as_deref(), Some("Puck"));
    assert_eq!(
        gemini.persona,
        Some(ycoding_schema::voice::VoicePersona::Guide)
    );
    assert_eq!(gemini.locale.as_deref(), Some("th-TH"));
    assert_eq!(gemini.speed_percent, None);
    assert!(!gemini.preview);
    assert_eq!(gemini.check(prefs.selection().provider), Ok(()));
    prefs.set_source(Source::Device);
    assert_eq!(prefs.selection().voice, "Puck");
    prefs.set_source(Source::OpenaiRealtime);
    let openai = prefs.selection().options();
    assert_eq!(
        (openai.voice.as_deref(), openai.speed_percent),
        (Some("vesper"), Some(110))
    );
    assert_eq!(openai.check(prefs.selection().provider), Ok(()));
}

#[test]
fn selecting_a_voice_auditions_it_and_selecting_it_again_stops_the_preview() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play {
        generation,
        audition,
    } = lab.choose_voice("Puck")
    else {
        panic!("selecting a voice did not audition it");
    };
    assert_eq!(
        audition,
        Audition::Voice {
            source: Source::GeminiLive,
            voice: Some("Puck".into()),
            locale: Locale::En,
            persona: Persona::Direct,
            speed: Speed::DEFAULT,
            profile: None,
            text: "Open Build Settings and set Parallel jobs to eight.",
        }
    );
    assert!(lab.started(generation, vec![0.5; BARS], 2.0));
    assert_eq!(lab.choose_voice("Puck"), Effect::Stop);
    assert_eq!(lab.playback, Playback::Idle);
    assert_eq!(lab.draft.voice(), Some("Puck"));
}

#[test]
fn switching_rows_cancels_the_old_preview_and_rejects_its_late_audio() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play {
        generation: old, ..
    } = lab.choose_voice("Puck")
    else {
        panic!();
    };
    let Effect::Play {
        generation: new, ..
    } = lab.choose_voice("Charon")
    else {
        panic!();
    };
    assert_ne!(old, new);
    assert!(!lab.started(old, vec![1.; BARS], 3.0));
    assert!(!lab.finished(old, Some("late".into())));
    assert!(lab.started(new, vec![1.; BARS], 3.0));
    assert!(lab.advanced(new, 1.5));
    assert_eq!(lab.played_bars(), BARS / 2);
    assert!(!lab.advanced(old, 3.0));
    assert!(lab.finished(new, None));
    assert_eq!(lab.played_bars(), 0);
}

#[test]
fn persona_choice_keeps_the_voice_and_auditions_the_same_line_for_every_voice() {
    let mut lab = Lab::new(Prefs::default());
    lab.choose_voice("Leda");
    let Effect::Play {
        audition: Audition::Voice { voice, text, .. },
        ..
    } = lab.choose_persona(Persona::Coach)
    else {
        panic!();
    };
    assert_eq!(voice.as_deref(), Some("Leda"));
    let Effect::Play {
        audition: Audition::Voice { text: other, .. },
        ..
    } = lab.choose_voice("Orus")
    else {
        panic!();
    };
    assert_eq!(text, other);
}

#[test]
fn sounds_preview_each_cue_and_off_plays_nothing() {
    let mut lab = Lab::new(Prefs::default());
    lab.choose_tab(Tab::Sounds);
    assert!(matches!(
        lab.choose_cue(Cue::Felt),
        Effect::Play {
            audition: Audition::Cue(Cue::Felt, CueKind::Listen),
            ..
        }
    ));
    assert!(matches!(
        lab.play_cue(CueKind::Done),
        Effect::Play {
            audition: Audition::Cue(Cue::Felt, CueKind::Done),
            ..
        }
    ));
    assert_eq!(lab.choose_cue(Cue::Off), Effect::Stop);
    assert_eq!(lab.play_cue(CueKind::Pause), Effect::None);
    assert_eq!(lab.toggle_preview(), Effect::None);
}

#[test]
fn cancel_discards_the_draft_and_stops_the_preview_while_save_persists_and_tries_it() {
    let mut lab = Lab::new(Prefs::default());
    lab.choose_source(Source::OpenaiRealtime);
    lab.step_speed(2);
    lab.choose_voice("coral");
    assert!(lab.dirty());
    assert_eq!(lab.cancel(), Effect::Stop);
    assert_eq!(lab.draft, Prefs::default());
    lab.choose_source(Source::OpenaiRealtime);
    lab.choose_voice("coral");
    let Effect::Saved { prefs, example } = lab.save() else {
        panic!();
    };
    assert_eq!(prefs.chat_voice(), "coral");
    assert!(matches!(example, Audition::Voice { voice: Some(ref voice), .. } if voice == "coral"));
    assert!(!lab.dirty() && lab.playback == Playback::Idle);
}

#[test]
fn reset_restores_defaults_but_keeps_the_machine_voice_and_saving_needs_a_device_voice() {
    let mut lab = Lab::new(Prefs::default());
    lab.choose_source(Source::Device);
    assert_eq!(lab.save(), Effect::None);
    assert_eq!(
        lab.error.as_deref(),
        Some("Choose a voice on this Mac before saving.")
    );
    lab.choose_voice("com.apple.voice.compact.en-US.Samantha");
    lab.choose_persona(Persona::Guide);
    lab.reset();
    assert_eq!(lab.draft.persona, Persona::Direct);
    assert_eq!(lab.draft.source, Source::GeminiLive);
    assert_eq!(
        lab.draft.speech_voice(),
        Some("com.apple.voice.compact.en-US.Samantha")
    );
}

#[test]
fn speed_is_offered_only_where_the_route_honors_it() {
    let mut lab = Lab::new(Prefs::default());
    assert!(!lab.draft.speed_supported());
    assert_eq!(lab.step_speed(1), Effect::None);
    assert_eq!(lab.draft.speed, Speed::DEFAULT);
    lab.choose_source(Source::OpenaiRealtime);
    assert!(lab.draft.speed_supported());
    lab.step_speed(1);
    assert_eq!(lab.draft.speed.label(), "1.05×");
    lab.choose_source(Source::Device);
    assert!(lab.draft.speed_supported());
}

#[test]
fn waveform_bars_follow_the_source_envelope_and_playback_position() {
    let mut samples = vec![0i16; 9600];
    samples[4800..].fill(8000);
    let bars = bars(&samples);
    assert_eq!(bars.len(), BARS);
    assert_eq!(bars[0], 0.);
    assert_eq!(bars[BARS - 1], 1.);
    assert_eq!(played_bars(0.25, 1.0), 24);
    assert_eq!(played_bars(2.0, 1.0), BARS);
    assert_eq!(played_bars(1.0, 0.0), 0);
}

#[test]
fn cues_are_short_distinct_wav_chimes_and_off_is_silent() {
    for kind in CueKind::ALL {
        let glass = cue_samples(Cue::Glass, kind);
        let felt = cue_samples(Cue::Felt, kind);
        assert!(!glass.is_empty() && glass != felt);
        assert!(glass.len() < CUE_RATE as usize);
        assert!(cue_samples(Cue::Off, kind).is_empty());
    }
    let bytes = wav(&cue_samples(Cue::Glass, CueKind::Pause), CUE_RATE);
    assert_eq!(&bytes[..4], b"RIFF");
    assert_eq!(&bytes[8..16], b"WAVEfmt ");
    assert_eq!(
        u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
        CUE_RATE
    );
}

#[test]
fn the_cue_gate_admits_confirmed_transitions_once_without_overlap() {
    let start = Instant::now();
    let mut gate = CueGate::default();
    assert!(gate.admit(Cue::Glass, CueKind::Listen, start));
    assert!(!gate.admit(Cue::Glass, CueKind::Listen, start + Duration::from_secs(5)));
    assert!(!gate.admit(
        Cue::Glass,
        CueKind::Pause,
        start + Duration::from_millis(100)
    ));
    assert!(gate.admit(Cue::Glass, CueKind::Pause, start + Duration::from_secs(1)));
    assert!(!gate.admit(Cue::Off, CueKind::Done, start + Duration::from_secs(3)));
    assert!(gate.admit(Cue::Felt, CueKind::Done, start + Duration::from_secs(3)));
}

#[test]
fn a_cloud_preview_advances_only_from_measured_playback_and_ignores_other_generations() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play { generation, .. } = lab.choose_voice("Aoede") else {
        panic!();
    };
    assert_eq!(lab.played_bars(), 0);
    assert!(lab.measured(generation, resample(&[0.2, 0.8]), 2.0, 0.0));
    assert_eq!(lab.played_bars(), 0);
    assert!(lab.measured(generation, resample(&[0.2, 0.8, 0.4, 0.4]), 4.0, 1.0));
    assert_eq!(lab.played_bars(), BARS / 4);
    let Playback::Playing { bars, .. } = &lab.playback else {
        panic!();
    };
    assert_eq!((bars.len(), bars[BARS / 4 + 1]), (BARS, 1.));
    assert!(!lab.measured(generation + 1, vec![1.; BARS], 9.0, 9.0));
    assert_eq!(resample(&[]), vec![0.; BARS]);
}

#[test]
fn live_control_speech_stays_on_this_mac_until_opted_in_under_the_chosen_cloud_source() {
    let mut prefs = Prefs::default();
    assert!(!prefs.live_cloud);
    assert_eq!(prefs.live_selection(), None);
    prefs.set_live_cloud(true);
    let live = prefs.live_selection().expect("opted in under Gemini Live");
    assert_eq!(live.provider, VoiceProvider::GeminiLive);
    assert_eq!(live, prefs.selection());
    prefs.set_source(Source::GeminiLive);
    assert!(
        prefs.live_cloud,
        "choosing the same source keeps the opt-in"
    );
    prefs.set_source(Source::OpenaiRealtime);
    assert!(!prefs.live_cloud, "a provider switch needs a new opt-in");
    assert_eq!(prefs.live_selection(), None);
    prefs.set_source(Source::Device);
    prefs.set_live_cloud(true);
    assert!(!prefs.live_cloud);
    assert_eq!(prefs.live_selection(), None);
}

#[test]
fn each_provider_keeps_its_own_key_profile_and_the_selection_sends_only_its_name() {
    let mut prefs = Prefs::default();
    assert_eq!(prefs.profile(), None);
    assert_eq!(prefs.selection().options().profile, None);
    prefs.set_profile(Some("work".into()));
    prefs.set_source(Source::OpenaiRealtime);
    assert_eq!(prefs.profile(), None);
    prefs.set_profile(Some("personal".into()));
    let openai = prefs.selection().options();
    assert_eq!(openai.profile.as_deref(), Some("personal"));
    assert_eq!((openai.live_generation, openai.live_intent), (None, None));
    prefs.set_live_cloud(true);
    assert_eq!(
        prefs.live_selection().unwrap().options().profile.as_deref(),
        Some("personal")
    );
    prefs.set_source(Source::GeminiLive);
    assert_eq!(prefs.selection().options().profile.as_deref(), Some("work"));
    prefs.set_profile(Some(" ".into()));
    assert_eq!(
        prefs.profile(),
        Some("work"),
        "a blank name is not a profile"
    );
    prefs.set_profile(None);
    assert_eq!(prefs.selection().options().profile, None);
    prefs.set_source(Source::Device);
    prefs.set_profile(Some("work".into()));
    assert_eq!(prefs.profile(), None);
    assert_eq!(prefs.selection().options().profile, None);
}

#[test]
fn saved_live_opt_in_and_profiles_round_trip_and_earlier_v2_files_keep_both_off() {
    let fixture = Fixture::new();
    fs::write(
        fixture.file(),
        br#"{"version":2,"source":"openaiRealtime","chat":"openaiRealtime","locale":"en","deviceVoice":null,"geminiVoice":"Kore","openaiVoice":"cedar","persona":"coach","speed":110,"cue":"felt"}"#,
    )
    .unwrap();
    let earlier = Prefs::load(&fixture.file()).unwrap();
    assert_eq!(earlier.openai_voice, "cedar");
    assert!(!earlier.live_cloud);
    assert_eq!(
        (
            earlier.gemini_profile.as_deref(),
            earlier.openai_profile.as_deref()
        ),
        (None, None)
    );
    let mut prefs = earlier;
    prefs.set_profile(Some("team".into()));
    prefs.set_live_cloud(true);
    prefs.save(&fixture.file()).unwrap();
    assert_eq!(Prefs::load(&fixture.file()).unwrap(), prefs);
    let text = fs::read_to_string(fixture.file()).unwrap();
    for broken in [
        text.replace("\"source\":\"openaiRealtime\"", "\"source\":\"device\""),
        text.replace("\"team\"", "\"\""),
    ] {
        fs::write(fixture.file(), broken).unwrap();
        assert_eq!(Prefs::load(&fixture.file()), Err(DEFAULTS_NOTICE));
    }
}

#[test]
fn a_cloud_preview_and_save_and_try_use_the_chosen_key_profile_like_the_session() {
    let mut lab = Lab::new(Prefs::default());
    assert_eq!(lab.choose_profile(Some("work".into())), Effect::None);
    let Effect::Play { audition, .. } = lab.toggle_preview() else {
        panic!("the preview starts");
    };
    assert_eq!(
        audition.selection().unwrap().profile.as_deref(),
        Some("work")
    );
    assert_eq!(lab.choose_profile(None), Effect::Stop);
    assert_eq!(lab.choose_live_cloud(true), Effect::None);
    assert!(lab.draft.live_cloud && !lab.saved.live_cloud);
    lab.choose_profile(Some("work".into()));
    let Effect::Saved { prefs, example } = lab.save() else {
        panic!("saved");
    };
    assert_eq!(example.selection(), Some(prefs.selection()));
    assert_eq!(prefs.live_selection(), Some(prefs.selection()));
    assert_eq!(lab.reset(), Effect::None);
    assert!(!lab.draft.live_cloud && lab.draft.profile().is_none());
}

#[test]
fn key_profiles_list_only_the_provider_integrations_uniquely_named_api_keys() {
    let key = |label: &str, active: bool, status: Option<&str>| serde_json::json!({"type":"credential","id":format!("crd_{label}"),"label":label,"active":active,"kind":"key","status":status});
    let directory = [
        serde_json::json!({"id":"openai","name":"OpenAI","methods":[],"connections":[
            key("team", true, Some("connected")),
            {"type":"credential","id":"crd_chatgpt","label":"ChatGPT","active":false,"kind":"oauth","status":"connected"},
            {"type":"env","name":"OPENAI_API_KEY"},
            key("personal", false, Some("expired")),
            key("shared", false, None),
            key("shared", false, None),
            key("", false, None),
        ]}),
        serde_json::json!({"id":"google","name":"Google","methods":[],"connections":[
            key("studio", false, Some("refresh_failed")),
        ]}),
        serde_json::json!({"id":"anthropic","name":"Anthropic","methods":[],"connections":[
            key("team", true, None),
        ]}),
    ];
    let profile = |name: &str, active: bool, status: Option<&str>| KeyProfile {
        name: name.into(),
        active,
        status: status.map(str::to_owned),
    };
    assert_eq!(
        key_profiles(Cloud::OpenaiRealtime, &directory),
        vec![
            profile("team", true, None),
            profile("personal", false, Some("expired")),
        ],
        "keys only: OAuth, environment, blank and ambiguous labels are not selectable"
    );
    assert_eq!(
        key_profiles(Cloud::GeminiLive, &directory),
        vec![profile("studio", false, Some("refresh failed"))]
    );
    assert!(key_profiles(Cloud::GeminiLive, &[]).is_empty());
}

fn keys(label: &str, status: &str) -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({"id":"google","name":"Google","methods":[],"connections":[
            {"type":"credential","id":"crd_a","label":label,"active":false,"kind":"key","status":status},
        ]}),
    ]
}

#[test]
fn a_device_choice_never_starts_cloud_chat_and_keeps_the_saved_cloud_route() {
    let mut prefs = Prefs::default();
    prefs.set_source(Source::Device);
    assert_eq!(
        prefs.chat,
        Cloud::GeminiLive,
        "the saved cloud route is preserved"
    );
    assert_eq!(
        prefs.chat_gate("this Mac", Lookup::Ready(&[]), None),
        Gate::Local
    );
}

#[test]
fn cloud_chat_discloses_provider_voice_profile_machine_and_charges_until_confirmed() {
    let mut prefs = Prefs::default();
    prefs.set_voice("Puck");
    let Gate::Confirm(destination) = prefs.chat_gate("this Mac", Lookup::Pending, None) else {
        panic!("an unconfirmed destination must be disclosed before capture");
    };
    let text = destination.disclosure();
    for part in [
        "Gemini Live",
        "Puck",
        "active profile",
        "this Mac",
        "charges",
    ] {
        assert!(text.contains(part), "{part} missing from {text}");
    }
    assert_eq!(
        prefs.chat_gate("this Mac", Lookup::Pending, Some(&destination)),
        Gate::Start(destination.clone())
    );
    let mut other = prefs.clone();
    other.set_source(Source::OpenaiRealtime);
    assert!(matches!(
        other.chat_gate("this Mac", Lookup::Pending, Some(&destination)),
        Gate::Confirm(_)
    ));
    assert!(matches!(
        prefs.chat_gate("the shared runtime", Lookup::Pending, Some(&destination)),
        Gate::Confirm(_)
    ));
}

#[test]
fn a_named_profile_must_resolve_before_the_microphone_and_never_falls_back_to_the_active_account() {
    let mut prefs = Prefs::default();
    prefs.set_profile(Some("studio".into()));
    assert_eq!(
        prefs.chat_gate("this Mac", Lookup::Pending, None),
        Gate::Wait
    );
    for (lookup, reason) in [
        (Lookup::Failed("offline"), "offline"),
        (Lookup::Ready(&[]), "not in Integrations"),
    ] {
        let Gate::Blocked(message) = prefs.chat_gate("this Mac", lookup, None) else {
            panic!("an unresolved profile must block capture");
        };
        assert!(
            message.contains("studio") && message.contains(reason),
            "{message}"
        );
    }
    let expired = keys("studio", "expired");
    let Gate::Blocked(message) = prefs.chat_gate("this Mac", Lookup::Ready(&expired), None) else {
        panic!("an expired key must block capture");
    };
    assert!(message.contains("expired"), "{message}");
    let ready = keys("studio", "connected");
    let Gate::Confirm(destination) = prefs.chat_gate("this Mac", Lookup::Ready(&ready), None)
    else {
        panic!("a resolved profile reaches the disclosure");
    };
    assert_eq!(destination.profile.as_deref(), Some("studio"));
}

#[test]
fn an_interrupted_preview_settles_so_the_next_play_starts_on_the_first_click() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play { generation, .. } = lab.toggle_preview() else {
        panic!("play");
    };
    assert!(lab.started(generation, vec![0.5; BARS], 2.0));
    assert_eq!(lab.interrupt(), Effect::Stop);
    assert_eq!(lab.playback, Playback::Idle);
    assert!(!lab.advanced(generation, 1.0), "late progress is ignored");
    assert!(
        !lab.finished(generation, Some("late".into())),
        "late settlement is ignored"
    );
    assert_eq!(lab.error, None);
    assert!(matches!(lab.toggle_preview(), Effect::Play { .. }));
    assert_eq!(lab.interrupt(), Effect::Stop);
    assert_eq!(lab.interrupt(), Effect::None, "settling twice is harmless");
}

#[test]
fn a_local_only_source_refuses_voice_chat_and_names_no_provider_for_either_saved_cloud() {
    for cloud in [Source::GeminiLive, Source::OpenaiRealtime] {
        let mut prefs = Prefs::default();
        prefs.set_source(cloud);
        prefs.set_source(Source::Device);
        assert_eq!(prefs.chat_selection(), Err(LOCAL_ONLY_CHAT));
        assert_eq!(
            prefs.chat_gate("this Mac", Lookup::Ready(&[]), None),
            Gate::Local
        );
        assert!(!LOCAL_ONLY_CHAT.contains("charges"));
    }
}

#[test]
fn voice_chat_names_the_provider_profile_and_possible_charge_before_capture_for_both_clouds() {
    let mut prefs = Prefs::default();
    prefs.set_source(Source::OpenaiRealtime);
    prefs.set_profile(Some("work".into()));
    assert_eq!(
        prefs.chat_selection().unwrap().provider,
        Source::OpenaiRealtime.cloud().unwrap().provider()
    );
    let note = prefs.destination("this Mac").disclosure();
    assert!(
        note.contains("OpenAI Realtime") && note.contains("work") && note.contains("charges"),
        "{note}"
    );
    prefs.set_source(Source::GeminiLive);
    let note = prefs.destination("this Mac").disclosure();
    assert!(
        note.contains("Gemini Live") && note.contains("active profile") && note.contains("charges"),
        "{note}"
    );
    assert_eq!(
        prefs.chat_selection().unwrap().provider,
        Source::GeminiLive.cloud().unwrap().provider()
    );
}

#[test]
fn the_first_click_after_a_natural_end_or_a_failure_plays_the_same_voice_again() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play {
        generation: first, ..
    } = lab.choose_voice("Puck")
    else {
        panic!();
    };
    assert!(lab.started(first, vec![0.5; BARS], 2.0));
    assert!(lab.finished(first, None));
    let Effect::Play {
        generation: second, ..
    } = lab.choose_voice("Puck")
    else {
        panic!("the first click after a natural end must play");
    };
    assert_ne!(first, second);
    assert!(lab.finished(second, Some("The speaker was unplugged.".into())));
    assert_eq!(lab.error.as_deref(), Some("The speaker was unplugged."));
    let Effect::Play {
        generation: third, ..
    } = lab.choose_voice("Puck")
    else {
        panic!("the first click after a failure must play");
    };
    assert_eq!(lab.error, None);
    assert!(!lab.finished(second, None));
    assert!(lab.started(third, vec![0.5; BARS], 2.0));
}

#[test]
fn closing_the_settings_while_preparing_settles_the_generation_and_rejects_late_callbacks() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play { generation, .. } = lab.choose_voice("Charon") else {
        panic!();
    };
    assert_eq!(lab.cancel(), Effect::Stop);
    assert_eq!(lab.playback, Playback::Idle);
    assert!(!lab.started(generation, vec![1.; BARS], 3.0));
    assert!(!lab.measured(generation, vec![1.; BARS], 3.0, 1.0));
    assert!(!lab.advanced(generation, 1.0));
    assert!(!lab.finished(generation, Some("late".into())));
    assert_eq!(lab.error, None);
    assert!(matches!(lab.choose_voice("Charon"), Effect::Play { .. }));
}

#[test]
fn a_sample_failure_is_shown_once_for_its_own_generation_and_clears_with_the_next_choice_or_tab() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play { generation, .. } = lab.choose_voice("Puck") else {
        panic!();
    };
    assert!(lab.finished(
        generation,
        Some("Gemini Live could not play this sample.".into())
    ));
    assert_eq!(
        lab.error.as_deref(),
        Some("Gemini Live could not play this sample.")
    );
    assert_eq!(lab.playback, Playback::Idle);
    assert!(!lab.finished(generation, Some("again".into())));
    assert_eq!(
        lab.error.as_deref(),
        Some("Gemini Live could not play this sample.")
    );
    lab.choose_tab(Tab::Persona);
    assert_eq!(lab.error, None);
    let Effect::Play { generation, .. } = lab.choose_persona(Persona::Coach) else {
        panic!();
    };
    assert!(lab.finished(generation, Some("Offline".into())));
    assert!(matches!(lab.choose_voice("Charon"), Effect::Play { .. }));
    assert_eq!(lab.error, None);
}

#[test]
fn the_settings_hint_names_the_chat_provider_and_voice_but_never_one_for_a_local_only_source() {
    let mut prefs = Prefs::default();
    prefs.set_source(Source::OpenaiRealtime);
    let hint = prefs.chat_summary();
    assert!(
        hint.contains("OpenAI Realtime") && hint.contains("vesper"),
        "{hint}"
    );
    prefs.set_source(Source::Device);
    let hint = prefs.chat_summary();
    assert!(
        hint.contains("open no cloud route") && hint.contains("is off"),
        "{hint}"
    );
    assert!(!hint.contains("vesper"));
}

#[test]
fn source_available_lists_device_and_only_the_configured_cloud_provider() {
    assert_eq!(Source::available(None), vec![Source::Device]);
    assert_eq!(
        Source::available(Some(Cloud::OpenaiRealtime)),
        vec![Source::Device, Source::OpenaiRealtime]
    );
    assert_eq!(
        Source::available(Some(Cloud::GeminiLive)),
        vec![Source::Device, Source::GeminiLive]
    );
}

#[test]
fn preview_and_select_operate_independently_without_clobbering_the_saved_choice() {
    let mut lab = Lab::new(Prefs::default());
    assert_eq!(lab.draft.voice(), Some("Kore"));
    let Effect::Play { audition, .. } = lab.preview_voice("Puck") else {
        panic!("expected independent preview playback");
    };
    assert_eq!(audition.selection().unwrap().voice, "Puck");
    assert_eq!(lab.draft.voice(), Some("Kore"));
    assert_eq!(lab.previewed_voice(), Some("Puck"));
    assert_eq!(lab.select_voice("Aoede"), Effect::None);
    assert_eq!(lab.draft.voice(), Some("Aoede"));
}

#[test]
fn failed_audition_classifies_busy_profile_and_output_clears_playback_and_retries_once() {
    assert_eq!(
        ErrorKind::classify("Voice service is busy. Try again shortly."),
        ErrorKind::Busy
    );
    assert_eq!(
        ErrorKind::classify("voice.google.profile is not set."),
        ErrorKind::Profile
    );
    assert_eq!(
        ErrorKind::classify("Audio output device is blocked."),
        ErrorKind::Output
    );
    assert_eq!(ErrorKind::classify("Unknown disconnect"), ErrorKind::Other);

    let mut lab = Lab::new(Prefs::default());
    let Effect::Play { generation, .. } = lab.preview_voice("Puck") else {
        panic!("expected preview start");
    };
    assert!(lab.started(generation, vec![0.5; BARS], 3.0));
    assert!(lab.advanced(generation, 1.2));
    lab.finished(generation, Some("Service busy right now.".into()));
    assert_eq!(lab.playback, Playback::Idle);
    assert_eq!(lab.played_bars(), 0);
    assert_eq!(lab.draft.voice(), Some("Kore"));
    assert_eq!(lab.error_kind, Some(ErrorKind::Busy));
    let Effect::Play { audition, .. } = lab.retry() else {
        panic!("expected single retry of failed audition");
    };
    assert_eq!(audition.selection().unwrap().voice, "Puck");
    assert_eq!(lab.error, None);
    assert_eq!(lab.error_kind, None);
}

#[test]
fn chat_gate_with_profile_uses_server_profile_and_reconfirms_after_profile_change() {
    let prefs = Prefs {
        source: Source::GeminiLive,
        chat: Cloud::GeminiLive,
        gemini_profile: Some("stale-local".into()),
        ..Prefs::default()
    };
    let items = vec![serde_json::json!({
        "id": "google",
        "name": "Google",
        "methods": [],
        "connections": [
            {"type": "credential", "id": "crd_a", "label": "studio-a", "active": true, "kind": "key", "status": "connected"},
            {"type": "credential", "id": "crd_b", "label": "studio-b", "active": false, "kind": "key", "status": "connected"}
        ]
    })];
    let first =
        prefs.chat_gate_with_profile("this Mac", Lookup::Ready(&items), None, Some("studio-a"));
    let Gate::Confirm(confirmed_a) = first else {
        panic!("expected disclosure for studio-a");
    };
    assert_eq!(confirmed_a.profile.as_deref(), Some("studio-a"));
    assert!(confirmed_a.disclosure().contains("studio-a"));
    let second = prefs.chat_gate_with_profile(
        "this Mac",
        Lookup::Ready(&items),
        Some(&confirmed_a),
        Some("studio-a"),
    );
    assert!(matches!(second, Gate::Start(dest) if dest.profile.as_deref() == Some("studio-a")));
    let changed = prefs.chat_gate_with_profile(
        "this Mac",
        Lookup::Ready(&items),
        Some(&confirmed_a),
        Some("studio-b"),
    );
    let Gate::Confirm(confirmed_b) = changed else {
        panic!("R04: same-provider profile change must require fresh disclosure for studio-b");
    };
    assert_eq!(confirmed_b.profile.as_deref(), Some("studio-b"));
    assert!(confirmed_b.disclosure().contains("studio-b"));
}

#[test]
fn chat_gate_for_server_uses_server_provider_and_profile_and_reconfirms_changes() {
    let mut prefs = Prefs {
        source: Source::GeminiLive,
        chat: Cloud::GeminiLive,
        gemini_profile: Some("stale-local".into()),
        ..Prefs::default()
    };
    let items = vec![
        serde_json::json!({
            "id": "google",
            "name": "Google",
            "methods": [],
            "connections": [
                {"type": "credential", "id": "crd_g", "label": "stale-local", "active": true, "kind": "key", "status": "connected"}
            ]
        }),
        serde_json::json!({
            "id": "openai",
            "name": "OpenAI",
            "methods": [],
            "connections": [
                {"type": "credential", "id": "crd_o1", "label": "work-openai", "active": true, "kind": "key", "status": "connected"},
                {"type": "credential", "id": "crd_o2", "label": "personal-openai", "active": false, "kind": "key", "status": "connected"}
            ]
        }),
    ];
    let first = prefs.chat_gate_for_server(
        "this Mac",
        Lookup::Ready(&items),
        None,
        Cloud::OpenaiRealtime,
        Some("work-openai"),
    );
    let Gate::Confirm(confirmed) = first else {
        panic!("expected disclosure for OpenAI work-openai");
    };
    assert_eq!(confirmed.cloud, Cloud::OpenaiRealtime);
    assert_eq!(confirmed.profile.as_deref(), Some("work-openai"));
    assert!(confirmed.disclosure().contains("OpenAI Realtime"));
    assert!(confirmed.disclosure().contains("work-openai"));
    let ready = prefs.chat_gate_for_server(
        "this Mac",
        Lookup::Ready(&items),
        Some(&confirmed),
        Cloud::OpenaiRealtime,
        Some("work-openai"),
    );
    assert!(
        matches!(ready, Gate::Start(dest) if dest.cloud == Cloud::OpenaiRealtime && dest.profile.as_deref() == Some("work-openai"))
    );
    let changed = prefs.chat_gate_for_server(
        "this Mac",
        Lookup::Ready(&items),
        Some(&confirmed),
        Cloud::OpenaiRealtime,
        Some("personal-openai"),
    );
    assert!(
        matches!(changed, Gate::Confirm(dest) if dest.profile.as_deref() == Some("personal-openai"))
    );
    let missing = prefs.chat_gate_for_server(
        "this Mac",
        Lookup::Ready(&items),
        Some(&confirmed),
        Cloud::OpenaiRealtime,
        Some("missing-openai"),
    );
    assert!(matches!(missing, Gate::Blocked(_)));
    prefs.set_source(Source::Device);
    assert_eq!(
        prefs.chat_gate_for_server(
            "this Mac",
            Lookup::Ready(&items),
            Some(&confirmed),
            Cloud::OpenaiRealtime,
            Some("work-openai"),
        ),
        Gate::Local
    );
}

#[test]
fn replay_audition_plays_disclosed_non_selected_voice_without_mutating_draft() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play {
        generation,
        audition,
    } = lab.preview_voice("Puck")
    else {
        panic!("expected preview start");
    };
    assert!(audition.is_cloud());
    assert!(lab.last_audition_is_cloud());
    assert!(!Audition::Cue(Cue::Glass, CueKind::Listen).is_cloud());
    lab.finished(generation, None);
    assert_eq!(lab.draft.voice(), Some("Kore"));

    let Effect::Play {
        audition: replayed, ..
    } = lab.replay_audition(audition)
    else {
        panic!("expected replay of disclosed audition");
    };
    assert_eq!(replayed.selection().unwrap().voice, "Puck");
    assert_eq!(lab.draft.voice(), Some("Kore"));

    let _ = lab.play_cue(CueKind::Listen);
    assert!(!lab.last_audition_is_cloud());
}

#[test]
fn toggle_preview_cancels_independently_previewed_voice_instead_of_restarting_selected() {
    let mut lab = Lab::new(Prefs::default());
    assert_eq!(lab.draft.voice(), Some("Kore"));
    let Effect::Play {
        generation,
        audition,
    } = lab.preview_voice("Puck")
    else {
        panic!("expected independent preview start");
    };
    assert_eq!(audition.selection().unwrap().voice, "Puck");
    assert!(lab.started(generation, vec![0.4; BARS], 3.0));
    assert!(lab.advanced(generation, 1.2));
    assert!(lab.played_bars() > 0);
    assert!(lab.is_playing_voice("Puck"));
    assert!(!lab.is_playing_voice("Kore"));
    assert_eq!(lab.playing_voice(), Some("Puck"));
    let (elapsed, total, ratio) = lab.playback_progress();
    assert!((elapsed - 1.2).abs() < 1e-6);
    assert!((total - 3.0).abs() < 1e-6);
    assert!((ratio - 0.4).abs() < 1e-5);

    let stop = lab.toggle_preview();
    assert_eq!(
        stop,
        Effect::Stop,
        "stopping an independently previewed voice must cancel playback rather than starting the selected voice"
    );
    assert_eq!(lab.playback, Playback::Idle);
    assert_eq!(lab.played_bars(), 0);
    assert_eq!(lab.playback_progress(), (0., 0., 0.));
    assert!(!lab.is_playing_voice("Puck"));
    assert!(!lab.advanced(generation, 2.0));
    assert_eq!(lab.draft.voice(), Some("Kore"));
}

#[test]
fn switching_provider_or_locale_clears_stale_previewed_voice_and_cancels_playback() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play { generation, .. } = lab.preview_voice("Puck") else {
        panic!("expected Gemini preview start");
    };
    assert_eq!(lab.previewed_voice(), Some("Puck"));

    let switched = lab.choose_source(Source::OpenaiRealtime);
    assert_eq!(switched, Effect::Stop);
    assert_eq!(lab.playback, Playback::Idle);
    assert_eq!(
        lab.previewed_voice(),
        None,
        "switching providers must clear the previous provider's previewed voice"
    );
    assert!(!lab.started(generation, vec![0.5; BARS], 2.0));
    assert_eq!(lab.draft.source, Source::OpenaiRealtime);

    let openai_voice = lab.draft.voice().expect("OpenAI default voice").to_owned();
    let Effect::Play { .. } = lab.preview_voice(&openai_voice) else {
        panic!("expected OpenAI preview start");
    };
    assert_eq!(lab.previewed_voice(), Some(openai_voice.as_str()));

    let locale_switched = lab.choose_locale(Locale::Th);
    assert_eq!(locale_switched, Effect::Stop);
    assert_eq!(
        lab.previewed_voice(),
        None,
        "switching locale must clear the previous previewed voice"
    );
}

#[test]
fn persona_and_cue_active_playback_track_exact_audition_without_cross_highlighting() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play { .. } = lab.choose_persona(Persona::Coach) else {
        panic!("expected persona preview start");
    };
    assert!(lab.is_playing_persona(Persona::Coach));
    assert!(!lab.is_playing_persona(Persona::Direct));
    assert!(!lab.is_playing_cue(Cue::Glass));

    let Effect::Play { .. } = lab.choose_cue(Cue::Felt) else {
        panic!("expected cue preview start");
    };
    assert!(lab.is_playing_cue(Cue::Felt));
    assert!(!lab.is_playing_cue(Cue::Glass));
    assert!(!lab.is_playing_persona(Persona::Coach));
    assert_eq!(lab.toggle_preview(), Effect::Stop);
    assert!(!lab.is_playing_cue(Cue::Felt));
}

#[test]
fn failed_preview_cannot_be_retried_during_playback_or_after_changing_account_or_language() {
    let mut lab = Lab::new(Prefs::default());
    for change in [0, 1, 2, 3] {
        let Effect::Play { generation, .. } = lab.toggle_preview() else {
            panic!("expected preview")
        };
        assert_eq!(lab.retry(), Effect::None);
        assert!(lab.finished(generation, Some("Service busy".into())));
        assert!(lab.has_retryable_audition());
        match change {
            0 => lab.choose_profile(Some("work".into())),
            1 => lab.choose_locale(Locale::Th),
            2 => lab.choose_source(Source::OpenaiRealtime),
            _ => lab.interrupt(),
        };
        assert_eq!(lab.retry(), Effect::None);
        assert!(!lab.has_retryable_audition());
        assert!(lab.error.is_none());
    }
}

#[test]
fn voice_route_binds_audition_chat_and_live_to_one_runtime_choice_and_rejects_rotation() {
    let token = "a".repeat(64);
    let mut caps = crate::meeting::Capabilities {
        voice_enabled: Some(true),
        voice_configured: Some(true),
        voice_provider: Some("google".into()),
        voice_routes: Some(crate::meeting::VoiceRoutes {
            revision: None,
            choices: vec![crate::meeting::VoiceRouteChoice {
                provider: "openai".into(),
                label: "Studio".into(),
                model: "Realtime".into(),
                token: token.clone(),
                selected: false,
            }],
        }),
        ..Default::default()
    };
    let mut prefs = Prefs::default();
    prefs.set_source(Source::OpenaiRealtime);
    prefs.set_profile(Some("legacy".into()));
    prefs.set_route_token(Some(token.clone()));
    prefs.set_live_cloud(true);
    let route = prefs.resolve_route(&caps).unwrap();
    assert_eq!(route.cloud, Cloud::OpenaiRealtime);
    assert_eq!(route.label.as_deref(), Some("Studio"));
    assert!(route.available(&caps));
    let mut lab = Lab::new(prefs.clone());
    let Effect::Play { audition, .. } = lab.preview_voice("cedar") else {
        panic!("expected preview")
    };
    let mut preview = audition.selection().unwrap();
    preview.bind(&route);
    for selection in [
        preview,
        prefs.chat_selection().unwrap(),
        prefs.live_selection().unwrap(),
    ] {
        let options = selection.options();
        assert_eq!(options.route_token.as_deref(), Some(token.as_str()));
        assert!(options.profile.is_none());
        assert!(!format!("{selection:?}").contains(&token));
    }
    caps.voice_routes.as_mut().unwrap().choices[0].token = "b".repeat(64);
    assert!(!route.available(&caps));
    assert!(prefs.resolve_route(&caps).is_none());
    caps.voice_routes = None;
    assert!(prefs.resolve_route(&caps).is_none());
}

#[test]
fn runtime_voice_preferences_restore_across_reconnects_without_crossing_backends() {
    let fixture = Fixture::new();
    let own = runtime_path(&fixture.file(), crate::ui::Mode::Own, None);
    let managed = runtime_path(&fixture.file(), crate::ui::Mode::Shared, None);
    let remote = runtime_path(
        &fixture.file(),
        crate::ui::Mode::Shared,
        Some("https://shared.example"),
    );
    assert_ne!(own, managed);
    assert_ne!(managed, remote);
    assert!(!remote.to_string_lossy().contains("shared.example"));
    let mut prefs = Prefs::default();
    prefs.set_route_token(Some("b".repeat(64)));
    prefs.save(&remote).unwrap();
    assert_eq!(Prefs::load(&remote).unwrap(), prefs);
    assert_eq!(Prefs::load(&own).unwrap(), Prefs::default());
    assert_eq!(Prefs::load(&managed).unwrap(), Prefs::default());
}

#[test]
fn runtime_route_does_not_reuse_a_legacy_global_cloud_opt_in() {
    let fixture = Fixture::new();
    let mut global = Prefs::default();
    global.set_route_token(Some("a".repeat(64)));
    global.set_live_cloud(true);
    global.persona = Persona::Coach;
    let restored = Prefs::load_runtime(&fixture.file(), &global).unwrap();
    assert!(restored.route_token.is_none());
    assert!(restored.live_selection().is_none());
    assert_eq!(restored.persona, Persona::Coach);
}

#[test]
fn a_chosen_output_survives_a_restart_and_a_gone_device_is_named() {
    let fixture = Fixture::new();
    let path = fixture.file();
    let chosen = OutputChoice {
        uid: "usb-1".into(),
        name: "Desk speaker".into(),
    };
    Prefs {
        output: Some(chosen.clone()),
        ..Prefs::default()
    }
    .save(&path)
    .unwrap();
    assert_eq!(Prefs::load(&path).unwrap().output, Some(chosen.clone()));
    let saved: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let released = [
        "version",
        "source",
        "chat",
        "locale",
        "deviceVoice",
        "geminiVoice",
        "openaiVoice",
        "persona",
        "speed",
        "cue",
        "liveCloud",
        "geminiProfile",
        "openaiProfile",
        "routeToken",
    ];
    assert!(
        saved.keys().all(|key| released.contains(&key.as_str())),
        "0.4.2 refuses the whole file on an unknown key: {:?}",
        saved.keys().collect::<Vec<_>>()
    );
    Prefs::default().save(&path).unwrap();
    assert_eq!(Prefs::load(&path).unwrap().output, None);
    let present = [ycoding_client::voice_device::OutputDevice {
        uid: "usb-1".into(),
        name: "Desk speaker".into(),
    }];
    assert_eq!(missing_output_note(Some(&chosen), &present), None);
    assert_eq!(missing_output_note(None, &[]), None);
    assert_eq!(
        missing_output_note(Some(&chosen), &[]).as_deref(),
        Some("Desk speaker is not connected. Using System default.")
    );
}
