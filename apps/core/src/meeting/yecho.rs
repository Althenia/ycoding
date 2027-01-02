mod playback;
mod policy;
mod state;
#[cfg(test)]
mod tests;

pub use playback::{PlaybackStats, PrivateAudioSink, SystemVoice, default_private_audio_sink};
pub use policy::{
    Audience, ConsentGrant, ConsentScope, ParticipationMode, RouteRequest, ScopeGrant, SurfaceMode,
    ValidatedRoute, allows_auto_rejoin, validate_route, wrap_untrusted_room_text,
};
pub use state::{CallRecord, PersistedState, StoredOutcome, StoredSegment};
pub use yecho_sdk::Error;

use crate::meeting::store::{MeetingDatabase, now as now_rfc3339, to_store};
use crate::meeting::transcription::live_key;
use crate::resources::credential;
use playback::drive_private_audio_with_lease;
pub(super) use policy::looks_like_discord_target;
use serde_json::json;
use state::{load_state, read_private_token, save_state};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use ycoding_store::meeting as records;
use yecho_sdk::{
    Cancellation, Capabilities, Credentials, Ending, Engine, EventKind, Host, OUTPUT_HZ, Options,
    Outcome, PrivateAudio, RecapConsent, Result, RoomClaim, Secret, Segment, Snapshot, State,
    Target, discord, meet, now_ms,
};

const ATTENDEE_TOKEN_FILE_NAME: &str = "attendee.token";
const EVENT_BATCH_LIMIT: usize = 128;
const MAX_SYSTEM_VOICE_SAMPLES: usize = OUTPUT_HZ as usize * 120;
const DISCORD_NODE: &str = if cfg!(windows) { "node.exe" } else { "node" };
pub const INITIAL_MEDIA_OWNER: &str = "host";

#[derive(Clone)]
pub struct CallBinding {
    pub meeting_id: Option<String>,
    pub expected_destination: &'static str,
    pub mode: ParticipationMode,
    pub provider: String,
    pub model: String,
    pub account: String,
    pub language: String,
    pub voice: String,
    pub consent: ConsentGrant,
    pub credential_binding: Option<credential::Binding>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PollSummary {
    pub events_processed: usize,
    pub finals_seen: usize,
    pub partials_seen: usize,
    pub completions_seen: usize,
    pub forgotten_calls: Vec<String>,
    pub lagged: bool,
    pub cursor: u64,
    pub draft_partial: bool,
}

#[derive(Clone, Debug)]
pub struct AuthorizedRecap {
    pub call_id: String,
    pub until_ms: u64,
    pub segments: Vec<StoredSegment>,
}

struct PendingBinding {
    token: u64,
    generation: Option<u64>,
    binding: CallBinding,
}

#[derive(Default)]
struct LiveCache {
    next_token: u64,
    pending_binding: Option<PendingBinding>,
    call_bindings: BTreeMap<String, (String, String, credential::Binding)>,
    partials: BTreeMap<(Option<String>, u64, u64), Segment>,
    last_draft_partial: bool,
    last_outcome: Option<(String, Outcome, bool)>,
}

struct PendingBindingGuard<'a> {
    cache: &'a Mutex<LiveCache>,
    token: u64,
    armed: bool,
}

