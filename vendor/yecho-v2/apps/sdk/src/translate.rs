use crate::{
    engine::{INVALID_TEXT, Inner, Session, Shared, lock},
    mixer::{Lane, Mark, Mixer},
    pipeline::{Input, Watch, allowed, settle},
    provider::{SILENCE, TranslationStream, TranslationTurn},
    *,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel},
    },
    thread::{self, Scope},
    time::{Duration, Instant},
};
use yecho_core::{
    diagnostics::{DeliveryLayer, TranslationStage},
    safe_text,
    turn::{TurnDetector, TurnEvent},
};

const CHUNK: usize = INPUT_HZ as usize / 10;
const FRAME: usize = INPUT_HZ as usize / 50;
const BACKLOG: usize = 250;
/// Eight speakers, plus sessions finishing while their replacement has already started.
const STREAMS: usize = 12;
const TICK: Duration = Duration::from_millis(10);
const IDLE: Duration = Duration::from_millis(820);
const PAUSE: Duration = Duration::from_millis(300);
const HOLD: Duration = Duration::from_secs(1);
const SETTLE: Duration = Duration::from_secs(3);
/// The provider refuses a session after two minutes without input, so release it well before.
const REST: Duration = Duration::from_secs(30);
/// Replace a closing session mid-speech only when no pause came in time.
const MARGIN: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(5);
const SEGMENT: usize = 2000;

const GAP: Error = Error::new(
    "translation_gap",
    "Translation fell behind and lost audio. This turn is incomplete.",
);
const CAPACITY: Error = Error::new(
    "turn_capacity",
    "Too many turns are being translated. A turn could not be accepted.",
);
const PLAYBACK: Error = Error::new(
    "playback_capacity",
    "Private playback is behind. Some translated sound was dropped.",
);
const UNCONFIRMED: Error = Error::new(
    "translation_unconfirmed",
    "The provider does not confirm where a translation ends. The text stays marked partial.",
);

pub(crate) fn continuous(session: &Session) -> bool {
    session.profile.model == provider::LIVE_TRANSLATE && session.grant.mode == Mode::Copilot
}

struct Piece {
    pcm: Vec<i16>,
    at: Instant,
    /// Set on the first piece of an utterance.
    onset: Option<Instant>,
}

/// One provider session, kept through pauses.
struct Stream {
    captured: Instant,
    audio: SyncSender<Piece>,
    cancel: Cancellation,
    own: Cancellation,
    gap: Arc<AtomicBool>,
    closing: Arc<OnceLock<Instant>>,
    used: Instant,
}

impl Stream {
    fn closes_within(&self, margin: Duration) -> bool {
        self.closing
            .get()
            .is_some_and(|end| end.saturating_duration_since(Instant::now()) <= margin)
    }
}

struct Slot(Arc<AtomicUsize>);
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Default)]
struct Source {
    detector: TurnDetector,
    last: Option<Instant>,
    onset: Option<Instant>,
    stream: Option<Stream>,
    sent: usize,
    skip: bool,
}

impl Source {
    fn rest(&mut self) {
        self.onset = None;
        self.sent = 0;
        self.skip = false;
    }
    fn abandon(&mut self, d: &mut Inner) {
        if self.detector.finish().is_some() && self.sent == 0 {
            d.missed();
        }
        self.rest();
    }
}

pub(crate) struct Live<'scope, 'env> {
    scope: &'scope Scope<'scope, 'env>,
    shared: &'env Shared,
    session: &'env Session,
    mixer: Arc<Mixer>,
    writer: Arc<Mutex<()>>,
    active: Arc<AtomicUsize>,
    ids: Arc<AtomicU64>,
    told: Arc<AtomicBool>,
    sources: BTreeMap<Option<String>, Source>,
    epoch: u64,
}

impl<'scope, 'env> Live<'scope, 'env> {
    pub fn start(
        scope: &'scope Scope<'scope, 'env>,
        shared: &'env Shared,
        session: &'env Session,
    ) -> Option<Self> {
        if !continuous(session) {
            return None;
        }
        let mixer = Arc::new(Mixer::default());
        let output = mixer.clone();
        scope.spawn(move || {
            let _watch = Watch(session);
            play(shared, session, &output);
        });
        Some(Self {
            scope,
            shared,
            session,
            mixer,
            writer: Arc::default(),
            active: Arc::default(),
            ids: Arc::default(),
            told: Arc::default(),
            sources: BTreeMap::new(),
            epoch: 0,
        })
    }

