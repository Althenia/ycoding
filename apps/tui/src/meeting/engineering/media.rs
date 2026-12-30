use super::{
    App, Instant, Key, Location, Modal, Op, Reader, SelectAction, State, Value, field, keys,
};
use crate::{
    attention::Player,
    graphics::{self, decode, store::Image},
    meeting::Answer,
    switcher, voice,
};
use futures_channel::oneshot;
use std::time::Duration;
use ycoding_client::meeting::{Moment, Preview};

pub(super) struct Media {
    place: Location,
    epoch: String,
    agent: Value,
    ceiling: Value,
    meeting: String,
    segment: String,
    revision: u64,
    pub(super) content: Content,
}

pub(super) enum Content {
    Loading {
        _cancel: oneshot::Sender<()>,
        receiver: Option<oneshot::Receiver<()>>,
    },
    Frame(Image, (u32, u32)),
    Clip(Clip),
}

impl Drop for Media {
    fn drop(&mut self) {
        if matches!(self.content, Content::Frame(..)) {
            graphics::retire();
        }
    }
}

pub(super) struct Clip {
    wav: Vec<u8>,
    pub(super) duration: Duration,
    pub(super) wave: String,
    player: Option<(Player, Instant)>,
}

impl Clip {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let number = |at| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        if number(4)? as usize != bytes.len().checked_sub(8)? {
            return None;
        }
        let mut at = 12;
        let mut format = None;
        let mut samples = None;
        while at < bytes.len() {
            let len = number(at + 4)? as usize;
            let start = at + 8;
            let end = start.checked_add(len)?;
            let chunk = bytes.get(start..end)?;
            match bytes.get(at..at + 4)? {
                b"fmt " if format.is_none() && len >= 16 => format = Some(&chunk[..16]),
                b"data" if samples.is_none() => samples = Some(chunk),
                b"fmt " | b"data" => return None,
                _ => {}
            }
            at = end.checked_add(len % 2)?;
        }
        let format = format?;
        let samples = samples?;
        let channels = u16::from_le_bytes(format[2..4].try_into().ok()?);
        let rate = u32::from_le_bytes(format[4..8].try_into().ok()?);
        if at != bytes.len()
            || format[..2] != 1u16.to_le_bytes()
            || format[14..] != 16u16.to_le_bytes()
            || !(1..=2).contains(&channels)
            || !(8000..=192000).contains(&rate)
            || format[12..14] != (channels * 2).to_le_bytes()
            || format[8..12] != (rate * u32::from(channels) * 2).to_le_bytes()
            || samples.is_empty()
            || !samples.len().is_multiple_of(2 * usize::from(channels))
        {
            return None;
        }
        let frames = samples.len() / (2 * usize::from(channels));
        let duration = Duration::from_secs_f64(frames as f64 / f64::from(rate));
        if duration > Duration::from_secs(300) {
            return None;
        }
        let mut levels = [0f32; 12];
        for (i, sample) in samples.as_chunks::<2>().0.iter().enumerate() {
            let index = i * levels.len() / (samples.len() / 2);
            levels[index] =
                levels[index].max(f32::from(i16::from_le_bytes(*sample).unsigned_abs()) / 32768.);
        }
        let mut wav = Vec::with_capacity(44 + samples.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt \x10\0\0\0");
        wav.extend_from_slice(format);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(samples.len() as u32).to_le_bytes());
        wav.extend_from_slice(samples);
        Some(Self {
            wav,
            duration,
            wave: voice::wave(&levels),
            player: None,
        })
    }

    fn deadline(&self) -> Option<Instant> {
        self.player
            .as_ref()
            .map(|(_, start)| *start + self.duration)
    }

    pub(super) fn playing(&self) -> bool {
        self.deadline().is_some_and(|end| Instant::now() < end)
    }

    fn toggle(&mut self, voice_active: bool) -> Option<String> {
        let playing = self.playing();
        self.player = None;
        if playing {
            return None;
        }
        if voice_active {
            return Some("Stop Voice before playing this private clip.".into());
        }
        self.player = Player::meeting_clip(&self.wav).map(|p| (p, Instant::now()));
        self.player
            .is_none()
            .then(|| "Playback unavailable on this computer.".into())
    }
}

impl Reader {
    pub(in crate::meeting) fn previewing(&self) -> bool {
        self.preview.is_some()
    }

    pub(in crate::meeting) fn take_transfer(&mut self) -> Option<(String, oneshot::Receiver<()>)> {
        let media = self.preview.as_mut()?;
        let Content::Loading { receiver, .. } = &mut media.content else {
            return None;
        };
        Some((media.epoch.clone(), receiver.take()?))
    }