impl PendingBindingGuard<'_> {
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for PendingBindingGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut cache = lock(self.cache);
            if cache
                .pending_binding
                .as_ref()
                .is_some_and(|pending| pending.token == self.token)
            {
                cache.pending_binding = None;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteDiagnostic {
    pub available: bool,
    pub status: &'static str,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct YechoDiagnostics {
    pub private_meet_tab: RouteDiagnostic,
    pub visible_meet_bot: RouteDiagnostic,
    pub discord_voice: RouteDiagnostic,
    pub private_playback: bool,
    pub system_voice: bool,
    pub media_owner: Option<String>,
    pub pending_room: Option<RoomClaim>,
    pub active_call_id: Option<String>,
    pub active_destination: Option<String>,
    pub active_mode: Option<yecho_sdk::Mode>,
    pub playback: PlaybackStats,
}

struct MediaState {
    next_token: u64,
    token: u64,
    owner: Option<String>,
    audio_sink: Option<Arc<dyn PrivateAudioSink>>,
    system_voice: Option<Arc<dyn SystemVoice>>,
    cancelled: Arc<AtomicBool>,
}

impl Default for MediaState {
    fn default() -> Self {
        Self {
            next_token: 0,
            token: 0,
            owner: None,
            audio_sink: None,
            system_voice: None,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl MediaState {
    fn with_initial(
        audio_sink: Option<Arc<dyn PrivateAudioSink>>,
        system_voice: Option<Arc<dyn SystemVoice>>,
    ) -> Self {
        let has_media = audio_sink.is_some() || system_voice.is_some();
        Self {
            next_token: u64::from(has_media),
            token: u64::from(has_media),
            owner: has_media.then(|| INITIAL_MEDIA_OWNER.to_owned()),
            audio_sink,
            system_voice,
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    fn clear_matching(
        &mut self,
        token: u64,
        expected_owner: Option<&str>,
    ) -> (bool, Option<Arc<dyn PrivateAudioSink>>) {
        if token == 0 || self.token != token {
            return (false, None);
        }
        if let Some(expected) = expected_owner
            && self.owner.as_deref() != Some(expected)
        {
            return (false, None);
        }
        self.cancelled.store(true, Ordering::Release);
        self.owner = None;
        self.system_voice = None;
        self.token = 0;
        self.cancelled = Arc::new(AtomicBool::new(false));
        (true, self.audio_sink.take())
    }
}

struct RouteConfigState {
    meet_configured: bool,
    discord_configured: bool,
    configured_helper_dir: Option<PathBuf>,
    probed_helper_dir: Option<PathBuf>,
    outcome: Option<std::result::Result<(), String>>,
}

pub struct MediaLease {
    host: Weak<Inner>,
    owner: String,
    token: u64,
    cancelled: Arc<AtomicBool>,
    released: bool,
}

impl MediaLease {
    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn is_active(&self) -> bool {
        if self.released || self.cancelled.load(Ordering::Acquire) {
            return false;
        }
        let Some(inner) = self.host.upgrade() else {
            return false;
        };
        let media = lock(&inner.media);
        !inner.shutdown.load(Ordering::Acquire)
            && !media.cancelled.load(Ordering::Acquire)
            && media.token == self.token
            && media.owner.as_deref() == Some(self.owner.as_str())
    }

    fn same_host(&self, host: &YechoHost) -> bool {
        std::ptr::eq(self.host.as_ptr(), Arc::as_ptr(&host.inner))
    }

    pub fn release(mut self) {
        self.release_in_place();
    }

    fn release_in_place(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        self.cancelled.store(true, Ordering::Release);
        let Some(inner) = self.host.upgrade() else {
            return;
        };
        let (_, sink) = lock(&inner.media).clear_matching(self.token, Some(self.owner.as_str()));
        if let Some(sink) = sink {
            sink.cancel();
        }
    }
}

impl Drop for MediaLease {
    fn drop(&mut self) {
        self.release_in_place();
    }
}

#[derive(Default)]
pub struct PrivateMediaSlot {
    lease: Mutex<Option<MediaLease>>,
}

impl PrivateMediaSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn activate_if_current(
        &self,
        host: &YechoHost,
        owner: &str,
        audio_sink: Option<Arc<dyn PrivateAudioSink>>,
        system_voice: Option<Arc<dyn SystemVoice>>,
        is_current: impl Fn() -> bool,
    ) -> Result<u64> {
        {
            let slot = lock(&self.lease);
            if !is_current() {
                return Err(Error::new(
                    "shutdown",
                    "Meeting voice service is not active for private media binding.",
                ));
            }
            if slot
                .as_ref()
                .is_some_and(|current| !current.same_host(host) && current.is_active())
            {
                return Err(Error::new(
                    "media_host_mismatch",
                    "Release the existing private media binding before switching hosts.",
                ));
            }
        }
        let lease = host.register_private_media(owner, audio_sink, system_voice)?;
        let token = lease.token();
        let (result, to_release) = {
            let mut slot = lock(&self.lease);
            if !is_current() {
                (
                    Err(Error::new(
                        "shutdown",
                        "Meeting voice service stopped before private media binding completed.",
                    )),
                    Some(lease),
                )
            } else if slot
                .as_ref()
                .is_some_and(|current| !current.same_host(host) && current.is_active())
            {
                (
                    Err(Error::new(
                        "media_host_mismatch",
                        "Release the existing private media binding before switching hosts.",
                    )),
                    Some(lease),
                )
            } else if slot
                .as_ref()
                .is_some_and(|current| current.same_host(host) && current.token() >= token)
            {
                (
                    Err(Error::new(
                        "media_superseded",
                        "A newer private media binding replaced this activation.",
                    )),
                    Some(lease),
                )
            } else {
                (Ok(token), slot.replace(lease))
            }
        };
        if let Some(stale) = to_release {
            stale.release();
        }
        result
    }

    pub fn disconnect(&self, owner: &str, token: u64) -> bool {
        let Some(owner) = valid_media_owner(owner) else {
            return false;
        };
        if token == 0 {
            return false;
        }
        let removed = {
            let mut slot = lock(&self.lease);
            if slot
                .as_ref()
                .is_some_and(|lease| lease.owner() == owner && lease.token() == token)
            {
                slot.take()
            } else {
                None
            }
        };
        match removed {
            Some(lease) => {
                lease.release();
                true
            }
            None => false,
        }
    }

    pub fn disconnect_owner(&self, owner: &str) -> bool {
        let Some(owner) = valid_media_owner(owner) else {
            return false;
        };
        let removed = {
            let mut slot = lock(&self.lease);
            if slot.as_ref().is_some_and(|lease| lease.owner() == owner) {
                slot.take()
            } else {
                None
            }
        };
        match removed {
            Some(lease) => {
                lease.release();
                true
            }
            None => false,
        }
    }

    pub fn release_with(&self, clear_owner_state: impl FnOnce()) -> bool {
        let removed = {
            let mut slot = lock(&self.lease);
            clear_owner_state();
            slot.take()
        };
        match removed {
            Some(lease) => {
                lease.release();
                true
            }
            None => false,
        }
    }
}

struct Inner {
    directory: PathBuf,
    database: MeetingDatabase,
    credentials: Option<credential::Service>,
    media: Mutex<MediaState>,
    route_config: Mutex<RouteConfigState>,
    shutdown: AtomicBool,
    playback: Mutex<PlaybackStats>,
    persisted: Mutex<PersistedState>,
    event_cursor: Mutex<u64>,
    cache: Mutex<LiveCache>,
    prepare_guard: Mutex<()>,
    room_guard: Mutex<()>,
}

#[derive(Clone)]
pub struct YechoHost {
    inner: Arc<Inner>,
    engine: Arc<Engine>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn opaque_credential_error() -> Error {
    Error::new(
        "credential_unavailable",
        "No saved credential profile matches the selected provider and account.",
    )
}

fn valid_secret_value(raw: &str) -> bool {
    (1..=4096).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_graphic())
}

fn valid_media_owner(owner: &str) -> Option<&str> {
    let owner = owner.trim();
    (!owner.is_empty() && owner.len() <= 128 && !owner.chars().any(char::is_control))
        .then_some(owner)
}

impl Inner {
    fn save_locked(&self, state: &mut PersistedState) -> Result<()> {
        state.prune_old_forgotten();
        save_state(&self.directory, state)
    }

    fn resolve_cloud_key(&self, provider: &str, account: &str) -> Result<Secret> {
        let credentials = self
            .credentials
            .as_ref()
            .ok_or_else(opaque_credential_error)?;
        let (pinned, has_active_scope) = {
            let cache = lock(&self.cache);
            if let Some(pending) = &cache.pending_binding {
                if pending.binding.provider != provider || pending.binding.account != account {
                    return Err(opaque_credential_error());
                }
                (
                    Some(
                        pending
                            .binding
                            .credential_binding
                            .clone()
                            .ok_or_else(opaque_credential_error)?,
                    ),
                    true,
                )
            } else {
                let found = cache
                    .call_bindings
                    .values()
                    .find(|(p, a, _)| p == provider && a == account)
                    .map(|(_, _, b)| b.clone());
                (found, !cache.call_bindings.is_empty())
            }
        };
        let binding = match pinned {
            Some(binding) => binding,
            None if has_active_scope => return Err(opaque_credential_error()),
            None => credentials
                .bind(provider.into(), provider.into(), account.into())
                .map_err(|_| opaque_credential_error())?,
        };
        let key = live_key(credentials, &binding).ok_or_else(opaque_credential_error)?;
        Ok(Secret::new(key))
    }

    fn attendee_token_present(&self) -> bool {
        self.resolve_attendee_token("default").is_ok()
    }

    fn discord_credential_present(&self) -> bool {
        self.resolve_discord_token("default").is_ok()
    }

    fn resolve_attendee_token(&self, account: &str) -> Result<Secret> {
        if account != "default" {
            return Err(opaque_credential_error());
        }
        let token = read_private_token(&self.directory.join(ATTENDEE_TOKEN_FILE_NAME))
            .ok_or_else(opaque_credential_error)?;
        if !valid_secret_value(&token) {
            return Err(opaque_credential_error());
        }
        Ok(Secret::new(token))
    }

    fn resolve_discord_token(&self, account: &str) -> Result<Secret> {
        let credentials = self
            .credentials
            .as_ref()
            .ok_or_else(opaque_credential_error)?;
        let binding = credentials
            .bind("discord".into(), "discord".into(), account.into())
            .map_err(|_| opaque_credential_error())?;
        let key = live_key(credentials, &binding).ok_or_else(opaque_credential_error)?;
        Ok(Secret::new(key))
    }

    fn check_binding_current(&self, call_id: &str) -> Result<()> {
        let Some((_, _, binding)) = lock(&self.cache).call_bindings.get(call_id).cloned() else {
            return Err(Error::new(
                "recap_route",
                "Speakers allowed a recap only with the provider account used in this call. Replacing its key or restarting ends the permission.",
            ));
        };
        let credentials = self
            .credentials
            .as_ref()
            .ok_or_else(opaque_credential_error)?;
        live_key(credentials, &binding).ok_or_else(|| {
            Error::new(
                "recap_route",
                "Speakers allowed a recap only with the provider account used in this call. Replacing its key ends the permission.",
            )
        })?;
        Ok(())
    }

    fn verify_meeting_exists(&self, meeting_id: &str) -> Result<()> {
        if self
            .database
            .get_meeting(meeting_id)
            .map_err(|_| {
                Error::new(
                    "yecho_storage",
                    "Unable to verify Meeting record before saving transcript segment.",
                )
            })?
            .is_none()
        {
            return Err(Error::new(
                "yecho_storage",
                "Cannot save finalized transcript segment for an unknown Meeting record.",
            ));
        }
        Ok(())
    }

    fn persist_final_to_meeting_db(&self, record: &CallRecord, segment: &Segment) -> Result<()> {
        let Some(meeting_id) = record.meeting_id.clone() else {
            return Ok(());
        };
        let seg_id = format!("yecho_{}_{}", record.id, segment.id);
        let speaker = segment
            .speaker
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("remote-unknown")
            .to_owned();
        let offset_ms = segment.at_ms.saturating_sub(record.started_ms);
        let text = segment.text.clone();
        let provider = record.provider.clone();
        let model = record.model.clone();
        let created_at = now_rfc3339();
        self.verify_meeting_exists(&meeting_id)?;
        self.database
            .write_blocking(move |tx| {
                let meeting_key = meeting_id.as_str().into();
                let sequence = records::next_sequence_tx(tx, &meeting_key)?;
                let payload = json!({
                    "id": seg_id,
                    "meetingID": meeting_id,
                    "sequence": sequence,
                    "source": "remote",
                    "speakerID": speaker,
                    "startMs": offset_ms,
                    "endMs": offset_ms,
                    "rawText": text,
                    "text": text,
                    "state": "final",
                    "model": model,
                    "provider": provider,
                    "flags": ["yecho_final"],
                    "createdAt": created_at,
                });
                let stored = to_store(&payload)
                    .map_err(|_| ycoding_store::Error::Rejected("invalid segment"))?;
                records::put_segment(tx, &stored)
            })
            .map_err(|_| {
                Error::new(
                    "yecho_storage",
                    "Unable to save finalized transcript segment into Meeting storage.",
                )
            })
    }

    fn update_meeting_status(
        &self,
        meeting_id: &str,
        status: &str,
        error_detail: Option<String>,
    ) -> Result<()> {
        let key = meeting_id.to_owned();
        let status = status.to_owned();
        let now = now_rfc3339();
        self.database
            .write_blocking(move |tx| {
                let mut patch = serde_json::Map::new();
                patch.insert("status".into(), serde_json::Value::String(status));
                if let Some(detail) = error_detail {
                    patch.insert("error".into(), serde_json::Value::String(detail));
                }
                let stored = to_store(&serde_json::Value::Object(patch))
                    .map_err(|_| ycoding_store::Error::Rejected("invalid status patch"))?;
                records::update_meeting(tx, &key.as_str().into(), &stored, &now).map(|_| ())
            })
            .map_err(|_| Error::new("yecho_storage", "Unable to update Meeting record status."))
    }

    fn pending_participant_present(&self) -> Result<bool> {
        self.database
            .pending_participant_blocking()
            .map(|pending| pending.is_some())
            .map_err(|_| {
                Error::new(
                    "yecho_storage",
                    "Unable to verify pending participant state.",
                )
            })
    }
}

impl Credentials for Inner {
    fn resolve(&self, provider: &str, account: &str) -> Result<Secret> {
        match provider {
            "openai" | "google" => self.resolve_cloud_key(provider, account),
            "attendee" => self.resolve_attendee_token(account),
            "discord" => self.resolve_discord_token(account),
            _ => Err(opaque_credential_error()),
        }
    }
}

impl Host for Inner {
    fn pending_room(&self) -> Result<Option<RoomClaim>> {
        let state = lock(&self.persisted);
        Ok(state.pending_room.clone())
    }

    fn claim_room(&self, claim: &RoomClaim) -> Result<()> {
        if claim.id.trim().is_empty() || claim.destination.trim().is_empty() {
            return Err(Error::new(
                "pending_room",
                "Room claim requires an attempt identifier and destination.",
            ));
        }
        let _claim = lock(&self.room_guard);
        if self.pending_participant_present()? {
            return Err(Error::new(
                "pending_room",
                "Confirm the previous participant left before claiming another room.",
            ));
        }
        let mut state = lock(&self.persisted);
        if let Some(existing) = &state.pending_room {
            if existing == claim {
                return Ok(());
            }
            return Err(Error::new(
                "pending_room",
                "Confirm departure from the previous room before starting another attempt.",
            ));
        }
        let mut next = state.clone();
        next.pending_room = Some(claim.clone());
        self.save_locked(&mut next)?;
        *state = next;
        Ok(())
    }

    fn release_room(&self, id: &str) -> Result<()> {
        let mut state = lock(&self.persisted);
        let Some(existing) = &state.pending_room else {
            return Ok(());
        };
        if existing.id != id {
            return Err(Error::new(
                "pending_room",
                "Room release does not match the active durable room claim.",
            ));
        }
        let mut next = state.clone();
        next.pending_room = None;
        self.save_locked(&mut next)?;
        *state = next;
        Ok(())
    }

    fn system_voice(&self, voice: &str, text: &str, cancel: &Cancellation) -> Result<Vec<i16>> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::new("shutdown", "The voice engine has shut down."));
        }
        cancel.check()?;
        if voice.trim().is_empty() || voice.chars().any(char::is_control) {
            return Err(Error::new("invalid_voice", "System voice name is invalid."));
        }
        if !yecho_sdk::policy::safe_text(text, 2000) {
            return Err(Error::new(
                "invalid_text",
                "Speech text must be non-empty and within 2000 UTF-16 units.",
            ));
        }
        let (synth, lease_cancelled) = {
            let media = lock(&self.media);
            if self.shutdown.load(Ordering::Acquire) {
                return Err(Error::new("shutdown", "The voice engine has shut down."));
            }
            (media.system_voice.clone(), media.cancelled.clone())
        };
        let Some(synth) = synth else {
            return Err(Error::new(
                "host_unavailable",
                "Local system voice synthesis is unavailable: no selected client system voice is registered.",
            ));
        };
        if lease_cancelled.load(Ordering::Acquire) {
            return Err(Error::new(
                "host_unavailable",
                "The selected system voice disconnected.",
            ));
        }
        let pcm = synth.synthesize(voice, text, cancel)?;
        cancel.check()?;
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::new("shutdown", "The voice engine has shut down."));
        }
        if lease_cancelled.load(Ordering::Acquire) {
            return Err(Error::new(
                "host_unavailable",
                "The selected system voice disconnected.",
            ));
        }
        if pcm.is_empty() || pcm.len() > MAX_SYSTEM_VOICE_SAMPLES {
            return Err(Error::new(
                "no_audio",
                "The selected system voice did not produce bounded playable audio.",
            ));
        }
        Ok(pcm)
    }

    fn play_private(
        &self,
        audio: &PrivateAudio,
        cancel: &Cancellation,
        level: &mut dyn FnMut(f32),
    ) -> Result<()> {
        if self.shutdown.load(Ordering::Acquire) {
            return Err(Error::new("shutdown", "The voice engine has shut down."));
        }
        cancel.check()?;
        let (sink, lease_cancelled) = {
            let media = lock(&self.media);
            if self.shutdown.load(Ordering::Acquire) {
                return Err(Error::new("shutdown", "The voice engine has shut down."));
            }
            (media.audio_sink.clone(), media.cancelled.clone())
        };
        let Some(sink) = sink else {
            return Err(Error::new(
                "host_unavailable",
                "Private audio playback is unavailable: no selected client audio sink is registered.",
            ));
        };
        drive_private_audio_with_lease(
            audio,
            sink.as_ref(),
            cancel,
            &lease_cancelled,
            level,
            &self.playback,
        )
    }

    fn begin_call(&self, id: &str, destination: &str, started_ms: u64) -> Result<()> {
        let Some(pending) = lock(&self.cache).pending_binding.take() else {
            return Err(Error::new(
                "retention_consent",
                "No validated route binding authorizes retaining this call.",
            ));
        };
        let bound = pending.binding;
        if destination != bound.expected_destination {
            return Err(Error::new(
                "surface_mismatch",
                "Call destination does not match the validated route binding.",
            ));
        }
        bound.consent.check(ConsentScope::Retention, started_ms)?;
        if let Some(meeting_id) = &bound.meeting_id {
            self.verify_meeting_exists(meeting_id)?;
        }
        let meeting_id_for_status = bound.meeting_id.clone();
        let cred_binding = bound.credential_binding.clone();
        let provider_for_cache = bound.provider.clone();
        let account_for_cache = bound.account.clone();
        let record = CallRecord {
            id: id.to_owned(),
            meeting_id: bound.meeting_id,
            destination: destination.to_owned(),
            mode: bound.mode,
            provider: bound.provider,
            model: bound.model,
            account: bound.account,
            language: bound.language,
            voice: bound.voice,
            started_ms,
            ended_ms: None,
            outcome: None,
            persisted: false,
            consent: bound.consent,
            final_segments: Vec::new(),
            unconfirmed_segments: Vec::new(),
            recap_consents: Vec::new(),
            recap_reserved: false,
            forgotten: false,
        };
        let previous = {
            let mut state = lock(&self.persisted);
            if state.calls.contains_key(id) {
                return Err(Error::new(
                    "yecho_storage",
                    "A call record with this identifier already exists.",
                ));
            }
            let prev = state.clone();
            let mut next = prev.clone();
            next.calls.insert(id.to_owned(), record);
            self.save_locked(&mut next)?;
            *state = next;
            prev
        };
        if let Some(meeting_id) = &meeting_id_for_status
            && let Err(err) = self.update_meeting_status(meeting_id, "recording", None)
        {
            let mut state = lock(&self.persisted);
            let mut reverted = previous;
            let _ = self.save_locked(&mut reverted);
            *state = reverted;
            return Err(err);
        }
        if let Some(cred_binding) = cred_binding {
            lock(&self.cache).call_bindings.insert(
                id.to_owned(),
                (provider_for_cache, account_for_cache, cred_binding),
            );
        }
        Ok(())
    }

    fn append(&self, id: &str, segment: &Segment) -> Result<()> {
        let mut state = lock(&self.persisted);
        let mut next = state.clone();
        let record = next.calls.get_mut(id).ok_or_else(|| {
            Error::new(
                "yecho_storage",
                "Cannot persist segment for an unknown or forgotten call.",
            )
        })?;
        if record.forgotten {
            return Err(Error::new(
                "yecho_forgotten",
                "This call was deleted and cannot accept new segments.",
            ));
        }
        record.consent.check(ConsentScope::Retention, now_ms())?;
        if segment.finalised {
            let added = record.record_final(segment);
            if added {
                let snapshot = record.clone();
                self.persist_final_to_meeting_db(&snapshot, segment)?;
            }
        } else {
            record.upsert_unconfirmed(segment);
        }
        self.save_locked(&mut next)?;
        *state = next;
        Ok(())
    }

    fn finish(&self, id: &str, ended_ms: u64, outcome: &Outcome) -> Result<()> {
        let mut state = lock(&self.persisted);
        let mut next = state.clone();
        let record = next
            .calls
            .get_mut(id)
            .ok_or_else(|| Error::new("yecho_storage", "Cannot finish an unknown call."))?;
        record.ended_ms = Some(ended_ms);
        record.outcome = Some(StoredOutcome::from(outcome));
        record.persisted = outcome.ending != Ending::Unsaved;
        let meeting_update = record.meeting_id.clone();
        let (status, error_detail) = match outcome.ending {
            Ending::Completed | Ending::Stopped => ("stopped", None),
            Ending::Failed => (
                "error",
                Some(format!("YEcho call ended: {}", outcome.reason)),
            ),
            Ending::Unsaved => (
                "interrupted",
                Some(format!("YEcho call unsaved: {}", outcome.reason)),
            ),
        };
        self.save_locked(&mut next)?;
        *state = next;
        drop(state);
        if let Some(meeting_id) = meeting_update {
            self.update_meeting_status(&meeting_id, status, error_detail)?;
        }
        Ok(())
    }

    fn recap_consent(&self, id: &str, consents: &[RecapConsent]) -> Result<()> {
        let mut state = lock(&self.persisted);
        let mut next = state.clone();
        let record = next.calls.get_mut(id).ok_or_else(|| {
            Error::new(
                "yecho_storage",
                "Cannot record recap consent for an unknown call.",
            )
        })?;
        if record.forgotten {
            return Err(Error::new(
                "yecho_forgotten",
                "This call was deleted and cannot accept recap consent.",
            ));
        }
        record.recap_consents = consents.to_vec();
        self.save_locked(&mut next)?;
        *state = next;
        Ok(())
    }
}

