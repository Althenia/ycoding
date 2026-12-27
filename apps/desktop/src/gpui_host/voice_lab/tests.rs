use super::*;
use crate::voice::State as VoiceState;
use crate::voice_audio::Prefs;

#[test]
fn voice_screen_ids_map_to_distinct_tabs_providers_and_titles() {
    let cases = [
        (
            28,
            VoiceScreen::GeminiLive,
            Tab::Voice,
            Some(Cloud::GeminiLive),
            "Voice & audio",
            "Gemini Live",
        ),
        (
            29,
            VoiceScreen::OpenaiRealtime,
            Tab::Voice,
            Some(Cloud::OpenaiRealtime),
            "Voice & audio",
            "OpenAI Realtime",
        ),
        (
            30,
            VoiceScreen::PersonaAndSounds,
            Tab::Persona,
            None,
            "Voice & audio",
            "Persona & sounds",
        ),
        (
            46,
            VoiceScreen::VoiceBusy,
            Tab::Voice,
            None,
            "Recovery",
            "Voice busy",
        ),
        (
            112,
            VoiceScreen::VoiceConversation,
            Tab::Voice,
            None,
            "Audio & access",
            "Voice conversation",
        ),
    ];

    for (id, expected, tab, provider, breadcrumb, title) in cases {
        let screen = VoiceScreen::from_id(id);
        assert_eq!(screen, Some(expected), "id {id}");
        assert_eq!(expected.initial_tab(), tab, "tab for {id}");
        assert_eq!(expected.provider_focus(), provider, "provider for {id}");
        assert_eq!(expected.breadcrumb(), breadcrumb, "breadcrumb for {id}");
        assert_eq!(expected.title(), title, "title for {id}");
    }

    assert_eq!(VoiceScreen::from_id(27), None);
    assert_eq!(VoiceScreen::from_id(31), None);
    assert_eq!(VoiceScreen::from_id(45), None);
    assert_eq!(VoiceScreen::from_id(47), None);
    assert_eq!(VoiceScreen::from_id(111), None);
    assert_eq!(VoiceScreen::from_id(113), None);
}

#[test]
fn apply_to_lab_switches_tab_without_mutating_preferences_or_errors() {
    let saved = Prefs {
        source: Source::OpenaiRealtime,
        chat: Cloud::GeminiLive,
        openai_voice: "verse".into(),
        persona: Persona::Guide,
        cue: Cue::Felt,
        ..Prefs::default()
    };
    let mut lab = Lab::new(saved.clone());
    lab.error = Some("Service busy".into());
    lab.error_kind = Some(model::ErrorKind::Busy);

    VoiceScreen::PersonaAndSounds.apply_to_lab(&mut lab);
    assert_eq!(lab.tab, Tab::Persona);
    assert_eq!(lab.draft, saved);
    assert_eq!(lab.saved, saved);
    assert_eq!(lab.error.as_deref(), Some("Service busy"));
    assert_eq!(lab.error_kind, Some(model::ErrorKind::Busy));

    VoiceScreen::GeminiLive.apply_to_lab(&mut lab);
    assert_eq!(lab.tab, Tab::Voice);
    assert_eq!(lab.draft, saved);
    assert_eq!(lab.error.as_deref(), Some("Service busy"));
}

#[test]
fn recovery_snapshot_reports_real_errors_and_gates_retry_actions() {
    let lab = Lab::new(Prefs::default());
    let empty = recovery_snapshot(&lab, None, true);
    assert_eq!(empty.active_kind, None);
    assert_eq!(empty.message, None);
    assert_eq!(empty.action, RecoveryAction::None);
    assert!(!empty.from_conversation);

    let mut lab_without_audition = Lab::new(Prefs::default());
    lab_without_audition.error = Some("Service is busy (429)".into());
    let no_retry = recovery_snapshot(&lab_without_audition, None, true);
    assert_eq!(no_retry.active_kind, Some(model::ErrorKind::Busy));
    assert_eq!(no_retry.action, RecoveryAction::None);
    assert!(!no_retry.from_conversation);

    let mut lab_with_audition = Lab::new(Prefs::default());
    let Effect::Play { generation, .. } = lab_with_audition.toggle_preview() else {
        panic!("expected Effect::Play");
    };
    lab_with_audition.finished(generation, Some("Another call is in use".into()));
    let retry_audition = recovery_snapshot(&lab_with_audition, None, false);
    assert_eq!(retry_audition.active_kind, Some(model::ErrorKind::Busy));
    assert_eq!(retry_audition.action, RecoveryAction::RetryAudition);
    assert!(!retry_audition.from_conversation);

    let failed = VoiceState::Failed("API key profile unauthorized".into());
    let restart = recovery_snapshot(&lab, Some(&failed), true);
    assert_eq!(restart.active_kind, Some(model::ErrorKind::Profile));
    assert_eq!(restart.action, RecoveryAction::RestartConversation);
    assert!(restart.from_conversation);

    let no_restart = recovery_snapshot(&lab, Some(&failed), false);
    assert_eq!(no_restart.active_kind, Some(model::ErrorKind::Profile));
    assert_eq!(no_restart.action, RecoveryAction::None);
    assert!(no_restart.from_conversation);
}