    pub(super) fn media_moment(&self, app: &App) -> Option<&Moment> {
        let session = self.owner.as_deref()?;
        let info = &app.transcript.info;
        let card = self.page.cards.first()?;
        let moment = self.page.moments.get(self.location.index)?;
        (matches!(app.modal, Modal::Meeting)
            && app.can_review()
            && !app.terminal_hidden()
            && !app.transcript.running
            && !switcher::live_running(app, session)
            && !app
                .live_decisions()
                .any(|request| request.identity.owner_session() == Some(session))
            && !app.has_unsent_submissions()
            && !app.meeting.polling()
            && !app.backend_epoch().is_empty()
            && self.owner == app.id
            && info["id"] == session
            && info["scope"] == "bound"
            && info["agent"] != "meeting-intelligence"
            && info["location"]["directory"] == app.location.directory
            && field(&info["location"], "workspaceID") == app.location.workspace_id.as_deref()
            && !switcher::suppressed(app, session)
            && !info["time"]["archived"].is_number()
            && info["parentID"].is_null()
            && info["revert"].is_null()
            && !switcher::is_removed(info)
            && !self.stale
            && !self.analyzing()
            && self.location.timeline
            && card.source == "YMinutes"
            && card.meeting.status == "stopped"
            && card.issue.is_none()
            && self.location.meeting.as_ref() == Some(&card.meeting.meeting_id)
            && self.location.selected.as_ref() == Some(&moment.segment.id)
            && moment.finalised
            && moment.revision != 0
            && moment
                .evidence_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty()))
        .then_some(moment)
    }

    pub(super) fn current_preview(&self, app: &App) -> Option<&Content> {
        let media = self.preview.as_ref()?;
        let moment = self.media_moment(app)?;
        (media.place == app.location
            && media.epoch == app.backend_epoch()
            && media.agent == app.transcript.info["agent"]
            && media.ceiling == app.transcript.info["permissionCeiling"]
            && self.location.meeting.as_ref() == Some(&media.meeting)
            && media.segment == moment.segment.id
            && media.revision == moment.revision)
            .then_some(&media.content)
    }
}

pub(super) fn open(app: &mut App, action: &str) {
    let reader = app.meeting.reader.as_ref().unwrap();
    let Some(moment) = reader.media_moment(app) else {
        return;
    };
    let id = reader.location.meeting.as_deref().unwrap();
    let Ok(request) = moment.artifact(id, app.id.as_deref(), action) else {
        return;
    };
    let (cancel, receiver) = oneshot::channel();
    let media = Media {
        place: app.location.clone(),
        epoch: app.backend_epoch().to_owned(),
        agent: app.transcript.info["agent"].clone(),
        ceiling: app.transcript.info["permissionCeiling"].clone(),
        meeting: id.into(),
        segment: moment.segment.id.clone(),
        revision: moment.revision,
        content: Content::Loading {
            _cancel: cancel,
            receiver: Some(receiver),
        },
    };
    let state = &mut app.meeting;
    state.request(&app.location, Op::Revise, request);
    if state.queued.is_some() {
        let reader = state.reader.as_mut().unwrap();
        reader.notice = None;
        reader.preview = Some(media);
    }
}

fn close(state: &mut State) {
    let reader = state.reader.as_mut().unwrap();
    reader.preview = None;
    reader.notice = None;
    state.serial = state.serial.wrapping_add(1);
    state.pending = None;
    state.queued = None;
}

pub(in crate::meeting) fn expire_preview(app: &mut App) -> bool {
    if let Some(reader) = app.meeting.reader.as_ref()
        && reader.previewing()
        && reader.current_preview(app).is_none()
    {
        close(&mut app.meeting);
        return true;
    }
    false
}

fn content(media: &Media, preview: Preview) -> Result<Content, String> {
    if preview.segment_id != media.segment || preview.revision != media.revision {
        return Err("The moment changed. Refresh this review.".into());
    }
    if preview.mime == "image/png" {
        let (_, width, height) = decode::probe(&preview.bytes, &decode::Limits::DEFAULT)
            .map_err(|error| error.to_string())?;
        return Ok(Content::Frame(Image::new(preview.bytes), (width, height)));
    }
    Clip::parse(&preview.bytes)
        .map(Content::Clip)
        .ok_or_else(|| "Unsupported or incomplete preview. Choose a PCM16 WAV clip.".into())
}

pub(in crate::meeting) fn complete_preview(state: &mut State, result: Result<Answer, String>) {
    let reader = state.reader.as_mut().unwrap();
    let Some(media) = reader.preview.as_mut() else {
        return;
    };
    let result = result.and_then(|answer| match answer {
        Answer::Preview(preview) => content(media, preview),
        Answer::Text(_) => {
            Err("No verified preview available. Update the runtime or YMinutes.".into())
        }
    });
    match result {
        Ok(content) => media.content = content,
        Err(error) => {
            reader.preview = None;
            reader.notice = Some(if error.contains("yminutes://") {
                "Preview unavailable. Refresh the observation or update YMinutes.".into()
            } else {
                error
            });
        }
    }
}

