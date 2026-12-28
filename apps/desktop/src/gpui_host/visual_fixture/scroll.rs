use super::*;
use gpui::{AsyncApp, PlatformInput, ScrollDelta, ScrollEvent, WindowHandle, point};
use std::{cell::Cell, io::Write, time::Instant};

const WARMUP_MS: u64 = 2_000;
const MEASURE_MS: u64 = 15_000;
const TICK_MS: u64 = 50;
const SPEED: f32 = 5_000.;
const TURNS: u64 = 32;

thread_local! {
    static RENDER: Cell<Option<Instant>> = const { Cell::new(None) };
}

pub(super) fn render_started() {
    if RENDER.get().is_some() {
        RENDER.set(Some(Instant::now()));
    }
}

struct Stream(RefCell<Arc<State>>);

impl Application for Stream {
    fn submit(&self, _: Intent) -> Result<(), &'static str> {
        Ok(())
    }

    fn snapshot(&self) -> Arc<State> {
        self.0.borrow().clone()
    }

    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.0.borrow().connection.clone(), Vec::new())
    }

    fn shutdown(&self) {}
}

impl Stream {
    fn new() -> Self {
        let mut state = Scene::AtelierProcessing.state();
        state.chat.image_previews.clear();
        state.chat.captured_origins = Read::Unavailable;
        state.companion = None;
        let mut messages = Vec::new();
        for turn in 1..=TURNS {
            for from_user in [true, false] {
                let text = if from_user {
                    format!("Review the results for synthetic batch {turn}.")
                } else {
                    format!(
                        "## Batch {turn}: reading order\n\nThe first **visible row** stays in place when older entries arrive. Sort the rows by timestamp and use the stable `id` to break ties.\n\n- Check the first and last entries.\n- Compare the *next page* with the original list.\n\n```rust\nlet batch = {turn};\nrows.sort_by_key(|row| (row.time, row.id));\n```\n\nThe remaining entries are ready for comparison."
                    )
                };
                let created = turn * 2 + u64::from(!from_user);
                messages.push(ui::Message {
                    id: format!("scroll-{created}"),
                    created,
                    streaming: !from_user && turn == TURNS,
                    author: if from_user { "You" } else { "build" }.into(),
                    from_user,
                    delivery: ui::DeliveryStatus::Sent,
                    parts: vec![ui::MessagePart::Text(text.clone())],
                    text,
                    rating: None,
                });
            }
        }
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 1,
            value: messages,
        });
        Self(RefCell::new(Arc::new(state)))
    }

    fn dispatch(
        &self,
        root: &gpui::Entity<Root>,
        window: &mut Window,
        cx: &mut App,
        origin: Instant,
        previous_us: Option<u64>,
        direction: f32,
    ) -> Result<Option<Dispatch>, &'static str> {
        let request_us = micros(origin.elapsed());
        if request_us >= (WARMUP_MS + MEASURE_MS) * 1000 {
            return Ok(None);
        }
        let desktop = root.read(cx).0.as_ref().ok_or("missing scroll desktop")?;
        if !window.is_visible() || !window.is_window_active() {
            return Err("scroll window lost visibility or activation");
        }
        if !desktop.atelier_workspace() || desktop.atelier_view != crate::atelier::View::Focus {
            return Err("scroll fixture left Focus");
        }
        if desktop.scroll.max_offset().y <= px(0.) {
            return Err("Focus transcript has no scroll range");
        }
        let delta_us = request_us - previous_us.unwrap_or_default();
        let delta_y_pt = direction * SPEED * delta_us as f32 / 1_000_000.;
        let before_y_pt = f32::from(desktop.scroll.offset().y);
        let event = PlatformInput::Scroll(ScrollEvent {
            position: desktop.scroll.bounds().center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(delta_y_pt))),
            ..Default::default()
        });
        let start = Instant::now();
        window.dispatch_event(event, cx);
        let dispatch_work_us = micros(start.elapsed());
        let previous_tick = previous_us.unwrap_or_default() / (TICK_MS * 1000);
        let tail_tick = request_us / (TICK_MS * 1000);
        let update_work_us = if tail_tick > previous_tick {
            let start = Instant::now();
            self.advance(previous_tick, tail_tick)?;
            root.update(cx, |root, cx| {
                let desktop = root.0.as_mut().ok_or("missing scroll desktop")?;
                if !desktop.refresh(window, cx) {
                    return Err("stream snapshot not applied");
                }
                desktop.update_inputs();
                cx.notify();
                Ok(())
            })?;
            Some(micros(start.elapsed()))
        } else {
            None
        };
        Ok(Some(Dispatch {
            request_us,
            tail_tick,
            update_work_us,
            delta_y_pt,
            before_y_pt,
            dispatch_us: micros(start - origin),
            dispatch_work_us,
            active: window.is_window_active(),
            visible: window.is_visible(),
        }))
    }

    fn advance(&self, previous: u64, tick: u64) -> Result<(), &'static str> {
        let mut snapshot = self.0.borrow_mut();
        let Read::Ready(messages) = &mut Arc::make_mut(&mut snapshot).chat.transcript else {
            return Err("missing synthetic transcript");
        };
        let tail = messages.value.last_mut().ok_or("missing stream tail")?;
        for index in previous + 1..=tick {
            tail.text.push_str(&format!(" Row `{index}` matched."));
        }
        tail.parts = vec![ui::MessagePart::Text(tail.text.clone())];
        Ok(())
    }
}

