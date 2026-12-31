use super::*;
use crate::meeting::{Command, Control, Mode};
use std::path::Path;

const PUBLIC: &str = "Could you repeat the last question?";

struct Launcher {
    main: Fixture,
    private: Rc<Fixture>,
}

impl Application for Launcher {
    fn meeting_window(&self) -> Option<Rc<dyn Application>> {
        Some(self.private.clone())
    }
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        if matches!(intent, Intent::MeetingWindow(_) | Intent::Meeting(_)) {
            return Err("Main controller received a private Meeting action");
        }
        self.main.submit(intent)
    }
    fn snapshot(&self) -> Arc<State> {
        self.main.snapshot()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        self.main.drain_attention()
    }
    fn shutdown(&self) {}
}

fn launch_private(cx: &mut gpui::AsyncApp, output: &Path) -> Result<(), String> {
    let private = Rc::new(Fixture::new(Scene::MeetingReady.state()));
    let mut state = Scene::AtelierFocus.state();
    let session = state.chat.session.as_mut().ok_or("Missing main Session")?;
    session.id = "ses_main".into();
    session.directory = Some(private.snapshot().meeting.directory.clone());
    state.chat.selected_session = Some(session.id.clone());
    let app = Rc::new(Launcher {
        main: Fixture::new(state),
        private: private.clone(),
    });
    let layout = output.join("launch").join("layout.json");
    let bounds = cx.update(|cx| Bounds::centered(None, size(px(1200.), px(800.)), cx));
    let main = cx
        .open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| {
                Root(Some(
                    Desktop::new(app, layout, window, cx).expect("main meeting fixture"),
                ))
            })
        })
        .map_err(|error| error.to_string())?;
    let child = main
        .update(cx, |root, window, cx| {
            let main = root.0.as_mut().unwrap();
            main.draft.edit("Keep my main draft".into());
            main.draft_sync = true;
            main.update_inputs();
            main.handle(Action::ComposerDestination(23), window, cx);
            let child = main.meeting_window.ok_or("Meeting window missing")?;
            main.handle(
                Action::ScreenIndex(screen_index::Action::Step(24)),
                window,
                cx,
            );
            if main.meeting_window.map(|window| window.window_id()) != Some(child.window_id())
                || main.meeting.is_some()
                || main.state.chat.selected_session.as_deref() != Some("ses_main")
                || main.draft.text() != "Keep my main draft"
                || main.composer.text() != "Keep my main draft"
            {
                return Err(
                    "Meeting launch duplicated the window or changed the main Session".to_owned(),
                );
            }
            Ok(child)
        })
        .map_err(|error| error.to_string())??;
    for (target, sibling, expected) in [
        (main, child, "atelier-views"),
        (child, main, "meeting-room"),
    ] {
        draw_scene(target.into(), cx)?;
        let bounds = probe(expected).ok_or_else(|| format!("Missing {expected} before redraw"))?;
        cx.update_window(sibling.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .map_err(|error| error.to_string())?;
        if probe(expected) != Some(bounds) {
            return Err(format!(
                "Sibling redraw replaced the target's {expected} geometry"
            ));
        }
    }
    child.update(cx, |root,window,cx| {
        let desktop = root.0.as_mut().ok_or("Missing private Meeting host")?;
        if desktop.meeting.is_none() || desktop.state.chat.selected_session != private.snapshot().chat.selected_session || !private.admissions.borrow().is_empty() {
            return Err("Meeting launch selected the wrong Session or acted before a user action".to_owned());
        }
        desktop.handle(Action::Meeting(meeting::Action::Submit(Box::new(crate::meeting::Request {
            revision: desktop.state.connection.revision().unwrap(),
            directory: desktop.state.meeting.directory.clone(),
            id: desktop.state.meeting.id().map(str::to_owned),
            epoch: desktop.state.meeting.epoch,
            command: Command::Leave,
        }))),window,cx);
        if !matches!(private.admissions.borrow().as_slice(), [Intent::Meeting(request)] if matches!(request.command, Command::Leave)) {
            return Err("Expected exactly one private Meeting action".to_owned());
        }
        window.remove_window();
        Ok(())
    }).map_err(|e| e.to_string())??;
    main.update(cx, |_, window, _| window.remove_window())
        .map_err(|error| error.to_string())
}