pub(super) fn input(app: &mut App, key: &Key, size: (usize, usize)) -> bool {
    if expire_preview(app) {
        return true;
    }
    let Some(reader) = app.meeting.reader.as_mut().filter(|r| r.previewing()) else {
        return false;
    };
    if matches!(key, Key::Escape | Key::Ctrl('c') | Key::Focus(false)) {
        close(&mut app.meeting);
        return true;
    }
    if !crate::meeting::presentation::usable(size) {
        return true;
    }
    if matches!(
        app.keymap.select_in_scope(false, key),
        Some(SelectAction::Next | SelectAction::Previous | SelectAction::Home | SelectAction::End)
    ) || matches!(
        key,
        Key::Tab | Key::BackTab | Key::Char(keys::NEXT | keys::REFRESH)
    ) {
        close(&mut app.meeting);
        return false;
    }
    if *key == Key::Char(keys::PLAY_CLIP)
        && let Some(Media {
            content: Content::Clip(clip),
            ..
        }) = reader.preview.as_mut()
    {
        reader.notice = clip.toggle(app.voice.output_busy());
    }
    true
}

impl App {
    pub(crate) fn meeting_clip_end(&self) -> Option<Instant> {
        let Content::Clip(clip) = self.meeting.reader.as_ref()?.current_preview(self)? else {
            return None;
        };
        clip.deadline()
    }

