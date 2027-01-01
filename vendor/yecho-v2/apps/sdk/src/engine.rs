use crate::{
    events::Delivery,
    pipeline::{self, Input, Request, Work},
    recap::Speakers,
    *,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use yecho_core::{
    diagnostics::{Diagnostics, DiagnosticsSnapshot},
    safe_text,
};

pub(crate) fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) struct Session {
    pub id: String,
    pub generation: u64,
    pub profile: Profile,
    pub target: Target,
    pub options: Options,
    pub grant: Grant,
    pub stop: Cancellation,
    pub claimed: AtomicBool,
    pub speakers: Arc<Mutex<Speakers>>,
}

impl Session {
    pub fn claim(&self) -> RoomClaim {
        RoomClaim {
            id: self.id.clone(),
            destination: self.target.name().into(),
        }
    }
    pub fn valid(&self) -> Result<()> {
        self.stop.check()?;
        if self.profile.expires_at_ms.is_some_and(|e| e <= now_ms()) {
            return Err(EXPIRED);
        }
        Ok(())
    }
}

pub(crate) struct Output {
    pub pcm: Vec<i16>,
    pub offset: usize,
    pub due: Instant,
    pub started: Instant,
    pub cancel: Cancellation,
}

#[derive(Default)]
pub(crate) struct Inner {
    pub view: Snapshot,
    pub active: Option<Arc<Session>>,
    pub input: Option<SyncSender<Input>>,
    pub work: Option<SyncSender<Work>>,
    pub recognizer: Cancellation,
    pub voice: Cancellation,
    pub preview: Option<Cancellation>,
    pub output: Option<Output>,
    pub input_epoch: u64,
    pub voice_epoch: u64,
    pub last_input: Option<Instant>,
    pub leave_reason: Option<&'static str>,
    pub unsettled: u64,
    pub unsaved: bool,
    pub last_error: Option<Error>,
    pub processing: bool,
    pub closing: bool,
    pub events: Delivery,
    config_epoch: u64,
    pub diagnostics: Diagnostics,
    pub stop_playback: Option<Instant>,
    pub withdrawn: BTreeMap<String, Instant>,
    pub saving_since: BTreeMap<String, Instant>,
    pub draft_speaker: Option<String>,
}