impl Credentials for YechoHost {
    fn resolve(&self, provider: &str, account: &str) -> Result<Secret> {
        self.inner.resolve(provider, account)
    }
}

impl Host for YechoHost {
    fn pending_room(&self) -> Result<Option<RoomClaim>> {
        self.inner.pending_room()
    }

    fn claim_room(&self, claim: &RoomClaim) -> Result<()> {
        self.inner.claim_room(claim)
    }

    fn release_room(&self, id: &str) -> Result<()> {
        self.inner.release_room(id)
    }

    fn system_voice(&self, voice: &str, text: &str, cancel: &Cancellation) -> Result<Vec<i16>> {
        self.inner.system_voice(voice, text, cancel)
    }

    fn play_private(
        &self,
        audio: &PrivateAudio,
        cancel: &Cancellation,
        level: &mut dyn FnMut(f32),
    ) -> Result<()> {
        self.inner.play_private(audio, cancel, level)
    }

    fn begin_call(&self, id: &str, destination: &str, started_ms: u64) -> Result<()> {
        self.inner.begin_call(id, destination, started_ms)
    }

    fn append(&self, id: &str, segment: &Segment) -> Result<()> {
        self.inner.append(id, segment)
    }

    fn finish(&self, id: &str, ended_ms: u64, outcome: &Outcome) -> Result<()> {
        self.inner.finish(id, ended_ms, outcome)
    }

