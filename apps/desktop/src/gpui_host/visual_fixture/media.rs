use super::*;
use crate::artifact::{
    FileBody, FilePreview, MediaSource, ResolvedArtifact, ViewerContent, ViewerState,
};
use std::{cell::Cell, path::PathBuf};

struct Clip {
    state: Arc<State>,
    data: Vec<u8>,
    bytes: Cell<usize>,
    high: Cell<u64>,
    runtime: crate::runtime::CompioHandle,
}

impl Application for Clip {
    fn snapshot(&self) -> Arc<State> {
        self.state.clone()
    }
    fn submit(&self, _: Intent) -> Result<(), &'static str> {
        panic!("unexpected intent")
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        unreachable!()
    }
    fn shutdown(&self) {
        self.runtime.shutdown();
    }
    fn media_range(
        &self,
        source: &MediaSource,
        offset: u64,
        length: u32,
        reply: Box<dyn FnOnce(Option<Vec<u8>>) + Send>,
    ) -> Option<crate::runtime::AbortHandle> {
        let request = source.request(offset, length)?;
        if !source.current(&self.state)
            || request.expected_revision.as_deref() != Some("clip-v1")
            || request.length != length
        {
            return None;
        }
        let start = usize::try_from(offset).ok()?;
        let bytes = self.data.get(start..start + length as usize)?.to_vec();
        self.bytes.set(self.bytes.get() + bytes.len());
        self.high.set(self.high.get().max(offset));
        let task = self.runtime.spawn(async move {
            reply(Some(bytes));
        });
        let abort = task.abort_handle();
        task.detach();
        Some(abort)
    }
}

pub fn media_journey(path: PathBuf) -> Result<(), String> {
    let size = fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if !(4_194_304..=64 * 1024 * 1024).contains(&size) {
        return Err("Expected a 4–64 MiB synthetic MP4".into());
    }
    let data = fs::read(path).map_err(|e| e.to_string())?;
    let mut state = State::default();
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 1,
        version: "test".into(),
        pid: 1,
    };
    state.chat.selected_session = Some("ses_clip".into());
    let mut viewer = ViewerState::loading(1, "ses_clip".into(), "clip.mp4".into());
    viewer.resolved = Some(ResolvedArtifact {
        artifact_id: "session:ses_clip:clip.mp4".into(),
        owner_session_id: "ses_clip".into(),
        run_id: None,
        display_name: "clip.mp4".into(),
        resolved_path: "clip.mp4".into(),
        kind: "video".into(),
        mime: "video/mp4".into(),
        size,
        modified_ms: 1,
        revision: "clip-v1".into(),
        status: "ready".into(),
        report_entry: None,
        entry_count: None,
        actions: vec!["preview".into(), "download".into()],
    });
    viewer.content = ViewerContent::File(FilePreview {
        rel_path: "clip.mp4".into(),
        name: "clip.mp4".into(),
        kind: "video".into(),
        mime: "video/mp4".into(),
        size,
        revision: "clip-v1".into(),
        body: FileBody::Metadata {
            note: "Synthetic media".into(),
        },
    });
    let source = viewer.media_source().ok_or("missing media target")?;
    state.chat.artifact = Some(viewer);
    let app = Rc::new(Clip {
        state: Arc::new(state),
        data,
        bytes: Cell::new(0),
        high: Cell::new(0),
        runtime: crate::runtime::CompioHandle::new("clip-fixture").map_err(|e| e.to_string())?,
    });
    let outcome = Rc::new(RefCell::new(
        Err("Playback did not advance and seek".into()),
    ));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        let Some(player) = appkit::media::Player::hidden(source, app.clone()) else {
            cx.quit();
            return;
        };
        cx.spawn(async move |cx| {
            let mut sought = false;
            for _ in 0..150 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                match player.sample(false) {
                    Ok(t) if !sought && t > 0.15 => {
                        println!("played={t:.3}s bytes={} size={size}", app.bytes.get());
                        if app.bytes.get() as u64 >= size {
                            *result.borrow_mut() =
                                Err("downloaded full video before playing".into());
                            break;
                        }
                        if let Err(e) = player.sample(true) {
                            *result.borrow_mut() = Err(e);
                            break;
                        }
                        sought = true;
                    }
                    Ok(t) if sought && t >= 21.0 && app.high.get() > size * 3 / 4 => {
                        println!(
                            "seek={t:.3}s bytes={} highest_offset={}",
                            app.bytes.get(),
                            app.high.get()
                        );
                        *result.borrow_mut() = if (app.bytes.get() as u64) < size {
                            Ok(())
                        } else {
                            Err("seek required a full download".into())
                        };
                        break;
                    }
                    Err(e) => {
                        *result.borrow_mut() = Err(e);
                        break;
                    }
                    _ => {}
                }
            }
            drop(player);
            assert!(appkit::media::Player::released());
            app.shutdown();
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    outcome.replace(Ok(()))
}

