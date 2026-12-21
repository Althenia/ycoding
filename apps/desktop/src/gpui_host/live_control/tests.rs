use super::*;
use crate::interaction::{Generation, Image};
use crate::live_control::{Live, Phase, Report, Task};
use serde_json::json;

const GENERATION: &str = "cf3aa01e-85ca-42fd-af3a-dd706075cb34";

fn owner() -> Owner {
    Owner {
        revision: 7,
        session: crate::session_tools::Session {
            id: "ses_fixture".into(),
            directory: "/synthetic".into(),
            workspace_id: None,
            parent_id: None,
            btw: false,
            standalone: false,
        },
    }
}

fn generation() -> Generation {
    Generation(GENERATION.into())
}

fn view(status: Read<Status>, report: Option<Report>) -> View {
    View {
        owner: owner(),
        local: true,
        status,
        revealed: None,
        preview: Read::<Arc<Image>>::Unavailable,
        busy: None,
        notice: None,
        live: Some(Live {
            mode: Mode::WorkWithMe,
            task: Some(Task {
                intent: 2,
                step: Some("highlight".into()),
                outcome: Some(Phase::Dispatched),
                summary: Some("Moved Parallel jobs".into()),
                anchor: Some("msg_prompt".into()),
                decisions: 1,
                voice: None,
            }),
        }),
        report,
        pill_action: None,
    }
}

fn active() -> Read<Status> {
    Read::Ready(Status::Active {
        platform: Platform::Macos,
        generation: generation(),
        label: "Selected macOS window".into(),
    })
}

fn pill_report(pill: bool) -> Report {
    Report::parse(&json!({
        "pill": pill,
        "capabilities": {
            "accessibility": "granted",
            "helperAttended": "granted"
        }
    }))
}

#[test]
fn pill_available_requires_requestable_view_and_pill_capability() {
    assert!(pill_available(&view(
        Read::Ready(Status::Unavailable),
        Some(pill_report(true))
    )));
    assert!(!pill_available(&view(
        Read::Ready(Status::Unavailable),
        Some(pill_report(false))
    )));
    assert!(!pill_available(&view(
        Read::Ready(Status::Unavailable),
        None
    )));
    assert!(!pill_available(&view(
        Read::Loading,
        Some(pill_report(true))
    )));
    assert!(!pill_available(&view(active(), Some(pill_report(true)))));
}

#[test]
fn pill_unavailable_reason_explains_each_fallback_state() {
    assert_eq!(
        pill_unavailable_reason(&view(Read::Loading, Some(pill_report(false)))),
        "Live control is checking availability…"
    );
    assert_eq!(
        pill_unavailable_reason(&view(Read::Failed("timeout".into()), None)),
        "Live control status could not be read."
    );
    assert_eq!(
        pill_unavailable_reason(&view(active(), Some(pill_report(false)))),
        "Live control is already active on this Mac."
    );
    assert_eq!(
        pill_unavailable_reason(&view(
            Read::Ready(Status::Unavailable),
            Some(pill_report(false))
        )),
        "Live control is unavailable on this connection."
    );
}

#[test]
fn entry_tooltip_falls_back_to_unavailable_reason_before_voice_issue() {
    let voice_issue = "Voice is not configured.";
    let unavailable = view(Read::Ready(Status::Unavailable), Some(pill_report(false)));
    assert_eq!(
        entry_tooltip(&unavailable, false, voice_issue),
        "Live control. Live control is unavailable on this connection."
    );
    let available = view(Read::Ready(Status::Unavailable), Some(pill_report(true)));
    assert_eq!(
        entry_tooltip(&available, false, voice_issue),
        "Live control. Voice is not configured."
    );
    assert_eq!(entry_tooltip(&available, true, voice_issue), "Live control");
    let running = view(active(), Some(pill_report(false)));
    assert_eq!(entry_tooltip(&running, true, voice_issue), "Live control");
}