    pub fn sweep(&mut self, d: &mut Inner) {
        self.mixer
            .muted
            .store(d.view.takeover || d.preview.is_some(), Ordering::Release);
        if self.epoch != d.input_epoch {
            self.abandon(d);
            self.epoch = d.input_epoch;
        }
        let mixer = &self.mixer;
        self.sources.retain(|speaker, source| {
            if withdrawn(d, speaker, source.last) {
                source.abandon(d);
                if let Some(stream) = source.stream.take() {
                    stream.own.cancel();
                    mixer.cut();
                }
                return false;
            }
            let idle = source.last.is_none_or(|at| at.elapsed() > IDLE);
            if idle {
                source.abandon(d);
            }
            if source.sent == 0
                && source.stream.as_ref().is_some_and(|stream| {
                    stream.closing.get().is_some() || stream.used.elapsed() > REST
                })
            {
                source.stream = None;
            }
            !idle || source.stream.is_some()
        });
    }

    pub fn discard(&mut self, d: &mut Inner, block: Input) {
        self.epoch = block.epoch;
        if !allowed(&d.view, &block.speaker) {
            return;
        }
        let source = self.sources.entry(block.speaker).or_default();
        for chunk in block.pcm.chunks(FRAME) {
            if let Some(TurnEvent::Speech(_)) = source.detector.push(chunk, false) {
                if source.sent == 0 {
                    d.missed();
                }
                source.rest();
            }
        }
    }

    pub fn drain(&mut self, d: &mut Inner, input: &Receiver<Input>) {
        for block in input.try_iter() {
            self.discard(d, block);
        }
        self.abandon(d);
    }

    fn abandon(&mut self, d: &mut Inner) {
        for source in self.sources.values_mut() {
            source.abandon(d);
        }
        self.sources.clear();
    }

    pub fn accept(&mut self, d: &mut Inner, block: Input) {
        self.sweep(d);
        if withdrawn(d, &block.speaker, Some(block.at)) {
            d.dropped(1);
            return;
        }
        if self.sources.len() >= 16 && !self.sources.contains_key(&block.speaker) {
            d.lost(&block.pcm);
            return;
        }
        let mut source = self.sources.remove(&block.speaker).unwrap_or_default();
        source.last = Some(block.at);
        if block.finish {
            if let Some(speech) = source.detector.finish() {
                self.feed(d, &mut source, &block.speaker, &speech, block.at);
            }
            source.rest();
        }
        for chunk in block.pcm.chunks(FRAME).filter(|_| !block.finish) {
            let busy = matches!(self.session.target, Target::Rehearsal)
                && d.view.previewing
                && source.detector.speech().is_empty();
            if let Some(TurnEvent::Speech(speech)) = source.detector.push(chunk, busy) {
                self.feed(d, &mut source, &block.speaker, &speech, block.at);
                source.rest();
            } else if source.detector.idle() {
                source.onset = None;
            } else {
                source.onset.get_or_insert(block.at);
                let speech = source.detector.speech().get(source.sent..);
                let speech = speech.unwrap_or_default().to_vec();
                self.send(d, &mut source, &block.speaker, speech, block.at);
            }
        }
        self.sources.insert(block.speaker, source);
    }

    fn feed(
        &mut self,
        d: &mut Inner,
        source: &mut Source,
        speaker: &Option<String>,
        speech: &[i16],
        at: Instant,
    ) {
        let rest = speech.get(source.sent..).unwrap_or_default().to_vec();
        self.send(d, source, speaker, rest, at);
    }

    fn send(
        &mut self,
        d: &mut Inner,
        source: &mut Source,
        speaker: &Option<String>,
        pcm: Vec<i16>,
        at: Instant,
    ) {
        if pcm.is_empty() {
            return;
        }
        let first = source.sent == 0;
        source.sent += pcm.len();
        if first {
            d.missed();
        }
        if source.skip {
            return;
        }
        // A session that ended during a pause is replaced. One that ends mid-speech waits for a new
        // utterance, so a refusal is never retried in a loop.
        let ended = source.stream.as_ref().is_some_and(|s| s.cancel.cancelled());
        if ended && !first {
            source.skip = true;
            return;
        }
        // A continuous session can deliver text from the previous utterance at any time.
        // Start a clean one for the first speech covered by a new saving grant.
        let saving = speaker.as_ref().and_then(|id| d.saving_since.get(id));
        let renewed = first
            && source
                .stream
                .as_ref()
                .is_some_and(|stream| saving.is_some_and(|since| *since > stream.captured));
        if ended
            || renewed
            || source
                .stream
                .as_ref()
                .is_some_and(|s| s.closes_within(MARGIN))
        {
            source.stream = None;
        }
        let onset = first.then(|| source.onset.unwrap_or(at));
        let mut piece = Piece { pcm, at, onset };
        loop {
            let opened = source.stream.is_none();
            if opened {
                source.stream = self.open(d, speaker, source.onset.unwrap_or(at));
            }
            let Some(stream) = &mut source.stream else {
                source.skip = true;
                return;
            };
            match stream.audio.try_send(piece) {
                Ok(()) => stream.used = Instant::now(),
                Err(TrySendError::Full(piece)) => {
                    d.dropped(1);
                    d.diagnostics
                        .record_translation_drop(millis(piece.pcm.len(), INPUT_HZ));
                    if !stream.gap.swap(true, Ordering::AcqRel) {
                        d.issue(GAP);
                    }
                }
                Err(TrySendError::Disconnected(unsent)) => {
                    source.stream = None;
                    if first && !opened {
                        piece = unsent;
                        continue;
                    }
                    source.skip = true;
                }
            }
            return;
        }
    }