const JOB: &str = "vid_33333333333333333333333333333333";
const KEY: &str = "generated-video-msg_art-clip-0";
const QUESTION: &str = "Keep this draft and its selection.";

pub(super) fn generated_video(clip: Option<&[u8]>) -> State {
    use crate::video::{Owner, Prepared, digest};
    use serde_json::json;
    let mut state = evidence::recorded();
    state.chat.captured_origins = Read::Unavailable;
    let session = state.chat.session.as_mut().unwrap();
    session.title = "Motion study".into();
    if let Read::Ready(sessions) = &mut state.sessions {
        sessions.value.items = vec![session.clone()];
    }
    let poster = appkit::media::fixture_poster(&fixture_png()).expect("synthetic JPEG");
    let size = clip.map_or(213341, <[u8]>::len);
    let sha = clip.map_or_else(|| "f".repeat(64), digest);
    let mut receipt = json!({"jobID":JOB,"revision":1,"stage":"queued","operation":"generate","route":"flow",
        "model":"omni_flash_1_2","duration":3,"resolution":"360p","audio":true,"aspectRatio":"16:9","estimatedCredits":2});
    let initial = json!({"type":"tool","id":"clip","name":"video_gen","executed":false,"state":{"status":"completed","input":{},"structured":{"video":receipt}}});
    receipt["revision"] = json!(4);
    receipt["stage"] = json!("completed");
    receipt["confirmedCredits"] = json!(2);
    receipt["original"] = json!({"artifactID":format!("video:{JOB}:original"),"digest":sha,"bytes":size,"mime":"video/mp4","width":640,"height":360,"durationMs":3000,"audio":true});
    receipt["poster"] = json!({"artifactID":format!("video:{JOB}:poster"),"digest":digest(&poster),"bytes":poster.len(),"mime":"image/jpeg"});
    let raw = json!({"session":{"id":SESSION_ID},"sourceEpoch":"video","watermark":{"aggregateID":SESSION_ID,"seq":4},"messages":[
        {"id":"msg_request","type":"user","time":{"created":1000},"text":"Create a short motion study with sound."},
        {"id":"msg_art","type":"assistant","agent":"YCoding","time":{"created":2000,"completed":4000},"content":[initial,
        {"type":"tool","name":"execute","id":"again","executed":false,"state":{"status":"completed","input":{},"structured":{"toolCalls":[
            {"id":"lookup","index":0,"name":"video_gen","tool":"video_gen","status":"completed","structured":{"video":receipt}}
        ]}}}]}
    ]});
    let page = workspace::transcript_paging::Page::parse(&raw, SESSION_ID).unwrap();
    history::install(&mut state, page, 1, 0).unwrap();
    let owner = Owner::for_message(&state, "msg_art", JOB).expect("current synthetic clip");
    let mut prepared = Prepared::new(owner.clone(), owner.record(&state).unwrap().clone());
    prepared.poster = Some(poster.into());
    prepared.source = Some(prepared.selection().media(size as u64, "clip-v1".into()));
    state.chat.videos.jobs.insert(JOB.into(), prepared);
    state
}

struct VideoRoom {
    clip: Clip,
    watches: Cell<usize>,
}

