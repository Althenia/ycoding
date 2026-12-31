use super::*;
use serde_json::json;

fn review() -> Review {
    serde_json::from_value(json!({
        "project": "Contracts",
        "cards":[{"meeting":{"meeting_id":"m1","title":"API review","status":"stopped","created_at":"2026-09-27T19:00:00Z","updated_at":"2026-09-27T19:05:00Z"},"source":"YMinutes","coverage":"Partial","unresolved":1,"revision":"r3"}],
        "moments":[{"segment":{"id":"s1","text":"เสนอให้ data_date เป็น required","start_ms":12300},"revision":2,"finalised":true,"track":"mixed","evidence_id":"e1"}],
        "conclusions":[{"finding":{"id":"f1","text":"Keep data_date optional","status":"confirmed","segment_ids":["s1"]},"kind":"impact","revision":"f4","acceptance":"Test an omitted field","citations":[{"id":"contract","path":"api.json","revision":"abc","first_line":3,"last_line":4,"excerpt":"optional"}]}]
    })).unwrap()
}

#[test]
fn a_private_finding_needs_its_own_current_citations_for_any_handoff() {
    let mut result = review();
    let mut page = ReviewPage::meeting("m1");
    assert!(!permits(&page, &result, "draft"));
    page.finding = Some("f1".into());
    assert!(permits(&page, &result, "draft"));
    assert!(!permits(&page, &result, "implement"));
    result.conclusions[0].work_session = Some("ses_work".into());
    result.conclusions[0].work_state = Some("draft".into());
    assert!(!permits(&page, &result, "draft"));
    assert!(permits(&page, &result, "implement"));
    result.moments[0].finalised = false;
    assert!(!permits(&page, &result, "implement"));
    result.moments[0].finalised = true;
    result.sources = result.conclusions[0].citations.clone();
    result.sources[0].revision = "changed".into();
    assert!(!permits(&page, &result, "implement"));
    result.sources.clear();
    result.conclusions[0].stale_reason = Some("Corrected".into());
    assert!(!permits(&page, &result, "implement"));
}

#[test]
fn previous_work_needs_reconfirmation_and_a_fresh_draft_for_changed_evidence() {
    let mut state = connected();
    let page = &mut state.meeting.engineering;
    page.page.finding = Some("f1".into());
    let mut reader = Reader::default();
    reader.enter(page.page.clone(), None);
    let item = &mut Arc::make_mut(page.review.as_mut().unwrap()).conclusions[0];
    item.finding.status = "unconfirmed".into();
    item.work_state = Some("previous".into());
    item.work_session = Some("ses_old".into());
    let visible = focused(&reader.place.page, reader.read(page).unwrap()).unwrap();
    assert_eq!(visible.work_session.as_deref(), Some("ses_old"));
    assert!(visible.diff.is_none() && visible.verification.is_none());
    for action in [Event::Draft, Event::Implement] {
        assert!(
            reader
                .revise(&action, &state.meeting, None, "", "")
                .is_err()
        );
    }
    assert!(
        matches!(reader.revise(&Event::Confirm, &state.meeting, None, "", ""),
        Ok(Command::Revise(body)) if body == json!({"action":"confirm","meeting_id":"m1","finding_id":"f1","revision":"f4"}))
    );
    let old_action = Scope::capture(&reader, &state);
    let mut next = reader.read(&state.meeting.engineering).unwrap().clone();
    next.conclusions[0].finding.status = "confirmed".into();
    next.conclusions[0].revision = "f5".into();
    state.meeting.engineering.review = Some(Arc::new(next));
    assert!(!old_action.current(&reader, &state));
    assert!(
        reader
            .revise(&Event::Implement, &state.meeting, None, "", "")
            .is_err()
    );
    let draft = reader
        .revise(&Event::Draft, &state.meeting, None, "", "")
        .expect("reconfirmed evidence permits a new draft");
    assert!(
        matches!(&draft, Command::Revise(body) if *body == json!({"action":"draft","meeting_id":"m1","finding_id":"f1","revision":"f5"}))
    );
    let send = request(&state, &state.meeting.directory, draft);
    assert!(state.meeting.begin(&send));
    assert!(!state.meeting.begin(&send));
    assert_eq!(state.meeting.engineering.pending.as_deref(), Some("draft"));
}