#[test]
fn missing_capability_notice_lists_missing_grant_and_settings_url() {
    let report = Report::parse(&json!({
        "pill": false,
        "capabilities": {
            "accessibility": "granted",
            "screenRecording": "missing"
        }
    }));
    let missing_view = view(
        Read::Ready(Status::Stopped {
            platform: Platform::Macos,
            generation: generation(),
            reason: crate::interaction::StopReason::Permission,
            cleanup: crate::interaction::Cleanup::Complete,
        }),
        Some(report),
    );
    let (notice, url) = missing_capability_notice(&missing_view).unwrap();
    assert!(notice.contains("Screen Recording"));
    assert!(notice.contains("not replayed"));
    assert_eq!(
        url,
        Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
    );
    let mic_report = Report::parse(&json!({
        "pill": false,
        "capabilities": {
            "microphone": "missing"
        }
    }));
    let mic_view = view(Read::Ready(Status::Unavailable), Some(mic_report));
    let (mic_notice, mic_url) = missing_capability_notice(&mic_view).unwrap();
    assert!(mic_notice.contains("Microphone"));
    assert_eq!(
        mic_url,
        Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
    );
}

#[test]
fn screen_target_maps_all_seven_live_control_screens_and_excludes_others() {
    assert_eq!(screen_target_for_id(31), Some(ScreenTarget::Pill));
    assert_eq!(screen_target_for_id(32), Some(ScreenTarget::ActivePill));
    assert_eq!(screen_target_for_id(33), Some(ScreenTarget::DrawOnScreen));
    assert_eq!(screen_target_for_id(43), Some(ScreenTarget::DrawingTools));
    assert_eq!(screen_target_for_id(48), Some(ScreenTarget::MacAccessOff));
    assert_eq!(screen_target_for_id(115), Some(ScreenTarget::MacSetup));
    assert_eq!(
        screen_target_for_id(116),
        Some(ScreenTarget::ManualTakeover)
    );
    for other in [0, 28, 30, 34, 42, 44, 47, 49, 58, 114, 117] {
        assert_eq!(screen_target_for_id(other), None);
    }
}

#[test]
fn pill_visual_state_never_fakes_active_or_verified_for_unconfirmed_outcomes() {
    let idle = view(Read::Ready(Status::Unavailable), Some(pill_report(true)));
    assert_eq!(pill_visual_state(&idle), PillVisual::Idle);

    let pending = view(
        Read::Ready(Status::Pending {
            platform: Platform::Macos,
            generation: generation(),
        }),
        Some(pill_report(true)),
    );
    assert_eq!(pill_visual_state(&pending), PillVisual::Active);

    let running = view(active(), Some(pill_report(true)));
    assert_eq!(pill_visual_state(&running), PillVisual::Active);
    assert!(pill_status_copy(&running).contains("Sent, not verified"));
    assert!(!pill_status_copy(&running).contains("Verified"));

    let takeover = view(
        Read::Ready(Status::Paused {
            platform: Platform::Macos,
            generation: generation(),
            label: "VS Code".into(),
            reason: PauseReason::UserTakeover,
        }),
        Some(pill_report(true)),
    );
    assert_eq!(pill_visual_state(&takeover), PillVisual::Takeover);
    assert!(pill_status_copy(&takeover).contains("You have control"));

    let captcha = view(
        Read::Ready(Status::Paused {
            platform: Platform::Macos,
            generation: generation(),
            label: "Chrome".into(),
            reason: PauseReason::Captcha,
        }),
        Some(pill_report(true)),
    );
    assert_eq!(pill_visual_state(&captcha), PillVisual::Paused);

    let revoked = view(
        Read::Ready(Status::Stopped {
            platform: Platform::Macos,
            generation: generation(),
            reason: crate::interaction::StopReason::Permission,
            cleanup: crate::interaction::Cleanup::Complete,
        }),
        Some(Report::parse(&json!({
            "pill": false,
            "capabilities": { "screenRecording": "missing" }
        }))),
    );
    assert_eq!(pill_visual_state(&revoked), PillVisual::Blocked);
    assert!(pill_status_copy(&revoked).contains("Screen Recording"));

    let uncertain = view(
        Read::Ready(Status::Stopped {
            platform: Platform::Macos,
            generation: generation(),
            reason: crate::interaction::StopReason::Uncertain,
            cleanup: crate::interaction::Cleanup::Complete,
        }),
        Some(pill_report(true)),
    );
    assert_eq!(pill_visual_state(&uncertain), PillVisual::Blocked);
    assert!(pill_status_copy(&uncertain).contains("not replayed"));

    let failed = view(Read::Failed("disconnected".into()), None);
    assert_eq!(pill_visual_state(&failed), PillVisual::Blocked);

    let stopped = view(
        Read::Ready(Status::Stopped {
            platform: Platform::Macos,
            generation: generation(),
            reason: crate::interaction::StopReason::Stopped,
            cleanup: crate::interaction::Cleanup::Complete,
        }),
        Some(pill_report(true)),
    );
    assert_eq!(pill_visual_state(&stopped), PillVisual::Done);
}