    fn recap_consent(&self, id: &str, consents: &[RecapConsent]) -> Result<()> {
        self.inner.recap_consent(id, consents)
    }
}

impl YechoHost {
    pub fn open(
        directory: PathBuf,
        database: MeetingDatabase,
        credentials: Option<credential::Service>,
    ) -> Result<Self> {
        Self::open_with(
            directory,
            database,
            credentials,
            None,
            None,
            Options::default(),
        )
    }

    pub fn open_with(
        directory: PathBuf,
        database: MeetingDatabase,
        credentials: Option<credential::Service>,
        audio_sink: Option<Arc<dyn PrivateAudioSink>>,
        system_voice: Option<Arc<dyn SystemVoice>>,
        options: Options,
    ) -> Result<Self> {
        let persisted = load_state(&directory)?;
        let meet_configured = options.meet.is_some();
        let discord_configured = options.discord.is_some();
        let discord_helper_dir = options.discord.as_ref().and_then(|c| c.helper_dir.clone());
        let inner = Arc::new(Inner {
            directory,
            database,
            credentials,
            media: Mutex::new(MediaState::with_initial(audio_sink, system_voice)),
            route_config: Mutex::new(RouteConfigState {
                meet_configured,
                discord_configured,
                configured_helper_dir: discord_helper_dir,
                probed_helper_dir: None,
                outcome: None,
            }),
            shutdown: AtomicBool::new(false),
            playback: Mutex::new(PlaybackStats::default()),
            persisted: Mutex::new(persisted),
            event_cursor: Mutex::new(0),
            cache: Mutex::new(LiveCache::default()),
            prepare_guard: Mutex::new(()),
            room_guard: Mutex::new(()),
        });
        let engine = Arc::new(Engine::with_host(inner.clone()));
        engine.configure(options)?;
        Ok(Self { inner, engine })
    }

