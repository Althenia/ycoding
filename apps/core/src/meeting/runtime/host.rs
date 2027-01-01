use super::{
    Change, MeetingRuntime, RuntimeError, TapSource, native_capture_supported,
    native_failure_reason, uuid,
};
use crate::meeting::participant::{CaptureChoice, CaptureSource, CaptureState, Error};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ycoding_schema::meeting::Phase;

const UNAVAILABLE: Error =
    Error::Unavailable("Unable to prepare host capture. Check the meeting and retry.");
const BUSY: Error = Error::Conflict("Stop the other capture before sharing this meeting");
const FRESH_AUDIO: Duration = Duration::from_secs(2);

pub(super) struct HostCapture {
    pub(super) meeting: String,
    request: String,
    presented: bool,
    key: String,
    capture: String,
    choice: CaptureChoice,
    state: Option<CaptureState>,
}

impl HostCapture {
    pub(super) fn pending(&self, nonce: &str) -> bool {
        self.state == Some(CaptureState::Pending) && self.capture == nonce
    }

    pub(super) fn live(&self) -> bool {
        self.state.is_some()
    }

    pub(super) fn ended(&mut self, interrupted: bool) {
        self.state = interrupted.then_some(CaptureState::Lost);
    }
}

impl MeetingRuntime {
    pub(in crate::meeting) fn capturing(&self) -> bool {
        self.state().active.is_some()
    }

    pub(in crate::meeting) fn host_status(
        &self,
        id: &str,
    ) -> Option<(CaptureChoice, Option<CaptureState>)> {
        let state = self.state();
        state
            .host
            .as_ref()
            .filter(|host| host.meeting == id)
            .map(|host| (host.choice, state.capture_status(id)))
    }

    pub(in crate::meeting) fn host_key(&self) -> Option<String> {
        let state = self.state();
        let host = state.host.as_ref()?;
        (!state.shutdown && state.selected.as_ref() == Some(&host.meeting))
            .then(|| host.key.clone())
    }

    pub fn host_offer(&self) -> Option<Value> {
        let state = self.state();
        let host = state.host.as_ref()?;
        if state.shutdown
            || state.selected.as_ref() != Some(&host.meeting)
            || host.state != Some(CaptureState::Pending)
        {
            return None;
        }
        Some(
            json!({"meetingID":host.meeting, "captureID":host.capture, "source":host.choice.source.as_str(), "microphone":host.choice.include_mic}),
        )
    }

    pub async fn present_capture(
        &self,
        id: &str,
        request: &str,
        present: impl AsyncFnOnce(String) -> bool,
    ) {
        let (capture, key) = {
            let mut state = self.state();
            let Some(host) = state.host.as_mut().filter(|host| {
                host.meeting == id
                    && host.request == request
                    && !host.presented
                    && host.state == Some(CaptureState::Pending)
            }) else {
                return;
            };
            host.presented = true;
            (host.capture.clone(), host.key.clone())
        };
        if !present(key).await {
            let _turn = self.control_turn.lock().await;
            self.decline_capture(&capture, true);
        }
    }

    pub(in crate::meeting) async fn request_capture(
        &self,
        id: &str,
        request: &str,
        choice: CaptureChoice,
        retry: bool,
    ) -> Result<(), Error> {
        let _turn = self.control_turn.lock().await;
        if self
            .yecho
            .as_ref()
            .is_some_and(|yecho| yecho.has_active_call())
        {
            return Err(Error::Conflict(
                "Leave the active YEcho voice call before capturing a meeting",
            ));
        }
        let capture = uuid().map_err(|_| UNAVAILABLE)?;
        let key = self
            .state()
            .host
            .as_ref()
            .filter(|host| host.meeting == id)
            .map(|host| host.key.clone());
        let key = match key {
            Some(key) => key,
            None => super::super::bridge::new_key().map_err(|_| UNAVAILABLE)?,
        };
        let running = {
            let state = self.state();
            if state.shutdown || state.active.as_deref().is_some_and(|active| active != id) {
                return Err(BUSY);
            }
            state.active.is_some()
        };
        if running {
            self.finish_active(id, true)
                .await
                .map_err(|_| UNAVAILABLE)?;
        }
        let retained = {
            let state = self.state();
            state
                .audio
                .as_ref()
                .is_some_and(|audio| audio.stats().backlog > 0)
        };
        if retained {
            if !retry || self.state().audio_meeting_id.as_deref() != Some(id) {
                return Err(Error::Conflict(
                    "Retry retained failed audio before sharing another source",
                ));
            }
            self.retry(id).await.map_err(|_| UNAVAILABLE)?;
        }
        let row = self
            .database
            .update_meeting(id, Some("ready"), Change::Clear, Change::Clear)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if !row["engineeringSessionID"].is_string() || !row["sessionID"].is_string() {
            return Err(UNAVAILABLE);
        }
        let mut state = self.state();
        let supported = state.config.streaming.enabled
            && (choice.source != CaptureSource::SystemAudio || native_capture_supported());
        state.selected = Some(id.to_owned());
        state.previous.clear();
        state.pause = None;
        state.microphone = false;
        state.host = Some(HostCapture {
            meeting: id.to_owned(),
            request: request.to_owned(),
            presented: false,
            key,
            capture,
            choice,
            state: Some(if supported {
                CaptureState::Pending
            } else {
                CaptureState::Unavailable
            }),
        });
        Ok(())
    }

