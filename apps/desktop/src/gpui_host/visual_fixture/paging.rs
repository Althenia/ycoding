use super::*;
use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

struct PagingFixture {
    state: RefCell<Arc<State>>,
    calls: std::cell::Cell<usize>,
}

fn message(id: String) -> ui::Message {
    let text = format!("Synthetic transcript entry {id}");
    ui::Message {
        id,
        created: 1,
        streaming: false,
        author: "You".into(),
        text: text.clone(),
        from_user: true,
        delivery: ui::DeliveryStatus::Sent,
        parts: vec![ui::MessagePart::Text(text)],
    }
}

impl Application for PagingFixture {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        if let Intent::MoreTranscript {
            revision,
            session_id,
            cursor,
        } = intent
        {
            if revision != 1
                || session_id != SESSION_ID
                || cursor != "older"
                || self.calls.get() != 0
            {
                return Err("unexpected paging request");
            }
            self.calls.set(1);
            let mut state = self.state.borrow_mut();
            let state = Arc::make_mut(&mut state);
            let Read::Ready(transcript) = &mut state.chat.transcript else {
                return Err("missing transcript");
            };
            let mut older: Vec<_> = (0..8)
                .map(|index| message(format!("older-{index}")))
                .collect();
            older.append(&mut transcript.value);
            transcript.value = older;
            let history = state
                .chat
                .transcript_pages
                .as_mut()
                .ok_or("missing cursor")?;
            history.page.before = None;
            history.prepend += 1;
        }
        Ok(())
    }

    fn snapshot(&self) -> Arc<State> {
        self.state.borrow().clone()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.state.borrow().connection.clone(), Vec::new())
    }
    fn shutdown(&self) {}
}

fn recorded(id: &str) -> Option<[f32; 4]> {
    GEOMETRY.with(|geometry| geometry.borrow().as_ref()?.get(id).copied())
}

pub fn paging_journey(output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let size = size(px(f32::from(width)), px(f32::from(height)));
    let mut state = Scene::Streaming.state();
    state.companion = None;
    state.chat.transcript = Read::Ready(ui::AtRevision {
        revision: 1,
        value: (0..30)
            .map(|index| message(format!("resident-{index}")))
            .collect(),
    });
    let raw = serde_json::json!({"sourceEpoch":"synthetic", "session":{"id":SESSION_ID}, "watermark":{"type":"log.synced","aggregateID":SESSION_ID}, "messages":[], "before":"older"});
    let page = workspace::transcript_paging::Page::parse(&raw, SESSION_ID)
        .map_err(|error| error.to_string())?;
    state.chat.transcript_pages = Some(ui::TranscriptPages {
        revision: 1,
        generation: state.connection.generation,
        page,
        loading: false,
        error: None,
        prepend: 0,
    });
    let fixture = Rc::new(PagingFixture {
        state: RefCell::new(Arc::new(state)),
        calls: std::cell::Cell::new(0),
    });
    let outcome = Rc::new(RefCell::new(Err(
        "paging window exited before measurement".into()
    )));
    let result = outcome.clone();
    gpui_platform::application().run(move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        cx.set_quit_mode(QuitMode::Explicit);
        let backend: Rc<dyn Application> = fixture.clone();
        let bounds = Bounds::centered(None, size, cx);
        let layout = output.join("paging-layout.json");
        let init = result.clone();
        let window = match cx.open_window(WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() }, move |window, cx| {
            cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                Ok(mut desktop) => {
                    desktop.companion.state.open = false;
                    Root(Some(desktop))
                }
                Err(error) => { *init.borrow_mut() = Err(error); Root(None) }
            })
        }) {
            Ok(window) => window,
            Err(error) => { *result.borrow_mut() = Err(format!("open paging window: {error}")); cx.quit(); return; }
        };
        cx.activate(true);
        cx.spawn(async move |cx| {
            let mut before = None;
            let mut clicked = false;
            let mut settled = 0;
            for _ in 0..600 {
                let (tx, rx) = futures_channel::oneshot::channel();
                if window.update(cx, |_, window, _| window.on_next_frame(move |_, _| { let _ = tx.send(()); })).is_err() || rx.await.is_err() { break; }
                let step = window.update(cx, |root, window, cx| {
                    let Some(desktop) = &mut root.0 else { return Some(Err("paging desktop did not initialize".to_owned())); };
                    if !clicked {
                        let [left, top, width, height] = recorded("more-transcript")?;
                        let [_, row, _, _] = recorded("transcript-message-resident-0")?;
                        let [_, viewport_top, _, viewport_height] = recorded("transcript-scroll")?;
                        if row < viewport_top || row >= viewport_top + viewport_height || top < viewport_top || top + height > viewport_top + viewport_height {
                            return Some(Err("paging baseline and load control are not visible".to_owned()));
                        }
                        before = Some(row);
                        let position = gpui::point(px(left + width / 2.), px(top + height / 2.));
                        window.dispatch_event(PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position, click_count: 1, ..Default::default() }), cx);
                        window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, click_count: 1, ..Default::default() }), cx);
                        clicked = true;
                    } else if fixture.calls.get() == 1 && desktop.state.chat.transcript_pages.as_ref().is_some_and(|history| history.prepend == 1) {
                        settled += 1;
                        if settled >= 4 {
                            let Some([_, after, _, _]) = recorded("transcript-message-resident-0") else { return Some(Err("resident row is not visible after paging".to_owned())); };
                            let [_, viewport_top, _, viewport_height] = recorded("transcript-scroll")?;
                            if after < viewport_top || after >= viewport_top + viewport_height { return Some(Err("resident row left the viewport after paging".to_owned())); }
                            let delta = after - before.expect("baseline row");
                            return Some(if delta.abs() <= 1.0 { Ok(format!("native viewport anchor: {:.2} -> {after:.2} points; delta {delta:.2} points", before.expect("baseline row"))) } else { Err(format!("native viewport moved {delta:.2} points")) });
                        }
                    }
                    None
                });
                if let Ok(Some(measurement)) = step {
                    *result.borrow_mut() = measurement.map(|text| { println!("{text}"); });
                    cx.update(|cx| cx.quit());
                    return;
                }
            }
            *result.borrow_mut() = Err("paging fixture did not complete within 600 frames".into());
            cx.update(|cx| cx.quit());
        }).detach();
    });
    outcome.replace(Ok(()))
}