    #[cfg(test)]
    fn inner_weak(&self) -> Weak<Inner> {
        Arc::downgrade(&self.inner)
    }

    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    pub fn capabilities(&self) -> Capabilities {
        let mut caps = self.engine.capabilities();
        let has_sink = !self.inner.shutdown.load(Ordering::Acquire)
            && lock(&self.inner.media).audio_sink.is_some();
        caps.private_playback &= has_sink;
        caps
    }

    pub fn has_system_voice(&self) -> bool {
        !self.inner.shutdown.load(Ordering::Acquire)
            && lock(&self.inner.media).system_voice.is_some()
    }

    pub fn register_private_media(
        &self,
        owner: &str,
        audio_sink: Option<Arc<dyn PrivateAudioSink>>,
        system_voice: Option<Arc<dyn SystemVoice>>,
    ) -> Result<MediaLease> {
        if self.inner.shutdown.load(Ordering::Acquire) {
            return Err(Error::new("shutdown", "The voice engine has shut down."));
        }
        let owner = valid_media_owner(owner).ok_or_else(|| {
            Error::new(
                "media_owner",
                "Select a valid client owner identifier before registering private audio.",
            )
        })?;
        if audio_sink.is_none() && system_voice.is_none() {
            return Err(Error::new(
                "media_empty",
                "Register at least one private audio output or system voice capability.",
            ));
        }
        let (token, cancelled, previous_sink) = {
            let mut media = lock(&self.inner.media);
            if self.inner.shutdown.load(Ordering::Acquire) {
                return Err(Error::new("shutdown", "The voice engine has shut down."));
            }
            if let Some(existing) = media.owner.as_deref()
                && existing != owner
            {
                return Err(Error::new(
                    "media_busy",
                    "Another client already owns private Meeting audio output.",
                ));
            }
            let token = media.next_token.checked_add(1).ok_or_else(|| {
                Error::new(
                    "media_exhausted",
                    "Private Meeting audio lease space is exhausted.",
                )
            })?;
            media.cancelled.store(true, Ordering::Release);
            let previous_sink = media.audio_sink.take();
            let cancelled = Arc::new(AtomicBool::new(false));
            media.next_token = token;
            media.token = token;
            media.owner = Some(owner.to_owned());
            media.audio_sink = audio_sink;
            media.system_voice = system_voice;
            media.cancelled = cancelled.clone();
            (token, cancelled, previous_sink)
        };
        if let Some(sink) = previous_sink {
            sink.cancel();
        }
        Ok(MediaLease {
            host: Arc::downgrade(&self.inner),
            owner: owner.to_owned(),
            token,
            cancelled,
            released: false,
        })
    }

    pub fn release_private_media(&self, owner: &str, token: u64) -> bool {
        let Some(owner) = valid_media_owner(owner) else {
            return false;
        };
        if token == 0 {
            return false;
        }
        let (released, sink) = lock(&self.inner.media).clear_matching(token, Some(owner));
        if let Some(sink) = sink {
            sink.cancel();
        }
        released
    }

    pub fn has_active_call(&self) -> bool {
        let snap = self.engine.snapshot();
        snap.call_id.is_some()
            && !matches!(
                snap.state,
                State::Idle | State::Left | State::Failed | State::Shutdown
            )
    }

    pub fn has_active_private_call(&self) -> bool {
        let snap = self.engine.snapshot();
        snap.call_id.is_some()
            && !matches!(
                snap.state,
                State::Idle | State::Left | State::Failed | State::Shutdown
            )
            && (snap.mode == yecho_sdk::Mode::Copilot
                || snap
                    .profile
                    .as_ref()
                    .is_some_and(|p| p.model == "gemini-4-live-translate"))
    }

