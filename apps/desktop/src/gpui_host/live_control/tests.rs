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