    pub(in crate::meeting) async fn supersede_capture(&self, id: &str) -> Result<(), Error> {
        let _turn = self.control_turn.lock().await;
        let mut state = self.state();
        if state.active.is_some() {
            return Err(BUSY);
        }
        if let Some(host) = &state.host
            && host.meeting == id
        {
            if host
                .state
                .is_none_or(|current| current.phase() != Phase::Ready)
            {
                return Err(BUSY);
            }
            state.host = None;
        }
        Ok(())
    }

    pub(in crate::meeting) async fn pause_host(
        self: &Arc<Self>,
        id: &str,
        paused: bool,
    ) -> Result<(), Error> {
        let _turn = self.control_turn.lock().await;
        if self.state().active.as_deref() != Some(id) {
            return Err(Error::Conflict(
                "Share the source before pausing or resuming",
            ));
        }
        if self.paused(id) != paused {
            self.set_paused(id, paused).await.map_err(|_| UNAVAILABLE)?;
        }
        Ok(())
    }

    pub(in crate::meeting) async fn leave_host(&self, id: &str) -> Result<(), Error> {
        let _turn = self.control_turn.lock().await;
        self.stop(id).await.map_err(|_| UNAVAILABLE)?;
        if let Some(host) = self.state().host.as_mut().filter(|host| host.meeting == id) {
            host.ended(false);
        }
        Ok(())
    }

    pub(super) fn decline_capture(&self, capture: &str, unavailable: bool) {
        if let Some(host) = self
            .state()
            .host
            .as_mut()
            .filter(|host| host.pending(capture))
        {
            host.state = Some(if unavailable {
                CaptureState::Unavailable
            } else {
                CaptureState::Denied
            });
        }
    }

    pub(super) async fn confirm_host<T: TapSource>(
        self: &Arc<Self>,
        capture: &str,
        choice: CaptureChoice,
        open: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<Value, RuntimeError> {
        let current = {
            let state = self.state();
            state.active.is_none()
                && state.host.as_ref().is_some_and(|host| {
                    host.pending(capture)
                        && host.choice == choice
                        && state.selected.as_ref() == Some(&host.meeting)
                })
        };
        if !current {
            return Ok(json!({"stop": true}));
        }
        if self.load().await.is_err() {
            self.decline_capture(capture, true);
            return Ok(json!({"accepted":false, "reason":"transcription_unavailable"}));
        }
        let started = match choice.source {
            CaptureSource::MeetTab => self.begin_capture(capture, choice.include_mic, true).await,
            CaptureSource::SystemAudio => {
                self.begin_native(capture, open, Some(choice.include_mic))
                    .await
            }
        };
        match started {
            Ok(value) => Ok(value),
            Err(error) => {
                let reason = if choice.source == CaptureSource::SystemAudio {
                    native_failure_reason(&error.0)
                } else {
                    "capture_unavailable"
                };
                self.decline_capture(capture, reason != "native_permission_denied");
                Ok(json!({"accepted":false, "reason":reason}))
            }
        }
    }

    pub(super) fn note_audio(&self, capture: &str) {
        let mut state = self.state();
        if state.active_capture_id.as_deref() == Some(capture)
            && !state.changing
            && !state.pause.as_ref().is_some_and(|(_, paused, _)| *paused)
        {
            state.audible = Some((
                Instant::now(),
                chrono::Utc::now().timestamp_millis().max(0) as u64,
            ));
        }
    }
}

impl super::State {
    fn with_audio(&self, status: CaptureState) -> CaptureState {
        if status == CaptureState::Silent
            && self
                .audible
                .is_some_and(|(heard, _)| heard.elapsed() < FRESH_AUDIO)
        {
            CaptureState::Flowing
        } else {
            status
        }
    }

    pub(super) fn capture_status(&self, id: &str) -> Option<CaptureState> {
        if let Some(host) = &self.host
            && host.meeting == id
        {
            return host.state.map(|status| self.with_audio(status));
        }
        if self.active.as_deref() != Some(id) {
            return None;
        }
        if matches!(&self.pause, Some((meeting, true, _)) if meeting == id) {
            return Some(CaptureState::Paused);
        }
        Some(self.with_audio(CaptureState::Silent))
    }

    pub(super) fn audio_revision(&self) -> Option<u64> {
        self.audible.map(|(at, revision)| {
            if at.elapsed() < FRESH_AUDIO {
                revision
            } else {
                revision + FRESH_AUDIO.as_millis() as u64
            }
        })
    }

    pub(super) fn host_started(&mut self, capture: &str) {
        if let Some(host) = self.host.as_mut().filter(|host| host.pending(capture)) {
            host.state = Some(CaptureState::Silent);
        }
    }

    pub(super) fn host_paused(&mut self, id: &str, paused: bool) {
        self.audible = None;
        if let Some(host) = self.host.as_mut().filter(|host| host.meeting == id) {
            host.state = Some(if paused {
                CaptureState::Paused
            } else {
                CaptureState::Silent
            });
        }
    }
}