impl Inner {
    pub fn emit(&mut self, kind: EventKind) {
        self.view.sequence += 1;
        self.events.push(Event {
            sequence: self.view.sequence,
            generation: self.view.generation,
            call_id: self.view.call_id.clone(),
            kind,
        });
    }
    pub fn state(&mut self, state: State) {
        self.view.state = state;
        self.emit(EventKind::State {
            state,
            destination: self.view.destination.as_ref().map(Target::name),
            mode: self.view.mode,
        });
    }
    pub fn controls(&mut self) {
        self.emit(EventKind::Controls {
            listening: self.view.listening,
            muted: self.view.muted,
            takeover: self.view.takeover,
            host_muted: self.view.host_muted,
        });
    }
    pub fn health(&mut self) {
        self.emit(EventKind::Health {
            media: self.view.media,
            encrypted: self.view.encrypted,
            stopping: self.view.stopping,
            speaking: self.view.speaking,
            previewing: self.view.previewing,
            dropped_frames: self.view.dropped_frames,
        });
    }
    pub fn issue(&mut self, err: Error) {
        self.view.issue = Some(err.message);
        self.emit(EventKind::Issue {
            code: err.code,
            message: err.message,
        });
    }
    pub fn clear_input(&mut self) {
        self.recognizer.cancel();
        self.recognizer = self.ticket();
        self.input_epoch += 1;
        self.view.input_level = 0.0;
        self.view.segments.retain(|s| s.finalised);
    }
    /// A recap change can repeat a saving grant without starting a new interval.
    pub fn saving(&mut self, speaker: String, granted: bool) {
        if granted {
            self.saving_since
                .entry(speaker)
                .or_insert_with(Instant::now);
        } else {
            self.saving_since.remove(&speaker);
        }
        self.view.saving = self.saving_since.keys().cloned().collect();
    }
    /// End one speaker's translation session and text without stopping the others.
    pub fn withdraw(&mut self, speaker: &str) {
        self.withdrawn.insert(speaker.into(), Instant::now());
        if self.view.previewing && self.preview.is_none() && self.stop_playback.is_none() {
            self.stop_playback = Some(Instant::now());
        }
        self.view
            .segments
            .retain(|s| s.finalised || s.speaker.as_deref() != Some(speaker));
        if self.draft_speaker.as_deref() == Some(speaker) {
            self.view.draft = None;
            self.view.draft_partial = false;
            self.draft_speaker = None;
        }
    }
    fn ticket(&self) -> Cancellation {
        self.active
            .as_ref()
            .map(|session| session.stop.ticket())
            .unwrap_or_default()
    }
    pub fn dropped(&mut self, n: u64) {
        self.view.dropped_frames = self.view.dropped_frames.saturating_add(n);
        self.diagnostics.record_dropped_packets(n);
    }
    pub fn missed(&mut self) {
        if self
            .active
            .as_ref()
            .is_some_and(|session| session.profile.provider != "system")
        {
            self.unsettled += 1;
        }
    }
    pub fn lost(&mut self, pcm: &[i16]) {
        self.dropped(1);
        if level(pcm) >= AUDIBLE {
            self.missed();
        }
    }
    pub fn cancel_preview(&mut self) {
        if let Some(preview) = &self.preview {
            preview.cancel();
        }
        if self.view.previewing && self.stop_playback.is_none() {
            self.stop_playback = Some(Instant::now());
        }
    }
    pub fn cut(&mut self) {
        if self.view.previewing && self.preview.is_none() && self.stop_playback.is_none() {
            self.stop_playback = Some(Instant::now());
        }
        if self.view.speaking || self.output.is_some() {
            self.view.stopping = true;
        }
        self.voice.cancel();
        self.voice = self.ticket();
        self.voice_epoch += 1;
        self.output = None;
        self.processing = false;
        self.view.speaking = false;
        self.view.output_level = 0.0;
        self.view.draft = None;
        self.view.draft_partial = false;
        self.draft_speaker = None;
        self.view.review_id = None;
    }
    pub fn public(&self) -> bool {
        self.view.destination.as_ref().is_some_and(Target::public)
            && self.view.state == State::Ready
            && self.view.mode != Mode::Copilot
            && (!matches!(self.view.destination, Some(Target::Discord { .. }))
                || (self.view.encrypted && !self.view.consented.is_empty()))
            && !self.voice.cancelled()
            && !self.view.muted
            && !self.view.stopping
            && !self.view.host_muted
            && !self.view.takeover
            && self.active.as_ref().is_some_and(|s| s.valid().is_ok())
    }
    pub fn draft(&mut self, text: String, reviewable: bool) -> u64 {
        let id = self.view.sequence + 1;
        self.view.draft = Some(text.clone());
        self.view.draft_partial = false;
        self.draft_speaker = None;
        self.view.review_id = reviewable.then_some(id);
        self.emit(EventKind::Review {
            review_id: id,
            text,
        });
        id
    }
    pub fn transcript(&mut self, segment: Segment) -> Result<()> {
        if segment.finalised && !self.events.room() {
            return Err(FULL);
        }
        if let Some(current) = self.view.segments.iter_mut().find(|s| s.id == segment.id) {
            if current.finalised {
                return Err(Error::new(
                    "already_final",
                    "The segment has already been finalized.",
                ));
            }
            *current = segment.clone();
        } else {
            if self.view.segments.len() >= 160 {
                self.view.segments.remove(0);
            }
            self.view.segments.push(segment.clone());
        }
        self.emit(EventKind::Transcript { segment });
        Ok(())
    }
    fn available(&self) -> Result<()> {
        if self.closing || self.view.state == State::Shutdown {
            return Err(CLOSED);
        }
        if self.active.is_some() || self.preview.is_some() {
            return Err(BUSY);
        }
        Ok(())
    }
    pub fn session(&self, generation: u64) -> Result<&Session> {
        let call = self
            .active
            .as_deref()
            .filter(|s| s.generation == generation)
            .ok_or(STALE)?;
        call.valid()?;
        Ok(call)
    }
    pub fn submit(&mut self, request: Request) -> Result<()> {
        let work = Work {
            request,
            cancel: self.voice.clone(),
            started: Instant::now(),
        };
        self.work
            .as_ref()
            .ok_or(NOT_READY)?
            .try_send(work)
            .map_err(|_| Error::new("speech_queue", "A speech request is already waiting."))?;
        self.processing = true;
        Ok(())
    }
}