    #[cfg(test)]
    fn meeting_reader_fixture(&mut self) {
        use crate::meeting::{Entry, Outcome, apply, due, open_review};
        use serde_json::json;

        self.epoch = "epoch_fixture".into();
        self.transcript.info["scope"] = json!("bound");
        self.transcript.info["location"] = json!({"directory":self.location.directory});
        open_review(self, Entry::Recap("recording".into()));
        let read = due(self, Instant::now()).unwrap();
        assert_eq!(read.call.operation, "meeting.review");
        apply(
            self,
            Outcome {
                serial: read.serial,
                result: Ok(Answer::Text(json!({
                    "cards":[{"meeting":{"meeting_id":"recording","title":"Contract","status":"stopped",
                        "created_at":"2026-01-01","updated_at":"2026-01-02"},
                        "source":"YMinutes","coverage":"Partial","unresolved":0,"revision":"card-r2"}],
                    "moments":[{"segment":{"id":"speech","text":"Keep the field optional",
                        "source":"remote","start_ms":100,"end_ms":600},"track":"remote",
                        "finalised":true,"revision":4,"evidence_id":"original"}]
                }))),
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn meeting_clip_fixture(start: Option<Instant>) -> Self {
        use crate::meeting::{Outcome, apply, due};

        let mut app = crate::browse::sample();
        app.meeting_reader_fixture();
        app.press(Key::Char('l'), (80, 24));
        let job = due(&mut app, Instant::now()).unwrap();
        assert_eq!(job.call.request["action"], "clip");
        let bytes = ycoding_client::voice_device::wav(&[1; 8000], 16000);
        apply(
            &mut app,
            Outcome {
                serial: job.serial,
                result: Ok(Answer::Preview(Preview {
                    segment_id: "speech".into(),
                    revision: 4,
                    mime: "audio/wav".into(),
                    bytes: bytes.into(),
                })),
            },
        );
        let reader = app.meeting.reader.as_mut().unwrap();
        let Content::Clip(clip) = &mut reader.preview.as_mut().unwrap().content else {
            panic!("expected the selected clip")
        };
        clip.player = start.map(|at| (Player::default(), at));
        app
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn engineering_preview_only_offers_final_observations_from_stopped_recordings() {
        let size = (80, 24);
        let mut offered = Vec::new();
        for (status, finalised) in [
            ("recording", true),
            ("failed", true),
            ("stopped", false),
            ("stopped", true),
        ] {
            let mut app = crate::browse::sample();
            app.meeting_reader_fixture();
            let reader = app.meeting.reader.as_mut().unwrap();
            reader.page.cards[0].meeting.status = status.into();
            reader.page.moments[0].finalised = finalised;
            let text = crate::testing::grid(&crate::view::frame(&app, size))
                .rows()
                .join("\n");
            assert!(text.contains("Keep the field optional"), "{text}");
            app.press(Key::Char('l'), size);
            let read = crate::meeting::due(&mut app, Instant::now());
            offered.push((text.contains("l clip"), read.is_some()));
        }
        assert_eq!(
            offered,
            [(false, false), (false, false), (false, false), (true, true)]
        );
    }

    #[test]
    fn engineering_preview_uses_live_execution_and_consumes_the_first_stale_key() {
        let size = (80, 24);
        let mut app = crate::browse::sample();
        app.epoch = "epoch_fixture".into();
        let id = app.id.clone().unwrap();
        let event = |kind: &str, seq: u64| {
            json!({"type":kind, "sourceEpoch":"epoch_fixture",
            "durable":{"aggregateID":id,"seq":seq},"data":{"sessionID":id}})
        };
        let start = event("session.execution.started", 1);
        switcher::observe(&mut app, &start);
        app.transcript.event(&id, &app.epoch, &start);
        assert!(app.transcript.running);
        switcher::open(&mut app);
        app.press(Key::Escape, size);
        assert!(matches!(app.modal, Modal::None));
        app.meeting_reader_fixture();
        app.press(Key::Char('l'), size);
        assert!(crate::meeting::due(&mut app, Instant::now()).is_none());
        let end = event("session.execution.succeeded", 2);
        switcher::observe(&mut app, &end);
        app.transcript.event(&id, &app.epoch, &end);
        assert!(!app.transcript.running);
        app.press(Key::Char('l'), size);
        let resumed = crate::meeting::due(&mut app, Instant::now());
        let status = |kind: &str| {
            json!({"type":"session.status", "sourceEpoch":"epoch_fixture",
                "data":{"rootSessionID":id,"sessionID":id,"status":{"type":kind}}})
        };
        switcher::observe(&mut app, &status("busy"));
        assert!(!app.transcript.running);
        assert!(crate::meeting::due(&mut app, Instant::now()).is_none());
        assert!(!app.meeting.reader.as_ref().unwrap().previewing());
        app.press(Key::Char('l'), size);
        assert!(crate::meeting::due(&mut app, Instant::now()).is_none());
        switcher::observe(&mut app, &status("idle"));
        assert!(crate::meeting::due(&mut app, Instant::now()).is_none());
        app.press(Key::Char('l'), size);
        let retried = crate::meeting::due(&mut app, Instant::now());

        let mut revoked = App::meeting_clip_fixture(None);
        revoked.transcript.info["agent"] = json!("review");
        revoked.press(Key::Char('c'), size);
        let reader = revoked.meeting.reader.as_ref().unwrap();
        assert!(!reader.previewing());
        assert_eq!(
            (
                resumed.as_ref().map(|job| job.call.operation),
                retried.as_ref().map(|job| &job.call.request["action"]),
                reader.form.is_none()
            ),
            (Some("meeting.revise"), Some(&json!("clip")), true)
        );
        assert!(crate::meeting::due(&mut revoked, Instant::now()).is_none());
        revoked.press(Key::Char('c'), size);
        let text = crate::testing::grid(&crate::view::frame(&revoked, size))
            .rows()
            .join("\n");
        assert!(text.contains("Correct evidence"), "{text}");
    }

    #[test]
    fn engineering_preview_retires_on_loss_of_the_bound_idle_session() {
        for reason in [
            "running",
            "standalone",
            "session",
            "location",
            "workspace",
            "agent",
            "ceiling",
            "child",
            "revert",
            "archive",
            "remove",
            "blur",
        ] {
            let mut app = App::meeting_clip_fixture(None);
            let info = &mut app.transcript.info;
            match reason {
                "running" => app.transcript.running = true,
                "standalone" => info["scope"] = json!("standalone"),
                "session" => info["id"] = json!("ses_other"),
                "location" => info["location"]["directory"] = json!("/other"),
                "workspace" => info["location"]["workspaceID"] = json!("other"),
                "agent" => info["agent"] = json!("review"),
                "ceiling" => {
                    info["permissionCeiling"] =
                        json!([{"action":"read","effect":"deny","resource":"*"}])
                }
                "child" => info["parentID"] = json!("ses_parent"),
                "revert" => info["revert"] = json!({"messageID":"msg_1"}),
                "archive" => info["time"]["archived"] = json!(1),
                "remove" => info["time"]["removed"] = json!(1),
                "blur" => {
                    app.press(Key::Focus(false), (80, 24));
                }
                _ => unreachable!(),
            }
            assert!(crate::meeting::due(&mut app, Instant::now()).is_none());
            let reader = app.meeting.reader.as_ref().unwrap();
            assert!(!reader.previewing(), "{reason}");
            if !matches!(reason, "agent" | "ceiling") {
                app.press(Key::Char('l'), (80, 24));
                assert!(
                    crate::meeting::due(&mut app, Instant::now()).is_none(),
                    "{reason}"
                );
            }
        }
    }
}