#[test]
fn previous_work_does_not_bypass_citation_or_session_guards() {
    let mut page = ReviewPage::meeting("m1");
    page.finding = Some("f1".into());
    for reason in [
        "stale",
        "blank",
        "missing",
        "changed",
        "provisional",
        "unavailable",
        "completed",
    ] {
        let mut result = review();
        let item = &mut result.conclusions[0];
        item.work_state = Some("previous".into());
        item.work_session = Some("ses_old".into());
        match reason {
            "stale" => item.stale_reason = Some("Evidence corrected".into()),
            "blank" => item.acceptance = Some("  ".into()),
            "missing" => item.citations.clear(),
            "changed" => item.citations[0].issue = Some("Revision unavailable".into()),
            "provisional" => result.moments[0].finalised = false,
            _ => item.work_state = Some(reason.into()),
        }
        for action in ["draft", "implement"] {
            assert!(!permits(&page, &result, action), "{reason}: {action}");
        }
    }
}

#[gpui::test]
fn previous_work_refresh_releases_the_old_receipt_without_replaying_it(
    cx: &mut gpui::TestAppContext,
) {
    let (_, cx) = cx.add_window_view(|_, _| crate::gpui_host::Root(None));
    let mut state = connected();
    let page = &mut state.meeting.engineering;
    page.page.finding = Some("f1".into());
    let mut reader = Reader::default();
    reader.enter(page.page.clone(), None);
    let item = &mut Arc::make_mut(page.review.as_mut().unwrap()).conclusions[0];
    item.work_session = Some("ses_old".into());
    item.work_state = Some("draft".into());
    let start = reader
        .revise(&Event::Implement, &state.meeting, None, "", "")
        .unwrap();
    let send = request(&state, &state.meeting.directory, start);
    reader.sent = Some(state.meeting.epoch);
    assert!(state.meeting.begin(&send));
    let mut receipt = state.meeting.clone();
    receipt.busy = false;
    receipt.engineering.pending = None;
    receipt.engineering.completed = Some("implement".into());
    receipt.engineering.reload = Some(reader.place.page.clone());
    let mut inputs = HashMap::new();
    cx.update(|window, cx| reader.sync(&state.meeting, &receipt, &mut inputs, window, cx));
    let read = reader.load(&receipt.engineering, false).unwrap();
    assert!(matches!(&read, Command::Page(page) if page == &reader.place.page));
    assert!(reader.load(&receipt.engineering, false).is_none());
    let refresh = request(&state, &receipt.directory, read);
    assert!(receipt.begin(&refresh));
    let mut refreshed = receipt.clone();
    refreshed.reading = false;
    let item = &mut Arc::make_mut(refreshed.engineering.review.as_mut().unwrap()).conclusions[0];
    item.work_state = Some("previous".into());
    item.finding.status = "unconfirmed".into();
    item.revision = "f5".into();
    cx.update(|window, cx| reader.sync(&receipt, &refreshed, &mut inputs, window, cx));
    assert!(reader.sent.is_none() && reader.queued.is_none());
    assert!(reader.load(&refreshed.engineering, false).is_none());
    assert!(refreshed.engineering.writable(Some(7)));
    let item = focused(
        &reader.place.page,
        reader.read(&refreshed.engineering).unwrap(),
    )
    .unwrap();
    assert_eq!(item.work_session.as_deref(), Some("ses_old"));
    assert_eq!(item.work_state.as_deref(), Some("previous"));
    assert!(
        reader
            .revise(&Event::Implement, &refreshed, None, "", "")
            .is_err()
    );
    assert!(
        matches!(reader.revise(&Event::Confirm, &refreshed, None, "", ""),
        Ok(Command::Revise(body)) if body["action"] == "confirm" && body["revision"] == "f5")
    );
}