    fn open(
        &mut self,
        d: &mut Inner,
        speaker: &Option<String>,
        captured: Instant,
    ) -> Option<Stream> {
        if !d.events.room() {
            d.last_error = Some(FULL);
            d.issue(FULL);
            self.session.stop.cancel();
            return None;
        }
        let taken = self.active.fetch_add(1, Ordering::AcqRel);
        let slot = Slot(self.active.clone());
        if taken >= STREAMS {
            d.dropped(1);
            d.issue(CAPACITY);
            return None;
        }
        let (audio, pieces) = sync_channel(BACKLOG);
        let session = self.session;
        #[cfg(feature = "discord")]
        let own = if let Some(access) = &session.stop.translation {
            let Some(ticket) = speaker.as_ref().and_then(|id| access.ticket(id, captured)) else {
                d.dropped(1);
                return None;
            };
            ticket
        } else {
            Cancellation::default()
        };
        #[cfg(not(feature = "discord"))]
        let own = Cancellation::default();
        let cancel = Cancellation::all([&self.session.stop, &d.recognizer, &d.voice, &own]);
        let gap = Arc::new(AtomicBool::new(false));
        let closing = Arc::new(OnceLock::new());
        let worker = Worker {
            shared: self.shared,
            session: self.session,
            writer: self.writer.clone(),
            ids: self.ids.clone(),
            told: self.told.clone(),
            lane: self.mixer.lane(&cancel),
            epoch: d.input_epoch,
            speaker: speaker.clone(),
            started: captured,
            cancel: cancel.clone(),
            gap: gap.clone(),
            closing: closing.clone(),
            audio: pieces,
        };
        let started = thread::Builder::new()
            .name("yecho-translate".into())
            .spawn_scoped(self.scope, move || {
                let _slot = slot;
                let _watch = Watch(session);
                worker.run();
            });
        if started.is_err() {
            d.issue(Error::new("worker", "Unable to start live translation."));
            return None;
        }
        Some(Stream {
            captured,
            audio,
            cancel,
            own,
            gap,
            closing,
            used: Instant::now(),
        })
    }
}

fn withdrawn(d: &Inner, speaker: &Option<String>, since: Option<Instant>) -> bool {
    speaker
        .as_ref()
        .and_then(|id| d.withdrawn.get(id))
        .is_some_and(|at| since.is_none_or(|since| since <= *at))
}

fn millis(samples: usize, rate: u32) -> u64 {
    samples as u64 * 1000 / u64::from(rate)
}

fn elapsed(since: Instant) -> u64 {
    since.elapsed().as_millis() as u64
}

/// The text segment being collected and the number of utterances heard in it.
struct Part {
    id: u64,
    owed: u64,
}

struct Worker<'a> {
    shared: &'a Shared,
    session: &'a Session,
    writer: Arc<Mutex<()>>,
    ids: Arc<AtomicU64>,
    told: Arc<AtomicBool>,
    lane: Arc<Lane>,
    epoch: u64,
    speaker: Option<String>,
    started: Instant,
    cancel: Cancellation,
    gap: Arc<AtomicBool>,
    closing: Arc<OnceLock<Instant>>,
    audio: Receiver<Piece>,
}

impl Drop for Worker<'_> {
    fn drop(&mut self) {
        self.lane.close();
    }
}