    pub fn diagnostics(&self) -> YechoDiagnostics {
        let caps = self.engine.capabilities();
        let snap = self.engine.snapshot();
        let shutdown = self.inner.shutdown.load(Ordering::Acquire);
        let (private_playback, system_voice, media_owner) = {
            let media = lock(&self.inner.media);
            if shutdown {
                (false, false, None)
            } else {
                (
                    caps.private_playback && media.audio_sink.is_some(),
                    media.system_voice.is_some(),
                    media.owner.clone(),
                )
            }
        };
        let pending_room = self.pending_room();
        let (meet_configured, discord_configured, helper_dir, matching_outcome) = {
            let cfg = lock(&self.inner.route_config);
            let matching_outcome = (cfg.probed_helper_dir == cfg.configured_helper_dir)
                .then_some(cfg.outcome.as_ref())
                .flatten()
                .cloned();
            (
                cfg.meet_configured,
                cfg.discord_configured,
                cfg.configured_helper_dir.clone(),
                matching_outcome,
            )
        };
        let private_meet_tab = if shutdown {
            RouteDiagnostic {
                available: false,
                status: "shutdown",
                reason: Some("The voice engine has shut down.".to_owned()),
            }
        } else if !caps.tab {
            RouteDiagnostic {
                available: false,
                status: "feature_disabled",
                reason: Some(
                    "Private Meet tab listening is disabled in this SDK build.".to_owned(),
                ),
            }
        } else if !private_playback {
            RouteDiagnostic {
                available: false,
                status: "no_private_output",
                reason: Some(
                    "Private audio output is unavailable until a selected client audio sink is registered."
                        .to_owned(),
                ),
            }
        } else {
            RouteDiagnostic {
                available: true,
                status: "ready",
                reason: None,
            }
        };
        let visible_meet_bot = if shutdown {
            RouteDiagnostic {
                available: false,
                status: "shutdown",
                reason: Some("The voice engine has shut down.".to_owned()),
            }
        } else if !caps.meet {
            RouteDiagnostic {
                available: false,
                status: "feature_disabled",
                reason: Some(
                    "Visible Google Meet bot support is disabled in this SDK build.".to_owned(),
                ),
            }
        } else if pending_room.is_some() {
            RouteDiagnostic {
                available: false,
                status: "pending_room",
                reason: Some(
                    "Confirm departure from the previous room before starting another public attempt."
                        .to_owned(),
                ),
            }
        } else if !meet_configured {
            RouteDiagnostic {
                available: false,
                status: "not_configured",
                reason: Some(
                    "Configure the Meet participant connector before joining a visible Google Meet room."
                        .to_owned(),
                ),
            }
        } else if !self.inner.attendee_token_present() {
            RouteDiagnostic {
                available: false,
                status: "missing_credential",
                reason: Some(
                    "Save a valid private attendee token before joining a visible Google Meet room."
                        .to_owned(),
                ),
            }
        } else {
            RouteDiagnostic {
                available: true,
                status: "ready",
                reason: None,
            }
        };
        let discord_voice = if shutdown {
            RouteDiagnostic {
                available: false,
                status: "shutdown",
                reason: Some("The voice engine has shut down.".to_owned()),
            }
        } else if !caps.discord {
            RouteDiagnostic {
                available: false,
                status: "feature_disabled",
                reason: Some("Discord voice support is disabled in this SDK build.".to_owned()),
            }
        } else if pending_room.is_some() {
            RouteDiagnostic {
                available: false,
                status: "pending_room",
                reason: Some(
                    "Confirm departure from the previous room before starting another public attempt."
                        .to_owned(),
                ),
            }
        } else {
            match discord_helper_status(helper_dir.as_deref()) {
                HelperStatus::RelativePath => RouteDiagnostic {
                    available: false,
                    status: "invalid_helper_path",
                    reason: Some(
                        "Discord voice helper directory must be an absolute path.".to_owned(),
                    ),
                },
                HelperStatus::Missing => RouteDiagnostic {
                    available: false,
                    status: "missing_helper",
                    reason: Some(
                        "Install the verified Discord voice helper beside the application."
                            .to_owned(),
                    ),
                },
                HelperStatus::Present if !discord_configured => RouteDiagnostic {
                    available: false,
                    status: "not_configured",
                    reason: Some(
                        "Configure Discord voice before joining a Discord voice channel."
                            .to_owned(),
                    ),
                },
                HelperStatus::Present => match matching_outcome {
                    Some(Err(reason)) => RouteDiagnostic {
                        available: false,
                        status: "probe_failed",
                        reason: Some(reason),
                    },
                    None => RouteDiagnostic {
                        available: false,
                        status: "present_unprobed",
                        reason: Some(
                            "Discord voice helper is present but has not passed probe verification yet."
                                .to_owned(),
                        ),
                    },
                    Some(Ok(())) if !self.inner.discord_credential_present() => RouteDiagnostic {
                        available: false,
                        status: "missing_credential",
                        reason: Some(
                            "Save a Discord bot token before joining a Discord voice channel."
                                .to_owned(),
                        ),
                    },
                    Some(Ok(())) => RouteDiagnostic {
                        available: true,
                        status: "ready",
                        reason: None,
                    },
                },
            }
        };
        let active = snap.call_id.is_some()
            && !matches!(
                snap.state,
                State::Idle | State::Left | State::Failed | State::Shutdown
            );
        YechoDiagnostics {
            private_meet_tab,
            visible_meet_bot,
            discord_voice,
            private_playback,
            system_voice,
            media_owner,
            pending_room,
            active_call_id: active.then_some(snap.call_id).flatten(),
            active_destination: active
                .then(|| snap.destination.as_ref().map(|t| t.name().to_owned()))
                .flatten(),
            active_mode: active.then_some(snap.mode),
            playback: *lock(&self.inner.playback),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.engine.snapshot()
    }

    pub fn pending_room(&self) -> Option<RoomClaim> {
        lock(&self.inner.persisted).pending_room.clone()
    }

    pub(super) fn participant_guard(&self) -> MutexGuard<'_, ()> {
        lock(&self.inner.room_guard)
    }

    pub fn has_pending_room(&self) -> Result<bool> {
        if self.pending_room().is_some() {
            return Ok(true);
        }
        self.inner.pending_participant_present()
    }

    pub fn resolve_departure(&self, id: &str, confirmed: bool) -> Result<()> {
        self.engine.resolve_departure(id, confirmed)
    }

    pub fn configure(&self, options: Options) -> Result<()> {
        let meet_configured = options.meet.is_some();
        let discord_configured = options.discord.is_some();
        let helper_dir = options.discord.as_ref().and_then(|c| c.helper_dir.clone());
        self.engine.configure(options)?;
        let mut cfg = lock(&self.inner.route_config);
        cfg.meet_configured = meet_configured;
        cfg.discord_configured = discord_configured;
        if cfg.configured_helper_dir != helper_dir || !discord_configured {
            cfg.configured_helper_dir = helper_dir;
            cfg.probed_helper_dir = None;
            cfg.outcome = None;
        }
        Ok(())
    }

