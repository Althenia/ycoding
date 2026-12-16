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