impl Worker<'_> {
    fn run(self) {
        let mut part = self.part();
        self.begin(&mut part);
        let result = self.stream(&mut part);
        let mut d = lock(&self.shared.inner);
        if part.owed > 0 {
            d.diagnostics.record_translation_end(false);
        }
        if self.cancel.cancelled() {
            if let Some(age) = self.cancel.age() {
                d.diagnostics
                    .record_translation(TranslationStage::Cleanup, age.as_millis() as u64);
            }
            return;
        }
        match result {
            Err(EXPIRED) => self.lane.clear(),
            Err(error) => d.issue(error),
            Ok(()) => (),
        }
    }

    fn part(&self) -> Part {
        Part {
            id: self.ids.fetch_add(1, Ordering::AcqRel) + 1,
            owed: 0,
        }
    }

    fn begin(&self, part: &mut Part) {
        part.owed += 1;
        if part.owed == 1 {
            lock(&self.shared.inner)
                .diagnostics
                .record_translation_turn();
        }
    }

    fn stream(&self, part: &mut Part) -> Result<()> {
        let profile = &self.session.profile;
        self.cancel.check()?;
        let key = self
            .shared
            .resolve(&profile.provider, &profile.account, &self.cancel)?;
        let mut live = TranslationStream::open(profile, &key, &self.cancel)?;
        drop(key);
        let mut batch = Vec::with_capacity(CHUNK);
        let mut captured = self.started;
        let mut waiting: Option<(Instant, Option<Instant>)> = None;
        let mut fresh = true;
        let mut paused = false;
        let mut connected = true;
        let mut fed = Instant::now();
        let mut activity = fed;
        let mut voiced: Option<Instant> = None;
        loop {
            self.cancel.check()?;
            while connected {
                let piece = match self.audio.try_recv() {
                    Ok(piece) => piece,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        connected = false;
                        break;
                    }
                };
                if let Some(onset) = piece.onset {
                    // Save each utterance as the next one starts, unless its words are still changing.
                    let turn = live.turn();
                    if !turn.source().is_empty() && turn.preview() == turn.source() {
                        self.keep(turn, part)?;
                        self.unconfirmed(part.owed > 0);
                        *part = self.next(&mut live);
                    }
                    if !std::mem::take(&mut fresh) {
                        self.begin(part);
                    }
                    // Earlier speech still being spoken would be mistaken for this answer.
                    waiting = voiced
                        .is_none_or(|at| at.elapsed() > HOLD)
                        .then_some((onset, None));
                }
                paused = false;
                fed = Instant::now();
                for sample in piece.pcm {
                    if batch.is_empty() {
                        captured = piece.at;
                    }
                    batch.push(sample);
                    if batch.len() == CHUNK {
                        self.upload(&mut live, &mut batch, captured, &mut waiting)?;
                    }
                }
            }
            if !paused && (!connected || fed.elapsed() > PAUSE) {
                if !batch.is_empty() {
                    self.upload(&mut live, &mut batch, captured, &mut waiting)?;
                }
                live.finish()?;
                paused = true;
                activity = Instant::now();
            }
            let update = match live.poll() {
                Ok(update) => update,
                Err(error) => {
                    self.cancel.check()?;
                    let resting = paused && part.owed == 0 && live.turn().preview().is_empty();
                    if resting && self.audio.try_recv().is_err() {
                        return Ok(());
                    }
                    self.keep(live.turn(), part)?;
                    return Err(error);
                }
            };
            let quiet = update.is_none();
            if let Some(update) = update {
                if update.content {
                    activity = Instant::now();
                }
                if let Some(left) = update.closing {
                    let _ = self.closing.set(Instant::now() + left);
                }
                if update.interrupted {
                    self.lane.clear();
                }
                if update.text {
                    self.publish(live.turn(), part.id)?;
                }
                let mut mark = None;
                if update.voiced {
                    voiced = Some(Instant::now());
                    if let Some((onset, Some(uploaded))) = waiting {
                        waiting = None;
                        self.record(TranslationStage::ProviderAudio, uploaded);
                        self.record(TranslationStage::FirstAudio, onset);
                        mark = Some(Mark {
                            onset,
                            received: Instant::now(),
                        });
                    }
                }
                if !update.pcm.is_empty() {
                    self.sound(&update.pcm, update.voiced, mark)?;
                }
            }
            let turn = live.turn();
            if quiet && paused && turn.complete() && !self.gap.load(Ordering::Acquire) {
                self.commit(turn, part)?;
                *part = self.next(&mut live);
                continue;
            }
            let pending = part.owed > 0 || !turn.preview().is_empty();
            let long = turn.source().len().max(turn.translation().len()) >= SEGMENT;
            if long || pending && paused && activity.elapsed() > SETTLE {
                self.keep(turn, part)?;
                self.unconfirmed(part.owed > 0);
                *part = self.next(&mut live);
                if !paused {
                    self.begin(part);
                }
            } else if !connected && !pending {
                return Ok(());
            }
        }
    }

    fn next(&self, live: &mut TranslationStream<'_>) -> Part {
        live.next_turn();
        self.gap.store(false, Ordering::Release);
        self.part()
    }

    fn unconfirmed(&self, counted: bool) {
        let mut d = lock(&self.shared.inner);
        if counted {
            d.diagnostics.record_translation_end(false);
        }
        if !self.told.swap(true, Ordering::AcqRel) {
            d.issue(UNCONFIRMED);
        }
    }

    fn record(&self, stage: TranslationStage, since: Instant) {
        lock(&self.shared.inner)
            .diagnostics
            .record_translation(stage, elapsed(since));
    }

    fn upload(
        &self,
        live: &mut TranslationStream<'_>,
        batch: &mut Vec<i16>,
        captured: Instant,
        waiting: &mut Option<(Instant, Option<Instant>)>,
    ) -> Result<()> {
        self.authorized(&lock(&self.shared.inner))?;
        live.send(batch)?;
        batch.clear();
        self.record(TranslationStage::UploadQueue, captured);
        if let Some((onset, uploaded @ None)) = waiting {
            *uploaded = Some(Instant::now());
            self.record(TranslationStage::FirstUpload, *onset);
        }
        Ok(())
    }

    fn authorized(&self, d: &Inner) -> Result<()> {
        self.cancel.check()?;
        self.session.valid()?;
        if d.input_epoch != self.epoch
            || !allowed(&d.view, &self.speaker)
            || withdrawn(d, &self.speaker, Some(self.started))
        {
            return Err(EXPIRED);
        }
        Ok(())
    }

    fn sound(&self, pcm: &[i16], voiced: bool, mark: Option<Mark>) -> Result<()> {
        let mut d = lock(&self.shared.inner);
        self.authorized(&d)?;
        let lost = self.lane.write(pcm, voiced, mark);
        if lost > 0 {
            d.dropped(1);
            d.diagnostics
                .record_translation_drop(millis(lost, OUTPUT_HZ));
            d.issue(PLAYBACK);
        }
        Ok(())
    }

    fn segment(&self, id: u64, text: String, finalised: bool) -> Segment {
        Segment {
            id,
            speaker: self.speaker.clone(),
            text,
            finalised,
            at_ms: now_ms(),
        }
    }

    fn publish(&self, turn: &TranslationTurn, id: u64) -> Result<()> {
        let source = turn.preview();
        let mut d = lock(&self.shared.inner);
        self.authorized(&d)?;
        if safe_text(&source, 8192) {
            d.transcript(self.segment(id, source, false))?;
        }
        if safe_text(turn.translation(), 8192) {
            d.view.draft = Some(turn.translation().into());
            d.view.draft_partial = true;
            d.draft_speaker.clone_from(&self.speaker);
        }
        Ok(())
    }

    /// Store what was heard without a provider end marker, still labelled partial.
    fn keep(&self, translated: &TranslationTurn, part: &Part) -> Result<()> {
        let source = translated.preview();
        if source.trim().is_empty() || !safe_text(&source, 8192) {
            return Ok(());
        }
        let _writer = lock(&self.writer);
        let d = lock(&self.shared.inner);
        self.authorized(&d)?;
        settle(
            self.shared,
            self.session,
            d,
            &self.segment(part.id, source, false),
            self.started,
        )
    }

    fn commit(&self, translated: &TranslationTurn, part: &Part) -> Result<()> {
        let source = translated.source();
        let _writer = lock(&self.writer);
        let segment = self.segment(part.id, source.into(), true);
        let mut d = lock(&self.shared.inner);
        self.authorized(&d)?;
        if !safe_text(source, 8192) {
            d.view.segments.retain(|s| s.id != segment.id);
            return Err(INVALID_TEXT);
        }
        settle(self.shared, self.session, d, &segment, self.started)?;
        let mut d = lock(&self.shared.inner);
        d.unsettled = d.unsettled.saturating_sub(part.owed.saturating_sub(1));
        if part.owed > 0 {
            d.diagnostics.record_translation_end(true);
        }
        if self.authorized(&d).is_ok() && safe_text(translated.translation(), 8192) {
            d.draft(translated.translation().into(), false);
            d.draft_speaker.clone_from(&self.speaker);
        }
        Ok(())
    }
}