#[test]
fn navigation_preserves_the_exact_search_page_and_both_offsets() {
    let mut reader = Reader::default();
    let history = ReviewPage {
        search: "API".into(),
        cursor: Some("opaque".into()),
        ..Default::default()
    };
    reader.place.page = history.clone();
    reader
        .place
        .reading
        .set_offset(gpui::point(px(0.), px(-43.5)));
    let detail = ReviewPage::meeting("m1");
    reader.enter(detail.clone(), None);
    reader
        .place
        .reading
        .set_offset(gpui::point(px(0.), px(-91.25)));
    reader
        .place
        .evidence
        .set_offset(gpui::point(px(0.), px(-403.75)));
    reader.enter(
        ReviewPage {
            finding: Some("f1".into()),
            ..detail.clone()
        },
        None,
    );
    assert_eq!(reader.place.page.cursor, None);
    assert_eq!(reader.place.evidence.offset().y, px(0.));
    reader.pop();
    assert_eq!(reader.place.page, detail);
    assert_eq!(reader.place.evidence.offset().y, px(-403.75));
    assert_eq!(reader.place.reading.offset().y, px(-91.25));
    reader.pop();
    assert_eq!(reader.place.page, history);
    assert_eq!(reader.place.reading.offset().y, px(-43.5));
}