    pub fn prepare_route(&self, request: RouteRequest) -> Result<u64> {
        let _serial = lock(&self.inner.prepare_guard);
        if self.inner.shutdown.load(Ordering::Acquire) {
            return Err(Error::new("shutdown", "The voice engine has shut down."));
        }
        if self.has_active_call() {
            return Err(Error::new(
                "busy",
                "Leave the active YEcho voice call before preparing another route.",
            ));
        }
        let validated = validate_route(request)?;
        if matches!(validated.target, Target::Tab) && !self.capabilities().private_playback {
            return Err(Error::new(
                "host_unavailable",
                "Private audio output is unavailable until a selected client audio sink is registered.",
            ));
        }
        if validated.target.public() && self.has_pending_room()? {
            return Err(Error::new(
                "pending_room",
                "Confirm departure from the previous room before preparing another public attempt.",
            ));
        }
        let credentials = self
            .inner
            .credentials
            .as_ref()
            .ok_or_else(opaque_credential_error)?;
        let credential_binding = credentials
            .bind(
                validated.profile.provider.as_str().into(),
                validated.profile.provider.as_str().into(),
                validated.profile.account.as_str().into(),
            )
            .map_err(|_| opaque_credential_error())?;
        live_key(credentials, &credential_binding).ok_or_else(opaque_credential_error)?;
        let binding = CallBinding {
            meeting_id: validated.meeting_id,
            expected_destination: validated.target.name(),
            mode: validated.participation,
            provider: validated.profile.provider.clone(),
            model: validated.profile.model.clone(),
            account: validated.profile.account.clone(),
            language: validated.profile.preferences.language.clone(),
            voice: validated.profile.voice.clone(),
            consent: validated.consent,
            credential_binding: Some(credential_binding),
        };
        self.engine.select(validated.profile)?;
        let token = {
            let mut cache = lock(&self.inner.cache);
            cache.next_token = cache.next_token.wrapping_add(1);
            let token = cache.next_token;
            cache.pending_binding = Some(PendingBinding {
                token,
                generation: None,
                binding,
            });
            token
        };
        let guard = PendingBindingGuard {
            cache: &self.inner.cache,
            token,
            armed: true,
        };
        let generation = self.engine.prepare(validated.target, validated.grant)?;
        {
            let mut cache = lock(&self.inner.cache);
            if let Some(pending) = cache
                .pending_binding
                .as_mut()
                .filter(|pending| pending.token == token)
            {
                pending.generation = Some(generation);
            }
        }
        guard.disarm();
        Ok(generation)
    }

    pub fn check_consent(&self, call_id: &str, scope: ConsentScope) -> Result<()> {
        let state = lock(&self.inner.persisted);
        let record = state.calls.get(call_id).ok_or_else(|| {
            Error::new("yecho_storage", "Call record not found for consent check.")
        })?;
        if record.forgotten {
            return Err(Error::new(
                "yecho_forgotten",
                "This call was deleted and cannot be processed.",
            ));
        }
        record.consent.check(scope, now_ms())
    }

    pub fn call_record(&self, call_id: &str) -> Option<CallRecord> {
        lock(&self.inner.persisted).calls.get(call_id).cloned()
    }

    pub fn event_cursor(&self) -> u64 {
        *lock(&self.inner.event_cursor)
    }

    pub fn cached_partials(&self) -> Vec<Segment> {
        lock(&self.inner.cache).partials.values().cloned().collect()
    }

    pub fn last_outcome(&self) -> Option<(String, Outcome, bool)> {
        lock(&self.inner.cache).last_outcome.clone()
    }

    pub fn poll_events(&self) -> Result<PollSummary> {
        let mut cursor = lock(&self.inner.event_cursor);
        let after = *cursor;
        let batch = self.engine.events(after, EVENT_BATCH_LIMIT);
        let mut summary = PollSummary {
            lagged: batch.lagged,
            cursor: batch.cursor,
            ..PollSummary::default()
        };
        let snapshot = if batch.lagged {
            Some(self.engine.snapshot())
        } else {
            None
        };
        let snapshot_sequence = snapshot.as_ref().map(|snap| snap.sequence);
        {
            let mut cache = lock(&self.inner.cache);
            if let Some(snap) = &snapshot {
                cache.partials.clear();
                cache.last_draft_partial = snap.draft_partial;
                cache.last_outcome = snap
                    .call_id
                    .as_ref()
                    .zip(snap.outcome)
                    .map(|(call_id, outcome)| (call_id.clone(), outcome, snap.persisted));
                summary.draft_partial = snap.draft_partial;
                for segment in &snap.segments {
                    if !segment.finalised {
                        cache.partials.insert(
                            (snap.call_id.clone(), snap.generation, segment.id),
                            segment.clone(),
                        );
                    }
                }
            }
            for event in &batch.items {
                summary.events_processed += 1;
                let after_snapshot =
                    snapshot_sequence.is_none_or(|snap_seq| event.sequence > snap_seq);
                match &event.kind {
                    EventKind::Transcript { segment } => {
                        if segment.finalised {
                            summary.finals_seen += 1;
                            if after_snapshot {
                                cache.partials.remove(&(
                                    event.call_id.clone(),
                                    event.generation,
                                    segment.id,
                                ));
                            }
                        } else {
                            summary.partials_seen += 1;
                            if after_snapshot {
                                cache.partials.insert(
                                    (event.call_id.clone(), event.generation, segment.id),
                                    segment.clone(),
                                );
                            }
                        }
                    }
                    EventKind::Review { .. } => {
                        if after_snapshot {
                            cache.last_draft_partial = false;
                        }
                    }
                    EventKind::Complete { outcome, persisted } => {
                        summary.completions_seen += 1;
                        if after_snapshot {
                            cache.last_draft_partial = false;
                            cache.partials.retain(|(id, generation, _), _| {
                                !(id == &event.call_id && *generation == event.generation)
                            });
                            if let Some(call_id) = &event.call_id {
                                cache.last_outcome = Some((call_id.clone(), *outcome, *persisted));
                            }
                        }
                        if cache
                            .pending_binding
                            .as_ref()
                            .is_some_and(|pending| pending.generation == Some(event.generation))
                        {
                            cache.pending_binding = None;
                        }
                    }
                    EventKind::Forgotten { call_id } => {
                        summary.forgotten_calls.push(call_id.clone());
                        if after_snapshot && event.call_id.is_none() {
                            cache.last_draft_partial = false;
                        }
                        cache
                            .partials
                            .retain(|(id, _, _), _| id.as_deref() != Some(call_id.as_str()));
                        cache.call_bindings.remove(call_id);
                        if event.call_id.is_none()
                            && cache
                                .pending_binding
                                .as_ref()
                                .is_some_and(|pending| pending.generation == Some(event.generation))
                        {
                            cache.pending_binding = None;
                        }
                        if cache
                            .last_outcome
                            .as_ref()
                            .is_some_and(|(id, _, _)| id == call_id)
                        {
                            cache.last_outcome = None;
                        }
                    }
                    _ => {}
                }
            }
            summary.draft_partial = cache.last_draft_partial;
        }
        if batch.cursor > after {
            self.engine.acknowledge(batch.cursor)?;
            *cursor = batch.cursor;
        }
        Ok(summary)
    }

