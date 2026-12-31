use super::*;
use crate::{
    ui_state_tests::{CLIP, EDIT, image_state, video_call, video_receipt},
    view::DraftEditor,
};
use serde_json::json;

#[test]
fn generated_video_model_boundaries_and_exact_metadata_are_checked_before_reading() {
    let mut raw = video_receipt(CLIP, 2, "completed");
    raw["original"]["bytes"] = json!(134217728);
    raw["poster"]["bytes"] = json!(1048576);
    let allowed = Receipt::parse(&raw).unwrap();
    assert_eq!(allowed.original.as_ref().unwrap().bytes, 134217728);
    for (path, value) in [
        ("/original/audio", json!(false)),
        ("/original/durationMs", json!(3100)),
        ("/original/width", json!(1280)),
        ("/original/height", json!(720)),
        ("/poster/digest", json!("G".repeat(64))),
        ("/estimatedCredits", json!(-1)),
    ] {
        let mut bad = raw.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(Receipt::parse(&bad).is_none(), "{path}");
    }
    let mut jobs = video_receipt(CLIP, 1, "queued");
    for (op, model, tier, duration, valid) in [
        ("animate", "omni_flash_1_2", "360p", 3, true),
        ("edit", "omni_flash_1_2", "720p", 15, true),
        ("extend", "omni_flash_1_2", "720p", 10, true),
        ("extend", "omni_flash_1_2", "720p", 11, false),
        ("generate", "veo_3_1_lite", "720p", 4, true),
        ("animate", "veo_3_1_lite", "720p", 6, true),
        ("reference", "veo_3_1_lite", "720p", 8, true),
        ("reference", "veo_3_1_lite", "720p", 6, false),
        ("generate", "veo_3_1_lite", "360p", 4, false),
        ("edit", "veo_3_1_lite", "720p", 4, false),
        ("extend", "veo_3_1_lite", "720p", 4, false),
    ] {
        jobs["operation"] = json!(op);
        jobs["model"] = json!(model);
        jobs["resolution"] = json!(tier);
        jobs["duration"] = json!(duration);
        assert_eq!(
            Receipt::parse(&jobs).is_some(),
            valid,
            "{op}, {model} {duration}"
        );
    }
    let mut update = video_receipt(CLIP, 3, "uncertain");
    update["code"] = json!("https://example.invalid/private-code");
    let clean = Receipt::parse(&update).unwrap();
    assert!(!format!("{clean:?}").contains("private-code"));
    assert!(clean.summary().contains("Do not submit again"));
    for (key, value) in [
        ("jobID", json!("vid_0123456789abcdef0123456789abcdeF")),
        ("progress", json!(101)),
        ("progress", json!(-1)),
        ("parentJobID", json!(CLIP)),
        ("sessionID", json!("ses_other")),
        ("url", json!("https://example.invalid/private")),
    ] {
        let mut invalid = update.clone();
        invalid[key] = value;
        assert!(Receipt::parse(&invalid).is_none(), "{key}");
    }
}

#[test]
fn generated_video_actions_draft_the_exact_job_without_delivery_or_provider_changes() {
    for (stage, action, expected) in [
        ("generating", Control::Cancel, "Cancel"),
        ("queued", Control::Status, "Check status of"),
        ("paused", Control::Resume, "Resume"),
        ("completed", Control::Edit, "Edit"),
        ("completed", Control::Extend, "Extend"),
        ("completed", Control::Save, "Save original for"),
    ] {
        let mut state = image_state(json!([video_call("clip", video_receipt(CLIP, 3, stage))]));
        let owner = Owner::for_message(&state, "msg_art", CLIP).unwrap();
        let mut prepared = Prepared::new(owner.clone(), owner.record(&state).unwrap().clone());
        let selection = prepared.selection();
        if stage == "completed" {
            prepared.source = Some(selection.media(22 * 1024 * 1024, "pinned".into()));
        }
        state.chat.videos.jobs.insert(CLIP.into(), prepared);
        let mut editor = DraftEditor::default();
        let before = "🙂 Existing instruction";
        editor.edit(before.into());
        let copy = state.clone();
        editor.reference_video(&state, &selection, action).unwrap();
        assert_eq!(
            editor.text(),
            format!("{before}\n{expected} video job {CLIP} with video_gen")
        );
        let after = editor.text().to_owned();
        assert!(editor.reference_video(&state, &selection, action).is_err());
        assert_eq!(editor.text(), after);
        assert_eq!(state, copy);
        assert!(editor.images().is_empty() && editor.picks().is_empty());
        for mut obsolete in [
            state.clone(),
            state.clone(),
            state.clone(),
            state.clone(),
            state.clone(),
        ]
        .into_iter()
        .enumerate()
        {
            let stale = &mut obsolete.1;
            match obsolete.0 {
                0 => stale.chat.selected_session = Some("ses_other".into()),
                1 => stale.connection.generation += 1,
                2 => stale.chat.transcript_pages.as_mut().unwrap().page.epoch = "other".into(),
                3 => stale.chat.videos.blocked = true,
                _ => stale.chat.session.as_mut().unwrap().removed = true,
            }
            editor.edit(before.into());
            assert!(editor.reference_video(stale, &selection, action).is_err());
            assert_eq!(editor.text(), before);
        }
    }
}