#[test]
fn conversation_status_distinguishes_live_idle_ended_stopping_and_error_states() {
    let listening = conversation_status(Some(&VoiceState::Listening), false, true);
    assert_eq!(listening.status, "Listening…");
    assert!(listening.moving);
    assert!(!listening.is_error);

    let speaking = conversation_status(Some(&VoiceState::Speaking), false, true);
    assert_eq!(speaking.status, "Speaking…");
    assert!(speaking.moving);
    assert!(!speaking.is_error);

    let muted = conversation_status(Some(&VoiceState::Muted), false, true);
    assert_eq!(muted.status, "Muted");
    assert!(!muted.moving);
    assert!(!muted.is_error);

    let stopping = conversation_status(Some(&VoiceState::Listening), true, true);
    assert_eq!(stopping.status, "Ending voice chat…");
    assert!(!stopping.moving);
    assert!(!stopping.is_error);

    let failed = conversation_status(Some(&VoiceState::Failed("Route lost".into())), false, true);
    assert_eq!(failed.status, "Route lost");
    assert!(!failed.moving);
    assert!(failed.is_error);
    assert!(failed.note.contains("draft is preserved"));

    let ended = conversation_status(Some(&VoiceState::Ended), false, false);
    assert_eq!(ended.status, "Conversation ended");
    assert!(!ended.moving);
    assert!(ended.note.contains("Open a session"));

    let off = conversation_status(None, false, false);
    assert_eq!(off.status, "Voice chat is off");
    assert!(!off.moving);
    assert!(off.note.contains("Open a session"));
}

#[test]
fn cloud_source_issue_distinguishes_device_unready_mismatch_and_ready_states() {
    assert_eq!(
        cloud_source_issue(Source::Device, false, None, "Voice is off."),
        None
    );
    assert_eq!(
        cloud_source_issue(Source::GeminiLive, false, None, "Voice is off."),
        Some("Voice is off.".into())
    );
    assert_eq!(
        cloud_source_issue(
            Source::GeminiLive,
            false,
            Some(Cloud::OpenaiRealtime),
            "voice.openai.profile is not set."
        ),
        Some("voice.openai.profile is not set.".into())
    );
    let mismatch = cloud_source_issue(
        Source::GeminiLive,
        true,
        Some(Cloud::OpenaiRealtime),
        "Voice is off.",
    )
    .expect("mismatch must return explicit error");
    assert!(mismatch.contains("OpenAI Realtime"), "{mismatch}");
    assert!(mismatch.contains("Gemini Live"), "{mismatch}");
    assert!(!mismatch.contains("Voice is off."), "{mismatch}");
    assert_eq!(
        cloud_source_issue(
            Source::OpenaiRealtime,
            true,
            Some(Cloud::OpenaiRealtime),
            "Voice is off."
        ),
        None
    );
}

#[test]
fn refuse_while_busy_clears_pending_disclosure_and_reports_busy_error() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play {
        generation,
        audition,
    } = lab.preview_voice("Puck")
    else {
        panic!("expected preview start");
    };
    let mut disclosure = Some(PendingDisclosure {
        revision: 1,
        route: model::VoiceRoute {
            cloud: Cloud::GeminiLive,
            label: Some("work".into()),
            token: None,
        },
        audition,
    });
    refuse_while_busy(&mut lab, &mut disclosure, generation);
    assert!(disclosure.is_none());
    assert_eq!(lab.error_kind, Some(model::ErrorKind::Busy));
    assert_eq!(lab.playback, Playback::Idle);
}