#[derive(serde::Serialize)]
struct Dispatch {
    request_us: u64,
    tail_tick: u64,
    update_work_us: Option<u64>,
    delta_y_pt: f32,
    before_y_pt: f32,
    dispatch_us: u64,
    dispatch_work_us: u64,
    active: bool,
    visible: bool,
}

#[derive(serde::Serialize)]
struct Frame {
    #[serde(flatten)]
    input: Dispatch,
    warmup: bool,
    frame_us: u64,
    gap_us: Option<u64>,
    render_start_us: u64,
    observed_us: u64,
    render_to_observe_us: u64,
    observed_y_pt: f32,
    max_y_pt: f32,
    distinct: bool,
    dispatch_to_change_us: Option<u64>,
    distinct_gap_us: Option<u64>,
    boundary: Option<&'static str>,
    boundary_pause_us: u64,
}

fn micros(duration: Duration) -> u64 {
    duration.as_micros() as u64
}

async fn measure(
    handle: WindowHandle<Root>,
    scroll: &ScrollHandle,
    stream: &Stream,
    frames: &mut Vec<Frame>,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let mut last_change = None;
    let mut direction = -1.;
    let origin = Instant::now();
    RENDER.set(Some(origin));
    loop {
        let (tx, rx) = futures_channel::oneshot::channel();
        let previous_us = frames.last().map(|frame| frame.input.request_us);
        let input = cx
            .update_window(handle.into(), |view, window, cx| {
                let root = view
                    .downcast::<Root>()
                    .map_err(|_| "missing scroll desktop")?;
                let input = stream.dispatch(&root, window, cx, origin, previous_us, direction)?;
                if input.is_some() {
                    window.refresh();
                    window.on_next_frame(move |_, _| {
                        let _ = tx.send(micros(origin.elapsed()));
                    });
                }
                Ok::<_, &'static str>(input)
            })
            .map_err(|error| format!("dispatch: {error}"))??;
        let Some(input) = input else {
            break;
        };
        let frame_us = rx.await.map_err(|_| "window closed awaiting frame")?;
        let observed_y_pt = f32::from(scroll.offset().y);
        let observed_us = micros(origin.elapsed());
        let render_start_us = RENDER
            .get()
            .map(|time| micros(time - origin))
            .filter(|start| *start >= input.dispatch_us)
            .ok_or("no root render after scroll dispatch")?;
        let max_y_pt = f32::from(scroll.max_offset().y);
        let boundary = if observed_y_pt <= -max_y_pt {
            direction = 1.;
            Some("bottom")
        } else if observed_y_pt >= 0. {
            direction = -1.;
            Some("top")
        } else {
            None
        };
        let warmup = input.request_us < WARMUP_MS * 1000;
        let previous = frames.last().filter(|frame| frame.warmup == warmup);
        if previous.is_none() {
            last_change = None;
        }
        let distinct =
            observed_y_pt != previous.map_or(input.before_y_pt, |frame| frame.observed_y_pt);
        let distinct_gap_us = if distinct {
            last_change
                .replace(observed_us)
                .map(|last| observed_us - last)
        } else {
            None
        };
        let boundary_pause_us = previous
            .filter(|frame| !distinct && boundary.is_some() && boundary == frame.boundary)
            .map_or(0, |frame| observed_us - frame.observed_us);
        let moved = (observed_y_pt - input.before_y_pt) * input.delta_y_pt > 0.;
        let gap_us = previous.map(|frame| frame_us - frame.frame_us);
        frames.push(Frame {
            frame_us,
            gap_us,
            warmup,
            render_start_us,
            observed_us,
            render_to_observe_us: observed_us - render_start_us,
            observed_y_pt,
            max_y_pt,
            distinct,
            dispatch_to_change_us: (distinct && moved).then_some(observed_us - input.dispatch_us),
            distinct_gap_us,
            boundary,
            boundary_pause_us,
            input,
        });
    }
    Ok(())
}