#[test]
fn generated_video_prepared_transitions_match_flow_takeover_and_import_recovery() {
    let stage = |name, revision| Receipt::parse(&video_receipt(CLIP, revision, name)).unwrap();
    let paused = stage("paused", 3);
    assert!(
        paused.stage.active(),
        "Flow can continue after a paused grant becomes active"
    );
    assert!(paused.details().contains("Chrome"));
    assert!(stage("generating", 4).follows(&paused));
    let mut failed = video_receipt(CLIP, 4, "failed");
    failed["code"] = json!("download");
    failed["progress"] = json!(53);
    let failed = Receipt::parse(&failed).unwrap();
    assert!(!failed.stage.active());
    assert!(failed.details().contains("Download"));
    assert!(
        !failed.stage_label().contains('%'),
        "stopped progress is not live"
    );
    assert!(stage("downloading", 5).follows(&failed));
    assert!(stage("completed", 7).follows(&failed));
    for name in ["cancelled", "completed"] {
        assert!(!stage("generating", 9).follows(&stage(name, 8)));
    }
    for (stage, expected) in [
        ("failed", true),
        ("interrupted", true),
        ("uncertain", true),
        ("completed", false),
        ("cancelled", false),
    ] {
        let mut job = video_receipt(CLIP, 4, stage);
        if stage == "failed" {
            job["code"] = json!("download");
        }
        let mut state = image_state(json!([video_call("clip", job)]));
        let owner = Owner::for_message(&state, "msg_art", CLIP).unwrap();
        let held = Prepared::new(owner.clone(), owner.record(&state).unwrap().clone());
        let selection = held.selection();
        state.chat.videos.jobs.insert(CLIP.into(), held);
        assert_eq!(
            selection.draft(&state, Control::Resume).is_some(),
            expected,
            "{stage}"
        );
    }
}

#[test]
fn generated_video_inconsistent_controls_and_forged_routes_never_acquire_a_job() {
    for mut input in [
        json!({"operation":"status"}),
        json!({"operation":"save","jobID":EDIT}),
        json!({"operation":"generate","route":"acp"}),
        json!({"operation":"edit"}),
        json!({"operation":"animate","jobID":CLIP}),
    ] {
        input["prompt"] = json!("private-brief");
        let mut call = video_call("clip", video_receipt(CLIP, 4, "completed"));
        call["state"]["input"] = input;
        let state = image_state(json!([call]));
        assert!(Owner::for_message(&state, "msg_art", CLIP).is_none());
        let message = &crate::view::visible(&state.chat.transcript, Some(4)).unwrap()[0];
        assert!(!format!("{message:?}").contains("private-"));
    }
}

#[test]
fn generated_video_original_range_is_bounded_to_a_verified_current_card() {
    let mut state = image_state(json!([video_call(
        "clip",
        video_receipt(CLIP, 5, "completed")
    )]));
    let owner = Owner::for_message(&state, "msg_art", CLIP).unwrap();
    let mut prepared = Prepared::new(owner.clone(), owner.record(&state).unwrap().clone());
    let size = 22 * 1024 * 1024;
    let source = prepared.selection().media(size, "expected".into());
    assert!(!source.current(&state));
    prepared.source = Some(source.clone());
    state.chat.videos.jobs.insert(CLIP.into(), prepared);
    assert!(source.current(&state));
    assert!(source.request(size, 1).is_none());
    assert_eq!(source.request(size - 1, 1000).unwrap().length, 1);
    let request = source.request(0, u32::MAX).unwrap();
    assert!(request.length <= 524288);
    assert_eq!(request.session_id, "ses_art");
    assert_eq!(request.path, format!("video:{CLIP}:original"));
    assert_eq!(request.artifact_id.as_deref(), Some(request.path.as_str()));
    assert_eq!(request.expected_revision.as_deref(), Some("expected"));
    assert!(request.resource.is_none());
    let mut forgery = source.clone();
    forgery.target.artifact_id = format!("video:{EDIT}:original");
    assert!(!forgery.current(&state));
    state.chat.videos.blocked = true;
    assert!(!source.current(&state));
    state.chat.videos.blocked = false;
    state.chat.transcript_pages.as_mut().unwrap().page.messages = Default::default();
    assert!(!source.current(&state));
}