pub(crate) struct Shared {
    pub inner: Mutex<Inner>,
    pub host: Option<Arc<dyn Host>>,
}
impl Shared {
    pub fn host(&self) -> Result<&dyn Host> {
        self.host.as_deref().ok_or(NO_HOST)
    }
    pub fn resolve(&self, provider: &str, account: &str, cancel: &Cancellation) -> Result<Secret> {
        let host = self.host.clone().ok_or(NO_HOST)?;
        let (provider, account) = (provider.to_owned(), account.to_owned());
        attempt::run(|| cancel.check(), move || host.resolve(&provider, &account))?
    }
    pub fn finish(&self, call: &Session, result: Result<()>, begun: bool) {
        let unresolved = if call.claimed.swap(false, Ordering::AcqRel) {
            match result {
                Err(err) if matches!(err.code, "meet_departure" | "discord_leave" | "worker") => {
                    Some(err)
                }
                _ => self
                    .host()
                    .and_then(|host| host.release_room(&call.id))
                    .err()
                    .map(|_| PENDING_ROOM),
            }
        } else {
            None
        };
        let (mut outcome, mut failure) = {
            let d = lock(&self.inner);
            if d.view.generation != call.generation || d.active.is_none() {
                return;
            }
            let explicit = d.leave_reason.unwrap_or("left");
            let failure = unresolved.or(d.last_error).or_else(|| result.err());
            let reason = failure.map_or(explicit, |err| err.code);
            let ending = if d.unsaved {
                Ending::Unsaved
            } else if failure.is_some_and(|err| err != EXPIRED) {
                Ending::Failed
            } else if reason == "left" {
                Ending::Completed
            } else {
                Ending::Stopped
            };
            let heard = match result {
                Ok(()) => explicit != "track_lost",
                Err(err) => matches!(err.code, "expired" | "meet_departure" | "discord_leave"),
            };
            let outcome = Outcome {
                ending,
                reason,
                complete: heard && d.unsettled == 0,
            };
            (outcome, failure)
        };
        let retained = begun && call.grant.retain;
        let stored = if retained {
            self.host()
                .and_then(|h| h.finish(&call.id, now_ms(), &outcome))
        } else {
            Ok(())
        };
        if let Err(err) = stored {
            outcome.ending = Ending::Unsaved;
            if failure.is_none() {
                outcome.reason = err.code;
                failure = Some(err);
            }
        }
        let consents = lock(&call.speakers).consents(&call.profile.provider, &call.profile.account);
        let evidence = if retained && stored.is_ok() && !consents.is_empty() {
            self.host()
                .and_then(|h| h.recap_consent(&call.id, &consents))
        } else {
            Ok(())
        };
        let mut d = lock(&self.inner);
        if d.view.generation != call.generation || d.active.is_none() {
            return;
        }
        let persisted = retained && stored.is_ok() && !d.unsaved;
        d.leave_reason = None;
        d.cancel_preview();
        d.cut();
        d.clear_input();
        d.view.listening = false;
        d.view.media = false;
        d.view.muted = true;
        d.view.takeover = false;
        d.view.host_muted = false;
        d.view.encrypted = false;
        d.view.stopping = false;
        if unresolved.is_some() {
            d.view.pending_room = Some(call.claim());
        }
        d.view.consented.clear();
        d.saving_since.clear();
        d.view.saving.clear();
        d.view.destination = None;
        d.view.expires_at_ms = None;
        d.active = None;
        d.input = None;
        d.work = None;
        d.last_error = failure;
        d.view.reason = Some(outcome.reason);
        d.view.outcome = Some(outcome);
        d.view.persisted = persisted;
        if let Some(err) = failure.or(evidence.err()) {
            d.issue(err);
        }
        d.state(if failure.is_some() {
            State::Failed
        } else {
            State::Left
        });
        d.emit(EventKind::Complete { outcome, persisted });
    }
}

#[derive(Default)]
struct Workers {
    call: Option<JoinHandle<()>>,
    preview: Option<JoinHandle<()>>,
}
fn collect(slot: &mut Option<JoinHandle<()>>) -> Result<()> {
    if let Some(worker) = slot.take() {
        worker
            .join()
            .map_err(|_| Error::new("worker", "A voice worker stopped unexpectedly."))?;
    }
    Ok(())
}