fn play(shared: &Shared, session: &Session, mixer: &Arc<Mixer>) {
    let mut failed: Option<Instant> = None;
    while !session.stop.cancelled() {
        if mixer.muted.load(Ordering::Acquire) || failed.is_some_and(|at| at.elapsed() < RETRY) {
            mixer.clear();
        }
        if !mixer.ready() {
            thread::park_timeout(TICK);
            continue;
        }
        let cancel = {
            let d = lock(&shared.inner);
            let device = mixer.device();
            #[cfg(feature = "discord")]
            let device = match &session.stop.translation {
                Some(access) => Cancellation::all([&device, &access.output()]),
                None => device,
            };
            Cancellation::all([&session.stop, &d.recognizer, &d.voice, &device])
        };
        failed = speaker(shared, mixer, &cancel)
            .is_err()
            .then(Instant::now)
            .filter(|_| !cancel.cancelled());
    }
}

fn speaker(shared: &Shared, mixer: &Arc<Mixer>, cancel: &Cancellation) -> Result<()> {
    let audible = f32::from(SILENCE) / 32768.;
    let mut sounded: Option<Instant> = None;
    let mut marks = Vec::new();
    let mut heard = false;
    let audio = PrivateAudio::mixed(mixer.clone());
    let result = shared.host().and_then(|host| {
        host.play_private(&audio, cancel, &mut |level| {
            let mut d = lock(&shared.inner);
            if cancel.cancelled() || !level.is_finite() {
                return;
            }
            marks.extend(mixer.due());
            if level > audible {
                for mark in marks.drain(..) {
                    let ms = elapsed(mark.onset);
                    d.diagnostics.record_time_to_first_audio(ms);
                    d.diagnostics
                        .record_layer_send(DeliveryLayer::LocalPlayback, ms);
                    d.diagnostics
                        .record_translation(TranslationStage::FirstPlayback, ms);
                    d.diagnostics
                        .record_translation(TranslationStage::LocalBuffer, elapsed(mark.received));
                }
                heard = true;
                if sounded.replace(Instant::now()).is_none() {
                    d.view.previewing = true;
                    d.processing = true;
                    d.health();
                }
            } else if sounded.is_some_and(|at| at.elapsed() > HOLD) {
                sounded = None;
                d.processing = false;
                if d.preview.is_none() {
                    d.view.previewing = false;
                }
                d.health();
            }
            d.view.output_level = level.clamp(0., 1.);
        })
    });
    let mut d = lock(&shared.inner);
    if sounded.is_some() && !cancel.cancelled() {
        d.processing = false;
    }
    if d.preview.is_none() {
        d.view.previewing = false;
        d.view.output_level = 0.;
    }
    if cancel.cancelled()
        && let Some(at) = d.stop_playback.take()
    {
        d.diagnostics.record_interrupt_to_local_silence(elapsed(at));
    }
    match result {
        Ok(()) if heard => d.diagnostics.record_layer_ack(DeliveryLayer::LocalPlayback),
        Err(error) if !cancel.cancelled() => d.issue(error),
        _ => (),
    }
    d.health();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Default)]
    struct Records(Mutex<Vec<String>>);
    impl Credentials for Records {
        fn resolve(&self, _: &str, _: &str) -> Result<Secret> {
            Ok(Secret::new(String::new()))
        }
    }
    impl Host for Records {
        fn begin_call(&self, _: &str, _: &str, _: u64) -> Result<()> {
            Ok(())
        }
        fn append(&self, _: &str, segment: &Segment) -> Result<()> {
            let label = if segment.finalised { "" } else { " partial" };
            lock(&self.0).push(format!("{}{label}", segment.text));
            Ok(())
        }
        fn finish(&self, _: &str, _: u64, outcome: &Outcome) -> Result<()> {
            lock(&self.0).push(format!("{} {}", outcome.ending.name(), outcome.complete));
            Ok(())
        }
    }

    #[test]
    fn a_late_saving_grant_cannot_retain_pending_translation() {
        let host = Arc::new(Records::default());
        let shared = Shared {
            inner: Mutex::default(),
            host: Some(host.clone()),
        };
        let target = Target::Discord {
            guild_id: "1".into(),
            channel_id: "2".into(),
        };
        let mut profile = Profile::system();
        profile.provider = "google".into();
        profile.model = provider::LIVE_TRANSLATE.into();
        let session = Session {
            id: "call".into(),
            generation: 1,
            stop: Cancellation::for_call(&target, now_ms() + 60000, "call", true),
            target: target.clone(),
            profile,
            options: Options::default(),
            grant: Grant {
                retain: true,
                ..Grant::private()
            },
            claimed: AtomicBool::new(false),
            speakers: Arc::default(),
        };
        {
            let mut d = lock(&shared.inner);
            d.view.destination = Some(target);
            d.view.encrypted = true;
            d.view.consented = vec!["one".into()];
        }
        let saving = |granted| {
            pipeline::handle(
                &shared,
                &session,
                TransportEvent::Saving {
                    speaker: "one".into(),
                    granted,
                },
                0,
            )
            .unwrap()
        };
        let cancel = Cancellation::default();
        let mut worker = Worker {
            shared: &shared,
            session: &session,
            writer: Arc::default(),
            ids: Arc::default(),
            told: Arc::default(),
            lane: Mixer::default().lane(&cancel),
            epoch: 0,
            speaker: Some("one".into()),
            started: Instant::now(),
            cancel,
            gap: Arc::default(),
            closing: Arc::default(),
            audio: sync_channel(1).1,
        };
        let mut heard = TranslationTurn::default();
        heard
            .receive(&json!({"serverContent":{"inputTranscription":{"text":"line"}}}))
            .unwrap();
        let before = worker.part();
        saving(true);
        worker.keep(&heard, &before).unwrap();
        assert!(
            lock(&host.0).is_empty(),
            "saved speech captured before permission"
        );
        worker.keep(&heard, &worker.part()).unwrap();
        assert!(lock(&host.0).is_empty(), "a new segment is not a new grant");
        worker.started = Instant::now();
        let permitted = worker.part();
        saving(true);
        worker.keep(&heard, &permitted).unwrap();
        let pending = worker.part();
        saving(false);
        saving(true);
        worker.keep(&heard, &pending).unwrap();
        assert_eq!(*lock(&host.0), ["line partial"]);
        heard
            .receive(&json!({"serverContent":{"outputTranscription":{"text":"translation"}}}))
            .unwrap();
        worker.publish(&heard, pending.id).unwrap();
        let mut d = lock(&shared.inner);
        d.withdraw("two");
        assert!(d.view.draft_partial && d.view.draft.is_some());
        d.withdraw("one");
        assert!(!d.view.draft_partial && d.view.draft.is_none());
    }

    #[test]
    fn an_unconfirmed_translation_is_saved_as_partial_and_marks_the_call_incomplete() {
        for confirmed in [2, 1] {
            let host = Arc::new(Records::default());
            let engine = Engine::with_host(host.clone());
            let mut profile = Profile::system();
            profile.provider = "google".into();
            profile.model = provider::LIVE_TRANSLATE.into();
            profile.voice = "Kore".into();
            profile.preferences.language = "en".into();
            profile.preferences.translate = true;
            engine.select(profile).unwrap();
            let grant = Grant {
                provider_permission: true,
                retain: true,
                ..Grant::private()
            };
            let generation = engine.prepare(Target::Rehearsal, grant).unwrap();
            engine.join(generation).unwrap();
            let (session, epoch) = {
                let mut d = lock(&engine.shared.inner);
                d.missed();
                d.missed();
                (d.active.clone().unwrap(), d.input_epoch)
            };
            for id in 1..=2 {
                let mut heard = TranslationTurn::default();
                heard
                    .receive(&json!({"serverContent":{
                        "inputTranscription":{"text":format!("heard {id}")},
                        "outputTranscription":{"text":"translated"}
                    }}))
                    .unwrap();
                let cancel = Cancellation::default();
                let worker = Worker {
                    shared: &engine.shared,
                    session: &session,
                    writer: Arc::default(),
                    ids: Arc::default(),
                    told: Arc::default(),
                    lane: Mixer::default().lane(&cancel),
                    epoch,
                    speaker: None,
                    started: Instant::now(),
                    cancel,
                    gap: Arc::default(),
                    closing: Arc::default(),
                    audio: sync_channel(1).1,
                };
                let part = Part { id, owed: 1 };
                worker.publish(&heard, id).unwrap();
                assert!(engine.snapshot().draft_partial);
                if id <= confirmed {
                    worker.commit(&heard, &part).unwrap();
                    assert_eq!(engine.snapshot().draft.as_deref(), Some("translated"));
                    assert_eq!(json!(engine.snapshot())["draft_partial"], false);
                } else {
                    worker.keep(&heard, &part).unwrap();
                    assert!(!engine.snapshot().segments[1].finalised);
                }
            }
            engine.leave(generation).unwrap();
            let label = if confirmed == 2 { "" } else { " partial" };
            let expected = [
                "heard 1".into(),
                format!("heard 2{label}"),
                format!("completed {}", confirmed == 2),
            ];
            assert_eq!(*lock(&host.0), expected);
            assert_eq!(engine.snapshot().outcome.unwrap().complete, confirmed == 2);
        }
    }

    /// Credentials that stay pending, so every session is held open without a provider.
    #[derive(Default)]
    struct Pending(AtomicBool);
    impl Credentials for Pending {
        fn resolve(&self, _: &str, _: &str) -> Result<Secret> {
            while !self.0.load(Ordering::Acquire) {
                thread::sleep(TICK);
            }
            Ok(Secret::new(String::new()))
        }
    }
    impl Host for Pending {}

    /// Ends the call even when an assertion fails, so a regression cannot hang the suite.
    struct Release<'a>(&'a Cancellation, &'a Pending);
    impl Drop for Release<'_> {
        fn drop(&mut self) {
            self.0.cancel();
            self.1.0.store(true, Ordering::Release);
        }
    }

    fn room(run: impl FnOnce(&Shared, &mut Live<'_, '_>)) {
        let host = Arc::new(Pending::default());
        let target = Target::Discord {
            guild_id: "123456789012345678".into(),
            channel_id: "123456789012345679".into(),
        };
        let mut profile = Profile::system();
        profile.provider = "google".into();
        profile.model = provider::LIVE_TRANSLATE.into();
        let stop = Cancellation::for_call(&target, now_ms() + 60000, "call", true);
        let session = Session {
            id: "call".into(),
            generation: 1,
            profile,
            target: target.clone(),
            options: Options::default(),
            grant: Grant::private(),
            stop: stop.clone(),
            claimed: AtomicBool::new(false),
            speakers: Arc::default(),
        };
        let shared = Shared {
            inner: Mutex::default(),
            host: Some(host.clone()),
        };
        {
            let mut d = lock(&shared.inner);
            d.view.destination = Some(target);
            d.view.encrypted = true;
            d.view.consented = vec!["a".into(), "b".into()];
            d.voice = stop.ticket();
            d.recognizer = stop.ticket();
            #[cfg(feature = "discord")]
            for speaker in &d.view.consented {
                discord::consent_changed(&stop, speaker, true);
            }
        }
        thread::scope(|scope| {
            let mut live = Live::start(scope, &shared, &session).unwrap();
            let _release = Release(&stop, &host);
            run(&shared, &mut live);
        });
    }

    fn block(speaker: &str, amplitude: f64, ms: usize) -> Input {
        Input {
            reply: Cancellation::default(),
            epoch: 0,
            speaker: Some(speaker.into()),
            pcm: (0..ms * 16)
                .map(|i| ((i as f64 * std::f64::consts::TAU * 0.0275).sin() * amplitude) as i16)
                .collect(),
            at: Instant::now(),
            finish: false,
        }
    }

    fn cancelled(live: &Live<'_, '_>, speaker: &str) -> Option<bool> {
        let stream = live.sources.get(&Some(speaker.into()))?.stream.as_ref()?;
        Some(stream.cancel.cancelled())
    }

    #[test]
    fn a_withdrawal_closes_only_that_speakers_session() {
        room(|shared, live| {
            let mut d = lock(&shared.inner);
            live.accept(&mut d, block("a", 6500., 600));
            live.accept(&mut d, block("b", 6500., 600));
            let first = live.sources[&Some("a".into())]
                .stream
                .as_ref()
                .unwrap()
                .cancel
                .clone();
            let queued = block("a", 6500., 600);
            let device = live.mixer.device();
            #[cfg(feature = "discord")]
            {
                discord::consent_changed(&live.session.stop, "a", false);
                assert!(first.cancelled(), "reader did not stop pending work");
                assert_eq!(
                    cancelled(live, "b"),
                    Some(false),
                    "unrelated speaker stopped"
                );
            }
            d.withdraw("a");
            live.sweep(&mut d);
            assert!(first.cancelled() && device.cancelled());
            assert_eq!(cancelled(live, "a"), None);
            assert_eq!(cancelled(live, "b"), Some(false));
            #[cfg(feature = "discord")]
            discord::consent_changed(&live.session.stop, "a", true);
            live.accept(&mut d, queued);
            assert_eq!(cancelled(live, "a"), None, "withdrawn speech was sent");
            live.accept(&mut d, block("a", 6500., 600));
            assert_eq!(
                cancelled(live, "a"),
                Some(false),
                "a new opt-in was ignored"
            );
            assert!(first.cancelled());
            #[cfg(feature = "discord")]
            {
                live.session.stop.invalidate_media();
                assert_eq!(cancelled(live, "a"), Some(true));
                assert_eq!(cancelled(live, "b"), Some(true));
            }
        });
    }

    #[test]
    fn a_new_saving_interval_fences_late_text_without_cutting_off_speech() {
        room(|shared, live| {
            let mut d = lock(&shared.inner);
            let opened = |live: &Live<'_, '_>| live.active.load(Ordering::Acquire);
            live.accept(&mut d, block("a", 6500., 400));
            let first = live.sources[&Some("a".into())]
                .stream
                .as_ref()
                .unwrap()
                .cancel
                .clone();
            d.saving("a".into(), true);
            live.accept(&mut d, block("a", 6500., 400));
            assert_eq!(
                opened(live),
                1,
                "saving must not interrupt the current translation"
            );
            live.accept(&mut d, block("a", 0., 800));
            live.accept(&mut d, block("a", 6500., 400));
            assert_eq!(
                opened(live),
                2,
                "unconfirmed pre-grant words could enter the new segment"
            );
            assert!(
                !first.cancelled(),
                "the previous translation needs to drain"
            );
            d.saving("a".into(), true);
            live.accept(&mut d, block("a", 0., 800));
            live.accept(&mut d, block("a", 6500., 400));
            assert_eq!(
                opened(live),
                2,
                "a repeat grant unnecessarily reopened the session"
            );
            d.saving("a".into(), false);
            d.saving("a".into(), true);
            live.accept(&mut d, block("a", 0., 800));
            live.accept(&mut d, block("a", 6500., 400));
            assert_eq!(opened(live), 3);
        });
    }

    #[test]
    fn a_closing_or_resting_session_is_replaced_without_an_issue() {
        room(|shared, live| {
            let mut d = lock(&shared.inner);
            let key = Some("a".to_string());
            let opened = |live: &Live<'_, '_>| live.active.load(Ordering::Acquire);
            live.accept(&mut d, block("a", 6500., 600));
            let closing = |live: &Live<'_, '_>, left| {
                let stream = live.sources[&key].stream.as_ref().unwrap();
                stream.closing.set(Instant::now() + left).unwrap();
            };
            closing(live, Duration::from_secs(50));
            live.accept(&mut d, block("a", 6500., 200));
            assert_eq!(opened(live), 1, "speech was cut although time was left");
            live.accept(&mut d, block("a", 0., 800));
            live.sweep(&mut d);
            assert!(live.sources[&key].stream.is_none());
            live.accept(&mut d, block("a", 6500., 600));
            assert_eq!(opened(live), 2);
            closing(live, Duration::from_secs(5));
            live.accept(&mut d, block("a", 6500., 200));
            assert_eq!(opened(live), 3, "the session was not replaced in time");
            live.accept(&mut d, block("a", 0., 800));
            live.sources
                .get_mut(&key)
                .unwrap()
                .stream
                .as_mut()
                .unwrap()
                .used -= REST + Duration::from_secs(1);
            live.sweep(&mut d);
            assert!(live.sources[&key].stream.is_none());
            assert_eq!((d.view.issue, d.view.dropped_frames), (None, 0));
        });
    }
}