pub(super) async fn run(
    cx: &mut gpui::AsyncApp,
    handle: gpui::WindowHandle<Root>,
    source: Rc<Fixture>,
    output: &Path,
) -> Result<(), String> {
    launch_private(cx, output)?;
    let draw = |cx: &mut gpui::AsyncApp| draw_scene(handle.into(), cx);
    let save = |cx: &mut gpui::AsyncApp, label: &str| {
        draw(cx)?;
        handle
            .update(cx, |_, window, _| window.render_to_image())
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?
            .save(output.join(format!("{label}.png")))
            .map_err(|e| e.to_string())
    };
    let refresh = |cx: &mut gpui::AsyncApp, state: State| {
        source.state.replace(Arc::new(state));
        handle
            .update(cx, |root, window, cx| {
                let desktop = root.0.as_mut().ok_or("Meeting unavailable")?;
                desktop.refresh(window, cx);
                desktop.update_inputs();
                Ok::<_, String>(())
            })
            .map_err(|e| e.to_string())??;
        draw(cx)
    };
    let mut anchor = None;
    let mut live = Scene::MeetingLive.state();
    live.meeting.room.as_mut().unwrap().speaking_enabled = false;
    save(cx, "01-setup")?;
    for id in [
        "join",
        "work",
        "companion-close",
        "notes",
        "voice-tab",
        "toggle-speaking",
        "review-speech",
        "cancel-review",
        "review-speech",
        "speak",
        "mute",
        "leave",
    ] {
        draw(cx)?;
        let selector = if id == "companion-close" {
            id.to_owned()
        } else {
            format!("meeting-{id}")
        };
        let [x, y, w, h] = probe(&selector).ok_or_else(|| format!("Missing {id}"))?;
        cx.update_window(handle.into(), |_, window, cx| {
            if x < 0.
                || y < 0.
                || w < 24.
                || h < 24.
                || px(x + w) > window.viewport_size().width
                || px(y + h) > window.viewport_size().height
            {
                return Err(format!("{id} outside viewport: {x},{y} {w}x{h}"));
            }
            if id == "cancel-review" {
                window.dispatch_event(
                    gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse("enter").unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
            } else {
                click_at(window, cx, x + w / 2., y + h / 2.);
            }
            Ok(())
        })
        .map_err(|e| e.to_string())??;
        let end = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            draw(cx)?;
            let settled = match id {
                "work" => probe("companion").is_some(),
                "companion-close" => probe("companion").is_none(),
                "notes" => probe("meeting-notes-scroll").is_some(),
                "voice-tab" | "cancel-review" => probe("meeting-speech").is_some(),
                "review-speech" => probe("meeting-speak").is_some(),
                _ => !source.admissions.borrow().is_empty(),
            };
            if settled {
                break;
            }
            if std::time::Instant::now() >= end {
                return Err(format!("No result from {id}"));
            }
        }
        let writes = source.admissions.take();
        let request = match writes.as_slice() {
            [] => None,
            [Intent::Meeting(r)]
                if r.directory == live.meeting.directory
                    && Some(r.revision) == live.connection.revision()
                    && r.id.as_deref() == source.snapshot().meeting.id() =>
            {
                Some(&r.command)
            }
            _ => return Err(format!("Unexpected admission at {id}")),
        };
        match (id, request) {
            ("join", Some(Command::Join(join)))
                if !join.speaking
                    && join.mode == Mode::WhenAddressed
                    && join.url == "abc-defg-hij" =>
            {
                refresh(cx, Scene::MeetingWaiting.state())?;
                handle
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().unwrap();
                        desktop.composer.set_text(DRAFT);
                        desktop.read_composer();
                        window.focus(&desktop.composer.focus_handle(cx), cx);
                    })
                    .map_err(|e| e.to_string())?;
                save(cx, "02-waiting")?;
                anchor = probe("composer-input");
                refresh(cx, live.clone())?;
                save(cx, "03-listening")?;
                if !handle
                    .update(cx, |root, window, cx| {
                        root.0
                            .as_ref()
                            .unwrap()
                            .composer
                            .focus_handle(cx)
                            .is_focused(window)
                    })
                    .map_err(|e| e.to_string())?
                {
                    return Err("Admission stole private focus".into());
                }
            }
            ("work", None) => {
                if !handle
                    .update(cx, |root, _, _| {
                        root.0.as_ref().unwrap().companion.state.tab == model::Tab::Activity
                    })
                    .map_err(|e| e.to_string())?
                {
                    return Err("Work did not open private Activity".into());
                }
                save(cx, "04-work")?;
                let [x, y, w, h] = probe("focus-tool-msg_atelier_reply_1-part_audit-chip")
                    .ok_or("Missing subagent disclosure")?;
                let [sx, sy, sw, sh] = probe("focus-tool-msg_atelier_reply_1-part_audit-status")
                    .ok_or("Missing subagent status")?;
                let [ax, ay, aw, ah] = probe("inspect-shell:msg_atelier_reply_1:part_audit")
                    .ok_or("Missing subagent Inspect")?;
                if sw <= 0.
                    || sh <= 0.
                    || aw <= 0.
                    || ah <= 0.
                    || sx < x
                    || sy < y
                    || sx + sw > x + w + 0.5
                    || sy + sh > y + h + 0.5
                    || (sx < ax + aw && ax < sx + sw && sy < ay + ah && ay < sy + sh)
                {
                    return Err(format!(
                        "Subagent status {sx},{sy} {sw}×{sh} escapes disclosure {x},{y} {w}×{h} or overlaps Inspect {ax},{ay} {aw}×{ah}"
                    ));
                }
            }
            ("companion-close", None) => (),
            ("notes", None) => save(cx, "05-notes")?,
            ("voice-tab", None) => {
                if !handle
                    .update(cx, |root, _, _| {
                        root.0
                            .as_ref()
                            .unwrap()
                            .field_text("meeting-speech")
                            .is_empty()
                    })
                    .map_err(|e| e.to_string())?
                {
                    return Err("Public field was prefilled".into());
                }
            }
            ("toggle-speaking", Some(Command::Control(Control::Speaking(true)))) => {
                live.meeting.room.as_mut().unwrap().speaking_enabled = true;
                refresh(cx, live.clone())?;
                handle
                    .update(cx, |root, _, _| {
                        root.0.as_ref().unwrap().inputs["meeting-speech"].set_text(PUBLIC)
                    })
                    .map_err(|e| e.to_string())?;
            }
            ("review-speech", None) => save(cx, "06-review")?,
            ("cancel-review", None) => {
                if !handle
                    .update(cx, |root, window, cx| {
                        let field = &root.0.as_ref().unwrap().inputs["meeting-speech"];
                        field.text() == PUBLIC && field.focus_handle(cx).is_focused(window)
                    })
                    .map_err(|e| e.to_string())?
                {
                    return Err("Cancel lost public edit focus or draft".into());
                }
            }
            ("speak", Some(Command::Speak(text))) if text == PUBLIC => {
                draw(cx)?;
                if probe("meeting-speak").is_some() {
                    return Err("Confirmation still armed".into());
                }
            }
            ("mute", Some(Command::Control(Control::Mute(true)))) => {
                live.meeting.room.as_mut().unwrap().muted = true;
                refresh(cx, live.clone())?;
                save(cx, "07-muted")?;
            }
            ("leave", Some(Command::Leave)) => {
                let room = live.meeting.room.as_mut().unwrap();
                room.phase = "left".into();
                room.partial_transcript = None;
                room.speaking_enabled = false;
                let meeting_id = room.meeting_id.clone().unwrap_or_default();
                let session_id = room.session_id.clone();
                let title = room.title.clone().unwrap_or_else(|| "Meeting recap".into());
                live.meeting.selected_recent = Some(crate::meeting::Recent {
                    meeting_id,
                    session_id,
                    title,
                    status: "stopped".into(),
                    created_at: "Today".into(),
                    updated_at: "Now".into(),
                    elapsed_ms: Some(32_000),
                });
                live.meeting.recent_notes = live.meeting.notes.clone();
                refresh(cx, live.clone())?;
                if probe("meeting-leave").is_some() {
                    return Err("Leave did not settle".into());
                }
            }
            _ => return Err(format!("Unexpected Meeting operation after {id}")),
        }
        if matches!(id, "work" | "companion-close") {
            let input = probe("composer-input");
            let clear = match (input, probe("companion")) {
                (Some(input), Some(companion)) => input[0] + input[2] <= companion[0] + 1.,
                (input, None) => input.is_some(),
                (None, Some(_)) => false,
            };
            if !clear {
                return Err(format!(
                    "Docked Companion covers the private composer at {id}"
                ));
            }
            anchor = input;
        }
        let private_ok = handle
            .update(cx, |root, _, _| {
                let desktop = root.0.as_ref().unwrap();
                desktop.composer.text() == DRAFT
                    && desktop.state.meeting.session()
                        == desktop.state.chat.selected_session.as_deref()
            })
            .map_err(|e| e.to_string())?;
        if id == "leave" {
            if probe("meeting-recap-summary").is_none() {
                return Err("Leave did not open centered recap".into());
            }
            let summary = probe("meeting-recap-summary").unwrap();
            let notes =
                probe("meeting-notes-pane").ok_or("Leave recap missing meeting-notes-pane")?;
            let ask = probe("meeting-recap-ask-bar")
                .ok_or("Leave recap missing meeting-recap-ask-bar")?;
            if ask[0] < notes[0] - 1. || ask[0] + ask[2] > notes[0] + notes[2] + 1. {
                return Err(format!(
                    "Recap ask bar not contained in right notes pane: ask={ask:?} notes={notes:?}"
                ));
            }
            if notes[0] >= summary[0] + summary[2] - 1. {
                let gap = notes[0] - (summary[0] + summary[2]);
                if (gap - 46.).abs() > 2. {
                    return Err(format!("Recap wide column gap expected 46px, got {gap}"));
                }
                if summary[2] <= notes[2] {
                    return Err(format!(
                        "Recap wide summary column should exceed right notes column: summary={} notes={}",
                        summary[2], notes[2]
                    ));
                }
            }
            for forbidden in [
                "meeting-open-recap",
                "meeting-transcript",
                "meeting-speak",
                "meeting-voice-tab",
                "meeting-another",
                "meeting-join",
                "meeting-url",
            ] {
                if probe(forbidden).is_some() {
                    return Err(format!("Leave exposed {forbidden}"));
                }
            }
            if !private_ok {
                return Err(format!("Private work changed at {id}"));
            }
        } else if anchor.is_none() || anchor != probe("composer-input") || !private_ok {
            return Err(format!("Private work changed at {id}"));
        }
    }
    Ok(())
}