impl Application for VideoRoom {
    fn snapshot(&self) -> Arc<State> {
        self.clip.snapshot()
    }
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        match intent {
            Intent::Video(crate::video::Command::Watch(owner, _)) => {
                assert!(owner.prepared(&self.clip.state).is_some());
                self.watches.set(self.watches.get() + 1);
            }
            Intent::Video(crate::video::Command::Leave(..)) => {}
            Intent::Video(_)
            | Intent::Send(_)
            | Intent::Stop { .. }
            | Intent::PreviewImage { .. }
            | Intent::Artifact(_) => panic!("unexpected video operation"),
            _ => {}
        }
        Ok(())
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.snapshot().connection.clone(), Vec::new())
    }
    fn shutdown(&self) {
        self.clip.shutdown();
    }
    fn media_range(
        &self,
        source: &MediaSource,
        offset: u64,
        length: u32,
        reply: Box<dyn FnOnce(Option<Vec<u8>>) + Send>,
    ) -> Option<crate::runtime::AbortHandle> {
        assert_eq!(source.target.artifact_id, format!("video:{JOB}:original"));
        assert_eq!(source.session_id, SESSION_ID);
        assert!((1..=crate::artifact::READ_CHUNK_BYTES).contains(&length));
        self.clip.media_range(source, offset, length, reply)
    }
}

fn click(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    part: &str,
) -> Result<(), String> {
    let [x, y, w, h] =
        probe(&format!("{KEY}-{part}")).ok_or_else(|| format!("Missing {part} button"))?;
    let [_, top, _, _] = probe("composer-dock").ok_or("Missing composer")?;
    if y < 0. || y + h > top || w < 24. || h < 24. {
        return Err(format!("{part} is clipped"));
    }
    cx.update_window(window.into(), |_, window, cx| {
        click_at(window, cx, x + w / 2., y + h / 2.)
    })
    .map_err(|e| e.to_string())
}

async fn play_inline(
    window: gpui::WindowHandle<Root>,
    app: &VideoRoom,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    draw_scene(window.into(), cx)?;
    let card = probe(KEY).ok_or("Missing generated video")?;
    let dock = probe("composer-dock").ok_or("Missing video composer")?;
    let editor = probe("composer-input").ok_or("Missing video editor")?;
    if editor[3] != 44. {
        return Err(format!("Expected a 44pt editor, got {editor:?}"));
    }
    let original_scroll = window
        .update(cx, |root, _, _| root.0.as_ref().unwrap().scroll.offset())
        .map_err(|e| e.to_string())?;
    if app.clip.bytes.get() != 0 {
        return Err("Video bytes loaded before Play".into());
    }
    click(window, cx, "play")?;
    let mut phase = 0;
    let mut seek_started = None;
    for _ in 0..150 {
        cx.background_executor()
            .timer(Duration::from_millis(60))
            .await;
        draw_scene(window.into(), cx)?;
        let bounds = probe(KEY);
        let current_dock = probe("composer-dock");
        let activations = activation_requests();
        let current_editor = probe("composer-input");
        if bounds != Some(card)
            || current_dock != Some(dock)
            || current_editor != Some(editor)
            || activations != 0
        {
            return Err(format!(
                "Video phase {phase}: card {card:?} → {bounds:?}; composer {dock:?} → {current_dock:?}; editor {editor:?} → {current_editor:?}; activations {activations}"
            ));
        }
        let next = window.update(cx, |root,window,cx| -> Result<u8,String> {
            let desktop = root.0.as_mut().ok_or("Video window unavailable")?;
            if window.is_window_active() || desktop.scroll.offset() != original_scroll {return Err("Playback moved focus or scroll".into());}
            match phase {
                0 | 1 => {
                    let Some(player) = desktop.media_player.as_ref() else {return Ok(phase);};
                    if player.native.is_none() || probe(&format!("{KEY}-player")).is_none() {return Err("Video did not mount inside the card".into());}
                    let seconds = player.sample(false)?;
                    if phase == 0 && seconds > 0.1 {
                        if seconds >= 1.2 || app.clip.bytes.get() == 0 {return Err("Playback did not start with a fresh range".into());}
                        player.check_audio()?;
                        player.sample(true)?;
                        seek_started = Some(std::time::Instant::now());
                        println!("inline playback={seconds:.3}s; native audio track and volume controls checked, muted");
                        return Ok(1);
                    }
                    if phase == 1 && seconds >= 1.9 {
                        if seek_started.is_none_or(|start| start.elapsed() >= Duration::from_millis(700)) {return Err("Playback elapsed without evidence of a seek".into());}
                        println!("seek={seconds:.3}s via revision-bound MP4 ranges");
                        return Ok(2);
                    }
                }
                2 if desktop.media_player.is_none() && desktop.transcript_ui.video.is_none() => {
                    if !appkit::media::Player::released() {return Err("Video loader retained after closing".into());}
                    desktop.composer.set_text(QUESTION);
                    desktop.composer.set_selection(5,4);
                    desktop.read_composer();
                    return Ok(3);
                }
                3 if desktop.draft.text().ends_with("with video_gen") => {
                    let expected = format!("{QUESTION}\nEdit video job {JOB} with video_gen");
                    if desktop.composer.text() != expected || desktop.composer.selection() != (5,4) || !desktop.composer.focus_handle(cx).is_focused(window)
                        || app.watches.get() != 1 {return Err("Edit lost the existing draft, selection, focus, or reused job".into());}
                    return Ok(4);
                }
                _ => {}
            }
            Ok(phase)
        }).map_err(|error| error.to_string())??;
        if next != phase {
            phase = next;
            match phase {
                2 => click(window, cx, "stop")?,
                3 => click(window, cx, "edit")?,
                4 => {
                    println!(
                        "Closed inline player and released ranges; Edit preserved draft, selection and scroll without sending. Card {card:?}, composer {dock:?}, editor {editor:?}: 0pt movement, 0 activations."
                    );
                    return Ok(());
                }
                _ => {}
            }
        }
    }
    Err(format!("Video journey timed out in phase {phase}"))
}