#[test]
fn opening_a_voice_screen_fences_old_audio_without_changing_the_voice() {
    let mut lab = Lab::new(Prefs::default());
    let Effect::Play { generation, .. } = lab.preview_voice("Puck") else {
        panic!("expected preview")
    };
    VoiceScreen::VoiceConversation.apply_to_lab(&mut lab);
    assert!(!lab.started(generation, vec![0.4; model::BARS], 2.));
    assert!(lab.playing().is_none());
    assert_eq!(lab.draft, lab.saved);
}

#[test]
fn the_cues_note_under_the_sounds_list_is_exposed_to_accessibility() {
    assert_eq!(
        cues_note().into_element().a11y_role(),
        Some(gpui::Role::Status)
    );
}

#[test]
fn a_provider_screen_shows_that_providers_voices_without_a_route() {
    let source = VoiceScreen::OpenaiRealtime.source().unwrap();
    assert_eq!(source, Source::OpenaiRealtime);
    let mut lab = Lab::new(Default::default());
    lab.choose_source(source);
    assert_eq!(lab.draft.source, Source::OpenaiRealtime);
    assert_eq!(VoiceScreen::PersonaAndSounds.source(), None);
}

#[test]
fn settings_voice_opens_as_a_page_with_every_section_and_narrow_windows_keep_tabs() {
    let pages = [
        None,
        Some(VoiceScreen::GeminiLive),
        Some(VoiceScreen::OpenaiRealtime),
        Some(VoiceScreen::PersonaAndSounds),
        Some(VoiceScreen::VoiceBusy),
    ];
    for screen in pages {
        assert!(is_page(screen), "{screen:?}");
        assert_eq!(sections(screen, 1363., Tab::Voice), Tab::ALL.to_vec());
        assert_eq!(sections(screen, 800., Tab::Persona), vec![Tab::Persona]);
    }
    assert!(!is_page(Some(VoiceScreen::VoiceConversation)));
    assert_eq!(
        sections(Some(VoiceScreen::VoiceConversation), 1363., Tab::Voice),
        vec![Tab::Voice]
    );
}

#[gpui::test]
fn the_preview_playhead_follows_only_current_measured_positions_even_with_reduced_motion(
    cx: &mut gpui::TestAppContext,
) {
    struct Preview(Lab);
    impl gpui::Render for Preview {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let bars = match &self.0.playback {
                Playback::Playing { bars, .. } => bars.as_slice(),
                _ => &[],
            };
            gpui::div().w(px(400.)).child(page::preview_wave(
                &self.0,
                bars,
                crate::presentation::shell_palette("dark", true),
            ))
        }
    }
    let mut lab = Lab::new(Prefs::default());
    let model::Effect::Play { generation, .. } = lab.choose_voice("Aoede") else {
        panic!("missing preview")
    };
    let (preview, cx) = cx.add_window_view(move |_, _| Preview(lab));
    let levels = model::resample(&[0., 0.25, 1., 0.5]);
    for (position, offset, reduced, current) in [
        (0., 0., false, true),
        (1., 100., false, true),
        (4., 100., false, false),
        (3., 300., true, true),
    ] {
        cx.update(|_, cx| {
            cx.set_reduce_motion(reduced);
            preview.update(cx, |preview, cx| {
                let request = if current { generation } else { generation + 1 };
                assert_eq!(
                    preview.0.measured(request, levels.clone(), 4., position),
                    current
                );
                cx.notify();
            });
        });
        cx.run_until_parked();
        let track = cx.debug_bounds("voice-lab-bars").unwrap();
        let head = cx.debug_bounds("voice-lab-playhead").unwrap();
        assert_eq!(track.size.width, px(400.));
        assert!(
            (head.left() - track.left() - px(offset)).abs() <= px(1.),
            "{head:?}"
        );
    }
    preview.update(cx, |preview, cx| {
        assert!(preview.0.finished(generation, None));
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        cx.debug_bounds("voice-lab-playhead").unwrap().left(),
        cx.debug_bounds("voice-lab-bars").unwrap().left()
    );
}

#[test]
fn the_recovery_waveform_draws_only_measured_levels() {
    assert!(wave_heights(&[]).is_empty());
    assert_eq!(wave_heights(&[0., 1., 2.]), vec![3., 32., 32.]);
}

#[test]
fn the_wide_voice_conversation_page_keeps_the_pages_header() {
    assert_eq!(
        conversation_page(Some(VoiceScreen::VoiceConversation), 1363.),
        Some(112)
    );
    assert_eq!(
        conversation_page(Some(VoiceScreen::VoiceConversation), 700.),
        None
    );
    assert_eq!(conversation_page(None, 1363.), None);
}
