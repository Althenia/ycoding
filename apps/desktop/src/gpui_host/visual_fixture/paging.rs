use super::*;
use gpui::{PlatformInput, ScrollDelta, ScrollEvent};

pub(super) fn reveal(
    id: &str,
    viewport: [f32; 4],
    window: &Window,
    cx: &mut App,
) -> Result<bool, String> {
    let [left, top, width, height] = viewport;
    let [x, y, w, h] = probe(id).ok_or_else(|| format!("Missing {id}"))?;
    let size = window.viewport_size();
    if left < 0.
        || top < 0.
        || left + width > f32::from(size.width)
        || top + height > f32::from(size.height)
        || x < left
        || x + w > left + width
        || w <= 0.
        || h <= 0.
        || h > height
    {
        return Err(format!("{id} cannot fit: {x},{y} {w}x{h} in {viewport:?}"));
    }
    if y >= top && y + h <= top + height {
        return Ok(true);
    }
    let middle = top + height / 2.;
    defer_input(
        window,
        cx,
        [PlatformInput::Scroll(ScrollEvent {
            position: gpui::point(px(left + width / 2.), px(middle)),
            delta: ScrollDelta::Pixels(gpui::point(px(0.), px(middle - y - h / 2.))),
            ..Default::default()
        })],
    );
    Ok(false)
}

pub(super) fn pull(scroll: &ScrollHandle, window: &mut Window, cx: &mut App) {
    let position = scroll.bounds().center();
    defer_input(
        window,
        cx,
        [PlatformInput::Scroll(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(gpui::point(px(0.), px(64.))),
            ..Default::default()
        })],
    );
}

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
        rating: None,
    }
}

impl Application for PagingFixture {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        if let Intent::MoreTranscript {
            revision,
            session_id,
            place,
        } = intent
        {
            if revision != 1
                || session_id != SESSION_ID
                || place != ycoding_client::transcript::Place::Before("older".into())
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
        reading: Default::default(),
    });
    let fixture = Rc::new(PagingFixture {
        state: RefCell::new(Arc::new(state)),
        calls: std::cell::Cell::new(0),
    });
    let outcome = Rc::new(RefCell::new(Err(
        "paging window exited before measurement".into()
    )));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        cx.set_quit_mode(QuitMode::Explicit);
        let backend: Rc<dyn Application> = fixture.clone();
        let bounds = Bounds::centered(None, size, cx);
        let layout = output.join("paging-layout.json");
        let init = result.clone();
        let window = match cx.open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                Ok(mut desktop) => {
                    desktop.companion.state.open = false;
                    desktop.atelier_view = crate::atelier::View::Focus;
                    desktop.appearance.animations = false;
                    Root(Some(desktop))
                }
                Err(error) => {
                    *init.borrow_mut() = Err(error);
                    Root(None)
                }
            })
        }) {
            Ok(window) => window,
            Err(error) => {
                *result.borrow_mut() = Err(format!("open paging window: {error}"));
                cx.quit();
                return;
            }
        };
        cx.spawn(async move |cx| {
            let mut before = None;
            let mut pulled = false;
            let mut settled = 0;
            for _ in 0..600 {
                let (tx, rx) = futures_channel::oneshot::channel();
                let requested = window.update(cx, |_, window, _| window.on_next_frame(move |_, _| { let _ = tx.send(()); }));
                let timeout = cx.background_executor().timer(Duration::from_secs(2));
                if requested.is_err() || !matches!(futures_util::future::select(rx, timeout).await, futures_util::future::Either::Left((Ok(()), _))) {
                    *result.borrow_mut() = Err("paging fixture lost its native frame".into());
                    cx.update(|cx| cx.quit());
                    return;
                }
                let step = window.update(cx, |root, window, cx| {
                    let Some(desktop) = &mut root.0 else { return Some(Err("paging desktop did not initialize".to_owned())); };
                    let viewport = desktop.scroll.bounds();
                    let viewport_top = f32::from(viewport.origin.y);
                    let viewport_height = f32::from(viewport.size.height);
                    if !pulled {
                        if recorded("more-transcript").is_some() || recorded("first-transcript").is_some() {
                            return Some(Err("Focus still presents history buttons".to_owned()));
                        }
                        let [_, row, _, _] = recorded("focus-prompt-resident-0")?;
                        if row < viewport_top || row >= viewport_top + viewport_height {
                            return Some(Err("paging baseline is not visible".to_owned()));
                        }
                        before = Some(row);
                        pull(&desktop.scroll, window, cx);
                        pulled = true;
                    } else if fixture.calls.get() == 1 && desktop.state.chat.transcript_pages.as_ref().is_some_and(|history| history.prepend == 1) {
                        settled += 1;
                        if settled >= 4 {
                            let Some([_, after, _, _]) = recorded("focus-prompt-resident-0") else { return Some(Err("resident row is not visible after paging".to_owned())); };
                            if after < viewport_top || after >= viewport_top + viewport_height { return Some(Err(format!("resident row left the viewport after paging: y={after}, bounds={viewport_top}+{viewport_height}, max={:?}, offset={:?}", desktop.scroll.max_offset().y, desktop.scroll.offset().y))); }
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
            *result.borrow_mut() = Err(format!("paging fixture did not complete within 600 frames: pulled={pulled}, reads={}, settled={settled}", fixture.calls.get()));
            cx.update(|cx| cx.quit());
        }).detach();
    });
    outcome.replace(Ok(()))
}