pub fn video_journey(path: PathBuf) -> Result<(), String> {
    let size = fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if !(1..=4_194_304).contains(&size) {
        return Err("Expected a synthetic 640×360 3-second MP4 with audio, at most 4 MiB".into());
    }
    let data = fs::read(path).map_err(|e| e.to_string())?;
    let runtime = crate::runtime::CompioHandle::new("video-fixture").map_err(|e| e.to_string())?;
    let outcome = Rc::new(RefCell::new(Err("Inline playback did not finish".into())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        let app = Rc::new(VideoRoom {
            clip: Clip {
                state: Arc::new(generated_video(Some(&data))),
                data,
                bytes: Cell::new(0),
                high: Cell::new(0),
                runtime,
            },
            watches: Cell::new(0),
        });
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        cx.set_reduce_motion(true);
        let viewport = gpui::size(px(1200.), px(1000.));
        let bounds = Bounds::centered(None, viewport, cx);
        let backend = app.clone();
        let layout = std::env::temp_dir()
            .join(format!("ycoding-video-{}", std::process::id()))
            .join("layout.json");
        let window = cx.open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| {
                window.resize(viewport);
                Root(
                    Desktop::new(backend, layout, window, cx)
                        .ok()
                        .map(|mut desktop| {
                            desktop.atelier_view = crate::atelier::View::Focus;
                            desktop.companion.state.open = false;
                            desktop.appearance.animations = false;
                            desktop.appearance.theme = "dark";
                            desktop.apply_theme(cx);
                            desktop
                        }),
                )
            })
        });
        match window {
            Ok(window) => cx
                .spawn(async move |cx| {
                    let checked = play_inline(window, &app, cx).await;
                    *result.borrow_mut() = checked;
                    app.shutdown();
                    cx.update(|cx| cx.quit());
                })
                .detach(),
            Err(error) => {
                *result.borrow_mut() = Err(error.to_string());
                cx.quit();
            }
        }
    });
    outcome.replace(Ok(()))
}