pub struct Engine {
    pub(crate) shared: Arc<Shared>,
    workers: Mutex<Workers>,
    options: Mutex<Options>,
}
impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}
impl Engine {
    pub fn new() -> Self {
        Self::build(None)
    }
    pub fn with_host(host: Arc<dyn Host>) -> Self {
        Self::build(Some(host))
    }
    fn build(host: Option<Arc<dyn Host>>) -> Self {
        Self {
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner {
                    view: Snapshot {
                        addressed_only: true,
                        ..Snapshot::default()
                    },
                    ..Inner::default()
                }),
                host,
            }),
            workers: Mutex::default(),
            options: Mutex::default(),
        }
    }
    pub fn configure(&self, options: Options) -> Result<()> {
        let _operation = lock(&self.workers);
        let stored = self
            .shared
            .host
            .as_ref()
            .map(|h| h.pending_room())
            .transpose()?
            .flatten();
        let mut d = lock(&self.shared.inner);
        d.available()?;
        if let Some(claim) = stored {
            d.view.pending_room = Some(claim);
        }
        d.config_epoch += 1;
        *lock(&self.options) = options;
        Ok(())
    }
    pub fn resolve_departure(&self, id: &str, confirmed: bool) -> Result<()> {
        let _operation = lock(&self.workers);
        let claim = {
            let d = lock(&self.shared.inner);
            d.available()?;
            d.view
                .pending_room
                .clone()
                .filter(|claim| claim.id == id)
                .ok_or(STALE)?
        };
        if !confirmed {
            if claim.destination != "meet" {
                return Err(PENDING_ROOM);
            }
            #[cfg(feature = "meet")]
            {
                let config = lock(&self.options).meet.clone().ok_or(NO_HOST)?;
                let key = self.shared.host()?.resolve("attendee", "default")?;
                meet::reconcile(&config, &key, id)?;
            }
            #[cfg(not(feature = "meet"))]
            return Err(PENDING_ROOM);
        }
        self.shared.host()?.release_room(id)?;
        let mut d = lock(&self.shared.inner);
        if d.view.pending_room.as_ref() != Some(&claim) {
            return Err(STALE);
        }
        d.view.pending_room = None;
        if d.view.call_id.as_deref() == Some(id) {
            d.view.issue = None;
        }
        Ok(())
    }
    pub fn forget(&self, call_id: &str) -> Result<()> {
        let mut d = lock(&self.shared.inner);
        if d.active.as_ref().is_some_and(|call| call.id == call_id) {
            return Err(BUSY);
        }
        d.events.forget(call_id);
        if d.view.call_id.as_deref() == Some(call_id) {
            if d.view.state != State::Shutdown {
                d.view.state = State::Idle;
            }
            d.view.call_id = None;
            d.view.segments.clear();
            d.view.retain = false;
            d.view.issue = None;
            d.view.reason = None;
            d.view.outcome = None;
            d.view.persisted = false;
            d.view.dropped_frames = 0;
            d.view.queue_age_ms = 0;
            d.last_error = None;
        }
        d.emit(EventKind::Forgotten {
            call_id: call_id.into(),
        });
        Ok(())
    }
    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            meet: cfg!(feature = "meet"),
            discord: cfg!(feature = "discord"),
            tab: cfg!(feature = "meet"),
            private_playback: self.shared.host.is_some(),
        }
    }
    fn expire_preparation(&self) {
        let expired = {
            let d = lock(&self.shared.inner);
            d.active
                .as_ref()
                .filter(|s| d.view.state == State::Prepared && s.stop.cancelled())
                .cloned()
        };
        if let Some(s) = expired {
            self.shared.finish(&s, Err(EXPIRED), false);
        }
    }
    pub fn diagnostics(&self) -> DiagnosticsSnapshot {
        lock(&self.shared.inner).diagnostics.snapshot()
    }
    pub fn snapshot(&self) -> Snapshot {
        self.expire_preparation();
        let d = lock(&self.shared.inner);
        let mut view = d.view.clone();
        if d.last_input
            .is_none_or(|t| t.elapsed() > Duration::from_millis(250))
        {
            view.input_level = 0.0;
        }
        view
    }
    pub fn events(&self, after: u64, limit: usize) -> Batch {
        lock(&self.shared.inner).events.read(after, limit)
    }
    pub fn acknowledge(&self, through: u64) -> Result<()> {
        let mut d = lock(&self.shared.inner);
        if through > d.view.sequence {
            return Err(Error::new("cursor", "Cannot acknowledge a future event."));
        }
        d.events.acknowledge(through);
        Ok(())
    }
    pub fn select(&self, profile: Profile) -> Result<()> {
        profile.validate()?;
        let mut d = lock(&self.shared.inner);
        d.available()?;
        d.view.profile = Some(profile);
        Ok(())
    }
    fn check(&self, target: &Target, profile: &Profile, options: &Options) -> Result<()> {
        profile.validate()?;
        if profile.provider == "system" && !matches!(target, Target::Rehearsal) {
            return Err(Error::new(
                "local_voice",
                "Choose a cloud speech and transcription profile for a room or shared tab.",
            ));
        }
        if profile.provider != "system" {
            provider::routes(profile)?;
            self.shared
                .host()?
                .resolve(&profile.provider, &profile.account)?;
        }
        pipeline::check_transport(&self.shared, target, options, profile)
    }
    pub fn preflight(&self, target: &Target) -> Result<()> {
        let profile = self.snapshot().profile.ok_or(NO_PROFILE)?;
        let options = lock(&self.options).clone();
        self.check(target, &profile, &options)
    }
    pub fn check_service(&self, target: &Target, cancel: &Cancellation) -> Result<()> {
        let profile = self.snapshot().profile.ok_or(NO_PROFILE)?;
        let options = lock(&self.options).clone();
        self.check(target, &profile, &options)?;
        cancel.check()?;
        if profile.provider != "system" {
            let key = self
                .shared
                .host()?
                .resolve(&profile.provider, &profile.account)?;
            provider::preflight(&profile, &key, cancel)?;
        }
        #[cfg(feature = "meet")]
        if matches!(target, Target::Meet { .. }) {
            let key = self.shared.host()?.resolve("attendee", "default")?;
            meet::check_service(options.meet.as_ref().ok_or(NO_HOST)?, target, &key, cancel)?;
        }
        #[cfg(feature = "discord")]
        if let Target::Discord {
            guild_id,
            channel_id,
        } = target
        {
            let key = self.shared.host()?.resolve("discord", "default")?;
            let channels = discord::channels(
                options.discord.as_ref().ok_or(NO_HOST)?,
                guild_id,
                &key,
                cancel,
            )?;
            if !channels.iter().any(|c| c.id == *channel_id) {
                return Err(Error::new("channel", "This voice channel is unavailable."));
            }
        }
        Ok(())
    }
    pub fn prepare(&self, target: Target, mut grant: Grant) -> Result<u64> {
        self.expire_preparation();
        let (mut profile, options, config_epoch) = {
            let d = lock(&self.shared.inner);
            d.available()?;
            if target.public() && d.view.pending_room.is_some() {
                return Err(PENDING_ROOM);
            }
            if !d.events.room() {
                return Err(FULL);
            }
            (
                d.view.profile.clone().ok_or(NO_PROFILE)?,
                lock(&self.options).clone(),
                d.config_epoch,
            )
        };
        if grant.expires_at_ms <= now_ms()
            || grant.expires_at_ms > now_ms().saturating_add(86_400_000)
        {
            return Err(EXPIRED);
        }
        if (profile.provider != "system" && !grant.provider_permission)
            || (!matches!(target, Target::Rehearsal) && !grant.reviewed)
            || (!target.public() && grant.mode != Mode::Copilot)
            || (!grant.reviewed_context.is_empty()
                && (!grant.reviewed || !safe_text(&grant.reviewed_context, 1000)))
        {
            return Err(Error::new(
                "permission",
                "Review the public context and grant processing permission for this destination.",
            ));
        }
        if profile.model == "gemini-4-live-translate" && grant.mode != Mode::Copilot {
            return Err(Error::new(
                "private_translation",
                "Live audio translation is private. Choose Copilot or a speech profile.",
            ));
        }
        if grant.retain && self.shared.host.is_none() {
            return Err(NO_HOST);
        }
        self.check(&target, &profile, &options)?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random)
            .map_err(|_| Error::new("random", "Secure call identifiers are unavailable."))?;
        let id = to_hex(&random);
        let mut d = lock(&self.shared.inner);
        d.available()?;
        if d.view.profile.as_ref() != Some(&profile)
            || d.config_epoch != config_epoch
            || target.public() && d.view.pending_room.is_some()
            || !d.events.room()
        {
            return Err(BUSY);
        }
        let generation = d.view.generation.checked_add(1).ok_or(CLOSED)?;
        if let Some(expiry) = profile.expires_at_ms {
            grant.expires_at_ms = grant.expires_at_ms.min(expiry);
        }
        if grant.expires_at_ms <= now_ms() {
            return Err(EXPIRED);
        }
        grant.addressed_only |= grant.mode != Mode::Participant;
        let expiry = grant.expires_at_ms;
        let translating = grant.mode == Mode::Copilot && profile.model == provider::LIVE_TRANSLATE;
        profile.preferences.behavior = grant.mode.name().into();
        let call = Arc::new(Session {
            id: id.clone(),
            generation,
            target: target.clone(),
            profile,
            options,
            stop: Cancellation::for_call(&target, expiry, &id, translating),
            claimed: AtomicBool::new(false),
            speakers: Arc::default(),
            grant,
        });
        d.view = Snapshot {
            generation,
            sequence: d.view.sequence,
            call_id: Some(id),
            destination: Some(target),
            profile: d.view.profile.take(),
            pending_room: d.view.pending_room.take(),
            mode: call.grant.mode,
            addressed_only: call.grant.addressed_only,
            muted: call.grant.mode == Mode::Copilot,
            retain: call.grant.retain,
            expires_at_ms: Some(expiry),
            ..Snapshot::default()
        };
        d.active = Some(call);
        d.leave_reason = None;
        d.unsettled = 0;
        d.withdrawn.clear();
        d.saving_since.clear();
        d.unsaved = false;
        d.last_error = None;
        d.last_input = None;
        d.diagnostics = Diagnostics::default();
        d.stop_playback = None;
        d.clear_input();
        d.cut();
        d.state(State::Prepared);
        Ok(generation)
    }
    pub fn join(&self, generation: u64) -> Result<()> {
        let mut workers = lock(&self.workers);
        let (tx, rx) = sync_channel(32);
        let (jobs, work) = sync_channel(2);
        let session = {
            let mut d = lock(&self.shared.inner);
            d.session(generation)?;
            if d.view.state != State::Prepared {
                return Err(BUSY);
            }
            d.state(State::Connecting);
            d.input = Some(tx);
            d.work = Some(jobs);
            d.active.clone().ok_or(STALE)?
        };
        collect(&mut workers.call)?;
        if session.grant.retain
            && let Err(err) = self
                .shared
                .host()
                .and_then(|h| h.begin_call(&session.id, session.target.name(), now_ms()))
        {
            lock(&self.shared.inner).unsaved = true;
            self.shared.finish(&session, Err(err), false);
            return Err(err);
        }
        if !session.target.public() {
            let mut d = lock(&self.shared.inner);
            if !session.stop.cancelled() {
                d.view.listening = matches!(session.target, Target::Tab);
                d.state(State::Ready);
                d.controls();
            }
        }
        let shared = self.shared.clone();
        let running = session.clone();
        let worker = thread::Builder::new()
            .name("yecho-call".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pipeline::run(&shared, &running, rx, work)
                }))
                .unwrap_or(Err(Error::new(
                    "worker",
                    "Voice processing stopped unexpectedly.",
                )));
                shared.finish(&running, outcome, true);
            });
        match worker {
            Ok(handle) => {
                workers.call = Some(handle);
                Ok(())
            }
            Err(_) => {
                let err = Error::new("worker", "Unable to start voice processing.");
                self.shared.finish(&session, Err(err), true);
                Err(err)
            }
        }
    }
    pub fn capture(&self, generation: u64, pcm: &[i16]) -> Result<()> {
        let mut d = lock(&self.shared.inner);
        if d.session(generation)?.target.public()
            || d.view.state != State::Ready
            || !d.view.listening
            || pcm.is_empty()
            || pcm.len() > INPUT_HZ as usize
        {
            return Err(Error::new(
                "capture",
                "Select a live private input or tab before sending audio.",
            ));
        }
        let block = Input {
            reply: d.voice.clone(),
            epoch: d.input_epoch,
            speaker: None,
            pcm: pcm.to_vec(),
            at: Instant::now(),
            finish: false,
        };
        if d.input.as_ref().ok_or(NOT_READY)?.try_send(block).is_err() {
            d.lost(pcm);
            return Err(Error::new(
                "input_full",
                "An audio frame was dropped. Reduce the input rate.",
            ));
        }
        d.view.input_level = level(pcm);
        d.last_input = Some(Instant::now());
        if !d.view.media {
            d.view.media = true;
            d.health();
        }
        Ok(())
    }
    pub fn input_failed(&self, generation: u64, error: Error) {
        let mut d = lock(&self.shared.inner);
        if d.session(generation).is_ok() {
            d.view.listening = false;
            d.view.media = false;
            d.clear_input();
            d.cut();
            d.controls();
            d.issue(error);
        }
    }
    pub fn finish_input(&self, generation: u64) -> Result<()> {
        let mut d = lock(&self.shared.inner);
        if !matches!(d.session(generation)?.target, Target::Rehearsal) || !d.view.listening {
            return Err(NOT_READY);
        }
        let end = Input {
            reply: d.voice.clone(),
            epoch: d.input_epoch,
            speaker: None,
            pcm: vec![],
            at: Instant::now(),
            finish: true,
        };
        d.view.listening = false;
        d.view.input_level = 0.0;
        d.controls();
        d.input
            .as_ref()
            .ok_or(NOT_READY)?
            .try_send(end)
            .map_err(|_| Error::new("input_full", "The final microphone frame was not accepted."))
    }
    pub fn review(&self, generation: u64, text: &str) -> Result<u64> {
        let mut d = lock(&self.shared.inner);
        d.session(generation)?;
        if !d.public() {
            return Err(NOT_READY);
        }
        if !safe_text(text, 2000) {
            return Err(INVALID_TEXT);
        }
        d.cut();
        Ok(d.draft(text.into(), true))
    }
    pub fn approve(&self, generation: u64, review_id: u64, text: &str) -> Result<()> {
        let mut d = lock(&self.shared.inner);
        d.session(generation)?;
        if !d.public()
            || d.view.review_id != Some(review_id)
            || d.view.draft.as_deref() != Some(text)
        {
            return Err(Error::new(
                "review_mismatch",
                "Review this exact message in the current room before speaking.",
            ));
        }
        d.submit(Request::Exact(text.to_owned()))?;
        d.view.review_id = None;
        d.view.draft = None;
        Ok(())
    }
    pub fn mute(&self, generation: u64, enabled: bool) -> Result<()> {
        let mut d = lock(&self.shared.inner);
        d.session(generation)?;
        if enabled != d.view.muted && d.view.mode != Mode::Copilot {
            d.cut();
        }
        d.view.muted = enabled || d.view.mode == Mode::Copilot;
        d.controls();
        Ok(())
    }
    pub fn listen(&self, generation: u64, enabled: bool) -> Result<()> {
        let mut d = lock(&self.shared.inner);
        d.session(generation)?;
        if d.view.state != State::Ready {
            return Err(NOT_READY);
        }
        if !enabled {
            d.clear_input();
            d.cut();
        }
        d.view.listening = enabled;
        d.controls();
        Ok(())
    }
    pub fn takeover(&self, generation: u64, enabled: bool) -> Result<()> {
        let mut d = lock(&self.shared.inner);
        d.session(generation)?;
        if enabled != d.view.takeover {
            d.cut();
        }
        d.view.takeover = enabled;
        d.controls();
        Ok(())
    }
    pub fn interrupt(&self) -> Result<()> {
        self.interrupt_inner(None)
    }
    pub fn interrupt_call(&self, generation: u64) -> Result<()> {
        self.interrupt_inner(Some(generation))
    }
    fn interrupt_inner(&self, generation: Option<u64>) -> Result<()> {
        let mut d = lock(&self.shared.inner);
        if d.closing {
            return Err(CLOSED);
        }
        if generation.is_some_and(|g| g != d.view.generation) {
            return Err(STALE);
        }
        d.cancel_preview();
        d.cut();
        d.health();
        Ok(())
    }
    pub fn revoke(&self, generation: u64) -> Result<()> {
        self.stop(generation, "revoked")
    }
    pub fn leave(&self, generation: u64) -> Result<()> {
        self.stop(generation, "left")
    }
    pub fn track_lost(&self, generation: u64) -> Result<()> {
        if !matches!(
            lock(&self.shared.inner).session(generation)?.target,
            Target::Tab
        ) {
            return Err(STALE);
        }
        self.stop(generation, "track_lost")
    }
    fn stop(&self, generation: u64, reason: &'static str) -> Result<()> {
        let (session, prepared) = {
            let mut d = lock(&self.shared.inner);
            if d.view.generation != generation {
                return Err(STALE);
            }
            let Some(session) = d.active.clone() else {
                return d.last_error.map_or(Ok(()), Err);
            };
            let prepared = d.view.state == State::Prepared;
            if d.leave_reason.is_none() {
                d.leave_reason = Some(reason);
                d.cancel_preview();
                session.stop.cancel();
                d.clear_input();
                d.cut();
                d.view.listening = false;
                d.state(State::Leaving);
            }
            (session, prepared)
        };
        if prepared {
            self.shared.finish(&session, Ok(()), false);
        }
        let mut workers = lock(&self.workers);
        // A new join can own the slots by the time cancellation reaches this lock.
        if lock(&self.shared.inner).view.generation != generation {
            return Err(STALE);
        }
        collect(&mut workers.call)?;
        let d = lock(&self.shared.inner);
        if d.view.generation != generation {
            return Err(STALE);
        }
        let result = d.last_error.map_or(Ok(()), Err);
        let stopped = d.preview.as_ref().is_none_or(Cancellation::cancelled);
        drop(d);
        if stopped {
            collect(&mut workers.preview)?;
        }
        result
    }
    pub fn audition(&self, profile: &Profile, text: &str) -> Result<()> {
        profile.validate()?;
        if profile.model == "gemini-4-live-translate" {
            return Err(Error::new(
                "translation_input",
                "Live translation requires spoken input. Choose a speech voice to play text.",
            ));
        }
        if !safe_text(text, 2000) {
            return Err(INVALID_TEXT);
        }
        self.shared.host()?;
        let mut workers = lock(&self.workers);
        let cancel = {
            let mut d = lock(&self.shared.inner);
            if d.closing {
                return Err(CLOSED);
            }
            if d.preview.is_some()
                || d.view.previewing
                || d.processing && d.view.mode == Mode::Copilot
            {
                return Err(Error::new(
                    "preview_busy",
                    "Stop the current preview first.",
                ));
            }
            if let Some(session) = &d.active {
                session.valid()?;
                if profile.provider != "system"
                    && (!session.grant.provider_permission
                        || profile.provider != session.profile.provider
                        || profile.account != session.profile.account)
                {
                    return Err(Error::new(
                        "audition_binding",
                        "Preview this provider account outside the current call.",
                    ));
                }
            }
            let cancel = profile
                .expires_at_ms
                .into_iter()
                .chain(d.view.expires_at_ms)
                .min()
                .map(Cancellation::until)
                .unwrap_or_default();
            d.preview = Some(cancel.clone());
            d.view.issue = None;
            cancel
        };
        collect(&mut workers.preview)?;
        let text = profile.dictionary.preview_text(text, false).rendered;
        let shared = self.shared.clone();
        let profile = profile.clone();
        let start = thread::Builder::new()
            .name("yecho-preview".into())
            .spawn(move || {
                let result = pipeline::preview(&shared, &profile, &text, &cancel);
                let mut d = lock(&shared.inner);
                if let Err(err) = result
                    && !cancel.cancelled()
                {
                    d.issue(err);
                }
                d.view.previewing = false;
                d.view.output_level = 0.0;
                d.preview = None;
                d.health();
            });
        match start {
            Ok(handle) => {
                workers.preview = Some(handle);
                Ok(())
            }
            Err(_) => {
                lock(&self.shared.inner).preview = None;
                Err(Error::new("worker", "Unable to start private speech."))
            }
        }
    }
    pub fn rehearse(&self, text: &str) -> Result<()> {
        let profile = self.snapshot().profile.ok_or(NO_PROFILE)?;
        self.audition(&profile, text)
    }
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        loop {
            {
                let d = lock(&self.shared.inner);
                if d.preview.is_none() && !d.processing && d.output.is_none() {
                    return true;
                }
            }
            if start.elapsed() >= timeout {
                return false;
            }
            thread::park_timeout(Duration::from_millis(5));
        }
    }
    pub fn shutdown(&self) -> Result<()> {
        let active = {
            let mut d = lock(&self.shared.inner);
            if d.view.state == State::Shutdown {
                return Ok(());
            }
            d.closing = true;
            d.cancel_preview();
            d.active.as_ref().map(|s| s.generation)
        };
        let result = active.map_or(Ok(()), |g| self.stop(g, "shutdown"));
        let mut workers = lock(&self.workers);
        collect(&mut workers.preview)?;
        collect(&mut workers.call)?;
        let mut d = lock(&self.shared.inner);
        d.state(State::Shutdown);
        result
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

pub(crate) fn level(pcm: &[i16]) -> f32 {
    if pcm.is_empty() {
        return 0.0;
    }
    (pcm.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / pcm.len() as f64).sqrt() as f32
        / 32768.0
}
fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut value = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(value, "{b:02x}");
    }
    value
}
const PENDING_ROOM: Error = Error::new(
    "departure_pending",
    "Verify that the previous bot has left before joining another room.",
);
const NO_PROFILE: Error = Error::new("no_profile", "Select a voice profile first.");
pub(crate) const AUDIBLE: f32 = 0.02;
pub(crate) const INVALID_TEXT: Error = Error::new(
    "text",
    "Use a short plain message without credentials or control characters.",
);

#[cfg(test)]
mod tests;