async fn wait_for_foreground(handle: WindowHandle<Root>, cx: &mut AsyncApp) -> Result<(), String> {
    let (tx, rx) = async_channel::bounded(1);
    let _observers = handle
        .update(cx, |_, window, cx| {
            let ready = move |window: &Window| {
                if window.is_window_active() && window.is_visible() {
                    let _ = tx.try_send(());
                }
            };
            ready(window);
            let activated = ready.clone();
            let activation =
                cx.observe_window_activation(window, move |_, window, _| activated(window));
            let visibility =
                cx.observe_window_visibility(window, move |_, _, window, _| ready(window));
            (activation, visibility)
        })
        .map_err(|error| error.to_string())?;
    let timeout = cx.background_executor().timer(Duration::from_secs(5));
    match futures_util::future::select(Box::pin(rx.recv()), timeout).await {
        futures_util::future::Either::Left((Ok(()), _)) => Ok(()),
        _ => Err("Scroll measurement requires an active, visible AppKit window".into()),
    }
}

pub fn scroll_journey(output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    let foreground = Foreground::require("--scroll-journey")?;
    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let size = size(px(f32::from(width)), px(f32::from(height)));
    fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let preferences = output.join("scroll-preferences");
    fs::create_dir(&preferences)
        .map_err(|error| format!("use a fresh scroll output directory: {error}"))?;
    let finished = Rc::new(Cell::new(false));
    let done = finished.clone();
    foreground.run(move |cx| {
        cx.set_quit_mode(QuitMode::Explicit);
        let completed = done.clone();
        cx.on_app_quit(move |_| {
            if !completed.get() {
                fail("quit before the scroll measurement was written");
            }
            std::future::ready(())
        })
        .detach();
        let stream = Rc::new(Stream::new());
        let backend = stream.clone();
        let bounds = Bounds::centered(None, size, cx);
        let handle = cx
            .open_window(foreground.window(bounds), move |window, cx| {
                cx.new(|cx| {
                    window.resize(size);
                    let mut desktop =
                        Desktop::new(backend, preferences.join("layout.json"), window, cx)
                            .unwrap_or_else(|error| fail(error));
                    desktop.atelier_view = crate::atelier::View::Focus;
                    desktop.companion.state.open = false;
                    desktop.appearance.theme = "dark";
                    desktop.apply_theme(cx);
                    Root(Some(desktop))
                })
            })
            .unwrap_or_else(|error| fail(error));
        cx.spawn(async move |cx| {
            let ready = wait_for_foreground(handle, cx).await;
            let (viewport, scale, scroll) = handle
                .update(cx, |root, window, _| {
                    let viewport = window.viewport_size();
                    let size = [f32::from(viewport.width), f32::from(viewport.height)];
                    let desktop = root.0.as_ref().unwrap_or_else(|| fail("missing desktop"));
                    (size, window.scale_factor(), desktop.scroll.clone())
                })
                .unwrap_or_else(|error| fail(error));
            let mut frames = Vec::with_capacity(2400);
            let result = if let Err(error) = ready {
                Err(error)
            } else {
                let timeout = cx
                    .background_executor()
                    .timer(Duration::from_millis(WARMUP_MS + MEASURE_MS + 5000));
                let run = Box::pin(measure(handle, &scroll, &stream, &mut frames, cx));
                match futures_util::future::select(run, timeout).await {
                    futures_util::future::Either::Left((result, _)) => result,
                    futures_util::future::Either::Right(_) => {
                        Err("timeout awaiting native frame".to_owned())
                    }
                }
            };
            RENDER.set(None);
            let failure = result
                .err()
                .map(|error| diagnostics(cx, &frames, &scroll, &error));
            write_report(output, viewport, scale, frames, failure)
                .unwrap_or_else(|error| fail(error));
            done.set(true);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    if !finished.get() {
        return Err("scroll window exited before measurement".into());
    }
    Ok(())
}

fn diagnostics(cx: &AsyncApp, frames: &[Frame], scroll: &ScrollHandle, error: &str) -> String {
    let state = cx.update(|cx| cx.debug_state());
    let window = &state["windows"][0];
    let platform = &window["platform"];
    let diagnostics = serde_json::json!({
        "frames": frames.len(), "last_frame_us": frames.last().map(|frame| frame.frame_us),
        "offset_y_pt": f32::from(scroll.offset().y), "max_y_pt": f32::from(scroll.max_offset().y),
        "active": window["active"], "visibility": window["visibility"],
        "app_active": state["platform"]["app_is_active"], "app_hidden": state["platform"]["app_is_hidden"],
        "app_visible": state["platform"]["app_occlusion_state_visible"], "ordered": platform["is_visible"],
        "window_frame": platform["frame"], "miniaturized": platform["is_miniaturized"],
        "has_screen": !platform["screen_display_id"].is_null(),
        "frame": window["frame"], "frame_source": platform["frame_source"]["kind"],
        "link_active": platform["frame_source"]["active"], "paused": platform["frame_source"]["paused"],
        "woken": platform["frame_source"]["woken"], "attached": platform["frame_source"]["attached"],
        "on_active_space": platform["is_on_active_space"], "occlusion_visible": platform["occlusion_state_visible"],
        "callback_installed": platform["request_frame_callback_installed"],
    });
    format!("{error}: {diagnostics}")
}

fn fail(error: impl std::fmt::Display) -> ! {
    eprintln!("scroll journey: {error}");
    std::process::exit(1)
}

fn write_report(
    output: PathBuf,
    viewport: [f32; 2],
    scale: f32,
    frames: Vec<Frame>,
    failure: Option<String>,
) -> Result<(), String> {
    let measured = frames.iter().filter(|frame| !frame.warmup);
    let moved = measured
        .clone()
        .filter(|frame| frame.dispatch_to_change_us.is_some());
    let down = moved
        .clone()
        .filter(|frame| frame.input.delta_y_pt < 0.)
        .count();
    let up = moved.filter(|frame| frame.input.delta_y_pt > 0.).count();
    let updates = measured
        .clone()
        .filter(|frame| frame.input.update_work_us.is_some())
        .count();
    let failure = failure.or_else(|| {
        (down == 0 || up == 0 || updates == 0)
            .then(|| format!("incomplete motion: down={down}, up={up}, updates={updates}"))
    });
    let report = serde_json::json!({
        "valid": failure.is_none(), "failure": failure, "viewport_pt": viewport, "scale_factor": scale, "turns": TURNS,
        "warmup_ms": WARMUP_MS, "measure_ms": MEASURE_MS, "tail_period_ms": TICK_MS,
        "speed_pt_s": SPEED, "measured_frames": measured.clone().count(),
        "down_frames": down, "up_frames": up, "update_frames": updates,
        "boundary_pause_us": measured.map(|frame| frame.boundary_pause_us).sum::<u64>(),
        "timing": "Monotonic microseconds from warmup start. request_us precedes foreground dispatch; frame_us marks the native on_next_frame callback before draw. Offset read on foreground task resumption after root render. Dispatch-to-change and render-to-observe include scheduling; not presentation latency, GPU time or CPU time.",
        "frames": frames,
    });
    let data = serde_json::to_vec(&report).map_err(|error| error.to_string())?;
    fs::File::create_new(output.join("scroll-journey.json"))
        .and_then(|mut file| file.write_all(&data))
        .map_err(|error| format!("write scroll measurement: {error}"))?;
    failure.map_or(Ok(()), Err)
}
