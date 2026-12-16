use super::*;
use crate::meeting::{Command, Control, Mode};
use std::path::Path;

const PUBLIC: &str = "Could you repeat the last question?";

pub(super) async fn run(
    cx: &mut gpui::AsyncApp,
    handle: gpui::WindowHandle<Root>,
    source: Rc<Fixture>,
    output: &Path,
) -> Result<(), String> {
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
            ("join", Some(Command::Start(_, Some(join))))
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
        if anchor.is_none()
            || anchor != probe("composer-input")
            || !handle
                .update(cx, |root, _, _| {
                    let desktop = root.0.as_ref().unwrap();
                    desktop.composer.text() == DRAFT
                        && desktop.state.meeting.session()
                            == desktop.state.chat.selected_session.as_deref()
                })
                .map_err(|e| e.to_string())?
        {
            return Err(format!("Private work changed at {id}"));
        }
    }
    Ok(())
}