#[test]
fn pill_right_button_shows_send_when_text_present_and_mic_when_empty() {
    assert!(!pill_has_draft(""));
    assert!(!pill_has_draft("   \n\t "));
    assert!(pill_has_draft("Highlight the editor"));
}

#[test]
fn panel_clears_ink_and_draw_mode_on_stop_pause_or_revocation() {
    let mut panel = Panel::default();
    panel.draw_mode = true;
    panel.ink.set_scope(Some("gen-1|0,0@1.00|1280x800".into()));
    panel
        .ink
        .begin(crate::live_control::Point { x: 0.2, y: 0.2 });
    panel
        .ink
        .extend(crate::live_control::Point { x: 0.5, y: 0.5 });
    panel.ink.end();
    assert_eq!(panel.ink.strokes.len(), 1);
    panel.clear_annotations();
    assert!(panel.ink.strokes.is_empty());
    assert!(!panel.draw_mode);
}

#[test]
fn pill_visual_state_blocks_non_clean_stops_and_mid_run_revocation() {
    let mid_run_revoked = view(
        active(),
        Some(Report::parse(&json!({
            "pill": false,
            "capabilities": {
                "accessibility": "granted",
                "screenRecording": "missing"
            }
        }))),
    );
    assert_eq!(
        pill_visual_state(&mid_run_revoked),
        PillVisual::Blocked,
        "mid-run capability revocation must switch pill visual state to Blocked immediately"
    );
    assert!(pill_status_copy(&mid_run_revoked).contains("Screen Recording"));

    for reason in [
        crate::interaction::StopReason::Rejected,
        crate::interaction::StopReason::Expired,
        crate::interaction::StopReason::Disconnected,
        crate::interaction::StopReason::TargetLost,
        crate::interaction::StopReason::Shutdown,
    ] {
        let stopped = view(
            Read::Ready(Status::Stopped {
                platform: Platform::Macos,
                generation: generation(),
                reason,
                cleanup: crate::interaction::Cleanup::Complete,
            }),
            Some(pill_report(true)),
        );
        assert_eq!(
            pill_visual_state(&stopped),
            PillVisual::Blocked,
            "non-clean stop reason {reason:?} must never render as Done"
        );
    }
}

#[test]
fn panel_sync_scope_clears_draw_mode_and_strokes_on_display_or_scale_change() {
    let mut panel = Panel::default();
    panel.sync_scope(Some("gen-1"), (0.0, 0.0), 2.0, (1280.0, 800.0));
    panel.draw_mode = true;
    panel
        .ink
        .begin(crate::live_control::Point { x: 0.2, y: 0.3 });
    panel
        .ink
        .extend(crate::live_control::Point { x: 0.6, y: 0.7 });
    panel.ink.end();
    assert_eq!(panel.ink.strokes.len(), 1);
    assert!(panel.draw_mode);

    panel.sync_scope(Some("gen-1"), (0.0, 0.0), 2.0, (1280.0, 800.0));
    assert_eq!(panel.ink.strokes.len(), 1);
    assert!(panel.draw_mode);

    panel.sync_scope(Some("gen-1"), (1440.0, 0.0), 1.0, (1280.0, 800.0));
    assert!(
        panel.ink.strokes.is_empty(),
        "moving to a secondary display with different origin/scale must clear stale strokes"
    );
    assert!(!panel.draw_mode);
}

#[test]
fn mac_takeover_distinguishes_an_unverified_step_from_a_target_and_ignores_unrelated_grants() {
    let mut paused = view(
        Read::Ready(Status::Paused {
            platform: Platform::Macos,
            generation: generation(),
            label: "Editor".into(),
            reason: PauseReason::UserTakeover,
        }),
        Some(Report::parse(
            &json!({"capabilities":{"microphone":"missing","extensionAttended":"missing"}}),
        )),
    );
    assert_eq!(pill_visual_state(&paused), PillVisual::Takeover);
    assert!(pill_status_copy(&paused).contains("Sent, not verified"));
    paused.live = None;
    assert!(!pill_status_copy(&paused).contains("Last step"));
}