    pub fn authorize_recap(
        &self,
        call_id: &str,
        provider: &str,
        account: &str,
    ) -> Result<AuthorizedRecap> {
        let mut state = lock(&self.inner.persisted);
        let mut next = state.clone();
        let record = next.calls.get_mut(call_id).ok_or_else(|| {
            Error::new(
                "recap_permission",
                "There is no saved call record to authorize a recap.",
            )
        })?;
        if record.forgotten {
            return Err(Error::new(
                "yecho_forgotten",
                "This call was deleted and cannot be recapped.",
            ));
        }
        if record.ended_ms.is_none() {
            return Err(Error::new(
                "busy",
                "Wait until the call finishes before requesting a recap.",
            ));
        }
        if record.recap_reserved {
            return Err(Error::new(
                "recap_reserved",
                "A recap for this call was already reserved and cannot be resubmitted.",
            ));
        }
        record.consent.check(ConsentScope::Recap, now_ms())?;
        if record.provider != provider || record.account != account {
            return Err(Error::new(
                "recap_route",
                "Speakers allowed a recap only with the provider account used in this call.",
            ));
        }
        self.inner.check_binding_current(call_id)?;
        let speakers = record.finalized_speakers();
        let until_ms =
            RecapConsent::authorize(&record.recap_consents, &speakers, provider, account)?;
        let segments: Vec<StoredSegment> = record
            .final_segments
            .iter()
            .filter(|segment| segment.finalised && !segment.exclude_from_recap)
            .cloned()
            .collect();
        record.recap_reserved = true;
        self.inner.save_locked(&mut next)?;
        *state = next;
        Ok(AuthorizedRecap {
            call_id: call_id.to_owned(),
            until_ms,
            segments,
        })
    }

    pub fn forget_call(&self, call_id: &str) -> Result<()> {
        let snap_before = self.engine.snapshot();
        self.engine.forget(call_id)?;
        {
            let mut state = lock(&self.inner.persisted);
            if let Some(existing) = state.calls.get(call_id)
                && !existing.forgotten
            {
                let mut next = state.clone();
                if let Some(record) = next.calls.get_mut(call_id) {
                    record.scrub_content();
                }
                self.inner.save_locked(&mut next)?;
                *state = next;
            }
        }
        let mut cache = lock(&self.inner.cache);
        cache
            .partials
            .retain(|(id, _, _), _| id.as_deref() != Some(call_id));
        cache.call_bindings.remove(call_id);
        if cache
            .last_outcome
            .as_ref()
            .is_some_and(|(id, _, _)| id == call_id)
        {
            cache.last_outcome = None;
        }
        if snap_before.call_id.as_deref() == Some(call_id) {
            cache.last_draft_partial = false;
            if cache
                .pending_binding
                .as_ref()
                .is_some_and(|pending| pending.generation == Some(snap_before.generation))
            {
                cache.pending_binding = None;
            }
        }
        Ok(())
    }

    pub(super) fn forget_missing_meetings(&self) -> Result<()> {
        let linked: Vec<_> = lock(&self.inner.persisted)
            .calls
            .values()
            .filter(|record| !record.forgotten)
            .filter_map(|record| Some((record.id.clone(), record.meeting_id.clone()?)))
            .collect();
        for (call, meeting) in linked {
            let row = self.inner.database.get_meeting(&meeting).map_err(|_| {
                Error::new(
                    "yecho_storage",
                    "Unable to verify retained meeting identity.",
                )
            })?;
            if row.is_none() {
                self.forget_call(&call)?;
            }
        }
        Ok(())
    }

    pub fn forget_meeting(&self, meeting_id: &str) -> Result<Vec<String>> {
        let call_ids: Vec<String> = lock(&self.inner.persisted)
            .calls
            .iter()
            .filter(|(_, record)| {
                record.meeting_id.as_deref() == Some(meeting_id) && !record.forgotten
            })
            .map(|(id, _)| id.clone())
            .collect();
        let mut forgotten = Vec::new();
        for call_id in call_ids {
            self.forget_call(&call_id)?;
            forgotten.push(call_id);
        }
        Ok(forgotten)
    }

    pub fn playback_stats(&self) -> PlaybackStats {
        *lock(&self.inner.playback)
    }

    pub fn probe_discord(&self, config: &discord::Config) -> Result<()> {
        let result = discord::probe(config);
        let mut cfg = lock(&self.inner.route_config);
        if cfg.configured_helper_dir == config.helper_dir {
            cfg.probed_helper_dir = config.helper_dir.clone();
            cfg.outcome = Some(result.map_err(|err| err.message.to_owned()));
        }
        result
    }

    pub fn preflight_meet(&self, config: &meet::Config, target: &Target) -> Result<()> {
        meet::preflight(config, target)
    }

    pub fn shutdown(&self) -> Result<()> {
        self.inner.shutdown.store(true, Ordering::Release);
        let sink = {
            let mut media = lock(&self.inner.media);
            media.cancelled.store(true, Ordering::Release);
            media.owner = None;
            media.system_voice = None;
            media.token = 0;
            media.audio_sink.take()
        };
        if let Some(sink) = sink {
            sink.cancel();
        }
        let result = self.engine.shutdown();
        let _ = self.poll_events();
        lock(&self.inner.cache).pending_binding = None;
        result
    }

    pub fn state_path(directory: &Path) -> PathBuf {
        directory.join(state::STATE_FILE)
    }
}

enum HelperStatus {
    RelativePath,
    Missing,
    Present,
}

fn discord_helper_status(configured: Option<&Path>) -> HelperStatus {
    let path = match configured {
        Some(path) if path.is_absolute() => path.to_path_buf(),
        Some(_) => return HelperStatus::RelativePath,
        None => {
            let Ok(exe) = std::env::current_exe() else {
                return HelperStatus::Missing;
            };
            let sibling = exe.with_file_name("discord-voice");
            #[cfg(target_os = "macos")]
            {
                if let Some(app) = exe.ancestors().nth(3)
                    && app.extension().is_some_and(|ext| ext == "app")
                    && exe
                        .parent()
                        .is_some_and(|parent| parent == app.join("Contents/MacOS").as_path())
                    && sibling
                        .symlink_metadata()
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                {
                    app.join("Contents/Resources/discord-voice")
                } else {
                    sibling
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                sibling
            }
        }
    };
    if !std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
        return HelperStatus::Missing;
    }
    let required = [
        DISCORD_NODE,
        "SHA256SUMS.json",
        "src/cli.ts",
        "package.json",
    ];
    if required
        .iter()
        .all(|entry| std::fs::symlink_metadata(path.join(entry)).is_ok_and(|meta| meta.is_file()))
    {
        HelperStatus::Present
    } else {
        HelperStatus::Missing
    }
}