#[test]
fn revamp_passive_source_controls_exclude_screen_capture_and_explain_authorized_import() {
    assert_eq!(
        PASSIVE_SOURCES,
        [("remote", "Remote audio"), ("mic", "Microphone")]
    );
    let surface = include_str!("surface.rs");
    assert!(!surface.contains(r#"("screen", "Screen")"#));
    assert!(!surface.contains("Screen capture needs Google Live"));
    assert!(surface.contains("authorized YMinutes package"));
    for provider in ["google", "openai"] {
        let mut form = Form::new(Edit::Passive);
        assert!(form.provider.is_none() && form.track.is_none());
        form.provider = Some(provider);
        for track in [None, Some("screen"), Some("mixed"), Some("Mic")] {
            form.track = track;
            assert!(form.request(Some("ses_1"), "device-2", None).is_err());
            assert_eq!(form.track, track);
            assert_eq!(form.provider, Some(provider));
        }
        for track in ["remote", "mic"] {
            form.track = Some(track);
            for invalid in ["", " device-2", "device-2 ", "device-2\n", "a\nb"] {
                assert!(form.request(Some("ses_1"), invalid, None).is_err());
            }
            assert!(matches!(form.request(Some("ses_1"), "device-2", None),
                Ok(Command::Revise(body)) if body == json!({"action":"passive-start","session_id":"ses_1","track":track,"device":"device-2","provider":provider})));
        }
    }
}

#[test]
fn passive_and_import_are_deliberate_distinct_actions() {
    let mut form = Form::new(Edit::Passive);
    assert!(form.request(Some("ses_1"), "device-2", None).is_err());
    form.provider = Some("openai");
    form.track = Some("screen");
    assert!(form.request(Some("ses_1"), "device-2", None).is_err());
    form.provider = Some("google");
    assert!(form.request(Some("ses_1"), "device-2", None).is_err());
    form.track = Some("remote");
    assert!(form.request(None, "device-2", None).is_err());
    assert!(form.request(Some("ses_1"), "\n", None).is_err());
    assert!(
        matches!(form.request(Some("ses_1"), "device-2", None), Ok(Command::Revise(body)) if body == json!({"action":"passive-start", "session_id":"ses_1", "track":"remote","device":"device-2","provider":"google"}))
    );
    let mut form = Form::new(Edit::Import);
    assert!(form.request(Some("ses_1"), "file.mp4", None).is_err());
    form.provider = Some("google");
    assert!(matches!(form.request(Some("ses_1"), "file.mp4", None),
        Ok(Command::Revise(body)) if body == json!({"action":"import","session_id":"ses_1","path":"file.mp4","provider":"google"})));
    assert!(
        matches!(form.request(Some("ses_1"), "yminutes://p/key/package", None), Ok(Command::Revise(body)) if body == json!({"action":"import", "session_id":"ses_1", "package":"yminutes://p/key/package"}))
    );
}

#[test]
fn corrections_deletion_and_rename_are_fenced_by_the_open_record() {
    let mut page = review();
    let correction = Form::new(Edit::Correct("m1".into(), "s1".into(), 2));
    assert!(
        matches!(correction.request(None, "ไม่บังคับ", Some(&page)), Ok(Command::Revise(body)) if body == json!({"action":"correct", "meeting_id":"m1", "segment_id":"s1", "revision":"2", "text":"ไม่บังคับ"}))
    );
    let mut other = page.clone();
    other.cards[0].meeting.meeting_id = "other".into();
    assert!(
        correction
            .request(None, "other meeting", Some(&other))
            .is_err()
    );
    page.moments[0].revision += 1;
    assert!(correction.request(None, "new", Some(&page)).is_err());
    let delete = Form::new(Edit::Delete("m1".into(), "r3".into()));
    assert!(
        matches!(delete.request(None, "", Some(&page)), Ok(Command::Revise(body)) if body == json!({"action":"delete", "confirmed":true, "meeting_id":"m1", "revision":"r3"}))
    );
    page.cards[0].revision = "r4".into();
    assert!(delete.request(None, "", Some(&page)).is_err());
    let rename = Form::new(Edit::Rename("m1".into(), "r4".into()));
    for bad in [
        "",
        "  ",
        "first\nsecond",
        "hidden\u{202e}text",
        "hidden\u{2066}id",
        &"ก".repeat(121),
    ] {
        assert!(rename.request(None, bad, Some(&page)).is_err());
    }
    assert!(
        matches!(rename.request(None, &"ก".repeat(120), Some(&page)), Ok(Command::Rename { id, title }) if id == "m1" && title.chars().count() == 120)
    );
    page.cards[0].meeting.meeting_id = "foreign".into();
    assert!(rename.request(None, "new", Some(&page)).is_err());
}

#[test]
fn the_default_translation_route_is_private_before_and_after_admission() {
    let mut view = View {
        capabilities: Some(crate::meeting::Capabilities {
            default_model: Some("gemini-4-live-translate".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    for mode in Participation::ALL {
        let command =
            Command::from_home("abc-defg-hij", &Preferences::default(), mode, false).unwrap();
        assert_eq!(
            speech_issue(&view, &command).is_none(),
            mode == Participation::Private
        );
    }
    let tab = Command::from_home(
        "",
        &Preferences::default(),
        Participation::WhenAddressed,
        false,
    )
    .unwrap();
    assert!(speech_issue(&view, &tab).is_none());
    for command in [
        Command::Control(Control::Speaking(true)),
        Command::Control(Control::Mode(Participation::Active)),
        Command::Speak("public".into()),
    ] {
        assert!(speech_issue(&view, &command).is_some());
    }
    assert!(speech_issue(&view, &Command::Control(Control::Interrupt)).is_none());
    assert!(speech_issue(&view, &Command::Leave).is_none());
    view.room = Some(Room {
        live_model: Some("gemini-4-live".into()),
        ..Default::default()
    });
    assert!(speech_issue(&view, &Command::Control(Control::Speaking(true))).is_none());
}

#[test]
fn a_public_route_needs_its_own_profile_and_the_current_provider() {
    let mut view = connected().meeting;
    view.capabilities = Some(crate::meeting::Capabilities {
        enabled: true,
        configured: true,
        default_provider: Some("google".into()),
        default_model: Some("gemini-4-live".into()),
        default_profile: Some("team".into()),
        providers: vec!["google".into(), "openai".into()],
        ..Default::default()
    });
    let public = Command::from_home(
        "abc-defg-hij",
        &Preferences::default(),
        Participation::WhenAddressed,
        false,
    )
    .unwrap();
    assert!(speech_issue(&view, &public).is_none());
    view.capabilities.as_mut().unwrap().default_profile = None;
    assert!(speech_issue(&view, &public).is_some());
    let Command::Start(_, join) = public else {
        unreachable!()
    };
    let ready = Command::Join(join.unwrap());
    view.room = Some(Room {
        phase: "ready".into(),
        live_model: Some("gemini-4-live".into()),
        live_provider: Some("google".into()),
        live_profile: Some("bound".into()),
        ..Default::default()
    });
    assert!(speech_issue(&view, &ready).is_none());
    view.room.as_mut().unwrap().live_model = Some("gemini-4-live-translate".into());
    assert!(speech_issue(&view, &ready).is_some());
    view.room.as_mut().unwrap().live_model = Some("gemini-4-live".into());
    view.room.as_mut().unwrap().live_profile = None;
    assert!(speech_issue(&view, &Command::Control(Control::Speaking(true))).is_some());
    assert!(speech_issue(&view, &Command::Control(Control::Speaking(false))).is_none());
    view.capabilities.as_mut().unwrap().default_profile = Some("workspace".into());
    view.room.as_mut().unwrap().live_provider = Some("openai".into());
    assert!(speech_issue(&view, &ready).is_some());
}

pub(super) fn connected() -> State {
    let mut state = State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 7,
        version: "test".into(),
        pid: 1,
    };
    state.meeting.connection = Some(7);
    state.meeting.directory = "/synthetic/events".into();
    state.meeting.engineering = Engineering {
        enabled: true,
        revision: Some(7),
        review: Some(Arc::new(review())),
        page: ReviewPage::meeting("m1"),
        ..Default::default()
    };
    state.chat.selected_session = Some("ses_events".into());
    state.chat.session = Some(ui::SessionRow {
        id: "ses_events".into(),
        title: "Events API".into(),
        directory: Some("/synthetic/events".into()),
        parent_id: None,
        origin: None,
        activity: 1,
        archived: false,
        removed: false,
        pinned: false,
        ordinary: true,
        status_known: true,
        running: false,
        waiting: false,
    });
    state.chat.revert = Read::Ready(ui::AtRevision {
        revision: 7,
        value: None,
    });
    state
}

#[test]
fn project_work_requires_the_selected_idle_root_in_this_exact_location() {
    use actions::project_session;
    let meeting = connected();
    let mut workspace = meeting.clone();
    assert_eq!(project_session(&workspace, &meeting), Some("ses_events"));
    for change in [
        |s: &mut State| s.chat.selected_session = Some("ses_other".into()),
        |s: &mut State| {
            s.chat.session.as_mut().unwrap().directory = Some("/synthetic/another".into())
        },
        |s: &mut State| s.chat.session.as_mut().unwrap().parent_id = Some("ses_parent".into()),
        |s: &mut State| s.chat.session.as_mut().unwrap().status_known = false,
        |s: &mut State| s.chat.session.as_mut().unwrap().running = true,
        |s: &mut State| s.chat.session.as_mut().unwrap().waiting = true,
        |s: &mut State| s.chat.session.as_mut().unwrap().archived = true,
        |s: &mut State| s.chat.session.as_mut().unwrap().removed = true,
        |s: &mut State| s.chat.revert = Read::Unavailable,
        |s: &mut State| {
            s.chat.revert = Read::Ready(ui::AtRevision {
                revision: 6,
                value: None,
            })
        },
        |s: &mut State| s.connection.generation += 1,
        |s: &mut State| {
            s.chat.revert = Read::Ready(ui::AtRevision {
                revision: 7,
                value: Some("message".into()),
            })
        },
    ] {
        workspace = meeting.clone();
        change(&mut workspace);
        assert_eq!(project_session(&workspace, &meeting), None);
    }
    let mut reader = Reader::default();
    let mut import = Form::new(Edit::Import);
    import.owner = Some("ses_events".into());
    reader.form = Some(import);
    assert!(
        reader
            .revise(
                &Event::Save,
                &meeting.meeting,
                Some("ses_other"),
                "yminutes://p/key/package",
                ""
            )
            .is_err()
    );
    assert!(
        reader
            .revise(
                &Event::Save,
                &meeting.meeting,
                Some("ses_events"),
                "yminutes://p/key/package",
                ""
            )
            .is_ok()
    );
}

#[test]
fn analysis_never_converts_a_question_into_a_prompt_or_uses_paths_without_a_session() {
    let state = connected();
    let mut reader = Reader::default();
    reader.enter(ReviewPage::meeting("m1"), None);
    let view = &state.meeting;
    assert!(
        matches!(reader.revise(&Event::Analyze,view,None,"What changed?",""),Ok(Command::Revise(request)) if request==json!({"action":"analyze","meeting_id":"m1","revision":"r3","text":"What changed?","paths":[]}))
    );
    assert!(
        reader
            .revise(&Event::Analyze, view, None, "Inspect", "api.json")
            .is_err()
    );
    assert!(
        reader
            .revise(
                &Event::Analyze,
                view,
                Some("ses_events"),
                "Inspect",
                &"api.json\n".repeat(13)
            )
            .is_err()
    );
    assert!(
        reader
            .revise(&Event::CancelAnalysis, view, None, "", "")
            .is_err()
    );
    let mut pending = view.clone();
    pending.busy = true;
    pending.engineering.pending = Some("analyze".into());
    assert!(
        matches!(reader.revise(&Event::CancelAnalysis,&pending,None,"",""),Ok(Command::Revise(request)) if request==json!({"action":"cancel","meeting_id":"m1"}))
    );
    assert!(can_interrupt(&pending, Some(7)));
    assert!(!can_interrupt(&pending, Some(8)));
    assert!(!can_interrupt(&pending, None));
}

#[test]
fn recovering_an_unconfirmed_change_queues_one_read_and_no_write() {
    let mut state = connected().meeting.engineering;
    state.revision = None;
    state.issue = Some("Action not confirmed".into());
    let mut reader = Reader::default();
    reader.enter(state.page.clone(), None);
    assert!(reader.load(&state, false).is_none());
    reader.recheck = true;
    assert!(matches!(reader.load(&state,false),Some(Command::Page(page)) if page==state.page));
    assert!(reader.load(&state, false).is_none());
    reader.read_refused(false);
    assert!(reader.queued.is_none());
    assert!(reader.load(&state, false).is_none());
    state.reload = Some(state.page.clone());
    assert!(matches!(reader.load(&state,false),Some(Command::Page(page)) if page==state.page));
    assert!(reader.load(&state, false).is_none());
    reader.read_refused(true);
    assert!(reader.load(&state, false).is_none());
}

#[test]
fn stale_or_replaced_pages_cannot_reuse_a_rendered_action() {
    let state = connected();
    let mut reader = Reader::default();
    reader.enter(state.meeting.engineering.page.clone(), None);
    let scope = Scope::capture(&reader, &state);
    assert!(scope.current(&reader, &state));
    for change in [
        |s: &mut State| s.connection.generation += 1,
        |s: &mut State| s.meeting.epoch += 1,
        |s: &mut State| s.meeting.directory = "/elsewhere".into(),
        |s: &mut State| s.meeting.engineering.review = Some(Arc::new(review())),
        |s: &mut State| s.meeting.engineering.review = None,
    ] {
        let mut changed = state.clone();
        change(&mut changed);
        assert!(!scope.current(&reader, &changed));
    }
    reader.place.page.finding = Some("other".into());
    assert!(!scope.current(&reader, &state));
    assert!(reader.read(&state.meeting.engineering).is_none());
    assert!(
        reader
            .revise(&Event::Draft, &state.meeting, None, "", "")
            .is_err()
    );
}

#[test]
fn only_the_matching_missing_recap_is_refetched_on_return() {
    let mut state = connected();
    let view = &mut state.meeting;
    view.selected_recent = Some(
        view.engineering.review.as_ref().unwrap().cards[0]
            .meeting
            .clone(),
    );
    assert!(
        matches!(recap_request(view,"m1"), Some(Command::OpenRecent(item)) if item.meeting_id=="m1")
    );
    assert!(recap_request(view, "other").is_none());
    view.recent_notes = Some(Arc::new(crate::meeting::Notes {
        meeting_id: "m1".into(),
        ..Default::default()
    }));
    assert!(recap_request(view, "m1").is_none());
    view.recent_notes = None;
    view.selected_recent = None;
    assert!(recap_request(view, "m1").is_none());
}

#[test]
fn safety_controls_remain_live_and_remote_runtime_cannot_capture_this_mac() {
    let mut state = connected();
    state.connection.mode = Some(Mode::Shared);
    state.settings.shared_endpoint = Some("https://remote.example".into());
    assert!(!actions::local_runtime(&state));
    state.settings.shared_endpoint = Some("http://127.0.0.1:8712/".into());
    assert!(actions::local_runtime(&state));
    for action in ["analyze", "frame", "clip", "draft", "correct"] {
        state.meeting.busy = true;
        state.meeting.engineering.pending = Some(action.into());
        assert!(can_interrupt(&state.meeting, Some(7)));
        assert!(!state.meeting.engineering.writable(Some(7)));
    }
    state.meeting.engineering.pending = None;
    assert!(!can_interrupt(&state.meeting, Some(7)));
}
